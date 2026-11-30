#!/usr/bin/env node
/**
 * 把 GitHub Release 的产物镜像到 Gitee，并维护固定路径的更新清单。
 *
 * 为什么需要这一册：
 * - 客户端的检查更新以 Gitee 固定清单为准，GitHub 只做备份；
 * - Gitee 空仓库没有 commit 时不能建 tag/release，必须先写一个占位提交；
 * - Gitee 单附件上限 100MB、仓库附件总量 1G，所以 WebView2 内置包不上传，
 *   旧 release 按保留数清理（当前版本永不删）。
 *
 * 客户端固定清单：
 *   https://gitee.com/{repo}/raw/master/updates/latest.json
 *
 * 用法：
 *   node scripts/sync-gitee.mjs --tag v5.18.78 --assets-dir assets --keep 8
 *   node scripts/sync-gitee.mjs --tag v5.18.78 --assets-dir assets --keep 8 --dry-run
 *
 * 令牌只从环境变量 GITEE_TOKEN 读取；任何错误信息都会把令牌替换成 `***`。
 */
import crypto from "node:crypto";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

import { REQUIRED_PLATFORMS } from "./updater-manifest.mjs";

const API = "https://gitee.com/api/v5";
/** 安装包与 APK 共用 20MB 上限，避免桌面与 Android 两套阈值漂移。 */
export const GITEE_MAX_BYTES = 20 * 1024 * 1024;
const DEFAULT_KEEP = 3;
const REQUIRED_ANDROID_PLATFORMS = ["android-aarch64", "android-armv7"];
const MANIFEST_PATH = "updates/latest.json";

let TOKEN = "";

export function setToken(value) {
  TOKEN = String(value ?? "");
}

export function redact(text) {
  const raw = String(text ?? "");
  return TOKEN ? raw.split(TOKEN).join("***") : raw;
}

export function giteeDownloadUrl(repo, tag, name) {
  return `https://gitee.com/${repo}/releases/download/${encodeURIComponent(tag)}/${encodeURIComponent(name)}`;
}

export function basenameFromUrl(raw) {
  const u = new URL(String(raw));
  const seg = u.pathname.split("/").pop();
  if (!seg) throw new Error(`URL 没有文件名：${raw}`);
  return decodeURIComponent(seg);
}

export function androidPlatformFor(name) {
  if (name.endsWith("-arm64-v8a-release.apk")) return "android-aarch64";
  if (name.endsWith("-armeabi-v7a-release.apk")) return "android-armv7";
  if (name.endsWith("-x86_64-release.apk")) return "android-x86_64";
  if (name.endsWith("-x86-release.apk")) return "android-x86";
  return null;
}

/**
 * Gitee 承载白名单（2026-11-27 用户拍板）。返回跳过原因，`null` 表示要上传。
 *
 * 只镜像：
 * - Windows / macOS **正常版**（≤20MB）：`*-setup.exe`、`*.app.tar.gz`、`*.dmg`；
 * - Android APK（≤20MB）：13–18MB 的包必须留在 Gitee，否则国内 Android 更新只能走 GitHub；
 * - 对应的 `.sig` / `.sha256` 跟随主文件。
 *
 * 明确不镜像：WebView2 内置包（177–189MB）、Linux 包（AppImage/deb/rpm）。
 *
 * 为什么不是「100MB 以内都传」：v7.4.2 的 4 个分片在 Gitee 上全部 HTTP 400，
 * 6MB 的 exe 传了 99 分钟 —— 限速下体积越小越稳；Gitee 仓库总配额也只有 1G。
 * 工作流用同一个函数预筛下载，脚本里再筛一遍，两边不会漂。
 */
export function skipReason(name, size) {
  if (name === "latest.json") return "固定清单单独提交，不重复上传";
  if (/webview2/i.test(name)) return "WebView2 内置包只走 GitHub（Gitee 不承载）";

  // `.sig` / `.sha256` 跟随主文件判定；主文件不进白名单，签名也不进。
  const base = name.endsWith(".sig")
    ? name.slice(0, -4)
    : name.endsWith(".sha256")
      ? name.slice(0, -7)
      : name;

  if (isDesktopNormal(base)) {
    return size <= GITEE_MAX_BYTES
      ? null
      : `桌面正常版 ${(size / 1048576).toFixed(1)}MB 超过 Gitee 20MB 上限，只走 GitHub`;
  }
  if (isAndroidApk(base)) {
    return size <= GITEE_MAX_BYTES
      ? null
      : `Android APK ${(size / 1048576).toFixed(1)}MB 超过 Gitee 20MB 上限，只走 GitHub`;
  }
  if (/\.(AppImage|deb|rpm)$/i.test(base)) {
    return "Linux 包只走 GitHub（Gitee 仅承载 Win/Mac 正常版与 Android APK）";
  }
  return "不在 Gitee 承载白名单（只镜像 Win/Mac 正常版与 Android APK）";
}

