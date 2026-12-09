// 更新状态机的行为真值表：离线/超时/取消/重复点击/下载失败/安装/稍后。
// 跑法：node --test src/utils/updater.test.ts
import test from "node:test";
import assert from "node:assert/strict";
import {
  createUpdaterService,
  UPDATER_CANCELLED,
  type DownloadEvent,
  type UpdateInfo,
  type UpdaterAdapter,
} from "../updater/service.ts";
import {
  ONLINE_CHECK_INTERVAL_MS,
  OFFLINE_CHECK_INTERVAL_MS,
  autoUpdateDelayMs,
  shouldAutoCheck,
} from "../updater/schedule.ts";

const INFO: UpdateInfo = {
  currentVersion: "5.4.1",
  version: "5.5.0",
  notes: "notes",
  publishedAt: 1_700_000_000,
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function fake(overrides: Partial<UpdaterAdapter> = {}) {
  const calls = {
    check: 0,
    checkSource: 0,
    setSourcePref: 0,
    download: 0,
    cancel: 0,
    install: 0,
    close: 0,
    recheck: 0,
  };
  const adapter: UpdaterAdapter = {
    check: async () => {
      calls.check += 1;
      return overrides.check ? overrides.check() : null;
    },
    ...(overrides.checkSource
      ? {
          checkSource: async (source: string) => {
            calls.checkSource += 1;
            return overrides.checkSource!(source);
          },
        }
      : {}),
    ...(overrides.setSourcePref
      ? {
          setSourcePref: async (source: string) => {
            calls.setSourcePref += 1;
            return overrides.setSourcePref!(source);
          },
        }
      : {}),
    download: (onEvent) => {
      calls.download += 1;
      return overrides.download ? overrides.download(onEvent) : Promise.resolve();
    },
    cancel: async () => {
      calls.cancel += 1;
      if (overrides.cancel) await overrides.cancel();
    },
    // 只有调用方给了实现时才挂：`install()` 里是 `if (adapter.recheckReady)` 判断的，
    // 而"没有这个能力的老适配器"正是要覆盖的一格。
    ...(overrides.recheckReady
      ? {
          recheckReady: async () => {
            calls.recheck += 1;
            return overrides.recheckReady!();
          },
        }
      : {}),
    install: async () => {
      calls.install += 1;
      if (overrides.install) await overrides.install();
    },
    close: async () => {
      calls.close += 1;
      if (overrides.close) await overrides.close();
    },
  };
  return { adapter, calls };
}

function service(
  adapter: UpdaterAdapter,
  checkTimeoutMs = 100,
  extra: { slowWindowMs?: number; slowMinBytes?: number; isOffline?: () => boolean } = {},
) {
  return createUpdaterService(adapter, { currentVersion: "5.4.1", checkTimeoutMs, ...extra });
}

test("发现新版本：进入 available，并保留版本/说明/时间", async () => {
  const { adapter } = fake({ check: async () => INFO });
  const s = service(adapter);
  await s.check(true);
  assert.equal(s.state.phase, "available");
  assert.deepEqual(s.state.info, INFO);
  assert.equal(s.state.error, null);
});

test("手动检查无更新 → up-to-date；自动检查无更新 → 静默 idle", async () => {
  const { adapter } = fake({ check: async () => null });
  const manual = service(adapter);
  await manual.check(true);
  assert.equal(manual.state.phase, "up-to-date");
  const auto = service(adapter);
  await auto.check(false);
  assert.equal(auto.state.phase, "idle");
  assert.equal(auto.state.error, null);
});

test("自动策略：公网 30 分钟检查，明确离线退避 6 小时；忙碌/已有卡片不重复查", () => {
  assert.equal(autoUpdateDelayMs(true), ONLINE_CHECK_INTERVAL_MS);
  assert.equal(autoUpdateDelayMs(null), ONLINE_CHECK_INTERVAL_MS);
  assert.equal(autoUpdateDelayMs(false), OFFLINE_CHECK_INTERVAL_MS);
  for (const phase of ["idle", "up-to-date", "error"] as const) assert.equal(shouldAutoCheck(phase), true);
  for (const phase of ["checking", "available", "downloading", "ready", "installing"] as const) {
    assert.equal(shouldAutoCheck(phase), false, `${phase} 时不该再发起自动检查`);
  }
});

test("公网探测结果：清单请求成功记为可达，失败/明确离线记为不可达", async () => {
  const ok = service(fake({ check: async () => null }).adapter);
  assert.equal(ok.lastCheckReachable(), null);
  await ok.check(false);
  assert.equal(ok.lastCheckReachable(), true);

  const bad = service(fake({ check: async () => { throw new Error("network"); } }).adapter);
  await bad.check(false);
  assert.equal(bad.lastCheckReachable(), false);

  const offline = service(fake().adapter, 100, { isOffline: () => true });
  await offline.check(false);
  assert.equal(offline.lastCheckReachable(), false);
});

test("稍后：自动周期检查不把同一版本重新弹出来，手动检查仍可重新查看", async () => {
  const { adapter, calls } = fake({ check: async () => INFO });
  const s = service(adapter);
  await s.check(true);
  s.dismiss();
  await s.check(false);
  assert.equal(calls.check, 2);
  assert.equal(s.state.phase, "idle");
  assert.equal(s.state.info, null);
  assert.equal(s.state.dismissedVersion, INFO.version);
  await s.check(true);
  assert.equal(s.state.phase, "available");
  assert.equal(s.state.dismissedVersion, null);
});

test("离线/网络失败：手动给可读错误，自动检查静默（不弹窗、不写 error）", async () => {
  const { adapter } = fake({
    check: async () => {
      throw new Error("dns error: network unreachable");
    },
  });
  const manual = service(adapter);
  await manual.check(true);
  assert.equal(manual.state.phase, "error");
  assert.equal(manual.state.error, "network");

  const auto = service(adapter);
  await auto.check(false);
  assert.equal(auto.state.phase, "idle");
  assert.equal(auto.state.error, null);
});

test("明确离线：一次请求都不发（手动给 network、自动静默），且留 checkedAt", async () => {
  // 2026-11-20 用户的前置原则：注定失败的加载直接截停。判据注入，不靠改写全局 navigator。
  const offline = () => true;
  const manualCase = fake({ check: async () => INFO });
  const s = service(manualCase.adapter, 100, { isOffline: offline });
  await s.check(true);
  assert.equal(manualCase.calls.check, 0, "断网时仍发了请求 ⇒ 前置没截停");
  assert.equal(s.state.phase, "error");
  assert.equal(s.state.error, "network");
  assert.ok(s.state.checkedAt, "截停也要留 checkedAt，否则界面显示成「从未检查」");

  const autoCase = fake({ check: async () => INFO });
  const auto = service(autoCase.adapter, 100, { isOffline: offline });
  await auto.check(false);
  assert.equal(autoCase.calls.check, 0);
  assert.equal(auto.state.phase, "idle", "自动检查断网要静默回 idle（与真实失败同一口径）");
  assert.equal(auto.state.error, null);
});

test("检查请求超时：在时限内结束，手动显示 timeout，自动静默", async () => {
  const hang = new Promise<UpdateInfo | null>(() => {});
  const { adapter } = fake({ check: () => hang });
  const manual = service(adapter, 10);
  const started = Date.now();
  await manual.check(true);
  assert.ok(Date.now() - started < 1000, "超时必须有限，不能挂住");
  assert.equal(manual.state.phase, "error");
  assert.equal(manual.state.error, "timeout");

  const auto = service(adapter, 10);
  await auto.check(false);
  assert.equal(auto.state.phase, "idle");
  assert.equal(auto.state.error, null);
});

test("重复点击检查：单飞，只发一次请求，两次调用拿到同一个结果", async () => {
  const d = deferred<UpdateInfo | null>();
  const { adapter, calls } = fake({ check: () => d.promise });
  const s = service(adapter);
  const a = s.check(true);
  const b = s.check(true);
  assert.equal(calls.check, 1, "第二次点击不能新建任务");
  d.resolve(INFO);
  await Promise.all([a, b]);
  assert.equal(s.state.phase, "available");
  assert.equal(calls.check, 1);
});

test("下载进度：Started/Progress/Finished 累加，完成后 ready", async () => {
  const { adapter, calls } = fake({
    check: async () => INFO,
    download: async (onEvent: (e: DownloadEvent) => void) => {
      onEvent({ event: "Started", data: { contentLength: 1000 } });
      onEvent({ event: "Progress", data: { chunkLength: 400 } });
      onEvent({ event: "Progress", data: { chunkLength: 600 } });
      onEvent({ event: "Finished" });
    },
  });
  const s = service(adapter);
  await s.check(true);
  await s.download();
  assert.equal(calls.download, 1);
  assert.equal(s.state.phase, "ready");
  assert.equal(s.state.downloaded, 1000);
  assert.equal(s.state.total, 1000);
});

test("下载中途换线（再次 Started）：进度归零，不把两条线路的字节叠加", async () => {
  // 后端 `updater_download` 在一条线路失败后会换下一条并重发 Started；前端必须把它
  // 当成「重新开始」，否则 400 + 600 会显示成 1000/1000（实际第二条只下了 600）。
  const { adapter } = fake({
    check: async () => INFO,
    download: async (onEvent: (e: DownloadEvent) => void) => {
      onEvent({ event: "Started", data: { contentLength: 1000 } });
      onEvent({ event: "Progress", data: { chunkLength: 400 } });
      onEvent({ event: "Started", data: { contentLength: 1000 } });
      onEvent({ event: "Progress", data: { chunkLength: 600 } });
      onEvent({ event: "Finished" });
    },
  });
  const s = service(adapter);
  await s.check(true);
  await s.download();
  assert.equal(s.state.phase, "ready");
  assert.equal(s.state.total, 1000);
  assert.equal(s.state.downloaded, 600, "第二次 Started 后必须从 0 重新累计");
});

test("重复点击下载：单飞；下载完成后才允许安装", async () => {
  const d = deferred<void>();
  const { adapter, calls } = fake({
    check: async () => INFO,
    download: () => d.promise,
  });
  const s = service(adapter);
  await s.check(true);
  const a = s.download();
  const b = s.download();
  assert.equal(calls.download, 1);
  assert.equal(s.state.phase, "downloading");
  d.resolve();
  await Promise.all([a, b]);
  assert.equal(s.state.phase, "ready");
  await s.install();
  assert.equal(calls.install, 1);
});

test("取消下载：适配器真收到 cancel，下载以 CANCEL 结束，回到可重试状态", async () => {
  const d = deferred<void>();
  const { adapter, calls } = fake({
    check: async () => INFO,
    download: () => d.promise,
    cancel: async () => {
      d.reject(new Error(UPDATER_CANCELLED));
    },
  });
  const s = service(adapter);
  await s.check(true);
  const downloading = s.download();
  await Promise.resolve();
  await s.cancel();
  await downloading;
  assert.equal(calls.cancel, 1);
  assert.equal(s.state.phase, "available");
  assert.equal(s.state.error, null);
  // 取消后还能重新下载。
  const second = fake({
    check: async () => INFO,
    download: async () => {},
  });
  const s2 = service(second.adapter);
  await s2.check(true);
  await s2.download();
  assert.equal(s2.state.phase, "ready");
});

test("下载失败：错误可读，保留更新信息以便重试", async () => {
  const { adapter } = fake({
    check: async () => INFO,
    download: async () => {
      throw new Error("签名校验失败 signature mismatch");
    },
  });
  const s = service(adapter);
  await s.check(true);
  await s.download();
  assert.equal(s.state.phase, "error");
  assert.equal(s.state.error, "signature");
  assert.equal(s.state.info?.version, "5.5.0");
});

test("清单版本不高于当前：拒绝并显示 downgrade（不能落到笼统的 unknown）", async () => {
  const { adapter } = fake({
    check: async () => {
      throw new Error(
        "code=UPDATER_DOWNGRADE_BLOCKED：清单版本 5.4.0 不高于当前 5.4.1，已拒绝（禁止降级）",
      );
    },
  });
  const s = service(adapter);
  await s.check(true);
  assert.equal(s.state.phase, "error");
  assert.equal(s.state.info, null, "被拒的版本不许留在界面上（否则还能点下载）");
  assert.equal(s.state.error, "downgrade");
});

test("稍后：释放后端资源、清掉更新卡片，不留下继续下载的任务", async () => {
  const { adapter, calls } = fake({ check: async () => INFO });
  const s = service(adapter);
  await s.check(true);
  s.dismiss();
  assert.equal(calls.close, 1);
  assert.equal(s.state.info, null);
  assert.equal(s.state.phase, "idle");
  assert.equal(s.state.dismissedVersion, "5.5.0");
});

test("安装：把当前版本推进到新版本；失败则回到 error 且不谎报成功", async () => {
  const { adapter, calls } = fake({
    check: async () => INFO,
    download: async () => {},
  });
  const s = service(adapter);
  await s.check(true);
  await s.download();
  await s.install();
  assert.equal(calls.install, 1);
  assert.equal(s.state.phase, "up-to-date");
  assert.equal(s.state.currentVersion, "5.5.0");

  const bad = fake({
    check: async () => INFO,
    download: async () => {},
    install: async () => {
      throw new Error("install failed");
    },
  });
  const s2 = service(bad.adapter);
  await s2.check(true);
  await s2.download();
  await s2.install();
  assert.equal(s2.state.phase, "error");
  assert.equal(s2.state.error, "unknown");
});

// ---------------- 跨窗口恢复（B5）：重开的窗口按后端快照补齐 ----------------

/**
 * `restore()` 守住的是"设置窗重开不装失忆"这件事的产品行为：
 * 以前每窗口一份 UI 状态、下载在后端全局跑 ⇒ 重开只看到"检查更新"。
 * 四条边界缺一不可：下载中要恢复、下完要恢复、**本窗口更细的进度不许被粗快照盖掉**、
 * 终态/未知相位不该把本窗口拖出 idle。
 */
test("恢复：downloading 快照 ⇒ 相位与已下字节都对上", () => {
  const svc = service(fake().adapter);
  svc.restore({ phase: "downloading", downloaded: 40, total: 100, version: "5.5.0" });
  assert.equal(svc.state.phase, "downloading");
  assert.equal(svc.state.downloaded, 40);
  assert.equal(svc.state.total, 100);
  assert.equal(svc.state.info?.version, "5.5.0", "目标版本要跟着恢复（卡片上显示的就是它）");
});

test("恢复：ready 快照 ⇒ 已下字节补到 total（安装按钮才有意义）", () => {
  const svc = service(fake().adapter);
  svc.restore({ phase: "ready", downloaded: 0, total: 512, version: "5.5.0" });
  assert.equal(svc.state.phase, "ready");
  assert.equal(svc.state.downloaded, 512);
});

test("恢复：本窗口已经在跑（非 idle）时**不许**被粗快照覆盖", async () => {
  // 用"检查到更新"把本窗口推进到非 idle（available）——那之后它的 info 才是权威。
  const svc = service(fake({ check: async () => INFO }).adapter);
  await svc.check(true);
  assert.equal(svc.state.phase, "available");
  svc.restore({ phase: "downloading", downloaded: 0, total: 999, version: "9.9.9" });
  assert.equal(svc.state.phase, "available", "相位不许被粗快照改写");
  assert.equal(svc.state.info?.version, INFO.version, "粗粒度快照不许盖掉本窗口更细的读数");
});

test("恢复：终态/未知相位不把本窗口拖出 idle", () => {
  // `failed` 只在**有已下载字节**时才恢复（见下面那格）；这里用 downloaded=0 的检查失败。
  for (const phase of ["idle", "checking", "cancelled", "unsupported"]) {
    const svc = service(fake().adapter);
    svc.restore({ phase, downloaded: 10, total: 20, version: "5.5.0" });
    assert.equal(svc.state.phase, "idle", `${phase} 不该被恢复成一个可交互的中间态`);
  }
  const svc = service(fake().adapter);
  svc.restore({ phase: "failed", downloaded: 0, total: null, version: null, error: "network" });
  assert.equal(svc.state.phase, "idle", "检查失败（没有已下载字节）不恢复，离线是常态");
});

/**
 * 下载**中途**失败要能恢复（负责人 2026-10-29：「下载到一半也要处理」）：
 * 用户关掉设置窗再打开，得看见"上次下到哪、重试要重来"，而不是一片空白。
 */
test("恢复：下载中途失败（有已下载字节）⇒ error 态并带上进度与原因", () => {
  const svc = service(fake().adapter);
  svc.restore({ phase: "failed", downloaded: 40, total: 100, version: "5.5.0", error: "连接被重置" });
  assert.equal(svc.state.phase, "error");
  assert.equal(svc.state.downloaded, 40);
  assert.equal(svc.state.total, 100);
  assert.equal(svc.state.error, "network", "后端原始错误要折成可展示的错误码");
  assert.equal(svc.state.info?.version, "5.5.0");
});

// ---------------- 跨重启的更新意图（#34） ----------------

/**
 * 后端把持久意图灌回 `UpdaterStatus.resumable` 后，重开的设置窗要直接显示下载卡片，
 * 而不是只留一个"检查更新"按钮。进度归零：字节不会跟着进程活下来。
 * A/B 对照只差这一格 —— 没有它时 idle 快照必须保持 idle。
 */
test("恢复：idle + resumable ⇒ 显示可用更新卡片，进度归零", () => {
  const svc = service(fake().adapter);
  svc.restore({ phase: "idle", downloaded: 0, total: null, version: "5.26.0", resumable: true });
  assert.equal(svc.state.phase, "available");
  assert.equal(svc.state.info?.version, "5.26.0");
  assert.equal(svc.state.downloaded, 0);
  assert.equal(svc.state.total, null);

  const plain = service(fake().adapter);
  plain.restore({ phase: "idle", downloaded: 0, total: null, version: "5.26.0", resumable: false });
  assert.equal(plain.state.phase, "idle", "对照：没有恢复意图时不许凭空造一张卡片");
});

test("恢复：checking / cancelled / unsupported 相位不许被当成可用更新", () => {
  for (const phase of ["checking", "cancelled", "unsupported"]) {
    const svc = service(fake().adapter);
    svc.restore({ phase, downloaded: 0, total: null, version: "5.26.0", resumable: true });
    assert.equal(svc.state.phase, "idle", `${phase} 不该被恢复成 available`);
    assert.equal(svc.state.info, null, `${phase} 不该挂出下载按钮`);
  }
});

// ---------------- 更新来源：慢速只提示 / 手动切换 / 失败自动兜底 ----------------

test("下载迟迟没有字节只亮换源入口，不擅自丢掉在飞的包", async () => {
  const gate = deferred<void>();
  const slow = fake({
    check: async () => INFO,
    checkSource: async () => INFO,
    download: () => gate.promise,
  });
  const svc = service(slow.adapter, 100, { slowWindowMs: 10, slowMinBytes: 1000 });
  await svc.check(true);
  const flying = svc.download();
  await new Promise((r) => setTimeout(r, 30));
  assert.equal(svc.state.slow, true, "慢链路必须给出可点的换源入口");
  assert.equal(slow.calls.checkSource, 0, "慢速只提示，不许自动切源");
  gate.resolve();
  await flying;
  assert.equal(svc.state.phase, "ready");
  assert.equal(svc.state.slow, false, "下载收尾后提示不该留着");

  // 对照：同样时间内有足够字节 ⇒ 不该报慢。少了这一路，"永远置 true" 也能让上面绿。
  const gate2 = deferred<void>();
  const fast = fake({
    check: async () => INFO,
    download: (onEvent) => {
      onEvent({ event: "Progress", data: { chunkLength: 2000 } });
      return gate2.promise;
    },
  });
  const svc2 = service(fast.adapter, 100, { slowWindowMs: 10, slowMinBytes: 1000 });
  await svc2.check(true);
  const flying2 = svc2.download();
  await new Promise((r) => setTimeout(r, 30));
  assert.equal(svc2.state.slow, false, "有字节就不该报慢");
  gate2.resolve();
  await flying2;
});

test("手动切源：只查那一个端点，来源落到可查询状态上", async () => {
  const f = fake({ checkSource: async () => INFO });
  const svc = service(f.adapter);
  await svc.switchSource("gitee");
  assert.equal(f.calls.checkSource, 1);
  assert.equal(svc.state.source, "gitee");
  assert.equal(svc.state.phase, "available");
  assert.equal(svc.state.info?.version, INFO.version);
  assert.equal(svc.state.slow, false);
});

test("用户显式选源：走「记住」那条路（落盘），不是只换这一次", async () => {
  const f = fake({
    checkSource: async () => INFO,
    setSourcePref: async () => INFO,
  });
  const svc = service(f.adapter);
  await svc.chooseSource("gitee");
  assert.equal(f.calls.setSourcePref, 1, "用户点的源必须被记住（下次默认用它）");
  assert.equal(f.calls.checkSource, 0, "记住那条路已经是同一次查清单，不该再走临时切源");
  assert.equal(svc.state.source, "gitee");
  assert.equal(svc.state.phase, "available");
});

test("恢复快照带来源（自动模式回写实际命中的那一家）", () => {
  const svc = service(fake().adapter);
  svc.restore({
    phase: "idle",
    downloaded: 0,
    total: null,
    version: null,
    source: "gitee",
  });
  assert.equal(svc.state.source, "gitee");
});

test("显式选源必须严格：下载失败后不自动换源，只把错误交给界面", async () => {
  let downloads = 0;
  const f = fake({
    check: async () => INFO,
    checkSource: async () => INFO,
    download: async () => {
      downloads += 1;
      throw new Error("network unreachable");
    },
  });
  const svc = service(f.adapter);
  svc.restore({
    phase: "idle",
    downloaded: 0,
    total: null,
    version: null,
    source: "github",
  });
  await svc.check(true);
  assert.equal(svc.state.phase, "available");
  await svc.download();
  await new Promise((r) => setTimeout(r, 30));
  assert.equal(f.calls.checkSource, 0, "显式选 GitHub 时不许偷偷改查 Gitee");
  assert.equal(downloads, 1, "不许自动整包重下");
  assert.equal(svc.state.source, "github", "来源必须停在用户选的那个");
  assert.equal(svc.state.phase, "error");
  assert.equal(svc.state.error, "network", "网络类失败要如实标成 network");
});

test("源上缺包（404）必须与网络失败区分开", async () => {
  const f = fake({
    check: async () => INFO,
    download: async () => {
      throw new Error("下载 Gosslan_7.4.2_x64-setup.exe 返回 HTTP 404");
    },
  });
  const svc = service(f.adapter);
  await svc.check(true);
  await svc.download();
  assert.equal(svc.state.phase, "error");
  assert.equal(svc.state.error, "asset-missing", "404 是源上缺包，不是网络不可用");
});

/**
 * 装之前复查（负责人 2026-10-29）：下载可能花几十分钟，期间可能又发了新版。
 * 三格必须同时成立：清单更高 ⇒ 不装、回 available、带 notice；清单不高 ⇒ 照装；
 * 复查本身失败 ⇒ 也照装（网络抖一下不能让人永远装不上）。
 */
test("安装前复查：清单出现更高版本 ⇒ 不装，回 available 并提示那份已作废", async () => {
  const newer: UpdateInfo = { ...INFO, version: "5.6.0" };
  const f = fake({
    check: async () => INFO,
    download: async () => {},
    recheckReady: async () => newer,
  });
  const svc = service(f.adapter);
  await svc.check(true);
  await svc.download();
  assert.equal(svc.state.phase, "ready");
  await svc.install();
  assert.equal(f.calls.install, 0, "发现更高版本时**不许**安装手里那份");
  assert.equal(svc.state.phase, "available");
  assert.equal(svc.state.info?.version, "5.6.0");
  assert.equal(svc.state.notice, "superseded");
  assert.equal(svc.state.downloaded, 0, "旧字节已丢弃 ⇒ 进度归零");
});

test("安装前复查：清单没有更高版本 ⇒ 正常安装，notice 清空", async () => {
  const f = fake({ check: async () => INFO, recheckReady: async () => null });
  const svc = service(f.adapter);
  await svc.check(true);
  await svc.download();
  await svc.install();
  assert.equal(f.calls.install, 1, "复查没发现更高版本时必须继续安装");
  assert.equal(svc.state.notice, null);
});

test("安装前复查：复查本身失败 ⇒ 不拦安装（网络抖动不能让人永远装不上）", async () => {
  const f = fake({
    check: async () => INFO,
    recheckReady: async () => {
      throw new Error("network down");
    },
  });
  const svc = service(f.adapter);
  await svc.check(true);
  await svc.download();
  await svc.install();
  assert.equal(f.calls.install, 1);
});

test("没有复查能力的适配器（老壳）照旧能装", async () => {
  const f = fake({ check: async () => INFO });
  const svc = service(f.adapter);
  await svc.check(true);
  await svc.download();
  await svc.install();
  assert.equal(f.calls.install, 1);
  assert.equal(f.calls.recheck, 0);
});

/** 复查发现更高版本后，下一次"检查"不能继续挂着"已作废"的提示（否则用户以为还得再点一次）。 */
test("安装前复查：重新检查会清掉 superseded 提示", async () => {
  const newer: UpdateInfo = { ...INFO, version: "5.6.0" };
  const f = fake({ check: async () => INFO, recheckReady: async () => newer });
  const svc = service(f.adapter);
  await svc.check(true);
  await svc.download();
  await svc.install();
  assert.equal(svc.state.notice, "superseded");
  await svc.check(true);
  assert.equal(svc.state.notice, null);
});
