/**
 * P1-06 转发守卫的纯函数契约（node --test）：
 * - 来源重新校验：缺失 / 撤回 / kind 或 content 变化都要拦；
 * - 发送失败对账：查到本地记录=已发出、查不到=明确失败、查询失败/无 localId 无错误码=未知；
 * - 逐条与合并编排：未知绝不重试、明确失败才保留、成功项移出。
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  errorHasCode,
  forwardSourceConflict,
  reconcileForwardSend,
  runMergedForward,
  runPerMessageForward,
  type PerMessageForwardDeps,
  type SendAttempt,
  type SendProbe,
} from "./forwardGuard.ts";
import type { MessageRecord } from "../types.ts";

function rec(over: Partial<MessageRecord> = {}): MessageRecord {
  return {
    id: 1,
    msg_id: "m1",
    conv_id: "peer",
    sender_id: "me",
    receiver_id: "peer",
    kind: "text",
    content: "hello",
    ts: 1,
    seq: 1,
    status: "sent",
    ...over,
  };
}

function attempt(ok: boolean, probe: Partial<SendProbe> = {}, error?: unknown): SendAttempt {
  return { ok, probe: { convId: "peer", transport: "text", ...probe }, ...(error !== undefined ? { error } : {}) };
}

test("forwardSourceConflict：同一消息才放行；缺失/撤回/内容或 kind 变化都拦", () => {
  const base = rec({ msg_id: "m1", content: "A" });
  assert.equal(forwardSourceConflict(base, [base]), null);
  assert.equal(forwardSourceConflict(base, [rec({ msg_id: "m1", content: "A" })]), null);

  assert.equal(forwardSourceConflict(base, []), "missing");
  assert.equal(forwardSourceConflict(base, [rec({ msg_id: "m2", content: "A" })]), "missing");
  assert.equal(forwardSourceConflict(base, [rec({ msg_id: "m1", content: "", kind: "recalled" })]), "recalled");
  assert.equal(forwardSourceConflict(rec({ msg_id: "m1", kind: "recalled", content: "" }), [base]), "recalled");
  assert.equal(forwardSourceConflict(base, [rec({ msg_id: "m1", content: "A2" })]), "changed");
  assert.equal(forwardSourceConflict(base, [rec({ msg_id: "m1", content: "A", kind: "code" })]), "changed");
});

test("errorHasCode：只有后端 `code=` 前缀才算明确拒绝，IPC 传输错误不算", () => {
  assert.equal(errorHasCode("code=FILE_NOT_FOUND 文件不存在或不可读"), true);
  assert.equal(errorHasCode(new Error("code=STICKER_SOURCE_GONE 收藏媒体已被清理")), true);
  assert.equal(errorHasCode({ message: "code=GROUP_NOT_FOUND 群不存在" }), true);
  assert.equal(errorHasCode("wrapped: code=GROUP_NOT_FOUND x"), true);
  assert.equal(errorHasCode("ipc timeout"), false);
  assert.equal(errorHasCode(new Error("db busy")), false);
  assert.equal(errorHasCode(undefined), false);
  assert.equal(errorHasCode(42), false);
});

test("reconcileForwardSend：按 local_id 查本地记录决定发没发；查询失败不当失败", async () => {
  const calls: Array<[string, string]> = [];
  const lookup = async (convId: string, localId: string) => {
    calls.push([convId, localId]);
    return localId === "found" ? rec({ local_id: localId }) : null;
  };

  assert.equal(await reconcileForwardSend({ convId: "peer", transport: "file", localId: "found" }, lookup), "sent");
  assert.deepEqual(calls[0], ["peer", "found"]);
  assert.equal(await reconcileForwardSend({ convId: "peer", transport: "file", localId: "absent" }, lookup), "failed");

  let queried = false;
  const failing = async () => {
    queried = true;
    throw new Error("db busy");
  };
  assert.equal(await reconcileForwardSend({ convId: "peer", transport: "text", localId: "x" }, failing), "unknown");
  assert.equal(queried, true);

  // 写库前就被本地闸拦下：不必查询，直接明确失败。
  let lookupCalled = false;
  assert.equal(
    await reconcileForwardSend({ convId: "peer", transport: "file", localId: "x", definite: true }, async () => {
      lookupCalled = true;
      return null;
    }),
    "failed",
  );
  assert.equal(lookupCalled, false);

  // 无 localId（群文件/表情）：带码=写库前拒绝；无码=未知。
  let groupLookup = false;
  const never = async () => {
    groupLookup = true;
    return null;
  };
  assert.equal(
    await reconcileForwardSend({ convId: "group:g", transport: "group-file", error: "code=FILE_NOT_FOUND x" }, never),
    "failed",
  );
  assert.equal(
    await reconcileForwardSend({ convId: "group:g", transport: "group-file", error: "ipc timeout" }, never),
    "unknown",
  );
  assert.equal(groupLookup, false);
});

test("runPerMessageForward：第一条等待期间第二条被撤回 ⇒ 第二条不发送", async () => {
  const first = rec({ msg_id: "m1", content: "one" });
  const second = rec({ msg_id: "m2", content: "two" });
  let current: MessageRecord[] = [first, second];
  const sent: string[] = [];
  let release!: () => void;
  const pending = new Promise<void>((resolve) => {
    release = resolve;
  });
  const deps: PerMessageForwardDeps = {
    convId: "peer",
    items: [first, second],
    getCurrentMessages: () => current,
    sendOne: async (snapshot) => {
      sent.push(snapshot.msg_id);
      if (snapshot.msg_id === "m1") await pending;
      return attempt(true, { localId: snapshot.msg_id });
    },
    reconcile: async () => "failed",
  };
  const run = runPerMessageForward(deps);
  await Promise.resolve();
  assert.deepEqual(sent, ["m1"]);
  // 第一条还在 await：此时第二条被撤回。
  current = [first, rec({ msg_id: "m2", content: "", kind: "recalled" })];
  release();
  const result = await run;
  assert.deepEqual(sent, ["m1"]);
  assert.deepEqual(result.sent.map((m) => m.msg_id), ["m1"]);
  assert.deepEqual(result.skipped.map((m) => m.msg_id), ["m2"]);
  assert.deepEqual(result.failed, []);
  assert.deepEqual(result.unknown, []);
});

test("runPerMessageForward：成功移出、明确失败保留、未知不重试（仅对账确认已入账算成功）", async () => {
  const items = [
    rec({ msg_id: "ok", content: "ok" }),
    rec({ msg_id: "failed", content: "failed" }),
    rec({ msg_id: "lost", content: "lost" }),
    rec({ msg_id: "status", content: "status" }),
  ];
  const sent: string[] = [];
  const deps: PerMessageForwardDeps = {
    convId: "peer",
    items,
    getCurrentMessages: () => items,
    sendOne: async (snapshot) => {
      sent.push(snapshot.msg_id);
      if (snapshot.msg_id === "ok") return attempt(true, { localId: "l-ok" });
      return attempt(false, { localId: `l-${snapshot.msg_id}` }, new Error("ipc lost"));
    },
    reconcile: async (probe) => {
      if (probe.localId === "l-failed") return "failed";
      if (probe.localId === "l-lost") return "sent"; // invoke 报错但本地其实已入账
      return "unknown"; // 查询失败 / 无法判定
    },
  };
  const result = await runPerMessageForward(deps);
  assert.deepEqual(sent, ["ok", "failed", "lost", "status"]);
  assert.deepEqual(result.sent.map((m) => m.msg_id), ["ok", "lost"]);
  assert.deepEqual(result.failed.map((m) => m.msg_id), ["failed"]);
  assert.deepEqual(result.unknown.map((m) => m.msg_id), ["status"]);
});

test("runPerMessageForward：reconcile 抛错一律按未知处理（不重试）", async () => {
  const item = rec({ msg_id: "m1", content: "one" });
  const result = await runPerMessageForward({
    convId: "peer",
    items: [item],
    getCurrentMessages: () => [item],
    sendOne: async () => attempt(false, { localId: "l1" }, new Error("ipc lost")),
    reconcile: async () => {
      throw new Error("db busy");
    },
  });
  assert.deepEqual(result.failed, []);
  assert.deepEqual(result.sent, []);
  assert.deepEqual(result.unknown.map((m) => m.msg_id), ["m1"]);
});

test("runMergedForward：来源变化则一次都不发；成功只发一次；未知不重试、明确失败才回 failed", async () => {
  const items = [rec({ msg_id: "m1", content: "one" }), rec({ msg_id: "m2", content: "two" })];
  let calls = 0;

  const changed = await runMergedForward({
    convId: "peer",
    items,
    getCurrentMessages: () => [items[0], rec({ msg_id: "m2", content: "two-edited" })],
    send: async () => {
      calls += 1;
      return attempt(true);
    },
    reconcile: async () => "failed",
  });
  assert.equal(changed.status, "skipped");
  assert.equal(calls, 0);

  const ok = await runMergedForward({
    convId: "peer",
    items,
    getCurrentMessages: () => items,
    send: async () => {
      calls += 1;
      return attempt(true, { localId: "l-merge" });
    },
    reconcile: async () => "failed",
  });
  assert.equal(ok.status, "sent");
  assert.equal(calls, 1);

  const reconciledSent = await runMergedForward({
    convId: "peer",
    items,
    getCurrentMessages: () => items,
    send: async () => attempt(false, { localId: "l-merge" }, new Error("ipc lost")),
    reconcile: async () => "sent",
  });
  assert.equal(reconciledSent.status, "sent");

  const failed = await runMergedForward({
    convId: "peer",
    items,
    getCurrentMessages: () => items,
    send: async () => attempt(false, { localId: "l-merge" }, new Error("code=SEND_LOCAL_WRITE_FAILED x")),
    reconcile: async () => "failed",
  });
  assert.equal(failed.status, "failed");
  assert.ok(failed.error);

  const unknown = await runMergedForward({
    convId: "peer",
    items,
    getCurrentMessages: () => items,
    send: async () => attempt(false, { localId: "l-merge" }, new Error("ipc lost")),
    reconcile: async () => "unknown",
  });
  assert.equal(unknown.status, "unknown");
});

test("runMergedForward：send 抛错不走重试；没有对账成功证据就保持 unknown", async () => {
  const items = [rec({ msg_id: "m1", content: "one" })];
  const result = await runMergedForward({
    convId: "peer",
    items,
    getCurrentMessages: () => items,
    send: async () => {
      throw new Error("ipc lost");
    },
    reconcile: async (probe) => {
      // 兜底探针必须带上 convId；不会去查一个空会话。
      assert.equal(probe.convId, "peer");
      return "unknown";
    },
  });
  assert.equal(result.status, "unknown");
});