/** Windows/macOS 的正常版安装包（不含 WebView2）。 */
function isDesktopNormal(name) {
  return /-setup\.exe$/i.test(name) || /\.app\.tar\.gz$/i.test(name) || /\.dmg$/i.test(name);
}

function isAndroidApk(name) {
  return /-release\.apk$/i.test(name);
}

/**
 * 用 GitHub 的 latest.json 生成 Gitee 清单：
 * - 四个桌面平台的 url 改指 Gitee 附件地址，签名原样复用；
 * - Android 平台**可选**：传了 `androidAssets` 才写；没传就不写，Android 客户端会
 *   因为缺 android 平台而回退 GitHub API（`android_updater.rs:405-415`）。
 *
 * Tauri 的静态清单平台对象只读 `url` / `signature`，额外字段和额外平台会被忽略；
 * Android 的 `signature` 留空是刻意的：Android 不用 minisign，改用 `sha256` 校验。
 */
export function buildGiteeManifest({ githubManifest, tag, repo, androidAssets = [] }) {
  if (!githubManifest || typeof githubManifest !== "object") {
    throw new Error("GitHub latest.json 为空");
  }
  const version = String(tag).replace(/^v/, "");
  if (!/^\d+\.\d+\.\d+$/.test(version)) throw new Error(`tag 不是 v<semver>：${tag}`);
  if (!/^[\w.-]+\/[\w.-]+$/.test(repo)) throw new Error(`repo 形状不对：${repo}`);
  if (githubManifest.version !== version) {
    throw new Error(`GitHub 清单版本 ${githubManifest.version} 与 tag ${tag} 不一致`);
  }

  const platforms = {};
  for (const p of REQUIRED_PLATFORMS) {
    const src = githubManifest.platforms?.[p];
    if (!src?.url || !src?.signature) throw new Error(`GitHub 清单缺平台 ${p}`);
    const name = basenameFromUrl(src.url);
    platforms[p] = {
      signature: src.signature,
      url: giteeDownloadUrl(repo, tag, name),
    };
  }

  for (const a of androidAssets) {
    if (!a?.platform || !a?.name || !a?.sha256) {
      throw new Error(`Android 资产条目不完整：${JSON.stringify(a)}`);
    }
    if (!REQUIRED_ANDROID_PLATFORMS.includes(a.platform)) continue;
    platforms[a.platform] = {
      signature: "",
      url: giteeDownloadUrl(repo, tag, a.name),
      sha256: a.sha256,
      size: a.size,
    };
  }

  return {
    ...githubManifest,
    platforms,
  };
}

export function sha256File(file) {
  return crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");
}

function parseVersion(raw) {
  const value = String(raw ?? "").trim().replace(/^v/i, "");
  const core = value.split("-")[0];
  if (!/^\d+\.\d+\.\d+$/.test(core)) return null;
  return core.split(".").map(Number);
}

/** 只用于 release 保留排序；非法版本按 0 处理并排到最后。 */
export function compareVersions(a, b) {
  const pa = parseVersion(a);
  const pb = parseVersion(b);
  if (!pa && !pb) return 0;
  if (!pa) return -1;
  if (!pb) return 1;
  for (let i = 0; i < 3; i += 1) if (pa[i] !== pb[i]) return pa[i] - pb[i];
  return 0;
}

/**
 * 保留最近 `keep` 个 release，但**当前 tag 永不删除**。
 * 返回 keep/remove 两份清单，调用方先打印 dry-run 再执行删除。
 */
