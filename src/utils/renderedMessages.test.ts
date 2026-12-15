import assert from "node:assert/strict";
import test from "node:test";
import type { MessageRecord } from "@/types";
import { reconcileRenderedMessages } from "./renderedMessages.ts";

const msg = (msg_id: string, kind: MessageRecord["kind"], status: MessageRecord["status"] = "sending") => ({
  msg_id, kind, status,
}) as MessageRecord;

test("Ack 后只替换目标行，其他行引用稳定", () => {
  const source = [msg("t1", "text"), msg("i1", "image"), msg("t2", "text"), msg("s1", "recall")];
  const rendered: MessageRecord[] = [];
  const visible = (m: MessageRecord) => m.kind === "text" || m.kind === "image";
  reconcileRenderedMessages(rendered, source, visible);
  const imageRow = rendered[1];

  source[0] = msg("t1", "text", "delivered");
  reconcileRenderedMessages(rendered, source, visible);

  assert.equal(rendered.length, 3);
  assert.equal(rendered[1], imageRow);
  assert.equal(rendered[0].status, "delivered");
});

test("反例：成员变化必须反映到总列表", () => {
  const rendered: MessageRecord[] = [];
  reconcileRenderedMessages(rendered, [msg("t1", "text"), msg("i1", "image")], () => true);
  reconcileRenderedMessages(rendered, [msg("i1", "image"), msg("i2", "image")], () => true);
  assert.deepEqual(rendered.map((row) => row.msg_id), ["i1", "i2"]);
});

test("静默插删同长度：只替换变化区间，未变行引用稳定", () => {
  const a = msg("a", "text");
  const b = msg("b", "text");
  const c = msg("c", "text");
  const d = msg("d", "text");
  const rendered: MessageRecord[] = [];
  reconcileRenderedMessages(rendered, [a, b, c], () => true);
  let splices = 0;
  const splice = rendered.splice.bind(rendered);
  Object.defineProperty(rendered, "splice", { value: (...args: any[]) => { splices += 1; return (splice as (...a: any[]) => any)(...args); }, configurable: true });
  reconcileRenderedMessages(rendered, [a, c, d], () => true);
  assert.deepEqual(rendered, [a, c, d]);
  assert.equal(rendered[0], a);
  assert.equal(rendered[1], c);
  assert.equal(splices, 1, "同长度局部变化不应整表替换");
});

test("静默删除中间行：splice 只删变化区间，绝不整表替换", () => {
  const rows = ["a", "b", "c", "d", "e"].map((id) => msg(id, "text"));
  const rendered: MessageRecord[] = [];
  reconcileRenderedMessages(rendered, rows, () => true);
  let removed = -1;
  const splice = rendered.splice.bind(rendered);
  Object.defineProperty(rendered, "splice", { value: (start: number, count: number, ...items: MessageRecord[]) => { removed = count; return (splice as (...a: any[]) => any)(start, count, ...items); }, configurable: true });
  reconcileRenderedMessages(rendered, [rows[0], rows[1], rows[3], rows[4]], () => true);
  assert.equal(removed, 1, "整表 splice 会报 5；这里只允许删中间一行");
  assert.deepEqual(rendered, [rows[0], rows[1], rows[3], rows[4]]);
});

test("Ack/乱序：按 source 顺序替换目标，未变对象不重建", () => {
  const a = msg("a", "text");
  const b = msg("b", "image");
  const c = msg("c", "text");
  const rendered: MessageRecord[] = [];
  reconcileRenderedMessages(rendered, [a, b, c], () => true);
  const acked = msg("a", "text", "delivered");
  reconcileRenderedMessages(rendered, [c, acked, b], () => true);
  assert.deepEqual(rendered, [c, acked, b]);
  assert.equal(rendered[0], c);
  assert.equal(rendered[2], b);
  assert.notEqual(rendered[1], a);
});

test("全部被过滤：清空且保留原数组身份", () => {
  const rendered: MessageRecord[] = [msg("a", "text")];
  const identity = rendered;
  reconcileRenderedMessages(rendered, [msg("a", "text"), msg("b", "image")], (row) => row.kind === "file");
  assert.equal(rendered, identity);
  assert.deepEqual(rendered, []);
});
