/**
 * Windows 测试壳的清单环境（`RUSTFLAGS` + `mt.exe` 路径）—— 共用模块。
 *
 * ## 为什么需要
 *
 * Windows 的 Rust 测试壳没有 tauri-build 给正式二进制嵌的那份清单，而 `rfd`
 * （tauri-plugin-dialog）静态导入了只有 Common-Controls **v6** 才有的
 * `comctl32!TaskDialogIndirect` ⇒ 加载期 0xc0000139、零测试输出（2026-10-23 CI 诊断点名）。
 * 只给「Rust 单测」这一步把 `windows-test.manifest` 合并进测试壳。
 *
 * ## 为什么抽成共用模块
 *
 * 有两个入口都会编译/加载同一个测试壳：
 *   · `scripts/verify.mjs` 的「Rust 单测」与「测试清单守卫（Rust）」两步；
 *   · `scripts/check-test-manifest.mjs` 自己 `execFileSync("cargo", …)` 取 `--list` 时。
 * 只用前者、漏掉后者的话，裸跑守卫脚本仍然会撞 0xc0000139（2026-12-06 实测）。
 * 两处必须用**同一份**构造逻辑，所以抽到这里。
 *
 * ## 约束（来自实测，别改回去）
 *
 *   · 只在 Windows 生效，其它平台返回 `undefined`；
 *   · 调用方环境里已有同款 `RUSTFLAGS` 时**不重复拼接**（重复的 `-C link-arg` 会把链接打红）；
 *   · `mt.exe` 是 link.exe 合并 `/MANIFESTINPUT` 时自己找的工具，SDK 的 x64 bin
 *     不一定在 rustc 继承的 PATH 上，所以这里主动补一节；
 *   · 不能写进 build.rs 的 `cargo:rustc-link-arg-tests`：本包没有 `[[test]]` 目标，
 *     cargo 会直接判 `invalid instruction … does not have a test target`（实测过一次，全红）。
 */

import { existsSync, readdirSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

/** 与 `verify.mjs` 里 `-- lib` 的说明配套：清单以 /MANIFESTINPUT 合并、结果嵌入。 */
const manifestFlags = (manifest) =>
  `-C link-arg=/MANIFEST:EMBED -C link-arg=/MANIFESTINPUT:${manifest}`;

/**
 * 构造只在 Windows 上需要的测试壳环境变量。
 *
 * @param {{ root?: string }} [opts]
 *   `root` 是仓库根；不传时按本文件位置（`scripts/lib/`）向上两级推出。
 * @returns {{ RUSTFLAGS?: string, PATH?: string } | undefined}
 *   非 Windows 返回 `undefined`；Windows 上返回可直接与 `process.env` 合并的补丁。
 */
export function windowsTestLinkEnv({ root } = {}) {
  if (process.platform !== "win32") return undefined;

  const repoRoot =
    root ?? path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");
  const manifest = path.join(repoRoot, "src-tauri", "windows-test.manifest");
  const env = {};

  // 调用方已经带了同款清单参数就别再拼第二份（重复的 -C link-arg 会把链接打红）。
  const current = process.env.RUSTFLAGS ?? "";
  const hasManifestFlags =
    current.includes("/MANIFEST:EMBED") &&
    /\/MANIFESTINPUT:\S*windows-test\.manifest/i.test(current);
  if (!hasManifestFlags) {
    env.RUSTFLAGS = `${current ? `${current} ` : ""}${manifestFlags(manifest)}`;
  }

  try {
    const kits = path.join(
      process.env["ProgramFiles(x86)"] || "C:\\Program Files (x86)",
      "Windows Kits",
      "10",
      "bin",
    );
    const hit = readdirSync(kits)
      .sort()
      .reverse()
      .map((v) => path.join(kits, v, "x64"))
      .find((d) => existsSync(path.join(d, "mt.exe")));
    if (hit && !(process.env.PATH ?? "").split(path.delimiter).includes(hit)) {
      env.PATH = `${hit}${path.delimiter}${process.env.PATH ?? ""}`;
    }
  } catch {
    // 找不到就让 link.exe 自己报错，这里不把它吞成"成功"。
  }

  return env;
}
