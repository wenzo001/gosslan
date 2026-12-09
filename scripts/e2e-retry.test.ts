/**
 * `scripts/e2e-logtail.mjs` 的文件系统操作判据自证。
 *
 * 为什么要有这条测试：2026-12-09 的 100 轮长跑里，第 43 轮**测试本身已经打印了
 * 「✅ 多实例 E2E 全绿（25 条断言）」**，却在收尾"恢复用户原有实例库"时抛
 * `UNKNOWN (errno -4094)`（Windows 上覆盖被本进程 SQLite 句柄占着的 `gosslan-1.db-shm`），
 * 把一轮全绿记成失败、并让后面 57 轮全部白跑。修法两条：
 *   ① `withBusyRetry` 把 `UNKNOWN`/`errno -4094` 并入"占用类"重试（本测试直接钉住它）；
 *   ② 收尾前先关掉 harness 自己打开的 SQLite 句柄（在 `e2e-multi-instance.mjs` 的 `closeTrackedDbs`）。
 *
 * 这里只测**纯函数**：不碰磁盘、不启应用。非占用类错误必须一次就上抛 ——
 * 否则真错误会被"重试成成功"，那是比漏重试更坏的假绿。
 */
import assert from "node:assert/strict";
import test from "node:test";
import { withBusyRetry } from "./e2e-logtail.mjs";

test("withBusyRetry：Windows 的 UNKNOWN(-4094) 也按占用类重试（第 43 轮的真实形状）", () => {
  let calls = 0;
  const value = withBusyRetry(() => {
    calls += 1;
    if (calls < 3) {
      const e = new Error("sharing violation") as Error & { code?: string; errno?: number };
      e.code = "UNKNOWN";
      e.errno = -4094;
      throw e;
    }
    return "ok";
  }, 5);
  assert.equal(value, "ok");
  assert.equal(calls, 3, "前两次 UNKNOWN 必须被重试");
});

test("withBusyRetry：EBUSY/EPERM 照旧重试", () => {
  for (const code of ["EBUSY", "EPERM"]) {
    let calls = 0;
    const value = withBusyRetry(() => {
      calls += 1;
      if (calls < 2) {
        const e = new Error(code) as Error & { code?: string };
        e.code = code;
        throw e;
      }
      return code;
    }, 3);
    assert.equal(value, code);
    assert.equal(calls, 2, `${code} 必须被重试`);
  }
});

test("withBusyRetry：非占用类错误只试一次、原样上抛（不许把真错误重试成成功）", () => {
  let calls = 0;
  assert.throws(
    () =>
      withBusyRetry(() => {
        calls += 1;
        const e = new Error("bad io") as Error & { code?: string };
        e.code = "EIO";
        throw e;
      }, 5),
    /bad io/,
  );
  assert.equal(calls, 1, "EIO 不是占用类，重试就是掩盖错误");
});
