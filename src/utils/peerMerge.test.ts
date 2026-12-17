/**
 * `mergePeerList` 的行为判据（架构复审 P11 里唯一被实测证明有代价的那一条）。
 *
 * ## 为什么"复用引用"是有意义的，而不是审美问题
 * `peers-updated` 事件最多每秒 3 次，而三条写入点都是整表直写 `peers.value = list`
 * ⇒ 每一拍都换掉**数组本身和里面每一个对象**。凡是在渲染里读过 `peers` 的
 * （`nicknameOf` 就在消息行的模板里被逐行调用）依赖都被作废 ⇒
 * 每 333ms 把整屏消息行重画一遍，与"有没有真的发生变化"无关。
 * 直连时看不出问题，挂机半小时、周围节点上下线时就是持续的无谓重渲染。
 *
 * 所以这里钉的不是"返回什么"，而是**引用身份**：没变的那台设备必须还是同一个对象，
 * 全表没变时必须返回 `null` 让调用方**根本不赋值**。
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { mergePeerList, mergePeerNames, dedupePeers, stableDiscoveryOrder } from "./peerMerge.ts";
import type { Peer } from "../types.ts";

function peer(id: string, over: Partial<Peer> = {}): Peer {
  return {
    device_id: id,
    nickname: `节点${id}`,
    avatar: null,
    device_type: "desktop",
    ip: "192.168.1.10",
    tcp_port: 9000,
    last_seen: 1_000,
    rtt_ms: 12,
    x25519_pubkey: "k",
    ed25519_pubkey: "e",
    first_seen: 900,
    link: "lan",
    ...over,
  };
}

test("整表内容一字未改时返回 null —— 调用方因此一次赋值都不做", () => {
  const prev = [peer("a"), peer("b")];
  const next = [peer("a"), peer("b")]; // 同字段、不同对象（每次 IPC 都是新反序列化出来的）
  assert.equal(mergePeerList(prev, next), null, "没变化还换数组 = 每拍白重画一屏");
});

test("只有一台设备变化时，其余设备必须沿用旧对象引用", () => {
  const a = peer("a");
  const b = peer("b");
  const prev = [a, b];
  const next = [peer("a"), peer("b", { link: "relay", rtt_ms: 300 })];
  const merged = mergePeerList(prev, next);
  assert.ok(merged, "b 变了，必须给出新数组");
  assert.equal(merged![0], a, "a 一个字段都没变 ⇒ 必须是同一个对象（行级才能跳过）");
  assert.equal(merged![1].link, "relay", "变了的那台要拿到新值");
  assert.notEqual(merged![1], b);
});

test("设备集合变化（新增 / 消失）必须给出新数组", () => {
  const a = peer("a");
  assert.deepEqual(mergePeerList([a], [a, peer("b")])?.map((p) => p.device_id), ["a", "b"]);
  assert.deepEqual(mergePeerList([a, peer("b")], [a])?.map((p) => p.device_id), ["a"]);
});

test("顺序变化要反映出来：它本身就是附近设备列表的呈现顺序", () => {
  const a = peer("a");
  const b = peer("b");
  const merged = mergePeerList([a, b], [b, a]);
  assert.ok(merged, "顺序变了不算「没变化」");
  assert.deepEqual(merged!.map((p) => p.device_id), ["b", "a"]);
  assert.equal(merged![0], b, "换位但仍要复用旧对象");
});

test("link 从有到无（链路断开）算变化 —— 可选字段不许被当成相等", () => {
  const prev = [peer("a", { link: "bluetooth" })];
  const next = [peer("a", { link: null })];
  const merged = mergePeerList(prev, next);
  assert.ok(merged, "link 由 bluetooth 变 null 是一次真实的状态变化");
  assert.equal(merged![0].link, null);
});

test("多路径去重：同一 device_id 只留一条，优先保留链路更具体的那条", () => {
  // 同一台设备：先被中继看到（无直连），随后局域网直连也被发现
  const viaRelay = peer("a", { link: "relay", last_seen: 100 });
  const direct = peer("a", { link: "lan", last_seen: 90 });
  const out = dedupePeers([viaRelay, direct]);
  assert.equal(out.length, 1, "同一个人不许出现两行");
  assert.equal(out[0], direct, "直连比中继更具体 ⇒ 保留直连那条（即使它 last_seen 更旧）");
  // 同档（都无链路）取更新的那条；完全同档保留先出现的（顺序稳定）
  const oldOne = peer("b", { link: null, last_seen: 10 });
  assert.deepEqual(dedupePeers([oldOne, peer("b", { link: null, last_seen: 30 })]).map((p) => p.last_seen), [30]);
  const first = peer("c", { link: null, last_seen: 10 });
  assert.equal(dedupePeers([first, peer("c", { link: null, last_seen: 10 })])[0], first);
});

test("稳定发现顺序是纯函数：不修改入参", () => {
  const list = [peer("b", { link: null }), peer("a", { link: "lan" })];
  const before = list.map((p) => p.device_id);
  const ranks = new Map([["a", 0], ["b", 1]]);
  const out = stableDiscoveryOrder(list, (id) => ranks.get(id));
  assert.deepEqual(list.map((p) => p.device_id), before, "排序必须返回新数组，store 里的顺序不许被动");
  assert.deepEqual(out.map((p) => p.device_id), ["a", "b"], "输出按首次发现序号");
});

test("稳定发现顺序：只按首次发现序号，好友/链路/Presence 变化都不重排", () => {
  const ranks = new Map([["a", 0], ["b", 1], ["c", 2]]);
  const rankOf = (id: string) => ranks.get(id);
  // 同一批设备，字段怎么翻、数组怎么乱序，输出顺序必须恒定 a→b→c
  const shuffled = [
    peer("c", { nickname: "阿C", link: "relay", last_seen: 999 }),
    peer("a", { nickname: "阿A", link: null, last_seen: 1 }),
    peer("b", { nickname: "阿B", link: "lan", last_seen: 50 }),
  ];
  assert.notDeepEqual(shuffled.map((p) => p.device_id), ["a", "b", "c"],
    "反例自证：入参本身是乱序，输出必须是排过的、不是照抄");
  const first = stableDiscoveryOrder(shuffled, rankOf);
  assert.deepEqual(first.map((p) => p.device_id), ["a", "b", "c"], "最早发现 a 永远在最上");
  // b 链路升级、a 链路降级：动态排序会把它们换位，稳定顺序必须不动
  const second = stableDiscoveryOrder(
    [
      peer("a", { link: null, last_seen: 1 }),
      peer("b", { link: "bluetooth", last_seen: 2 }),
      peer("c", { link: "lan", last_seen: 1000 }),
    ],
    rankOf,
  );
  assert.deepEqual(second.map((p) => p.device_id), ["a", "b", "c"], "状态变化不许插队");
  // 后来扫到的新设备拿更大序号 ⇒ 只追加在末尾
  ranks.set("d", 3);
  const appended = stableDiscoveryOrder(
    [peer("d"), peer("b"), peer("a"), peer("c")],
    rankOf,
  );
  assert.deepEqual(appended.map((p) => p.device_id), ["a", "b", "c", "d"], "新设备只往后补");
});

// ─────────────────────────────────────────────────────────────────────────────
// `mergePeerNames`：消息行只读「身份 → 昵称」这一列
//
// 与 `mergePeerList` 的判据**刻意不同**：那边把 `last_seen`/`rtt_ms` 当变化（拓扑页要读），
// 这边只看昵称（消息行只用它）。差别正是防抖动的全部：
// 后端每拍刷新 `last_seen` ⇒ 整表换引用 ⇒ 若消息行也依赖整表，就等于把整屏重画一遍。
// ─────────────────────────────────────────────────────────────────────────────

const namesOf = (list: readonly Peer[]) => new Map(list.map((p) => [p.device_id, p.nickname]));

test("昵称列：只有 last_seen / rtt_ms 在动时返回 null —— 消息行的依赖不许失效", () => {
  const prev = namesOf([peer("a"), peer("b")]);
  const next = [peer("a", { last_seen: 2_000 }), peer("b", { last_seen: 2_000, rtt_ms: 99 })];
  assert.equal(mergePeerNames(prev, next), null, "心跳只改 last_seen ⇒ 人名没变 ⇒ 一次赋值都不该做");
});

test("昵称列：改名必须给出新表（否则界面永远停在旧名字）", () => {
  const prev = namesOf([peer("a", { nickname: "老王" })]);
  const merged = mergePeerNames(prev, [peer("a", { nickname: "王工" })]);
  assert.ok(merged, "改名是一次真实的渲染变化");
  assert.equal(merged!.get("a"), "王工");
});

test("昵称列：设备上下线（集合变化）必须给出新表", () => {
  const prev = namesOf([peer("a")]);
  assert.deepEqual([...mergePeerNames(prev, [peer("a"), peer("b")])!.keys()], ["a", "b"]);
  assert.deepEqual([...mergePeerNames(prev, [])!.keys()], []);
});

test("昵称列：顺序变化不算变化 —— 它是查表用的 Map，顺序不进渲染", () => {
  const prev = namesOf([peer("a"), peer("b")]);
  assert.equal(mergePeerNames(prev, [peer("b"), peer("a")]), null);
});