export function prunePlan(releases, currentTag, keep) {
  const list = (releases ?? []).filter((r) => r && r.id && r.tag_name);
  const sorted = [...list].sort((a, b) => compareVersions(b.tag_name, a.tag_name));
  const keepTags = new Set();
  const current = sorted.find((r) => r.tag_name === currentTag);
  if (current) keepTags.add(current.tag_name);
  for (const r of sorted) {
    if (keepTags.size >= keep) break;
    keepTags.add(r.tag_name);
  }
  return {
    keep: sorted.filter((r) => keepTags.has(r.tag_name)),
    remove: sorted.filter((r) => !keepTags.has(r.tag_name)),
  };
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function api(method, apiPath, { query = {}, json, allow404 = false } = {}) {
  const url = new URL(`${API}${apiPath}`);
  for (const [k, v] of Object.entries(query)) url.searchParams.set(k, v);
  url.searchParams.set("access_token", TOKEN);
  // 现场（2026-11-07）：跨洋链路会偶发 TLS/连接中断（`fetch failed`），GET/DELETE/PATCH
  // 重试 3 次（2s/5s/10s）；POST 不重试，避免重复建 release/tag。
  const attempts = ["GET", "DELETE", "PATCH"].includes(method) ? 4 : 1;
  let lastError = "";
  for (let attempt = 0; attempt < attempts; attempt += 1) {
    let res;
    try {
      res = await fetch(url, {
        method,
        headers: json ? { "Content-Type": "application/json" } : undefined,
        body: json ? JSON.stringify(json) : undefined,
      });
    } catch (e) {
      lastError = `请求失败：${e.message}`;
      if (attempt < attempts - 1) {
        await sleep([2000, 5000, 10000][attempt] ?? 10000);
        continue;
      }
      break;
    }
    if ([502, 503, 504].includes(res.status) && attempt < attempts - 1) {
      lastError = `HTTP ${res.status}`;
      await sleep([2000, 5000, 10000][attempt] ?? 10000);
      continue;
    }
    if (res.status === 404 && allow404) return null;
    if (!res.ok) {
      const text = await res.text().catch(() => "");
      throw new Error(redact(`Gitee API ${method} ${apiPath} 返回 HTTP ${res.status}：${text.slice(0, 300)}`));
    }
    if (res.status === 204) return null;
    const text = await res.text();
    try {
      return text ? JSON.parse(text) : null;
    } catch {
      throw new Error(redact(`Gitee API ${method} ${apiPath} 返回非 JSON：${text.slice(0, 200)}`));
    }
  }
  throw new Error(redact(`Gitee API ${method} ${apiPath} ${attempts} 次尝试后失败：${lastError}`));
}

/**
 * 匿名 HEAD 取已有附件的 content-length。Gitee 的附件列表接口不返回 size，
 * 只能这样判断“上一次跑到一半留下的文件是不是完整”，避免每次重跑都把 74MB 重传一遍。
 */
function publicAssetSize(repo, tag, name) {
  const res = spawnSync("curl", ["-sIL", "--max-time", "60", giteeDownloadUrl(repo, tag, name)], {
    encoding: "utf8",
  });
  if (res.status !== 0) return -1;
  let size = -1;
  for (const line of res.stdout.split(/\r?\n/)) {
    const m = /^content-length:\s*(\d+)/i.exec(line.trim());
    if (m) size = Number(m[1]);
  }
  return size;
}

async function listAll(apiPath, query = {}) {
  const out = [];
  for (let page = 1; page <= 20; page += 1) {
    const data = await api("GET", apiPath, { query: { ...query, per_page: 100, page } });
    if (!Array.isArray(data) || data.length === 0) break;
    out.push(...data);
    if (data.length < 100) break;
  }
  return out;
}

async function ensureRepo(repo) {
  let info = await api("GET", `/repos/${repo}`);
  let branch = info?.default_branch || "master";
  const branches = await listAll(`/repos/${repo}/branches`);
  if (branches.length === 0) {
    console.log(`Gitee 仓库为空 ⇒ 在 ${branch} 建占位提交`);
    await api("POST", `/repos/${repo}/contents/README.md`, {
      json: {
        content: Buffer.from(
          "# Gosslan release mirror\n\n本仓库只存放 Gosslan 的发版产物与更新清单。\n",
          "utf8",
        ).toString("base64"),
        message: "chore: initialize release mirror",
        branch,
      },
    });
    info = await api("GET", `/repos/${repo}`);
    branch = info?.default_branch || branch;
  }
  if (branch !== "master") {
    throw new Error(
      `Gitee 默认分支是 ${branch}，但客户端固定地址写的是 raw/master；` +
        "请先把默认分支改为 master，或同步修改客户端地址后重跑",
    );
  }
  return branch;
}

async function ensureTag(repo, tag, branch, tags) {
  if (tags.some((t) => (t.name || t.tag_name) === tag)) {
    console.log(`tag ${tag} 已存在`);
    return;
  }
  await api("POST", `/repos/${repo}/tags`, {
    json: { refs: branch, tag_name: tag, tag_message: `Gosslan ${tag}` },
  });
  console.log(`已创建 tag ${tag} -> ${branch}`);
}

async function ensureRelease(repo, tag, branch, body) {
  const existing = await api("GET", `/repos/${repo}/releases/tags/${encodeURIComponent(tag)}`, {
    allow404: true,
  });
  if (!existing) {
    const created = await api("POST", `/repos/${repo}/releases`, {
      json: {
        tag_name: tag,
        name: `Gosslan ${tag}`,
        body,
        target_commitish: branch,
        prerelease: false,
      },
    });
    console.log(`已创建 release ${tag}（id ${created.id}）`);
    return created;
  }
  const updated = await api("PATCH", `/repos/${repo}/releases/${existing.id}`, {
    // Gitee 的更新接口要求 `tag_name` 必填（缺了会 400 "tag_name is missing"），
    // 与 GitHub 允许只改 name/body 不同。
    json: { tag_name: tag, name: `Gosslan ${tag}`, body },
  });
  console.log(`已更新 release ${tag}（id ${updated.id}）`);
  return updated;
}

async function pruneOldReleases(repo, tag, keep, dryRun) {
  const releases = await listAll(`/repos/${repo}/releases`);
  const plan = prunePlan(releases, tag, keep);
  console.log(`保留策略：最近 ${keep} 个 release，当前 ${tag} 永不删除`);
  for (const r of plan.keep) console.log(`  保留 ${r.tag_name}（${r.created_at ?? "?"}）`);
  for (const r of plan.remove) {
    console.log(`  ${dryRun ? "[dry-run] 将删除" : "删除"} ${r.tag_name}（id ${r.id}，${r.created_at ?? "?"}）`);
  }
  if (!dryRun) {
    for (const r of plan.remove) {
      await api("DELETE", `/repos/${repo}/releases/${r.id}`);
    }
  }
  return plan;
}

/**
 * 附件上传走 `curl`，不走 `fetch`。
 *
 * 现场（2026-11-07 演练 v5.18.78）：7MB 的 `Gosslan-arm64.app.tar.gz` 在 GitHub
 * runner 上正好 300 秒后报 `fetch failed` —— 那是 undici 的 `bodyTimeout` 默认值，
 * 不是 Gitee 拒绝。Node 内置 fetch 不暴露 dispatcher，改不了这个上限；curl 没有
 * body 超时，慢链路上也能把包传完。令牌只放在 URL 查询串里，失败信息统一打码。
 */
function uploadAssetOnce(repo, releaseId, name, file) {
  const url = `${API}/repos/${repo}/releases/${releaseId}/attach_files?access_token=${encodeURIComponent(TOKEN)}`;
  const res = spawnSync(
    "curl",
    [
      "-sS",
      "--fail-with-body",
      // 诊断用：把最终 HTTP 状态码写在 body 之后（2026-11-24 那次只有 "curl: (22) ... 400"，
      // 响应体是空的，没人知道 Gitee 为什么不收）。
      "--write-out", "\n__HTTP__%{http_code}",
      // 单个文件最长 90 分钟：100MB 的 AppImage 在 ~20KB/s 的链路上要 ~85 分钟。
      // 死链快速判死：连续 180 秒低于 512B/s 才放弃（原先 120s/1KB/s 太急，慢链路上会误杀）。
      "--max-time", "5400",
      "--speed-limit", "512",
      "--speed-time", "180",
      "-X", "POST",
      url,
      "-F", `file=@${file};filename=${name}`,
    ],
    { encoding: "utf8", maxBuffer: 10 * 1024 * 1024 },
  );
  if (res.error) {
    return { ok: false, code: 0, detail: redact(`启动 curl 失败：${res.error.message}`) };
  }
  const raw = `${res.stdout ?? ""}${res.stderr ?? ""}`;
  const m = /__HTTP__(\d+)\s*$/.exec(res.stdout ?? "");
  const code = m ? Number(m[1]) : 0;
  if (res.status === 0 && (code === 200 || code === 201)) return { ok: true, code };
  const body = (res.stdout ?? "").replace(/\n__HTTP__\d+\s*$/, "").trim();
  const detail = redact(
    `${(res.stderr ?? "").trim() || body || "无输出"}`.replace(/\s+/g, " ").slice(0, 300),
  );
  return { ok: false, code, detail };
}

async function commitManifest(repo, branch, content, message) {
  const b64 = Buffer.from(content, "utf8").toString("base64");
  const existing = await api("GET", `/repos/${repo}/contents/${MANIFEST_PATH}`, {
    query: { ref: branch },
    allow404: true,
  });
  if (existing?.sha) {
    await api("PUT", `/repos/${repo}/contents/${MANIFEST_PATH}`, {
      json: { content: b64, message, sha: existing.sha, branch },
    });
  } else {
    await api("POST", `/repos/${repo}/contents/${MANIFEST_PATH}`, {
      json: { content: b64, message, branch },
    });
  }
  console.log(`已提交 ${MANIFEST_PATH}（${branch}）`);
}

export async function checkAnonymous(url, want = {}, delay = sleep) {
  // 跨洋链路偶发 TLS/连接中断（`fetch failed`）与 5xx：与已认证 api() 同口径重试 3 次
  // （2s/5s/10s）。2026-11-13 v5.22.1 finalize 两次都死在这一格的瞬时 fetch failed ——
  // 发布本身已成功，只是匿名校验没重试就把整条流水线判红。404/HTML 是"文件真不在"的
  // 信号，不重试（重试只是把失败拖长）。
  const backoff = [2000, 5000, 10000];
  let lastError = "";
  for (let attempt = 0; attempt < 4; attempt += 1) {
    let res;
    try {
      res = await fetch(url, { method: "HEAD", redirect: "follow", cache: "no-store" });
      if (res.status === 405 || res.status === 501) {
        res = await fetch(url, {
          method: "GET",
          redirect: "follow",
          headers: { Range: "bytes=0-0", "Cache-Control": "no-cache" },
        });
      }
    } catch (e) {
      lastError = `fetch failed：${e.message}`;
      if (attempt < 3) {
        await delay(backoff[attempt] ?? 10000);
        continue;
      }
      throw new Error(`匿名访问失败 ${url}：${lastError}`);
    }
    if ([502, 503, 504].includes(res.status) && attempt < 3) {
      lastError = `HTTP ${res.status}`;
      await delay(backoff[attempt] ?? 10000);
      continue;
    }
    const type = res.headers.get("content-type") || "";
    if (res.status !== 200 && res.status !== 206) {
      throw new Error(`匿名访问 ${url} 返回 HTTP ${res.status}`);
    }
    if (/text\/html/i.test(type)) {
      throw new Error(`匿名访问 ${url} 返回 HTML（多半是 404 页面），不是文件`);
    }
    const len = Number(res.headers.get("content-length") || 0);
    if (want.minBytes && len < want.minBytes) {
      throw new Error(`匿名访问 ${url} 的 content-length=${len}，小于 ${want.minBytes}`);
    }
    return { status: res.status, type, length: len };
  }
  throw new Error(`匿名访问失败 ${url}：${lastError}`);
}

async function verifyPublic({ repo, tag, manifest, assetsDir }) {
  const rawUrl = `https://gitee.com/${repo}/raw/master/${MANIFEST_PATH}`;
  let lastErr;
  for (let i = 0; i < 12; i += 1) {
    try {
      const res = await fetch(`${rawUrl}?t=${Date.now()}`, { cache: "no-store" });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const got = JSON.parse(await res.text());
      if (got.version !== manifest.version) {
        throw new Error(`公开清单版本 ${got.version} ≠ ${manifest.version}`);
      }
      // 桌面四平台是硬要求；Android 是可选平台（APK 没镜像就不写，客户端回退 GitHub）。
      for (const p of REQUIRED_PLATFORMS) {
        if (!got.platforms?.[p]?.url) throw new Error(`公开清单缺平台 ${p}`);
      }
      for (const p of REQUIRED_ANDROID_PLATFORMS) {
        if (got.platforms?.[p] && !got.platforms[p].url) throw new Error(`公开清单缺平台 ${p}`);
      }
      console.log(`公开清单可读：${rawUrl}（version ${got.version}）`);
      return got;
    } catch (e) {
      lastErr = e;
      console.log(`等待公开清单生效（第 ${i + 1} 次）：${e.message}`);
      await sleep(5000);
    }
  }
  throw new Error(`公开清单不可用：${lastErr?.message ?? "未知原因"}`);
}

/**
 * **Gitee 白名单逐个文件对齐**（2026-11-27 策略调整）。
 *
 * 只核 `skipReason === null` 的文件：Win/Mac 正常版（≤20MB）+ Android APK（≤20MB）
 * 及其签名。Linux 包、WebView2 内置包明确只走 GitHub，缺失不算失败，只记账。
 * 清单 `latest.json` 在 Gitee 是 commit 不是附件，跳过。
 */
async function verifyAllAssetsMirrored(repo, tag, filesByName, githubOnly) {
  const releases = await listAll(`/repos/${repo}/releases`);
  const rel = releases.find((r) => r.tag_name === tag);
  if (!rel) throw new Error(`Gitee 上没有 ${tag}（镜像未建）`);
  const attach = await listAll(`/repos/${repo}/releases/${rel.id}/attach_files`);
  const byName = new Map(attach.map((a) => [a.name, a]));
  const problems = [];
  let checked = 0;
  for (const [name, f] of filesByName) {
    if (name === "latest.json") continue;
    const reason = skipReason(name, f.size);
    if (reason) {
      githubOnly.push(`${name}：${reason}`);
      continue;
    }
    const a = byName.get(name);
    if (!a) {
      problems.push(`${name}：Gitee 缺`);
      continue;
    }
    checked += 1;
    // Gitee attach_files 的 size 字段在新旧版本里都有；缺了就只核存在性。
    if (typeof a.size === "number" && typeof f.size === "number" && a.size !== f.size) {
      problems.push(`${name}：大小 Gitee ${a.size} / GitHub ${f.size}`);
    }
  }
  if (problems.length) {
    throw new Error(
      `Gitee 白名单资产不一致（${problems.length} 项，已核 ${checked} 个一致）：\n  ${problems.join("\n  ")}\n` +
        // 2026-11-25 v7.2.11 现场：某平台「挂资产」晚于 prepare 的快照，现象是"分片全绿、finalize 说缺"。
        // 看到缺口正好是某个平台的全套，先确认该平台 Build 有没有重跑，再重跑本 workflow（已存在的不重传）。
        "提示：若缺口正好是某个平台的全套，多半是该平台刚重跑过、资产晚于本工作流的快照 —— " +
        "再跑一次本 workflow 补齐即可。",
    );
  }
  console.log(`  白名单逐个文件对齐：${checked} 个资产在 Gitee 全部存在且大小一致`);
  const uniq = [...new Set(githubOnly)];
  if (uniq.length > 0) {
    console.log(`  ℹ️ ${uniq.length} 个附件按策略只走 GitHub（Gitee 不承载）：`);
    console.log(`     ${uniq.join("\n     ")}`);
  }
}

async function verifyAssets(manifest, assetsDir, filesByName) {
  for (const [platform, entry] of Object.entries(manifest.platforms)) {
    const name = basenameFromUrl(entry.url);
    const local = filesByName.get(name);
    let head;
    try {
      head = await checkAnonymous(entry.url, { minBytes: 1 });
    } catch (e) {
      // 白名单里的资产匿名访问不到 = 真没传上去，直接判红；不再有「超 100MB 降级」这一档。
      throw e;
    }
    console.log(`  ${platform}: 匿名可达（HTTP ${head.status}，${head.type}）${name}`);
    if (!local) continue;
    // 至少完整下载一个桌面产物与一个 APK，字节级对齐本地（证明匿名下载拿到的是真文件）。
    const mustDownload =
      platform === "windows-x86_64" || platform === "android-aarch64";
    if (!mustDownload) continue;
    const res = await fetch(entry.url, { redirect: "follow", cache: "no-store" });
    if (!res.ok) throw new Error(`完整下载 ${name} 返回 HTTP ${res.status}`);
    const bytes = Buffer.from(await res.arrayBuffer());
    if (bytes.length !== local.size) {
      throw new Error(`${name} 大小不符：Gitee ${bytes.length}，本地 ${local.size}`);
    }
    const digest = crypto.createHash("sha256").update(bytes).digest("hex");
    if (digest !== local.sha256) {
      throw new Error(`${name} sha256 不符：Gitee ${digest}，本地 ${local.sha256}`);
    }
    console.log(`  ${platform}: 完整下载 ${bytes.length} 字节，sha256 与本地一致`);
    if (entry.sha256 && entry.sha256 !== digest) {
      throw new Error(`${name} 清单 sha256 与文件不符`);
    }
  }
}

function parseArgs(argv) {
  const arg = (name, fallback = "") => {
    const i = argv.indexOf(`--${name}`);
    return i >= 0 && argv[i + 1] ? argv[i + 1] : fallback;
  };
  const keepRaw = Number(arg("keep", String(DEFAULT_KEEP)));
  const keep = Number.isFinite(keepRaw) && keepRaw >= 1 ? Math.floor(keepRaw) : DEFAULT_KEEP;
  const mode = arg("mode", process.env.SYNC_MODE || "full");
  if (!["full", "prepare", "upload", "finalize"].includes(mode)) {
    throw new Error(`非法 mode：${mode}（可选 full/prepare/upload/finalize）`);
  }
  const shards = Math.max(1, Number(arg("shards", process.env.SHARDS || "1")) || 1);
  const shard = Number(arg("shard", process.env.SHARD || "0")) || 0;
  if (shard < 0 || shard >= shards) throw new Error(`非法 shard：${shard}/${shards}`);
  return {
    tag: arg("tag") || process.env.TAG || "",
    assetsDir: arg("assets-dir", process.env.ASSETS_DIR || "assets"),
    repo: arg("repo", process.env.GITEE_REPO || "fwdq/gosslan-releases"),
    githubRepo: process.env.GITHUB_REPO || "wenzo001/gosslan",
    keep,
    dryRun: argv.includes("--dry-run") || process.env.DRY_RUN === "1",
    mode,
    shard,
    shards,
  };
}

async function main(argv) {
  const { tag, assetsDir, repo, githubRepo, keep, dryRun, mode, shard, shards } = parseArgs(argv);
  setToken(process.env.GITEE_TOKEN || "");
  if (!TOKEN) throw new Error("缺少 GITEE_TOKEN");
  if (!/^v\d+\.\d+\.\d+$/.test(tag)) throw new Error(`非法 tag：${tag}`);
  if (!fs.existsSync(assetsDir)) throw new Error(`资产目录不存在：${assetsDir}`);

  const names = fs.readdirSync(assetsDir).filter((n) => fs.statSync(path.join(assetsDir, n)).isFile());
  const files = names.map((name) => {
    const full = path.join(assetsDir, name);
    const size = fs.statSync(full).size;
    return { name, path: full, size, sha256: sha256File(full) };
  });
  const filesByName = new Map(files.map((f) => [f.name, f]));

  const latestFile = path.join(assetsDir, "latest.json");
  if (!fs.existsSync(latestFile)) {
    throw new Error("资产目录缺 latest.json —— 先确认 GitHub Release 已发布");
  }
  const githubManifest = JSON.parse(fs.readFileSync(latestFile, "utf8"));

  // 先按白名单分出「Gitee 承载」与「只走 GitHub」，Android 清单只从承载集合里取 ——
  // 否则一个 >20MB 的 APK 会写进清单却传不上去，客户端下载 404。
  const uploads = [];
  const skipped = [];
  for (const f of files) {
    const reason = skipReason(f.name, f.size);
    if (reason) skipped.push({ ...f, reason });
    else uploads.push(f);
  }

  // 清单里的四个桌面平台必须**都在承载集合里**：包一旦超过 20MB 被白名单排除，
  // 清单还指向 Gitee 就等于把 404 推给客户端（v7.4.2 的形态）。这里提前失败，
  // 并说清是哪个包超限，而不是等到 finalize 的匿名 404 才红。
  const uploadNames = new Set(uploads.map((f) => f.name));
  for (const p of REQUIRED_PLATFORMS) {
    const src = githubManifest.platforms?.[p]?.url;
    if (!src) throw new Error(`GitHub 清单缺平台 ${p}`);
    const name = basenameFromUrl(src);
    if (!uploadNames.has(name)) {
      throw new Error(
        `桌面平台 ${p} 的包 ${name} 不在 Gitee 承载集合（超过 20MB？），清单不能指向 Gitee`,
      );
    }
  }

  const androidAssets = [];
  for (const f of uploads) {
    const platform = androidPlatformFor(f.name);
    if (platform) androidAssets.push({ platform, name: f.name, size: f.size, sha256: f.sha256 });
  }
  const manifest = buildGiteeManifest({ githubManifest, tag, repo, androidAssets });
  const manifestText = `${JSON.stringify(manifest, null, 2)}\n`;
  console.log(`待上传 ${uploads.length} 个文件，跳过 ${skipped.length} 个`);
  for (const s of skipped) console.log(`  跳过 ${s.name}（${s.size} 字节）：${s.reason}`);

  const branch = await ensureRepo(repo);
  const tags = await listAll(`/repos/${repo}/tags`);
  await ensureTag(repo, tag, branch, tags);

  // 无论本轮有没有跳过文件，都在 Gitee release 说明里写清承载范围 ——
  // CI 的下载预筛已经把 Linux/WebView2 排除了，`skipped` 在 CI 里通常是空的。
  const skippedNote =
    "\n\n> Gitee 仅镜像 Windows/macOS 正常版（≤20MB）与 Android APK（≤20MB）；" +
    "Linux 包与 WebView2 内置版请从 GitHub Release 下载。";
  const body =
    `${String(githubManifest.notes ?? "").trim()}\n\n---\n\n` +
    `Gitee 镜像：https://gitee.com/${repo}/releases/tag/${tag}\n` +
    `GitHub 原版：https://github.com/${githubRepo}/releases/tag/${tag}${skippedNote}`;
  const release = await ensureRelease(repo, tag, branch, body);

  if (mode === "prepare") {
    // 必须先腾空间再上传：旧版附件把 1GB 配额占满后，Gitee 会拒绝所有新二进制，
    // 而 finalize 又依赖上传成功，把清理放在那里会形成永远无法自愈的死锁。
    await pruneOldReleases(repo, tag, keep, dryRun);
    console.log(`prepare 完成：release ${tag}（id ${release.id}）就绪`);
    return;
  }

  // 现场（2026-11-07）：GitHub runner 直连 Gitee 上传只有 ~10KB/s，74MB 串行要两个多小时。
  // 单个进程 4 路并发只提到 ~15KB/s，判断是 per-IP 限速 ⇒ workflow 用多个 job（不同 runner IP）
  // 分片，每个分片再并发 3 路。`--shard i/n` 只上传 i % n 的文件，其它文件由别的分片负责。
  // 分片按**字节数装箱**（2026-11-24 实测修正）：原先 `i % shards` 轮询会把两个 ~100MB 的
  // AppImage 分进同一片、另一片只拿一堆小文件 ⇒ 关键路径永远是"两个大文件串行"。
  // 现在按大小降序贪心装进当前最空的一片，让每个大文件各占一片。
  const buckets = Array.from({ length: Math.max(1, shards) }, () => ({ files: [], bytes: 0 }));
  for (const f of [...uploads].sort((a, b) => b.size - a.size)) {
    buckets.sort((a, b) => a.bytes - b.bytes);
    buckets[0].files.push(f);
    buckets[0].bytes += f.size;
  }
  const mine = buckets[shard]?.files ?? [];
  if (shards > 1) {
    console.log(
      `分片 ${shard}/${shards}：本片 ${mine.length} 个文件、共 ${buckets[shard]?.bytes ?? 0} 字节`,
    );
  }

  if (mode !== "finalize") {
    /**
     * 传一个文件。三道关（2026-11-24 实测重写）：
     *
     * 1. **先看远端**：同大小直接跳过（并发的另一片/上一次 run 已经传好，不重复传）；
     * 2. **每片串行**：原先 12 片 × 3 并发 = 36 路，把 Gitee 单连接压到 ~2KB/s
     *    （7.8MB 传 56 分钟最后 HTTP 400）。并发越高越慢 ⇒ 每片串行拿满带宽；
     * 3. **失败分类重试**：400/409/422 多半是「同名附件已存在」（并发腿刚传好，或半截残留）
     *    —— 先核远端大小：一致就认，不一致就删同名再试；5xx/超时按退避重试。
     */
    async function uploadOne(f, releaseId) {
      const remote = publicAssetSize(repo, tag, f.name);
      if (remote === f.size) {
        console.log(`  已存在且大小一致，跳过 ${f.name}（${f.size} 字节）`);
        return;
      }
      const ATTEMPTS = 3;
      let last = "";
      for (let attempt = 1; attempt <= ATTEMPTS; attempt += 1) {
        console.log(`  开始上传 ${f.name}（${f.size} 字节，第 ${attempt}/${ATTEMPTS} 次）`);
        const r = uploadAssetOnce(repo, releaseId, f.name, f.path);
        if (r.ok) {
          console.log(`  已上传 ${f.name}（${f.size} 字节）`);
          return;
        }
        last = `HTTP ${r.code || "-"}：${r.detail}`;
        if ([400, 409, 422].includes(r.code)) {
          const now = publicAssetSize(repo, tag, f.name);
          if (now === f.size) {
            console.log(`  远端已有同大小附件，认它：${f.name}`);
            return;
          }
          const list = await listAll(`/repos/${repo}/releases/${releaseId}/attach_files`);
          const old = list.find((a) => a.name === f.name);
          if (old) {
            await api("DELETE", `/repos/${repo}/releases/${releaseId}/attach_files/${old.id}`).catch(
              () => {},
            );
            console.log(`  删除同名旧附件后重试：${f.name}`);
          }
        }
        if (attempt < ATTEMPTS) {
          const waitMs = 20000 * attempt;
          console.log(`  等 ${waitMs / 1000}s 后重试：${f.name}`);
          await new Promise((r2) => setTimeout(r2, waitMs));
        }
      }
      throw new Error(`上传 ${f.name} 失败（${ATTEMPTS} 次）：${last}`);
    }

    // **单片尽量传完**：一个文件挂了不打断后面的（原先直接抛 ⇒ 该片剩下的一律不传，
    // 一次 run 的产出最少化）。缺口由 finalize 的 verifyAllAssetsMirrored 逐个点名。
    // 能走到这里的文件都已过 `skipReason` 白名单（最大 20MB），不需要再按体积二次筛选。
    const failures = [];
    for (const f of mine) {
      try {
        await uploadOne(f, release.id);
      } catch (e) {
        failures.push(e.message);
        console.error(`✗ ${e.message}`);
      }
    }
    if (failures.length > 0) {
      console.error(
        `分片 ${shard}/${shards}：${failures.length} 个文件失败（其余已传完；缺口由 finalize 逐个点名）`,
      );
      process.exitCode = 1;
    }

    if (mode === "upload") {
      console.log(`upload 分片 ${shard}/${shards} 完成`);
      return;
    }
  }

  // ★ 顺序是安全边界（2026-11-27 v7.4.2 事故）：先把资产验齐，再提交清单。
  //   旧顺序先 commit 再 verify ⇒ 资产没传全时清单已经指向 404，客户端看到「有更新」却下载失败。
  const githubOnly = [];
  await verifyAllAssetsMirrored(repo, tag, filesByName, githubOnly);
  console.log("匿名校验固定清单与附件：");
  await verifyAssets(manifest, assetsDir, filesByName);

  // 资产全部通过后才推进公开清单；失败时保留上一版，客户端最多「暂无更新」。
  await commitManifest(
    repo,
    branch,
    manifestText,
    `chore(release): latest.json ${tag}（Gitee 固定清单）`,
  );
  await verifyPublic({ repo, tag, manifest, assetsDir });

  const plan = await pruneOldReleases(repo, tag, keep, dryRun);

  console.log(
    `完成：${tag} 已同步到 Gitee；上传 ${uploads.length}，跳过 ${skipped.length}，清理 ${dryRun ? "0（dry-run）" : plan.remove.length}`,
  );
}

const invokedDirectly =
  process.argv[1] && path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url));
if (invokedDirectly) {
  main(process.argv.slice(2)).catch((e) => {
    console.error(`✗ ${redact(e?.message ?? e)}`);
    process.exit(1);
  });
}
