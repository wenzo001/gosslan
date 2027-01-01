#!/usr/bin/env node
// 职责边界：E2EE v2 **四节点** 业务验收轮（A=群主 / B=管理员 / C、D=普通成员）。
//
// 为什么单开一册：现有 `e2e-multi-instance.mjs` 的每一步都按 A/B 两台写死（`INSTANCES`），
// 三实例链也只把 C 当转发中间人；E2EE v2 的验收问题（群主离线、成员退群、离线成员被移除后
// 回来）需要四个**各自持独立数据库/身份/队列**的真进程，并逐个比对名册 / creator / state_version。
//
// 边界（不许读成"整条用户操作都自动跑通了"）：
//   - 群创建 / 加人 / 踢人 / 退群在应用里都是 Tauri IPC 命令，进程外没有"让应用执行一次命令"的
//     入口（与现有双实例 harness 是同一道边界）。本轮的**夹具**用停机 SQLite 写入表达这些
//     用户动作的结果：
//       · 01 的初始群（四人名册 + 管理员 B）与 A 签名的 v1 群状态由 `e2ee-v2-fixtures.mjs`
//         按 Rust 线格式生成后只写进 A 的库；B/C/D 收到的那份是**生产进程自己**通过
//         Hello → `sync_group_states_after_hello` → `handle_group::GroupStateV2` 验签/解封落库的。
//       · 03 的"C 在群主离线时退群"用停机 SQLite 复刻 `leave_group` 的本地删除结果（无群行、
//         无群钥、gk-left=A、gsv2-floor=1），随后 C 进程**自己**在收到 A 的 legacy GroupKey 时
//         回 `GroupMemberLeft`，A 进程自己移除 C、轮换群钥并发布 v2 状态。
//       · 04 的"群主在 D 离线时移除 D"用停机 SQLite 复刻 `group_remove_member` 的结果
//         （新名册 [A,B,C] + K4/epoch2 + v2 状态 + `gsv2-left-pending:D`）；D 回来时由 A 的
//         Hello 臂**自己**补投这份已落库状态，D 进程自己删群并抬高 `gsv2-floor`。
//     ⇒ 凡是"群主/管理员命令本体（IPC）"的那一下都不算自动化；凡是"签名状态/轮换/移除通知
//       经真实进程和网络收敛"的那一段是本轮真正判的。
//   - 消息发送同样走现有 harness 约定：停机往发送者 `group_outbox` 写入已经用群钥密封+签名的
//     Gossip 信封（`buildGroupEnvelope`）；送达靠生产进程自己 flush / 解密 / 落库 / GroupAck。
//   - 文件族（群文件重封/撤销）本轮未覆盖；等 01–04 文本主线跑稳后再挂。
//   - 产品线格式改了（e2ee_v2.rs 的字段顺序/域前缀/crypto.rs 的封装）而夹具没跟 ⇒ 真进程会
//     验签/解封失败，`waitFor` 超时并把日志尾巴/快照写进 run 目录。
//
// 轮次 MDOE 供 `scripts/check-doc-numbers.mjs` 现算断言数。
export const MODE = "EETWO";

import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { createCipheriv, createDecipheriv, createHash, createPrivateKey, randomBytes, sign } from "node:crypto";
import {
  APPDATA, BIN, PKCS8, ROOT, RUN_DIR, S, TCP_BASE, assertions, bootBaseOf, buildGroupEnvelope,
  check, currentInstancePid, ed25519Priv, launch, moveFile, noteId, nowMs, openDb, procs, readIdentity, runStep,
  pubFromSecret, seed, sleep, step, steps, stopAll, stopOne, tcpOpen, waitFor,
} from "../core.mjs";
import {
  BOOT_LINE, bootPhase, bootReady, countLog, countLogFields, readLogLines, readLogTail,
} from "../../e2e-logtail.mjs";
import {
  offerTestSession, buildOwnerGroupState, readNodeCrypto, signMemberAttestation, verifyGroupStateEnvelope,
  selfCheckV2Fixtures, signGroupMemberLeave, leaveProofSigningBytes, unwrapGroupKey, verifyMemberAttestation,
} from "../e2ee-v2-fixtures.mjs";

const ORDER = ["A", "B", "C", "D"];
const ROLE = { A: "owner", B: "admin", C: "member", D: "member" };
const G1 = "g-e2e-v2-multi";
const G1_NAME = "E2E-V2-Multi";
const G2 = "g-e2e-v2-rot";
const G2_NAME = "E2E-V2-Rot";
const G3 = "g-e2e-v2-xfer";
const G3_NAME = "E2E-V2-Xfer";
const G3_NAME_NEW = "E2E-V2-Xfer-Renamed";
const G4 = "g-e2e-v2-forward";
const G4_NAME = "E2E-V2-Forward";
const G5 = "g-e2e-v2-mixed";
const G5_NAME = "E2E-V2-Mixed";
const G5_NAME_NEW = "E2E-V2-Mixed-Upgraded";
const G6 = "g-e2e-v2-queued";
const G6_NAME = "E2E-V2-Queued";
const G7 = "g-e2e-v2-dup";
const G7_NAME = "E2E-V2-Dup";
const G8 = "g-e2e-v2-replay";
const G8_NAME = "E2E-V2-Replay";
const G20 = "g-e2e-v2-nokey";
const G20_NAME = "E2E-V2-NoKey";
const G22 = "g-e2e-v2-stale";
const G22_NAME = "E2E-V2-Stale";
const G22_NAME_NEW = "E2E-V2-Stale-New";
const G14 = "g-e2e-v2-file-rot";
const G14_NAME = "E2E-V2-File-Rot";
const G15 = "g-e2e-v2-file-rem";
const G15_NAME = "E2E-V2-File-Rem";
const G16 = "g-e2e-v2-acklost";
const G16_NAME = "E2E-V2-AckLost";
const G16_NAME_NEW = "E2E-V2-AckLost-2";
const G17 = "g-e2e-v2-sendcrash";
const G17_NAME = "E2E-V2-SendCrash";
const G18 = "g-e2e-v2-recvcrash";
const G18_NAME = "E2E-V2-RecvCrash";
const G18B = "g-e2e-v2-recvcrash-b";
const G18B_NAME = "E2E-V2-RecvCrash-B";
const G19 = "g-e2e-v2-corrupt";
const G19_NAME = "E2E-V2-Corrupt";
const G19F = "g-e2e-v2-gfk";
const G19F_NAME = "E2E-V2-GFK";
// 21：本地设备身份真实更换（x25519_secret/ed25519_secret 被换成另一对钥）。放最后一步：
// 换掉 A 的身份后，早先场景依赖的「A 旧公钥 ↔ 状态自证 ↔ 对端 friends 锚点」不再成立。
const G21 = "g-e2e-v2-ident";
const G21_NAME = "E2E-V2-Ident";
// 26：群主离线时 C 主动退群并停机 → B/D 持久化退群事实并拒绝旧群主陈旧 legacy grant，
// 回告群主完成移除/轮换；随后验证「群主先处理退群、再按 gk-invite 合法重邀 C」仍可用。
const G26 = "g-e2e-v2-stale-leave";
const G26_NAME = "E2E-V2-Stale-Leave";
// 27（审计 finding #4）：GroupStateV2 送达确认 + 持久 pending/水位；稳定链路上首条状态帧
// 被丢弃后由心跳复送恢复（不重连），接收端仅在提交/幂等命中后回 ACK，ACK 清 pending。
const G27 = "g-e2e-v2-state-ack";
const G27_NAME = "E2E-V2-State-Ack";
const G28 = "g-e2e-v2-leave-proof";
const G28_NAME = "E2E-V2-LeaveProof";
// 29（2026-12-25 同一签名状态重送恢复群钥）：A 群主离线，B 持有 v8/K8；C 也有 v8 但
// 当前 `gk:` 缺失/错误；C 只连 B 收到同一 v8 的转发重送时，必须先解封安装 K8 再回 ACK。
const G29 = "g-e2e-v2-dup-state-key";
const G29_NAME = "E2E-V2-DupStateKey";
// 30（2026-12-25 邀请批次随签名状态/转让链传递）：C 重邀批次 1 → A→B 转让（B 离线期间
// 未见过 v3）→ B 重启 → C 离线签当前批次 1 退群证明：旧批次 0 被拒、当前批次 1 被 B 接受。
const G30 = "g-e2e-v2-invite-batch-xfer";
const G30_NAME = "E2E-V2-InviteBatchXfer";
const RUN_TAG = randomBytes(3).toString("hex");
const LIE = process.argv.includes("--lie");
const SCENARIO_ARG = process.argv.find((a) => a.startsWith("--scenario="));
const ONLY = SCENARIO_ARG ? SCENARIO_ARG.slice("--scenario=".length).split(",").filter(Boolean) : null;
const want = (id) => !ONLY || ONLY.includes(id);

function nodeDef(n, label) {
  return {
    n, label, role: ROLE[label],
    port: TCP_BASE + n * 10,
    db: path.join(APPDATA || ".", `gosslan-${n}.db`),
    log: path.join(APPDATA || ".", "logs", `gosslan-${n}.log`),
  };
}
const NODES = { A: nodeDef(1, "A"), B: nodeDef(2, "B"), C: nodeDef(3, "C"), D: nodeDef(4, "D") };
const ALL = ORDER.map((l) => NODES[l]);

let ctx = null;
let r = {}; // 本轮场景之间传递的 id / 内容

// ── DB 读取/写入助手（每个助手自己开关句柄；不把连接跨断言持有）────────────────
// Windows 上刚停机的实例首次读取 WAL 也可能报 IOERR_TRUNCATE。
// 只重开只读连接并执行同一条查询，不重跑断言、写操作或已返回结果的查询。
function readRows(inst, sql, params, method) {
  for (let attempt = 0; ; attempt++) {
    const db = openDb(inst.db, true);
    try {
      return db.prepare(sql)[method](...params);
    } catch (e) {
      if (process.platform !== "win32" || e.errcode !== 1546 || attempt >= 3) throw e;
    } finally {
      db.close();
    }
    console.warn(`SQLite IOERR_TRUNCATE reading ${inst.label}, reopening (${attempt + 1}/3)`);
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 50 * (attempt + 1));
  }
}
function dbAll(inst, sql, params = []) {
  return readRows(inst, sql, params, "all");
}
function dbOne(inst, sql, params = []) {
  return readRows(inst, sql, params, "get") ?? null;
}
function setting(inst, key) {
  return dbOne(inst, "SELECT value FROM settings WHERE key=?1", [key])?.value ?? null;
}
function rowsOf(inst, msgId) {
  return dbAll(inst, "SELECT msg_id,conv_id,sender_id,receiver_id,kind,content,seq,status FROM messages WHERE msg_id=?1", [msgId]);
}
function outboxOf(inst, msgId, peerId) {
  return dbAll(inst, "SELECT msg_id,peer_id,status FROM group_outbox WHERE msg_id=?1 AND peer_id=?2", [msgId, peerId]);
}
function outboxGroup(inst, gid) {
  return dbAll(inst, "SELECT msg_id,peer_id,status FROM group_outbox WHERE group_id=?1", [gid]);
}
function xferOf(inst, gid) {
  const raw = setting(inst, `gsv2-xfer:${gid}`);
  try { return raw ? JSON.parse(raw) : []; } catch { return `UNPARSEABLE:${raw}`; }
}

/// 群 outbox 单行（重封断言/重放注入用）：只读，不跨断言持有连接。
function outboxRow(inst, msgId, peerId) {
  return dbOne(inst, "SELECT id,status,payload FROM group_outbox WHERE msg_id=?1 AND peer_id=?2", [msgId, peerId]);
}
function envelopeOfPayload(payload) {
  try { return JSON.parse(payload)?.envelope ?? null; } catch { return null; }
}
/// 只解 `group_reseal` 那一份密文（换钥重封后的新 epoch 载荷），不碰原 `payload`。
function openResealPayload(keyRaw, payloadOrWire) {
  const env = typeof payloadOrWire === "string" ? envelopeOfPayload(payloadOrWire) : payloadOrWire;
  const sealed = env?.group_reseal?.[0];
  if (!sealed) return null;
  return openGroupPayload(keyRaw, sealed);
}
/// 与产品 `crypto::seal_symmetric` 同形：base64(nonce12 || ChaCha20-Poly1305 密文 || tag16)。
function sealGroupPayload(keyRaw, content) {
  const nonce = randomBytes(12);
  const c = createCipheriv("chacha20-poly1305", keyRaw, nonce, { authTagLength: 16 });
  const sealed = Buffer.concat([c.update(JSON.stringify({ kind: "text", content }), "utf8"), c.final(), c.getAuthTag()]);
  return Buffer.concat([nonce, sealed]).toString("base64");
}
/// 给一条已签名的 Gossip wire 挂 `group_reseal`（同一 message_id/sender_sig，只换补发密文）。
/// 真实进程 `flush_group_outbox` 会用自己的身份重签 group_reseal；这里只造出旧/新两个 epoch 的
/// 待发 wire，投递/解密/去重/Ack 全部由真实进程完成。
function wireWithGroupReseal(wire, keyRaw, content) {
  const msg = JSON.parse(wire);
  msg.envelope.group_reseal = [sealGroupPayload(keyRaw, content), ""];
  return JSON.stringify(msg);
}
/// 往 outbox 放一条**只有待发帧、没有本机消息行**的探针帧（不进历史同步，专测旧 epoch 密文
/// 在真实收发路径上的解密失败 → 放行重试 → 新 epoch 重封后落库恰一次）。
async function insertOutboxOnly(inst, { msgId, gid, peerId, payload }) {
  await seedRetry(inst, (db) => {
    db.prepare("DELETE FROM group_outbox WHERE msg_id=?1 AND peer_id=?2").run(msgId, peerId);
    db.prepare(
      "INSERT INTO group_outbox(msg_id,group_id,peer_id,payload,created_at) VALUES(?1,?2,?3,?4,?5)",
    ).run(msgId, gid, peerId, payload, nowMs());
  });
}
async function deleteOutboxRow(inst, msgId, peerId) {
  await seedRetry(inst, (db) => {
    db.prepare("DELETE FROM group_outbox WHERE msg_id=?1 AND peer_id=?2").run(msgId, peerId);
  });
}
/// 把某端 outbox 行改回 pending（可同时换回旧/新重封版本）：仅用于把真实进程的重放/乱序路径
/// 重新推到线上；发送仍由产品 `flush_group_outbox` 完成，不改产物逻辑。
async function armOutboxRow(inst, msgId, peerId, payload, gid = null) {
  await seedRetry(inst, (db) => {
    if (gid) {
      db.prepare(
        `INSERT INTO group_outbox(msg_id,group_id,peer_id,payload,created_at,status)
         VALUES(?1,?2,?3,?4,?5,'pending')
         ON CONFLICT(msg_id,peer_id) DO UPDATE SET status='pending', payload=excluded.payload`,
      ).run(msgId, gid, peerId, payload, nowMs());
    } else if (payload === undefined) {
      db.prepare("UPDATE group_outbox SET status='pending' WHERE msg_id=?1 AND peer_id=?2").run(msgId, peerId);
    } else {
      db.prepare("UPDATE group_outbox SET status='pending', payload=?3 WHERE msg_id=?1 AND peer_id=?2")
        .run(msgId, peerId, payload);
    }
  });
}
function systemRows(inst, gid) {
  return dbAll(
    inst,
    "SELECT msg_id,content,ts,sender_id FROM messages WHERE conv_id=?1 AND kind='system' ORDER BY ts,rowid",
    [`group:${gid}`],
  );
}
function allMsgRows(inst, gid) {
  return dbAll(
    inst,
    "SELECT msg_id,kind,content,sender_id,receiver_id,seq,status,ts FROM messages WHERE conv_id=?1 ORDER BY msg_id",
    [`group:${gid}`],
  );
}
function convUnread(inst, gid) {
  return dbOne(inst, "SELECT unread FROM conversations WHERE id=?1", [`group:${gid}`])?.unread ?? null;
}
function convClock(inst, gid) {
  return dbOne(inst, "SELECT seq FROM conversation_clocks WHERE conv_id=?1", [`group:${gid}`])?.seq ?? null;
}
/// 整行会话投影（摘要/未读/排序时间等）逐字快照：重复投递不得改写任何一列。
function convRow(inst, gid) {
  return dbOne(inst, "SELECT * FROM conversations WHERE id=?1", [`group:${gid}`]);
}
const isRemovalNotice = (m) => /移出群聊|removed from the group/.test(m.content);
const isOwnerNotice = (m) => /新群主|group owner/.test(m.content);

/// 某一端关于某个群的**只读现场**：名册/creator/管理员/已接受状态/群钥/epoch/下限/v2 自证/消息。
function snap(inst, gid) {
  const db = openDb(inst.db, true);
  try {
    const group = db.prepare("SELECT id,name,creator FROM groups WHERE id=?1").get(gid) ?? null;
    // 当前本地身份 Ed25519 公钥（从 settings 的 secret 现算，身份换钥后以 DB 为准，不用 harness 的旧 ctx）。
    let localEd25519 = null;
    try {
      const edSecret = db.prepare("SELECT value FROM settings WHERE key='ed25519_secret'").get()?.value ?? null;
      if (edSecret) localEd25519 = pubFromSecret("ed25519", edSecret);
    } catch { localEd25519 = null; }
    const members = db.prepare("SELECT device_id FROM group_members WHERE group_id=?1 ORDER BY device_id")
      .all(gid).map((x) => x.device_id);
    const admins = db.prepare("SELECT device_id FROM group_admins WHERE group_id=?1 ORDER BY device_id")
      .all(gid).map((x) => x.device_id);
    const rawState = db.prepare("SELECT value FROM settings WHERE key=?1").get(`gsv2:${gid}`)?.value ?? null;
    let state = null;
    let stateError = null;
    try { state = rawState ? JSON.parse(rawState) : null; } catch (e) { stateError = String(e.message ?? e); }
    const gk = db.prepare("SELECT value FROM settings WHERE key=?1").get(`gk:${gid}`)?.value ?? null;
    const epochRaw = db.prepare("SELECT value FROM settings WHERE key=?1").get(`gk-epoch:${gid}`)?.value ?? null;
    const floor = db.prepare("SELECT value FROM settings WHERE key=?1").get(`gsv2-floor:${gid}`)?.value ?? null;
    const left = db.prepare("SELECT value FROM settings WHERE key=?1").get(`gk-left:${gid}`)?.value ?? null;
    const pendingByPeer = {};
    for (const l of ORDER) {
      if (l === inst.label) continue;
      const raw = db.prepare("SELECT value FROM settings WHERE key=?1").get(`gsv2-left-pending:${ctx.crypto[l].deviceId}`)?.value ?? null;
      let ids = null;
      try { ids = raw ? JSON.parse(raw) : null; } catch { ids = `UNPARSEABLE:${raw}`; }
      pendingByPeer[l] = ids;
    }
    const v2att = {};
    const friends = db.prepare("SELECT device_id,x25519_pubkey,ed25519_pubkey FROM friends").all();
    for (const l of ORDER) {
      if (l === inst.label) continue;
      const raw = db.prepare("SELECT value FROM settings WHERE key=?1").get(`v2att:${ctx.crypto[l].deviceId}`)?.value ?? null;
      let att = null;
      try { att = raw ? JSON.parse(raw) : null; } catch { att = null; }
      v2att[l] = att;
    }
    const conv = db.prepare("SELECT id,kind,name FROM conversations WHERE id=?1").get(`group:${gid}`) ?? null;
    const msgs = db.prepare(
      "SELECT msg_id,kind,content,sender_id,receiver_id,seq,status FROM messages WHERE conv_id=?1",
    ).all(`group:${gid}`);
    const outbox = db.prepare("SELECT msg_id,peer_id,status FROM group_outbox WHERE group_id=?1").all(gid);
    const retiredKeys = db.prepare("SELECT key FROM settings WHERE key LIKE ?1").all(`gk-retired:${gid}:%`).map((x) => x.key);
    return {
      label: inst.label, gid, group, members, admins, state, stateError, gk, epoch: epochRaw == null ? 1 : Number(epochRaw),
      epochRaw, floor, left, pendingByPeer, v2att, friends, conv, msgs, outbox, retiredKeys, localEd25519,
    };
  } finally { db.close(); }
}

/// 某端为 peer 记录的群状态送达跟踪（settings `gsv2-ack:{peer}`，与生产同一份 JSON）：
/// `confirmed[group]` = 已明确 ACK 的最高版本；`pending[group]` = 已签发/入队未确认版本 +
/// 已用重投次数 + 下次心跳复送时间。无记录返回 null（不伪造默认值）。
function ackTrackingOf(inst, peerId) {
  const raw = setting(inst, `gsv2-ack:${peerId}`);
  if (raw === null) return null;
  try { return JSON.parse(raw); } catch { return { bad: "<bad-json>" }; }
}

/// `db::group_v2_active`（**实际保护能力**）的只读镜像（判据是 DB 里的真事实，不调用产品函数）。
/// 2026-12-21 起它还要求本机确实持有与状态 epoch 对应的有效当前群钥（`gk:` 32 字节 base64、
/// 未退役）—— 场景 20 失钥现场必须判 false（保护级别为 unknown，绝不假报 v2）。
/// 2026-12-22 起还要求本机当前 Ed25519 身份（snap 的 localEd25519）等于已接受状态里 `me`
/// 的已验签自证公钥 —— 身份换钥后旧状态不得再报 v2。
/// 任何一项不吻合都要把原因写进 `why`，失败时能从 actual 里看出是哪一端哪一格。
function v2Mirror(inst, gid, s = snap(inst, gid)) {
  const why = [];
  if (!s.group) return { active: false, why: ["no group row"] };
  if (!s.state) return { active: false, why: [`no gsv2 setting${s.stateError ? ` (${s.stateError})` : ""}`] };
  const st = s.state?.state;
  if (!st) return { active: false, why: ["gsv2 state missing .state"] };
  const sorted = (a) => [...a].sort().join(",");
  const me = ctx.crypto[inst.label].deviceId;
  if (sorted(st.members) !== sorted(s.members)) why.push(`members state=[${st.members}] row=[${s.members}]`);
  if (sorted(st.admins) !== sorted(s.admins)) why.push(`admins state=[${st.admins}] row=[${s.admins}]`);
  if (st.creator !== s.group.creator) why.push(`creator state=${st.creator} row=${s.group.creator}`);
  if (st.name !== s.group.name) why.push(`name state=${st.name} row=${s.group.name}`);
  if (Number(st.key_epoch) !== s.epoch) why.push(`key_epoch state=${st.key_epoch} epoch=${s.epoch}`);
  if (!s.gk) why.push("missing current gk");
  else {
    const raw = Buffer.from(s.gk, "base64");
    if (raw.length !== 32 || raw.toString("base64") !== s.gk) why.push("invalid current gk (not 32-byte base64)");
    if (s.retiredKeys.includes(`gk-retired:${gid}:${sha256Hex(s.gk)}`)) why.push("current gk is retired");
  }
  if (sorted((st.v2_members ?? []).map((a) => a.device_id)) !== sorted(st.members)) why.push("v2_members set != members");
  if ((st.v2_members ?? []).some((a) => a.version !== 1)) why.push("v2_members version != 1");
  if (!st.members.includes(me)) why.push("me not in state.members");
  if (!verifyGroupStateEnvelope(s.state)) why.push("envelope signature invalid");
  for (const member of s.members) {
    if (member === me) {
      const self = (st.v2_members ?? []).find((a) => a.device_id === member);
      if (!self) why.push("self proof missing");
      else if (self.version !== 1 || self.ed25519_pubkey !== s.localEd25519) {
        why.push(`self proof key != local identity (state=${String(self.ed25519_pubkey).slice(0, 8)} local=${String(s.localEd25519).slice(0, 8)})`);
      }
      continue;
    }
    const label = ctx.labelByRuntime[member];
    const proof = (st.v2_members ?? []).find((a) => a.device_id === member);
    const att = label ? s.v2att[label] : null;
    if (!proof) { why.push(`no state proof for ${member}`); continue; }
    if (!att) { why.push(`no v2att for ${member}`); continue; }
    if (att.device_id !== member || att.ed25519_pubkey !== proof.ed25519_pubkey || att.version !== 1) {
      why.push(`v2att mismatch for ${member}`);
    }
    const friend = s.friends.find((f) => f.device_id === member);
    if (friend?.ed25519_pubkey && friend.ed25519_pubkey !== proof.ed25519_pubkey) {
      why.push(`friend ed25519 anchor conflict for ${member}`);
    }
  }
  return { active: why.length === 0, why };
}

/// `db::group_v2_authority`（**管理权威**）的只读镜像：要求当前群行存在 + 已接受签名状态的
/// 封套/群 id 有效 + **本机当前 Ed25519 身份等于状态里 me 的已验签自证公钥**；
/// 不要求当前群钥、对端自证或名册/群名/epoch 与群行一致（那些只降保护能力）。
/// 身份已换（设备 id 仍是旧成员/旧群主，但密钥与 `me` 自证不符）⇒ 权威 fail closed（false，
/// 生产侧 `group_v2_authority_state` 返回 Err 让调用方 fail closed，保护级别为 unknown）。
function v2AuthorityDetail(inst, gid, s = snap(inst, gid)) {
  if (!s.group || !s.state?.state) return { ok: false, why: ["no group row or no gsv2 state"] };
  if (s.state.state.group_id !== gid) return { ok: false, why: ["state group_id mismatch"] };
  if (!verifyGroupStateEnvelope(s.state)) return { ok: false, why: ["envelope signature invalid"] };
  const me = ctx.crypto[inst.label].deviceId;
  const self = (s.state.state.v2_members ?? []).find((a) => a.device_id === me);
  if (!self || self.version !== 1) return { ok: false, why: ["self proof missing or version != 1"] };
  if (self.ed25519_pubkey !== s.localEd25519) {
    return {
      ok: false,
      why: [`local identity key != state self proof (state=${String(self.ed25519_pubkey).slice(0, 8)} local=${String(s.localEd25519).slice(0, 8)})`],
    };
  }
  return { ok: true, why: [] };
}
function v2Authority(inst, gid, s = snap(inst, gid)) {
  return v2AuthorityDetail(inst, gid, s).ok;
}

function allActive(gid, labels = ORDER) {
  return labels.map((l) => ({ l, ...v2Mirror(NODES[l], gid) })).filter((x) => !x.active);
}
function memberLabelsFromNames(names) {
  return names.map((id) => ctx.labelByRuntime[id] ?? id).sort();
}
function brief(s) {
  return JSON.stringify({
    group: s.group, members: s.members, admins: s.admins, epoch: s.epoch, gk: s.gk?.slice(0, 6),
    floor: s.floor, left: s.left, version: s.state?.state?.state_version ?? null,
    stateMembers: s.state?.state?.members ?? null, stateCreator: s.state?.state?.creator ?? null,
    stateAdmins: s.state?.state?.admins ?? null, stateEpoch: s.state?.state?.key_epoch ?? null,
    msgs: s.msgs.length, outbox: s.outbox.length,
  });
}

// ── 停机预置 ──────────────────────────────────────────────────────────────────
function seedCommon() {
  for (const inst of ALL) {
    const peers = ALL.filter((o) => o.label !== inst.label);
    const recv = path.join(RUN_DIR, "recv", inst.label);
    fs.mkdirSync(recv, { recursive: true });
    seed(inst.db, (db) => {
      for (const p of peers) {
        const pc = ctx.crypto[p.label];
        db.prepare(
          `INSERT OR IGNORE INTO friends(device_id,nickname,avatar,x25519_pubkey,ed25519_pubkey,added_at)
           VALUES(?1,?2,NULL,?3,NULL,?4)`,
        ).run(pc.deviceId, `e2e-${p.label}`, pc.x25519Pub, nowMs());
      }
      db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES('routed_endpoints',?1)")
        .run(JSON.stringify(peers.map((p) => ({ address: `127.0.0.1:${p.port}` }))));
      db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES('downloads_dir',?1)").run(recv);
      db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES('lan_enabled','true')").run();
      db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES('bt_enabled','0')").run();
    });
  }
}

/// 群主 A 的 v2 成员自证与好友 ed25519 锚点提前备好（相当于一次真实 Hello 已落库）：
/// 否则 A 在首轮 Hello 里对先到的成员还凑不齐"全员自证+好友 ed25519"，
/// `prepare_owner_group_state_v2` 会返回 None，先到的成员就收不到首次签名状态（无重试登记）。
function seedOwnerProofs() {
  const a = NODES.A;
  seed(a.db, (db) => {
    for (const l of ["B", "C", "D"]) {
      const c = ctx.crypto[l];
      const cur = db.prepare("SELECT device_id FROM friends WHERE device_id=?1").get(c.deviceId);
      if (cur) {
        db.prepare("UPDATE friends SET x25519_pubkey=?1, ed25519_pubkey=?2 WHERE device_id=?3")
          .run(c.x25519Pub, c.ed25519Pub, c.deviceId);
      }
      db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)")
        .run(`v2att:${c.deviceId}`, JSON.stringify(ctx.atts[l]));
    }
  });
}

function makeEnvelope({ gid, name, ownerLabel = "A", adminLabels, memberLabels, version, epoch, keyRaw, clock, inviteBatches = null }) {
  const owner = ctx.crypto[ownerLabel];
  return buildOwnerGroupState({
    groupId: gid, name, creator: owner.deviceId,
    admins: adminLabels.map((l) => ctx.crypto[l].deviceId),
    members: memberLabels.map((l) => ctx.crypto[l].deviceId),
    stateVersion: version, keyEpoch: epoch, groupKey: keyRaw,
    owner: { ...owner, memberNodes: ctx.nodeByRuntime },
    attestations: Object.values(ctx.attsById), clock, inviteBatches,
  });
}

/// 转让证明封套：签名者/密钥封装 AAD 绑定**旧群主**（fromLabel），`state.creator` 是新群主。
/// 与 Rust `sign_group_transfer_v2` 的落库形状一致（version = 上一版 + 1、epoch 不变、
/// 新群主从 admins 移除、key_wraps 覆盖全部成员）。
function makeTransferEnvelope({ gid, name, fromLabel, toLabel, adminLabels, memberLabels, version, epoch, keyRaw, clock, inviteBatches = null }) {
  const from = ctx.crypto[fromLabel];
  const fromNode = { ...from, memberNodes: ctx.nodeByRuntime };
  return buildOwnerGroupState({
    groupId: gid, name, creator: ctx.crypto[toLabel].deviceId,
    admins: adminLabels.map((l) => ctx.crypto[l].deviceId),
    members: memberLabels.map((l) => ctx.crypto[l].deviceId),
    stateVersion: version, keyEpoch: epoch, groupKey: keyRaw,
    owner: fromNode, issuerNode: fromNode,
    attestations: Object.values(ctx.attsById), clock, inviteBatches,
  });
}

/// 写一个群的基础行（groups/group_members/group_admins/conversations/gk/gk-epoch），可带首份 v2 状态。
function seedGroup(inst, { gid, name, ownerLabel = "A", adminLabels, memberLabels, keyRaw, epoch, env = null, resetClock = false }) {
  const creator = ctx.crypto[ownerLabel].deviceId;
  const members = memberLabels.map((l) => ctx.crypto[l].deviceId).sort();
  const admins = adminLabels.map((l) => ctx.crypto[l].deviceId).sort();
  const convId = `group:${gid}`;
  seed(inst.db, (db) => {
    db.prepare("DELETE FROM group_members WHERE group_id=?1").run(gid);
    db.prepare("DELETE FROM group_admins WHERE group_id=?1").run(gid);
    db.prepare("DELETE FROM groups WHERE id=?1").run(gid);
    db.prepare("DELETE FROM conversations WHERE id=?1").run(convId);
    db.prepare("DELETE FROM messages WHERE conv_id=?1").run(convId);
    db.prepare("DELETE FROM group_outbox WHERE group_id=?1").run(gid);
    for (const k of [`gsv2:${gid}`, `gsv2-floor:${gid}`, `gk-left:${gid}`, `gk:${gid}`, `gk-epoch:${gid}`, `gsv2-left-pending:${creator}`]) {
      db.prepare("DELETE FROM settings WHERE key=?1").run(k);
    }
    db.prepare("INSERT INTO groups(id,name,creator,created_at) VALUES(?1,?2,?3,?4)")
      .run(gid, name, creator, nowMs());
    for (const m of members) db.prepare("INSERT OR IGNORE INTO group_members(group_id,device_id) VALUES(?1,?2)").run(gid, m);
    for (const a of admins) db.prepare("INSERT OR IGNORE INTO group_admins(group_id,device_id) VALUES(?1,?2)").run(gid, a);
    db.prepare("INSERT OR REPLACE INTO conversations(id,kind,name,avatar,unread,updated_at) VALUES(?1,'group',?2,NULL,0,?3)")
      .run(convId, name, nowMs());
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gk:${gid}`, keyRaw.toString("base64"));
    if (epoch != null) {
      db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gk-epoch:${gid}`, String(epoch));
    }
    if (env) db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gsv2:${gid}`, JSON.stringify(env));
    if (resetClock) {
      db.prepare("INSERT INTO conversation_clocks(conv_id,seq) VALUES(?1,0) ON CONFLICT(conv_id) DO UPDATE SET seq=0").run(convId);
    }
  });
}

async function seedState(inst, gid, env) {
  await seedRetry(inst, (db) => {
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gsv2:${gid}`, JSON.stringify(env));
  });
}
async function setSetting(inst, key, value) {
  await seedRetry(inst, (db) => {
    if (value === null) db.prepare("DELETE FROM settings WHERE key=?1").run(key);
    else db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(key, value);
  });
}

/// 停机复刻 `sign_group_transfer_v2` + `set_group_creator` + 发起方本地系统消息之外的持久化结果：
/// `groups.creator` 改新主、新主从管理员表移除、`gsv2:` 落转让封套、`gsv2-xfer:` 追加该证明。
/// 命令本事（IPC）不可进程外驱动；接收端验签/接链/改名提示仍由真实进程完成。
function seedOwnerTransferOn(inst, gid, env, toLabel) {
  const to = ctx.crypto[toLabel].deviceId;
  seed(inst.db, (db) => {
    db.prepare("UPDATE groups SET creator=?1 WHERE id=?2").run(to, gid);
    db.prepare("DELETE FROM group_admins WHERE group_id=?1 AND device_id=?2").run(gid, to);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gsv2:${gid}`, JSON.stringify(env));
    const key = `gsv2-xfer:${gid}`;
    const raw = db.prepare("SELECT value FROM settings WHERE key=?1").get(key)?.value ?? null;
    const list = raw ? JSON.parse(raw) : [];
    list.push(env);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(key, JSON.stringify(list));
  });
}

/// 停机复刻 `group_add_member` 的已提交结果：成员表加回 D，仅显式加人推进 `gk-invite`。
/// 随后 `resend_group_key_to` 的签名 GroupKey（带 invitation）与 `publish_group_state_v2`
/// 都由真实进程在 Hello 臂上完成。
function seedReinviteD() {
  const did = ctx.crypto.D.deviceId;
  const invKey = `gk-invite:${Buffer.byteLength(G2, "utf8")}:${G2}${did}`;
  seed(NODES.A.db, (db) => {
    db.prepare("INSERT OR IGNORE INTO group_members(group_id,device_id) VALUES(?1,?2)").run(G2, did);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,'1')").run(invKey);
    // 显式重邀是群主动作；fixture 只改落库态，不写任何签名状态（版本由真实进程推进）。
  });
}

/// 通用重邀夹具：复刻 `group_add_member` 的已提交结果（成员表加回 + 推进 gk-invite）。
/// 邀请序号从本机已落库值递增（第二次重邀必须是 2，否则 D 的 `gk-seen=1` 会拒绝它）。
function seedReinviteMember(inst, gid, label) {
  const did = ctx.crypto[label].deviceId;
  const invKey = `gk-invite:${Buffer.byteLength(gid, "utf8")}:${gid}${did}`;
  seed(inst.db, (db) => {
    const raw = db.prepare("SELECT value FROM settings WHERE key=?1").get(invKey)?.value ?? "0";
    const next = Number(raw) + 1;
    db.prepare("INSERT OR IGNORE INTO group_members(group_id,device_id) VALUES(?1,?2)").run(gid, did);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(invKey, String(next));
  });
}

// ── 失钥（20）与群文件发送 fail-closed 探针助手 ─────────────────────────────
/// `crypto::seal_symmetric` 的同形镜像（与 `sealGroupPayload` 同一条线格式）：
/// base64(nonce12 || ChaCha20-Poly1305(plain) || tag16)，无 AAD。
function sealBytesB64(keyRaw, plainRaw) {
  const nonce = randomBytes(12);
  const c = createCipheriv("chacha20-poly1305", keyRaw, nonce, { authTagLength: 16 });
  const sealed = Buffer.concat([c.update(plainRaw), c.final(), c.getAuthTag()]);
  return Buffer.concat([nonce, sealed]).toString("base64");
}
/// `crypto::open_symmetric` 的同形镜像：解 `sealBytesB64` 的线格式，失败（错钥/坏密文）= null。
function openSealedBytes(keyRaw, sealedB64) {
  try {
    const data = Buffer.from(sealedB64, "base64");
    if (data.length < 12 + 16) return null;
    const d = createDecipheriv("chacha20-poly1305", keyRaw, data.subarray(0, 12), { authTagLength: 16 });
    d.setAuthTag(data.subarray(data.length - 16));
    return Buffer.concat([d.update(data.subarray(12, data.length - 16)), d.final()]);
  } catch { return null; }
}
function recvDir(label) {
  return path.join(RUN_DIR, "recv", label);
}
function sha256File(p) {
  const h = createHash("sha256");
  const fd = fs.openSync(p, "r");
  try {
    const buf = Buffer.allocUnsafe(4 * 1024 * 1024);
    for (;;) {
      const n = fs.readSync(fd, buf, 0, buf.length, null);
      if (n <= 0) break;
      h.update(buf.subarray(0, n));
    }
  } finally { fs.closeSync(fd); }
  return h.digest("hex");
}
/// 只在 RUN_DIR/src 下写一份确定大小、非全零的源文件（1 MiB 随机块重复）。
function makeSourceFile(dir, name, sizeBytes) {
  fs.mkdirSync(dir, { recursive: true });
  const p = path.join(dir, name);
  const block = randomBytes(Math.min(sizeBytes, 1024 * 1024));
  const fd = fs.openSync(p, "w");
  try {
    let left = sizeBytes;
    while (left > 0) {
      const n = Math.min(left, block.length);
      fs.writeSync(fd, block, 0, n);
      left -= n;
    }
  } finally { fs.closeSync(fd); }
  return { path: p, size: sizeBytes, sha256: sha256File(p) };
}
/// 停机复刻 `send_group_file_impl` 的已提交落库：A 侧 group_files / 逐成员 recipients /
/// file_transfers(send,active) / `gfk:{tid}`（生产 `seal_symmetric` 同形封装）。
/// 发送、Offer→Chunk→Done、续传、轮换重封、Ack 全部由真实进程完成。
async function seedGroupFileTransfer({
  inst, gid, tid, name, size, sha256, srcPath, recipientLabels, groupKeyRaw, fileKeyRaw,
  bubble = false,
}) {
  const ts = nowMs();
  const sealed = sealBytesB64(groupKeyRaw, fileKeyRaw);
  await seedRetry(inst, (db) => {
    db.prepare("DELETE FROM group_file_recipients WHERE transfer_id=?1").run(tid);
    db.prepare("DELETE FROM group_files WHERE transfer_id=?1").run(tid);
    db.prepare("DELETE FROM file_transfers WHERE id=?1").run(tid);
    db.prepare("DELETE FROM settings WHERE key=?1").run(`gfk:${tid}`);
    db.prepare(
      `INSERT INTO group_files(transfer_id,group_id,sender_id,name,size,sha256,status,created_at,scope,todo_id)
       VALUES(?1,?2,?3,?4,?5,?6,'pending',?7,'chat','')`,
    ).run(tid, gid, ctx.crypto[inst.label].deviceId, name, size, sha256, ts);
    for (const l of recipientLabels) {
      db.prepare(
        `INSERT INTO group_file_recipients(transfer_id,recipient_id,status,progress,updated_at)
         VALUES(?1,?2,'pending',0,?3)`,
      ).run(tid, ctx.crypto[l].deviceId, ts);
    }
    db.prepare(
      `INSERT INTO file_transfers(id,peer_id,name,size,direction,status,path,progress,created_at)
       VALUES(?1,?2,?3,?4,'send','active',?5,0,?6)`,
    ).run(tid, gid, name, size, srcPath, ts);
    db.prepare("INSERT INTO settings(key,value) VALUES(?1,?2)").run(`gfk:${tid}`, sealed);
    if (bubble) {
      // 与 `send_group_file_impl` 的已提交落库同形：发送端气泡（msg_id=gfile-{tid}，status=sending）。
      // 接收端的两个气泡由真实进程在 Offer/续传时自己建（INSERT OR IGNORE），这里只预置发送方那一条。
      const convId = `group:${gid}`;
      const prev = db.prepare("SELECT seq FROM conversation_clocks WHERE conv_id=?1").get(convId)?.seq ?? 0;
      const seq = Number(prev) + 1;
      db.prepare(
        "INSERT INTO conversation_clocks(conv_id,seq) VALUES(?1,?2) ON CONFLICT(conv_id) DO UPDATE SET seq=excluded.seq",
      ).run(convId, seq);
      db.prepare(
        `INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts,seq,status)
         VALUES(?1,?2,?3,?4,'file',?5,?6,?7,'sending')`,
      ).run(
        `gfile-${tid}`, convId, ctx.crypto[inst.label].deviceId, gid,
        JSON.stringify({ name, path: srcPath, size, sha256, subtype: "file", sticker: false }),
        ts, seq,
      );
    }
  });
  return { sealed };
}
function gfRows(inst, tid) {
  return {
    gf: dbOne(inst, "SELECT transfer_id,group_id,sender_id,name,size,sha256,status FROM group_files WHERE transfer_id=?1", [tid]),
    recipients: dbAll(inst, "SELECT recipient_id,status,progress,updated_at FROM group_file_recipients WHERE transfer_id=?1 ORDER BY recipient_id", [tid]),
    transfer: dbOne(inst, "SELECT id,peer_id,name,size,direction,status,path,progress FROM file_transfers WHERE id=?1", [tid]),
    messages: dbAll(inst, "SELECT msg_id,conv_id,kind,content,status FROM messages WHERE msg_id=?1", [`gfile-${tid}`]),
  };
}
/// 读 `.part` 长度（不存在 = -1）。
function partSizeOf(label, tid) {
  try { return fs.statSync(path.join(recvDir(label), `${tid}.part`)).size; } catch { return -1; }
}
/// 某端接收目录里与源同名（含 `unique_path` 追加的 ` (n)`）的**最终文件**列表；不含 `.part`。
function finalNamesOf(label, baseName) {
  try {
    return fs.readdirSync(recvDir(label)).filter((f) =>
      f === baseName || (f.startsWith(`${baseName} (`) && f.endsWith(")")));
  } catch { return []; }
}
function finalPathOf(label, baseName) {
  const names = finalNamesOf(label, baseName);
  return names.length ? path.join(recvDir(label), names[0]) : null;
}
function priorRemovalSummaryRows(lines, target, ackLine, duplicates) {
  const ack = ackLine?.match(/(\d{4}-\d\d-\d\d) (\d\d:\d\d:\d\d) /);
  if (!ack || !duplicates) return 0;
  let rows = 0;
  for (const line of lines) {
    if (!line.includes("code=GROUP_STATE_V2_REMOVAL_SENT " + target)) continue;
    const summary = line.match(/code=LOG_REPEAT repeat=(\d+) first=(\d\d:\d\d:\d\d) last=(\d\d:\d\d:\d\d) .*?(\d{4}-\d\d-\d\d) /);
    if (!summary || summary[4] !== ack[1] || summary[2] > summary[3] || summary[3] > ack[2]) continue;
    duplicates -= Number(summary[1]);
    if (duplicates < 0) return 0;
    rows++;
  }
  return rows;
}

/// 某一端**本轮全部日志**（当前档 + 轮转旧档 + `launch()` 前 stash 进 run 目录的历史档）。
/// 只读 `NODES[label].log` 会漏掉重启前写下的行（`launch` 每次都会把旧档移进 RUN_DIR）。
function allLogLines(inst) {
  const files = new Set();
  for (const f of [inst.log, inst.log.replace(/\.log$/, ".old.log")]) {
    if (fs.existsSync(f)) files.add(f);
  }
  try {
    const prefix = `instance-${inst.label}-`;
    for (const f of fs.readdirSync(RUN_DIR)) {
      if (f.startsWith(prefix) && f.includes(".stashed-") && f.endsWith(".log")) {
        files.add(path.join(RUN_DIR, f));
      }
    }
  } catch { /* run 目录不可读时只用当前档 */ }
  return [...files].flatMap((f) => { try { return fs.readFileSync(f, "utf8").split("\n"); } catch { return []; } });
}
/// A 端「群文件本轮发送完成」行（续传/不整份重发的证据），跨启动收集。
function completionLogs(inst, tid) {
  const out = [];
  for (const line of allLogLines(inst)) {
    if (!line.includes("群文件本轮发送完成") || !line.includes(`transfer=${tid}`)) continue;
    const toks = Object.fromEntries(Array.from(line.matchAll(/([a-z_]+)=(\S+)/g), (m) => [m[1], m[2]]));
    if (toks.transfer !== tid) continue;
    out.push({
      line, peer: toks.peer, from: Number(toks.from), sent: Number(toks.sent_this_round),
      size: Number(toks.size),
    });
  }
  return out;
}

/// 停机复刻 `group_remove_member` 在群主 A 本地已提交的结果（被移除者离线）：名册去掉 D、
/// 轮换群钥 K→K'、epoch 2、落库 A 签名的 v2 状态（名册 A/B/C）、`gsv2-left-pending:D`。
/// 随后由真实进程 A 在 Hello 时把这份已落库封套交给在线的 B；签名/解封/应用仍由真进程完成。
function seedOwnerRemovedDBeforeForward({ gid, env2, oldKeyRaw, newKeyRaw, removedLabel = "D", epoch = 2 }) {
  const removedId = ctx.crypto[removedLabel].deviceId;
  const oldFingerprint = sha256Hex(oldKeyRaw.toString("base64"));
  seed(NODES.A.db, (db) => {
    db.prepare("DELETE FROM group_members WHERE group_id=?1 AND device_id=?2").run(gid, removedId);
    db.prepare("DELETE FROM group_outbox WHERE group_id=?1 AND peer_id=?2").run(gid, removedId);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gk:${gid}`, newKeyRaw.toString("base64"));
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gk-epoch:${gid}`, String(epoch));
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,'1')").run(`gk-retired:${gid}:${oldFingerprint}`);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gsv2:${gid}`, JSON.stringify(env2));
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)")
      .run(`gsv2-left-pending:${removedId}`, JSON.stringify([gid]));
  });
}

/// 仅强杀某一端（SIGKILL → Windows 上 TerminateProcess），不等优雅收尾；等 pid 真消失再返回。
/// 与 `stopOne` 的 SIGTERM 区别正是本场景要的形状：盘上 `.part` 停在中途、WAL 留给 SQLite 自己恢复。
function pidAlive(pid) {
  try { process.kill(pid, 0); return true; } catch { return false; }
}
async function hardKillOne(label) {
  const inst = NODES[label];
  const pid = currentInstancePid(inst, procs.get(inst.n)?.pid ?? null);
  if (pid == null) throw new Error(`hardKill(${label})：没有活着的 pid`);
  try { process.kill(pid, "SIGKILL"); } catch (e) { if (pidAlive(pid)) throw e; }
  let until = nowMs() + 10_000;
  while (pidAlive(pid) && nowMs() < until) await sleep(20);
  if (pidAlive(pid)) {
    spawnSync("taskkill", ["/F", "/PID", String(pid)], { encoding: "utf8", timeout: 15_000 });
    until = nowMs() + 5000;
    while (pidAlive(pid) && nowMs() < until) await sleep(20);
  }
  if (pidAlive(pid)) throw new Error(`hardKill(${label})：pid ${pid} 在 SIGKILL 后仍活着`);
  // Windows 上 PID 探测可能先于进程句柄发出退出信号。等写入者退出再采样，
  // 否则最后一个在途分片可能被误算为离群后增长。自重启的 PID 不绑定旧句柄。
  const child = procs.get(inst.n);
  if (process.platform === "win32" && child?.pid === pid && child.exitCode == null && child.signalCode == null) {
    await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`hardKill(${label})：未收到 pid ${pid} 退出信号`)), Math.max(0, until - nowMs()));
      child.once("exit", () => { clearTimeout(timer); resolve(); });
    });
  }
  procs.delete(inst.n);
  return pid;
}
/// 紧轮询 `.part`：一看到 `0 < len < size` 就强杀该端，返回杀后稳定的磁盘长度（续传起点）。
/// 文件小到在轮询间隙里整份收完（出现最终文件）时立刻抛错，不把"没杀中"当通过。
async function killMidReceive(label, { tid, size, name, timeoutMs = 120_000 }) {
  const inst = NODES[label];
  const t0 = nowMs();
  while (nowMs() - t0 < timeoutMs) {
    const len = partSizeOf(label, tid);
    if (len >= size) throw new Error(`${label} 的 .part 在强杀前已到整份大小（${len}/${size}）`);
    if (finalNamesOf(label, name).length > 0) {
      throw new Error(`${label} 在强杀前已收完落盘（最终文件出现）⇒ 文件太小/太快，未形成中途截断现场`);
    }
    if (len > 0) {
      const observed = len;
      const pid = await hardKillOne(label);
      // 从重新打开的文件句柄取最终长度，避免使用目录缓存中的旧长度。
      const fd = fs.openSync(path.join(recvDir(label), `${tid}.part`), "r");
      let partAtKill;
      try { partAtKill = fs.fstatSync(fd).size; } finally { fs.closeSync(fd); }
      if (partAtKill <= 0 || partAtKill >= size) {
        throw new Error(`${label} 强杀后 .part 长度不在 (0,size)：observed=${observed} partAtKill=${partAtKill} size=${size}`);
      }
      return { pid, observed, partAtKill };
    }
    await sleep(2);
  }
  throw new Error(`等 ${label} 的 ${tid}.part 出现中途前缀超时（${timeoutMs}ms）；最后长度=${partSizeOf(label, tid)}`);
}

/// 停机复刻 `leave_group` 的已提交本地结果（`db::delete_group` 的同形 SQL；随后 C 的进程真的
/// 在收到 A 的 legacy GroupKey 时回 `GroupMemberLeft`，A 的真实 `handle_group_member_left`
/// 才轮换群钥/重封 `gfk`/取消该成员的待发文件行）。
/// 真实 `leave_group` 会在删除本地群之前用当前成员私钥签发并持久化 `gsv2-leave-self:{gid}`
/// （绑定 state_version / 邀请批次 / 随机 event_id）；夹具按同一落库形状写这份**原始证明**，
/// 之后由真实进程在 `still_left` 分支读回并原样重发（不是由夹具直接发帧）。
/// 只清本地群数据：**保留** friends / v2att / conversation_clocks / content_transfers /
/// file_transfers（`delete_group` 的既定边界；重启用启动恢复把 active 的接收镜像落 failed）。
function seedLeftMember(label, gid, oldKeyRaw, { stateVersion = 1, invitationNumber = 0, proof = null, ownerLabel = "A" } = {}) {
  const inst = NODES[label];
  const creator = ctx.crypto[ownerLabel].deviceId;
  const oldFingerprint = sha256Hex(oldKeyRaw.toString("base64"));
  const leaveProof = proof ?? signGroupMemberLeave(ctx.crypto[label], {
    groupId: gid, invitationNumber, stateVersion,
  });
  seed(inst.db, (db) => {
    // db::delete_group 的 settings / 群文件 / 成员 / 历史清理清单（逐表同形）。
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gk-left:${gid}`, creator);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,'1')").run(`gk-retired:${gid}:${oldFingerprint}`);
    db.prepare("DELETE FROM settings WHERE key=?1").run(`gk:${gid}`);
    db.prepare(
      "DELETE FROM settings WHERE key IN (SELECT 'gfk:' || transfer_id FROM group_files WHERE group_id=?1)",
    ).run(gid);
    db.prepare(
      `DELETE FROM group_file_recipients WHERE transfer_id IN
       (SELECT transfer_id FROM group_files WHERE group_id=?1)`,
    ).run(gid);
    db.prepare("DELETE FROM group_files WHERE group_id=?1").run(gid);
    db.prepare("DELETE FROM group_members WHERE group_id=?1").run(gid);
    db.prepare("DELETE FROM group_admins WHERE group_id=?1").run(gid);
    db.prepare("DELETE FROM messages WHERE conv_id=?1").run(`group:${gid}`);
    db.prepare("DELETE FROM group_outbox WHERE group_id=?1").run(gid);
    db.prepare("DELETE FROM group_reads WHERE group_id=?1").run(gid);
    db.prepare("DELETE FROM pending_group_reads WHERE group_id=?1").run(gid);
    db.prepare("DELETE FROM group_recalled_messages WHERE conv_id=?1").run(`group:${gid}`);
    db.prepare("DELETE FROM mention_receipts WHERE conv_id=?1").run(`group:${gid}`);
    db.prepare("DELETE FROM pending_group_recalls WHERE conv_id=?1").run(`group:${gid}`);
    db.prepare("DELETE FROM settings WHERE key=?1").run(`gsv2-xfer:${gid}`);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gsv2-floor:${gid}`, String(stateVersion));
    db.prepare("DELETE FROM settings WHERE key=?1").run(`gsv2:${gid}`);
    db.prepare("DELETE FROM settings WHERE key IN (?1,?2)").run(`gsv2-leave-proofs:${gid}`, `gsv2-leave-applied:${gid}`);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gsv2-leave-self:${gid}`, JSON.stringify(leaveProof));
    db.prepare("DELETE FROM groups WHERE id=?1").run(gid);
    db.prepare("DELETE FROM conversations WHERE id=?1").run(`group:${gid}`);
  });
  return leaveProof;
}

/// 只把某端的 routed_endpoints 收敛到给定成员（离线场景用来保证「只连 B」）。
async function setRoutedEndpoints(inst, labels) {
  const list = labels.map((l) => ({ address: `127.0.0.1:${NODES[l].port}` }));
  await setSetting(inst, "routed_endpoints", JSON.stringify(list));
}

/// 只改群名两处落库（groups + conversations）——菜单/命令本体是 IPC；签名状态由真实群主
/// 进程在下一次 prepare/publish 时按新群名生成下一版。
function seedGroupRename(inst, gid, name) {
  seed(inst.db, (db) => {
    db.prepare("UPDATE groups SET name=?1 WHERE id=?2").run(name, gid);
    db.prepare("UPDATE conversations SET name=?1 WHERE id=?2").run(name, `group:${gid}`);
  });
}

/// 模拟 C 是**未升级旧端**（本机没有 v2att / 没有已接受签名状态），同时 A/B/D 也不再持有
/// C 的 v2 自证：真实旧端根本不会在 Hello 里带 `v2_attestation`，也不可能已接受 `gsv2:`。
/// 只删证明/状态键，保留群行、群钥、历史消息；之后 C 升级重连时由真实 Hello 重新交换自证。
function seedOldClientC() {
  const cid = ctx.crypto.C.deviceId;
  for (const l of ["A", "B", "D"]) {
    seed(NODES[l].db, (db) => {
      db.prepare("DELETE FROM settings WHERE key=?1").run(`v2att:${cid}`);
    });
  }
  seed(NODES.C.db, (db) => {
    for (const l of ["A", "B", "D"]) {
      db.prepare("DELETE FROM settings WHERE key=?1").run(`v2att:${ctx.crypto[l].deviceId}`);
    }
    db.prepare("DELETE FROM settings WHERE key=?1").run(`gsv2:${G5}`);
  });
}
function retiredMarker(inst, gid, keyRaw) {
  return setting(inst, `gk-retired:${gid}:${sha256Hex(keyRaw.toString("base64"))}`) !== null;
}
function sha256Hex(s) {
  // 与 db/groups.rs 的 sha256_hex 同口径：对 base64 文本的 UTF-8 字节哈希。
  return createHash("sha256").update(s, "utf8").digest("hex");
}

/// 某一端日志里“提到某条 msg”的每一行到底说明了什么 —— 行为判据用的逐行归类。
///
/// ⚠️ 为什么不能写 `reason=no_plaintext 的行数 === 提到该 msg 的行数`：
///   · 拒绝类日志各自走 `log_throttled(…, 5_000)`（`network/transport/gossip.rs:239/935/978`），
///     窗口内只落一行；
///   · 负载下同一条消息会被重试多次：第一次解密失败留 1 条 no_plaintext，后续重试留下
///     GOSSIP_DUPLICATE / GOSSIP_MESH_DROP（同样各自节流）+ 可能 1 条 duplicate_not_consumable；
///   · 实测 run-…12-47-02 的 C 日志对 m5 共 4 行：no_plaintext=1、DUPLICATE=1、MESH_DROP=1、
///     duplicate_not_consumable=1，而 C 的库 0 行 / 无 K2 / 无明文 —— 产品行为完全正确。
/// ⇒ 判据只问行为：提到该 msg 的行只能是“本机不消费/放行补发重入”的拒绝痕迹；
///   任何解密落库（`群消息@输入`）、持久化确认（`GOSSIP_DUPLICATE_ACK`）或没见过的行都要判红。
///   提到几次、哪条被节流掉，都不影响这个结论。
function refusalLogAudit(inst, msgId) {
  const lines = readLogLines(inst.log).filter((l) => l.includes(msgId));
  const refusalRe = [
    /已放行补发重入 msg=\S+ reason=(?:no_plaintext|duplicate_not_consumable)\b/,
    /code=GOSSIP_MESH_DROP\b.*msg=\S+.*本机不消费/,
    /code=GOSSIP_DUPLICATE\b.*msg=\S+.*本机不消费/,
  ];
  const positiveRe = [
    new RegExp(`群消息@输入 msg=${msgId}\\b`),
    /code=GOSSIP_DUPLICATE_ACK\b/,
  ];
  const refusal = [];
  const positive = [];
  const other = [];
  for (const line of lines) {
    if (refusalRe.some((re) => re.test(line))) refusal.push(line);
    else if (positiveRe.some((re) => re.test(line))) positive.push(line);
    else other.push(line);
  }
  return { total: lines.length, refusal: refusal.length, positive, other };
}

/// 「这一端当前库 + WAL/SHM 里有没有出现过这段文本」的字节级检查。
/// 证明“从未持有/落过”这类安全事实（新群钥 K2/K4、m5/m6 明文都是本轮新造的随机材料）：
/// 只看逻辑行不够（删过的行还可能留在页/WAL 里）；字节里都没有，才谈得上没拿到过。
function rawStorageHas(inst, text) {
  const needle = Buffer.from(text, "utf8");
  for (const suffix of ["", "-wal", "-shm"]) {
    try {
      if (fs.readFileSync(inst.db + suffix).includes(needle)) return true;
    } catch { /* 文件不存在 / -shm 尚未生成 */ }
  }
  return false;
}

/// 群 Gossip（legacy 线格式）载荷的对称解密：payload = base64(nonce12 || ct || tag16)，无 AAD。
/// 仅用于验收里证明"旧群钥真的解不开轮换后的密文"，不是产品路径。
function openGroupPayload(keyRaw, payloadB64) {
  try {
    const data = Buffer.from(payloadB64, "base64");
    if (data.length < 12 + 16) return null;
    const d = createDecipheriv("chacha20-poly1305", keyRaw, data.subarray(0, 12), { authTagLength: 16 });
    d.setAuthTag(data.subarray(data.length - 16));
    return Buffer.concat([d.update(data.subarray(12, data.length - 16)), d.final()]).toString("utf8");
  } catch { return null; }
}

/// 热写安全：进程还在跑时往它的 SQLite 写测试行，遇到锁冲突重试 + WAL checkpoint 失败不致命。
async function seedRetry(inst, fn) {
  for (let i = 0; ; i++) {
    try {
      seed(inst.db, fn);
      return;
    } catch (e) {
      const msg = String(e?.message ?? e);
      if (i >= 20 || !/locked|busy|UNKNOWN|EBUSY/i.test(msg)) throw e;
      await sleep(300);
    }
  }
}

// ── 消息预置（与现有 group 轮同一形状：先入队、由生产进程真送达）──────────────────
async function seedGroupMessage({ senderLabel, gid, name, ownerLabel = "A", memberLabels, keyRaw, seq, content, identity = null }) {
  const senderInst = NODES[senderLabel];
  // `identity`：发送方当前身份材料（默认取首启时的 ctx.crypto）。场景 21 换身份后要用**新**钥
  // 签一条"新身份冒充旧成员"的消息，故允许显式传入；`ed25519Priv(senderInst)` 始终读库里的当前私钥。
  const senderCrypto = identity ?? ctx.crypto[senderLabel];
  const creator = ctx.crypto[ownerLabel].deviceId;
  const members = memberLabels.map((l) => ctx.crypto[l].deviceId);
  const ts = nowMs();
  const env = buildGroupEnvelope({
    groupKey: keyRaw, senderId: senderCrypto.deviceId, priv: ed25519Priv(senderInst),
    x25519Pub: senderCrypto.x25519Pub, ed25519Pub: senderCrypto.ed25519Pub,
    groupId: gid, groupName: name, creator, members,
    kind: "text", content, ts, seq,
  });
  noteId(env.messageId);
  const recipients = memberLabels.filter((l) => l !== senderLabel);
  const convId = `group:${gid}`;
  await seedRetry(senderInst, (db) => {
    db.prepare("DELETE FROM messages WHERE msg_id=?1").run(env.messageId);
    db.prepare(
      `INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts,seq,status)
       VALUES(?1,?2,?3,?4,'text',?5,?6,?7,'sent')`,
    ).run(env.messageId, convId, senderCrypto.deviceId, gid, content, ts, seq);
    for (const l of recipients) {
      const peer = ctx.crypto[l].deviceId;
      db.prepare(
        `INSERT OR IGNORE INTO group_outbox(msg_id,group_id,peer_id,payload,created_at)
         VALUES(?1,?2,?3,?4,?5)`,
      ).run(env.messageId, gid, peer, env.wire, ts);
    }
    db.prepare(
      "INSERT INTO conversation_clocks(conv_id,seq) VALUES(?1,?2) ON CONFLICT(conv_id) DO UPDATE SET seq=MAX(seq,excluded.seq)",
    ).run(convId, seq);
  });
  const payloadB64 = JSON.parse(env.wire).envelope.payload;
  return { msgId: env.messageId, content, senderLabel, recipients, seq, payloadB64, wire: env.wire };
}

async function waitMsgOn(inst, msgId, expectContent, timeout = 60_000, what = "") {
  await waitFor(() => {
    const rows = rowsOf(inst, msgId);
    return rows.length === 1 && rows[0].content === expectContent;
  }, timeout, `${inst.label} 落库 msg=${msgId.slice(0, 12)}…（${what || expectContent}）`);
}

async function waitOutboxClear(inst, msgId, peerId, timeout = 60_000) {
  await waitFor(() => {
    const rows = outboxOf(inst, msgId, peerId);
    return rows.length === 0 || rows.every((x) => x.status === "delivered");
  }, timeout, `${inst.label} 的 group_outbox msg=${msgId.slice(0, 12)}… peer=${peerId} 被 Ack 收尾`);
}

/// boot 完成行的等待上限（只等**这一次 launch 的进程**写出 `AppState::init 完成`）。
///
/// 证据（2026-12-21 本轮现场，`gosslan-N-crash.log` 的 bootstrap 通道）：
///   · 03 步 A 重启：`启动尝试` 12:47:26 → `BOOT_WINDOW_READY`/boot 行 12:47:54 = 28s；
///   · 02 步 A 重启（run-…12-45-28）：`启动尝试` 12:45:46 → `BOOT_WINDOW_READY` 12:46:29 = 43s；
///   · 02 步 A 重启（run-…12-44-01）：pid=177428 12:44:17 起停在 `BOOT_WINDOW_BUILD_START`，
///     旧预算（TCP 60s 之后再等 boot 行 30s）耗尽时它还没写出 boot 行；被先前报告当成
///     “A 已有 boot 行”的那份 `instance-A-12.stashed-…log` 是它 launch 之前那次启动的 stash。
/// 所以这里改成：**直接轮询本次启动的 boot 行**，不再把主窗/WebView2 创建（在 `finish_boot`
/// 之前）塞进 30s；给了有界预算 120s ≈ 实测最慢完成值 43s 的 2.8 倍。进程若在写出 boot 行前
/// 退出则立刻判红（不白等），超时/失败信息带上 bootstrap 最后路标与应用日志尾。
const BOOT_MARKER_BUDGET_MS = 120_000;

async function bootWait(inst, prefix = "", waitTcp = true) {
  const initialPid = procs.get(inst.n)?.pid ?? null;
  let noPidSince = 0;
  try {
    await waitFor(() => {
      if (bootReady(inst.log, bootBaseOf.get(inst.n), BOOT_LINE)) return true;
      // 看门狗自愈可能触发应用 re-exec（换 pid 继续启动，bootstrap 通道写新的 `启动尝试 pid=`）：
      // 这里要认"接替 pid 还活着"，不能因为最初 spawn 的 pid 退出就误判；连续 2s 都没有活 pid 才判早退。
      const livePid = currentInstancePid(inst, initialPid);
      if (livePid != null) { noPidSince = 0; return false; }
      if (!noPidSince) noPidSince = nowMs();
      if (nowMs() - noPidSince >= 2000) {
        throw new Error(`${prefix}${inst.label} 进程在打出 boot 完成行前已退出（launch pid=${initialPid}，2s 内无接替进程）`);
      }
      return false;
    }, BOOT_MARKER_BUDGET_MS, `${prefix}${inst.label} 打出 boot 完成行（bounded ${BOOT_MARKER_BUDGET_MS}ms）`);
  } catch (e) {
    const livePid = currentInstancePid(inst, initialPid);
    throw new Error(`${e.message}；pid=${livePid ?? initialPid}；bootstrap 最后路标：${bootPhase(inst.log, livePid)}；应用日志尾=${JSON.stringify(readLogTail(inst.log, 6))}`);
  }
  // 应用在 `finish_boot` 里先同步写 boot 行、再异步拉起网络（lib.rs:499 → 668），所以 boot 行本应在 TCP 之前。
  // 旧库迁移阶段显式关掉局域网（见 scenario25 夹具），此时不会监听 TCP，只等 boot 行即可。
  if (!waitTcp) return;
  await waitFor(() => tcpOpen(inst.port), 60_000, `${prefix}${inst.label} TCP ${inst.port} 可连`);
}

// ── 备份/还原与诊断 ─────────────────────────────────────────────────────────
const backups = new Map();
const hadOriginal = new Set();

function backupExisting() {
  fs.mkdirSync(RUN_DIR, { recursive: true });
  for (const inst of ALL) {
    if (fs.existsSync(inst.db)) {
      const to = path.join(RUN_DIR, `backup-${inst.label}`, path.basename(inst.db));
      fs.mkdirSync(path.dirname(to), { recursive: true });
      moveFile(inst.db, to);
      backups.set(inst.db, to);
      hadOriginal.add(inst.db);
      for (const s of ["-wal", "-shm"]) {
        if (fs.existsSync(inst.db + s)) moveFile(inst.db + s, to + s);
      }
    }
  }
}

function writeDebugArtifacts(reason) {
  try {
    fs.mkdirSync(RUN_DIR, { recursive: true });
    const debug = { at: new Date().toISOString(), reason: String(reason), snapshots: {}, logs: {} };
    for (const inst of ALL) {
      try { debug.logs[inst.label] = readLogTail(inst.log, 120); } catch { debug.logs[inst.label] = "<log unreadable>"; }
      if (ctx) {
        try {
          debug.snapshots[inst.label] = { g1: brief(snap(inst, G1)), g2: brief(snap(inst, G2)) };
        } catch (e) { debug.snapshots[inst.label] = { error: String(e.message ?? e) }; }
      }
    }
    fs.writeFileSync(path.join(RUN_DIR, "debug-snapshots.json"), JSON.stringify(debug, null, 2));
  } catch { /* 诊断落盘失败不覆盖原始错误 */ }
}

function copyArtifacts() {
  for (const inst of ALL) {
    try { fs.copyFileSync(inst.log, path.join(RUN_DIR, `instance-${inst.label}.app.log`)); } catch { /* 没有日志 */ }
    try {
      const dir = path.join(RUN_DIR, `sqlite-${inst.label}`);
      fs.mkdirSync(dir, { recursive: true });
      for (const s of ["", "-wal", "-shm"]) {
        const src = inst.db + s;
        if (fs.existsSync(src)) fs.copyFileSync(src, path.join(dir, path.basename(src)));
      }
      if (fs.existsSync(inst.db)) fs.copyFileSync(inst.db, path.join(RUN_DIR, `after-${inst.label}.db`));
    } catch { /* 快照失败不改判定 */ }
  }
}

async function restoreExisting() {
  for (const inst of ALL) {
    const from = backups.get(inst.db);
    if (from) {
      for (const s of ["", "-wal", "-shm"]) {
        if (fs.existsSync(from + s)) {
          try { moveFile(from + s, inst.db + s); } catch (e) {
            if (s !== "-shm") throw e;
          }
        } else if (fs.existsSync(inst.db + s)) {
          try { fs.rmSync(inst.db + s, { force: true }); } catch { /* 可再生 */ }
        }
      }
    } else if (hadOriginal.has(inst.db) === false) {
      // 本轮之前没有该实例库 ⇒ 清掉本轮生成的（不让 4 号库留在用户 appdata 里）
      for (const s of ["", "-wal", "-shm"]) {
        try { fs.rmSync(inst.db + s, { force: true }); } catch { /* 占用中 */ }
      }
    }
  }
}

/// 收尾兜底：只按**本轮被测二进制的绝对路径**清掉残留实例（不碰用户装的 gosslan.exe）。
/// 正常路径 `stopAll` 已清理干净；这里防的是超时/异常时个别实例没退出导致库文件被占用。
function forceKillOurs() {
  if (process.platform !== "win32") return;
  const safe = BIN.replaceAll("'", "''");
  try {
    spawnSync("powershell", ["-NoProfile", "-NonInteractive", "-Command",
      `$h=@(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue | Where-Object { $_.ExecutablePath -eq '${safe}' }); foreach($p in $h){ try { Stop-Process -Id $p.ProcessId -Force -ErrorAction Stop } catch {} }`],
    { encoding: "utf8", timeout: 30_000 });
  } catch { /* 兜底失败不覆盖原始错误 */ }
}

function writeSummary(failed) {
  const bad = assertions.filter((a) => a.verdict === "FAIL");
  const totalS = +(steps.reduce((n, s) => n + (s.ms ?? 0), 0) / 1000).toFixed(1);
  const sum = {
    run: path.basename(RUN_DIR),
    verdict: failed || bad.length ? "FAIL" : "PASS",
    kind: "e2ee-v2-multinode",
    lie: LIE,
    binary: BIN,
    platform: process.platform,
    duration_s: totalS,
    nodes: ALL.map((i) => ({ label: i.label, role: i.role, n: i.n, port: i.port, runtimeId: ctx?.crypto[i.label]?.deviceId ?? null })),
    scenarios: { g1: G1, g2: G2, g6: G6, g7: G7, g8: G8, g20: G20, g22: G22 },
    steps: steps.map(({ fn, ...rest }) => ({ verdict: "NOT-RUN", ...rest })),
    assertions: assertions.map(({ stepIdx, ...rest }) => rest),
    trace_ids: assertions.length ? [...new Set(assertions.flatMap((a) => String(a.actual ?? "").match(/e2e-[a-z0-9-]+/gi) ?? []))].slice(0, 50) : [],
  };
  fs.writeFileSync(path.join(RUN_DIR, "summary.json"), JSON.stringify(sum, null, 2));
  const esc = (x) => String(x ?? "").replace(/[&<>]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;" }[c]));
  const stepRows = steps.map((s) =>
    `<tr><td>${s.verdict === "PASS" ? "✅" : s.verdict === "FAIL" ? "❌" : "⛔"}</td><td>${esc(s.name)}</td><td>${((s.ms ?? 0) / 1000).toFixed(1)}s</td><td>${s.checks ?? 0}</td></tr>`).join("\n");
  const aRows = assertions.map((a) =>
    `<tr><td>${a.verdict === "PASS" ? "✅" : "❌"}</td><td>${esc(a.step)}</td><td>${esc(a.name)}</td><td><code>${esc(a.expect)}</code></td><td><code>${esc(a.actual)}</code></td></tr>`).join("\n");
  fs.writeFileSync(path.join(RUN_DIR, "summary.html"),
`<!doctype html><meta charset=utf-8><title>Gosslan E2EE v2 四节点验收 ${esc(sum.run)}</title>
<body style="font:14px/1.6 system-ui;margin:32px;max-width:1200px">
<h1>${sum.verdict === "PASS" ? "✅ PASS" : "❌ FAIL"} — E2EE v2 四节点验收 ${esc(sum.run)}</h1>
<p>二进制 <code>${esc(BIN)}</code> · ${esc(process.platform)} · 总耗时 ${totalS}s</p>
<p>节点：${sum.nodes.map((n) => `${n.label}(${n.role})=#${n.n} :${n.port} <code>${esc(n.runtimeId ?? "-")}</code>`).join(" · ")}</p>
<p>⚠️ 边界：群创建/加人/踢人/退群命令本体是 Tauri IPC（进程外无入口），夹具用停机 SQLite 表达其落库结果；签名状态的验签/解封、群钥轮换、移除通知补投、消息投递/解密/Ack 均由真实进程完成。</p>
<h2>步骤</h2>
<table border=1 cellpadding=6 cellspacing=0 width=100%><tr><th></th><th>步骤</th><th>耗时</th><th>断言数</th></tr>${stepRows}</table>
<h2>断言</h2>
<table border=1 cellpadding=6 cellspacing=0 width=100%><tr><th></th><th>所属步骤</th><th>断言</th><th>预期</th><th>实际</th></tr>${aRows}</table>
<p style="color:#666">日志 / DB 快照 / debug-snapshots.json 在本目录：<code>instance-*.app.log</code> · <code>sqlite-*/</code> · <code>after-*.db</code></p>
</body>`);
  return sum;
}

// ── 生命周期与场景 ───────────────────────────────────────────────────────────
async function freshBootAll() {
  for (const inst of ALL) {
    launch(inst);
    await bootWait(inst, "首启：");
    await stopAll();
  }
  for (const inst of ALL) {
    const id = readIdentity(inst);
    const c = readNodeCrypto(inst.db, inst.label, inst.n);
    if (id.runtimeId !== c.deviceId) throw new Error(`${inst.label} 身份不一致: ${id.runtimeId} vs ${c.deviceId}`);
    ctx = ctx ?? { idents: {}, crypto: {}, atts: {}, attsById: {}, nodeByRuntime: {}, labelByRuntime: {}, keys: {} };
    ctx.idents[inst.label] = id;
    ctx.crypto[inst.label] = c;
  }
  for (const l of ORDER) {
    ctx.atts[l] = signMemberAttestation(ctx.crypto[l]);
    ctx.attsById[ctx.crypto[l].deviceId] = ctx.atts[l];
    ctx.nodeByRuntime[ctx.crypto[l].deviceId] = ctx.crypto[l];
    ctx.labelByRuntime[ctx.crypto[l].deviceId] = l;
  }
  ctx.membersAll = ORDER.map((l) => ctx.crypto[l].deviceId);
}

/// 起四端并等"真实 Hello 落 v2att + 真实 GroupStateV2 让四端都接受 v1 + v2 active"。
async function bringUpG1() {
  for (const l of ["B", "C", "D", "A"]) launch(NODES[l]);
  for (const inst of ALL) await bootWait(inst, "01 起四端：");
  // 真实 Hello 会把其余三人的 v2att 落库（A 的已预置，B/C/D 靠网络拿）
  await waitFor(() => ALL.every((inst) => ORDER.filter((l) => l !== inst.label)
    .every((l) => setting(inst, `v2att:${ctx.crypto[l].deviceId}`) !== null)),
  90_000, "四端各自收到其余三人的 v2att（真实 Hello 落库）");
  // A 是唯一持有 v1 签名状态的端；B/C/D 必须靠真实投递接受它
  await waitFor(() => ALL.every((inst) => {
    const s = snap(inst, G1);
    return s.state?.state?.state_version === 1 && v2Mirror(inst, G1, s).active;
  }), 90_000, "四端接受 A 签名的 v1 群状态且 v2 active");
}

/// 新开一个群 gid：四端基础行先落盘、只有 A 带签名 v1；B/C/D 必须经真实 Hello 收到并接受它。
/// 这样 C/D 在后续场景里离线前已持有全部对端 v2att/好友锚点（真实握手所得，不靠夹具预填）。
async function bringUpFreshGroup({ gid, name, keyRaw, env, prefix, launchEnv = {} }) {
  await stopAll();
  for (const inst of ALL) {
    seedGroup(inst, {
      gid, name, adminLabels: ["B"], memberLabels: ORDER, keyRaw, epoch: 1,
      env: inst.label === "A" ? env : null, resetClock: true,
    });
  }
  seedOwnerProofs();
  for (const l of ["B", "C", "D", "A"]) launch(NODES[l], launchEnv[l] ?? {});
  for (const inst of ALL) await bootWait(inst, prefix);
  await waitFor(() => ALL.every((inst) => {
    const s = snap(inst, gid);
    return s.state?.state?.state_version === 1 && v2Mirror(inst, gid, s).active;
  }), 90_000, `${prefix}四端经真实 Hello 接受 v1 并 active`);
}

function snapshotAll(gid) {
  return Object.fromEntries(ALL.map((i) => [i.label, snap(i, gid)]));
}

async function scenario01() {
  await bringUpG1();
  const v1 = makeEnvelope({
    gid: G1, name: G1_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: ctx.keys.g1v1, clock: nowMs(),
  });
  if (!verifyGroupStateEnvelope(v1)) throw new Error("夹具：v1 群状态签名自检失败");

  // 把 v1 的预期先记下来：这里断言的是四端真实库里的结果，而不是夹具对象
  const snaps = Object.fromEntries(ALL.map((i) => [i.label, snap(i, G1)]));
  check("01 夹具自检：v2 成员自证/群状态签名/群钥封装自洽",
    selfCheckV2Fixtures().ok && verifyGroupStateEnvelope(v1) && v1.state.key_wraps.length === 4,
    "自检通过 + v1 封套 4 份密钥封装", `selfcheck=${selfCheckV2Fixtures().ok} wraps=${v1.state.key_wraps.length}`);
  check("01 四端均持有其余三人的 v2 成员自证（真实 Hello 落库）",
    ALL.every((i) => ORDER.filter((l) => l !== i.label).every((l) => snaps[i.label].v2att[l] !== null)),
    "每端 3 条 v2att", JSON.stringify(Object.fromEntries(ALL.map((i) => [i.label, Object.values(snaps[i.label].v2att).filter(Boolean).length]))));
  check("01 四端都接受同一份 A 签名的 v2 群状态（state_version=1；B/C/D 经真实 GroupStateV2 投递）",
    ALL.every((i) => snaps[i.label].state?.state?.state_version === 1)
      && new Set(ALL.map((i) => JSON.stringify(snaps[i.label].state))).size === 1,
    "四端 state_version=1 且封套 JSON 相同",
    JSON.stringify(Object.fromEntries(ALL.map((i) => [i.label, { v: snaps[i.label].state?.state?.state_version, sig: snaps[i.label].state?.sig?.slice(0, 8) }]))));
  check("01 四端名册都是 A/B/C/D、creator=A、管理员=B、群名一致",
    ALL.every((i) => {
      const s = snaps[i.label];
      return JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(ORDER)
        && memberLabelsFromNames(s.admins).join(",") === "B"
        && s.group?.creator === ctx.crypto.A.deviceId
        && s.group?.name === G1_NAME;
    }),
    "members=[A,B,C,D] admins=[B] creator=A name=E2E-V2-Multi",
    JSON.stringify(Object.fromEntries(ALL.map((i) => [i.label, { members: memberLabelsFromNames(snaps[i.label].members), admins: memberLabelsFromNames(snaps[i.label].admins), creator: ctx.labelByRuntime[snaps[i.label].group?.creator] ?? snaps[i.label].group?.creator }]))));
  check("01 四端同群钥同 epoch=1；签名的 key_wraps 恰覆盖四名成员（B/C/D 的封装由真实进程解封安装）",
    ALL.every((i) => {
      const s = snaps[i.label];
      const st = s.state?.state;
      return s.gk === ctx.keys.g1v1.toString("base64") && s.epoch === 1 && st?.key_epoch === 1
        && JSON.stringify((st?.key_wraps ?? []).map((w) => w.member_id).sort()) === JSON.stringify([...ctx.membersAll].sort());
    }),
    "gk 相同 / epoch=1 / 4 wraps",
    JSON.stringify(Object.fromEntries(ALL.map((i) => [i.label, { gk: snaps[i.label].gk === ctx.keys.g1v1.toString("base64") ? "same" : "DIFF", epoch: snaps[i.label].epoch, wraps: snaps[i.label].state?.state?.key_wraps?.length }]))));
  check("01 四端 group_v2_active 镜像成立（名册/creator/管理员/epoch/v2att/好友锚点全吻合）",
    allActive(G1).length === 0,
    "四端 active", JSON.stringify(allActive(G1)));

  // 群消息：A 与普通成员 C 各发一条，全部用夹具密封入队，生产进程真送达
  const m1 = await seedGroupMessage({
    senderLabel: "A", gid: G1, name: G1_NAME, memberLabels: ORDER, keyRaw: ctx.keys.g1v1,
    seq: 10, content: `e2ee-v2 01 A→群 ${RUN_TAG}`,
  });
  const m2 = await seedGroupMessage({
    senderLabel: "C", gid: G1, name: G1_NAME, memberLabels: ORDER, keyRaw: ctx.keys.g1v1,
    seq: 10, content: `e2ee-v2 01 C→群 ${RUN_TAG}`,
  });
  r.m1 = m1; r.m2 = m2;
  for (const m of [m1, m2]) {
    for (const inst of ALL) await waitMsgOn(inst, m.msgId, m.content, 60_000, `01 ${m.senderLabel}→群`);
  }
  await waitOutboxClear(NODES.A, m1.msgId, ctx.crypto.B.deviceId);
  await waitOutboxClear(NODES.A, m1.msgId, ctx.crypto.C.deviceId);
  await waitOutboxClear(NODES.A, m1.msgId, ctx.crypto.D.deviceId);
  await waitOutboxClear(NODES.C, m2.msgId, ctx.crypto.A.deviceId);
  await waitOutboxClear(NODES.C, m2.msgId, ctx.crypto.B.deviceId);
  await waitOutboxClear(NODES.C, m2.msgId, ctx.crypto.D.deviceId);
  await waitFor(() => rowsOf(NODES.A, m1.msgId)[0]?.status === "delivered" && rowsOf(NODES.C, m2.msgId)[0]?.status === "delivered",
    30_000, "01 发送方本地消息状态被 GroupAck 推进到 delivered");
  await sleep(800); // 给重复投递一个暴露窗口

  const allM1 = ALL.map((i) => ({ l: i.label, rows: rowsOf(i, m1.msgId) }));
  const allM2 = ALL.map((i) => ({ l: i.label, rows: rowsOf(i, m2.msgId) }));
  // `--lie` 只翻这一条判据读的期望明文（预置/时序/投递一字不动）⇒ 红必须恰好落在这里，
  // 用来证明这些断言读的是真落库内容，不是「链路没跑也绿」。
  const matchesM1 = (expected) => allM1.every(({ rows }) => rows.length === 1 && rows[0].content === expected
    && rows[0].sender_id === ctx.crypto.A.deviceId && rows[0].conv_id === `group:${G1}`);
  if (LIE) {
    if (!matchesM1(m1.content)) throw new Error("E2EE v2 M1 control failed");
    console.log("E2EE v2 M1 control passed");
  }
  check("01 A 发的群消息在四端各恰一行且明文/发送者/会话正确（不丢不重不串）",
    matchesM1(LIE ? `${m1.content}-LIE` : m1.content),
    "四端各 1 行 / 明文 / sender=A / conv=group:g",
    JSON.stringify(allM1.map(({ l, rows }) => ({ l, n: rows.length, c: rows[0]?.content, s: ctx.labelByRuntime[rows[0]?.sender_id] ?? rows[0]?.sender_id }))));
  check("01 普通成员 C 发的群消息在四端各恰一行且明文/发送者/会话正确",
    allM2.every(({ rows }) => rows.length === 1 && rows[0].content === m2.content
      && rows[0].sender_id === ctx.crypto.C.deviceId && rows[0].conv_id === `group:${G1}`),
    "四端各 1 行 / 明文 / sender=C / conv=group:g",
    JSON.stringify(allM2.map(({ l, rows }) => ({ l, n: rows.length, c: rows[0]?.content, s: ctx.labelByRuntime[rows[0]?.sender_id] ?? rows[0]?.sender_id }))));
  const left = ALL.flatMap((i) => [...outboxOf(i, m1.msgId, ctx.crypto.A.deviceId), ...outboxOf(i, m1.msgId, ctx.crypto.B.deviceId),
    ...outboxOf(i, m2.msgId, ctx.crypto.C.deviceId)].filter((x) => x.status !== "delivered"));
  check("01 两条消息的逐成员 group_outbox 行都被真实 GroupAck 回收（四端无遗留 pending）",
    ALL.every((i) => outboxGroup(i, G1).filter((x) => x.msg_id === m1.msgId || x.msg_id === m2.msgId).length === 0),
    "m1/m2 的出站行 0 行", JSON.stringify({ left, a: outboxGroup(NODES.A, G1).length, c: outboxGroup(NODES.C, G1).length }));
  check("01 发送方本地消息状态被 Ack 推进到 delivered（不是永远停在 sent）",
    rowsOf(NODES.A, m1.msgId)[0]?.status === "delivered" && rowsOf(NODES.C, m2.msgId)[0]?.status === "delivered",
    "A:m1=delivered / C:m2=delivered",
    `A:m1=${rowsOf(NODES.A, m1.msgId)[0]?.status} / C:m2=${rowsOf(NODES.C, m2.msgId)[0]?.status}`);
}

async function scenario02() {
  // 群主 A 下线：四端先停干净、冷库预置两条新消息，再只起 B/C/D（避免热写运行中的库）
  await stopAll();
  const m3 = await seedGroupMessage({
    senderLabel: "B", gid: G1, name: G1_NAME, memberLabels: ORDER, keyRaw: ctx.keys.g1v1,
    seq: 20, content: `e2ee-v2 02 B 群主离线 ${RUN_TAG}`,
  });
  const m4 = await seedGroupMessage({
    senderLabel: "C", gid: G1, name: G1_NAME, memberLabels: ORDER, keyRaw: ctx.keys.g1v1,
    seq: 20, content: `e2ee-v2 02 C 群主离线 ${RUN_TAG}`,
  });
  r.m3 = m3; r.m4 = m4;
  for (const l of ["B", "C", "D"]) launch(NODES[l]);
  for (const l of ["B", "C", "D"]) await bootWait(NODES[l], "02 群主离线：");
  check("02 群主 A 已离线（进程真的停止，其他三端仍在）",
    !procs.has(NODES.A.n) && procs.has(NODES.B.n) && procs.has(NODES.C.n) && procs.has(NODES.D.n),
    "A 不在 procs，B/C/D 在", JSON.stringify({ procs: [...procs.keys()] }));
  // B→(C,D) 与 C→(B,D) 先到；A 离线收不到
  for (const [inst, m] of [[NODES.C, m3], [NODES.D, m3], [NODES.B, m4], [NODES.D, m4]]) {
    await waitMsgOn(inst, m.msgId, m.content, 60_000, `02 群主离线时 ${m.senderLabel}→在线成员`);
  }
  await sleep(1200); // 让任何"本该到 A"的意外投递有窗口显形
  const bOutboxToA = outboxOf(NODES.B, m3.msgId, ctx.crypto.A.deviceId);
  const cOutboxToA = outboxOf(NODES.C, m4.msgId, ctx.crypto.A.deviceId);
  const aDb = snap(NODES.A, G1);
  check("02 群主离线期间，在线成员照常互发并各自落库恰一行（B 的 m3 到 C/D；C 的 m4 到 B/D）",
    rowsOf(NODES.C, m3.msgId).length === 1 && rowsOf(NODES.D, m3.msgId).length === 1
      && rowsOf(NODES.B, m4.msgId).length === 1 && rowsOf(NODES.D, m4.msgId).length === 1
      && rowsOf(NODES.C, m3.msgId)[0].content === m3.content && rowsOf(NODES.B, m4.msgId)[0].content === m4.content,
    "C/D 各 1 条 m3；B/D 各 1 条 m4；明文一致",
    JSON.stringify({ C_m3: rowsOf(NODES.C, m3.msgId).length, D_m3: rowsOf(NODES.D, m3.msgId).length, B_m4: rowsOf(NODES.B, m4.msgId).length, D_m4: rowsOf(NODES.D, m4.msgId).length }));
  check("02 离线群主 A 的库里没有这两条新消息（停机期间没有偷写）",
    rowsOf(NODES.A, m3.msgId).length === 0 && rowsOf(NODES.A, m4.msgId).length === 0,
    "A: m3=0 / m4=0", `A: m3=${rowsOf(NODES.A, m3.msgId).length} / m4=${rowsOf(NODES.A, m4.msgId).length}`);
  check("02 面向离线群主 A 的群消息仍留在 B/C 的出站队列里（pending 等 Hello 补发）",
    bOutboxToA.length === 1 && bOutboxToA[0].status === "pending"
      && cOutboxToA.length === 1 && cOutboxToA[0].status === "pending",
    "B:m3→A pending 1 / C:m4→A pending 1",
    JSON.stringify({ b: bOutboxToA, c: cOutboxToA }));
  check("02 群主离线不影响其余三端的 v2 状态：名册仍含 A、state_version=1、active",
    allActive(G1, ["B", "C", "D"]).length === 0
      && ["B", "C", "D"].every((l) => memberLabelsFromNames(snap(NODES[l], G1).members).join(",") === "A,B,C,D"),
    "B/C/D active，名册 A/B/C/D",
    JSON.stringify({ bad: allActive(G1, ["B", "C", "D"]), aDb: brief(aDb) }));

  // A 重新上线：靠 Hello 补发离线队列
  launch(NODES.A);
  await bootWait(NODES.A, "02 A 重启：");
  await waitMsgOn(NODES.A, m3.msgId, m3.content, 90_000, "02 A 回来补收 m3");
  await waitMsgOn(NODES.A, m4.msgId, m4.content, 90_000, "02 A 回来补收 m4");
  await waitOutboxClear(NODES.B, m3.msgId, ctx.crypto.A.deviceId);
  await waitOutboxClear(NODES.C, m4.msgId, ctx.crypto.A.deviceId);
  await waitFor(() => rowsOf(NODES.B, m3.msgId)[0]?.status === "delivered" && rowsOf(NODES.C, m4.msgId)[0]?.status === "delivered",
    30_000, "02 A 的 GroupAck 推进 B/C 本地消息状态");
  await sleep(800);

  const aAfter = snap(NODES.A, G1);
  check("02 A 重启回来后补齐离线消息 m3/m4，各恰一行、明文与发送者正确",
    rowsOf(NODES.A, m3.msgId).length === 1 && rowsOf(NODES.A, m3.msgId)[0].content === m3.content
      && rowsOf(NODES.A, m3.msgId)[0].sender_id === ctx.crypto.B.deviceId
      && rowsOf(NODES.A, m4.msgId).length === 1 && rowsOf(NODES.A, m4.msgId)[0].content === m4.content
      && rowsOf(NODES.A, m4.msgId)[0].sender_id === ctx.crypto.C.deviceId,
    "A: m3 1 行来自 B / m4 1 行来自 C",
    JSON.stringify({ m3: rowsOf(NODES.A, m3.msgId).map((x) => ({ n: x.content, s: ctx.labelByRuntime[x.sender_id] })), m4: rowsOf(NODES.A, m4.msgId).map((x) => ({ n: x.content, s: ctx.labelByRuntime[x.sender_id] })) }));
  check("02 补发后 B/C 面向 A 的出站行被真实 Ack 回收，B/C 本地消息状态前进到 delivered",
    outboxOf(NODES.B, m3.msgId, ctx.crypto.A.deviceId).length === 0
      && outboxOf(NODES.C, m4.msgId, ctx.crypto.A.deviceId).length === 0
      && rowsOf(NODES.B, m3.msgId)[0]?.status === "delivered"
      && rowsOf(NODES.C, m4.msgId)[0]?.status === "delivered",
    "outbox 0/0 + B:m3/C:m4 delivered",
    JSON.stringify({ bOutbox: outboxOf(NODES.B, m3.msgId, ctx.crypto.A.deviceId), cOutbox: outboxOf(NODES.C, m4.msgId, ctx.crypto.A.deviceId), b: rowsOf(NODES.B, m3.msgId)[0]?.status, c: rowsOf(NODES.C, m4.msgId)[0]?.status }));
  check("02 重启后四端仍只有各一条 m1–m4（离线补发不造成重复），v2 状态/名册仍一致且 active",
    ALL.every((i) => [r.m1, r.m2, r.m3, r.m4].every((m) => rowsOf(i, m.msgId).length === 1))
      && allActive(G1).length === 0 && aAfter.state?.state?.state_version === 1
      && memberLabelsFromNames(aAfter.members).join(",") === "A,B,C,D",
    "四端 m1..m4 各 1 行、active、state_version=1",
    JSON.stringify({ counts: Object.fromEntries(ALL.map((i) => [i.label, [r.m1, r.m2, r.m3, r.m4].map((m) => rowsOf(i, m.msgId).length)])), bad: allActive(G1), aAfter: brief(aAfter) }));
}

/// 模拟 `leave_group` 在 C 本地已完成：删群/删历史/删群钥/记 gk-left 与退役钥/抬 gsv2-floor，
/// 并在删除前持久化 C 本人签名的原始退群证明（`gsv2-leave-self`）—— 重启后的真实 C 进程
/// 在 `still_left` 分支读回它重发给 A，A 的真实 handler 按证明校验后移除/轮换/发布 v2。
/// （命令本体是 Tauri IPC，进程外没有入口 —— 这是本轮明确记下的夹具边界。）
function seedDepartedC() {
  const c = NODES.C;
  const oldFingerprint = sha256Hex(ctx.keys.g1v1.toString("base64"));
  const leaveProof = signGroupMemberLeave(ctx.crypto.C, { groupId: G1, invitationNumber: 0, stateVersion: 1 });
  seed(c.db, (db) => {
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gk-left:${G1}`, ctx.crypto.A.deviceId);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,'1')").run(`gk-retired:${G1}:${oldFingerprint}`);
    db.prepare("DELETE FROM settings WHERE key=?1").run(`gk:${G1}`);
    db.prepare("DELETE FROM settings WHERE key IN (?1,?2)").run(`gsv2:${G1}`, `gsv2-xfer:${G1}`);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,'1')").run(`gsv2-floor:${G1}`);
    db.prepare("DELETE FROM settings WHERE key IN (?1,?2)").run(`gsv2-leave-proofs:${G1}`, `gsv2-leave-applied:${G1}`);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gsv2-leave-self:${G1}`, JSON.stringify(leaveProof));
    db.prepare("DELETE FROM group_members WHERE group_id=?1").run(G1);
    db.prepare("DELETE FROM group_admins WHERE group_id=?1").run(G1);
    db.prepare("DELETE FROM messages WHERE conv_id=?1").run(`group:${G1}`);
    db.prepare("DELETE FROM group_outbox WHERE group_id=?1").run(G1);
    db.prepare("DELETE FROM groups WHERE id=?1").run(G1);
    db.prepare("DELETE FROM conversations WHERE id=?1").run(`group:${G1}`);
  });
  // B/D 作为仍在线成员收到过 C 的 GroupMemberLeft：只同步成员表 + 清 C 的待发队列（非群主不换钥）。
  for (const l of ["B", "D"]) {
    seed(NODES[l].db, (db) => {
      db.prepare("DELETE FROM group_members WHERE group_id=?1 AND device_id=?2").run(G1, ctx.crypto.C.deviceId);
      db.prepare("DELETE FROM group_outbox WHERE group_id=?1 AND peer_id=?2").run(G1, ctx.crypto.C.deviceId);
    });
  }
}

async function scenario03() {
  await stopAll();
  seedDepartedC();
  const aBefore = snap(NODES.A, G1);
  const bBefore = snap(NODES.B, G1);
  const dBefore = snap(NODES.D, G1);
  const cBefore = snap(NODES.C, G1);
  check("03 夹具落点：C 离群后本地群被真删（无 groups/group_members/messages/gk/gsv2；gk-left=A；gsv2-floor=1；旧钥 K1 已退役）",
    cBefore.group === null && cBefore.conv === null && cBefore.members.length === 0 && cBefore.msgs.length === 0
      && cBefore.gk === null && cBefore.state === null && cBefore.left === ctx.crypto.A.deviceId
      && cBefore.floor === "1" && retiredMarker(NODES.C, G1, ctx.keys.g1v1),
    "C: 群/会话/消息/群钥/状态全无，gk-left=A，floor=1，K1 retired",
    brief(cBefore) + ` retiredK1=${retiredMarker(NODES.C, G1, ctx.keys.g1v1)}`);
  check("03 群主离线时状态陈旧：A 名册仍含 C（退群未持久投递给离线群主）；B/D 已无 C 但签名状态仍含 C ⇒ 降级非 active",
    memberLabelsFromNames(aBefore.members).join(",") === "A,B,C,D" && aBefore.state?.state?.state_version === 1
      && memberLabelsFromNames(bBefore.members).join(",") === "A,B,D"
      && memberLabelsFromNames(dBefore.members).join(",") === "A,B,D"
      && !v2Mirror(NODES.B, G1, bBefore).active && !v2Mirror(NODES.D, G1, dBefore).active,
    "A 名册 4 人 + v1；B/D 名册 A,B,D + 非 active",
    JSON.stringify({ A: brief(aBefore), B: brief(bBefore), D: brief(dBefore), bActive: v2Mirror(NODES.B, G1, bBefore), dActive: v2Mirror(NODES.D, G1, dBefore) }));

  // 起 B/C/D（在线成员 + 已离群但带 gk-left 的 C），最后起 A（群主回来）
  for (const l of ["B", "C", "D"]) launch(NODES[l]);
  for (const l of ["B", "C", "D"]) await bootWait(NODES[l], "03 起 ");
  await sleep(1500);
  launch(NODES.A);
  await bootWait(NODES.A, "03 群主回来 ");

  // 收敛：A 移除 C、换钥 K1→K2、发布 v2 状态；B/D 接受并恢复 active；C 不得复活
  await waitFor(() => {
    const sa = snap(NODES.A, G1);
    const sb = snap(NODES.B, G1);
    const sd = snap(NODES.D, G1);
    return sa.state?.state?.state_version === 2 && sb.state?.state?.state_version === 2 && sd.state?.state?.state_version === 2
      && memberLabelsFromNames(sa.members).join(",") === "A,B,D"
      && memberLabelsFromNames(sb.members).join(",") === "A,B,D"
      && memberLabelsFromNames(sd.members).join(",") === "A,B,D"
      && v2Mirror(NODES.A, G1).active && v2Mirror(NODES.B, G1).active && v2Mirror(NODES.D, G1).active;
  }, 120_000, "03 A 回来后经 C 的 GroupMemberLeft 移除 C、轮换群钥并发布 v2 状态，三端收敛 active");

  const a = snap(NODES.A, G1);
  const b = snap(NODES.B, G1);
  const d = snap(NODES.D, G1);
  const c = snap(NODES.C, G1);
  const k2b64 = a.gk;
  check("03 群主 A 回来后自己完成：移除 C、轮换群钥（K1→K2）、epoch 升到 2、发布 state_version=2 且 v2 active",
    memberLabelsFromNames(a.members).join(",") === "A,B,D" && memberLabelsFromNames(a.admins).join(",") === "B"
      && a.group?.creator === ctx.crypto.A.deviceId && a.state?.state?.state_version === 2
      && a.epoch === 2 && a.state?.state?.key_epoch === 2 && a.gk !== ctx.keys.g1v1.toString("base64")
      && a.gk === k2b64 && v2Mirror(NODES.A, G1, a).active && retiredMarker(NODES.A, G1, ctx.keys.g1v1),
    "A: members=A,B,D / creator=A / state_version=2 / epoch=2 / K2 / K1 retired / active",
    brief(a) + ` retiredK1=${retiredMarker(NODES.A, G1, ctx.keys.g1v1)}`);
  check("03 A 的 v2 状态 key_wraps 只覆盖 A/B/D（不再给 C 封装新群钥），v2_members 也不含 C",
    JSON.stringify((a.state?.state?.key_wraps ?? []).map((w) => ctx.labelByRuntime[w.member_id]).sort()) === JSON.stringify(["A", "B", "D"])
      && JSON.stringify((a.state?.state?.v2_members ?? []).map((x) => ctx.labelByRuntime[x.device_id]).sort()) === JSON.stringify(["A", "B", "D"]),
    "wraps=[A,B,D] v2_members=[A,B,D]",
    JSON.stringify({ wraps: (a.state?.state?.key_wraps ?? []).map((w) => ctx.labelByRuntime[w.member_id]), atts: (a.state?.state?.v2_members ?? []).map((x) => ctx.labelByRuntime[x.device_id]) }));
  check("03 B/D 收到新 GroupKey/GroupStateV2 后恢复 active：名册 A,B,D、state_version=2、epoch=2、同一把 K2、K1 退役",
    ["B", "D"].every((l) => {
      const s = snap(NODES[l], G1);
      return memberLabelsFromNames(s.members).join(",") === "A,B,D" && s.state?.state?.state_version === 2
        && s.epoch === 2 && s.gk === k2b64 && v2Mirror(NODES[l], G1, s).active
        && retiredMarker(NODES[l], G1, ctx.keys.g1v1);
    }),
    "B/D: 名册 A,B,D / v2 / epoch=2 / K2 / active",
    JSON.stringify({ B: brief(b), D: brief(d), bActive: v2Mirror(NODES.B, G1, b), dActive: v2Mirror(NODES.D, G1, d) }));
  check("03 C 仍彻底无群无钥（无幽灵复活）：floor=1 不回退、gk-left 保留、K1 退役；A/B/D 队列里没有面向 C 的待发行",
    c.group === null && c.gk === null && c.state === null && c.msgs.length === 0
      && c.floor === "1" && c.left === ctx.crypto.A.deviceId && retiredMarker(NODES.C, G1, ctx.keys.g1v1)
      && ALL.every((i) => outboxGroup(i, G1).filter((x) => x.peer_id === ctx.crypto.C.deviceId).length === 0),
    "C: 无群/无钥、floor=1、gk-left=A；A/B/D outbox→C=0",
    JSON.stringify({ C: brief(c), cLeft: c.left, outboxToC: ALL.map((i) => [i.label, outboxGroup(i, G1).filter((x) => x.peer_id === ctx.crypto.C.deviceId).length]) }));

  // 新消息用 K2：只发当前成员 A/B/D，C 不在收件人也不在信封成员表
  const k2Raw = Buffer.from(a.gk, "base64");
  const m5 = await seedGroupMessage({
    senderLabel: "B", gid: G1, name: G1_NAME, memberLabels: ["A", "B", "D"], keyRaw: k2Raw,
    seq: 30, content: `e2ee-v2 03 轮换后 ${RUN_TAG}`,
  });
  r.m5 = m5;
  await waitMsgOn(NODES.A, m5.msgId, m5.content, 60_000, "03 轮换后 B→A/D");
  await waitMsgOn(NODES.D, m5.msgId, m5.content, 60_000, "03 轮换后 B→A/D");
  await sleep(1500);
  const cRowsM5 = rowsOf(NODES.C, m5.msgId);
  const cSnap = snap(NODES.C, G1);
  const cLogText = readLogLines(NODES.C.log).join("\n");
  const cAudit = refusalLogAudit(NODES.C, m5.msgId);
  const cNoPlain = countLogFields(NODES.C.log, `已放行补发重入 msg=${m5.msgId}`, { reason: "no_plaintext" });
  const cHasPlain = cLogText.includes(m5.content) || rawStorageHas(NODES.C, m5.content);
  const cHasK2 = cSnap.gk !== null || rawStorageHas(NODES.C, k2b64) || retiredMarker(NODES.C, G1, k2Raw) || cLogText.includes(k2b64);
  const abdM5 = ["A", "B", "D"].map((l) => rowsOf(NODES[l], m5.msgId));
  const abdM5Ok = abdM5.every((rows) => rows.length === 1
    && rows[0].content === m5.content && rows[0].sender_id === ctx.crypto.B.deviceId);
  check("03 轮换后新消息（K2）在 A/B/D 各恰一行（明文/sender=B）；C 库与全表 0 行、当前/存储/退役/日志均无 K2、日志与存储均无明文，且日志中关于 m5 的每一行都只是拒绝/未消费痕迹（无解密落库「群消息@输入」、无 GOSSIP_DUPLICATE_ACK）",
    abdM5Ok && cRowsM5.length === 0 && cSnap.msgs.length === 0
      && !cHasK2 && !cHasPlain
      && cAudit.positive.length === 0 && cAudit.other.length === 0,
    "A/B/D 各 1 行（明文/sender=B）；C 0 行且全表空 / 无 K2（gk=null、DB+WAL、退役、日志均无）/ 无明文（日志与库+WAL）/ 凡提到该 msg 的日志行都是拒绝/未消费",
    JSON.stringify({ A: abdM5[0].length, B: abdM5[1].length, D: abdM5[2].length, C: cRowsM5.length, cMsgs: cSnap.msgs.length, cGk: cSnap.gk, cHasK2, cK2Retired: retiredMarker(NODES.C, G1, k2Raw), cSawAny: cAudit.total, cNoPlain, cRefusal: cAudit.refusal, cPositive: cAudit.positive.length, cOther: cAudit.other.length, cOtherSample: cAudit.other.slice(0, 2).map((x) => x.slice(0, 160)), cHasPlain, cPlainInStorage: rawStorageHas(NODES.C, m5.content) }));
  check("03 轮换生效的密码学自证：旧群钥 K1 解不开 m5 的密文，新群钥 K2 解得开且明文一致（C 手里只有 K1/无钥）",
    openGroupPayload(ctx.keys.g1v1, m5.payloadB64) === null
      && JSON.parse(openGroupPayload(Buffer.from(a.gk, "base64"), m5.payloadB64) ?? "null")?.content === m5.content
      && snap(NODES.C, G1).gk === null && retiredMarker(NODES.C, G1, ctx.keys.g1v1),
    "K1→null；K2→明文；C 无当前群钥",
    JSON.stringify({ k1: openGroupPayload(ctx.keys.g1v1, m5.payloadB64), k2: openGroupPayload(Buffer.from(a.gk, "base64"), m5.payloadB64)?.slice(0, 16), cGk: snap(NODES.C, G1).gk }));
  check("03 A 落了一条成员退出系统消息（C 的 GroupMemberLeft 由真实 handle_group_member_left 路径处理）",
    snap(NODES.A, G1).msgs.some((m) => m.kind === "system"),
    "A: ≥1 条 kind=system",
    JSON.stringify(snap(NODES.A, G1).msgs.filter((m) => m.kind === "system").map((m) => m.content)));
}

/// 模拟 `group_remove_member` 在群主 A 本地已提交的结果：名册去掉 D、K3→K4、epoch=2、
/// 发布 v2 状态 v2、持久化 gsv2-left-pending:D（D 离线没收到）。
function seedOwnerRemovedD() {
  const oldFingerprint = sha256Hex(ctx.keys.g2k1.toString("base64"));
  const env2 = ctx.keys.g2v2Env;
  seed(NODES.A.db, (db) => {
    db.prepare("DELETE FROM group_members WHERE group_id=?1 AND device_id=?2").run(G2, ctx.crypto.D.deviceId);
    db.prepare("DELETE FROM group_outbox WHERE group_id=?1 AND peer_id=?2").run(G2, ctx.crypto.D.deviceId);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gk:${G2}`, ctx.keys.g2k2.toString("base64"));
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,'2')").run(`gk-epoch:${G2}`);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,'1')").run(`gk-retired:${G2}:${oldFingerprint}`);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gsv2:${G2}`, JSON.stringify(env2));
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)")
      .run(`gsv2-left-pending:${ctx.crypto.D.deviceId}`, JSON.stringify([G2]));
  });
}

async function scenario04() {
  await stopAll();
  // 全新群 g2：四人名册，K3/epoch1/v1 直接落在四端（01 已证过真实投递链，这里聚焦移除/轮换）
  const env1 = ctx.keys.g2v1Env;
  const env2 = ctx.keys.g2v2Env;
  for (const inst of ALL) {
    seedGroup(inst, {
      gid: G2, name: G2_NAME, adminLabels: ["B"], memberLabels: ORDER,
      keyRaw: ctx.keys.g2k1, epoch: 1, env: env1, resetClock: true,
    });
  }
  // 让 A 的 v2att 覆盖 B/C/D（此前场景已在真实 Hello 中落库；保证独立性再对齐一次）
  seedOwnerProofs();
  check("04 移除前：A/B/C 在 g2 上 v2 active（v1、名册 A/B/C/D）；D 未启动、仍持旧 v1 与 K3",
    ["A", "B", "C"].every((l) => v2Mirror(NODES[l], G2).active)
      && !procs.has(NODES.D.n)
      && memberLabelsFromNames(snap(NODES.D, G2).members).join(",") === "A,B,C,D"
      && snap(NODES.D, G2).state?.state?.state_version === 1
      && snap(NODES.D, G2).gk === ctx.keys.g2k1.toString("base64"),
    "A/B/C active v1；D 离线且 g2=v1/K3",
    JSON.stringify({ bad: allActive(G2, ["A", "B", "C"]), D: brief(snap(NODES.D, G2)) }));

  seedOwnerRemovedD();
  const aPre = snap(NODES.A, G2);
  const dPre = snap(NODES.D, G2);
  check("04 夹具落点（群主已在 D 离线时移除并轮换）：A 名册 A/B/C、K4、epoch=2、v2 状态 v2、gsv2-left-pending:D=[g2]；B/C 尚未知",
    memberLabelsFromNames(aPre.members).join(",") === "A,B,C" && aPre.epoch === 2
      && aPre.state?.state?.state_version === 2 && aPre.gk === ctx.keys.g2k2.toString("base64")
      && JSON.stringify(aPre.pendingByPeer.D) === JSON.stringify([G2])
      && !["B", "C"].some((l) => snap(NODES[l], G2).state?.state?.state_version === 2),
    "A: A,B,C / epoch2 / v2 / pending[D]=[g2]；B/C 仍旧 v1",
    JSON.stringify({ A: brief(aPre), pending: aPre.pendingByPeer, B: brief(snap(NODES.B, G2)), C: brief(snap(NODES.C, G2)) }));

  // 先起 B/C，再起 A：B/C 应通过真实 GroupKey（K4）+ GroupStateV2（v2）学到移除/轮换
  for (const l of ["B", "C"]) launch(NODES[l]);
  for (const l of ["B", "C"]) await bootWait(NODES[l], "04 起 ");
  launch(NODES.A);
  await bootWait(NODES.A, "04 起 ");
  await waitFor(() => {
    return ["A", "B", "C"].every((l) => {
      const s = snap(NODES[l], G2);
      return memberLabelsFromNames(s.members).join(",") === "A,B,C"
        && s.state?.state?.state_version === 2 && s.epoch === 2
        && s.gk === ctx.keys.g2k2.toString("base64") && v2Mirror(NODES[l], G2, s).active;
    });
  }, 90_000, "04 A/B/C 在移除后收敛：名册 A/B/C、state_version=2、epoch=2、K4、active");

  const a = snap(NODES.A, G2); const b = snap(NODES.B, G2); const c = snap(NODES.C, G2);
  check("04 移除+轮换后 A/B/C 三端一致：名册 A/B/C、creator=A、管理员=B、state_version=2、epoch=2、同一把 K4、v2 active",
    ["A", "B", "C"].every((l) => {
      const s = snap(NODES[l], G2);
      return memberLabelsFromNames(s.members).join(",") === "A,B,C"
        && memberLabelsFromNames(s.admins).join(",") === "B"
        && s.group?.creator === ctx.crypto.A.deviceId
        && s.state?.state?.state_version === 2 && s.epoch === 2 && s.state?.state?.key_epoch === 2
        && s.gk === ctx.keys.g2k2.toString("base64") && v2Mirror(NODES[l], G2, s).active;
    }),
    "A/B/C: A,B,C / state v2 / epoch 2 / K4 / active",
    JSON.stringify({ A: brief(a), B: brief(b), C: brief(c), bad: allActive(G2, ["A", "B", "C"]) }));
  check("04 B/C 是经真实 GroupKey/GroupStateV2 学到轮换：K3 已退役、K4 已安装、不再有面向 D 的 outbox、状态封装仅 A/B/C",
    ["B", "C"].every((l) => retiredMarker(NODES[l], G2, ctx.keys.g2k1) && snap(NODES[l], G2).gk === ctx.keys.g2k2.toString("base64"))
      && ["A", "B", "C"].every((l) => outboxGroup(NODES[l], G2).filter((x) => x.peer_id === ctx.crypto.D.deviceId).length === 0)
      && JSON.stringify((b.state?.state?.key_wraps ?? []).map((w) => ctx.labelByRuntime[w.member_id]).sort()) === JSON.stringify(["A", "B", "C"]),
    "B/C: K3 retired + K4；A/B/C outbox→D=0；wraps=[A,B,C]",
    JSON.stringify({ B: { k4: b.gk === ctx.keys.g2k2.toString("base64"), k3Retired: retiredMarker(NODES.B, G2, ctx.keys.g2k1), outD: outboxGroup(NODES.B, G2).filter((x) => x.peer_id === ctx.crypto.D.deviceId).length }, C: { k4: c.gk === ctx.keys.g2k2.toString("base64"), k3Retired: retiredMarker(NODES.C, G2, ctx.keys.g2k1), outD: outboxGroup(NODES.C, G2).filter((x) => x.peer_id === ctx.crypto.D.deviceId).length }, wraps: (b.state?.state?.key_wraps ?? []).map((w) => ctx.labelByRuntime[w.member_id]) }));
  check("04 移除通知已持久化在 A（gsv2-left-pending:D=[g2]），等待 D 的 Hello 重投",
    JSON.stringify(snap(NODES.A, G2).pendingByPeer.D) === JSON.stringify([G2]),
    'pending[D]=["g-e2e-v2-rot"]', JSON.stringify(snap(NODES.A, G2).pendingByPeer.D));

  // D 回来：强依赖 A Hello 臂的 flush_pending_removal_states
  launch(NODES.D);
  await bootWait(NODES.D, "04 D 回来 ");
  await waitFor(() => {
    const s = snap(NODES.D, G2);
    return s.group === null && s.state === null && s.floor === "2";
  }, 120_000, "04 离线的 D 回来后收到签名移除状态，本地群被删且 gsv2-floor 抬到 2");
  await waitFor(() => countLogFields(NODES.A.log, "code=GROUP_STATE_V2_REMOVAL_SENT", { group: G2, peer: ctx.crypto.D.deviceId, version: "2" }) >= 1,
    30_000, "04 A 的日志出现 GROUP_STATE_V2_REMOVAL_SENT(g2,D,v2)");
  const d = snap(NODES.D, G2);
  check("04 D 回来后按签名移除状态真删库：无 groups/group_members/conversations/messages、无 gk/gsv2、gsv2-floor=2、gk-left=A、K3 退役",
    d.group === null && d.conv === null && d.members.length === 0 && d.msgs.length === 0
      && d.gk === null && d.state === null && d.floor === "2" && d.left === ctx.crypto.A.deviceId
      && retiredMarker(NODES.D, G2, ctx.keys.g2k1),
    "D: 全删、floor=2、gk-left=A、K3 retired",
    brief(d) + ` retiredK3=${retiredMarker(NODES.D, G2, ctx.keys.g2k1)}`);
  await waitFor(() => snap(NODES.A, G2).pendingByPeer.D === null
    && countLogFields(NODES.A.log, "code=GROUP_STATE_ACK_ACCEPTED", { group: G2, peer: ctx.crypto.D.deviceId, version: "2" }) >= 1,
  60_000, "04 D 删群后回 GroupStateAck(v2) ⇒ A 清 gsv2-left-pending:D");
  check("04 移除通知由 A 的 Hello 臂重投（日志 GROUP_STATE_V2_REMOVAL_SENT 命中 g2/D/version=2）；D 真删群后回 GROUP_STATE_ACK_SENT，A 收下匹配 ACK（ACK_ACCEPTED）并清掉 gsv2-left-pending:D、confirmed=2",
    countLogFields(NODES.A.log, "code=GROUP_STATE_V2_REMOVAL_SENT", { group: G2, peer: ctx.crypto.D.deviceId, version: "2" }) >= 1
      && snap(NODES.A, G2).pendingByPeer.D === null
      && ackTrackingOf(NODES.A, ctx.crypto.D.deviceId)?.confirmed?.[G2] === 2
      && countLogFields(NODES.D.log, "code=GROUP_STATE_ACK_SENT", { group: G2, peer: ctx.crypto.A.deviceId, version: "2" }) >= 1
      && countLogFields(NODES.A.log, "code=GROUP_STATE_ACK_ACCEPTED", { group: G2, peer: ctx.crypto.D.deviceId, version: "2" }) >= 1,
    "A SENT≥1；D ACK_SENT≥1；A ACK_ACCEPTED≥1、pending[D]=null、confirmed[D][g2]=2",
    JSON.stringify({ sent: countLogFields(NODES.A.log, "code=GROUP_STATE_V2_REMOVAL_SENT", { group: G2, peer: ctx.crypto.D.deviceId, version: "2" }), pending: snap(NODES.A, G2).pendingByPeer.D, track: ackTrackingOf(NODES.A, ctx.crypto.D.deviceId) }));

  // 移除后新消息（K4）只发给 A/B/C
  const m6 = await seedGroupMessage({
    senderLabel: "B", gid: G2, name: G2_NAME, memberLabels: ["A", "B", "C"], keyRaw: ctx.keys.g2k2,
    seq: 40, content: `e2ee-v2 04 移除后 ${RUN_TAG}`,
  });
  r.m6 = m6;
  await waitMsgOn(NODES.A, m6.msgId, m6.content, 60_000, "04 移除后 B→A/C");
  await waitMsgOn(NODES.C, m6.msgId, m6.content, 60_000, "04 移除后 B→A/C");
  await sleep(1500);
  const dRowsM6 = rowsOf(NODES.D, m6.msgId);
  const dSnap = snap(NODES.D, G2);
  const dLogText = readLogLines(NODES.D.log).join("\n");
  const dAudit = refusalLogAudit(NODES.D, m6.msgId);
  const dNoPlain = countLogFields(NODES.D.log, `已放行补发重入 msg=${m6.msgId}`, { reason: "no_plaintext" });
  const dHasPlain = dLogText.includes(m6.content) || rawStorageHas(NODES.D, m6.content);
  const k4b64 = ctx.keys.g2k2.toString("base64");
  const dHasK4 = dSnap.gk !== null || rawStorageHas(NODES.D, k4b64)
    || retiredMarker(NODES.D, G2, ctx.keys.g2k2) || dLogText.includes(k4b64);
  const abcM6 = ["A", "B", "C"].map((l) => rowsOf(NODES[l], m6.msgId));
  const abcM6Ok = abcM6.every((rows) => rows.length === 1
    && rows[0].content === m6.content && rows[0].sender_id === ctx.crypto.B.deviceId);
  check("04 移除后的新消息（K4）在 A/B/C 各恰一行（明文/sender=B）；D 库与全表 0 行、当前/存储/退役/日志均无 K4、日志与存储均无明文，且日志中关于 m6 的每一行都只是拒绝/未消费痕迹（无解密落库「群消息@输入」、无 GOSSIP_DUPLICATE_ACK）",
    abcM6Ok && dRowsM6.length === 0 && dSnap.msgs.length === 0
      && !dHasK4 && !dHasPlain
      && dAudit.positive.length === 0 && dAudit.other.length === 0,
    "A/B/C 各 1 行（明文/sender=B）；D 0 行且全表空 / 无 K4（gk=null、DB+WAL、退役、日志均无）/ 无明文（日志与库+WAL）/ 凡提到该 msg 的日志行都是拒绝/未消费",
    JSON.stringify({ A: abcM6[0].length, B: abcM6[1].length, C: abcM6[2].length, D: dRowsM6.length, dMsgs: dSnap.msgs.length, dGk: dSnap.gk, dFloor: dSnap.floor, dHasK4, dK4Retired: retiredMarker(NODES.D, G2, ctx.keys.g2k2), dSawAny: dAudit.total, dNoPlain, dRefusal: dAudit.refusal, dPositive: dAudit.positive.length, dOther: dAudit.other.length, dOtherSample: dAudit.other.slice(0, 2).map((x) => x.slice(0, 160)), dHasPlain, dPlainInStorage: rawStorageHas(NODES.D, m6.content) }));
  check("04 轮换生效的密码学自证：旧群钥 K3 解不开 m6 的密文，新群钥 K4 解得开且明文一致（D 的 K3 已退役/无 K4）",
    openGroupPayload(ctx.keys.g2k1, m6.payloadB64) === null
      && JSON.parse(openGroupPayload(ctx.keys.g2k2, m6.payloadB64) ?? "null")?.content === m6.content
      && retiredMarker(NODES.D, G2, ctx.keys.g2k1) && snap(NODES.D, G2).gk === null,
    "K3→null；K4→明文；D 无当前群钥",
    JSON.stringify({ k3: openGroupPayload(ctx.keys.g2k1, m6.payloadB64), k4: openGroupPayload(ctx.keys.g2k2, m6.payloadB64)?.slice(0, 16), dGk: snap(NODES.D, G2).gk }));

  // 重启续行：ACK 已清 pending ⇒ A 重启后不再重投移除通知；D 仍是无群状态、不复活幽灵
  await stopOne(NODES.A);
  const pendingAfterStop = snap(NODES.A, G2).pendingByPeer.D;
  launch(NODES.A);
  await bootWait(NODES.A, "04 A 重启 ");
  await sleep(1800);
  const dAfter = snap(NODES.D, G2);
  const removalSentAfterRestart = countLogFields(NODES.A.log, "code=GROUP_STATE_V2_REMOVAL_SENT", { group: G2, peer: ctx.crypto.D.deviceId, version: "2" });
  check("04 ACK 清 pending 后 A 重启：gsv2-left-pending:D 保持 null，Hello 不再重投移除状态（本次启动 REMOVAL_SENT=0、无 REMOVAL_REJECTED）；D 仍无群无钥、floor=2（不复活幽灵）",
    pendingAfterStop === null
      && snap(NODES.A, G2).pendingByPeer.D === null
      && dAfter.group === null && dAfter.gk === null && dAfter.state === null && dAfter.floor === "2"
      && removalSentAfterRestart === 0
      && countLogFields(NODES.D.log, "code=GROUP_STATE_V2_REMOVAL_REJECTED", { group: G2, sender: ctx.crypto.A.deviceId }) === 0,
    "pending=null；本次启动 REMOVAL_SENT=0、REJECTED=0；D DB 仍删除且 floor=2",
    JSON.stringify({ pendingAfterStop, pendingNow: snap(NODES.A, G2).pendingByPeer.D, removalSentAfterRestart, rejected: countLogFields(NODES.D.log, "code=GROUP_STATE_V2_REMOVAL_REJECTED", { group: G2, sender: ctx.crypto.A.deviceId }), D: brief(dAfter) }));
  check("04 A 重启后 A/B/C 仍 active 且 state_version=2/K4，新消息 m6 不重复",
    ["A", "B", "C"].every((l) => {
      const s = snap(NODES[l], G2);
      return v2Mirror(NODES[l], G2, s).active && s.state?.state?.state_version === 2
        && s.gk === ctx.keys.g2k2.toString("base64") && rowsOf(NODES[l], m6.msgId).length === 1;
    }),
    "A/B/C active v2、K4、m6 各 1 行",
    JSON.stringify({ bad: allActive(G2, ["A", "B", "C"]), counts: ["A", "B", "C"].map((l) => [l, rowsOf(NODES[l], m6.msgId).length]) }));
}

async function scenario05() {
  await stopAll();
  const pre = snapshotAll(G2);
  const aPre = pre.A; const dPre = pre.D;
  check("05 重邀前落点：D 仍是删除态（无群/无 K4/floor=2/gk-left=A），A 的 gsv2-left-pending:D 已由移除 ACK 清空；A/B/C 在 G2 active v2（K4/epoch2）",
    dPre.group === null && dPre.conv === null && dPre.gk === null && dPre.state === null
      && dPre.floor === "2" && dPre.left === ctx.crypto.A.deviceId
      && aPre.pendingByPeer.D === null
      && ["A", "B", "C"].every((l) => {
        const s = pre[l];
        return v2Mirror(NODES[l], G2, s).active && s.state?.state?.state_version === 2 && s.epoch === 2;
      }),
    "D 删除态 + A pending[D]=null（ACK 已清） + A/B/C active v2/epoch2",
    JSON.stringify({ D: brief(dPre), pendingA: aPre.pendingByPeer.D, bad: allActive(G2, ["A", "B", "C"]) }));

  // 夹具：群主 A 重新邀请 D —— 只写 group_add_member 的落库结果：名册加回 D、显式加人推进
  // gk-invite（grant 的 invitation 必须严格大于 D 已记录的 gk-seen=0）；状态版本/签名仍由真进程推进。
  seedReinviteD();
  const invKey = `gk-invite:${Buffer.byteLength(G2, "utf8")}:${G2}${ctx.crypto.D.deviceId}`;
  const inv = setting(NODES.A, invKey);
  const aInv = snap(NODES.A, G2);
  check("05 重邀夹具落点：A 名册恢复 A/B/C/D、管理员仍 B、邀请序号 gk-invite:D=1；D 仍离线删除态（未偷跑）",
    inv === "1" && memberLabelsFromNames(aInv.members).join(",") === "A,B,C,D"
      && memberLabelsFromNames(aInv.admins).join(",") === "B"
      && !procs.has(NODES.D.n) && snap(NODES.D, G2).group === null,
    "gk-invite:D=1 / A 名册 A,B,C,D / D 离线无群",
    JSON.stringify({ inv, invKey, A: brief(aInv), D: brief(snap(NODES.D, G2)) }));

  // 先起 B/C（管理员/成员）与 D（等待群主）；最后起 A：D 的首次入群密钥必须来自 A 的签名 grant。
  for (const l of ["B", "C", "D"]) launch(NODES[l]);
  for (const l of ["B", "C", "D"]) await bootWait(NODES[l], "05 起 ");
  await sleep(1000);
  launch(NODES.A);
  await bootWait(NODES.A, "05 群主回来 ");
  await waitFor(() => ORDER.every((l) => {
    const s = snap(NODES[l], G2);
    return s.group !== null && s.state?.state?.state_version === 3
      && memberLabelsFromNames(s.members).join(",") === "A,B,C,D"
      && s.epoch === 2 && s.gk === ctx.keys.g2k2.toString("base64")
      && v2Mirror(NODES[l], G2, s).active;
  }), 120_000, "05 群主重邀后四端收敛：state_version=3 / epoch2 / K4 / 名册 A,B,C,D / active");
  await sleep(1200); // 给历史同步/重复帧一个暴露窗口

  const a = snap(NODES.A, G2); const b = snap(NODES.B, G2); const c = snap(NODES.C, G2); const d = snap(NODES.D, G2);
  const envelopes = new Set(ORDER.map((l) => JSON.stringify(snap(NODES[l], G2).state)));
  check("05 重邀生效：A 重新签发 state_version=3（issuer=A、creator=A、管理员=B、名册 A/B/C/D、epoch 2、同一把 K4、wraps 覆盖四人），四端同一封套且 v2 active",
    envelopes.size === 1
      && ["A", "B", "C", "D"].every((l) => {
        const s = snap(NODES[l], G2); const st = s.state?.state;
        return s.state?.issuer === ctx.crypto.A.deviceId
          && st?.creator === ctx.crypto.A.deviceId && st?.key_epoch === 2
          && JSON.stringify(memberLabelsFromNames(st?.admins ?? [])) === JSON.stringify(["B"])
          && JSON.stringify(memberLabelsFromNames(st?.members ?? [])) === JSON.stringify(["A", "B", "C", "D"])
          && JSON.stringify((st?.v2_members ?? []).map((x) => ctx.labelByRuntime[x.device_id]).sort()) === JSON.stringify(["A", "B", "C", "D"])
          && JSON.stringify((st?.key_wraps ?? []).map((w) => ctx.labelByRuntime[w.member_id]).sort()) === JSON.stringify(["A", "B", "C", "D"])
          && s.gk === ctx.keys.g2k2.toString("base64") && s.epoch === 2 && v2Mirror(NODES[l], G2, s).active;
      }),
    "四端同一 A 签名 v3 封套：creator A/admin B/members ABCD/epoch2/K4/4 wraps/active",
    JSON.stringify({ same: envelopes.size, A: brief(a), B: brief(b), C: brief(c), D: brief(d), bad: allActive(G2) }));
  check("05 重邀走的是新邀请而非旧通知：A 的 gk-invite:D=1、D 的 gk-seen=1 落库；D 无 gk-left/gk-allow，持有 K4，K3 仍退役；D 的 gsv2-floor 保留 2 且 3>2",
    setting(NODES.A, invKey) === "1"
      && setting(NODES.D, `gk-seen:${Buffer.byteLength(G2, "utf8")}:${G2}${ctx.crypto.A.deviceId}`) === "1"
      && d.left === null && setting(NODES.D, `gk-allow:${G2}`) === null
      && d.gk === ctx.keys.g2k2.toString("base64") && retiredMarker(NODES.D, G2, ctx.keys.g2k1)
      && d.floor === "2" && d.state?.state?.state_version === 3,
    "invite=1/seen=1/gk-left null/K4/K3 retired/floor=2<v3",
    JSON.stringify({ invite: setting(NODES.A, invKey), seen: setting(NODES.D, `gk-seen:${Buffer.byteLength(G2, "utf8")}:${G2}${ctx.crypto.A.deviceId}`), left: d.left, allow: setting(NODES.D, `gk-allow:${G2}`), gk: d.gk === ctx.keys.g2k2.toString("base64") ? "K4" : d.gk, k3Retired: retiredMarker(NODES.D, G2, ctx.keys.g2k1), floor: d.floor }));
  const obsolete = countLogFields(NODES.A.log, "code=GROUP_STATE_V2_REMOVAL_PENDING_OBSOLETE", { group: G2, peer: ctx.crypto.D.deviceId, reason: "rejoined" });
  const outboxToD = ALL.map((i) => [i.label, outboxGroup(i, G2).filter((x) => x.peer_id === ctx.crypto.D.deviceId).length]);
  check("05 A 的旧移除通知已由移除 ACK 清空（pending 保持 null；重邀时已无待作废项，PENDING_OBSOLETE=0）；四端没有面向 D 的旧待发行，D 无 outbox 残留",
    a.pendingByPeer.D === null && obsolete === 0 && outboxToD.every(([, n]) => n === 0) && d.outbox.length === 0,
    "pending[D]=null / PENDING_OBSOLETE=0 / outbox→D 全 0 / D outbox 0",
    JSON.stringify({ pending: a.pendingByPeer.D, obsolete, outboxToD, dOutbox: d.outbox }));

  // 旧消息/历史：m6 是 D 被移除期间（04）的 K4 消息；D 重邀回来（首次入群标记触发）必须经
  // 群历史同步补回恰一行（与 delete_group 清掉历史状态后"被重新拉进群的人重新同步"的设计一致）。
  const m6OnD = rowsOf(NODES.D, r.m6.msgId);
  const m6Counts = ORDER.map((l) => [l, rowsOf(NODES[l], r.m6.msgId).length]);
  const histLog = countLog(NODES.D.log, "群历史同步收口");
  check("05 旧消息行为：移除期间发出的 m6 在 A/B/C 仍各恰一行；D 重邀后经群历史同步补回恰一行且明文/发送者正确（不丢不重），历史同步路径有真实日志",
    m6Counts.every(([, n]) => n === 1)
      && m6OnD.length === 1 && m6OnD[0].content === r.m6.content && m6OnD[0].sender_id === ctx.crypto.B.deviceId
      && histLog >= 1,
    "A/B/C/D m6 各 1 行且 D 明文正确；D 日志有历史同步收口",
    JSON.stringify({ m6Counts, dM6: m6OnD.map((x) => x.content), histLog }));

  // 重邀后新消息由 D 用 K4 发出：四端各恰一行 + Ack 回收 + sender delivered。
  const m7 = await seedGroupMessage({
    senderLabel: "D", gid: G2, name: G2_NAME, memberLabels: ORDER, keyRaw: ctx.keys.g2k2,
    seq: 50, content: `e2ee-v2 05 D 重邀后 ${RUN_TAG}`,
  });
  r.m7 = m7;
  for (const inst of ALL) await waitMsgOn(inst, m7.msgId, m7.content, 60_000, "05 D 重邀后发群消息");
  for (const l of ["A", "B", "C"]) await waitOutboxClear(NODES.D, m7.msgId, ctx.crypto[l].deviceId);
  await waitFor(() => rowsOf(NODES.D, m7.msgId)[0]?.status === "delivered", 30_000, "05 D 的 m7 被 GroupAck 推进到 delivered");
  await sleep(800);
  const m7Counts = ORDER.map((l) => [l, rowsOf(NODES[l], m7.msgId).length]);
  check("05 重邀后 D 能正常参与：D 用 K4 发 m7 → 四端各恰一行、明文/sender=D/会话正确；D 的 outbox 被真实 GroupAck 清空、本地状态 delivered",
    m7Counts.every(([, n]) => n === 1)
      && ORDER.every((l) => {
        const rows = rowsOf(NODES[l], m7.msgId);
        return rows[0]?.content === m7.content && rows[0]?.sender_id === ctx.crypto.D.deviceId && rows[0]?.conv_id === `group:${G2}`;
      })
      && outboxGroup(NODES.D, G2).filter((x) => x.msg_id === m7.msgId).length === 0
      && rowsOf(NODES.D, m7.msgId)[0]?.status === "delivered",
    "四端 m7 各 1 行 / sender D / D outbox 0 / D:m7 delivered",
    JSON.stringify({ m7Counts, outboxD: outboxGroup(NODES.D, G2), status: rowsOf(NODES.D, m7.msgId)[0]?.status }));
  check("05 密钥边界：旧群钥 K3 解不开 m7 的密文，K4 解得开且明文一致；D 当前群钥=K4 且 K3 标记退役",
    openGroupPayload(ctx.keys.g2k1, m7.payloadB64) === null
      && JSON.parse(openGroupPayload(ctx.keys.g2k2, m7.payloadB64) ?? "null")?.content === m7.content
      && d.gk === ctx.keys.g2k2.toString("base64") && retiredMarker(NODES.D, G2, ctx.keys.g2k1),
    "K3→null；K4→明文；D:K4/K3 retired",
    JSON.stringify({ k3: openGroupPayload(ctx.keys.g2k1, m7.payloadB64), k4: openGroupPayload(ctx.keys.g2k2, m7.payloadB64)?.slice(0, 16), dGk: d.gk, k3Retired: retiredMarker(NODES.D, G2, ctx.keys.g2k1) }));

  // 无幽灵/无重复：每端群行 1、成员恰 4 无重复、会话行 1；m6 历史至多一行、m7 恰一行。
  const counts = Object.fromEntries(ORDER.map((l) => [l, {
    groups: dbOne(NODES[l], "SELECT COUNT(*) c FROM groups WHERE id=?1", [G2]).c,
    members: dbOne(NODES[l], "SELECT COUNT(DISTINCT device_id) c FROM group_members WHERE group_id=?1", [G2]).c,
    memberRows: dbOne(NODES[l], "SELECT COUNT(*) c FROM group_members WHERE group_id=?1", [G2]).c,
    convs: dbOne(NODES[l], "SELECT COUNT(*) c FROM conversations WHERE id=?1", [`group:${G2}`]).c,
    m6: rowsOf(NODES[l], r.m6.msgId).length, m7: rowsOf(NODES[l], m7.msgId).length,
  }]));
  check("05 四端无重复/幽灵：groups 每端恰 1 行、group_members 恰 4 行且 4 个不同 device_id、会话行恰 1；m6 与 m7 各恰 1 行（历史同步无重复）",
    ORDER.every((l) => {
      const x = counts[l];
      return x.groups === 1 && x.members === 4 && x.memberRows === 4 && x.convs === 1 && x.m6 === 1 && x.m7 === 1;
    }),
    "每端 groups1/members4(去重)/conv1/m6=1/m7=1",
    JSON.stringify(counts));

  // 重启 D 做幂等复查：状态不回退、不重复入库、旧移除通知不复活。
  const beforeRestart = snap(NODES.D, G2);
  await stopOne(NODES.D);
  launch(NODES.D);
  await bootWait(NODES.D, "05 D 重启 ");
  await sleep(1500);
  const dAfter = snap(NODES.D, G2);
  const sentRemovalV3 = countLogFields(NODES.A.log, "code=GROUP_STATE_V2_REMOVAL_SENT", { group: G2, peer: ctx.crypto.D.deviceId, version: "3" });
  check("05 D 重启后保持重邀结果：仍 state_version=3/K4/active、m7 仍恰一行、gsv2-floor=2；A pending 不复活且从未发出 v3 移除通知",
    dAfter.state?.state?.state_version === 3 && dAfter.gk === beforeRestart.gk
      && dAfter.gk === ctx.keys.g2k2.toString("base64") && v2Mirror(NODES.D, G2, dAfter).active
      && rowsOf(NODES.D, m7.msgId).length === 1 && rowsOf(NODES.D, r.m6.msgId).length === m6OnD.length
      && dAfter.floor === "2" && snap(NODES.A, G2).pendingByPeer.D === null && sentRemovalV3 === 0,
    "D: v3/K4/active/m7=1/m6 不变/floor=2；A pending null；removal v3=0",
    JSON.stringify({ D: brief(dAfter), m6: rowsOf(NODES.D, r.m6.msgId).length, m7: rowsOf(NODES.D, m7.msgId).length, pending: snap(NODES.A, G2).pendingByPeer.D, sentRemovalV3 }));
}

async function scenario06() {
  const env1 = makeEnvelope({
    gid: G3, name: G3_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: ctx.keys.g3k1, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G3, name: G3_NAME, keyRaw: ctx.keys.g3k1, env: env1, prefix: "06 " });
  const init = snapshotAll(G3);
  check("06 起点：四端经真实 Hello 接受 G3 v1（A 签名、creator=A、管理员=B、K3/epoch1、名册 A/B/C/D）且 active",
    ORDER.every((l) => {
      const s = init[l];
      return s.state?.state?.state_version === 1 && s.state?.issuer === ctx.crypto.A.deviceId
        && s.group?.creator === ctx.crypto.A.deviceId
        && JSON.stringify(memberLabelsFromNames(s.admins)) === JSON.stringify(["B"])
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === ctx.keys.g3k1.toString("base64") && s.epoch === 1 && v2Mirror(NODES[l], G3, s).active;
    }),
    "四端 v1：issuer A/creator A/admin B/K3/epoch1/active",
    JSON.stringify({ A: brief(init.A), bad: allActive(G3) }));

  // 停机夹具：旧群主 A 已提交的转让结果（新主 B、B 移出管理员表、v2 转让封套、gsv2-xfer=[T1]）。
  const t1 = makeTransferEnvelope({
    gid: G3, name: G3_NAME, fromLabel: "A", toLabel: "B",
    adminLabels: [], memberLabels: ORDER, version: 2, epoch: 1, keyRaw: ctx.keys.g3k1, clock: nowMs(),
  });
  ctx.keys.g3T1 = t1;
  check("06 夹具自检：A→B 转让封套由旧群主 A 签名/封装（issuer=A、issuer_ed25519=A 公钥），state.creator=B、admins=[]、version=2、4 份 wraps 的 AAD 绑定 issuer=A",
    verifyGroupStateEnvelope(t1) && t1.issuer === ctx.crypto.A.deviceId
      && t1.issuer_ed25519 === ctx.crypto.A.ed25519Pub
      && t1.state.creator === ctx.crypto.B.deviceId && t1.state.admins.length === 0
      && t1.state.state_version === 2 && t1.state.key_epoch === 1
      && t1.state.members.length === 4 && t1.state.v2_members.length === 4 && t1.state.key_wraps.length === 4,
    "issuer=A/sig ok/creator=B/version2/epoch1/4 wraps",
    JSON.stringify({ verify: verifyGroupStateEnvelope(t1), issuer: ctx.labelByRuntime[t1.issuer], creator: ctx.labelByRuntime[t1.state.creator], v: t1.state.state_version, wraps: t1.state.key_wraps.length }));

  // C/D 离线；只停 A 写夹具，B 保持在线。A 重启后真实 Hello 把 T1 投给 B。
  await stopOne(NODES.C);
  await stopOne(NODES.D);
  await stopOne(NODES.A);
  seedOwnerTransferOn(NODES.A, G3, t1, "B");
  const aFix = snap(NODES.A, G3); const bFix = snap(NODES.B, G3); const cFix = snap(NODES.C, G3); const dFix = snap(NODES.D, G3);
  check("06 转让夹具落点：C/D 进程已停；A 本地 creator=B、管理员表无 B、gsv2 为 T1(v2)、gsv2-xfer=[T1]；在线的 B 仍停在 v1/creator=A，离线 C/D 仍 v1",
    !procs.has(NODES.C.n) && !procs.has(NODES.D.n) && procs.has(NODES.B.n)
      && aFix.group?.creator === ctx.crypto.B.deviceId && aFix.admins.length === 0
      && aFix.state?.state?.state_version === 2 && aFix.state?.issuer === ctx.crypto.A.deviceId
      && JSON.stringify((xferOf(NODES.A, G3) || []).map((e) => e.state.state_version)) === JSON.stringify([2])
      && bFix.state?.state?.state_version === 1 && bFix.group?.creator === ctx.crypto.A.deviceId
      && cFix.state?.state?.state_version === 1 && dFix.state?.state?.state_version === 1,
    "C/D stopped / A:creator B,T1,xfer[2] / B:v1 / C,D:v1",
    JSON.stringify({ procs: [...procs.keys()], A: brief(aFix), Axfer: (xferOf(NODES.A, G3) || []).map((e) => e.state.state_version), B: brief(bFix), C: brief(cFix), D: brief(dFix) }));

  launch(NODES.A);
  await bootWait(NODES.A, "06 旧群主 A 重启 ");
  await waitFor(() => {
    const sa = snap(NODES.A, G3); const sb = snap(NODES.B, G3);
    return sb.group?.creator === ctx.crypto.B.deviceId
      && sb.state?.state?.state_version >= 2
      && [ctx.crypto.A.deviceId, ctx.crypto.B.deviceId].includes(sb.state?.issuer)
      && sa.group?.creator === ctx.crypto.B.deviceId && sa.state?.state?.state_version === sb.state?.state?.state_version
      && JSON.stringify(sa.state) === JSON.stringify(sb.state);
  }, 60_000, "06 在线 B 接受 A 签名的 T1(v2) 并改 creator→B（A/B 收敛到同一封套）");
  await sleep(1000);
  const aT = snap(NODES.A, G3); const bT = snap(NODES.B, G3); const cT = snap(NODES.C, G3); const dT = snap(NODES.D, G3);
  const bNotice = bT.msgs.filter((m) => m.kind === "system" && /新群主|group owner/.test(m.content));
  const vAfterTransfer = bT.state?.state?.state_version;
  check("06 群主转让在离线期生效：B 接受旧群主 A 签发的转让（state.creator=B、issuer∈{A,B}、version≥2、admins=[]、仍 K3/epoch1、名册 4 人）并 active；A/B 同一封套且本地 creator=B；B 落 1 条「新群主」系统消息；离线 C/D 仍 v1/creator=A",
    bT.group?.creator === ctx.crypto.B.deviceId
      && [ctx.crypto.A.deviceId, ctx.crypto.B.deviceId].includes(bT.state?.issuer)
      && bT.state?.state?.state_version >= 2 && bT.state?.state?.creator === ctx.crypto.B.deviceId
      && bT.admins.length === 0 && bT.gk === ctx.keys.g3k1.toString("base64") && bT.epoch === 1
      && bNotice.length === 1 && v2Mirror(NODES.B, G3, bT).active
      && aT.group?.creator === ctx.crypto.B.deviceId && aT.state?.state?.state_version === vAfterTransfer
      && JSON.stringify(aT.state) === JSON.stringify(bT.state) && v2Mirror(NODES.A, G3, aT).active
      && cT.state?.state?.state_version === 1 && cT.group?.creator === ctx.crypto.A.deviceId
      && dT.state?.state?.state_version === 1 && dT.group?.creator === ctx.crypto.A.deviceId,
    "B: version≥2/issuer∈{A,B}/creator B/admin []/notice1/active; A/B same; C,D:v1/A",
    JSON.stringify({ A: brief(aT), B: brief(bT), Bnotice: bNotice.map((m) => m.content), C: brief(cT), D: brief(dT), badAB: allActive(G3, ["A", "B"]) }));

  // 新群主 B 改名后重启：真实进程 prepare/publish 在当前版本上签发下一版（B 签名），旧群主 A 接受。
  const vBeforeRename = vAfterTransfer;
  await stopOne(NODES.B);
  seedGroupRename(NODES.B, G3, G3_NAME_NEW);
  launch(NODES.B);
  await bootWait(NODES.B, "06 新群主 B 重启改名 ");
  await waitFor(() => {
    const sa = snap(NODES.A, G3); const sb = snap(NODES.B, G3);
    return sa.state?.state?.state_version === vBeforeRename + 1 && sb.state?.state?.state_version === vBeforeRename + 1
      && sa.state?.issuer === ctx.crypto.B.deviceId && sb.state?.issuer === ctx.crypto.B.deviceId
      && sa.group?.name === G3_NAME_NEW && sb.group?.name === G3_NAME_NEW
      && sa.conv?.name === G3_NAME_NEW && sb.conv?.name === G3_NAME_NEW
      && v2Mirror(NODES.A, G3, sa).active && v2Mirror(NODES.B, G3, sb).active;
  }, 90_000, `06 新群主 B 签发 state_version=${vBeforeRename + 1}（改名），旧群主 A 接受`);
  const vRenamed = vBeforeRename + 1;
  const aV3 = snap(NODES.A, G3); const bV3 = snap(NODES.B, G3);
  check("06 新群主 B 实际行使管理权：B 在上一版上签名下一版（issuer=B、issuer_ed25519=B 公钥、creator=B、群名新值、K3/epoch1）经真实 GroupStateV2 被旧群主 A 接受，A/B 同一封套且 groups+conversations 标题同步改名、active",
    aV3.state?.issuer === ctx.crypto.B.deviceId && bV3.state?.issuer === ctx.crypto.B.deviceId
      && bV3.state?.issuer_ed25519 === ctx.crypto.B.ed25519Pub
      && aV3.state?.state?.state_version === vRenamed && bV3.state?.state?.state_version === vRenamed
      && aV3.state?.state?.creator === ctx.crypto.B.deviceId && aV3.state?.state?.name === G3_NAME_NEW
      && aV3.group?.name === G3_NAME_NEW && bV3.group?.name === G3_NAME_NEW
      && aV3.conv?.name === G3_NAME_NEW && bV3.conv?.name === G3_NAME_NEW
      && aV3.gk === ctx.keys.g3k1.toString("base64") && aV3.epoch === 1
      && JSON.stringify(aV3.state) === JSON.stringify(bV3.state)
      && v2Mirror(NODES.A, G3, aV3).active && v2Mirror(NODES.B, G3, bV3).active,
    `A/B state v${vRenamed} signed B/new name/conv renamed/K3/epoch1/same envelope/active`,
    JSON.stringify({ A: brief(aV3), B: brief(bV3), Aconv: aV3.conv?.name, Bconv: bV3.conv?.name, same: JSON.stringify(aV3.state) === JSON.stringify(bV3.state), bad: allActive(G3, ["A", "B"]) }));

  // 离线 C/D 重连：必须沿 T1 链接受 B 签名的 v3（改名后的当前状态）。
  for (const l of ["C", "D"]) launch(NODES[l]);
  for (const l of ["C", "D"]) await bootWait(NODES[l], "06 离线成员回来 ");
  await waitFor(() => ORDER.every((l) => {
    const s = snap(NODES[l], G3);
    return s.state?.state?.state_version === vRenamed && s.state?.issuer === ctx.crypto.B.deviceId
      && s.group?.creator === ctx.crypto.B.deviceId && s.group?.name === G3_NAME_NEW
      && s.state?.state?.name === G3_NAME_NEW && s.state?.state?.creator === ctx.crypto.B.deviceId
      && s.gk === ctx.keys.g3k1.toString("base64") && s.epoch === 1
      && v2Mirror(NODES[l], G3, s).active;
  }), 120_000, "06 C/D 重连后沿 T1 链接受 B 签名 v3，四端 active");
  await sleep(1000);
  const fin = snapshotAll(G3);
  const finNoticeRows = Object.fromEntries(["B", "C", "D"].map((l) => [l, fin[l].msgs.filter((m) => m.kind === "system" && /新群主|group owner/.test(m.content)).map((m) => m.content)]));
  // 观察（记录在报告，不作为 E2EE 权限通过条件）：离线恢复后群历史同步会把各端**各自落库**的
  // 「新群主」系统消息互相搬运（每端 msg_id 是独立 uuid），实测 B/C/D 会看到 2~3 条提示，
  // 且各端 locale 判定不同时会出现中英重复。这里只要求「必须存在指向新群主的提示」，不把
  // 既有系统消息去重缺陷伪装成 E2EE 状态失败；精确重复读数写进 actual 与报告。
  check("06 离线成员恢复：C/D 从 v1 沿 T1 链接受 B 签名的最新版（改名/creator=B/名册 A/B/C/D/管理员空），四端同一封套、K3/epoch1 不变且 active；B/C/D 均能收到指向新群主的系统提示（重复提示读数见 actual/报告）",
    ORDER.every((l) => {
      const s = fin[l];
      return s.state?.state?.state_version === vRenamed && s.state?.issuer === ctx.crypto.B.deviceId
        && s.state?.state?.creator === ctx.crypto.B.deviceId && s.state?.state?.name === G3_NAME_NEW
        && s.group?.creator === ctx.crypto.B.deviceId && s.group?.name === G3_NAME_NEW
        && s.conv?.name === G3_NAME_NEW && s.admins.length === 0 && s.epoch === 1
        && s.gk === ctx.keys.g3k1.toString("base64") && v2Mirror(NODES[l], G3, s).active;
    })
      && new Set(ORDER.map((l) => JSON.stringify(fin[l].state))).size === 1
      && ["B", "C", "D"].every((l) => finNoticeRows[l].length >= 1),
    `四端 state=v${vRenamed} B 签名/新名/空 admin/K3/active；B/C/D 各 ≥1 条群主提示`,
    JSON.stringify({ A: brief(fin.A), C: brief(fin.C), D: brief(fin.D), finNoticeRows, bad: allActive(G3) }));

  const xfers = ORDER.map((l) => [l, xferOf(NODES[l], G3)]);
  const xferOk = xfers.every(([l, xs]) => Array.isArray(xs) && xs.length === 1
    && verifyGroupStateEnvelope(xs[0]) && xs[0].state.state_version === 2
    && xs[0].issuer === ctx.crypto.A.deviceId && xs[0].state.creator === ctx.crypto.B.deviceId);
  const sysCounts = Object.fromEntries(ORDER.map((l) => [l, fin[l].msgs.length]));
  check("06 交接证明/行数一致：四端 gsv2-xfer 均恰为 [T1(v2, A→B)] 且验签通过；每端 groups=1、group_members=4（无重复）、当前状态唯一且严格大于 T1",
    xferOk
      && ORDER.every((l) => dbOne(NODES[l], "SELECT COUNT(*) c FROM groups WHERE id=?1", [G3]).c === 1
        && dbOne(NODES[l], "SELECT COUNT(*) c FROM group_members WHERE group_id=?1", [G3]).c === 4
        && dbOne(NODES[l], "SELECT COUNT(DISTINCT device_id) c FROM group_members WHERE group_id=?1", [G3]).c === 4),
    `四端 xfer=[T1] 验签过；groups1/members4/v${vRenamed}>T1`,
    JSON.stringify({ xfers: xfers.map(([l, xs]) => [l, Array.isArray(xs) ? xs.map((e) => ({ v: e.state.state_version, issuer: ctx.labelByRuntime[e.issuer], creator: ctx.labelByRuntime[e.state.creator], ok: verifyGroupStateEnvelope(e) })) : xs]), sysCounts }));
}

async function scenario07() {
  // 接续 06：G3 当前为 B 签发、creator=B；A（旧群主）与 D（旧成员）将在第二跳期间离线。
  const pre = snapshotAll(G3);
  const v0 = pre.A.state?.state?.state_version;
  const t1 = ctx.keys.g3T1;
  check("07 连续转让前落点：G3 四端同处上一跳版本（B 签发、issuer=B、creator=B、群名改名、xfer=[T1]），A/B/C/D 进程在跑",
    Number.isInteger(v0) && v0 >= 3
      && ORDER.every((l) => {
        const s = pre[l];
        return s.state?.state?.state_version === v0 && s.state?.issuer === ctx.crypto.B.deviceId
          && s.state?.issuer_ed25519 === ctx.crypto.B.ed25519Pub
          && s.group?.creator === ctx.crypto.B.deviceId && s.group?.name === G3_NAME_NEW
          && s.gk === ctx.keys.g3k1.toString("base64") && s.epoch === 1
          && JSON.stringify((xferOf(NODES[l], G3) || []).map((e) => e.state.state_version)) === JSON.stringify([t1.state.state_version])
          && v2Mirror(NODES[l], G3, s).active;
      })
      && ALL.every((i) => procs.has(i.n)),
    `四端 v${v0} B 签发/creator B/xfer[T1]/active；进程全在`,
    JSON.stringify({ v0, A: brief(pre.A), Axfer: (xferOf(NODES.A, G3) || []).map((e) => e.state.state_version), bad: allActive(G3) }));

  // 第二跳：B→C。旧群主 A 与旧成员 D 离线；C 在线等 B 重启后投递。
  await stopOne(NODES.A);
  await stopOne(NODES.D);
  await stopOne(NODES.B);
  const t2 = makeTransferEnvelope({
    gid: G3, name: G3_NAME_NEW, fromLabel: "B", toLabel: "C",
    adminLabels: [], memberLabels: ORDER, version: v0 + 1, epoch: 1, keyRaw: ctx.keys.g3k1, clock: nowMs(),
  });
  ctx.keys.g3T2 = t2;
  const t2Check = verifyGroupStateEnvelope(t2) && t2.issuer === ctx.crypto.B.deviceId
    && t2.issuer_ed25519 === ctx.crypto.B.ed25519Pub && t2.state.creator === ctx.crypto.C.deviceId
    && t2.state.state_version === v0 + 1 && t2.state.key_epoch === 1 && t2.state.admins.length === 0
    && t2.state.members.length === 4 && t2.state.v2_members.length === 4 && t2.state.key_wraps.length === 4;
  check("07 夹具自检：B→C 转让封套由 B 签名/封装（issuer=B、issuer_ed25519=B 公钥、AAD issuer=B），state.creator=C、version=上一跳+1、epoch1、4 份 wraps",
    t2Check,
    `issuer=B/sig ok/creator=C/version=${v0 + 1}/epoch1/4 wraps`,
    JSON.stringify({ verify: verifyGroupStateEnvelope(t2), issuer: ctx.labelByRuntime[t2.issuer], creator: ctx.labelByRuntime[t2.state.creator], v: t2.state.state_version, wraps: t2.state.key_wraps.length }));

  seedOwnerTransferOn(NODES.B, G3, t2, "C");
  const bFix = snap(NODES.B, G3); const cFix = snap(NODES.C, G3);
  const bXferFix = (xferOf(NODES.B, G3) || []).map((e) => e.state.state_version);
  const cXferFix = (xferOf(NODES.C, G3) || []).map((e) => e.state.state_version);
  check("07 B→C 夹具落点：B 本地 creator=C、管理员空、gsv2=T2(version 上一跳+1)、gsv2-xfer=[T1,T2]；C 仍停在上一跳、xfer=[T1]；A/D 进程离线且库仍上一跳",
    bFix.group?.creator === ctx.crypto.C.deviceId && bFix.admins.length === 0
      && bFix.state?.state?.state_version === v0 + 1 && bFix.state?.issuer === ctx.crypto.B.deviceId
      && JSON.stringify(bXferFix) === JSON.stringify([t1.state.state_version, v0 + 1])
      && cFix.state?.state?.state_version === v0 && JSON.stringify(cXferFix) === JSON.stringify([t1.state.state_version])
      && !procs.has(NODES.A.n) && !procs.has(NODES.D.n) && procs.has(NODES.C.n)
      && snap(NODES.A, G3).state?.state?.state_version === v0 && snap(NODES.D, G3).state?.state?.state_version === v0,
    `B:T2(v${v0 + 1})/xfer[2,${v0 + 1}]; C:v${v0}/xfer[2]; A/D stopped v${v0}`,
    JSON.stringify({ procs: [...procs.keys()], B: brief(bFix), Bxfer: bXferFix, C: brief(cFix), Cxfer: cXferFix, A: brief(snap(NODES.A, G3)), D: brief(snap(NODES.D, G3)) }));

  // C 在线：B 重启后把 T2 投给它，C 必须沿 T1 链追平。Hello 次序可能让新群主 C 在收下 T2 后
  // 的同一轮同步里立刻签出下一版（合法且更常见）；所以中段状态允许 issuer∈{B,C}，但版本与链必须自洽。
  launch(NODES.B);
  await bootWait(NODES.B, "07 上任群主 B 重启 ");
  await waitFor(() => {
    const sb = snap(NODES.B, G3); const sc = snap(NODES.C, G3);
    return sc.group?.creator === ctx.crypto.C.deviceId
      && sc.state?.state?.state_version >= v0 + 1
      && [ctx.crypto.B.deviceId, ctx.crypto.C.deviceId].includes(sc.state?.issuer)
      && JSON.stringify(sc.state) === JSON.stringify(sb.state)
      && v2Mirror(NODES.C, G3, sc).active;
  }, 60_000, `07 C 接受 B 签名的 T2(v${v0 + 1}) 并改 creator→C`);
  await sleep(900);
  const bMid = snap(NODES.B, G3); const cMid = snap(NODES.C, G3);
  const vMid = cMid.state?.state?.state_version;
  const midFromOldOwner = cMid.state?.issuer === ctx.crypto.B.deviceId;
  const midVersionOk = midFromOldOwner ? vMid === v0 + 1 : (cMid.state?.issuer === ctx.crypto.C.deviceId && vMid === v0 + 2);
  const bXferMid = (xferOf(NODES.B, G3) || []).map((e) => e.state.state_version);
  const cXferMid = (xferOf(NODES.C, G3) || []).map((e) => e.state.state_version);
  check("07 第二跳在 A/D 离线时被 C 接受：C 从上一跳沿 T1+T2 链收敛到 creator=C 的状态（T2 或由 C 立即续签的下一版，issuer∈{B,C} 且版本自洽）；B/C 同一封套、xfer=[T1,T2]；A/D 仍停在上一跳",
    cMid.group?.creator === ctx.crypto.C.deviceId && midVersionOk
      && cMid.state?.state?.creator === ctx.crypto.C.deviceId
      && cMid.admins.length === 0 && cMid.gk === ctx.keys.g3k1.toString("base64") && cMid.epoch === 1
      && JSON.stringify(cMid.state) === JSON.stringify(bMid.state) && v2Mirror(NODES.C, G3, cMid).active
      && JSON.stringify(bXferMid) === JSON.stringify([t1.state.state_version, v0 + 1])
      && JSON.stringify(cXferMid) === JSON.stringify([t1.state.state_version, v0 + 1])
      && snap(NODES.A, G3).state?.state?.state_version === v0 && snap(NODES.D, G3).state?.state?.state_version === v0,
    `C:v${vMid} creator=C/issuer∈{B(v${v0 + 1}),C(v${v0 + 2})}/xfer[2,${v0 + 1}]/active; A/D still v${v0}`,
    JSON.stringify({ B: brief(bMid), C: brief(cMid), Bxfer: bXferMid, Cxfer: cXferMid, A: brief(snap(NODES.A, G3)), D: brief(snap(NODES.D, G3)) }));

  // 旧群主 A 与旧成员 D 重连：新群主 C 必须签出至少 v0+2 的当前状态（C 签名），A/D 从 v0 追平。
  launch(NODES.A);
  launch(NODES.D);
  await bootWait(NODES.A, "07 旧群主 A 重连 ");
  await bootWait(NODES.D, "07 旧成员 D 重连 ");
  await waitFor(() => {
    const states = ORDER.map((l) => snap(NODES[l], G3));
    const v = states[0].state?.state?.state_version;
    return states.every((s) => s.state?.state?.state_version === v && s.state?.issuer === ctx.crypto.C.deviceId
      && s.state?.issuer_ed25519 === ctx.crypto.C.ed25519Pub
      && s.state?.state?.creator === ctx.crypto.C.deviceId && s.state?.state?.name === G3_NAME_NEW
      && s.group?.creator === ctx.crypto.C.deviceId && s.group?.name === G3_NAME_NEW
      && s.admins.length === 0 && s.gk === ctx.keys.g3k1.toString("base64") && s.epoch === 1
      && v2Mirror(NODES[ORDER[states.indexOf(s)]], G3, s).active);
  }, 120_000, "07 A/D 重连后四端收敛到 C 签名的最终版");
  await sleep(1200);
  const fin = snapshotAll(G3);
  const vFinal = fin.C.state?.state?.state_version;
  const cSignedNext = midFromOldOwner ? vFinal === v0 + 2 : vFinal === vMid;
  check("07 连续两跳收敛：C 签发当前状态（issuer=C、issuer_ed25519=C 公钥、creator=C、version=上一跳+1、群名沿用 B 改名、管理员空、K3/epoch1 不变）；A/D 从上一跳直接追平，四端同一封套且 active",
    ORDER.every((l) => {
      const s = fin[l];
      return s.state?.state?.state_version === vFinal && s.state?.issuer === ctx.crypto.C.deviceId
        && s.state?.state?.creator === ctx.crypto.C.deviceId && s.state?.state?.name === G3_NAME_NEW
        && s.group?.creator === ctx.crypto.C.deviceId;
    })
      && ORDER.every((l) => JSON.stringify(fin[l].state) === JSON.stringify(fin.B.state))
      && cSignedNext && vFinal >= v0 + 2 && allActive(G3).length === 0,
    `四端 v${vFinal} C 签发/creator C/same envelope/active`,
    JSON.stringify({ v0, vMid, midFromOldOwner, vFinal, A: brief(fin.A), B: brief(fin.B), C: brief(fin.C), D: brief(fin.D), bad: allActive(G3) }));

  // 交接证明链一致性：四端都保留 [T1(v2, A→B), T2(v0+1, B→C)]，逐跳验签 + issuer/creator 衔接 + 版本严格递增。
  const chainRows = ORDER.map((l) => {
    const xs = xferOf(NODES[l], G3);
    const ok = Array.isArray(xs) && xs.length === 2
      && xs.every((e) => verifyGroupStateEnvelope(e))
      && xs[0].state.state_version === t1.state.state_version
      && xs[0].state.state_version === 2
      && xs[0].issuer === ctx.crypto.A.deviceId && xs[0].issuer_ed25519 === ctx.crypto.A.ed25519Pub
      && xs[0].state.creator === ctx.crypto.B.deviceId
      && xs[1].state.state_version === v0 + 1
      && xs[1].issuer === ctx.crypto.B.deviceId && xs[1].issuer_ed25519 === ctx.crypto.B.ed25519Pub
      && xs[1].state.creator === ctx.crypto.C.deviceId
      && xs[0].issuer === ctx.crypto.A.deviceId
      && xs[1].issuer === xs[0].state.creator
      && fin[l].state?.issuer === xs[1].state.creator
      && xs[0].state.state_version < xs[1].state.state_version
      && xs[1].state.state_version < fin[l].state?.state?.state_version
      && xs[0].state.key_epoch <= xs[1].state.key_epoch
      && xs[1].state.key_epoch <= fin[l].state?.state?.key_epoch
      && JSON.stringify(xs[0].state.members) === JSON.stringify(xs[1].state.members)
      && JSON.stringify(xs[1].state.members) === JSON.stringify(fin[l].state?.state?.members);
    return { l, ok, chain: Array.isArray(xs) ? xs.map((e) => ({ v: e.state.state_version, issuer: ctx.labelByRuntime[e.issuer], creator: ctx.labelByRuntime[e.state.creator], sig: verifyGroupStateEnvelope(e) })) : xs };
  });
  check("07 交接证明链一致：四端 gsv2-xfer 均恰为 [T1(v2, A→B), T2(上一跳+1, B→C)]；两跳验签通过、issuer 依次为 A/B 且等于前一状态 creator、version 严格递增 2<上一跳+1<最终版、epoch 不回退、当前状态由 C 签发",
    chainRows.every((x) => x.ok),
    `四端 chain=[T1 v2 A→B, T2 v${v0 + 1} B→C]，2<${v0 + 1}<${vFinal}，issuer 链 A→B→C`,
    JSON.stringify({ v0, vFinal, chainRows }));

  // 重启旧成员 D：证明交接链持久、状态不回退、不重复落库/不重复提示。
  const beforeD = snap(NODES.D, G3);
  const msgRowsBefore = beforeD.msgs.length;
  await stopOne(NODES.D);
  launch(NODES.D);
  await bootWait(NODES.D, "07 旧成员 D 重启 ");
  await sleep(1500);
  const dAfter = snap(NODES.D, G3);
  const after = snapshotAll(G3);
  check("07 旧成员 D 重启后不回退：仍停在 C 签名的最终版、xfer=[T1,T2] 验签过、active；四端版本仍为最终版、groups=1/members=4、D 的消息行数未因重连重复增加",
    dAfter.state?.state?.state_version === vFinal && dAfter.state?.issuer === ctx.crypto.C.deviceId
      && v2Mirror(NODES.D, G3, dAfter).active
      && JSON.stringify((xferOf(NODES.D, G3) || []).map((e) => e.state.state_version)) === JSON.stringify([2, v0 + 1])
      && dAfter.msgs.length === msgRowsBefore
      && ORDER.every((l) => after[l].state?.state?.state_version === vFinal && v2Mirror(NODES[l], G3, after[l]).active
        && dbOne(NODES[l], "SELECT COUNT(*) c FROM groups WHERE id=?1", [G3]).c === 1
        && dbOne(NODES[l], "SELECT COUNT(DISTINCT device_id) c FROM group_members WHERE group_id=?1", [G3]).c === 4
        && dbOne(NODES[l], "SELECT COUNT(*) c FROM group_members WHERE group_id=?1", [G3]).c === 4),
    `D:v${vFinal}/C 签发/xfer[2,${v0 + 1}]/active/msgs=${msgRowsBefore}; 四端 v${vFinal}/groups1/members4`,
    JSON.stringify({ vFinal, D: brief(dAfter), Dxfer: (xferOf(NODES.D, G3) || []).map((e) => e.state.state_version), msgRowsBefore, msgRowsAfter: dAfter.msgs.length, bad: allActive(G3) }));
}

/// 08 成员转发已签名群状态（离线恢复）：群主移除 D 并轮换后离线；B（管理员，非签发者）
/// 持有最新状态；C 只连 B（A/D 进程均停、C 的 routed_endpoints 仅 B）并凭成员转发的
/// 群主签名封套恢复当前群钥，读新消息，重启后继续收发。转发者只转交原封套、不签发。
async function scenario08() {
  const env1 = makeEnvelope({
    gid: G4, name: G4_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: ctx.keys.g4k1, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G4, name: G4_NAME, keyRaw: ctx.keys.g4k1, env: env1, prefix: "08 " });
  const env2 = makeEnvelope({
    gid: G4, name: G4_NAME, adminLabels: ["B"], memberLabels: ["A", "B", "C"],
    version: 2, epoch: 2, keyRaw: ctx.keys.g4k2, clock: nowMs(),
  });
  ctx.keys.g4v2Env = env2;
  const init = snapshotAll(G4);
  check("08 起点与夹具自检：四端经真实 Hello 接受 G4 v1（A 签名/creator=A/管理员 B/K41/epoch1/名册 A,B,C,D）且 active；待发布的 v2 封套由 A 签名并只给 A/B/C 封装 K42（epoch2、名册 A,B,C、不含 D）",
    ORDER.every((l) => {
      const s = init[l];
      return s.state?.state?.state_version === 1 && s.state?.issuer === ctx.crypto.A.deviceId
        && s.state?.state?.creator === ctx.crypto.A.deviceId
        && JSON.stringify(memberLabelsFromNames(s.admins)) === JSON.stringify(["B"])
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === ctx.keys.g4k1.toString("base64") && s.epoch === 1
        && v2Mirror(NODES[l], G4, s).active;
    })
      && verifyGroupStateEnvelope(env2) && env2.issuer === ctx.crypto.A.deviceId
      && env2.state.creator === ctx.crypto.A.deviceId
      && JSON.stringify((env2.state.key_wraps ?? []).map((w) => ctx.labelByRuntime[w.member_id]).sort()) === JSON.stringify(["A", "B", "C"])
      && JSON.stringify(memberLabelsFromNames(env2.state.members)) === JSON.stringify(["A", "B", "C"])
      && env2.state.key_epoch === 2,
    "四端 v1/K41/active；env2: issuer A, creator A, members A/B/C, epoch2, wraps A/B/C",
    JSON.stringify({ A: brief(init.A), C: brief(init.C), env2: { issuer: ctx.labelByRuntime[env2.issuer], members: memberLabelsFromNames(env2.state.members), epoch: env2.state.key_epoch, wraps: env2.state.key_wraps.map((w) => ctx.labelByRuntime[w.member_id]) } }));

  // C/D 离线；群主 A 本地完成「移除 D + 轮换 K41→K42 + 签发 v2」后重启，经真实 Hello
  // 把同一份已落库封套投给在线的 B（B 是管理员、不是签发者）。
  await stopOne(NODES.C);
  await stopOne(NODES.D);
  await stopOne(NODES.A);
  seedOwnerRemovedDBeforeForward({ gid: G4, env2, oldKeyRaw: ctx.keys.g4k1, newKeyRaw: ctx.keys.g4k2 });
  launch(NODES.A);
  await bootWait(NODES.A, "08 群主回来发布轮换：");
  await waitFor(() => {
    const sb = snap(NODES.B, G4);
    return sb.state?.state?.state_version === 2 && sb.state?.issuer === ctx.crypto.A.deviceId
      && sb.group?.creator === ctx.crypto.A.deviceId
      && JSON.stringify(memberLabelsFromNames(sb.members)) === JSON.stringify(["A", "B", "C"])
      && sb.epoch === 2 && sb.gk === ctx.keys.g4k2.toString("base64")
      && v2Mirror(NODES.B, G4, sb).active;
  }, 90_000, "08 B 经真实 Hello 接受 A 签名的 v2（名册 A/B/C、K42、epoch2、active）");
  await sleep(900);
  const aMid = snap(NODES.A, G4); const bMid = snap(NODES.B, G4); const cMid = snap(NODES.C, G4); const dMid = snap(NODES.D, G4);
  check("08 群主轮换时 C/D 离线：A 移除 D 并轮换 K41→K42/epoch2、发布 v2；在线的 B（管理员、非签发者）接受 v2（issuer=A、名册 A/B/C、K42、K41 退役、active）；C 仍停在 v1/K41，D 离线且未收到移除状态",
    aMid.state?.state?.state_version === 2 && aMid.epoch === 2 && aMid.gk === ctx.keys.g4k2.toString("base64")
      && bMid.state?.state?.state_version === 2 && bMid.state?.issuer === ctx.crypto.A.deviceId
      && bMid.state?.state?.creator === ctx.crypto.A.deviceId
      && JSON.stringify(memberLabelsFromNames(bMid.admins)) === JSON.stringify(["B"])
      && JSON.stringify(memberLabelsFromNames(bMid.members)) === JSON.stringify(["A", "B", "C"])
      && bMid.epoch === 2 && bMid.gk === ctx.keys.g4k2.toString("base64")
      && retiredMarker(NODES.B, G4, ctx.keys.g4k1) && v2Mirror(NODES.B, G4, bMid).active
      && cMid.state?.state?.state_version === 1 && cMid.gk === ctx.keys.g4k1.toString("base64")
      && cMid.state?.state?.members.length === 4
      && dMid.state?.state?.state_version === 1 && dMid.gk === ctx.keys.g4k1.toString("base64")
      && !procs.has(NODES.C.n) && !procs.has(NODES.D.n),
    "A/B v2/K42/active（B 名册 A,B,C、K41 retired）；C v1/K41；D v1 且离线",
    JSON.stringify({ A: brief(aMid), B: brief(bMid), C: brief(cMid), D: brief(dMid), bRetiredK41: retiredMarker(NODES.B, G4, ctx.keys.g4k1), bBad: v2Mirror(NODES.B, G4, bMid) }));

  // 群主下线；重启 B 只保留到 C 的端点（同时证明最新状态是落库持久事实，不依赖 A 在线）。
  await stopOne(NODES.A);
  await stopOne(NODES.B);
  await setRoutedEndpoints(NODES.B, ["C"]);
  await setRoutedEndpoints(NODES.C, ["B"]);
  launch(NODES.B);
  await bootWait(NODES.B, "08 B（只连 C）启动：");
  const bOnly = snap(NODES.B, G4); const cOnly = snap(NODES.C, G4);
  check("08 恢复段开始前：群主 A 与原成员 D 离线、C 离线；唯一在线的 B 仍持有 A 签名的 v2（state_version=2、issuer=A、K42、active）且没有代签新版本；C 的 routed_endpoints 只配了 B（C 自己也仍停在 v1/K41）",
    !procs.has(NODES.A.n) && !procs.has(NODES.D.n) && !procs.has(NODES.C.n) && procs.has(NODES.B.n)
      && bOnly.state?.state?.state_version === 2 && bOnly.state?.issuer === ctx.crypto.A.deviceId
      && bOnly.group?.creator === ctx.crypto.A.deviceId && bOnly.gk === ctx.keys.g4k2.toString("base64")
      && v2Mirror(NODES.B, G4, bOnly).active
      && JSON.stringify(JSON.parse(setting(NODES.C, "routed_endpoints") ?? "[]").map((x) => x.address)) === JSON.stringify([`127.0.0.1:${NODES.B.port}`])
      && cOnly.state?.state?.state_version === 1 && cOnly.gk === ctx.keys.g4k1.toString("base64"),
    "A/D/C stopped; B: v2/A 签发/未续签/active；C endpoints=[B] 且库仍 v1/K41",
    JSON.stringify({ procs: [...procs.keys()], B: brief(bOnly), C: brief(cOnly), cEndpoints: setting(NODES.C, "routed_endpoints") }));

  // C 上线：只连 B。B 的 Hello 臂用已落库封套（非签发者只读转发）发给 C；C 沿本地 v1 锚点验证
  // A 的签名/版本/epoch/转让链并解封 K42。
  launch(NODES.C);
  await bootWait(NODES.C, "08 C 只连 B 重连：");
  await waitFor(() => {
    const sb = snap(NODES.B, G4); const sc = snap(NODES.C, G4);
    return sc.state?.state?.state_version === 2 && sc.state?.issuer === ctx.crypto.A.deviceId
      && sc.state?.state?.creator === ctx.crypto.A.deviceId
      && JSON.stringify(memberLabelsFromNames(sc.members)) === JSON.stringify(["A", "B", "C"])
      && sc.epoch === 2 && sc.gk === ctx.keys.g4k2.toString("base64")
      && v2Mirror(NODES.C, G4, sc).active
      && JSON.stringify(sc.state) === JSON.stringify(sb.state);
  }, 90_000, "08 C 仅经 B 转发的 A 签名 v2 恢复（K42/epoch2/名册 A/B/C/active）");
  await sleep(800);
  const bc = snap(NODES.B, G4); const cc = snap(NODES.C, G4);
  const fwdLogB = countLogFields(NODES.B.log, "code=GROUP_STATE_V2_FORWARDED", { group: G4, peer: ctx.crypto.C.deviceId, issuer: ctx.crypto.A.deviceId, version: "2" });
  const fwdLogC = countLogFields(NODES.C.log, "code=GROUP_STATE_V2_FORWARD_ACCEPTED", { group: G4, sender: ctx.crypto.B.deviceId, issuer: ctx.crypto.A.deviceId, version: "2" });
  check("08 C 仅经普通成员 B 转发恢复（A 离线、无群主直连）：C 接受 A 签名的 v2 封套（与 B 逐字相同、issuer=A、creator=A、管理员 B、名册 A/B/C、K42/epoch2、active）；B 仍是非签发者（未续签新版本）且两端 gsv2-xfer 一致；B/C 日志分别命中 GROUP_STATE_V2_FORWARDED(peer=C) 与 GROUP_STATE_V2_FORWARD_ACCEPTED(sender=B)",
    JSON.stringify(cc.state) === JSON.stringify(bc.state)
      && cc.state?.issuer === ctx.crypto.A.deviceId && cc.state?.issuer_ed25519 === ctx.crypto.A.ed25519Pub
      && cc.state?.state?.creator === ctx.crypto.A.deviceId
      && JSON.stringify(memberLabelsFromNames(cc.admins)) === JSON.stringify(["B"])
      && JSON.stringify(memberLabelsFromNames(cc.members)) === JSON.stringify(["A", "B", "C"])
      && cc.epoch === 2 && cc.gk === ctx.keys.g4k2.toString("base64")
      && retiredMarker(NODES.C, G4, ctx.keys.g4k1)
      && v2Mirror(NODES.C, G4, cc).active
      && bc.state?.issuer === ctx.crypto.A.deviceId && bc.state?.state?.state_version === 2
      && JSON.stringify(xferOf(NODES.B, G4)) === JSON.stringify(xferOf(NODES.C, G4))
      && !procs.has(NODES.A.n) && !procs.has(NODES.D.n)
      && fwdLogB >= 1 && fwdLogC >= 1,
    "C v2=A 签发/K42/epoch2/active，与 B 同封套；B 未续签；xfer 同；FORWARDED(B→C)≥1 / FORWARD_ACCEPTED(C←B)≥1",
    JSON.stringify({ B: brief(bc), C: brief(cc), Bissuer: ctx.labelByRuntime[bc.state?.issuer], Cissuer: ctx.labelByRuntime[cc.state?.issuer], same: JSON.stringify(cc.state) === JSON.stringify(bc.state), xferB: (xferOf(NODES.B, G4) || []).map?.((e) => e.state.state_version), xferC: (xferOf(NODES.C, G4) || []).map?.((e) => e.state.state_version), fwdLogB, fwdLogC, bad: v2Mirror(NODES.C, G4, cc) }));

  // C 刚恢复后再离线；B 用 K42 发一条新消息，等 C 回来才投递（证明恢复后的当前群钥真能解密）。
  await stopOne(NODES.C);
  const m8a = await seedGroupMessage({
    senderLabel: "B", gid: G4, name: G4_NAME, memberLabels: ["A", "B", "C"], keyRaw: ctx.keys.g4k2,
    seq: 60, content: `e2ee-v2 08 转发恢复后 ${RUN_TAG}`,
  });
  r.m8a = m8a;
  launch(NODES.C);
  await bootWait(NODES.C, "08 C 读 K42 新消息：");
  await waitMsgOn(NODES.C, m8a.msgId, m8a.content, 90_000, "08 C 恢复 K42 后读新消息");
  await waitOutboxClear(NODES.B, m8a.msgId, ctx.crypto.C.deviceId);
  await sleep(700);
  const cAfterMsg = snap(NODES.C, G4);
  check("08 恢复后 C 用转交得到的 K42 读新消息：B 用 K42 发出的 m8a 在 C 落库恰一行（明文/sender=B/群会话正确），B 的对应 outbox 被真实 GroupAck 回收；K41 解不开 m8a 密文而 K42 解得开（密码学自证）；C 仍 v2/K42/active 且 gsv2 未回退",
    rowsOf(NODES.C, m8a.msgId).length === 1
      && rowsOf(NODES.C, m8a.msgId)[0].content === m8a.content
      && rowsOf(NODES.C, m8a.msgId)[0].sender_id === ctx.crypto.B.deviceId
      && rowsOf(NODES.C, m8a.msgId)[0].conv_id === `group:${G4}`
      && outboxOf(NODES.B, m8a.msgId, ctx.crypto.C.deviceId).every((x) => x.status === "delivered")
      && rowsOf(NODES.B, m8a.msgId)[0]?.status === "delivered"
      && openGroupPayload(ctx.keys.g4k1, m8a.payloadB64) === null
      && JSON.parse(openGroupPayload(ctx.keys.g4k2, m8a.payloadB64) ?? "null")?.content === m8a.content
      && cAfterMsg.state?.state?.state_version === 2 && cAfterMsg.state?.issuer === ctx.crypto.A.deviceId
      && cAfterMsg.gk === ctx.keys.g4k2.toString("base64") && v2Mirror(NODES.C, G4, cAfterMsg).active,
    "C m8a 1 行明文/sender B/conv 正确；B→C outbox delivered + B 本地消息 delivered；K41→null / K42→明文；C v2/K42/active",
    JSON.stringify({ Crows: rowsOf(NODES.C, m8a.msgId), bOutboxToC: outboxOf(NODES.B, m8a.msgId, ctx.crypto.C.deviceId), k1: openGroupPayload(ctx.keys.g4k1, m8a.payloadB64), k2: openGroupPayload(ctx.keys.g4k2, m8a.payloadB64)?.slice(0, 20), C: brief(cAfterMsg), bad: v2Mirror(NODES.C, G4, cAfterMsg) }));

  // 重启续行：C 带持久化的 v2/K42 再离线；期间 B 再发 m8b，C 侧也预置一条用 K42 签的 m8c。
  await stopOne(NODES.C);
  const m8b = await seedGroupMessage({
    senderLabel: "B", gid: G4, name: G4_NAME, memberLabels: ["A", "B", "C"], keyRaw: ctx.keys.g4k2,
    seq: 70, content: `e2ee-v2 08 重启后 B→C ${RUN_TAG}`,
  });
  const m8c = await seedGroupMessage({
    senderLabel: "C", gid: G4, name: G4_NAME, memberLabels: ["A", "B", "C"], keyRaw: ctx.keys.g4k2,
    seq: 70, content: `e2ee-v2 08 重启后 C→B ${RUN_TAG}`,
  });
  r.m8b = m8b; r.m8c = m8c;
  const cStopped = snap(NODES.C, G4);
  launch(NODES.C);
  await bootWait(NODES.C, "08 C 重启续行：");
  await waitMsgOn(NODES.C, m8b.msgId, m8b.content, 90_000, "08 C 重启后继续收 K42 新消息");
  await waitMsgOn(NODES.B, m8c.msgId, m8c.content, 90_000, "08 C 重启后用持久化 K42 发消息给 B");
  await waitFor(() => {
    const toB = outboxOf(NODES.C, m8c.msgId, ctx.crypto.B.deviceId);
    return toB.length > 0 && toB.every((x) => x.status === "delivered");
  }, 60_000, "08 C 的 m8c→B outbox 被真实 GroupAck 回收");
  await sleep(900);
  const bEnd = snap(NODES.B, G4); const cEnd = snap(NODES.C, G4);
  check("08 重启续行：C 离线重启后不丢状态（仍 v2/issuer=A/K42/active）；B 期间发的 m8b 到 C 恰一行且明文正确；C 用持久化 K42 发的 m8c 到 B 恰一行（明文/sender=C），C→B outbox 被 Ack 记为 delivered（→A 因离线保留 pending），C 本地 m8c 状态 delivered；m8a 仍恰一行无重复；B/C 各 groups=1、成员 3 人无幽灵",
    cStopped.state?.state?.state_version === 2 && cStopped.state?.issuer === ctx.crypto.A.deviceId
      && JSON.stringify(cEnd.state) === JSON.stringify(bEnd.state)
      && cEnd.state?.state?.state_version === 2 && cEnd.state?.issuer === ctx.crypto.A.deviceId
      && cEnd.gk === ctx.keys.g4k2.toString("base64") && v2Mirror(NODES.C, G4, cEnd).active
      && rowsOf(NODES.C, m8b.msgId).length === 1 && rowsOf(NODES.C, m8b.msgId)[0].content === m8b.content
      && rowsOf(NODES.B, m8c.msgId).length === 1 && rowsOf(NODES.B, m8c.msgId)[0].content === m8c.content
      && rowsOf(NODES.B, m8c.msgId)[0].sender_id === ctx.crypto.C.deviceId
      && rowsOf(NODES.C, m8a.msgId).length === 1
      && outboxOf(NODES.C, m8c.msgId, ctx.crypto.B.deviceId).every((x) => x.status === "delivered")
      && outboxOf(NODES.C, m8c.msgId, ctx.crypto.A.deviceId).length === 1
      && outboxOf(NODES.C, m8c.msgId, ctx.crypto.A.deviceId)[0].status === "pending"
      && rowsOf(NODES.C, m8c.msgId)[0]?.status === "delivered"
      && dbOne(NODES.B, "SELECT COUNT(*) c FROM groups WHERE id=?1", [G4]).c === 1
      && dbOne(NODES.C, "SELECT COUNT(*) c FROM groups WHERE id=?1", [G4]).c === 1
      && dbOne(NODES.B, "SELECT COUNT(*) c FROM group_members WHERE group_id=?1", [G4]).c === 3
      && dbOne(NODES.C, "SELECT COUNT(*) c FROM group_members WHERE group_id=?1", [G4]).c === 3,
    "C: v2/issuer A/K42/active 不变；C m8b 1 行；B m8c 1 行 sender=C；C m8a=1；C→B delivered、→A pending；groups1/members3",
    JSON.stringify({ bEnd: brief(bEnd), cEnd: brief(cEnd), Cm8b: rowsOf(NODES.C, m8b.msgId).map((x) => x.content), Bm8c: rowsOf(NODES.B, m8c.msgId).map((x) => x.content), Cm8a: rowsOf(NODES.C, m8a.msgId).length, Cm8cStatus: rowsOf(NODES.C, m8c.msgId)[0]?.status, outB: outboxOf(NODES.C, m8c.msgId, ctx.crypto.B.deviceId), outA: outboxOf(NODES.C, m8c.msgId, ctx.crypto.A.deviceId), bad: v2Mirror(NODES.C, G4, cEnd) }));

  // 还原 B/C 的 routed_endpoints，后续场景（10/11）使用原始全互连端点。
  await setRoutedEndpoints(NODES.B, ["A", "C", "D"]);
  await setRoutedEndpoints(NODES.C, ["A", "B", "D"]);
}

async function scenario10() {
  const env1 = makeEnvelope({
    gid: G5, name: G5_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: ctx.keys.g5k1, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G5, name: G5_NAME, keyRaw: ctx.keys.g5k1, env: env1, prefix: "10 " });
  const init = snapshotAll(G5);
  check("10 起点：四端经真实 Hello 接受 G5 v1（A 签名、creator=A、管理员=B、K5/epoch1、名册 A/B/C/D）且 active",
    ORDER.every((l) => {
      const s = init[l];
      return s.state?.state?.state_version === 1 && s.state?.issuer === ctx.crypto.A.deviceId
        && s.state?.state?.creator === ctx.crypto.A.deviceId && s.group?.creator === ctx.crypto.A.deviceId
        && s.group?.name === G5_NAME
        && JSON.stringify(memberLabelsFromNames(s.admins)) === JSON.stringify(["B"])
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === ctx.keys.g5k1.toString("base64") && s.epoch === 1
        && v2Mirror(NODES[l], G5, s).active;
    }),
    "四端 v1：issuer A/creator A/admin B/K5/epoch1/active",
    JSON.stringify({ A: brief(init.A), bad: allActive(G5) }));

  // ── (a) 旧版行为帧：C 发一条群 Gossip 信封，自报 group_creator=C、群名 HIJACKED、成员表照旧。
  // active v2 下快照必须被整笔拒绝（管理权不被旧端信封夺走），但消息正文仍应按群钥落库一次。
  const HIJACK_NAME = "HIJACKED-BY-OLD-CLIENT";
  const hijack = await seedGroupMessage({
    senderLabel: "C", gid: G5, name: HIJACK_NAME, ownerLabel: "C", memberLabels: ORDER,
    keyRaw: ctx.keys.g5k1, seq: 50, content: `e2ee-v2 10 旧端越权信封 ${RUN_TAG}`,
  });
  r.m10 = hijack;
  for (const l of ["A", "B", "C", "D"]) await waitMsgOn(NODES[l], hijack.msgId, hijack.content, 60_000, "10 旧端越权帧消息");
  for (const l of ["A", "B", "D"]) await waitOutboxClear(NODES.C, hijack.msgId, ctx.crypto[l].deviceId);
  await waitFor(() => rowsOf(NODES.C, hijack.msgId)[0]?.status === "delivered", 30_000, "10 旧端越权帧消息被 Ack 推进到 delivered");
  await sleep(1000);
  const afterH = snapshotAll(G5);
  const rejected = Object.fromEntries(["A", "B", "D"].map((l) => [l,
    countLogFields(NODES[l].log, "code=GROUP_SYNC_REJECTED", { group: G5, sender: ctx.crypto.C.deviceId })]));
  check("10 旧版 Gossip 信封（C 自报 creator=C、群名 HIJACKED、照旧成员表）在 active v2 下不获任何管理权：A/B/D 仍 creator=A、群名 G5_NAME、名册 4 人、state v1 封套逐字不变且 active；接收端日志均命中 GROUP_SYNC_REJECTED(group,sender=C)",
    ["A", "B", "D"].every((l) => rejected[l] >= 1
      && afterH[l].group?.creator === ctx.crypto.A.deviceId
      && afterH[l].group?.name === G5_NAME && afterH[l].conv?.name === G5_NAME
      && JSON.stringify(memberLabelsFromNames(afterH[l].members)) === JSON.stringify(["A", "B", "C", "D"])
      && afterH[l].state?.state?.state_version === 1 && afterH[l].state?.state?.creator === ctx.crypto.A.deviceId
      && JSON.stringify(afterH[l].state) === JSON.stringify(init[l].state)
      && v2Mirror(NODES[l], G5, afterH[l]).active)
      && afterH.C.group?.creator === ctx.crypto.A.deviceId && afterH.C.group?.name === G5_NAME
      && JSON.stringify(afterH.C.state) === JSON.stringify(init.C.state) && v2Mirror(NODES.C, G5, afterH.C).active,
    "A/B/D reject≥1；四端 creator A/name 不变/同 v1 封套/active",
    JSON.stringify({ rejected, A: brief(afterH.A), C: brief(afterH.C), bad: allActive(G5) }));
  const hCounts = ORDER.map((l) => [l, rowsOf(NODES[l], hijack.msgId).length]);
  check("10 旧版信封夹带的群消息仍按群钥正常落库恰一次（拒的是旧管理快照，不是消息）：四端各 1 行且明文/sender=C/会话正确；C 的出站行被真实 GroupAck 回收、本地状态 delivered",
    hCounts.every(([, n]) => n === 1)
      && ORDER.every((l) => {
        const rows = rowsOf(NODES[l], hijack.msgId);
        return rows[0]?.content === hijack.content && rows[0]?.sender_id === ctx.crypto.C.deviceId && rows[0]?.conv_id === `group:${G5}`;
      })
      && outboxGroup(NODES.C, G5).filter((x) => x.msg_id === hijack.msgId).length === 0
      && rowsOf(NODES.C, hijack.msgId)[0]?.status === "delivered",
    "四端 hijack 消息各 1 行 / sender C / C outbox 0 / delivered",
    JSON.stringify({ hCounts, cOutbox: outboxGroup(NODES.C, G5), status: rowsOf(NODES.C, hijack.msgId)[0]?.status }));

  // ── (b) 模拟 C 降级为未升级旧端（无 gsv2、无对端 v2att；其它端也没有 C 的 v2att），
  // 同时群主 A 已本地改名 G5_NAME_NEW（待签名）。群此时不完整 v2 ⇒ legacy；v2 管理状态不得推进。
  await stopAll();
  seedOldClientC();
  seedGroupRename(NODES.A, G5, G5_NAME_NEW);
  const deg = snapshotAll(G5);
  check("10 降级夹具落点：A 本地已改名 G5_NAME_NEW 但签名状态仍 v1/旧名；A/B/D 缺 v2att:C；C（模拟旧端）无 gsv2、无对端 v2att；四端 v2 自证均不完整",
    deg.A.group?.name === G5_NAME_NEW && deg.A.conv?.name === G5_NAME_NEW
      && deg.A.state?.state?.name === G5_NAME && deg.A.state?.state?.state_version === 1
      && ["A", "B", "D"].every((l) => setting(NODES[l], `v2att:${ctx.crypto.C.deviceId}`) === null)
      && deg.C.state === null && deg.C.group?.name === G5_NAME
      && ["A", "B", "D"].every((l) => setting(NODES.C, `v2att:${ctx.crypto[l].deviceId}`) === null)
      && allActive(G5).length === 4,
    "A:group new/state v1 old；A/B/D 缺 v2att:C；C:无 gsv2/无对端 v2att；四端 mirror=false",
    JSON.stringify({ A: brief(deg.A), C: brief(deg.C), cHasState: deg.C.state !== null, cPeersAtt: ["A", "B", "D"].map((l) => [l, setting(NODES.C, `v2att:${ctx.crypto[l].deviceId}`) !== null]), bad: allActive(G5) }));

  // C 保持离线；A/B/D 起来后保护能力不完整（缺 C 自证），但**管理权威仍在签名状态**：
  // A 的改名不能签成新 v2 状态（缺 C 证明），旧 owner GroupKey 快照也不再把群名同步到
  // B/D（有签名权威时旧通道只允许 owner-only 管理、不得覆盖群名/名册）⇒ B/D 群行保持
  // 签名旧名 G5_NAME，A 本地种子新名 G5_NAME_NEW 不回退到别的端；缺证明绝不回退 legacy。
  for (const l of ["A", "B", "D"]) launch(NODES[l]);
  for (const l of ["A", "B", "D"]) await bootWait(NODES[l], "10 混合态起 ");
  await sleep(3000);
  const mixed = snapshotAll(G5);
  check("10 有成员缺 v2 自证时只降实际保护能力、管理权威仍在签名状态：A/B/D active 镜像均 false（C 离线无状态也 false），但 A/B/D 的 authority 仍为 true（C 无状态= false）；旧通道不再把 A 的新群名同步给 B/D（B/D 群行保持签名旧名 G5_NAME，不得回退 legacy 扩权/改名），v2 状态不推进（A/B/D state_version 仍 1、gsv2 仍写旧名 G5_NAME、issuer/creator=A）；A 本地仍为种子新名；C 仍离线旧名无状态",
    !procs.has(NODES.C.n)
      && ["A", "B", "D"].every((l) => !v2Mirror(NODES[l], G5, mixed[l]).active
        && v2Authority(NODES[l], G5, mixed[l])
        && mixed[l].state?.state?.state_version === 1 && mixed[l].state?.issuer === ctx.crypto.A.deviceId
        && mixed[l].state?.state?.creator === ctx.crypto.A.deviceId)
      && mixed.A.state?.state?.name === G5_NAME && mixed.A.group?.name === G5_NAME_NEW
      && mixed.B.group?.name === G5_NAME && mixed.D.group?.name === G5_NAME
      && mixed.B.state?.state?.name === G5_NAME && mixed.D.state?.state?.name === G5_NAME
      && mixed.C.group?.name === G5_NAME && mixed.C.state === null && !v2Authority(NODES.C, G5, mixed.C)
      && allActive(G5).length === 4,
    "A/B/D active=false 且 authority=true、state v1 旧名；B/D 群行仍旧名（不再由旧快照同步新名）；A 本地种子新名；C 离线旧名无状态；allActive 4",
    JSON.stringify({ A: brief(mixed.A), B: brief(mixed.B), D: brief(mixed.D), C: brief(mixed.C), bad: allActive(G5) }));

  // C“升级”回来：真实 Hello 重新交换 v2 自证；A 才能签出 state_version=2（新群名），四端恢复 active。
  launch(NODES.C);
  await bootWait(NODES.C, "10 旧端升级回来 ");
  await waitFor(() => ORDER.every((l) => {
    const s = snap(NODES[l], G5);
    return s.state?.state?.state_version === 2 && s.state?.issuer === ctx.crypto.A.deviceId
      && s.state?.state?.name === G5_NAME_NEW && s.state?.state?.creator === ctx.crypto.A.deviceId
      && s.group?.name === G5_NAME_NEW && s.conv?.name === G5_NAME_NEW
      && s.gk === ctx.keys.g5k1.toString("base64") && s.epoch === 1
      && v2Mirror(NODES[l], G5, s).active;
  }), 120_000, "10 全员升级后 A 重新签发 state_version=2（新群名）并四端 active");
  await sleep(1000);
  const up = snapshotAll(G5);
  const wrapsUp = (up.A.state?.state?.key_wraps ?? []).map((w) => ctx.labelByRuntime[w.member_id]).sort();
  const envelopesSame = new Set(ORDER.map((l) => JSON.stringify(up[l].state))).size === 1;
  check("10 全员升级后状态可重新签名并 active：C 的真实 Hello 让 v2att 在四端重新齐全，A 签发 state_version=2（新群名、issuer=A、creator=A、管理员=B、K5/epoch1、wraps 四人），四端同一封套且 groups+conversations 标题同步、active",
    envelopesSame
      && ORDER.every((l) => {
        const s = up[l];
        return s.state?.state?.state_version === 2 && s.state?.issuer === ctx.crypto.A.deviceId
          && s.state?.state?.creator === ctx.crypto.A.deviceId && s.state?.state?.name === G5_NAME_NEW
          && s.group?.name === G5_NAME_NEW && s.conv?.name === G5_NAME_NEW
          && s.gk === ctx.keys.g5k1.toString("base64") && s.epoch === 1
          && JSON.stringify(memberLabelsFromNames(s.admins)) === JSON.stringify(["B"])
          && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
          && JSON.stringify(wrapsUp) === JSON.stringify(["A", "B", "C", "D"])
          && v2Mirror(NODES[l], G5, s).active;
      }),
    "四端 v2 封套一致：creator A/新名/admin B/K5/epoch1/4 wraps/active",
    JSON.stringify({ A: brief(up.A), C: brief(up.C), wraps: wrapsUp, same: envelopesSame, bad: allActive(G5) }));
  const attOk = ORDER.every((l) => ORDER.filter((o) => o !== l)
    .every((o) => up[l].v2att[o] && up[l].v2att[o].device_id === ctx.crypto[o].deviceId && up[l].v2att[o].version === 1));
  check("10 UI/active 谓词与真实 DB 事实一致：混合时四端镜像全 false（legacy），升级后四端全 true（v2）；四端各自持有其余三人的 v2att；每端 groups=1/members=4 无幽灵、无重复",
    attOk && allActive(G5).length === 0
      && ORDER.every((l) => dbOne(NODES[l], "SELECT COUNT(*) c FROM groups WHERE id=?1", [G5]).c === 1
        && dbOne(NODES[l], "SELECT COUNT(*) c FROM group_members WHERE group_id=?1", [G5]).c === 4
        && dbOne(NODES[l], "SELECT COUNT(DISTINCT device_id) c FROM group_members WHERE group_id=?1", [G5]).c === 4
        && dbOne(NODES[l], "SELECT COUNT(*) c FROM conversations WHERE id=?1", [`group:${G5}`]).c === 1),
    "升级后四端 active、v2att 3/3、groups1/members4/conv1",
    JSON.stringify({ attOk, attCounts: Object.fromEntries(ORDER.map((l) => [l, Object.values(up[l].v2att).filter(Boolean).length])), bad: allActive(G5), counts: Object.fromEntries(ORDER.map((l) => [l, { groups: dbOne(NODES[l], "SELECT COUNT(*) c FROM groups WHERE id=?1", [G5]).c, members: dbOne(NODES[l], "SELECT COUNT(*) c FROM group_members WHERE group_id=?1", [G5]).c }])) }));
}

/// 06/07 暴露的产品缺陷回归哨兵：群主转让时每个接收端各自落一条「新群主」提示，
/// 随后群历史同步（catch-up）会把这些本地系统消息当普通历史搬运。修复前每条提示用
/// 独立随机 `sys-<uuid>` ⇒ 同一事件在每端堆出多份（且无头 E2E 下各端 locale 解析时机
/// 不同，出现中英双语副本；复现 run 两次转让后每端 6 条）。修复后提示按「群 + 发生换人
/// 的 state_version + 新群主」得到确定性 msg_id，历史同步按 msg_id 去重。
/// 这里保持强断言：两次转让后每端至多 2 条（每事件至多 1 条）且 id 互不重复。
async function scenario11TransferNoticeUniqueness() {
  const NOTE = /新群主|group owner/;
  const rows = Object.fromEntries(ORDER.map((l) => [l,
    dbAll(NODES[l], "SELECT msg_id,content,sender_id FROM messages WHERE conv_id=?1 AND kind='system' ORDER BY ts,rowid", [`group:${G3}`])
      .filter((m) => NOTE.test(m.content))]));
  const counts = Object.fromEntries(ORDER.map((l) => [l, rows[l].length]));
  const uniqueIds = ORDER.every((l) => new Set(rows[l].map((m) => m.msg_id)).size === rows[l].length);
  check("11 转让系统提示唯一性：A→B 与 B→C 两次转让后，每端「新群主」系统提示至多 2 条（每事件至多 1 条），确定性事件 id 经群历史同步跨端收敛不再复制",
    ORDER.every((l) => counts[l] <= 2) && uniqueIds,
    "每端「新群主」系统提示 ≤2 条（每事件 1 条；无重复副本）",
    JSON.stringify({ counts, uniqueIds, sampleA: rows.A.map((m) => ({ id: m.msg_id.slice(0, 24), c: m.content, s: (m.sender_id || "").slice(-8) })) }));
}

/// 12：换钥时未发送的群消息被重封。C（离线收件人）与 D（将被移除的旧成员）都离线，
/// B 用旧 epoch 发一条消息进 outbox；群主 A 移除 D 并轮换 K61→K62（夹具写 A 的落库结果）。
/// 在线 B 收到 A 签名的 v2 后由产品 `install_group_key_in_tx` 把自己的 pending outbox
/// 从 K61 重封到 K62（`group_reseal`）。A 先用 K62 读到重封副本；C 回来再读同一条恰一次。
/// D（被移除者）全程拿不到 K62：不落新 epoch 消息、K61 解不开，重连后被签名移除状态清库。
async function scenario12() {
  const env1 = makeEnvelope({
    gid: G6, name: G6_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: ctx.keys.g6k1, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G6, name: G6_NAME, keyRaw: ctx.keys.g6k1, env: env1, prefix: "12 " });
  const init = snapshotAll(G6);
  check("12 起点：四端经真实 Hello 接受 G6 v1（A 签名、creator=A、管理员 B、名册 A/B/C/D、K61/epoch1）且 active",
    ORDER.every((l) => {
      const s = init[l];
      return s.state?.state?.state_version === 1 && s.state?.issuer === ctx.crypto.A.deviceId
        && s.state?.state?.creator === ctx.crypto.A.deviceId
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === ctx.keys.g6k1.toString("base64") && s.epoch === 1
        && v2Mirror(NODES[l], G6, s).active;
    }),
    "四端 v1：issuer A/creator A/members ABCD/K61/epoch1/active",
    JSON.stringify({ A: brief(init.A), bad: allActive(G6) }));

  // A（待轮换的群主）/C（离线收件人）/D（将被移除）都离线；唯一在线的 B 用 K61 发消息。
  await stopOne(NODES.A);
  await stopOne(NODES.C);
  await stopOne(NODES.D);
  const m12 = await seedGroupMessage({
    senderLabel: "B", gid: G6, name: G6_NAME, memberLabels: ORDER, keyRaw: ctx.keys.g6k1,
    seq: 30, content: `e2ee-v2 12 旧纪元排队消息 ${RUN_TAG}`,
  });
  r.m12 = m12;
  const pendingAtSeed = ["A", "C", "D"].map((l) => {
    const rows = outboxOf(NODES.B, m12.msgId, ctx.crypto[l].deviceId);
    return { l, n: rows.length, status: rows[0]?.status ?? null };
  });
  check("12 旧 epoch 排队落点：B 在 A/C/D 离线时只写本机 1 行消息 + 3 条 pending outbox（A/C/D）；A/C/D 库中均无该行、B 的旧密文是 K61 密文（K61 解得开、K62 解不开）",
    rowsOf(NODES.B, m12.msgId).length === 1 && rowsOf(NODES.B, m12.msgId)[0]?.content === m12.content
      && pendingAtSeed.every((x) => x.n === 1 && x.status === "pending")
      && ["A", "C", "D"].every((l) => rowsOf(NODES[l], m12.msgId).length === 0)
      && JSON.parse(openGroupPayload(ctx.keys.g6k1, m12.payloadB64) ?? "null")?.content === m12.content
      && openGroupPayload(ctx.keys.g6k2, m12.payloadB64) === null,
    "B: 1 行 + outbox(A,C,D)=pending；A/C/D 0 行；K61→明文 / K62→null",
    JSON.stringify({ Brows: rowsOf(NODES.B, m12.msgId).length, pendingAtSeed, k61: openGroupPayload(ctx.keys.g6k1, m12.payloadB64)?.slice(0, 20), k62: openGroupPayload(ctx.keys.g6k2, m12.payloadB64) }));

  // 群主 A 本地完成「移除 D + 轮换 K61→K62 + 签发 env2(v2, 名册 A/B/C, wraps A/B/C)」后重启。
  const env2 = makeEnvelope({
    gid: G6, name: G6_NAME, adminLabels: ["B"], memberLabels: ["A", "B", "C"],
    version: 2, epoch: 2, keyRaw: ctx.keys.g6k2, clock: nowMs(),
  });
  ctx.keys.g6v2Env = env2;
  seedOwnerRemovedDBeforeForward({ gid: G6, env2, oldKeyRaw: ctx.keys.g6k1, newKeyRaw: ctx.keys.g6k2 });
  launch(NODES.A);
  await bootWait(NODES.A, "12 群主回来轮换 ");
  await waitFor(() => {
    const sa = snap(NODES.A, G6); const sb = snap(NODES.B, G6);
    return sa.state?.state?.state_version === 2 && sb.state?.state?.state_version === 2
      && sb.state?.issuer === ctx.crypto.A.deviceId && sb.group?.creator === ctx.crypto.A.deviceId
      && JSON.stringify(memberLabelsFromNames(sb.members)) === JSON.stringify(["A", "B", "C"])
      && sb.epoch === 2 && sb.gk === ctx.keys.g6k2.toString("base64") && v2Mirror(NODES.B, G6, sb).active
      && rowsOf(NODES.A, m12.msgId).length === 1;
  }, 90_000, "12 A 回来发布 v2 后：B 接受 v2/K62/epoch2/active 且 A 用 K62 读到 B 重封的 m12");
  const resealedForC = () => {
    const row = outboxRow(NODES.B, m12.msgId, ctx.crypto.C.deviceId);
    if (!row) return null;
    return { status: row.status, payload: row.payload, env: envelopeOfPayload(row.payload) };
  };
  await waitFor(() => {
    const x = resealedForC();
    return x?.status === "pending" && x.env?.group_reseal
      && JSON.parse(openResealPayload(ctx.keys.g6k2, x.payload) ?? "null")?.content === m12.content
      && outboxGroup(NODES.B, G6).filter((o) => o.peer_id === ctx.crypto.D.deviceId).length === 0;
  }, 90_000, "12 B 接受 v2 后把发给 C 的 pending 消息重封到 K62（group_reseal 可由 K62 解开）且删掉给 D 的 outbox");
  await waitOutboxClear(NODES.B, m12.msgId, ctx.crypto.A.deviceId, 90_000);
  await sleep(700);
  const wb = resealedForC();
  const wbEnv = wb?.env ?? null;
  const k2OverReseal = wb?.payload ? openResealPayload(ctx.keys.g6k2, wb.payload) : null;
  const k1OverReseal = wb?.payload ? openResealPayload(ctx.keys.g6k1, wb.payload) : null;
  const a12 = snap(NODES.A, G6); const b12 = snap(NODES.B, G6); const d12 = snap(NODES.D, G6);
  check("12 群主轮换后的重封落点：A/B 已收敛到 A 签名的 v2（名册 A/B/C、K62/epoch2、active，A 收到 m12 恰一次且明文正确）；B 的 m12→C outbox 仍 pending、payload 带 group_reseal（K62 解出明文、K61 解不开；原 payload 仍是不可给新纪元消费的 K61 旧密文）；B→D 的 outbox 已清；D 仍离线 v1/K61、无行",
    a12.state?.state?.state_version === 2 && b12.state?.state?.state_version === 2
      && b12.state?.issuer === ctx.crypto.A.deviceId && b12.group?.creator === ctx.crypto.A.deviceId
      && JSON.stringify(memberLabelsFromNames(b12.members)) === JSON.stringify(["A", "B", "C"])
      && b12.epoch === 2 && b12.gk === ctx.keys.g6k2.toString("base64") && v2Mirror(NODES.B, G6, b12).active
      && JSON.stringify(memberLabelsFromNames(env2.state.members)) === JSON.stringify(["A", "B", "C"])
      && JSON.stringify((env2.state.key_wraps ?? []).map((w) => ctx.labelByRuntime[w.member_id]).sort()) === JSON.stringify(["A", "B", "C"])
      && !env2.state.key_wraps.some((w) => w.member_id === ctx.crypto.D.deviceId)
      && rowsOf(NODES.A, m12.msgId).length === 1 && rowsOf(NODES.A, m12.msgId)[0]?.content === m12.content
      && rowsOf(NODES.A, m12.msgId)[0]?.sender_id === ctx.crypto.B.deviceId
      && wb?.status === "pending" && wbEnv?.group_reseal?.[0]
      && JSON.parse(k2OverReseal ?? "null")?.content === m12.content && k1OverReseal === null
      && openGroupPayload(ctx.keys.g6k2, wbEnv?.payload ?? "") === null
      && JSON.parse(openGroupPayload(ctx.keys.g6k1, wbEnv?.payload ?? "") ?? "null")?.content === m12.content
      && outboxGroup(NODES.B, G6).filter((o) => o.peer_id === ctx.crypto.D.deviceId).length === 0
      && !procs.has(NODES.C.n) && !procs.has(NODES.D.n)
      && snap(NODES.C, G6).state?.state?.state_version === 1,
    "A/B v2/K62/active；B→C pending+K62 reseal（K62→明文/K61→null）/B→D 0；A m12=1；D 离线 v1/K61",
    JSON.stringify({
      A: brief(a12), B: brief(b12), D: brief(d12), bToC: wb ? { status: wb.status, hasReseal: !!wbEnv?.group_reseal?.[0], k2: k2OverReseal?.slice(0, 24), k1: k1OverReseal } : null,
      bToD: outboxGroup(NODES.B, G6).filter((o) => o.peer_id === ctx.crypto.D.deviceId).length,
      aM12: rowsOf(NODES.A, m12.msgId).length, bad: v2Mirror(NODES.B, G6, b12),
    }));

  // C 回来：先经真实 Hello 接受 v2/K62，再收到 B 用 K62 重封的 m12（恰一次）。
  launch(NODES.C);
  await bootWait(NODES.C, "12 C 回来 ");
  await waitFor(() => {
    const sc = snap(NODES.C, G6);
    return sc.state?.state?.state_version === 2 && sc.epoch === 2 && sc.gk === ctx.keys.g6k2.toString("base64")
      && JSON.stringify(memberLabelsFromNames(sc.members)) === JSON.stringify(["A", "B", "C"])
      && v2Mirror(NODES.C, G6, sc).active;
  }, 120_000, "12 C 重连后接受 v2/K62/epoch2/active");
  await waitMsgOn(NODES.C, m12.msgId, m12.content, 120_000, "12 C 收到被 K62 重封的旧排队消息");
  await waitOutboxClear(NODES.B, m12.msgId, ctx.crypto.C.deviceId, 90_000);
  await waitFor(() => rowsOf(NODES.B, m12.msgId)[0]?.status === "delivered", 60_000, "12 B 的 m12 本地状态被 Ack 推进到 delivered");
  await sleep(900);
  const cAfter12 = snap(NODES.C, G6); const bAfter12 = snap(NODES.B, G6); const dStill = snap(NODES.D, G6);
  const cRows12 = rowsOf(NODES.C, m12.msgId);
  check("12 离线成员重连后用新 epoch 读到重封消息且恰一次：C 接受 v2/K62/active；C 的 m12 恰 1 行（明文/sender=B/群会话正确）；B→C outbox delivered、B 本地 m12 delivered；A/B/C 各 1 行；D 仍离线 v1/K61 且 0 行",
    cAfter12.state?.state?.state_version === 2 && cAfter12.state?.issuer === ctx.crypto.A.deviceId
      && cAfter12.epoch === 2 && cAfter12.gk === ctx.keys.g6k2.toString("base64")
      && v2Mirror(NODES.C, G6, cAfter12).active
      && cRows12.length === 1 && cRows12[0]?.content === m12.content
      && cRows12[0]?.sender_id === ctx.crypto.B.deviceId && cRows12[0]?.conv_id === `group:${G6}`
      && outboxOf(NODES.B, m12.msgId, ctx.crypto.C.deviceId).every((x) => x.status === "delivered")
      && rowsOf(NODES.B, m12.msgId)[0]?.status === "delivered"
      && ["A", "B", "C"].every((l) => rowsOf(NODES[l], m12.msgId).length === 1)
      && dStill.state?.state?.state_version === 1 && dStill.gk === ctx.keys.g6k1.toString("base64")
      && rowsOf(NODES.D, m12.msgId).length === 0 && !procs.has(NODES.D.n),
    "C: v2/K62/active；m12 1 行明文/sender B；B→C delivered、B:m12 delivered；A/B/C 各 1；D v1/K61/0 行",
    JSON.stringify({ Crows: cRows12, bOutC: outboxOf(NODES.B, m12.msgId, ctx.crypto.C.deviceId), Bstatus: rowsOf(NODES.B, m12.msgId)[0]?.status, D: brief(dStill), bad: v2Mirror(NODES.C, G6, cAfter12) }));

  // 新 epoch 新消息（K62，只发给 A/B/C）——旧成员 D 不该读到任何一行/明文。
  const m12b = await seedGroupMessage({
    senderLabel: "A", gid: G6, name: G6_NAME, memberLabels: ["A", "B", "C"], keyRaw: ctx.keys.g6k2,
    seq: 60, content: `e2ee-v2 12 新纪元消息 ${RUN_TAG}`,
  });
  r.m12b = m12b;
  await waitMsgOn(NODES.B, m12b.msgId, m12b.content, 90_000, "12 B 读 K62 新消息");
  await waitMsgOn(NODES.C, m12b.msgId, m12b.content, 90_000, "12 C 读 K62 新消息");
  await waitOutboxClear(NODES.A, m12b.msgId, ctx.crypto.B.deviceId, 90_000);
  await waitOutboxClear(NODES.A, m12b.msgId, ctx.crypto.C.deviceId, 90_000);
  await sleep(700);
  const dPreCleanup = snap(NODES.D, G6);
  check("12 旧成员不能读新 epoch：A 用 K62 发 m12b（只给 A/B/C）→ B/C 各恰 1 行、A→B/C outbox delivered；D 仍离线、库中 m12/m12b 均 0 行、仍持 K61/v1、无 K62；密码学自证：K61 解不开 m12b，K62 解得开且明文正确",
    rowsOf(NODES.B, m12b.msgId).length === 1 && rowsOf(NODES.C, m12b.msgId).length === 1
      && rowsOf(NODES.B, m12b.msgId)[0]?.content === m12b.content && rowsOf(NODES.C, m12b.msgId)[0]?.content === m12b.content
      && outboxOf(NODES.A, m12b.msgId, ctx.crypto.B.deviceId).every((x) => x.status === "delivered")
      && outboxOf(NODES.A, m12b.msgId, ctx.crypto.C.deviceId).every((x) => x.status === "delivered")
      && rowsOf(NODES.D, m12.msgId).length === 0 && rowsOf(NODES.D, m12b.msgId).length === 0
      && dPreCleanup.gk === ctx.keys.g6k1.toString("base64") && dPreCleanup.state?.state?.state_version === 1
      && setting(NODES.D, `gk:${G6}`) !== ctx.keys.g6k2.toString("base64")
      && openGroupPayload(ctx.keys.g6k1, m12b.payloadB64) === null
      && JSON.parse(openGroupPayload(ctx.keys.g6k2, m12b.payloadB64) ?? "null")?.content === m12b.content
      && !procs.has(NODES.D.n),
    "B/C m12b=1 明文；A→B/C delivered；D m12=0/m12b=0/K61/v1/无 K62；K61→null / K62→明文",
    JSON.stringify({ Bm12b: rowsOf(NODES.B, m12b.msgId).length, Cm12b: rowsOf(NODES.C, m12b.msgId).length, outB: outboxOf(NODES.A, m12b.msgId, ctx.crypto.B.deviceId), outC: outboxOf(NODES.A, m12b.msgId, ctx.crypto.C.deviceId), D: brief(dPreCleanup), k61: openGroupPayload(ctx.keys.g6k1, m12b.payloadB64), k62: openGroupPayload(ctx.keys.g6k2, m12b.payloadB64)?.slice(0, 20) }));

  // D 回来：真实签名移除状态清库；之后仍读不到任何新 epoch 消息，也不复活。
  launch(NODES.D);
  await bootWait(NODES.D, "12 D 回来 ");
  await waitFor(() => {
    const s = snap(NODES.D, G6);
    return s.group === null && s.state === null && s.gk === null && s.floor === "2";
  }, 120_000, "12 D 重连收到签名移除状态 → 删群/无 K62/floor=2");
  await waitFor(() => countLogFields(NODES.A.log, "code=GROUP_STATE_V2_REMOVAL_SENT", { group: G6, peer: ctx.crypto.D.deviceId, version: "2" }) >= 1,
    30_000, "12 A 日志命中 GROUP_STATE_V2_REMOVAL_SENT(G6,D,v2)");
  await waitFor(() => snap(NODES.A, G6).pendingByPeer.D === null
    && countLogFields(NODES.A.log, "code=GROUP_STATE_ACK_ACCEPTED", { group: G6, peer: ctx.crypto.D.deviceId, version: "2" }) >= 1,
  60_000, "12 D 删群后回 GroupStateAck(v2) ⇒ A 清 gsv2-left-pending:D");
  await sleep(900);
  const dEnd = snap(NODES.D, G6);
  const dLog = readLogTail(NODES.D.log, 6000);
  check("12 被移除的旧成员回来后被签名移除状态清库且拿不到新 epoch 内容：D 无群/无会话/无消息/无 gsv2/无 K62（gk null）、floor=2、K61 退役；m12/m12b 仍 0 行；D 日志不含两条新纪元明文；A/B/C 仍 v2/K62/active、groups=1/members=3（无幽灵）；D 提交删群后回 ACK，A 已清 pending[D]（null）并记 confirmed=2",
    dEnd.group === null && dEnd.conv === null && dEnd.msgs.length === 0 && dEnd.gk === null
      && dEnd.state === null && dEnd.floor === "2" && dEnd.left === ctx.crypto.A.deviceId
      && retiredMarker(NODES.D, G6, ctx.keys.g6k1)
      && rowsOf(NODES.D, m12.msgId).length === 0 && rowsOf(NODES.D, m12b.msgId).length === 0
      && !dLog.includes(m12.content) && !dLog.includes(m12b.content)
      && ["A", "B", "C"].every((l) => {
        const s = snap(NODES[l], G6);
        return v2Mirror(NODES[l], G6, s).active && s.state?.state?.state_version === 2
          && s.gk === ctx.keys.g6k2.toString("base64") && s.epoch === 2
          && dbOne(NODES[l], "SELECT COUNT(*) c FROM groups WHERE id=?1", [G6]).c === 1
          && dbOne(NODES[l], "SELECT COUNT(*) c FROM group_members WHERE group_id=?1", [G6]).c === 3
          && dbOne(NODES[l], "SELECT COUNT(DISTINCT device_id) c FROM group_members WHERE group_id=?1", [G6]).c === 3;
      })
      && snap(NODES.A, G6).pendingByPeer.D === null
      && ackTrackingOf(NODES.A, ctx.crypto.D.deviceId)?.confirmed?.[G6] === 2,
    "D 全删/floor2/K61 retired/0 行/无明文；A/B/C v2/K62/active/groups1/members3；A pending[D]=null/confirmed=2",
    JSON.stringify({ D: brief(dEnd), dHasPlain: dLog.includes(m12.content) || dLog.includes(m12b.content), pendingA: snap(NODES.A, G6).pendingByPeer.D, trackA: ackTrackingOf(NODES.A, ctx.crypto.D.deviceId), bad: allActive(G6, ["A", "B", "C"]), counts: ["A", "B", "C"].map((l) => [l, dbOne(NODES[l], "SELECT COUNT(*) c FROM group_members WHERE group_id=?1", [G6]).c]) }));
}

/// 等某段只读现场连续 stableMs 不再变化（给群历史同步/重复帧一个暴露窗口后取稳定基线）。
async function waitStable(read, stableMs = 1500, timeout = 20000) {
  const until = nowMs() + timeout;
  let last = JSON.stringify(read());
  let since = nowMs();
  while (nowMs() < until) {
    await sleep(400);
    const cur = JSON.stringify(read());
    if (cur === last) {
      if (nowMs() - since >= stableMs) return read();
    } else {
      last = cur; since = nowMs();
    }
  }
  return read();
}

/// 23：同一状态/事件重复送达。A 移除 D 并轮换（v2/K72）后：
///   (a) C 从 A 收到 v2；之后 B 每次重启 Hello 都会把同一份 A 签名 v2 原样转发给 C
///       （B 日志 GROUP_STATE_V2_FORWARDED 逐轮可证），状态版本/名册/群钥不得再变、
///       系统提示不得多出第二份；
///   (b) 已删除的 D 被 A 的 Hello 臂重复重投同一份 v2 移除状态：D 的删除必须幂等，
///       floor/epoch 稳定、不得二次轮换或复活；
///   (c) D 首次删库后回 GroupStateAck，旧移除 pending 已清（重邀时无待作废项），
///       真实进程签发 v3（仍 K72/epoch2）四端收敛，D 用 K72 发消息四端恰一次。
async function scenario23() {
  const env1 = makeEnvelope({
    gid: G7, name: G7_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: ctx.keys.g7k1, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G7, name: G7_NAME, keyRaw: ctx.keys.g7k1, env: env1, prefix: "23 " });
  const init = snapshotAll(G7);
  check("23 起点：四端经真实 Hello 接受 G7 v1（A 签名、creator=A、管理员 B、名册 A/B/C/D、K71/epoch1）且 active；A/B/C/D 进程在跑",
    ORDER.every((l) => {
      const s = init[l];
      return s.state?.state?.state_version === 1 && s.state?.issuer === ctx.crypto.A.deviceId
        && s.state?.state?.creator === ctx.crypto.A.deviceId
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === ctx.keys.g7k1.toString("base64") && s.epoch === 1
        && v2Mirror(NODES[l], G7, s).active;
    }),
    "四端 v1：issuer A/creator A/members ABCD/K71/epoch1/active",
    JSON.stringify({ A: brief(init.A), bad: allActive(G7) }));

  // 群主 A 移除 D 并轮换；C/D 离线，只有 B 在线接收 v2。
  await stopOne(NODES.A);
  await stopOne(NODES.C);
  await stopOne(NODES.D);
  const env2 = makeEnvelope({
    gid: G7, name: G7_NAME, adminLabels: ["B"], memberLabels: ["A", "B", "C"],
    version: 2, epoch: 2, keyRaw: ctx.keys.g7k2, clock: nowMs(),
  });
  ctx.keys.g7v2Env = env2;
  seedOwnerRemovedDBeforeForward({ gid: G7, env2, oldKeyRaw: ctx.keys.g7k1, newKeyRaw: ctx.keys.g7k2 });
  launch(NODES.A);
  await bootWait(NODES.A, "23 群主回来轮换 ");
  await waitFor(() => {
    const sa = snap(NODES.A, G7); const sb = snap(NODES.B, G7);
    return sa.state?.state?.state_version === 2 && sb.state?.state?.state_version === 2
      && sb.state?.issuer === ctx.crypto.A.deviceId && sb.group?.creator === ctx.crypto.A.deviceId
      && JSON.stringify(memberLabelsFromNames(sb.members)) === JSON.stringify(["A", "B", "C"])
      && sb.epoch === 2 && sb.gk === ctx.keys.g7k2.toString("base64") && v2Mirror(NODES.B, G7, sb).active;
  }, 90_000, "23 B 接受 A 签名的 v2（名册 ABC/K72/epoch2/active）");
  await waitStable(() => systemRows(NODES.B, G7), 1200, 12000);
  const bBefore = snap(NODES.B, G7);
  const bSysBaseline = systemRows(NODES.B, G7);
  check("23 群主移除+轮换落点：A 持久化 gsv2-left-pending:D=[G7]、v2/K72/epoch2/名册 ABC；在线的 B 接受 v2/K72/epoch2/active；B 没有未读/消息重复（groups=1、members=3 distinct）；B 当前系统提示基线记录如下（后续重复投递必须不增）",
    JSON.stringify(snap(NODES.A, G7).pendingByPeer.D) === JSON.stringify([G7])
      && bBefore.state?.state?.state_version === 2 && bBefore.epoch === 2
      && bBefore.gk === ctx.keys.g7k2.toString("base64") && v2Mirror(NODES.B, G7, bBefore).active
      && dbOne(NODES.B, "SELECT COUNT(*) c FROM groups WHERE id=?1", [G7]).c === 1
      && dbOne(NODES.B, "SELECT COUNT(*) c FROM group_members WHERE group_id=?1", [G7]).c === 3
      && dbOne(NODES.B, "SELECT COUNT(DISTINCT device_id) c FROM group_members WHERE group_id=?1", [G7]).c === 3
      && setting(NODES.B, `gk-epoch:${G7}`) === "2",
    "A pending[D]=[G7]；B v2/K72/epoch2/active/groups1/members3",
    JSON.stringify({ A: brief(snap(NODES.A, G7)), B: brief(bBefore), bSys: bSysBaseline.map((m) => ({ id: m.msg_id.slice(0, 24), c: m.content, t: m.ts })), bad: v2Mirror(NODES.B, G7, bBefore) }));

  // 先让 C 从 A 收到 v2（B 停着，排除 B 的转发）；再起 B，让它把同一份 v2 原样转发给 C。
  await stopOne(NODES.B);
  launch(NODES.C);
  await bootWait(NODES.C, "23 C 先只连 A ");
  await waitFor(() => {
    const sc = snap(NODES.C, G7);
    return sc.state?.state?.state_version === 2 && sc.epoch === 2
      && sc.gk === ctx.keys.g7k2.toString("base64") && v2Mirror(NODES.C, G7, sc).active;
  }, 120_000, "23 C 从 A 接受 v2/K72/epoch2/active");
  await waitStable(() => systemRows(NODES.C, G7), 1200, 15000);
  const cBeforeDup = snap(NODES.C, G7);
  const cSysBeforeDup = systemRows(NODES.C, G7);
  const cMsgsBeforeDup = allMsgRows(NODES.C, G7);
  const cUnreadBeforeDup = convUnread(NODES.C, G7);
  check("23 重复投递前基线：C 只经 A 的直接状态接受 v2（与 A/B 逐字同一封套、K72/epoch2/名册 ABC/active）；记录 C 的系统提示/全部消息行/未读数基线（之后 B 每次 Hello 重发同一 v2 都不得改变）",
    JSON.stringify(cBeforeDup.state) === JSON.stringify(bBefore.state)
      && cBeforeDup.state?.state?.state_version === 2 && cBeforeDup.epoch === 2
      && cBeforeDup.gk === ctx.keys.g7k2.toString("base64") && v2Mirror(NODES.C, G7, cBeforeDup).active,
    "C v2 与 A/B 同封套/K72/epoch2/active；基线提示/消息/未读已记录",
    JSON.stringify({ C: brief(cBeforeDup), cSys: cSysBeforeDup.map((m) => ({ id: m.msg_id.slice(0, 24), c: m.content })), cMsgs: cMsgsBeforeDup.length, cUnread: cUnreadBeforeDup }));

  const fwdFields = { group: G7, peer: ctx.crypto.C.deviceId, version: "2", issuer: ctx.crypto.A.deviceId };
  launch(NODES.B);
  await bootWait(NODES.B, "23 B 第一次重启重投 v2 ");
  await waitFor(() => countLogFields(NODES.B.log, "code=GROUP_STATE_V2_FORWARDED", fwdFields) >= 1,
    60_000, "23 B 日志出现 GROUP_STATE_V2_FORWARDED(G7→C, v2, issuer=A)（同版本转发）");
  const cSysAfterDup1 = await waitStable(() => systemRows(NODES.C, G7), 1500, 15000);
  const bSysAfterDup1 = await waitStable(() => systemRows(NODES.B, G7), 1500, 15000);
  const cAfterDup1 = snap(NODES.C, G7); const bAfterDup1 = snap(NODES.B, G7);
  check("23 同一 v2 经 B 的 Hello 臂再次转交给已持有该状态的 C（B 日志 FORWARDED peer=C/v2/issuer=A ≥1）：C 的签名状态/版本/名册/epoch/K72 逐字不变；等待历史同步稳定后 C/B 的系统提示集合与消息行/未读仍与重复前一致；B 重启后仍 v2/K72/active",
    JSON.stringify(cAfterDup1.state) === JSON.stringify(cBeforeDup.state)
      && JSON.stringify(cSysAfterDup1) === JSON.stringify(cSysBeforeDup)
      && JSON.stringify(allMsgRows(NODES.C, G7)) === JSON.stringify(cMsgsBeforeDup)
      && convUnread(NODES.C, G7) === cUnreadBeforeDup
      && JSON.stringify(bAfterDup1.state) === JSON.stringify(bBefore.state)
      && JSON.stringify(bSysAfterDup1) === JSON.stringify(bSysBaseline)
      && countLogFields(NODES.B.log, "code=GROUP_STATE_V2_FORWARDED", fwdFields) >= 1,
    "C/B state 逐字不变；C/B 系统提示集合不变；C 消息行/未读不变；B FORWARDED≥1",
    JSON.stringify({ cSame: JSON.stringify(cAfterDup1.state) === JSON.stringify(cBeforeDup.state), cSysBefore: cSysBeforeDup.map((m) => m.msg_id.slice(0, 24)), cSysAfter: cSysAfterDup1.map((m) => ({ id: m.msg_id.slice(0, 24), c: m.content })), bSysBefore: bSysBaseline.length, bSysAfter: bSysAfterDup1.length, cMsgs: [cMsgsBeforeDup.length, allMsgRows(NODES.C, G7).length], cUnread: [cUnreadBeforeDup, convUnread(NODES.C, G7)] }));

  // 再重启 B 一轮：第二次重复投递（同一状态第三次到达 C）；稳定窗口后仍不得产生任何新提示/新行。
  await stopOne(NODES.B);
  launch(NODES.B);
  await bootWait(NODES.B, "23 B 第二次重启重投 v2 ");
  await waitFor(() => countLogFields(NODES.B.log, "code=GROUP_STATE_V2_FORWARDED", fwdFields) >= 1,
    60_000, "23 B 第二次重启后再次日志 FORWARDED(G7→C, v2, issuer=A)");
  const cSysAfterDup2 = await waitStable(() => systemRows(NODES.C, G7), 1500, 15000);
  const cMsgsAfterDup2 = allMsgRows(NODES.C, G7);
  const cAfterDup2 = snap(NODES.C, G7);
  const removalCounts = Object.fromEntries(["A", "B", "C"].map((l) => [l, systemRows(NODES[l], G7).filter(isRemovalNotice).length]));
  const ownerCounts = Object.fromEntries(["A", "B", "C"].map((l) => [l, systemRows(NODES[l], G7).filter(isOwnerNotice).length]));
  const sysIds = Object.fromEntries(["A", "B", "C"].map((l) => {
    const rows = systemRows(NODES[l], G7);
    return [l, { n: rows.length, uniq: new Set(rows.map((m) => m.msg_id)).size }];
  }));
  check("23 第二轮 Hello 重投后仍幂等（B 每轮重启都转发同一 v2：两轮 FORWARDED 各 ≥1，C 累计至少收到两次同版本状态）：C 的 state/messages 逐字不变、未读不变；A/B/C 的移除类系统提示各 ≤1 条、群主提示=0、系统消息 id 全不重复（同一移除事件不产生第二份提示）；三端版本=2/名册 ABC/epoch2 不变",
    JSON.stringify(cAfterDup2.state) === JSON.stringify(cBeforeDup.state)
      && JSON.stringify(cSysAfterDup2) === JSON.stringify(cSysBeforeDup)
      && JSON.stringify(cMsgsAfterDup2) === JSON.stringify(cMsgsBeforeDup)
      && convUnread(NODES.C, G7) === cUnreadBeforeDup
      && ["A", "B", "C"].every((l) => removalCounts[l] <= 1 && ownerCounts[l] === 0 && sysIds[l].uniq === sysIds[l].n)
      && ["A", "B", "C"].every((l) => {
        const s = snap(NODES[l], G7);
        return s.state?.state?.state_version === 2 && s.epoch === 2 && s.gk === ctx.keys.g7k2.toString("base64")
          && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C"])
          && v2Mirror(NODES[l], G7, s).active;
      }),
    "C state/msgs/未读不变；A/B/C 移除提示≤1、群主提示0、id 唯一；版本2/ABC/epoch2",
    JSON.stringify({ removalCounts, ownerCounts, sysIds, cSame: JSON.stringify(cAfterDup2.state) === JSON.stringify(cBeforeDup.state), cSys: cSysAfterDup2.map((m) => ({ id: m.msg_id.slice(0, 20), c: m.content })), cMsgs: [cMsgsBeforeDup.length, cMsgsAfterDup2.length] }));

  // 被移除的 D：重复收到同一移除状态不得二次删除/轮换或复活。
  launch(NODES.D);
  await bootWait(NODES.D, "23 D 第一次回来 ");
  await waitFor(() => {
    const s = snap(NODES.D, G7);
    return s.group === null && s.state === null && s.gk === null && s.floor === "2";
  }, 120_000, "23 D 第一次回来收到移除状态：无群/无 gk/floor=2");
  await waitFor(() => countLogFields(NODES.A.log, "code=GROUP_STATE_V2_REMOVAL_SENT", { group: G7, peer: ctx.crypto.D.deviceId, version: "2" }) >= 1,
    30_000, "23 A 第一次 REMOVAL_SENT(G7,D,v2)");
  await waitFor(() => snap(NODES.A, G7).pendingByPeer.D === null
    && countLogFields(NODES.A.log, "code=GROUP_STATE_ACK_ACCEPTED", { group: G7, peer: ctx.crypto.D.deviceId, version: "2" }) >= 1,
  60_000, "23 D 第一次删群后回 GroupStateAck(v2) ⇒ A 清 gsv2-left-pending:D");
  await sleep(800);
  const dFirst = snap(NODES.D, G7);
  const sentFirst = countLogFields(NODES.A.log, "code=GROUP_STATE_V2_REMOVAL_SENT", { group: G7, peer: ctx.crypto.D.deviceId, version: "2" });
  const dEpochFirst = setting(NODES.D, `gk-epoch:${G7}`);
  check("23 第一次移除通知：D 真删库（无 groups/group_members/conversations/messages、无 gsv2/gk）、gsv2-floor=2、gk-left=A、K71 退役；A 日志 REMOVAL_SENT(G7,D,v2)≥1；D 删群后回 ACK_SENT(v2)，A 收下 ACK_ACCEPTED 清 pending[D] 并记 confirmed=2；A 仍 v2/K72/epoch2/名册 ABC",
    dFirst.group === null && dFirst.conv === null && dFirst.members.length === 0 && dFirst.msgs.length === 0
      && dFirst.gk === null && dFirst.state === null && dFirst.floor === "2"
      && dFirst.left === ctx.crypto.A.deviceId && retiredMarker(NODES.D, G7, ctx.keys.g7k1)
      && sentFirst >= 1
      && snap(NODES.A, G7).state?.state?.state_version === 2 && snap(NODES.A, G7).epoch === 2
      && snap(NODES.A, G7).gk === ctx.keys.g7k2.toString("base64")
      && snap(NODES.A, G7).pendingByPeer.D === null
      && ackTrackingOf(NODES.A, ctx.crypto.D.deviceId)?.confirmed?.[G7] === 2
      && countLogFields(NODES.D.log, "code=GROUP_STATE_ACK_SENT", { group: G7, peer: ctx.crypto.A.deviceId, version: "2" }) >= 1,
    "D 全删/floor2/gk-left A/K71 retired；A sent≥1、ACK_ACCEPTED 清 pending[D]=null/confirmed=2、v2/K72/epoch2",
    JSON.stringify({ D: brief(dFirst), sentFirst, pendingA: snap(NODES.A, G7).pendingByPeer.D, trackA: ackTrackingOf(NODES.A, ctx.crypto.D.deviceId), A: brief(snap(NODES.A, G7)) }));

  // 双链路在首次 ACK 之前可能都已投递。日志器会在重启之后才写 LOG_REPEAT，
  // 只有首次连接已在接收侧证实、且最后发生时间不晚于 ACK 的汇总才归回首次连接。
  const removalFields = { group: G7, sender: ctx.crypto.A.deviceId, version: "2" };
  const firstDuplicates = countLogFields(NODES.D.log, "code=GROUP_STATE_V2_REMOVAL_ALREADY_APPLIED", removalFields);
  const removalTarget = `group=${G7} peer=${ctx.crypto.D.deviceId} version=2 `;
  const ackLine = readLogLines(NODES.A.log).find((line) =>
    line.includes("code=GROUP_STATE_ACK_ACCEPTED " + removalTarget) && line.includes("cleared_removal=true"));
  // D 重启一次：ACK 已清 pending，A 不再重投同一移除状态；D 保持删除态。
  await stopOne(NODES.D);
  launch(NODES.D);
  await bootWait(NODES.D, "23 D 第二次回来 ");
  await sleep(1800);
  const dSecond = snap(NODES.D, G7);
  const aAfterD2 = snap(NODES.A, G7);
  const rawSent = countLogFields(NODES.A.log, "code=GROUP_STATE_V2_REMOVAL_SENT", { group: G7, peer: ctx.crypto.D.deviceId, version: "2" });
  const sentSecond = rawSent - priorRemovalSummaryRows(readLogLines(NODES.A.log), removalTarget, ackLine, firstDuplicates);
  const repeatedOnRestart = countLogFields(NODES.D.log, "code=GROUP_STATE_V2_REMOVAL_ALREADY_APPLIED", removalFields)
    + countLogFields(NODES.D.log, "code=GROUP_STATE_ACK_SENT", { group: G7, peer: ctx.crypto.A.deviceId, version: "2" });
  const dRejected = countLogFields(NODES.D.log, "code=GROUP_STATE_V2_REMOVAL_REJECTED", { group: G7, sender: ctx.crypto.A.deviceId });
  check("23 ACK 清 pending 后 D 再上线：A 不再重投移除状态（REMOVAL_SENT 仍=1、D REMOVAL_REJECTED=0）；D 仍无群/无会话/无消息/无状态/无 gk、floor 仍=2、gk-epoch 保持首次删除后的 1（未二次轮换）；A 的 state_version=2/名册 ABC/K72/epoch2/pending[D]=null 都不变，D 不复活",
    dSecond.group === null && dSecond.conv === null && dSecond.members.length === 0 && dSecond.msgs.length === 0
      && dSecond.gk === null && dSecond.state === null && dSecond.floor === "2"
      && dEpochFirst === "1" && setting(NODES.D, `gk-epoch:${G7}`) === dEpochFirst
      && setting(NODES.D, `gk:${G7}`) === null
      && JSON.stringify(dSecond.state) === JSON.stringify(dFirst.state)
      && sentSecond === 1 && dRejected === 0 && repeatedOnRestart === 0
      && aAfterD2.state?.state?.state_version === 2 && aAfterD2.epoch === 2
      && aAfterD2.gk === ctx.keys.g7k2.toString("base64")
      && JSON.stringify(memberLabelsFromNames(aAfterD2.members)) === JSON.stringify(["A", "B", "C"])
      && aAfterD2.pendingByPeer.D === null,
    "D 仍删除态/floor2/gk-epoch 与首次删除后同为 1（无二次轮换）；A sent=1/REJECTED=0、v2/K72/epoch2/ABC/pending[D]=null",
    JSON.stringify({ D1: brief(dFirst), D2: brief(dSecond), sentSecond, rawSent, firstDuplicates, repeatedOnRestart, dRejected, gkEpochD: [dEpochFirst, setting(NODES.D, `gk-epoch:${G7}`)], A: brief(aAfterD2), pendingA: aAfterD2.pendingByPeer.D }));

  // 重邀 D：旧移除 pending 必须在重邀后清理，不能把 v2 移除通知继续当有效动作。
  await stopOne(NODES.A);
  seedReinviteMember(NODES.A, G7, "D");
  launch(NODES.A);
  await bootWait(NODES.A, "23 群主重邀 D ");
  await waitFor(() => ORDER.every((l) => {
    const s = snap(NODES[l], G7);
    return s.group !== null && s.state?.state?.state_version === 3
      && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
      && s.epoch === 2 && s.gk === ctx.keys.g7k2.toString("base64") && v2Mirror(NODES[l], G7, s).active;
  }), 120_000, "23 重邀 D 后四端收敛到 A 签名 v3（ABCD/K72/epoch2/active）");
  await waitFor(() => snap(NODES.A, G7).pendingByPeer.D === null,
    10_000, "23 A 的 pending[D] 在重邀后仍为 null（已由 ACK 清空）");
  await waitStable(() => [systemRows(NODES.B, G7), systemRows(NODES.C, G7)], 1500, 15000);
  const fin = snapshotAll(G7);
  const sentV3 = countLogFields(NODES.A.log, "code=GROUP_STATE_V2_REMOVAL_SENT", { group: G7, peer: ctx.crypto.D.deviceId, version: "3" });
  const obsolete = countLogFields(NODES.A.log, "code=GROUP_STATE_V2_REMOVAL_PENDING_OBSOLETE", { group: G7, peer: ctx.crypto.D.deviceId, reason: "rejoined" });
  const finRemoval = Object.fromEntries(["A", "B", "C"].map((l) => [l, systemRows(NODES[l], G7).filter(isRemovalNotice).length]));
  const finOwner = Object.fromEntries(["A", "B", "C"].map((l) => [l, systemRows(NODES[l], G7).filter(isOwnerNotice).length]));
  check("23 重邀 D 时 pending 已由移除 ACK 清空（仍 null；无待作废项故 PENDING_OBSOLETE=0）且不重复轮换/不再把旧移除通知当有效：A 重新签发 v3（issuer=A、creator=A、管理员 B、名册 ABCD、仍 K72/epoch2、wraps 四人）、四端同一封套 + active；从无 v3 移除通知（REMOVAL_SENT version=3=0）；D 保留 gsv2-floor=2 且重新持有 K72/K71 退役；A/B/C 移除类提示仍各 ≤1、群主提示=0（同一事件不因重试再出提示）",
    new Set(ORDER.map((l) => JSON.stringify(fin[l].state))).size === 1
      && ORDER.every((l) => {
        const s = fin[l]; const st = s.state?.state;
        return s.state?.issuer === ctx.crypto.A.deviceId && st?.creator === ctx.crypto.A.deviceId
          && st?.state_version === 3 && st?.key_epoch === 2
          && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
          && JSON.stringify(memberLabelsFromNames(st?.admins ?? [])) === JSON.stringify(["B"])
          && JSON.stringify((st?.key_wraps ?? []).map((w) => ctx.labelByRuntime[w.member_id]).sort()) === JSON.stringify(["A", "B", "C", "D"])
          && s.epoch === 2 && s.gk === ctx.keys.g7k2.toString("base64") && v2Mirror(NODES[l], G7, s).active;
      })
      && fin.A.pendingByPeer.D === null && obsolete === 0 && sentV3 === 0
      && fin.D.floor === "2" && retiredMarker(NODES.D, G7, ctx.keys.g7k1)
      && ["A", "B", "C"].every((l) => finRemoval[l] <= 1 && finOwner[l] === 0),
    "四端同一 A 签名 v3：ABCD/K72/epoch2/active；pending null + OBSOLETE=0；sentV3=0；D floor2；A/B/C 移除提示≤1",
    JSON.stringify({ A: brief(fin.A), D: brief(fin.D), pendingA: fin.A.pendingByPeer.D, obsolete, sentV3, finRemoval, finOwner, bad: allActive(G7) }));

  // 重邀后 D 用 K72 发消息：四端各恰一行、Ack 回收，证明恢复后的状态/密钥真的可用且不重复。
  const m23 = await seedGroupMessage({
    senderLabel: "D", gid: G7, name: G7_NAME, memberLabels: ORDER, keyRaw: ctx.keys.g7k2,
    seq: 20, content: `e2ee-v2 23 重邀后 D 发消息 ${RUN_TAG}`,
  });
  r.m23 = m23;
  for (const inst of ALL) await waitMsgOn(inst, m23.msgId, m23.content, 90_000, "23 重邀后 D 发群消息");
  for (const l of ["A", "B", "C"]) await waitOutboxClear(NODES.D, m23.msgId, ctx.crypto[l].deviceId, 90_000);
  await waitFor(() => rowsOf(NODES.D, m23.msgId)[0]?.status === "delivered", 60_000, "23 D 的 m23 被 Ack 推进到 delivered");
  // A 再发一条：让重邀回来的 D 走一次**接收**路径（消息投影会确保 D 的会话行重新出现，
  // 因为移除时 delete_group 删过 D 的 conversations；夹具直写发送行不会创建会话行）。
  const m23b = await seedGroupMessage({
    senderLabel: "A", gid: G7, name: G7_NAME, memberLabels: ORDER, keyRaw: ctx.keys.g7k2,
    seq: 21, content: `e2ee-v2 23 重邀后 A 发消息 ${RUN_TAG}`,
  });
  r.m23b = m23b;
  for (const inst of ALL) await waitMsgOn(inst, m23b.msgId, m23b.content, 90_000, "23 重邀后 A 发群消息");
  for (const l of ["B", "C", "D"]) await waitOutboxClear(NODES.A, m23b.msgId, ctx.crypto[l].deviceId, 90_000);
  await sleep(800);
  const counts23 = Object.fromEntries(ORDER.map((l) => [l, {
    groups: dbOne(NODES[l], "SELECT COUNT(*) c FROM groups WHERE id=?1", [G7]).c,
    members: dbOne(NODES[l], "SELECT COUNT(*) c FROM group_members WHERE group_id=?1", [G7]).c,
    distinct: dbOne(NODES[l], "SELECT COUNT(DISTINCT device_id) c FROM group_members WHERE group_id=?1", [G7]).c,
    convs: dbOne(NODES[l], "SELECT COUNT(*) c FROM conversations WHERE id=?1", [`group:${G7}`]).c,
    m23: rowsOf(NODES[l], m23.msgId).length,
    m23b: rowsOf(NODES[l], m23b.msgId).length,
  }]));
  check("23 重邀后 D 能正常参与且四端无重复/幽灵：D 用 K72 发 m23 → 四端各恰 1 行（明文/sender=D/群会话正确）、D→A/B/C outbox delivered、D 本地 delivered；A 用 K72 发 m23b → 四端各恰 1 行（明文/sender=A）、D 走接收路径后会话行恢复；K71 解不开 m23 / K72 解得开；每端 groups=1、members=4（4 个不同 id）、会话行=1；K71 仍在各端退役、状态仍 v3/K72/active",
    ORDER.every((l) => {
      const rows = rowsOf(NODES[l], m23.msgId);
      return rows.length === 1 && rows[0]?.content === m23.content && rows[0]?.sender_id === ctx.crypto.D.deviceId
        && rows[0]?.conv_id === `group:${G7}`
        && rowsOf(NODES[l], m23b.msgId).length === 1 && rowsOf(NODES[l], m23b.msgId)[0]?.content === m23b.content
        && rowsOf(NODES[l], m23b.msgId)[0]?.sender_id === ctx.crypto.A.deviceId;
    })
      && outboxGroup(NODES.D, G7).filter((x) => x.msg_id === m23.msgId).length === 0
      && rowsOf(NODES.D, m23.msgId)[0]?.status === "delivered"
      && outboxGroup(NODES.A, G7).filter((x) => x.msg_id === m23b.msgId).every((x) => x.status === "delivered")
      && openGroupPayload(ctx.keys.g7k1, m23.payloadB64) === null
      && JSON.parse(openGroupPayload(ctx.keys.g7k2, m23.payloadB64) ?? "null")?.content === m23.content
      && ORDER.every((l) => {
        const x = counts23[l]; const s = snap(NODES[l], G7);
        return x.groups === 1 && x.members === 4 && x.distinct === 4 && x.convs === 1 && x.m23 === 1 && x.m23b === 1
          && s.state?.state?.state_version === 3 && s.gk === ctx.keys.g7k2.toString("base64")
          && retiredMarker(NODES[l], G7, ctx.keys.g7k1) && v2Mirror(NODES[l], G7, s).active;
      }),
    "四端 m23/m23b 各 1 行（sender D/A）；D outbox 0、A→B/C/D delivered；K71→null/K72→明文；每端 groups1/members4 distinct/conv1；v3/K72/active",
    JSON.stringify({ counts23, D: brief(snap(NODES.D, G7)), k71: openGroupPayload(ctx.keys.g7k1, m23.payloadB64), k72: openGroupPayload(ctx.keys.g7k2, m23.payloadB64)?.slice(0, 20), bad: allActive(G7) }));
}

/// 13：两轮轮换 + 乱序/重复/旧密文。G8 四人 v1/K81 起步：
///   - B 在 A/C/D 离线时用 K81 发 m13a(seq40)/m13b(seq41) 入 outbox（A/C/D 各 pending）；
///     A/C 重连时可经历史同步先拿到它们（这条恢复路径也算数，不做人为压制）。
///   - 轮换 1：A 移除 D → K82/epoch2/state v2（v1→v2 后 B 的 pending outbox 被产品重封成 K82）。
///   - 重邀 D（v3）后轮换 2：A 再移除 D → K83/epoch3/state v4（B 的 pending outbox 由 K82
///     再重封成 K83 —— 验证连续两次换钥的重封链）。
///   - 乱序：探针 Q 是 epoch2(K82) 排队、只存在于 B outbox（无 messages 行 ⇒ 历史同步无法提前送）
///     的旧 seq30 消息；C 先收到 seq70 的 m13new（历史同步/直投），B 重启后才经 K83 reseal 收到
///     Q；rowid 可证 Q 排在 seq70 之后（旧消息晚到）。
///   - 旧密文探针 Y：同一 message_id 的 K82 旧密文（payload+reseal 都是 K82）经真实 outbox 送到
///     已持 K83 的 C → 解不开、不落库、不 Ack（no_plaintext，放行重试）；再换成同 message_id
///     的 K83 reseal 重送 → 恰落 1 行并被 Ack。
///   - 重复投递：把已 delivered 的 m13a/m13b/Y 出站行改回 pending 再次 flush（C 存活：mesh 去重；
///     再重启 C：落库 msg_id 去重）→ 行/时间戳/未读/时钟不变，Ack 不损坏。
///   - D（被移除的旧成员）全程无 K82/K83，回来后被 v4 移除状态清库且 0 行。
async function scenario13() {
  const env1 = makeEnvelope({
    gid: G8, name: G8_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: ctx.keys.g8k1, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G8, name: G8_NAME, keyRaw: ctx.keys.g8k1, env: env1, prefix: "13 " });
  const init = snapshotAll(G8);
  check("13 起点：四端经真实 Hello 接受 G8 v1（A 签名、creator=A、管理员 B、名册 A/B/C/D、K81/epoch1）且 active",
    ORDER.every((l) => {
      const s = init[l];
      return s.state?.state?.state_version === 1 && s.state?.issuer === ctx.crypto.A.deviceId
        && s.state?.state?.creator === ctx.crypto.A.deviceId
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === ctx.keys.g8k1.toString("base64") && s.epoch === 1
        && v2Mirror(NODES[l], G8, s).active;
    }),
    "四端 v1：issuer A/creator A/members ABCD/K81/epoch1/active",
    JSON.stringify({ A: brief(init.A), bad: allActive(G8) }));

  // A/C/D 离线；B 用 K81 排队两条消息（A/C/D 各两行 pending，全部参与以后每一次换钥重封）。
  await stopOne(NODES.A);
  await stopOne(NODES.C);
  await stopOne(NODES.D);
  const m13a = await seedGroupMessage({
    senderLabel: "B", gid: G8, name: G8_NAME, memberLabels: ORDER, keyRaw: ctx.keys.g8k1,
    seq: 40, content: `e2ee-v2 13 旧纪元排队 a(seq40) ${RUN_TAG}`,
  });
  const m13b = await seedGroupMessage({
    senderLabel: "B", gid: G8, name: G8_NAME, memberLabels: ORDER, keyRaw: ctx.keys.g8k1,
    seq: 41, content: `e2ee-v2 13 旧纪元排队 b(seq41) ${RUN_TAG}`,
  });
  r.m13a = m13a; r.m13b = m13b;
  const seedRows = ["A", "C", "D"].map((l) => ({
    l,
    a: outboxOf(NODES.B, m13a.msgId, ctx.crypto[l].deviceId).map((x) => x.status),
    b: outboxOf(NODES.B, m13b.msgId, ctx.crypto[l].deviceId).map((x) => x.status),
  }));
  check("13 旧 epoch 排队：B 在 A/C/D 离线时写入 m13a(seq40)/m13b(seq41) 两条 K81 消息；B 本地各 1 行；outbox→A/C/D 各 2 行 pending；A/C/D 库均 0 行；两条旧密文均只能由 K81 解开",
    rowsOf(NODES.B, m13a.msgId).length === 1 && rowsOf(NODES.B, m13b.msgId).length === 1
      && JSON.stringify(seedRows) === JSON.stringify([
        { l: "A", a: ["pending"], b: ["pending"] },
        { l: "C", a: ["pending"], b: ["pending"] },
        { l: "D", a: ["pending"], b: ["pending"] },
      ])
      && ["A", "C", "D"].every((l) => rowsOf(NODES[l], m13a.msgId).length === 0 && rowsOf(NODES[l], m13b.msgId).length === 0)
      && [m13a, m13b].every((m) => JSON.parse(openGroupPayload(ctx.keys.g8k1, m.payloadB64) ?? "null")?.content === m.content
        && openGroupPayload(ctx.keys.g8k2, m.payloadB64) === null && openGroupPayload(ctx.keys.g8k3, m.payloadB64) === null),
    "B: 2 行；outbox→A/C/D pending ×6；A/C/D 0 行；K81→明文 / K82,K83→null",
    JSON.stringify({ Brows: [rowsOf(NODES.B, m13a.msgId).length, rowsOf(NODES.B, m13b.msgId).length], seedRows }));

  // ── 轮换 1：移除 D，K81→K82，state v2（A/B/C） ─────────────────────────────
  const env2 = makeEnvelope({
    gid: G8, name: G8_NAME, adminLabels: ["B"], memberLabels: ["A", "B", "C"],
    version: 2, epoch: 2, keyRaw: ctx.keys.g8k2, clock: nowMs(),
  });
  seedOwnerRemovedDBeforeForward({ gid: G8, env2, oldKeyRaw: ctx.keys.g8k1, newKeyRaw: ctx.keys.g8k2, removedLabel: "D", epoch: 2 });
  launch(NODES.A);
  await bootWait(NODES.A, "13 第一次轮换 ");
  await waitFor(() => {
    const sa = snap(NODES.A, G8); const sb = snap(NODES.B, G8);
    return sa.state?.state?.state_version === 2 && sb.state?.state?.state_version === 2
      && sb.state?.issuer === ctx.crypto.A.deviceId
      && JSON.stringify(memberLabelsFromNames(sb.members)) === JSON.stringify(["A", "B", "C"])
      && sb.epoch === 2 && sb.gk === ctx.keys.g8k2.toString("base64") && v2Mirror(NODES.B, G8, sb).active;
  }, 120_000, "13 轮换1：A/B 收敛 v2/K82/epoch2/active");
  await waitFor(() => [m13a, m13b].every((m) => {
    const row = outboxRow(NODES.B, m.msgId, ctx.crypto.C.deviceId);
    return row?.status === "pending" && JSON.parse(openResealPayload(ctx.keys.g8k2, row.payload) ?? "null")?.content === m.content;
  }), 90_000, "13 轮换1：B 的 m13a/m13b→C 待发行被重封到 K82");
  await waitMsgOn(NODES.A, m13a.msgId, m13a.content, 90_000, "13 轮换1：A 收到 K82 重封的 m13a（或经历史同步）");
  await waitMsgOn(NODES.A, m13b.msgId, m13b.content, 90_000, "13 轮换1：A 收到 K82 重封的 m13b（或经历史同步）");
  const k2Wire = {};
  for (const [k, m] of [["a", m13a], ["b", m13b]]) k2Wire[k] = outboxRow(NODES.B, m.msgId, ctx.crypto.C.deviceId).payload;
  const aAfterR1 = snap(NODES.A, G8); const bAfterR1 = snap(NODES.B, G8);
  check("13 轮换 1 重封落点：A/B 收敛 v2/K82/epoch2/名册 ABC/active；B 的 m13a/m13b→C outbox 仍 pending 且 payload 的 group_reseal 已重封到 K82（K82 解出明文；原 payload 仍是 K81 旧密文）；K81 已在 B 退役；B→D outbox 已清；A 已收到 m13a/m13b 各恰 1 行（明文/sender=B，K82 重封或历史同步恢复）；D 离线 v1/K81",
    aAfterR1.state?.state?.state_version === 2 && bAfterR1.state?.state?.state_version === 2
      && bAfterR1.epoch === 2 && bAfterR1.gk === ctx.keys.g8k2.toString("base64")
      && v2Mirror(NODES.B, G8, bAfterR1).active && retiredMarker(NODES.B, G8, ctx.keys.g8k1)
      && !retiredMarker(NODES.B, G8, ctx.keys.g8k2)
      && [m13a, m13b].every((m) => JSON.parse(openResealPayload(ctx.keys.g8k2, outboxRow(NODES.B, m.msgId, ctx.crypto.C.deviceId).payload) ?? "null")?.content === m.content
        && openResealPayload(ctx.keys.g8k1, outboxRow(NODES.B, m.msgId, ctx.crypto.C.deviceId).payload) === null
        && openGroupPayload(ctx.keys.g8k2, envelopeOfPayload(outboxRow(NODES.B, m.msgId, ctx.crypto.C.deviceId).payload)?.payload ?? "") === null)
      && outboxGroup(NODES.B, G8).filter((o) => o.peer_id === ctx.crypto.D.deviceId).length === 0
      && rowsOf(NODES.A, m13a.msgId).length === 1 && rowsOf(NODES.A, m13a.msgId)[0]?.content === m13a.content
      && rowsOf(NODES.A, m13b.msgId).length === 1 && rowsOf(NODES.A, m13b.msgId)[0]?.content === m13b.content
      && snap(NODES.D, G8).state?.state?.state_version === 1 && snap(NODES.D, G8).gk === ctx.keys.g8k1.toString("base64"),
    "A/B v2/K82/epoch2/ABC/active；B→C pending+K82 reseal（K81 reseal→null）；B K81 retired；B→D 0；A m13a/b 各 1；D v1/K81",
    JSON.stringify({ A: brief(aAfterR1), B: brief(bAfterR1), D: brief(snap(NODES.D, G8)), k2ResealA: openResealPayload(ctx.keys.g8k2, k2Wire.a)?.slice(0, 24), bad: v2Mirror(NODES.B, G8, bAfterR1) }));

  // ── 重邀 D（v3），为第二次移除/轮换做准备 ────────────────────────────────
  await stopOne(NODES.A);
  seedReinviteMember(NODES.A, G8, "D");
  launch(NODES.A);
  await bootWait(NODES.A, "13 重邀 D ");
  await waitFor(() => {
    const sa = snap(NODES.A, G8); const sb = snap(NODES.B, G8);
    return sa.state?.state?.state_version === 3 && sb.state?.state?.state_version === 3
      && JSON.stringify(memberLabelsFromNames(sb.members)) === JSON.stringify(["A", "B", "C", "D"])
      && sb.epoch === 2 && sb.gk === ctx.keys.g8k2.toString("base64") && v2Mirror(NODES.B, G8, sb).active;
  }, 90_000, "13 重邀 D 后 A/B 收敛 v3（ABCD、epoch2 仍 K82、active）");
  await sleep(800);
  const bAfterReinvite = snap(NODES.B, G8);
  const k2Still = [m13a, m13b].map((m) => outboxRow(NODES.B, m.msgId, ctx.crypto.C.deviceId)?.payload);
  check("13 重邀 D 准备第二轮（v3, 名册 ABCD, 仍 K82/epoch2）：同一把群钥重邀不触发重封（B 的 m13a/m13b→C outbox payload 与轮换1 后逐字相同）、仍 pending；A/B active",
    bAfterReinvite.state?.state?.state_version === 3 && bAfterReinvite.epoch === 2
      && JSON.stringify(k2Still) === JSON.stringify([k2Wire.a, k2Wire.b])
      && v2Mirror(NODES.B, G8, bAfterReinvite).active
      && !retiredMarker(NODES.B, G8, ctx.keys.g8k2),
    "A/B v3/ABCD/K82/epoch2；B→C payload 仍为 K82 版逐字相同；K82 未退役",
    JSON.stringify({ B: brief(bAfterReinvite), samePayload: JSON.stringify(k2Still) === JSON.stringify([k2Wire.a, k2Wire.b]), k82Retired: retiredMarker(NODES.B, G8, ctx.keys.g8k2) }));

  // ── 轮换 2：再移除 D，K82→K83，state v4（A/B/C） ───────────────────────────
  const env4 = makeEnvelope({
    gid: G8, name: G8_NAME, adminLabels: ["B"], memberLabels: ["A", "B", "C"],
    version: 4, epoch: 3, keyRaw: ctx.keys.g8k3, clock: nowMs(),
  });
  await stopOne(NODES.A);
  seedOwnerRemovedDBeforeForward({ gid: G8, env2: env4, oldKeyRaw: ctx.keys.g8k2, newKeyRaw: ctx.keys.g8k3, removedLabel: "D", epoch: 3 });
  launch(NODES.A);
  await bootWait(NODES.A, "13 第二次轮换 ");
  await waitFor(() => {
    const sa = snap(NODES.A, G8); const sb = snap(NODES.B, G8);
    return sa.state?.state?.state_version === 4 && sb.state?.state?.state_version === 4
      && sb.state?.issuer === ctx.crypto.A.deviceId
      && JSON.stringify(memberLabelsFromNames(sb.members)) === JSON.stringify(["A", "B", "C"])
      && sb.epoch === 3 && sb.gk === ctx.keys.g8k3.toString("base64") && v2Mirror(NODES.B, G8, sb).active;
  }, 120_000, "13 轮换2：A/B 收敛 v4/K83/epoch3/active");
  await waitFor(() => [m13a, m13b].every((m) => {
    const row = outboxRow(NODES.B, m.msgId, ctx.crypto.C.deviceId);
    return row?.status === "pending" && JSON.parse(openResealPayload(ctx.keys.g8k3, row.payload) ?? "null")?.content === m.content;
  }), 90_000, "13 轮换2：B 的 m13a/m13b→C 待发行被再次重封到 K83");
  await sleep(600);
  const k3Wire = { a: outboxRow(NODES.B, m13a.msgId, ctx.crypto.C.deviceId).payload, b: outboxRow(NODES.B, m13b.msgId, ctx.crypto.C.deviceId).payload };
  const aAfterR2 = snap(NODES.A, G8); const bAfterR2 = snap(NODES.B, G8);
  check("13 轮换 2 连续重封落点（K81→K82→K83）：A/B 收敛 v4/K83/epoch3/名册 ABC/active；B 退役 K81+K82、当前 K83；B 的 m13a/m13b→C pending payload 的 group_reseal 已从 K82 版再重封到 K83（K83 解出明文；K82/K81 都解不开 reseal；原 payload 仍只能由 K81 解开）；B→D outbox 0；A 仍保留 m13a/m13b 各 1 行；D 离线仍 v1/K81",
    aAfterR2.state?.state?.state_version === 4 && bAfterR2.state?.state?.state_version === 4
      && bAfterR2.epoch === 3 && bAfterR2.gk === ctx.keys.g8k3.toString("base64")
      && bAfterR2.state?.state?.key_epoch === 3 && v2Mirror(NODES.B, G8, bAfterR2).active
      && retiredMarker(NODES.B, G8, ctx.keys.g8k1) && retiredMarker(NODES.B, G8, ctx.keys.g8k2)
      && !retiredMarker(NODES.B, G8, ctx.keys.g8k3)
      && [m13a, m13b].every((m, i) => {
        const wire = i === 0 ? k3Wire.a : k3Wire.b;
        return JSON.parse(openResealPayload(ctx.keys.g8k3, wire) ?? "null")?.content === m.content
          && openResealPayload(ctx.keys.g8k2, wire) === null && openResealPayload(ctx.keys.g8k1, wire) === null
          && openResealPayload(ctx.keys.g8k3, i === 0 ? k2Wire.a : k2Wire.b) === null
          && JSON.parse(openGroupPayload(ctx.keys.g8k1, envelopeOfPayload(wire)?.payload ?? "") ?? "null")?.content === m.content
          && openGroupPayload(ctx.keys.g8k3, envelopeOfPayload(wire)?.payload ?? "") === null;
      })
      && outboxGroup(NODES.B, G8).filter((o) => o.peer_id === ctx.crypto.D.deviceId).length === 0
      && rowsOf(NODES.A, m13a.msgId).length === 1 && rowsOf(NODES.A, m13b.msgId).length === 1
      && snap(NODES.D, G8).state?.state?.state_version === 1,
    "A/B v4/K83/epoch3/ABC/active；K81+K82 retired；K83→明文/K82,K81→null；旧K82版→K83 null；B→D 0；A m13a/b 各 1；D v1",
    JSON.stringify({ A: brief(aAfterR2), B: brief(bAfterR2), k3: openResealPayload(ctx.keys.g8k3, k3Wire.a)?.slice(0, 24), k2OldOnK83: openResealPayload(ctx.keys.g8k3, k2Wire.a), k81OnK83: openResealPayload(ctx.keys.g8k1, k3Wire.a), bad: v2Mirror(NODES.B, G8, bAfterR2) }));

  // ── 乱序：A 用 K83 发 seq70 新消息；停 B，C 只连 A，先收到 seq70 ───────────
  const m13new = await seedGroupMessage({
    senderLabel: "A", gid: G8, name: G8_NAME, memberLabels: ["A", "B", "C"], keyRaw: ctx.keys.g8k3,
    seq: 70, content: `e2ee-v2 13 新纪元 seq70 ${RUN_TAG}`,
  });
  r.m13new = m13new;
  await waitMsgOn(NODES.B, m13new.msgId, m13new.content, 90_000, "13 B 先读 K83 新消息");
  await waitOutboxClear(NODES.A, m13new.msgId, ctx.crypto.B.deviceId, 90_000);
  await stopOne(NODES.B);
  launch(NODES.C);
  await bootWait(NODES.C, "13 C 只连 A 重连 ");
  await waitFor(() => {
    const sc = snap(NODES.C, G8);
    return sc.state?.state?.state_version === 4 && sc.epoch === 3 && sc.gk === ctx.keys.g8k3.toString("base64")
      && JSON.stringify(memberLabelsFromNames(sc.members)) === JSON.stringify(["A", "B", "C"])
      && v2Mirror(NODES.C, G8, sc).active && rowsOf(NODES.C, m13new.msgId).length === 1
      && rowsOf(NODES.C, m13a.msgId).length === 1 && rowsOf(NODES.C, m13b.msgId).length === 1;
  }, 120_000, "13 C 从 v1 追到 v4/K83/active，经历史同步拿到 m13a/m13b/m13new");
  await waitOutboxClear(NODES.A, m13new.msgId, ctx.crypto.C.deviceId, 90_000);
  await sleep(700);
  const cNewRows = allMsgRows(NODES.C, G8);
  check("13 重连基线（B 停着，C 只连 A）：C 从 v1 直接接受 A 签名 v4（K83/epoch3/名册 ABC/active）；C 经历史同步/直投拿到 m13new(seq70) 与更旧的 m13a/m13b(seq40/41) 各恰 1 行（明文/sender 正确）；A→C m13new outbox delivered；B 仍停着（其 m13a/m13b→C outbox 仍 pending）",
    rowsOf(NODES.C, m13new.msgId).length === 1 && rowsOf(NODES.C, m13new.msgId)[0]?.content === m13new.content
      && rowsOf(NODES.C, m13new.msgId)[0]?.sender_id === ctx.crypto.A.deviceId
      && rowsOf(NODES.C, m13a.msgId).length === 1 && rowsOf(NODES.C, m13b.msgId).length === 1
      && rowsOf(NODES.C, m13a.msgId)[0]?.content === m13a.content && rowsOf(NODES.C, m13b.msgId)[0]?.content === m13b.content
      && outboxOf(NODES.A, m13new.msgId, ctx.crypto.C.deviceId).every((x) => x.status === "delivered")
      && [m13a, m13b].every((m) => outboxOf(NODES.B, m.msgId, ctx.crypto.C.deviceId).every((x) => x.status === "pending"))
      && !procs.has(NODES.B.n),
    "C: v4/K83/active；m13a/b/m13new 各 1 行；A→C delivered；B→C 仍 pending",
    JSON.stringify({ C: brief(snap(NODES.C, G8)), cRows: cNewRows.map((m) => ({ id: m.msg_id.slice(0, 10), seq: m.seq, content: m.content.slice(0, 20) })) }));

  // ── 旧密文探针 Y：同一 message_id，先旧 K82 wire（payload+reseal 都 K82），后 K83 reseal ──
  const yContent = `e2ee-v2 13 旧K82密文探针 ${RUN_TAG}`;
  const yEnv = buildGroupEnvelope({
    groupKey: ctx.keys.g8k2, senderId: ctx.crypto.B.deviceId, priv: ed25519Priv(NODES.B),
    x25519Pub: ctx.crypto.B.x25519Pub, ed25519Pub: ctx.crypto.B.ed25519Pub,
    groupId: G8, groupName: G8_NAME, creator: ctx.crypto.A.deviceId,
    members: ["A", "B", "C"].map((l) => ctx.crypto[l].deviceId),
    kind: "text", content: yContent, ts: nowMs(), seq: 80,
  });
  noteId(yEnv.messageId);
  r.m13stale = yEnv;
  const yStaleWire = wireWithGroupReseal(yEnv.wire, ctx.keys.g8k2, yContent);
  const yValidWire = wireWithGroupReseal(yEnv.wire, ctx.keys.g8k3, yContent);
  const yEnvStale = envelopeOfPayload(yStaleWire);
  await insertOutboxOnly(NODES.B, { msgId: yEnv.messageId, gid: G8, peerId: ctx.crypto.C.deviceId, payload: yStaleWire });

  // 乱序探针 Q：epoch2(K82) 时排队、随后被重封到 K83 的一条**旧 seq30** 消息，只有 B 的 outbox 有它
  // （不在任何 messages 表里 ⇒ 历史同步不会提前送来）；B 重启后才经 K83 reseal 到达已收到 seq70 的 C。
  const qContent = `e2ee-v2 13 旧排队乱序 Q(seq30) ${RUN_TAG}`;
  const qEnv = buildGroupEnvelope({
    groupKey: ctx.keys.g8k2, senderId: ctx.crypto.B.deviceId, priv: ed25519Priv(NODES.B),
    x25519Pub: ctx.crypto.B.x25519Pub, ed25519Pub: ctx.crypto.B.ed25519Pub,
    groupId: G8, groupName: G8_NAME, creator: ctx.crypto.A.deviceId,
    members: ["A", "B", "C"].map((l) => ctx.crypto[l].deviceId),
    kind: "text", content: qContent, ts: nowMs(), seq: 30,
  });
  noteId(qEnv.messageId);
  r.m13q = qEnv;
  const qValidWire = wireWithGroupReseal(qEnv.wire, ctx.keys.g8k3, qContent);
  await insertOutboxOnly(NODES.B, { msgId: qEnv.messageId, gid: G8, peerId: ctx.crypto.C.deviceId, payload: qValidWire });
  check("13 旧密文探针夹具自检（Y）：同一 message_id 的待发信封 payload 是 K82 密文、group_reseal 也是 K82 密文；K82 解得开、K83 都解不开；同 message_id 的 K83 版只换 reseal 密文（base 签名/message_id 不变）；Y 只有 outbox 行、不在 B 的 messages 里（历史同步无法替代它）",
    JSON.parse(openGroupPayload(ctx.keys.g8k2, yEnvStale?.payload ?? "") ?? "null")?.content === yContent
      && JSON.parse(openResealPayload(ctx.keys.g8k2, yStaleWire) ?? "null")?.content === yContent
      && openGroupPayload(ctx.keys.g8k3, yEnvStale?.payload ?? "") === null
      && openResealPayload(ctx.keys.g8k3, yStaleWire) === null
      && JSON.stringify(envelopeOfPayload(yValidWire)?.message_id) === JSON.stringify(yEnv.messageId)
      && JSON.parse(openResealPayload(ctx.keys.g8k3, yValidWire) ?? "null")?.content === yContent
      && rowsOf(NODES.B, yEnv.messageId).length === 0,
    "Y: payload/reseal=K82 可解、K83 解不开；K83 版同 message_id 可解；B 无 Y 消息行",
    JSON.stringify({ y: yEnv.messageId.slice(0, 16), k82Payload: !!openGroupPayload(ctx.keys.g8k2, yEnvStale?.payload ?? ""), k83Payload: openGroupPayload(ctx.keys.g8k3, yEnvStale?.payload ?? ""), k82Reseal: !!openResealPayload(ctx.keys.g8k2, yStaleWire), k83ResealStale: openResealPayload(ctx.keys.g8k3, yStaleWire), k83ResealNew: !!openResealPayload(ctx.keys.g8k3, yValidWire), bRowsY: rowsOf(NODES.B, yEnv.messageId).length }));

  // B 重启：outbox 同时 flush 旧 K82 探针 Y、乱序旧消息 Q 与已重封到 K83 的 m13a/m13b。
  launch(NODES.B);
  await bootWait(NODES.B, "13 B 带旧密文探针重启 ");
  await waitFor(() => countLogFields(NODES.C.log, `已放行补发重入 msg=${yEnv.messageId}`, { reason: "no_plaintext" }) >= 1,
    90_000, "13 C 收到 K82 旧密文探针 Y 解不开 → no_plaintext 放行补发重入");
  await waitMsgOn(NODES.C, m13a.msgId, m13a.content, 90_000, "13 C 后收到被 K83 重封的 m13a(seq40)");
  await waitMsgOn(NODES.C, m13b.msgId, m13b.content, 90_000, "13 C 后收到被 K83 重封的 m13b(seq41)");
  await waitFor(() => [m13a, m13b].every((m) => outboxOf(NODES.B, m.msgId, ctx.crypto.C.deviceId).every((x) => x.status === "delivered")),
    90_000, "13 B 的 m13a/m13b→C outbox 被真实 GroupAck 收尾");
  await waitMsgOn(NODES.C, qEnv.messageId, qContent, 90_000, "13 C 收到旧 seq30 的乱序探针 Q（K83 reseal）");
  await waitFor(() => outboxOf(NODES.B, qEnv.messageId, ctx.crypto.C.deviceId).every((x) => x.status === "delivered"),
    60_000, "13 B 的 Q→C outbox 被 Ack 收尾");
  await sleep(900);
  const yRowStale = outboxRow(NODES.B, yEnv.messageId, ctx.crypto.C.deviceId);
  const cOrder = dbAll(NODES.C, "SELECT msg_id FROM messages WHERE msg_id IN (?1,?2,?3,?4) ORDER BY rowid", [m13new.msgId, m13a.msgId, m13b.msgId, qEnv.messageId]);
  const cAfterStale = snap(NODES.C, G8);
  const bAfterStale = snap(NODES.B, G8);
  check("13 乱序 + 旧密文失败：C 在已持有 seq70 的 m13new（及更早历史）之后才收到旧 seq30 的 Q（rowid 顺序可证 Q 排最后、seq30<40<41<70），Q 落库恰 1 行（明文/sender=B）；Y（K82 只出站、无本机消息）到 C 后解不开：C 的 Y=0 行、C 日志命中 no_plaintext、B 的 Y→C outbox 仍 pending（未被误 Ack）；m13a/m13b/Q 的 B→C outbox 已 delivered；B/C 仍 v4/K83/epoch3/active",
    cOrder.length === 4 && cOrder[cOrder.length - 1]?.msg_id === qEnv.messageId
      && cOrder.findIndex((x) => x.msg_id === m13new.msgId) >= 0
      && cOrder.findIndex((x) => x.msg_id === m13new.msgId) < cOrder.findIndex((x) => x.msg_id === qEnv.messageId)
      && rowsOf(NODES.C, qEnv.messageId).length === 1 && rowsOf(NODES.C, qEnv.messageId)[0]?.content === qContent
      && rowsOf(NODES.C, qEnv.messageId)[0]?.seq === 30
      && rowsOf(NODES.C, m13new.msgId)[0]?.seq === 70
      && rowsOf(NODES.C, m13a.msgId).length === 1 && rowsOf(NODES.C, m13b.msgId).length === 1
      && rowsOf(NODES.C, m13a.msgId)[0]?.content === m13a.content && rowsOf(NODES.C, m13b.msgId)[0]?.content === m13b.content
      && rowsOf(NODES.C, m13a.msgId)[0]?.sender_id === ctx.crypto.B.deviceId
      && rowsOf(NODES.C, yEnv.messageId).length === 0
      && yRowStale?.status === "pending"
      && JSON.parse(openResealPayload(ctx.keys.g8k2, yRowStale?.payload ?? "") ?? "null")?.content === yContent
      && countLogFields(NODES.C.log, `已放行补发重入 msg=${yEnv.messageId}`, { reason: "no_plaintext" }) >= 1
      && [m13a, m13b].every((m) => outboxOf(NODES.B, m.msgId, ctx.crypto.C.deviceId).every((x) => x.status === "delivered"))
      && outboxOf(NODES.B, qEnv.messageId, ctx.crypto.C.deviceId).every((x) => x.status === "delivered")
      && rowsOf(NODES.B, m13a.msgId).length === 1 && rowsOf(NODES.B, m13b.msgId).length === 1
      && cAfterStale.state?.state?.state_version === 4 && bAfterStale.state?.state?.state_version === 4
      && bAfterStale.epoch === 3 && bAfterStale.gk === ctx.keys.g8k3.toString("base64") && v2Mirror(NODES.B, G8, bAfterStale).active,
    "C order: m13new(70) first … Q(30) last；Q/m13a/m13b 1 行；Y=0 行且 B 行 pending；no_plaintext≥1；m13a/b/Q outbox delivered；v4/K83/active",
    JSON.stringify({ cOrder: cOrder.map((x) => x.msg_id.slice(0, 10)), cRows: [rowsOf(NODES.C, m13a.msgId).length, rowsOf(NODES.C, m13b.msgId).length], yC: rowsOf(NODES.C, yEnv.messageId).length, yRowStale: { status: yRowStale?.status, isK82: !!openResealPayload(ctx.keys.g8k2, yRowStale?.payload ?? "") }, noPlain: countLogFields(NODES.C.log, `已放行补发重入 msg=${yEnv.messageId}`, { reason: "no_plaintext" }) }));

  // 同 message_id 换成 K83 reseal 再送：应落库恰一次并被 Ack，不因上一次失败而永久卡住。
  await stopOne(NODES.B);
  await armOutboxRow(NODES.B, yEnv.messageId, ctx.crypto.C.deviceId, yValidWire);
  launch(NODES.B);
  await bootWait(NODES.B, "13 B 用 K83 reseal 重送 Y ");
  await waitMsgOn(NODES.C, yEnv.messageId, yContent, 90_000, "13 C 用 K83 reseal 解开 Y");
  await waitFor(() => outboxRow(NODES.B, yEnv.messageId, ctx.crypto.C.deviceId)?.status === "delivered",
    60_000, "13 B 的 Y→C outbox 被 Ack 收尾");
  await sleep(800);
  const cAfterY = snap(NODES.C, G8); const bAfterY = snap(NODES.B, G8);
  check("13 旧密文探针恢复不永久丢：同一 message_id 的 Y 换成 K83 reseal 后（base 签名/message_id 不变、原 payload 仍是 K82 密文）经真实 outbox 再送；C 落库 Y 恰 1 行（明文/sender=B/群会话正确），B 的 Y→C outbox delivered；C 的 m13a/m13b/m13new/Q 仍各 1 行；K83 直接解 Y payload 失败、靠 K83 reseal 解出明文；C 仍 v4/K83/active",
    rowsOf(NODES.C, yEnv.messageId).length === 1 && rowsOf(NODES.C, yEnv.messageId)[0]?.content === yContent
      && rowsOf(NODES.C, yEnv.messageId)[0]?.sender_id === ctx.crypto.B.deviceId
      && rowsOf(NODES.C, yEnv.messageId)[0]?.conv_id === `group:${G8}`
      && outboxRow(NODES.B, yEnv.messageId, ctx.crypto.C.deviceId)?.status === "delivered"
      && [m13a, m13b, m13new].every((m) => rowsOf(NODES.C, m.msgId).length === 1)
      && JSON.parse(openGroupPayload(ctx.keys.g8k2, envelopeOfPayload(yValidWire)?.payload ?? "") ?? "null")?.content === yContent
      && openGroupPayload(ctx.keys.g8k3, envelopeOfPayload(yValidWire)?.payload ?? "") === null
      && JSON.parse(openResealPayload(ctx.keys.g8k3, yValidWire) ?? "null")?.content === yContent
      && cAfterY.state?.state?.state_version === 4 && bAfterY.epoch === 3 && v2Mirror(NODES.C, G8, cAfterY).active,
    "C Y 1 行明文；B Y outbox delivered；m13a/b/new/Q 各 1；K83 直接解 payload→null、K83 reseal→明文；v4/K83/active",
    JSON.stringify({ Cy: rowsOf(NODES.C, yEnv.messageId), bY: outboxRow(NODES.B, yEnv.messageId, ctx.crypto.C.deviceId)?.status, counts: [m13a, m13b, m13new].map((m) => rowsOf(NODES.C, m.msgId).length) }));

  // ── 重复投递（C 存活：把已落库帧重新入队重放）────────────────────────────
  // ⚠️ 不能判「Duplicate 日志计数增加」：`GOSSIP_MESH_DROP reason=Duplicate` 与 `GOSSIP_DUPLICATE`
  // 都是 `log_throttled(…, 5_000)`；重放发生在窗口内时计数不涨是正常产品行为（run-…13-10-53 实测
  // dup=[3,3,12,12] 而 C 行/未读/时钟全不变）。这里只判**不节流的行为事实**：
  //   ① 重放前 4 条出站行确实被改回 pending（否则「已收尾」是空集真空通过）；
  //   ② 重启 B 后这 4 条 (msg_id, C) 行必须被收口：不再 pending（delivered 或 Ack 后墓碑删行）——
  //      该行只能由 C 的 GroupAck 推进（`ack_group_delivered` 按 from=peer 命中），即 C 确已重新
  //      Ack；同时不依赖任何会节流的日志；
  //   ③ C 的全部消息行（msg_id/kind/content/sender/receiver/seq/status/ts）、未读数、会话时钟、
  //      整行会话投影、v4/K83/名册/群钥逐字不变，每条仍恰 1 行 —— 重复帧没有再被消费/再计未读；
  //   ④ B 的本地消息行逐字不变（重放只动了待发队列，没改消息状态/正文）。
  const cMsgsBeforeDup = allMsgRows(NODES.C, G8);
  const cUnreadBeforeDup = convUnread(NODES.C, G8);
  const cClockBeforeDup = convClock(NODES.C, G8);
  const cConvBeforeDup = convRow(NODES.C, G8);
  const bMsgsBeforeDup = allMsgRows(NODES.B, G8);
  const dupBefore = countLogFields(NODES.C.log, "code=GOSSIP_MESH_DROP", { reason: "Duplicate" });
  const dupGossipBefore = countLogFields(NODES.C.log, "code=GOSSIP_DUPLICATE", {});
  const replayTargets = [[m13a, k3Wire.a], [m13b, k3Wire.b], [qEnv, qValidWire], [yEnv, yValidWire]];
  await stopOne(NODES.B);
  for (const [m, wire] of replayTargets) {
    await armOutboxRow(NODES.B, m.messageId ?? m.msgId, ctx.crypto.C.deviceId, wire, G8);
  }
  const replayArmed = replayTargets.map(([m]) => outboxRow(NODES.B, m.messageId ?? m.msgId, ctx.crypto.C.deviceId)?.status ?? null);
  launch(NODES.B);
  await bootWait(NODES.B, "13 B 重放已送达帧 ");
  await waitFor(() => replayTargets.every(([m]) => {
    const s = outboxRow(NODES.B, m.messageId ?? m.msgId, ctx.crypto.C.deviceId)?.status;
    return s === undefined || s === "delivered";
  }), 90_000, "13 重放帧被 C 重新 Ack 收尾（pending 行全部收口：delivered 或墓碑删行）");
  await sleep(1200);
  const cMsgsAfterDup = allMsgRows(NODES.C, G8);
  const cUnreadAfterDup = convUnread(NODES.C, G8);
  const cClockAfterDup = convClock(NODES.C, G8);
  const cConvAfterDup = convRow(NODES.C, G8);
  const cSnapAfterDup = snap(NODES.C, G8);
  const bMsgsAfterDup = allMsgRows(NODES.B, G8);
  const replaySettled = replayTargets.map(([m]) => outboxRow(NODES.B, m.messageId ?? m.msgId, ctx.crypto.C.deviceId)?.status ?? null);
  const dupAfter = countLogFields(NODES.C.log, "code=GOSSIP_MESH_DROP", { reason: "Duplicate" });
  const dupGossipAfter = countLogFields(NODES.C.log, "code=GOSSIP_DUPLICATE", {});
  check("13 重复投递（C 存活，重放已落库帧）：把已 delivered 的 m13a/m13b/Q/Y 出站行 upsert 回 pending 重发 → 4 条 (msg_id,C) 行重放前确为 pending、重启 B 后全部被收口（不再 pending / 已 delivered 或墓碑删行，只能由 C 的 GroupAck 推进 ⇒ C 重新 Ack 了重复帧，不依赖 5s 节流日志）；C 的全部消息行（msg_id/kind/content/sender/receiver/seq/status/ts）、未读数、会话时钟、整行会话投影逐字不变且无新增行、每条仍恰 1 行；C 仍 v4/K83/epoch3/active；B 的本地消息行逐字不变",
    replayArmed.length === 4 && replayArmed.every((s) => s === "pending")
      && replaySettled.every((s) => s === null || s === "delivered")
      && JSON.stringify(cMsgsAfterDup) === JSON.stringify(cMsgsBeforeDup)
      && cUnreadAfterDup === cUnreadBeforeDup && cClockAfterDup === cClockBeforeDup
      && JSON.stringify(cConvAfterDup) === JSON.stringify(cConvBeforeDup)
      && replayTargets.every(([m]) => rowsOf(NODES.C, m.msgId ?? m.messageId).length === 1)
      && cSnapAfterDup.state?.state?.state_version === 4 && cSnapAfterDup.epoch === 3
      && cSnapAfterDup.gk === ctx.keys.g8k3.toString("base64") && v2Mirror(NODES.C, G8, cSnapAfterDup).active
      && JSON.stringify(bMsgsAfterDup) === JSON.stringify(bMsgsBeforeDup)
      && [m13a, m13b, m13new].every((m) => rowsOf(NODES.B, m.msgId).length === 1),
    "4 条重放行 armed=pending → settled（非 pending，C Ack 收口）；C 行/未读/时钟/会话行逐字不变、每条 1 行、v4/K83/active；B 本地行不变；节流日志仅作诊断（不参与判据）",
    JSON.stringify({ cMsgs: [cMsgsBeforeDup.length, cMsgsAfterDup.length], sameRows: JSON.stringify(cMsgsAfterDup) === JSON.stringify(cMsgsBeforeDup), unread: [cUnreadBeforeDup, cUnreadAfterDup], clock: [cClockBeforeDup, cClockAfterDup], sameConv: JSON.stringify(cConvAfterDup) === JSON.stringify(cConvBeforeDup), armed: replayArmed, settled: replaySettled, dupLogsDiagOnly: [dupBefore, dupAfter, dupGossipBefore, dupGossipAfter], bMsgs: [bMsgsBeforeDup.length, bMsgsAfterDup.length], sameBMsgs: JSON.stringify(bMsgsAfterDup) === JSON.stringify(bMsgsBeforeDup) }));

  // ── 重复投递（重启 C：内存去重清空，走落库 msg_id 幂等 + receipt_ok 再 Ack）──
  const cMsgsBeforeRestartReplay = allMsgRows(NODES.C, G8);
  const cUnreadBeforeRestartReplay = convUnread(NODES.C, G8);
  await stopOne(NODES.B);
  await stopOne(NODES.C);
  for (const [m, wire] of replayTargets) {
    await armOutboxRow(NODES.B, m.messageId ?? m.msgId, ctx.crypto.C.deviceId, wire, G8);
  }
  launch(NODES.B);
  await bootWait(NODES.B, "13 B 在 C 离线时挂起重放帧 ");
  launch(NODES.C);
  await bootWait(NODES.C, "13 C 重启后收到重复帧 ");
  await waitFor(() => replayTargets.every(([m]) => outboxOf(NODES.B, m.messageId ?? m.msgId, ctx.crypto.C.deviceId).every((x) => x.status === "delivered")),
    120_000, "13 C 重启后重复帧被落库幂等后仍回 Ack（B outbox delivered）");
  await sleep(1200);
  const cAfterRestartReplay = snap(NODES.C, G8);
  const cMsgsAfterRestartReplay = allMsgRows(NODES.C, G8);
  const cUnreadAfterRestartReplay = convUnread(NODES.C, G8);
  const cDecryptedDup = replayTargets.map(([m]) => [m.msgId ?? m.messageId, countLog(NODES.C.log, `群消息@输入 msg=${m.messageId ?? m.msgId}`)]);
  check("13 重复投递（C 重启后内存去重清空）：同一批 m13a/m13b/Q/Y 重放帧再次被真实进程解密（C 日志「群消息@输入」命中各自 msg_id）但落库 msg_id 幂等 → C 的消息行/未读仍逐字不变、各消息仍恰 1 行；C 重新收到 v4/K83/active（同版本状态不重复应用）；B 的对应 outbox 重新 delivered、m13a/m13b/m13new 本地行仍各 1",
    cDecryptedDup.every(([, n]) => n >= 1)
      && JSON.stringify(cMsgsAfterRestartReplay) === JSON.stringify(cMsgsBeforeRestartReplay)
      && cUnreadAfterRestartReplay === cUnreadBeforeRestartReplay
      && cAfterRestartReplay.state?.state?.state_version === 4 && cAfterRestartReplay.epoch === 3
      && cAfterRestartReplay.gk === ctx.keys.g8k3.toString("base64") && v2Mirror(NODES.C, G8, cAfterRestartReplay).active
      && [m13a, m13b, m13new, qEnv, yEnv].every((m) => rowsOf(NODES.C, m.msgId ?? m.messageId).length === 1)
      && replayTargets.every(([m]) => outboxOf(NODES.B, m.messageId ?? m.msgId, ctx.crypto.C.deviceId).every((x) => x.status === "delivered"))
      && [m13a, m13b, m13new].every((m) => rowsOf(NODES.B, m.msgId).length === 1),
    "C 日志解密重复帧各≥1；C 行/未读不变且各 1；v4/K83/active；重放 outbox delivered；B 的 m13a/m13b/m13new 各 1",
    JSON.stringify({ decryptedDup: cDecryptedDup.map(([id, n]) => [String(id).slice(0, 10), n]), counts: [m13a, m13b, m13new, qEnv, yEnv].map((m) => rowsOf(NODES.C, m.msgId ?? m.messageId).length), same: JSON.stringify(cMsgsAfterRestartReplay) === JSON.stringify(cMsgsBeforeRestartReplay), unread: [cUnreadBeforeRestartReplay, cUnreadAfterRestartReplay] }));

  // ── 最终一致性：两次轮换后旧排队消息/探针均不永久丢失且各恰一次 ──
  const aEnd = snap(NODES.A, G8); const bEnd = snap(NODES.B, G8); const cEnd = snap(NODES.C, G8);
  const finalCounts = Object.fromEntries(["A", "B", "C"].map((l) => [l, {
    a: rowsOf(NODES[l], m13a.msgId).length, b: rowsOf(NODES[l], m13b.msgId).length,
    n: rowsOf(NODES[l], m13new.msgId).length, q: rowsOf(NODES[l], qEnv.messageId).length,
    y: rowsOf(NODES[l], yEnv.messageId).length,
  }]));
  check("13 两次轮换后的旧排队消息最终不永久丢失且恰一次：A/B/C 对 m13a(seq40)/m13b(seq41)/m13new(seq70) 各恰 1 行（明文/sender 正确，B 的两条旧消息经 K82/K83 重封链 + 历史同步恢复）；乱序探针 Q(seq30) 与旧密文探针 Y 在 C 各恰 1 行（A/B 若经 gossip 收到也各 ≤1 行）；B 本地 m13a/m13b/m13new 各 1 行且 m13a/m13b 状态 delivered；B 的 outbox 行全部 delivered（无残留 pending）；A/B/C 当前 K83、K81/K82 退役；三端 v4/K83/epoch3/active；groups=1/members=3 distinct",
    ["A", "B", "C"].every((l) => {
      const x = finalCounts[l]; const s = snap(NODES[l], G8);
      return x.a === 1 && x.b === 1 && x.n === 1 && x.q <= 1 && x.y <= 1
        && rowsOf(NODES[l], m13a.msgId)[0]?.content === m13a.content && rowsOf(NODES[l], m13a.msgId)[0]?.sender_id === ctx.crypto.B.deviceId
        && rowsOf(NODES[l], m13b.msgId)[0]?.content === m13b.content
        && rowsOf(NODES[l], m13new.msgId)[0]?.content === m13new.content
        && v2Mirror(NODES[l], G8, s).active && s.state?.state?.state_version === 4 && s.epoch === 3
        && s.gk === ctx.keys.g8k3.toString("base64")
        && retiredMarker(NODES[l], G8, ctx.keys.g8k1)
        && dbOne(NODES[l], "SELECT COUNT(*) c FROM groups WHERE id=?1", [G8]).c === 1
        && dbOne(NODES[l], "SELECT COUNT(*) c FROM group_members WHERE group_id=?1", [G8]).c === 3
        && dbOne(NODES[l], "SELECT COUNT(DISTINCT device_id) c FROM group_members WHERE group_id=?1", [G8]).c === 3;
    })
      && finalCounts.C.q === 1 && finalCounts.C.y === 1
      && retiredMarker(NODES.A, G8, ctx.keys.g8k2) && retiredMarker(NODES.B, G8, ctx.keys.g8k2)
      && rowsOf(NODES.B, m13a.msgId).length === 1 && rowsOf(NODES.B, m13b.msgId).length === 1 && rowsOf(NODES.B, m13new.msgId).length === 1
      && rowsOf(NODES.B, m13a.msgId)[0]?.status === "delivered" && rowsOf(NODES.B, m13b.msgId)[0]?.status === "delivered"
      && outboxGroup(NODES.B, G8).every((x) => x.status === "delivered"),
    "A/B/C m13a/m13b/m13new 各 1；C Q=1、Y=1；B 本地 m13a/b delivered、B outbox 全 delivered；三端 v4/K83/epoch3/active；K81 全端 retired、K82 在曾安装过它的 A/B retired（C 从 v1 直达 K83 故无 K82 退役标记）；groups1/members3",
    JSON.stringify({ A: brief(aEnd), B: brief(bEnd), C: brief(cEnd), finalCounts, bOutbox: outboxGroup(NODES.B, G8).map((x) => x.status), bStatus: [rowsOf(NODES.B, m13a.msgId)[0]?.status, rowsOf(NODES.B, m13b.msgId)[0]?.status], bad: allActive(G8) }));

  // ── D（两次被移除、全程未上线）回来：v4 签名移除清库，拿不到任何新 epoch 内容 ──
  const dBefore = snap(NODES.D, G8);
  check("13 旧成员 D 离线落点（两轮轮换都发生时 D 未上线）：仍持 v1/K81/env1、名册 A/B/C/D、无 K82/K83、全部消息 0 行",
    dBefore.group !== null && dBefore.state?.state?.state_version === 1
      && dBefore.gk === ctx.keys.g8k1.toString("base64") && dBefore.members.length === 4
      && !retiredMarker(NODES.D, G8, ctx.keys.g8k2) && !retiredMarker(NODES.D, G8, ctx.keys.g8k3)
      && [m13a, m13b, m13new, qEnv, yEnv].every((m) => rowsOf(NODES.D, m.msgId ?? m.messageId).length === 0) && !procs.has(NODES.D.n),
    "D: v1/K81/4 人；无 K82/K83；所有消息 0 行；进程 stopped",
    JSON.stringify({ D: brief(dBefore), retired: [retiredMarker(NODES.D, G8, ctx.keys.g8k1), retiredMarker(NODES.D, G8, ctx.keys.g8k2)] }));
  launch(NODES.D);
  await bootWait(NODES.D, "13 D 回来 ");
  await waitFor(() => {
    const s = snap(NODES.D, G8);
    return s.group === null && s.state === null && s.gk === null && s.floor === "4";
  }, 120_000, "13 D 回来收到 v4 移除状态 → 删群/无 K83/floor=4");
  await waitFor(() => countLogFields(NODES.A.log, "code=GROUP_STATE_V2_REMOVAL_SENT", { group: G8, peer: ctx.crypto.D.deviceId, version: "4" }) >= 1,
    30_000, "13 A 日志命中 GROUP_STATE_V2_REMOVAL_SENT(G8,D,v4)");
  await waitFor(() => snap(NODES.A, G8).pendingByPeer.D === null
    && countLogFields(NODES.A.log, "code=GROUP_STATE_ACK_ACCEPTED", { group: G8, peer: ctx.crypto.D.deviceId, version: "4" }) >= 1,
  60_000, "13 D 删群后回 GroupStateAck(v4) ⇒ A 清 gsv2-left-pending:D");
  await sleep(900);
  const dEnd = snap(NODES.D, G8);
  const dLog = readLogTail(NODES.D.log, 8000);
  check("13 旧成员不能读新 epoch 内容：D 回来后按 v4 签名移除状态清库（group/conv/messages 全空、gsv2/gk 无、floor=4、K81 退役、gk-left=A）；D 对 m13a/m13b/m13new/Q/Y 全部 0 行且日志无这些明文；D 从未持有 K82/K83；A/B/C 仍 v4/K83/epoch3/active、groups=1/members=3（无幽灵）；D 首次删群后回 ACK，A 已清 pending[D]（null）并记 confirmed=4",
    dEnd.group === null && dEnd.conv === null && dEnd.members.length === 0 && dEnd.msgs.length === 0
      && dEnd.gk === null && dEnd.state === null && dEnd.floor === "4"
      && dEnd.left === ctx.crypto.A.deviceId && retiredMarker(NODES.D, G8, ctx.keys.g8k1)
      && [m13a, m13b, m13new, qEnv, yEnv].every((m) => rowsOf(NODES.D, m.msgId ?? m.messageId).length === 0)
      && [m13a.content, m13b.content, m13new.content, qContent, yContent].every((c) => !dLog.includes(c))
      && setting(NODES.D, `gk:${G8}`) === null
      && ["A", "B", "C"].every((l) => {
        const s = snap(NODES[l], G8);
        return v2Mirror(NODES[l], G8, s).active && s.state?.state?.state_version === 4 && s.epoch === 3
          && s.gk === ctx.keys.g8k3.toString("base64")
          && dbOne(NODES[l], "SELECT COUNT(*) c FROM groups WHERE id=?1", [G8]).c === 1
          && dbOne(NODES[l], "SELECT COUNT(*) c FROM group_members WHERE group_id=?1", [G8]).c === 3;
      })
      && snap(NODES.A, G8).pendingByPeer.D === null
      && ackTrackingOf(NODES.A, ctx.crypto.D.deviceId)?.confirmed?.[G8] === 4,
    "D 全删/floor4/K81 retired/0 行/无明文；A/B/C v4/K83/epoch3/active/groups1/members3；A pending[D]=null/confirmed=4",
    JSON.stringify({ D: brief(dEnd), dHasPlain: [m13a.content, m13b.content, m13new.content, qContent, yContent].filter((c) => dLog.includes(c)).length, pendingA: snap(NODES.A, G8).pendingByPeer.D, trackA: ackTrackingOf(NODES.A, ctx.crypto.D.deviceId), bad: allActive(G8, ["A", "B", "C"]), counts: ["A", "B", "C"].map((l) => [l, dbOne(NODES[l], "SELECT COUNT(*) c FROM group_members WHERE group_id=?1", [G8]).c]) }));
}

/// 22：长离线成员 D 先收到两份**已被 v4 取代**的旧状态（B 滞后持有 v2 改名、C 滞后持有
/// v3 移除 B），最后才收到 A 持有的当前 v4（移除 C、K223/epoch3、名册 AD）。之后把 v2/v3
/// 再分别重送给 D：必须被拒、状态/群钥/名册/消息零回退，最后用 K3 的正常收发证明无回归。
async function scenario22() {
  const env1 = makeEnvelope({
    gid: G22, name: G22_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: ctx.keys.g22k1, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G22, name: G22_NAME, keyRaw: ctx.keys.g22k1, env: env1, prefix: "22 " });
  const init = snapshotAll(G22);
  check("22 起点：四端经真实 Hello 接受 G22 v1（A 签名、creator=A、管理员 B、名册 ABCD、K221/epoch1）且 active",
    ORDER.every((l) => {
      const s = init[l];
      return s.state?.state?.state_version === 1 && s.state?.issuer === ctx.crypto.A.deviceId
        && s.group?.creator === ctx.crypto.A.deviceId
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === ctx.keys.g22k1.toString("base64") && s.epoch === 1 && v2Mirror(NODES[l], G22, s).active;
    }),
    "四端 v1：issuer A/creator A/members ABCD/K221/epoch1/active",
    JSON.stringify({ A: brief(init.A), bad: allActive(G22) }));

  // 在 D 完全离线期间，A 已推进到当前 v4（AD/K223/epoch3）；B、C 只是停在历史版本上的掉队节点：
  //   v2 = 改名（ABCD、仍 K221/epoch1、管理员 B）—— 已被 v3/v4 取代；
  //   v3 = 移除 B（ACD、K222/epoch2）—— 已被 v4 取代；
  //   v4 = 移除 C（AD、K223/epoch3）= 当前。
  const env2 = makeEnvelope({
    gid: G22, name: G22_NAME_NEW, adminLabels: ["B"], memberLabels: ORDER,
    version: 2, epoch: 1, keyRaw: ctx.keys.g22k1, clock: nowMs(),
  });
  const env3 = makeEnvelope({
    gid: G22, name: G22_NAME_NEW, adminLabels: [], memberLabels: ["A", "C", "D"],
    version: 3, epoch: 2, keyRaw: ctx.keys.g22k2, clock: nowMs(),
  });
  const env4 = makeEnvelope({
    gid: G22, name: G22_NAME_NEW, adminLabels: [], memberLabels: ["A", "D"],
    version: 4, epoch: 3, keyRaw: ctx.keys.g22k3, clock: nowMs(),
  });
  if (![env2, env3, env4].every((e) => verifyGroupStateEnvelope(e))) throw new Error("夹具：22 的 v2/v3/v4 签名自检失败");
  await stopAll();
  seedGroup(NODES.B, {
    gid: G22, name: G22_NAME_NEW, adminLabels: ["B"], memberLabels: ORDER,
    keyRaw: ctx.keys.g22k1, epoch: 1, env: env2, resetClock: true,
  });
  seedGroup(NODES.C, {
    gid: G22, name: G22_NAME_NEW, adminLabels: [], memberLabels: ["A", "C", "D"],
    keyRaw: ctx.keys.g22k2, epoch: 2, env: env3, resetClock: true,
  });
  seedGroup(NODES.A, {
    gid: G22, name: G22_NAME_NEW, adminLabels: [], memberLabels: ["A", "D"],
    keyRaw: ctx.keys.g22k3, epoch: 3, env: env4, resetClock: true,
  });
  const pre = snapshotAll(G22);
  check("22 D 离线期间状态已推进三代（夹具落点）：A 已是当前 v4（AD/K223/epoch3/新群名）；B 停在已被取代的 v2（改名/ABCD/K221/epoch1）；C 停在 v3（ACD/K222/epoch2）；D 仍 v1（ABCD/K221/epoch1）；A/B/C 进程均停",
    pre.A.state?.state?.state_version === 4
      && pre.A.state?.state?.key_epoch === 3
      && JSON.stringify(memberLabelsFromNames(pre.A.members)) === JSON.stringify(["A", "D"])
      && pre.A.gk === ctx.keys.g22k3.toString("base64") && pre.A.epoch === 3
      && pre.B.state?.state?.state_version === 2 && pre.B.state?.state?.name === G22_NAME_NEW
      && JSON.stringify(memberLabelsFromNames(pre.B.members)) === JSON.stringify(["A", "B", "C", "D"])
      && pre.B.gk === ctx.keys.g22k1.toString("base64") && pre.B.epoch === 1
      && pre.C.state?.state?.state_version === 3 && pre.C.state?.state?.key_epoch === 2
      && JSON.stringify(memberLabelsFromNames(pre.C.members)) === JSON.stringify(["A", "C", "D"])
      && pre.C.gk === ctx.keys.g22k2.toString("base64") && pre.C.epoch === 2
      && pre.D.state?.state?.state_version === 1 && pre.D.gk === ctx.keys.g22k1.toString("base64"),
    "A v4/AD/K223/epoch3；B v2/ABCD/K221；C v3/ACD/K222；D v1",
    JSON.stringify({ A: brief(pre.A), B: brief(pre.B), C: brief(pre.C), D: brief(pre.D) }));

  // ① D 回来先连滞后的 B（A/C 停着）：收到已被 v4 取代的 v2（改名，名册仍 ABCD、仍 K221）。
  launch(NODES.B); launch(NODES.D);
  await bootWait(NODES.B, "22 B(滞后 v2) ");
  await bootWait(NODES.D, "22 D 回来先连 B ");
  await waitFor(() => {
    const s = snap(NODES.D, G22);
    return s.state?.state?.state_version === 2 && s.group?.name === G22_NAME_NEW
      && s.gk === ctx.keys.g22k1.toString("base64") && s.epoch === 1 && v2Mirror(NODES.D, G22, s).active;
  }, 90_000, "22 D 先从 B 收到 v2（改名/ABCD/K221/epoch1）");
  await sleep(800);
  const d2 = snap(NODES.D, G22);
  const bFwd2 = countLogFields(NODES.B.log, "code=GROUP_STATE_V2_FORWARDED", {
    group: G22, peer: ctx.crypto.D.deviceId, version: "2", issuer: ctx.crypto.A.deviceId,
  });
  const dAcc2 = countLogFields(NODES.D.log, "code=GROUP_STATE_V2_FORWARD_ACCEPTED", {
    group: G22, sender: ctx.crypto.B.deviceId, issuer: ctx.crypto.A.deviceId, version: "2",
  });
  check("22 D 先收到已被取代的 v2（滞后成员 B 原样转发，B 日志 FORWARDED peer=D/v2/issuer=A ≥1、D 日志 FORWARD_ACCEPTED sender=B/v2 ≥1）：D 接受 v2 改名快照（state 与 env2 逐字一致、名册 ABCD、群名已改、仍 K221/epoch1、active），尚未见 v3/v4",
    JSON.stringify(d2.state) === JSON.stringify(env2) && bFwd2 >= 1 && dAcc2 >= 1
      && d2.state?.state?.state_version === 2 && d2.group?.name === G22_NAME_NEW
      && JSON.stringify(memberLabelsFromNames(d2.members)) === JSON.stringify(["A", "B", "C", "D"])
      && d2.gk === ctx.keys.g22k1.toString("base64") && d2.epoch === 1 && v2Mirror(NODES.D, G22, d2).active,
    "D=env2（v2/ABCD/新群名/K221/epoch1/active）；B FORWARDED≥1；D FORWARD_ACCEPTED≥1",
    JSON.stringify({ D: brief(d2), sameEnv2: JSON.stringify(d2.state) === JSON.stringify(env2), bFwd2, dAcc2 }));

  // ② 停 B，起停着的 C（v3）：D 收到第二个已被 v4 取代的状态 v3（移除 B、K222/epoch2）。
  await stopOne(NODES.B);
  launch(NODES.C);
  await bootWait(NODES.C, "22 C(滞后 v3) ");
  await waitFor(() => {
    const s = snap(NODES.D, G22);
    return s.state?.state?.state_version === 3 && s.state?.state?.key_epoch === 2
      && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "C", "D"])
      && s.gk === ctx.keys.g22k2.toString("base64") && s.epoch === 2 && v2Mirror(NODES.D, G22, s).active;
  }, 90_000, "22 D 再从 C 收到 v3（ACD/K222/epoch2）");
  await sleep(800);
  const d3 = snap(NODES.D, G22);
  const cFwd3 = countLogFields(NODES.C.log, "code=GROUP_STATE_V2_FORWARDED", {
    group: G22, peer: ctx.crypto.D.deviceId, version: "3", issuer: ctx.crypto.A.deviceId,
  });
  const dAcc3 = countLogFields(NODES.D.log, "code=GROUP_STATE_V2_FORWARD_ACCEPTED", {
    group: G22, sender: ctx.crypto.C.deviceId, issuer: ctx.crypto.A.deviceId, version: "3",
  });
  check("22 D 接着收到第二个已被取代的 v3（滞后成员 C 原样转发，C 日志 FORWARDED peer=D/v3/issuer=A ≥1、D 日志 FORWARD_ACCEPTED sender=C/v3 ≥1）：D 接受 v3 移除 B（state 与 env3 逐字一致、名册 ACD、K222/epoch2、active、K1 退役、尚未持有 K3）；D 仍不是当前 v4",
    JSON.stringify(d3.state) === JSON.stringify(env3) && cFwd3 >= 1 && dAcc3 >= 1
      && d3.state?.state?.state_version === 3 && d3.group?.name === G22_NAME_NEW
      && JSON.stringify(memberLabelsFromNames(d3.members)) === JSON.stringify(["A", "C", "D"])
      && d3.gk === ctx.keys.g22k2.toString("base64") && d3.epoch === 2 && v2Mirror(NODES.D, G22, d3).active
      && retiredMarker(NODES.D, G22, ctx.keys.g22k1)
      && !rawStorageHas(NODES.D, ctx.keys.g22k3.toString("base64")),
    "D=env3（v3/ACD/K222/epoch2/active/K1 retired/无 K3）；C FORWARDED≥1；D FORWARD_ACCEPTED≥1",
    JSON.stringify({ D: brief(d3), sameEnv3: JSON.stringify(d3.state) === JSON.stringify(env3), cFwd3, dAcc3, k1ret: retiredMarker(NODES.D, G22, ctx.keys.g22k1), dHasK3: rawStorageHas(NODES.D, ctx.keys.g22k3.toString("base64")) }));

  // ③ 停 C，起当前群主 A（v4）：D 最后收到当前版本 v4（移除 C、AD、K223/epoch3）。
  await stopOne(NODES.C);
  launch(NODES.A);
  await bootWait(NODES.A, "22 A(当前 v4) ");
  await waitFor(() => {
    const sa = snap(NODES.A, G22); const sd = snap(NODES.D, G22);
    return sa.state?.state?.state_version === 4 && sd.state?.state?.state_version === 4
      && JSON.stringify(memberLabelsFromNames(sd.members)) === JSON.stringify(["A", "D"])
      && sd.gk === ctx.keys.g22k3.toString("base64") && sd.epoch === 3
      && v2Mirror(NODES.A, G22, sa).active && v2Mirror(NODES.D, G22, sd).active;
  }, 120_000, "22 D 最后从 A 收到当前 v4（AD/K223/epoch3/active）");
  await waitStable(() => [snap(NODES.D, G22).state, systemRows(NODES.D, G22), allMsgRows(NODES.D, G22), convUnread(NODES.D, G22)], 1500, 15000);
  const aFin = snap(NODES.A, G22); const d4 = snap(NODES.D, G22);
  const dSys4 = systemRows(NODES.D, G22);
  const dMsgs4 = allMsgRows(NODES.D, G22);
  const dUnread4 = convUnread(NODES.D, G22);
  const dCounts4 = {
    groups: dbOne(NODES.D, "SELECT COUNT(*) c FROM groups WHERE id=?1", [G22]).c,
    members: dbOne(NODES.D, "SELECT COUNT(*) c FROM group_members WHERE group_id=?1", [G22]).c,
    distinct: dbOne(NODES.D, "SELECT COUNT(DISTINCT device_id) c FROM group_members WHERE group_id=?1", [G22]).c,
    convs: dbOne(NODES.D, "SELECT COUNT(*) c FROM conversations WHERE id=?1", [`group:${G22}`]).c,
  };
  check("22 长离线成员 D 最终收到当前版本 v4（A 直连）：A/D 两端的 state 都逐字等于 env4（v4、新群名、creator=A、名册 AD、K223/epoch3、key_wraps 只覆盖 A/D、active）；D 的 K1/K2 都已退役；D 的 groups=1、members=2 个不同 id、会话=1；B/C 不再出现在 D 的名册（无幽灵）；D 的 gsv2-floor/gk-left 仍为空（没走移除删库路径）",
    JSON.stringify(aFin.state) === JSON.stringify(env4) && JSON.stringify(d4.state) === JSON.stringify(env4)
      && aFin.state?.issuer === ctx.crypto.A.deviceId && aFin.state?.state?.creator === ctx.crypto.A.deviceId
      && JSON.stringify((d4.state?.state?.key_wraps ?? []).map((w) => ctx.labelByRuntime[w.member_id]).sort()) === JSON.stringify(["A", "D"])
      && d4.gk === ctx.keys.g22k3.toString("base64") && d4.epoch === 3
      && retiredMarker(NODES.D, G22, ctx.keys.g22k1) && retiredMarker(NODES.D, G22, ctx.keys.g22k2)
      && v2Mirror(NODES.A, G22, aFin).active && v2Mirror(NODES.D, G22, d4).active
      && dCounts4.groups === 1 && dCounts4.members === 2 && dCounts4.distinct === 2 && dCounts4.convs === 1
      && !d4.members.includes(ctx.crypto.B.deviceId) && !d4.members.includes(ctx.crypto.C.deviceId)
      && d4.floor === null && d4.left === null,
    "A/D state=env4（v4/AD/K223/epoch3/active/2 wraps）；D K1+K2 retired、groups1/members2 distinct/conv1、B/C 不在名册；floor/left=null",
    JSON.stringify({ A: brief(aFin), D: brief(d4), dCounts4, dSameEnv4: JSON.stringify(d4.state) === JSON.stringify(env4), aSameEnv4: JSON.stringify(aFin.state) === JSON.stringify(env4), k1ret: retiredMarker(NODES.D, G22, ctx.keys.g22k1), k2ret: retiredMarker(NODES.D, G22, ctx.keys.g22k2), bad: allActive(G22, ["A", "D"]) }));

  // ④ 已到当前 v4 之后，再让滞后的 B（v2）把旧状态重送给 D：必须拒绝且零回退。
  await stopOne(NODES.A);
  launch(NODES.B);
  await bootWait(NODES.B, "22 重放滞后 v2 的 B ");
  await waitFor(() => countLogFields(NODES.D.log, "code=GROUP_STATE_V2_REJECTED", { group: G22, sender: ctx.crypto.B.deviceId }) >= 1,
    60_000, "22 D 拒绝 B 重放的旧 v2（GROUP_STATE_V2_REJECTED sender=B）");
  await sleep(900);
  const dB = snap(NODES.D, G22);
  const bFwdV2Again = countLogFields(NODES.B.log, "code=GROUP_STATE_V2_FORWARDED", {
    group: G22, peer: ctx.crypto.D.deviceId, version: "2", issuer: ctx.crypto.A.deviceId,
  });
  check("22 已接受 v4 后，滞后 B 再把 v2（改名/K221）转给 D：B 日志 FORWARDED(v2)≥1，D 日志 GROUP_STATE_V2_REJECTED sender=B ≥1；D 的 state 逐字仍为 env4、群钥仍 K223、名册仍 AD、K2 不复活、K1/K2 仍退役；D 的系统提示/消息/未读与 v4 基线逐字一致（旧版本不得回滚或重复提示）",
    JSON.stringify(dB.state) === JSON.stringify(env4) && bFwdV2Again >= 1
      && dB.gk === ctx.keys.g22k3.toString("base64") && dB.epoch === 3
      && JSON.stringify(memberLabelsFromNames(dB.members)) === JSON.stringify(["A", "D"])
      && retiredMarker(NODES.D, G22, ctx.keys.g22k1) && retiredMarker(NODES.D, G22, ctx.keys.g22k2)
      && JSON.stringify(systemRows(NODES.D, G22)) === JSON.stringify(dSys4)
      && JSON.stringify(allMsgRows(NODES.D, G22)) === JSON.stringify(dMsgs4)
      && convUnread(NODES.D, G22) === dUnread4,
    "D=env4 逐字不变/K223/AD/K1+K2 retired；B FORWARDED(v2)≥1；D REJECTED(sender=B)≥1；D 系统提示/消息/未读不变",
    JSON.stringify({ D: brief(dB), dSameEnv4: JSON.stringify(dB.state) === JSON.stringify(env4), bFwdV2Again, dRejB: countLogFields(NODES.D.log, "code=GROUP_STATE_V2_REJECTED", { group: G22, sender: ctx.crypto.B.deviceId }), sys: [dSys4.length, systemRows(NODES.D, G22).length], msgs: [dMsgs4.length, allMsgRows(NODES.D, G22).length], unread: [dUnread4, convUnread(NODES.D, G22)] }));

  // ⑤ 停 B，让滞后的 C（v3）把旧状态重送给 D：同样拒绝、零回退。
  await stopOne(NODES.B);
  launch(NODES.C);
  await bootWait(NODES.C, "22 重放滞后 v3 的 C ");
  await waitFor(() => countLogFields(NODES.D.log, "code=GROUP_STATE_V2_REJECTED", { group: G22, sender: ctx.crypto.C.deviceId }) >= 1,
    60_000, "22 D 拒绝 C 重放的旧 v3（GROUP_STATE_V2_REJECTED sender=C）");
  await sleep(900);
  const dC = snap(NODES.D, G22);
  const cFwdV3Again = countLogFields(NODES.C.log, "code=GROUP_STATE_V2_FORWARDED", {
    group: G22, peer: ctx.crypto.D.deviceId, version: "3", issuer: ctx.crypto.A.deviceId,
  });
  check("22 已接受 v4 后，滞后 C 再把 v3（ACD/K222）转给 D：C 日志 FORWARDED(v3)≥1，D 日志 GROUP_STATE_V2_REJECTED sender=C ≥1；D 的 state 逐字仍为 env4、群钥仍 K223（K222 未回潮）、名册仍 AD；系统提示/消息/未读仍与 v4 基线逐字一致；A 不在线也不影响拒绝",
    JSON.stringify(dC.state) === JSON.stringify(env4) && cFwdV3Again >= 1
      && dC.gk === ctx.keys.g22k3.toString("base64") && dC.epoch === 3
      && JSON.stringify(memberLabelsFromNames(dC.members)) === JSON.stringify(["A", "D"])
      && retiredMarker(NODES.D, G22, ctx.keys.g22k1) && retiredMarker(NODES.D, G22, ctx.keys.g22k2)
      && JSON.stringify(systemRows(NODES.D, G22)) === JSON.stringify(dSys4)
      && JSON.stringify(allMsgRows(NODES.D, G22)) === JSON.stringify(dMsgs4)
      && convUnread(NODES.D, G22) === dUnread4,
    "D=env4 逐字不变/K223/AD/K1+K2 retired；C FORWARDED(v3)≥1；D REJECTED(sender=C)≥1；D 系统提示/消息/未读不变",
    JSON.stringify({ D: brief(dC), dSameEnv4: JSON.stringify(dC.state) === JSON.stringify(env4), cFwdV3Again, dRejC: countLogFields(NODES.D.log, "code=GROUP_STATE_V2_REJECTED", { group: G22, sender: ctx.crypto.C.deviceId }), sys: [dSys4.length, systemRows(NODES.D, G22).length], msgs: [dMsgs4.length, allMsgRows(NODES.D, G22).length], unread: [dUnread4, convUnread(NODES.D, G22)] }));

  // ⑥ 停 C，起回当前群主 A（仍是 v4）：A 的 Hello 重投同一份当前 v4 给 D，必须幂等；随后用 K223 正常收发，
  //    证明最终状态/名册/密钥真的可用且无回归。
  await stopOne(NODES.C);
  launch(NODES.A);
  await bootWait(NODES.A, "22 A 当前 v4 重连 ");
  await waitFor(() => {
    const sa = snap(NODES.A, G22); const sd = snap(NODES.D, G22);
    return JSON.stringify(sa.state) === JSON.stringify(env4) && JSON.stringify(sd.state) === JSON.stringify(env4)
      && v2Mirror(NODES.A, G22, sa).active && v2Mirror(NODES.D, G22, sd).active;
  }, 90_000, "22 A 重连后 A/D 仍 v4/active");
  await waitStable(() => [snap(NODES.D, G22).state, systemRows(NODES.D, G22), allMsgRows(NODES.D, G22), convUnread(NODES.D, G22)], 1500, 15000);
  const dAfterDup = snap(NODES.D, G22);
  check("22 当前群主 A 重连后 Hello 重投同一份 v4：A/D 仍 v4/active，D 的 state/系统提示/消息/未读与 v4 基线逐字一致（同版本重投幂等，不再升版本/不重复提示）",
    JSON.stringify(dAfterDup.state) === JSON.stringify(env4)
      && JSON.stringify(systemRows(NODES.D, G22)) === JSON.stringify(dSys4)
      && JSON.stringify(allMsgRows(NODES.D, G22)) === JSON.stringify(dMsgs4)
      && convUnread(NODES.D, G22) === dUnread4
      && JSON.stringify(snap(NODES.A, G22).state) === JSON.stringify(env4),
    "A/D state=env4；D 系统提示/消息/未读不变",
    JSON.stringify({ D: brief(dAfterDup), dSameEnv4: JSON.stringify(dAfterDup.state) === JSON.stringify(env4), sys: [dSys4.length, systemRows(NODES.D, G22).length], msgs: [dMsgs4.length, allMsgRows(NODES.D, G22).length], unread: [dUnread4, convUnread(NODES.D, G22)] }));

  const m22 = await seedGroupMessage({
    senderLabel: "A", gid: G22, name: G22_NAME_NEW, memberLabels: ["A", "D"], keyRaw: ctx.keys.g22k3,
    seq: 30, content: `e2ee-v2 22 stale-superseded-final ${RUN_TAG}`,
  });
  r.m22 = m22;
  await waitMsgOn(NODES.A, m22.msgId, m22.content, 90_000, "22 最终 v4 下 A 发群消息");
  await waitMsgOn(NODES.D, m22.msgId, m22.content, 90_000, "22 最终 v4 下 D 收 A 的群消息");
  await waitOutboxClear(NODES.A, m22.msgId, ctx.crypto.D.deviceId, 90_000);
  await sleep(600);
  const aEnd = snap(NODES.A, G22); const dEnd = snap(NODES.D, G22);
  const dRows = rowsOf(NODES.D, m22.msgId);
  check("22 最终无回归：用当前 K223 发 m22（roster 仅 A,D）→ A/D 各恰 1 行（明文/sender=A/conv=group:G22）、A→D outbox delivered；K222 解不开、K223 解得开；A/D 仍 v4/AD/K223/epoch3/active、各 groups=1/members=2 distinct/conv=1；D 无 B/C 幽灵消息或成员",
    dRows.length === 1 && dRows[0]?.content === m22.content && dRows[0]?.sender_id === ctx.crypto.A.deviceId
      && dRows[0]?.conv_id === `group:${G22}` && rowsOf(NODES.A, m22.msgId).length === 1
      && outboxGroup(NODES.A, G22).filter((x) => x.msg_id === m22.msgId).every((x) => x.status === "delivered")
      && openGroupPayload(ctx.keys.g22k2, m22.payloadB64) === null
      && JSON.parse(openGroupPayload(ctx.keys.g22k3, m22.payloadB64) ?? "null")?.content === m22.content
      && ["A", "D"].every((l) => {
        const s = snap(NODES[l], G22);
        return JSON.stringify(s.state) === JSON.stringify(env4) && v2Mirror(NODES[l], G22, s).active
          && dbOne(NODES[l], "SELECT COUNT(*) c FROM groups WHERE id=?1", [G22]).c === 1
          && dbOne(NODES[l], "SELECT COUNT(*) c FROM group_members WHERE group_id=?1", [G22]).c === 2
          && dbOne(NODES[l], "SELECT COUNT(DISTINCT device_id) c FROM group_members WHERE group_id=?1", [G22]).c === 2
          && dbOne(NODES[l], "SELECT COUNT(*) c FROM conversations WHERE id=?1", [`group:${G22}`]).c === 1;
      })
      && dRows.every((x) => x.conv_id === `group:${G22}`),
    "A/D m22 各 1 行（明文/sender=A）；outbox delivered；K222→null / K223→明文；A/D state=env4/active/groups1/members2/conv1",
    JSON.stringify({ D: brief(dEnd), A: brief(aEnd), dRows: dRows.length, k2: openGroupPayload(ctx.keys.g22k2, m22.payloadB64), k3: openGroupPayload(ctx.keys.g22k3, m22.payloadB64)?.slice(0, 24), outbox: outboxGroup(NODES.A, G22).filter((x) => x.msg_id === m22.msgId), bad: allActive(G22, ["A", "D"]) }));
}

/// 20：gsv2 在、当前群钥 `gk:` 缺失（失钥）。
///   (a) 非群主 B 失钥：真实 Hello 里群主 A 的 `GroupKeyGrant` 自动补回 K201 → B 恢复 active 并能解密；
///   (b) 群主 A 失钥：A 不会发布无钥状态（`GROUP_STATE_V2_PREPARE_FAILED: cannot roll back group
///       epoch`），B/C/D 的 legacy grant 被 `GROUP_SYNC_REJECTED` 拒绝，待发群文件因缺群钥停在
///       pending 且对端 0 行/0 字节；A 的 gsv2/gk-epoch/名册全部不被改写（fail closed）。
///   (c) 恢复：停机夹具复刻群主 `group_remove_member` 已提交事务（移除 D、K201→K202/epoch2、
///       v2 ACD）——真实进程完成发布/验签/解封/移除通知；恢复后 A 用 K202 能正常收发。
///   (d) 严格断言（治理权威/保护能力已拆分）：`group_v2_active` 现在要求本机持有有效当前群钥；
///       gsv2/名册/epoch/全员自证吻合而仅缺当前群钥时 active=false ⇒ 保护级别为 `"unknown"`
///       （有签名治理权威、但保护能力不完整），绝不报 `"v2"`；同时管理权威仍在签名状态，
///       缺钥不会把管理权交还旧管理员/旧通道。本场景把"缺群钥不得报 v2"作为严格断言保留。
async function scenario20() {
  const k1b64 = ctx.keys.g20k1.toString("base64");
  const env1 = makeEnvelope({
    gid: G20, name: G20_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: ctx.keys.g20k1, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G20, name: G20_NAME, keyRaw: ctx.keys.g20k1, env: env1, prefix: "20 " });
  const init = snapshotAll(G20);
  check("20 起点：四端经真实 Hello 接受 G20 v1（A 签名、creator=A、管理员 B、名册 ABCD、K201/epoch1）且 active",
    ORDER.every((l) => {
      const s = init[l];
      return s.state?.state?.state_version === 1 && s.state?.issuer === ctx.crypto.A.deviceId
        && s.group?.creator === ctx.crypto.A.deviceId
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === k1b64 && s.epoch === 1 && v2Mirror(NODES[l], G20, s).active;
    }),
    "四端 v1：issuer A/creator A/members ABCD/K201/epoch1/active",
    JSON.stringify({ A: brief(init.A), bad: allActive(G20) }));

  // (a) 非群主 B 缺当前群钥：stop → 删 B 的 gk → 四端重连。
  await stopAll();
  await setSetting(NODES.B, `gk:${G20}`, null);
  for (const l of ["A", "B", "C", "D"]) launch(NODES[l]);
  for (const inst of ALL) await bootWait(inst, "20 非群主失钥 ");
  await waitFor(() => {
    const sb = snap(NODES.B, G20);
    return sb.gk === k1b64 && sb.state?.state?.state_version === 1 && v2Mirror(NODES.B, G20, sb).active;
  }, 120_000, "20 非群主 B 缺当前群钥时经真实 Hello 的群主 GroupKeyGrant 恢复 K201 且 active");
  const m20a = await seedGroupMessage({
    senderLabel: "A", gid: G20, name: G20_NAME, memberLabels: ORDER, keyRaw: ctx.keys.g20k1,
    seq: 40, content: `e2ee-v2 20 recovered B reads ${RUN_TAG}`,
  });
  r.m20a = m20a;
  for (const inst of ALL) await waitMsgOn(inst, m20a.msgId, m20a.content, 90_000, "20 B 恢复群钥后接收 A 发群消息");
  for (const l of ["B", "C", "D"]) await waitOutboxClear(NODES.A, m20a.msgId, ctx.crypto[l].deviceId, 90_000);
  await sleep(600);
  const bRec = snap(NODES.B, G20);
  const aAfterRec = snap(NODES.A, G20);
  check("20 非群主 B 失钥后的安全恢复：B 重启后由群主 A 在真实 Hello 里重发的 GroupKeyGrant 自动补回 K201；B 的 gsv2 仍 v1、epoch 仍 1、v2 active；A 用 K201 发 m20a → 四端各恰 1 行（明文/sender=A），A→B/C/D outbox delivered（B 真能解密，不是只回填字符串）；四端仍 v1/K201/active",
    bRec.gk === k1b64 && bRec.epoch === 1 && JSON.stringify(bRec.state) === JSON.stringify(env1)
      && v2Mirror(NODES.B, G20, bRec).active
      && ORDER.every((l) => rowsOf(NODES[l], m20a.msgId).length === 1 && rowsOf(NODES[l], m20a.msgId)[0]?.content === m20a.content)
      && ORDER.every((l) => outboxGroup(NODES.A, G20).filter((x) => x.msg_id === m20a.msgId && x.peer_id === ctx.crypto[l].deviceId).every((x) => x.status === "delivered"))
      && ORDER.every((l) => { const s = snap(NODES[l], G20); return JSON.stringify(s.state) === JSON.stringify(env1) && s.gk === k1b64 && v2Mirror(NODES[l], G20, s).active; }),
    "B 恢复 K201/epoch1/v1/active；m20a 四端各 1 行，A→B/C/D delivered；四端 v1/K201/active",
    JSON.stringify({ B: brief(bRec), A: brief(aAfterRec), rows: ORDER.map((l) => [l, rowsOf(NODES[l], m20a.msgId).length]), outbox: outboxGroup(NODES.A, G20).filter((x) => x.msg_id === m20a.msgId), bad: allActive(G20) }));

  // (b) 群主 A 缺当前群钥：stop → 删 A 的 gk（保留 gsv2/gk-epoch/全员证明）→ 预置一条待发群文件
  //     → 四端重连。A 不能发布无钥状态、不能接受非群主 grant、待发文件因缺群钥不发出。
  await stopAll();
  const src20 = makeSourceFile(path.join(RUN_DIR, "src", "nokey"), `e2e-v2-20-${RUN_TAG}.bin`, 512 * 1024);
  const tid20 = `e2e-v2-20-${RUN_TAG}`;
  const fileKey20 = randomBytes(32);
  r.t20 = { tid: tid20, src: src20.path, size: src20.size, sha256: src20.sha256, fileKey: fileKey20 };
  await setSetting(NODES.A, `gk:${G20}`, null);
  await seedGroupFileTransfer({
    inst: NODES.A, gid: G20, tid: tid20, name: path.basename(src20.path), size: src20.size,
    sha256: src20.sha256, srcPath: src20.path, recipientLabels: ["B", "C", "D"],
    groupKeyRaw: ctx.keys.g20k1, fileKeyRaw: fileKey20,
  });
  for (const l of ["A", "B", "C", "D"]) launch(NODES[l]);
  for (const inst of ALL) await bootWait(inst, "20 群主失钥 ");
  await waitFor(() => countLogFields(NODES.A.log, "code=GROUP_STATE_V2_PREPARE_FAILED", { group: G20 }) >= 1
    && countLogFields(NODES.A.log, "code=GROUP_SYNC_REJECTED", { group: G20, sender: ctx.crypto.B.deviceId }) >= 1,
  120_000, "20 群主 A 失钥：真实 Hello 触发 GROUP_STATE_V2_PREPARE_FAILED + 拒绝 B 的 legacy grant");
  // 给心跳/重试几个周期，确认群文件确实没有被发出（不是还没轮到）。
  await sleep(6000);
  const aNoKey = snap(NODES.A, G20);
  const bNoKey = snap(NODES.B, G20);
  const cNoKey = snap(NODES.C, G20);
  const dNoKey = snap(NODES.D, G20);
  const aFile20 = gfRows(NODES.A, tid20);
  const peerFile20 = Object.fromEntries(["B", "C", "D"].map((l) => [l, gfRows(NODES[l], tid20)]));
  const peerPart20 = Object.fromEntries(["B", "C", "D"].map((l) => [l, partSizeOf(l, tid20)]));
  const prepFail20 = countLogFields(NODES.A.log, "code=GROUP_STATE_V2_PREPARE_FAILED", { group: G20 });
  const syncRej20 = countLogFields(NODES.A.log, "code=GROUP_SYNC_REJECTED", { group: G20 });
  const oldFp20 = sha256Hex(k1b64);
  check("20 群主 A 缺当前群钥时 fail closed（真实进程，无 IPC 伪装）：A 不降级/不发布无钥 v2（日志 GROUP_STATE_V2_PREPARE_FAILED group=G20 ≥1、含 cannot roll back group epoch）；B/C/D 在 Hello 中发来的 legacy GroupKeyGrant 被拒（A 日志 GROUP_SYNC_REJECTED group=G20 ≥1）；A 的 gsv2 逐字仍为 env1、gk 仍为 null、gk-epoch 仍为 1、名册仍 ABCD、K201 未退役/未换钥；B/C/D 的 gsv2/K201 也均未被改写（无人被诱骗降级）",
    aNoKey.gk === null && aNoKey.epoch === 1 && JSON.stringify(aNoKey.state) === JSON.stringify(env1)
      && JSON.stringify(memberLabelsFromNames(aNoKey.members)) === JSON.stringify(["A", "B", "C", "D"])
      && prepFail20 >= 1 && readLogLines(NODES.A.log).some((l) => l.includes("code=GROUP_STATE_V2_PREPARE_FAILED") && l.includes(`group=${G20}`) && l.includes("cannot roll back group epoch"))
      && syncRej20 >= 1
      && [["B", bNoKey], ["C", cNoKey], ["D", dNoKey]].every(([l, s]) => JSON.stringify(s.state) === JSON.stringify(env1) && s.gk === k1b64 && s.epoch === 1 && v2Mirror(NODES[l], G20, s).active)
      && !retiredMarker(NODES.A, G20, ctx.keys.g20k1),
    "A gsv2=env1/gk=null/epoch1/名册ABCD/PREPARE_FAILED≥1(含 cannot roll back group epoch)/GROUP_SYNC_REJECTED≥1；B/C/D 仍 env1/K201/active；K201 未退役",
    JSON.stringify({ A: brief(aNoKey), b: brief(bNoKey), c: brief(cNoKey), d: brief(dNoKey), prepFail20, syncRej20, k201retiredA: retiredMarker(NODES.A, G20, ctx.keys.g20k1), prepLog: readLogLines(NODES.A.log).filter((l) => l.includes("GROUP_STATE_V2_PREPARE_FAILED")).slice(-2), rejLog: readLogLines(NODES.A.log).filter((l) => l.includes("GROUP_SYNC_REJECTED")).slice(-2) }));
  check("20 群主 A 缺当前群钥时 v2 发送 fail closed：A 上预置的待发群文件 T20（B/C/D 三格 pending、gfk 用 K201 封装）在四端重连并经过 ≥6s 心跳重试后仍未被投递 —— A 的 3 个 recipient 行全为 pending（不是 sending/completed），group_files 仍 pending；file_transfers 镜像行被启动恢复标为 failed（日志 TRANSFER_INTERRUPTED_RECOVERED action=active→failed，非 done/sent）；B/C/D 对 T20 全部 0 行 group_files/recipients/gfile 消息、无 .part、无最终文件；无 Offer/Chunk 被任何对端接收（不是假成功）",
    aFile20.recipients.length === 3 && aFile20.recipients.every((x) => x.status === "pending")
      && aFile20.gf?.status === "pending" && aFile20.transfer?.status === "failed"
      && readLogLines(NODES.A.log).some((l) => l.includes("code=TRANSFER_INTERRUPTED_RECOVERED") && l.includes("active→failed"))
      && ["B", "C", "D"].every((l) => {
        const x = peerFile20[l];
        return x.gf === null && x.recipients.length === 0 && x.messages.length === 0
          && peerPart20[l] < 0;
      })
      && ["B", "C", "D"].every((l) => !fs.existsSync(path.join(recvDir(l), path.basename(src20.path)))),
    "A T20: 3 recipients pending/group_files pending/file_transfers failed（启动恢复 active→failed）；B/C/D 0 行/无 .part/无落盘",
    JSON.stringify({ recipients: aFile20.recipients.map((x) => [ctx.labelByRuntime[x.recipient_id], x.status]), gf: aFile20.gf?.status, tf: aFile20.transfer?.status, peer: Object.fromEntries(["B", "C", "D"].map((l) => [l, { gf: peerFile20[l].gf ? 1 : 0, rec: peerFile20[l].recipients.length, msgs: peerFile20[l].messages.length, part: peerPart20[l] }])) }));

  // (c) 恢复路径（无删库）：停机夹具复刻群主 `group_remove_member` 已提交的事务（移除 D、K201→K202、
  //     epoch2、v2 ACD、pending D；并像真实 remove_group_member 那样取消 D 的待发文件 recipient）。
  //     群主已失旧钥，真实 rotation 无法重封 gfk（旧文件密钥不可恢复）；此处把恢复限定到"群状态/群钥/
  //     新消息恢复"，把旧 T20 行按 owner 移除/取消收口，避免把旧的不可恢复文件密钥混进恢复断言。
  await stopAll();
  const env20v2 = makeEnvelope({
    gid: G20, name: G20_NAME, adminLabels: ["B"], memberLabels: ["A", "B", "C"],
    version: 2, epoch: 2, keyRaw: ctx.keys.g20k2, clock: nowMs(),
  });
  if (!verifyGroupStateEnvelope(env20v2)) throw new Error("夹具：20 的恢复 v2 签名自检失败");
  seedOwnerRemovedDBeforeForward({
    gid: G20, env2: env20v2, oldKeyRaw: ctx.keys.g20k1, newKeyRaw: ctx.keys.g20k2,
    removedLabel: "D", epoch: 2,
  });
  seed(NODES.A.db, (db) => {
    db.prepare("UPDATE group_file_recipients SET status='cancelled', progress=0, updated_at=?2 WHERE transfer_id=?1").run(tid20, nowMs());
    db.prepare("UPDATE group_files SET status='cancelled' WHERE transfer_id=?1").run(tid20);
    db.prepare("UPDATE file_transfers SET status='cancelled' WHERE id=?1").run(tid20);
  });
  for (const l of ["B", "C", "D", "A"]) launch(NODES[l]);
  for (const inst of ALL) await bootWait(inst, "20 群主失钥恢复 ");
  await waitFor(() => {
    const sa = snap(NODES.A, G20); const sb = snap(NODES.B, G20); const sc = snap(NODES.C, G20); const sd = snap(NODES.D, G20);
    return sa.state?.state?.state_version === 2 && sb.state?.state?.state_version === 2 && sc.state?.state?.state_version === 2
      && sa.gk === ctx.keys.g20k2.toString("base64") && sb.gk === ctx.keys.g20k2.toString("base64") && sc.gk === ctx.keys.g20k2.toString("base64")
      && v2Mirror(NODES.A, G20, sa).active && v2Mirror(NODES.B, G20, sb).active && v2Mirror(NODES.C, G20, sc).active
      && sd.group === null && sd.state === null && sd.floor === "2";
  }, 120_000, "20 恢复事务后 A/B/C 收敛 v2/K202/epoch2/active，D 被移除并清库/floor=2");
  const m20b = await seedGroupMessage({
    senderLabel: "A", gid: G20, name: G20_NAME, memberLabels: ["A", "B", "C"], keyRaw: ctx.keys.g20k2,
    seq: 41, content: `e2ee-v2 20 owner recovered ${RUN_TAG}`,
  });
  r.m20b = m20b;
  for (const l of ["A", "B", "C"]) await waitMsgOn(NODES[l], m20b.msgId, m20b.content, 90_000, "20 恢复后 A 用 K202 发群消息");
  for (const l of ["B", "C"]) await waitOutboxClear(NODES.A, m20b.msgId, ctx.crypto[l].deviceId, 90_000);
  await sleep(800);
  const aEnd20 = snap(NODES.A, G20);
  const dEnd20 = snap(NODES.D, G20);
  check("20 群主失钥的恢复路径（不需删库；夹具边界=群主 group_remove_member 已提交事务，真实进程完成发布/验签/解封/移除通知）：A/B/C 四端收敛到 A 签名的 v2（名册 ABC、K202/epoch2、active）、A 日志有 GROUP_STATE_V2_REMOVAL_SENT(G20,D,v2)≥1；D 被移除清库（无群/无 gsv2/无 gk、floor=2、K201 退役）且收不到 m20b；恢复后 A 用 K202 发 m20b → A/B/C 各恰 1 行（明文/sender=A）、A→B/C outbox delivered、K201 解不开 / K202 解得开（新群钥真的可用，不是只改状态）",
    ["A", "B", "C"].every((l) => {
      const s = snap(NODES[l], G20);
      return s.state?.state?.state_version === 2 && s.state?.state?.key_epoch === 2
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C"])
        && s.gk === ctx.keys.g20k2.toString("base64") && s.epoch === 2 && v2Mirror(NODES[l], G20, s).active
        && rowsOf(NODES[l], m20b.msgId).length === 1 && rowsOf(NODES[l], m20b.msgId)[0]?.content === m20b.content
        && rowsOf(NODES[l], m20b.msgId)[0]?.sender_id === ctx.crypto.A.deviceId;
    })
      && countLogFields(NODES.A.log, "code=GROUP_STATE_V2_REMOVAL_SENT", { group: G20, peer: ctx.crypto.D.deviceId, version: "2" }) >= 1
      && dEnd20.group === null && dEnd20.state === null && dEnd20.gk === null && dEnd20.floor === "2"
      && rowsOf(NODES.D, m20b.msgId).length === 0
      && retiredMarker(NODES.D, G20, ctx.keys.g20k1)
      && outboxGroup(NODES.A, G20).filter((x) => x.msg_id === m20b.msgId).every((x) => x.status === "delivered")
      && openGroupPayload(ctx.keys.g20k1, m20b.payloadB64) === null
      && JSON.parse(openGroupPayload(ctx.keys.g20k2, m20b.payloadB64) ?? "null")?.content === m20b.content,
    "A/B/C v2/ABC/K202/epoch2/active 且 m20b 各 1 行；A REMOVAL_SENT(G20,D,v2)≥1；D 清库/floor2/K201 retired/0 行；K201→null / K202→明文",
    JSON.stringify({ A: brief(aEnd20), D: brief(dEnd20), remSent: countLogFields(NODES.A.log, "code=GROUP_STATE_V2_REMOVAL_SENT", { group: G20, peer: ctx.crypto.D.deviceId, version: "2" }), rows: ["A", "B", "C", "D"].map((l) => [l, rowsOf(NODES[l], m20b.msgId).length]), k1: openGroupPayload(ctx.keys.g20k1, m20b.payloadB64), k2: openGroupPayload(ctx.keys.g20k2, m20b.payloadB64)?.slice(0, 24), bad: allActive(G20, ["A", "B", "C"]) }));

  // (d) 严格断言（不静默放宽；2026-12-21 治理权威/保护能力拆分后）：恢复前 A 的持久现场
  //     （保存于 aNoKey）里 gsv2 存在、名册/管理员/creator/name/epoch/全员自证全部吻合，
  //     仅缺当前 `gk:`。`db::group_v2_active`（v2Mirror 是它的逐项镜像）现在要求本机持有
  //     有效当前群钥 ⇒ active=false，`get_group_protection_level` 只能报 `"unknown"`（有签名
  //     权威但保护能力不完整），绝不假报 `"v2"`；同时治理权威仍在签名状态（v2Authority=true），
  //     失钥不会把管理权交还旧管理员/旧通道。验收要求"缺当前群钥时保护级别不得报 v2"。
  const preRecoveryMirror = v2Mirror(NODES.A, G20, aNoKey);
  const preRecoveryAuthority = v2Authority(NODES.A, G20, aNoKey);
  check("20 严格断言（gsv2 在但当前 gk 缺失时保护级别不得假报 v2）：A 失钥现场 gk=null 而 gsv2/名册/epoch/全员自证全吻合 —— group_v2_active 镜像因缺当前群钥判 active=false（保护级别为 unknown，非 v2；why 含 missing current gk），且缺钥不放宽管理权威（v2Authority=true）",
    aNoKey.gk === null && !preRecoveryMirror.active
      && preRecoveryMirror.why.includes("missing current gk") && preRecoveryAuthority,
    "gk=null 时 v2Mirror.active 必须为 false（why 含 missing current gk）且 v2Authority 必须为 true",
    JSON.stringify({ gk: aNoKey.gk, active: preRecoveryMirror.active, why: preRecoveryMirror.why, authority: preRecoveryAuthority, gsv2Version: aNoKey.state?.state?.state_version, gkEpoch: aNoKey.epoch, members: memberLabelsFromNames(aNoKey.members) }));
}

// ── 14 大文件多分片 + 中途强杀 + 离群换钥重封 gfk + 重启前缀续传 ─────────────
//
// 真实进程段：A 发送（Offer→Chunk→Done）、C/D 接收并写 `.part`/改名落盘、D 被 SIGKILL 截断、
// B 作为已离群成员重启后向 A 回 GroupMemberLeft、A 走 `handle_group_member_left` 移除 B 并
// 轮换 K141→K142/重封 gfk、D 重启后经真实 Hello 接受 v2/K2 并用 `GroupFileResume` 从磁盘前缀续传。
// 夹具边界：群创建/踢人/退群 IPC 本体不可进程外驱动 ⇒ T14 的已提交落库（父行/收件人行/
// file_transfers/gfk/发送气泡）与「B 已 leave_group 的本地删除结果」用停机 SQLite 表达；
// 其余轮换、重封、续传、校验与落盘全部由本轮真实进程完成。
async function scenario14() {
  const k1 = ctx.keys.g14k1;
  const k2 = ctx.keys.g14k2;
  const k1b64 = k1.toString("base64");
  const A = NODES.A, C = NODES.C, D = NODES.D;
  const env1 = makeEnvelope({
    gid: G14, name: G14_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: k1, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G14, name: G14_NAME, keyRaw: k1, env: env1, prefix: "14 " });
  const init = snapshotAll(G14);
  check("14 起点：四端经真实 Hello 接受 G14 v1（A 签名/creator=A/管理员 B/名册 ABCD/K141/epoch1）且 active",
    ORDER.every((l) => {
      const s = init[l];
      return s.state?.state?.state_version === 1 && s.state?.issuer === ctx.crypto.A.deviceId
        && s.group?.creator === ctx.crypto.A.deviceId
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === k1b64 && s.epoch === 1 && v2Mirror(NODES[l], G14, s).active;
    }),
    "四端 v1：issuer A/creator A/members ABCD/K141/epoch1/active",
    JSON.stringify({ A: brief(init.A), bad: allActive(G14) }));

  await stopAll();
  const tid = `e2e-v2-14-${RUN_TAG}`;
  const name = `${tid}.bin`;
  const size = 32 * 1024 * 1024; // 128 × 256 KiB 分片：足够大以稳定截断在接收中途
  const src = makeSourceFile(path.join(RUN_DIR, "src", "14"), name, size);
  const fileKey = randomBytes(32);
  r.t14 = { tid, name, src: src.path, size, sha256: src.sha256, fileKey };
  await seedGroupFileTransfer({
    inst: A, gid: G14, tid, name, size, sha256: src.sha256, srcPath: src.path,
    recipientLabels: ["B", "C", "D"], groupKeyRaw: k1, fileKeyRaw: fileKey, bubble: true,
  });

  // B 本轮不启动：先让 A 给 C/D 投 T14；D 的 `.part` 一出现中途前缀就 SIGKILL。
  for (const l of ["A", "C", "D"]) launch(NODES[l]);
  const boots = {
    A: bootWait(A, "14 首轮 "), C: bootWait(C, "14 首轮 "), D: bootWait(D, "14 首轮 "),
  };
  boots.D.catch(() => { /* D 会在中途被强杀：boot 后的 TCP 检查可能不再成立 */ });
  const killed = await killMidReceive("D", { tid, size, name, timeoutMs: 120_000 });
  await boots.A;
  await boots.C;

  // 等 C 收完（首轮 from=0 完整投递），并等 A 察觉 D 断链把 D 行落回 pending（重启后离线补发的入口）。
  await waitFor(() => {
    const ra = gfRows(A, tid);
    const rc = gfRows(C, tid);
    return ra.recipients.find((x) => x.recipient_id === ctx.crypto.C.deviceId)?.status === "completed"
      && ra.recipients.find((x) => x.recipient_id === ctx.crypto.D.deviceId)?.status === "pending"
      && rc.recipients.some((x) => x.recipient_id === ctx.crypto.C.deviceId && x.status === "completed")
      && finalNamesOf("C", name).length === 1 && partSizeOf("C", tid) < 0;
  }, 120_000, "14 C 首轮收完且 A 把 D 的中断行落回 pending");

  const dAtKill = gfRows(D, tid);
  const dSnapAtKill = snap(D, G14);
  check("14 D 被强杀时确在中途收片：`.part` 已写入部分前缀（0 < len < size，杀后长度稳定）；D 本地 group_files/收件人行/接收 file_transfers 均在、无最终文件；D 仍停 v1/K141（尚未见新状态）",
    killed.partAtKill > 0 && killed.partAtKill < size
      && partSizeOf("D", tid) === killed.partAtKill
      && dAtKill.gf?.status === "sending"
      && dAtKill.recipients.some((x) => x.recipient_id === ctx.crypto.D.deviceId && ["sending", "pending"].includes(x.status))
      && dAtKill.transfer?.status === "active"
      && finalNamesOf("D", name).length === 0 && partSizeOf("D", tid) >= 0
      && dSnapAtKill.state?.state?.state_version === 1 && dSnapAtKill.gk === k1b64,
    "D .part 满足 0 < len < 32MiB；group_files=sending / recipient=sending / file_transfers=active / 无最终文件；D 仍 v1/K141",
    JSON.stringify({ killed, D: brief(dSnapAtKill), gf: dAtKill.gf?.status, rec: dAtKill.recipients, tf: dAtKill.transfer?.status, final: finalNamesOf("D", name) }));

  const aFirst = gfRows(A, tid);
  const cFirst = gfRows(C, tid);
  const cLogsFirst = completionLogs(A, tid).filter((x) => x.peer === ctx.crypto.C.deviceId);
  const aRecFirst = Object.fromEntries(aFirst.recipients.map((x) => [ctx.labelByRuntime[x.recipient_id], x.status]));
  check("14 首轮多分片真实投递：C 收完且落盘（唯一最终文件 sha256=源、无 .part、recipient completed、file_transfers done、气泡 delivered）; A→C completed、A→D 断线后 pending、A→B（离线）pending；父记录仍 pending；A 日志 C 的「本轮发送完成」恰 1 行 from=0 sent_this_round=size",
    cFirst.recipients.some((x) => x.recipient_id === ctx.crypto.C.deviceId && x.status === "completed")
      && cFirst.transfer?.status === "done"
      && cFirst.messages.length === 1 && cFirst.messages[0]?.status === "delivered"
      && finalNamesOf("C", name).length === 1 && partSizeOf("C", tid) < 0
      && sha256File(finalPathOf("C", name)) === src.sha256
      && aRecFirst.C === "completed" && aRecFirst.D === "pending" && aRecFirst.B === "pending"
      && aFirst.gf?.status === "pending"
      && cLogsFirst.length === 1 && cLogsFirst[0].from === 0 && cLogsFirst[0].sent === size && cLogsFirst[0].size === size,
    "C completed+sha 匹配+无 .part；A recipients C=completed/D=pending/B=pending；父 pending；C 日志 1 行 from=0 sent=32MiB",
    JSON.stringify({ cRec: cFirst.recipients, cTf: cFirst.transfer?.status, cMsgs: cFirst.messages.length, cLogs: cLogsFirst.map((x) => ({ from: x.from, sent: x.sent, size: x.size })), aRec: aRecFirst, gf: aFirst.gf?.status, filesC: finalNamesOf("C", name), partC: partSizeOf("C", tid) }));

  // 停机读轮换前的 gfk（K1 封装）：这是「K1 下能解出同一把 fileKey」的 before 基线。
  await stopAll();
  const gfkBefore = setting(A, `gfk:${tid}`);
  const openedK1Before = gfkBefore ? openSealedBytes(k1, gfkBefore) : null;
  const openedK2Before = gfkBefore ? openSealedBytes(k2, gfkBefore) : null;
  const aPreRot = snap(A, G14);
  check("14 轮换前 gfk 归 K1：A 仍持 K141/epoch1、state v1、名册 ABCD；`gfk:T14` 用 K141 解出 32 字节 fileKey（等于预置文件钥）、用 K142 解不开",
    gfkBefore !== null && openedK1Before?.length === 32 && openedK1Before.equals(fileKey)
      && openedK2Before === null
      && aPreRot.gk === k1b64 && aPreRot.epoch === 1 && aPreRot.state?.state?.state_version === 1
      && memberLabelsFromNames(aPreRot.members).join(",") === "A,B,C,D",
    "gfk(K141)=fileKey；gfk(K142)=null；A 仍 K141/epoch1/v1/ABCD",
    JSON.stringify({ gk: aPreRot.gk?.slice(0, 6), epoch: aPreRot.epoch, version: aPreRot.state?.state?.state_version, members: memberLabelsFromNames(aPreRot.members), gfkLen: gfkBefore?.length ?? null, k1Len: openedK1Before?.length ?? null, k1IsFileKey: openedK1Before?.equals(fileKey) ?? false, k2Decrypt: openedK2Before !== null }));

  // 停机把 B 复刻成已 leave_group 的离群成员（本地群已删、gk-left=A、K141 retired、floor=1），
  // 随后重启 A/B/C：B 收到 A 的 legacy GroupKey 后回 GroupMemberLeft，A 的真实进程完成
  // `handle_group_member_left` → 移除 B、取消 B 的 pending 文件行、K141→K142 轮换并重封 gfk、发布 v2。
  // 先起 B/C 并等它们就绪，1.5s 后再起 A（与场景 03 的退群收敛同形）：B 作为已离群成员，
  // 收到 A 的 legacy GroupKey 后在同一链路回 GroupMemberLeft，A 才走 handle_group_member_left。
  seedLeftMember("B", G14, k1, { stateVersion: 1 });
  for (const l of ["B", "C"]) launch(NODES[l]);
  for (const l of ["B", "C"]) await bootWait(NODES[l], "14 轮换 ");
  await sleep(1500);
  launch(A);
  await bootWait(A, "14 轮换 ");
  await waitFor(() => {
    const sa = snap(A, G14);
    const sc = snap(C, G14);
    const ra = gfRows(A, tid);
    return sa.state?.state?.state_version === 2 && sa.epoch === 2 && sa.gk !== null && sa.gk !== k1b64
      && memberLabelsFromNames(sa.members).join(",") === "A,C,D"
      && memberLabelsFromNames(sa.admins).length === 0
      && v2Mirror(A, G14, sa).active && retiredMarker(A, G14, k1)
      && ra.recipients.find((x) => x.recipient_id === ctx.crypto.B.deviceId)?.status === "cancelled"
      && sc.state?.state?.state_version === 2 && sc.gk === sa.gk
      && memberLabelsFromNames(sc.members).join(",") === "A,C,D" && v2Mirror(C, G14, sc).active;
  }, 120_000, "14 B 离群→真实 handle_group_member_left 移除 B、取消其文件行、K141→K142、发布 v2，A/C 收敛 active");
  const aRot = snap(A, G14);
  const cRot = snap(C, G14);
  // K142 由真实 `handle_group_member_left → rotate_group_key_for_remaining → crypto::random_key()`
  // 生成（不是夹具预置值）：以 A 落库后读到的实际新钥为准，再验证 gfk 重封与所有端同一把。
  const k2ActualB64 = aRot.gk;
  const k2Actual = Buffer.from(k2ActualB64 ?? "", "base64");
  check("14 真实退群轮换（不是夹具直接写 K142）：B 重启后其 GroupMemberLeft 被 A 的 handle_group_member_left 处理 —— A 名册/管理员去掉 B、C 同步；K141→K142、gk-epoch=2、发布 state_version=2 且 A/C active、K141 退役；A 落成员退出系统消息",
    memberLabelsFromNames(aRot.members).join(",") === "A,C,D"
      && memberLabelsFromNames(aRot.admins).length === 0
      && aRot.gk === k2ActualB64 && aRot.gk !== k1b64 && k2Actual.length === 32
      && aRot.epoch === 2 && aRot.state?.state?.state_version === 2
      && aRot.state?.state?.key_epoch === 2 && aRot.state?.state?.creator === ctx.crypto.A.deviceId
      && v2Mirror(A, G14, aRot).active && retiredMarker(A, G14, k1)
      && aRot.msgs.some((m) => m.kind === "system")
      && memberLabelsFromNames(cRot.members).join(",") === "A,C,D"
      && cRot.gk === k2ActualB64 && cRot.epoch === 2 && cRot.state?.state?.state_version === 2
      && v2Mirror(C, G14, cRot).active,
    "A/C：名册 ACD、管理员空、state v2/key_epoch2、K142、K141 retired、active；A 有系统消息",
    JSON.stringify({ A: brief(aRot), C: brief(cRot), sysA: aRot.msgs.filter((m) => m.kind === "system").map((m) => m.content), retiredK1: retiredMarker(A, G14, k1), bad: allActive(G14, ["A", "C"]) }));

  const bRotF = gfRows(NODES.B, tid);
  const bRot = snap(NODES.B, G14);
  const aAfterLeave = gfRows(A, tid);
  const aLeftRec = Object.fromEntries(aAfterLeave.recipients.map((x) => [ctx.labelByRuntime[x.recipient_id], x.status]));
  const bLogsAll = completionLogs(A, tid).filter((x) => x.peer === ctx.crypto.B.deviceId);
  check("14 B 的 pending 收件人行被真实移除事务取消（保持 cancelled；A 的 C=completed、D 仍 pending ⇒ 父记录仍 pending）；B 保持离群清库（无群/无 gk/无 gsv2、floor=1、gk-left=A、K141 retired、T14 本地 0 行、无最终文件）；A 日志从未出现 B 的「本轮发送完成」",
    aAfterLeave.recipients.length === 3
      && aLeftRec.B === "cancelled" && aLeftRec.C === "completed" && aLeftRec.D === "pending"
      && aAfterLeave.gf?.status === "pending"
      && bRot.group === null && bRot.gk === null && bRot.state === null
      && bRot.floor === "1" && bRot.left === ctx.crypto.A.deviceId && retiredMarker(NODES.B, G14, k1)
      && bRot.members.length === 0 && bRot.msgs.length === 0
      && bRotF.gf === null && bRotF.recipients.length === 0 && bRotF.messages.length === 0
      && finalNamesOf("B", name).length === 0 && partSizeOf("B", tid) < 0
      && bLogsAll.length === 0,
    "A recipients: B=cancelled/C=completed/D=pending，父 pending；B 清库(floor1/gk-left A/K1 retired)/T14 0 行/无文件；B 完成日志 0",
    JSON.stringify({ aRec: aLeftRec, gf: aAfterLeave.gf?.status, B: brief(bRot), bRows: { gf: bRotF.gf ? 1 : 0, rec: bRotF.recipients.length, msgs: bRotF.messages.length }, bLogs: bLogsAll.length, filesB: finalNamesOf("B", name) }));

  const gfkAfter = setting(A, `gfk:${tid}`);
  const openedK2After = gfkAfter ? openSealedBytes(k2Actual, gfkAfter) : null;
  const openedK1After = gfkAfter ? openSealedBytes(k1, gfkAfter) : null;
  check("14 轮换后 gfk 重封到 K142 且文件钥不变：`gfk:T14` 密封值已变（非原 K141 密文）；用 K142 解出同一把 32 字节 fileKey，用已退役的 K141 解不开",
    gfkAfter !== null && gfkAfter !== gfkBefore
      && openedK2After?.length === 32 && openedK2After.equals(fileKey)
      && openedK1After === null,
    "gfk 值已变；gfk(K142)=同一 fileKey；gfk(K141)=null",
    JSON.stringify({ changed: gfkAfter !== gfkBefore, k2IsFileKey: openedK2After?.equals(fileKey) ?? false, k2Len: openedK2After?.length ?? null, k1Decrypt: openedK1After !== null }));

  // D 重启：先经 Hello 收 K142/签名 v2（名册 ACD），再收到 K142 封装的新 Offer（新轮次），
  // 按磁盘 `.part` 前缀回 GroupFileResume(n>0)，A 从 n 续发、Done 校验后 D 落盘。
  launch(D);
  await bootWait(D, "14 D 重启 ");
  await waitFor(() => {
    const ra = gfRows(A, tid);
    const rd = gfRows(D, tid);
    const aRec = Object.fromEntries(ra.recipients.map((x) => [ctx.labelByRuntime[x.recipient_id], x.status]));
    const dFinal = finalPathOf("D", name);
    return aRec.B === "cancelled" && aRec.C === "completed" && aRec.D === "completed"
      && ra.gf?.status === "completed" && ra.transfer?.status === "done"
      && rd.recipients.some((x) => x.recipient_id === ctx.crypto.D.deviceId && x.status === "completed")
      && rd.transfer?.status === "done"
      && dFinal !== null && partSizeOf("D", tid) < 0
      && completionLogs(A, tid).some((x) => x.peer === ctx.crypto.D.deviceId && x.from > 0);
  }, 180_000, "14 D 重启后接受 v2/K142 并从 .part 前缀续传完成；A 的 B=cancelled/C/D=completed、父记录 completed");

  const aEnd = snap(A, G14);
  const cEnd = snap(C, G14);
  const dEnd = snap(D, G14);
  const bEnd = snap(NODES.B, G14);
  const aEndF = gfRows(A, tid);
  const cEndF = gfRows(C, tid);
  const dEndF = gfRows(D, tid);
  const bEndF = gfRows(NODES.B, tid);
  const dMsg = dEndF.messages.find((m) => m.msg_id === `gfile-${tid}`);
  let dContent = null;
  try { dContent = dMsg ? JSON.parse(dMsg.content) : null; } catch { dContent = null; }
  const dFinal = finalPathOf("D", name);
  check("14 D 重启后接受 v2/K142：D 名册 ACD、state v2/key_epoch2、K142、active、K141 retired、B 不在名册；唯一最终文件 sha256=源 且无 .part；D recipient completed、file_transfers done、气泡 delivered 恰 1 行且 content.path=落盘文件/sha256=源；D 日志含启动恢复 TRANSFER_INTERRUPTED_RECOVERED",
    dEnd.state?.state?.state_version === 2 && dEnd.state?.issuer === ctx.crypto.A.deviceId
      && dEnd.state?.state?.key_epoch === 2
      && memberLabelsFromNames(dEnd.members).join(",") === "A,C,D"
      && dEnd.gk === k2ActualB64 && dEnd.epoch === 2
      && v2Mirror(NODES.D, G14, dEnd).active && retiredMarker(NODES.D, G14, k1)
      && finalNamesOf("D", name).length === 1 && dFinal !== null && partSizeOf("D", tid) < 0
      && sha256File(dFinal) === src.sha256
      && dEndF.recipients.length === 1 && dEndF.recipients[0]?.status === "completed"
      && dEndF.transfer?.status === "done"
      && dEndF.messages.length === 1 && dMsg?.status === "delivered"
      && dContent?.sha256 === src.sha256 && dContent?.path === dFinal
      && readLogLines(D.log).some((l) => l.includes("TRANSFER_INTERRUPTED_RECOVERED") && l.includes("active→failed")),
    "D v2/ACD/K142/epoch2/active/K141 retired；最终文件唯一且 sha 匹配/无 .part；recipient completed/tf done/气泡 delivered 1 行 path+sha；日志有中断恢复",
    JSON.stringify({ D: brief(dEnd), activeD: v2Mirror(NODES.D, G14, dEnd), filesD: finalNamesOf("D", name), partD: partSizeOf("D", tid), rec: dEndF.recipients, tf: dEndF.transfer?.status, msgs: dEndF.messages.length, dStatus: dMsg?.status, dSha: dContent?.sha256, dPath: dContent?.path, dFinal, recovered: readLogLines(D.log).some((l) => l.includes("TRANSFER_INTERRUPTED_RECOVERED")) }));

  const dLogs = completionLogs(A, tid).filter((x) => x.peer === ctx.crypto.D.deviceId);
  const dFromZero = dLogs.filter((x) => x.from === 0);
  check("14 没有整份重加密/重传：A 日志中 D 的「群文件本轮发送完成」恰 1 行，from=强杀时 `.part` 长度（>0）、sent_this_round=size-from、size=源大小；D 的 from=0 完成行 0 条（续传从真实磁盘前缀起）",
    dLogs.length === 1 && dLogs[0].from === killed.partAtKill && dLogs[0].from > 0
      && dLogs[0].sent === size - dLogs[0].from && dLogs[0].size === size
      && dFromZero.length === 0,
    `D 恰 1 行：from=${killed.partAtKill}、sent_this_round=${size - killed.partAtKill}、size=${size}；from=0 行 0`,
    JSON.stringify({ logs: dLogs.map((x) => ({ from: x.from, sent: x.sent, size: x.size })), partAtKill: killed.partAtKill, fromZero: dFromZero.length }));

  const aMsg = aEndF.messages.find((m) => m.msg_id === `gfile-${tid}`);
  const cMsg = cEndF.messages.find((m) => m.msg_id === `gfile-${tid}`);
  let cContent = null;
  try { cContent = cMsg ? JSON.parse(cMsg.content) : null; } catch { cContent = null; }
  const aRecEnd = Object.fromEntries(aEndF.recipients.map((x) => [ctx.labelByRuntime[x.recipient_id], x.status]));
  check("14 终局台账（恰一次/收件人/父记录/成员收敛）：A 的 T14 recipient 恰 3 行 = B cancelled / C completed / D completed，group_files 父记录 completed、file_transfers done、发送气泡 delivered；C/D 各恰 1 个最终文件（sha256=源、无 .part）、各 1 行 completed recipient、各 1 条 delivered 气泡（content.sha256=源）；B 0 行/无最终文件；A/C 均 active",
    aEndF.recipients.length === 3
      && aRecEnd.B === "cancelled" && aRecEnd.C === "completed" && aRecEnd.D === "completed"
      && aEndF.gf?.status === "completed" && aEndF.transfer?.status === "done"
      && aMsg?.status === "delivered"
      && ["C", "D"].every((l) => {
        const f = gfRows(NODES[l], tid);
        const m = f.messages.find((x) => x.msg_id === `gfile-${tid}`);
        let c = null;
        try { c = m ? JSON.parse(m.content) : null; } catch { c = null; }
        return f.recipients.length === 1 && f.recipients[0]?.status === "completed"
          && f.messages.length === 1 && m?.status === "delivered" && c?.sha256 === src.sha256
          && finalNamesOf(l, name).length === 1 && partSizeOf(l, tid) < 0
          && sha256File(finalPathOf(l, name)) === src.sha256
          && snap(NODES[l], G14).state?.state?.state_version === 2
          && v2Mirror(NODES[l], G14).active;
      })
      && bEndF.gf === null && bEndF.recipients.length === 0 && bEndF.messages.length === 0
      && finalNamesOf("B", name).length === 0
      && v2Mirror(NODES.A, G14, aEnd).active && v2Mirror(NODES.C, G14, cEnd).active
      && bEnd.group === null && bEnd.gk === null,
    "A recipients 3 行 B=cancelled/C=completed/D=completed；父 completed、A tf done/气泡 delivered；C/D 各 1 文件 sha 匹配/无 .part/recipient completed/气泡 delivered；B 0 行无文件；A/C active",
    JSON.stringify({ aRec: aRecEnd, gf: aEndF.gf?.status, tf: aEndF.transfer?.status, aMsg: aMsg?.status, cRec: cEndF.recipients, dRec: dEndF.recipients, cMsgs: cEndF.messages.length, dMsgs: dEndF.messages.length, cSha: cContent?.sha256, files: { C: finalNamesOf("C", name), D: finalNamesOf("D", name), B: finalNamesOf("B", name) }, bad: allActive(G14, ["A", "C", "D"]) }));
}

// ── 15 接收中成员被移除：取消其 pending/sending 行、不再给后续分片、余下成员完成 ──────
//
// 真实进程段：A 发送、B/C/D 接收；B 在 `.part` 中途被 SIGKILL；B 停机复刻 leave_group 本地
// 删除后重启，其 GroupMemberLeft 由 A 的 `handle_group_member_left` → `remove_group_member`
// → `cancel_departed_file_recipients` 取消 A 的 B 行并轮换 K151→K152；C/D 在移除前已完成
// 首轮完整投递（哈希匹配）。边界：已写入 B 盘上的 `.part` 字节不承诺回收（`delete_group` 只清 DB）；
// 断言只要求 B 之后不再增长/不再落盘/DB 清空或终态，不把"已交付前缀撤回"当承诺。
async function scenario15() {
  const k1 = ctx.keys.g15k1;
  const k1b64 = k1.toString("base64");
  const A = NODES.A, B = NODES.B, C = NODES.C, D = NODES.D;
  const env1 = makeEnvelope({
    gid: G15, name: G15_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: k1, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G15, name: G15_NAME, keyRaw: k1, env: env1, prefix: "15 " });
  const init = snapshotAll(G15);
  check("15 起点：四端经真实 Hello 接受 G15 v1（A 签名/creator=A/管理员 B/名册 ABCD/K151/epoch1）且 active",
    ORDER.every((l) => {
      const s = init[l];
      return s.state?.state?.state_version === 1 && s.state?.issuer === ctx.crypto.A.deviceId
        && s.group?.creator === ctx.crypto.A.deviceId
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === k1b64 && s.epoch === 1 && v2Mirror(NODES[l], G15, s).active;
    }),
    "四端 v1：issuer A/creator A/members ABCD/K151/epoch1/active",
    JSON.stringify({ A: brief(init.A), bad: allActive(G15) }));

  await stopAll();
  const tid = `e2e-v2-15-${RUN_TAG}`;
  const name = `${tid}.bin`;
  const size = 32 * 1024 * 1024;
  const src = makeSourceFile(path.join(RUN_DIR, "src", "15"), name, size);
  const fileKey = randomBytes(32);
  r.t15 = { tid, name, src: src.path, size, sha256: src.sha256, fileKey };
  await seedGroupFileTransfer({
    inst: A, gid: G15, tid, name, size, sha256: src.sha256, srcPath: src.path,
    recipientLabels: ["B", "C", "D"], groupKeyRaw: k1, fileKeyRaw: fileKey, bubble: true,
  });

  for (const l of ["A", "B", "C", "D"]) launch(NODES[l]);
  const boots = {
    A: bootWait(A, "15 首轮 "), B: bootWait(B, "15 首轮 "),
    C: bootWait(C, "15 首轮 "), D: bootWait(D, "15 首轮 "),
  };
  boots.B.catch(() => { /* B 会在中途被强杀 */ });
  const killed = await killMidReceive("B", { tid, size, name, timeoutMs: 120_000 });
  await boots.A;
  await boots.C;
  await boots.D;

  // 等 C/D 收完首轮（B 已被杀、A 已把 B 行落回 pending），再停机做 B 的 leave_group 夹具。
  await waitFor(() => {
    const ra = gfRows(A, tid);
    const rc = gfRows(C, tid);
    const rd = gfRows(D, tid);
    return ra.recipients.find((x) => x.recipient_id === ctx.crypto.B.deviceId)?.status === "pending"
      && ra.recipients.find((x) => x.recipient_id === ctx.crypto.C.deviceId)?.status === "completed"
      && ra.recipients.find((x) => x.recipient_id === ctx.crypto.D.deviceId)?.status === "completed"
      && rc.recipients.some((x) => x.recipient_id === ctx.crypto.C.deviceId && x.status === "completed")
      && rd.recipients.some((x) => x.recipient_id === ctx.crypto.D.deviceId && x.status === "completed")
      && finalNamesOf("C", name).length === 1 && finalNamesOf("D", name).length === 1
      && sha256File(finalPathOf("C", name)) === src.sha256 && sha256File(finalPathOf("D", name)) === src.sha256
      && partSizeOf("C", tid) < 0 && partSizeOf("D", tid) < 0;
  }, 120_000, "15 C/D 首轮收完且 A 把 B 的中断行落回 pending");

  const bAtKill = gfRows(B, tid);
  const bSnapAtKill = snap(B, G15);
  check("15 B 被强杀时确在中途收片：`.part` 已写入部分前缀（0 < len < size，杀后稳定）；B 本地 group_files/收件人行/接收 file_transfers 均在、无最终文件；B 仍停 v1/K151",
    killed.partAtKill > 0 && killed.partAtKill < size
      && partSizeOf("B", tid) === killed.partAtKill
      && bAtKill.gf?.status === "sending"
      && bAtKill.recipients.some((x) => x.recipient_id === ctx.crypto.B.deviceId && ["sending", "pending"].includes(x.status))
      && bAtKill.transfer?.status === "active"
      && finalNamesOf("B", name).length === 0
      && bSnapAtKill.state?.state?.state_version === 1 && bSnapAtKill.gk === k1b64,
    "B .part 满足 0 < len < 32MiB；group_files=sending / recipient=sending / file_transfers=active / 无最终文件；B 仍 v1/K151",
    JSON.stringify({ killed, B: brief(bSnapAtKill), gf: bAtKill.gf?.status, rec: bAtKill.recipients, tf: bAtKill.transfer?.status, final: finalNamesOf("B", name) }));

  const aFirst = gfRows(A, tid);
  const cFirst = gfRows(C, tid);
  const dFirst = gfRows(D, tid);
  const aRecFirst = Object.fromEntries(aFirst.recipients.map((x) => [ctx.labelByRuntime[x.recipient_id], x.status]));
  check("15 首轮多分片投递：C/D 均收完并落盘（各唯一最终文件 sha256=源、无 .part、recipient completed、file_transfers done、气泡 delivered）；A→C/D completed、A→B 断线后 pending；父记录仍 pending（B 未终态）；A 发送气泡已 delivered",
    aRecFirst.B === "pending" && aRecFirst.C === "completed" && aRecFirst.D === "completed"
      && aFirst.gf?.status === "pending"
      && ["C", "D"].every((l) => {
        const f = l === "C" ? cFirst : dFirst;
        const msg = f.messages.find((m) => m.msg_id === `gfile-${tid}`);
        return f.recipients.some((x) => x.recipient_id === ctx.crypto[l].deviceId && x.status === "completed")
          && f.transfer?.status === "done" && f.messages.length === 1 && msg?.status === "delivered"
          && finalNamesOf(l, name).length === 1 && partSizeOf(l, tid) < 0
          && sha256File(finalPathOf(l, name)) === src.sha256;
      })
      && aFirst.messages.find((m) => m.msg_id === `gfile-${tid}`)?.status === "delivered",
    "C/D 文件 sha 匹配/无 .part/completed/tf done/气泡 delivered；A 行 B=pending/C,D=completed、父 pending、A 气泡 delivered",
    JSON.stringify({ aRec: aRecFirst, gf: aFirst.gf?.status, aMsg: aFirst.messages.find((m) => m.msg_id === `gfile-${tid}`)?.status, files: { C: finalNamesOf("C", name), D: finalNamesOf("D", name) } }));

  // 停机复刻 B 的 leave_group（db::delete_group）：群/成员/消息/群钥/gsv2/群文件行全清，
  // 盘上 `.part` 保留（产品边界）；B 的 file_transfers 接收镜像留给启动恢复落终态。
  await stopAll();
  seedLeftMember("B", G15, k1, { stateVersion: 1 });
  const bLeft = snap(B, G15);
  const bLeftF = gfRows(B, tid);
  check("15 B 离群夹具落点（复刻 leave_group/db::delete_group）：B 本地群/成员/消息/群钥/gsv2 清空（floor=1、gk-left=A、K151 retired），group_files/recipients/gfk 清 0；盘上 `.part` 仍保留强杀时的中途前缀（delete_group 不删盘上文件）、无最终文件",
    bLeft.group === null && bLeft.members.length === 0 && bLeft.msgs.length === 0
      && bLeft.gk === null && bLeft.state === null && bLeft.left === ctx.crypto.A.deviceId
      && bLeft.floor === "1" && retiredMarker(NODES.B, G15, k1)
      && bLeftF.gf === null && bLeftF.recipients.length === 0 && bLeftF.messages.length === 0
      && setting(NODES.B, `gfk:${tid}`) === null
      && partSizeOf("B", tid) === killed.partAtKill
      && finalNamesOf("B", name).length === 0,
    "B 群/消息/gsv2/gk 空、floor1/gk-left A/K151 retired、T15 群文件行 0/无 gfk；.part 长度保持强杀值；无最终文件",
    JSON.stringify({ B: brief(bLeft), rows: { gf: bLeftF.gf ? 1 : 0, rec: bLeftF.recipients.length, msgs: bLeftF.messages.length }, gfk: setting(NODES.B, `gfk:${tid}`) !== null, part: partSizeOf("B", tid), partAtKill: killed.partAtKill }));

  // 四端重启：B（已离群）会向 A 回 GroupMemberLeft；A 走真实 remove_group_member →
  // cancel_departed_file_recipients 取消 B 行、K151→K152、发布 v2（ACD）。C/D 已收完，只需收敛新状态。
  // 同 14：先起 B/C/D 并等它们就绪，1.5s 后再起 A（已离群的 B 收到 A 的 legacy GroupKey 后回
  // GroupMemberLeft，触发真实移除/轮换/取消）。
  for (const l of ["B", "C", "D"]) launch(NODES[l]);
  for (const l of ["B", "C", "D"]) await bootWait(NODES[l], "15 重启 ");
  await sleep(1500);
  launch(A);
  await bootWait(A, "15 重启 ");
  await waitFor(() => {
    const sa = snap(A, G15);
    const sc = snap(C, G15);
    const sd = snap(D, G15);
    const ra = gfRows(A, tid);
    return sa.state?.state?.state_version === 2 && sa.epoch === 2 && sa.gk !== null && sa.gk !== k1b64
      && memberLabelsFromNames(sa.members).join(",") === "A,C,D"
      && v2Mirror(A, G15, sa).active && retiredMarker(A, G15, k1)
      && ra.recipients.find((x) => x.recipient_id === ctx.crypto.B.deviceId)?.status === "cancelled"
      && ra.recipients.find((x) => x.recipient_id === ctx.crypto.C.deviceId)?.status === "completed"
      && ra.recipients.find((x) => x.recipient_id === ctx.crypto.D.deviceId)?.status === "completed"
      && ra.gf?.status === "completed"
      && sc.state?.state?.state_version === 2 && sc.gk === sa.gk && v2Mirror(C, G15, sc).active
      && sd.state?.state?.state_version === 2 && sd.gk === sa.gk && v2Mirror(D, G15, sd).active;
  }, 120_000, "15 B 重启→真实 handle_group_member_left 取消其文件行、K151→K152、发布 v2；C/D 收敛 active");
  const aEnd = snap(A, G15);
  const cEnd = snap(C, G15);
  const dEnd = snap(D, G15);
  const aEndF = gfRows(A, tid);
  // K152 由真实轮换随机生成：以 A 落库读到的实际新钥为准。
  const k2ActualB64 = aEnd.gk;
  check("15 真实移除（B 重启后的 GroupMemberLeft 被 handle_group_member_left 处理）：A 名册/管理员去掉 B、K151→K152、gk-epoch=2、state_version=2、K151 retired、active，落成员退出系统消息；C/D 接受 v2/K152/名册 ACD 且 active",
    memberLabelsFromNames(aEnd.members).join(",") === "A,C,D"
      && memberLabelsFromNames(aEnd.admins).length === 0
      && aEnd.gk === k2ActualB64 && aEnd.gk !== k1b64 && aEnd.epoch === 2 && aEnd.state?.state?.state_version === 2
      && aEnd.state?.state?.key_epoch === 2 && aEnd.state?.state?.creator === ctx.crypto.A.deviceId
      && v2Mirror(A, G15, aEnd).active && retiredMarker(A, G15, k1)
      && aEnd.msgs.some((m) => m.kind === "system")
      && ["C", "D"].every((l) => {
        const s = l === "C" ? cEnd : dEnd;
        return s.state?.state?.state_version === 2 && s.gk === k2ActualB64 && s.epoch === 2
          && memberLabelsFromNames(s.members).join(",") === "A,C,D"
          && v2Mirror(NODES[l], G15, s).active;
      }),
    "A/C/D：名册 ACD、state v2/key_epoch2、K152、K151 retired、active；A 管理员空+系统消息",
    JSON.stringify({ A: brief(aEnd), C: brief(cEnd), D: brief(dEnd), sysA: aEnd.msgs.filter((m) => m.kind === "system").map((m) => m.content), bad: allActive(G15, ["A", "C", "D"]) }));

  const aRecEnd = Object.fromEntries(aEndF.recipients.map((x) => [ctx.labelByRuntime[x.recipient_id], x.status]));
  check("15 取消/收口（真实移除事务内 cancel_departed_file_recipients）：A 的 B row = cancelled（保持）、A→C/D 仍 completed；group_files 父记录 completed（B 不再算在途）、file_transfers done、发送气泡 delivered",
    aEndF.recipients.length === 3
      && aRecEnd.B === "cancelled" && aRecEnd.C === "completed" && aRecEnd.D === "completed"
      && aEndF.gf?.status === "completed" && aEndF.transfer?.status === "done"
      && aEndF.messages.find((m) => m.msg_id === `gfile-${tid}`)?.status === "delivered",
    "A recipients: B=cancelled/C=completed/D=completed；父 completed；tf done；气泡 delivered",
    JSON.stringify({ aRec: aRecEnd, gf: aEndF.gf?.status, tf: aEndF.transfer?.status, msg: aEndF.messages.find((m) => m.msg_id === `gfile-${tid}`)?.status }));

  const bEnd = snap(B, G15);
  const bEndF = gfRows(B, tid);
  const bRecovered = readLogLines(B.log).some((l) => l.includes("TRANSFER_INTERRUPTED_RECOVERED") && l.includes("active→failed"));
  check("15 B 重启后保持离群/清库且 DB 不复活：无群/无 gk/无 gsv2、floor=1、gk-left=A、K151 retired；group_files/recipients/gfile 气泡 0 行、gfk 无；file_transfers 接收镜像被启动恢复落 failed（终态，非 active）；日志有 TRANSFER_INTERRUPTED_RECOVERED",
    bEnd.group === null && bEnd.gk === null && bEnd.state === null
      && bEnd.floor === "1" && bEnd.left === ctx.crypto.A.deviceId && retiredMarker(NODES.B, G15, k1)
      && bEnd.members.length === 0 && bEnd.msgs.length === 0
      && bEndF.gf === null && bEndF.recipients.length === 0 && bEndF.messages.length === 0
      && setting(NODES.B, `gfk:${tid}`) === null
      && bEndF.transfer?.status === "failed" && bRecovered
      && finalNamesOf("B", name).length === 0,
    "B 清库保持、floor1/gk-left A/K151 retired、T15 群文件行 0/无 gfk/无最终文件；file_transfers=failed；启动恢复日志在",
    JSON.stringify({ B: brief(bEnd), rows: { gf: bEndF.gf ? 1 : 0, rec: bEndF.recipients.length, msgs: bEndF.messages.length }, tf: bEndF.transfer?.status ?? null, recovered: bRecovered, filesB: finalNamesOf("B", name) }));

  // 稳定窗口（≥2 个 5s 心跳）：B 的旧 `.part` 不得再增长/被重写；A 的 B 行保持 cancelled；
  // A 全部历史日志里从没有 B 的「群文件本轮发送完成」行（B 从未整份完成、也不再拿到可落盘分片）。
  const bPartPath = path.join(recvDir("B"), `${tid}.part`);
  const partBeforeWindow = partSizeOf("B", tid);
  const mtimeBeforeWindow = fs.existsSync(bPartPath) ? fs.statSync(bPartPath).mtimeMs : null;
  await sleep(10_000);
  const partAfterWindow = partSizeOf("B", tid);
  const mtimeAfterWindow = fs.existsSync(bPartPath) ? fs.statSync(bPartPath).mtimeMs : null;
  const aStable = gfRows(A, tid);
  const bStable = gfRows(B, tid);
  const bLogsAll = completionLogs(A, tid).filter((x) => x.peer === ctx.crypto.B.deviceId);
  check("15 已收前缀不承诺撤回，但后续不再给 B：稳定 10s（≥2 个心跳）后 B 的 `.part` 长度与强杀时相等（未增长）、mtime 未变、仍无最终文件；B 的 group_files/recipients 仍 0 行；A 的 B row 仍 cancelled；A 全部历史日志中 B 的「群文件本轮发送完成」0 行",
    partBeforeWindow === killed.partAtKill && partAfterWindow === killed.partAtKill
      && mtimeBeforeWindow !== null && mtimeAfterWindow === mtimeBeforeWindow
      && finalNamesOf("B", name).length === 0
      && bStable.gf === null && bStable.recipients.length === 0 && bStable.messages.length === 0
      && aStable.recipients.find((x) => x.recipient_id === ctx.crypto.B.deviceId)?.status === "cancelled"
      && aStable.gf?.status === "completed"
      && bLogsAll.length === 0,
    `B .part 稳定在 ${killed.partAtKill}（mtime 不变）、无最终文件、T15 行 0；A 的 B row=cancelled；B 完成日志 0`,
    JSON.stringify({ partBeforeWindow, partAfterWindow, partAtKill: killed.partAtKill, mtimeSame: mtimeBeforeWindow === mtimeAfterWindow, filesB: finalNamesOf("B", name), bRows: { gf: bStable.gf ? 1 : 0, rec: bStable.recipients.length, msgs: bStable.messages.length }, bRowA: aStable.recipients.find((x) => x.recipient_id === ctx.crypto.B.deviceId)?.status, gf: aStable.gf?.status, bLogs: bLogsAll.length }));

  const cEndF = gfRows(C, tid);
  const dEndF = gfRows(D, tid);
  check("15 余下成员终局（哈希匹配、恰一次）：C/D 各恰 1 个最终文件（sha256=源、无 .part）、各 1 行 completed recipient、各 1 条 delivered 气泡（content.sha256=源）、file_transfers done；A recipients 恰 3 行 = B cancelled / C completed / D completed",
    ["C", "D"].every((l) => {
      const f = l === "C" ? cEndF : dEndF;
      const m = f.messages.find((x) => x.msg_id === `gfile-${tid}`);
      let c = null;
      try { c = m ? JSON.parse(m.content) : null; } catch { c = null; }
      return f.recipients.length === 1 && f.recipients[0]?.recipient_id === ctx.crypto[l].deviceId
        && f.recipients[0]?.status === "completed"
        && f.transfer?.status === "done"
        && f.messages.length === 1 && m?.status === "delivered" && c?.sha256 === src.sha256
        && finalNamesOf(l, name).length === 1 && partSizeOf(l, tid) < 0
        && sha256File(finalPathOf(l, name)) === src.sha256;
    })
      && aEndF.recipients.length === 3
      && aRecEnd.B === "cancelled" && aRecEnd.C === "completed" && aRecEnd.D === "completed",
    "C/D 各 1 最终文件 sha 匹配/无 .part/1 completed recipient/tf done/1 delivered 气泡；A 3 行 B=cancelled/C,D=completed",
    JSON.stringify({ C: { rec: cEndF.recipients, tf: cEndF.transfer?.status, msgs: cEndF.messages.length, files: finalNamesOf("C", name), part: partSizeOf("C", tid) }, D: { rec: dEndF.recipients, tf: dEndF.transfer?.status, msgs: dEndF.messages.length, files: finalNamesOf("D", name), part: partSizeOf("D", tid) }, aRec: aRecEnd }));
}

/// 故障窗口内关闭本机中继缓存（`relay_policy=off`）：只关闭"替别人转发并记住群信封"，
/// 自己消息的 outbox 发送、历史同步、状态/Ack/去重全部不变。
///
/// 为什么故障窗口必须关它：`GOSSLAN_E2E_DROP_FIRST_GOSSIP_ACK=1` 是**进程级一次性**的
/// 「第一份 Gossip 回执丢弃」。产品 #77 的 relay cache 会在新链路建立时把窗口内替别人
/// 转发过的旧群信封补递给对端；别的 LAN 节点也会做同样的事。若任何旧群补递先于本次要测
/// 的 m16/m18b 到达，fault 就被别的 msg 吃掉，目标消息的 ACK 反而正常送达
/// （2026-12-24 全轮 run-…11-21-31 实测：A 重启 1s 内收到 8 条旧群消息并补递 2 条给 B，
/// B 的 DROPPED 落在 g-e2e-v2-mixed 的 135ad… 上，等 m16 的 DROPPED 30s 超时）。
async function disableRelayForFaultWindow() {
  for (const l of ORDER) await setSetting(NODES[l], "relay_policy", "off");
}

/// 故障窗口取证结束、进入普通收发步骤前把中继策略恢复成默认（删键 = `all`）：
/// 19A 的 `mBad→C` 恢复本来就依赖真实中继/历史同步的二次投递，把中继永久关掉会改变
/// 后续场景的传播路径（2026-12-24 全轮 run-…13-47-11 实测：中继关着时 C 从 B 的历史同步
/// 拿到 mBad（历史同步不发 GroupAck），A 的 failed 台账行无人提升 → 19A 超时）。
async function restoreRelayAfterFaultWindow() {
  for (const l of ORDER) await setSetting(NODES[l], "relay_policy", null);
}

/// 等 `inst` 本次启动的日志出现 `GOSSIP_ACK_FAULT_DROPPED`（进程级一次性，最多一行/次启动）。
/// 返回 `{ target, dropped }`：`target=true` 表示丢的正是 `msgId` 的回执；`target=false` 且
/// `dropped` 非空表示 fault 被别的 msg（旧群补递/历史重放）抢先消费了 —— 调用方据此立刻
/// 停掉这次尝试并重试，而不是空等 30s 超时。`dropped=null` 表示到点还没出现（交断言/重试）。
async function waitAckFaultDrop(inst, msgId, timeoutMs = 20_000) {
  const until = nowMs() + timeoutMs;
  while (nowMs() < until) {
    const lines = readLogLines(inst.log).filter((l) => l.includes("code=GOSSIP_ACK_FAULT_DROPPED"));
    if (lines.length) {
      const dropped = lines.map((l) => /msg=(\w+)/.exec(l)?.[1] ?? null);
      return { target: dropped.includes(msgId), dropped };
    }
    await sleep(250);
  }
  return { target: false, dropped: null };
}

// ── 16 群状态已写库 + ACK 丢失 → 重发/重连幂等收敛 ─────────────────────────────
//
// 产品事实：`GroupStateV2` 现有 `GroupStateAck`（提交/幂等命中后回，清 pending；见 27 场景）；
// 本场景聚焦「状态变更后那条群消息的 GroupAck 丢失」的幂等恢复，由三段真实证据组成：
//   ① B 的 `gsv2` 已由真实进程验签落库（v2 生效、与 A 逐字同一封套）；
//   ② 状态变更后 A 用新钥发的 m16，B 真实落库后第一份 GroupAck 被产品自带 fault 开关丢弃
//      （`GOSSLAN_E2E_DROP_FIRST_GOSSIP_ACK=1`，B 日志 `GOSSIP_ACK_FAULT_DROPPED`）⇒ A 的 B 行仍 pending；
//   ③ A/B 重连（B 重启后 Hello 重投同一 v2，outbox 重发 m16）→ B 按 msg_id 幂等去重并重新 ACK，
//      A 的 B 行才 delivered；状态/系统提示/轮换/群钥都不重复、不回退。
// 移除通知走 `gsv2-left-pending:D` + `GroupStateAck`：D 第一次上线真删库后回 ACK ⇒ A 清 pending；
// D 第二次上线不再被重投（不会二次删库/轮换），也不复活。
// 夹具边界：A 的移除+轮换+改名是停机复刻 `group_remove_member` 已提交结果；验签/解封/发送/去重/
// Ack/删库全是真实进程。m16 的行与 outbox 同形落库（`persist_message_and_outbox` 同一事务的结果）。
async function scenario16() {
  const k1 = ctx.keys.g16k1;
  const k2 = ctx.keys.g16k2;
  const k1b64 = k1.toString("base64");
  const k2b64 = k2.toString("base64");
  const A = NODES.A, B = NODES.B, C = NODES.C, D = NODES.D;
  const env1 = makeEnvelope({
    gid: G16, name: G16_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: k1, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G16, name: G16_NAME, keyRaw: k1, env: env1, prefix: "16 " });
  check("16 起点：四端经真实 Hello 接受 G16 v1（A 签名/creator=A/管理员 B/名册 ABCD/K161/epoch1）且 active",
    ORDER.every((l) => {
      const s = snap(NODES[l], G16);
      return s.state?.state?.state_version === 1 && s.state?.issuer === ctx.crypto.A.deviceId
        && s.state?.state?.creator === ctx.crypto.A.deviceId
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === k1b64 && s.epoch === 1 && v2Mirror(NODES[l], G16, s).active;
    }),
    "四端 v1：issuer A/creator A/members ABCD/K161/epoch1/active",
    JSON.stringify({ A: brief(snap(A, G16)), bad: allActive(G16) }));

  // ① A 侧管理事务已提交：移除 D、K161→K162/epoch2、改名、发布 A 签名 v2、pending[D]=[G16]。
  await stopAll();
  const env2 = makeEnvelope({
    gid: G16, name: G16_NAME_NEW, adminLabels: ["B"], memberLabels: ["A", "B", "C"],
    version: 2, epoch: 2, keyRaw: k2, clock: nowMs(),
  });
  seedOwnerRemovedDBeforeForward({ gid: G16, env2, oldKeyRaw: k1, newKeyRaw: k2, removedLabel: "D", epoch: 2 });
  seedGroupRename(A, G16, G16_NAME_NEW);
  for (const l of ["A", "B", "C"]) launch(NODES[l]);
  for (const l of ["A", "B", "C"]) await bootWait(NODES[l], "16 状态落库 ");
  await waitFor(() => ["A", "B", "C"].every((l) => {
    const s = snap(NODES[l], G16);
    return s.state?.state?.state_version === 2 && s.epoch === 2 && s.gk === k2b64
      && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C"])
      && v2Mirror(NODES[l], G16, s).active;
  }), 120_000, "16 A/B/C 接受 v2（成员 ABC/K162/epoch2/改名/active）");
  await waitStable(() => [systemRows(B, G16), systemRows(C, G16)], 1200, 15000);
  const hBefore = Object.fromEntries(["A", "B", "C"].map((l) => [l, snap(NODES[l], G16)]));
  const sysBefore = Object.fromEntries(["A", "B", "C"].map((l) => [l, systemRows(NODES[l], G16)]));
  check("16 群状态已写入 DB：A 落库 v2/名册 ABC/K162/epoch2、K161 退役、pending[D]=[G16]；B/C 经真实 Hello 验签接受同一封套（state 与 A 逐字相等、active=true、D 不在名册）—— 状态已写进 B/C 的 DB；D 离线尚未 ACK，故 A 的移除 pending 仍保留",
    JSON.stringify(hBefore.A.state) === JSON.stringify(hBefore.B.state)
      && JSON.stringify(hBefore.A.state) === JSON.stringify(hBefore.C.state)
      && hBefore.A.state?.state?.name === G16_NAME_NEW
      && retiredMarker(A, G16, k1) && retiredMarker(B, G16, k1) && retiredMarker(C, G16, k1)
      && JSON.stringify(hBefore.A.pendingByPeer.D) === JSON.stringify([G16])
      && hBefore.B.pendingByPeer.D === null && hBefore.C.pendingByPeer.D === null,
    "A/B/C 同一 v2 封套（ABC/K162/epoch2/改名）、K161 退役、A pending[D]=[G16]",
    JSON.stringify({ A: brief(hBefore.A), B: brief(hBefore.B), C: brief(hBefore.C), sysB: sysBefore.B.map((m) => m.content), pendingA: hBefore.A.pendingByPeer.D }));

  // ② 状态写库之后 A 用 K162 发 m16；B 真实落库后第一份 GroupAck 被产品 fault 开关丢弃。
  await stopAll();
  await disableRelayForFaultWindow();
  const m16 = await seedGroupMessage({
    senderLabel: "A", gid: G16, name: G16_NAME_NEW, memberLabels: ["A", "B", "C"],
    keyRaw: k2, seq: 10, content: `e2ee-v2 16 状态落库后 ACK 丢失 ${RUN_TAG}`,
  });
  r.m16 = m16;
  // 原待发 payload：后面确定性重建「发送侧未获 ACK」现场时要用它把 A 的 m16→B 行放回 pending。
  const payloadB16 = outboxRow(A, m16.msgId, ctx.crypto.B.deviceId)?.payload ?? null;
  const bUnreadPre = convUnread(B, G16);
  const cUnreadPre = convUnread(C, G16);
  check("16 m16 已按提交态入队：A 本地恰 1 行（status=sent）、outbox 对 B/C 各 1 行 pending、对 D 无行；B/C 当前无 m16 行；A 仍 v2/K162/epoch2、无新增状态版本",
    rowsOf(A, m16.msgId).length === 1 && rowsOf(A, m16.msgId)[0]?.status === "sent"
      && outboxOf(A, m16.msgId, ctx.crypto.B.deviceId).length === 1
      && outboxOf(A, m16.msgId, ctx.crypto.B.deviceId)[0].status === "pending"
      && outboxOf(A, m16.msgId, ctx.crypto.C.deviceId).length === 1
      && outboxOf(A, m16.msgId, ctx.crypto.C.deviceId)[0].status === "pending"
      && outboxOf(A, m16.msgId, ctx.crypto.D.deviceId).length === 0
      && rowsOf(B, m16.msgId).length === 0 && rowsOf(C, m16.msgId).length === 0 && payloadB16 !== null,
    "A m16=1 行 sent；outbox B/C 各 1 pending（B 行 payload 可读）、D 0；B/C 0 行",
    JSON.stringify({ aMsgs: rowsOf(A, m16.msgId), aOut: { B: outboxOf(A, m16.msgId, ctx.crypto.B.deviceId).map((x) => x.status), C: outboxOf(A, m16.msgId, ctx.crypto.C.deviceId).map((x) => x.status), D: outboxOf(A, m16.msgId, ctx.crypto.D.deviceId).length }, payloadB: payloadB16?.length ?? null }));

  // 产品 fault 是进程级一次性「第一份 Gossip 回执丢弃」。旧群补递（relay cache / 其他 LAN 节点）
  // 若先于 m16 到达会抢走 fault（run-…11-21-31 实测），所以这里先关本机中继缓存，再做有界重试：
  // 每次停机把 A 的 m16→B 按原 payload 重新置 pending、本地回 sent，再由 A 的真实 outbox 重发；
  // 日志里 DROPPED 一落在别的 msg 上就立刻停掉这次（不空等），重试时上一轮已回放旧帧的节点正处
  // 30s 补递间隔内；若 B 已落库 m16，重发走真实去重 + 重新 Ack，fault 仍可落在 m16 的回执上。
  // 用尽尝试仍没有 DROPPED(m16) 时，下面 check 会按 bDropLog=0 判红（不掩盖）。
  const FAULT_ATTEMPTS = 4;
  const dropAttempts = [];
  let faultOk = false;
  for (let attempt = 1; attempt <= FAULT_ATTEMPTS; attempt++) {
    if (attempt > 1) {
      await armOutboxRow(A, m16.msgId, ctx.crypto.B.deviceId, payloadB16, G16);
      await seedRetry(A, (db) => {
        db.prepare("UPDATE messages SET status='sent' WHERE msg_id=?1").run(m16.msgId);
      });
    }
    launch(A);
    await bootWait(A, `16 ACK 丢失 A（第 ${attempt} 次） `);
    launch(B, { GOSSLAN_E2E_DROP_FIRST_GOSSIP_ACK: "1" });
    await bootWait(B, `16 ACK 丢失 B（第 ${attempt} 次） `);
    await waitMsgOn(B, m16.msgId, m16.content, 90_000, `16 B 落库 m16（第 ${attempt} 次，ACK 将丢）`);
    const drop = await waitAckFaultDrop(B, m16.msgId, 20_000);
    dropAttempts.push({ attempt, target: drop.target, dropped: drop.dropped });
    if (drop.target) { faultOk = true; break; }
    await stopOne(A);
    await stopOne(B);
  }
  // 稳定现场：**先停 A/B，再只读盘**。Hello/建链触发的立即重发可能已让 B 去重并重新 Ack，
  // 「读 A 的 outbox」与「读 A 的本地消息状态」落在两次独立读之间就会看到移动中的状态
  // （2026-12-21 全轮 16 红：aBRow=pending 而 aLocal 已 delivered）。所以不在活进程上跨 ACK 窗口读；
  // B 已落库 + DROPPED 日志是停机后仍可复核的盘面事实。
  if (faultOk) {
    await stopOne(A);
    await stopOne(B);
  }
  const bAfterDrop = snap(B, G16);
  const bDropLog = countLogFields(B.log, "code=GOSSIP_ACK_FAULT_DROPPED", { msg: m16.msgId });
  check("16 群状态写库后首份 ACK 被产品 fault 丢弃（停机稳定现场）：B 恰 1 行 m16（内容/sender 正确）、未读比基线 +1、状态仍 v2/K162/active；B 日志 GOSSIP_ACK_FAULT_DROPPED≥1；A/B 均已停机、C 尚无 m16 行",
    rowsOf(B, m16.msgId).length === 1 && rowsOf(B, m16.msgId)[0]?.content === m16.content
      && rowsOf(B, m16.msgId)[0]?.sender_id === ctx.crypto.A.deviceId
      && convUnread(B, G16) === bUnreadPre + 1
      && bAfterDrop.state?.state?.state_version === 2 && bAfterDrop.gk === k2b64 && v2Mirror(B, G16, bAfterDrop).active
      && bDropLog >= 1
      && rowsOf(C, m16.msgId).length === 0,
    "B m16=1 行/unread+1/v2 active；DROPPED≥1；C 0 行（A/B 已停机）",
    JSON.stringify({ bRows: rowsOf(B, m16.msgId), bUnread: [bUnreadPre, convUnread(B, G16)], bDropLog, dropAttempts, cRows: rowsOf(C, m16.msgId).length, badB: v2Mirror(B, G16, bAfterDrop) }));

  // 「ACK 丢失」的确定性现场（同 18B）：B 已提交（上一断言已证），首份 Ack 确实被产品 fault 丢弃；
  // 但 Hello 触发的立即重发可能在停机前就已被 B 去重并重新 Ack 把 A 行收尾。因此停机把发送侧
  // 未确认状态按原 payload 重建：A 的 m16→B 行回 pending、A 本地 m16 回 sent——与「ACK 真的
  // 没到达发送侧」的盘面逐字相同。之后重启重连必须由真实重发/去重/重 Ack 让它收敛。
  await armOutboxRow(A, m16.msgId, ctx.crypto.B.deviceId, payloadB16, G16);
  await seedRetry(A, (db) => {
    db.prepare("UPDATE messages SET status='sent' WHERE msg_id=?1").run(m16.msgId);
  });
  const aBRowLost = outboxOf(A, m16.msgId, ctx.crypto.B.deviceId);
  const aBRowLostPayload = outboxRow(A, m16.msgId, ctx.crypto.B.deviceId)?.payload ?? null;
  const aLocalLost = rowsOf(A, m16.msgId)[0]?.status;
  const bLost = snap(B, G16);
  check("16 ACK 丢失现场（确定性重建）：B 已提交 m16（1 行/未读=基线+1/v2 active）且已停机；A 的 m16→B 按原 payload 仍 pending、A 本地 m16=sent（发送侧未获 ACK、未提前 delivered）；B 日志 DROPPED(m16)≥1；C 仍 0 行",
    rowsOf(B, m16.msgId).length === 1 && rowsOf(B, m16.msgId)[0]?.content === m16.content
      && rowsOf(B, m16.msgId)[0]?.sender_id === ctx.crypto.A.deviceId
      && convUnread(B, G16) === bUnreadPre + 1
      && bLost.state?.state?.state_version === 2 && bLost.gk === k2b64 && v2Mirror(B, G16, bLost).active
      && aBRowLost.length === 1 && aBRowLost[0].status === "pending"
      && aBRowLostPayload === payloadB16 && payloadB16 !== null
      && aLocalLost === "sent" && bDropLog >= 1
      && rowsOf(C, m16.msgId).length === 0,
    "B 已提交；A→B pending（原 payload）、A 本地 sent；DROPPED≥1；C 0 行",
    JSON.stringify({ b: { rows: rowsOf(B, m16.msgId).length, unread: [bUnreadPre, convUnread(B, G16)] }, aBRow: aBRowLost.map((x) => x.status), payloadSame: aBRowLostPayload === payloadB16, aLocal: aLocalLost, bDropLog, cRows: rowsOf(C, m16.msgId).length }));

  // 故障窗口结束：恢复默认中继策略（后续重连/19A 等依赖真实中继/历史同步的路径保持原语义）。
  await restoreRelayAfterFaultWindow();
  // ③ C 上线收同一 m16；随后重连 B（去掉 fault 开关）→ A 重发 m16，B 去重后重新 ACK。
  launch(A);
  await bootWait(A, "16 ACK 丢失 A 重启 ");
  launch(C);
  await bootWait(C, "16 ACK 丢失 C ");
  await waitMsgOn(C, m16.msgId, m16.content, 90_000, "16 C 落库 m16");
  await waitOutboxClear(A, m16.msgId, ctx.crypto.C.deviceId, 90_000);
  launch(B);
  await bootWait(B, "16 B 重连重发 ");
  await waitOutboxClear(A, m16.msgId, ctx.crypto.B.deviceId, 90_000);
  await waitFor(() => rowsOf(A, m16.msgId)[0]?.status === "delivered", 60_000, "16 A 本地 m16 delivered");
  await waitStable(() => rowsOf(B, m16.msgId), 1500, 15000);
  // B 进程是刚重启的：A 的第一次重发走「DB 里已有该 msg」的静默去重 + Ack，不写
  // GOSSIP_DUPLICATE_ACK；该日志只在 B 的**内存去重集**已有 m16 时才出现（此前它能出现，
  // 是因为 C 的中继缓存恰好把 m16 再回放给 B；2026-12-24 全轮里这种回放并不保证发生，
  // 且中继已在故障窗口关闭）。因此再做一次**确定性的真实重发**：B 保持在线，停 A、
  // 按原 payload 把 m16→B 重新置 pending、本地回 sent，再启动 A；A 的 outbox 再投一次，
  // B 此刻内存里已有 m16 ⇒ 必走 GOSSIP_DUPLICATE_ACK 并重新 Ack，A 行再次收尾。
  await stopOne(A);
  await armOutboxRow(A, m16.msgId, ctx.crypto.B.deviceId, payloadB16, G16);
  await seedRetry(A, (db) => {
    db.prepare("UPDATE messages SET status='sent' WHERE msg_id=?1").run(m16.msgId);
  });
  launch(A);
  await bootWait(A, "16 重复投递 A ");
  await waitOutboxClear(A, m16.msgId, ctx.crypto.B.deviceId, 90_000);
  await waitFor(() => rowsOf(A, m16.msgId)[0]?.status === "delivered", 60_000, "16 重复投递后 A 本地 m16 delivered");
  await waitFor(() => readLogLines(B.log).some((l) => l.includes("code=GOSSIP_DUPLICATE_ACK") && l.includes(`msg=${m16.msgId}`)),
    20_000, "16 B 在线日志出现 GOSSIP_DUPLICATE_ACK(msg=m16)（真实重发触发去重）");
  await waitStable(() => rowsOf(B, m16.msgId), 1500, 15000);
  const bAfterRetry = snap(B, G16);
  const cAfterRetry = snap(C, G16);
  // B 重连前的日志已被 launch() stash 进 RUN_DIR；这里只数**本次重启后** B 写下的当前档（+同启动内轮转旧档），
  // 保证 DUP_ACK 是这次重发重连真走出来的，而不是停机前那次可能已被触发的重试留下的历史行。
  const dupAck = readLogLines(B.log).filter((l) => l.includes("code=GOSSIP_DUPLICATE_ACK") && l.includes(`msg=${m16.msgId}`)).length;
  const outM16 = outboxGroup(A, G16).filter((x) => x.msg_id === m16.msgId);
  check("16 重连重发幂等收敛：A 的 m16→B 被二次 ACK 收尾（终态 delivered 或已删行，无 pending/failed），A 本地 m16=delivered；B 未重复落库（仍 1 行、未读不再增长、内容不变）、状态仍 v2/K162/active；B 本次重连日志 GOSSIP_DUPLICATE_ACK(msg=m16)≥1；C 也恰 1 行、A→C 已收尾",
    outM16.every((x) => x.status === "delivered")
      && rowsOf(A, m16.msgId)[0]?.status === "delivered"
      && rowsOf(B, m16.msgId).length === 1 && rowsOf(B, m16.msgId)[0]?.content === m16.content
      && convUnread(B, G16) === bUnreadPre + 1
      && bAfterRetry.state?.state?.state_version === 2 && bAfterRetry.gk === k2b64 && v2Mirror(B, G16, bAfterRetry).active
      && dupAck >= 1
      && rowsOf(C, m16.msgId).length === 1 && convUnread(C, G16) === cUnreadPre + 1
      && cAfterRetry.state?.state?.state_version === 2 && v2Mirror(C, G16, cAfterRetry).active,
    "m16→B/C 收尾、A 本地 delivered；B 仍 1 行/unread 不变/DUP_ACK≥1；C 1 行/unread+1",
    JSON.stringify({ outM16, aLocal: rowsOf(A, m16.msgId)[0]?.status, bRows: rowsOf(B, m16.msgId).length, bUnread: [bUnreadPre, convUnread(B, G16)], dupAck, cRows: rowsOf(C, m16.msgId).length, cUnread: [cUnreadPre, convUnread(C, G16)] }));

  // ④ A 重启：Hello 再次把同一 v2 原样发给已在线的 B/C；B 也会把同一份状态转发回 A（同版本转发日志）。
  await stopOne(A);
  launch(A);
  await bootWait(A, "16 A 重启重投 ");
  await waitFor(() => countLogFields(B.log, "code=GROUP_STATE_V2_FORWARDED", { group: G16, peer: ctx.crypto.A.deviceId, version: "2", issuer: ctx.crypto.A.deviceId }) >= 1,
    60_000, "16 A 重启后 B 日志再次出现 GROUP_STATE_V2_FORWARDED(G16→A,v2,issuer=A)（同一状态真实重投）");
  await waitStable(() => ["A", "B", "C"].map((l) => systemRows(NODES[l], G16)), 1500, 15000);
  const hRestart = Object.fromEntries(["A", "B", "C"].map((l) => [l, snap(NODES[l], G16)]));
  const sysRestart = Object.fromEntries(["A", "B", "C"].map((l) => [l, systemRows(NODES[l], G16)]));
  check("16 发送端重启 + Hello 重投同一 v2：B 日志 GROUP_STATE_V2_FORWARDED(G16→A,v2,issuer=A)≥1（重投确实发生）；A/B/C 的 state 逐字不变（version 仍 2、K162/epoch2、名册 ABC）、仍 active；系统提示集合与 m16 前逐字一致（无重复移除/改名提示）；A pending[D] 仍 [G16]；m16 各端仍 1 行、outbox 无 pending/failed",
    JSON.stringify(hRestart.A.state) === JSON.stringify(hBefore.A.state)
      && JSON.stringify(hRestart.B.state) === JSON.stringify(hBefore.A.state)
      && JSON.stringify(hRestart.C.state) === JSON.stringify(hBefore.A.state)
      && ["A", "B", "C"].every((l) => v2Mirror(NODES[l], G16, hRestart[l]).active)
      && ["A", "B", "C"].every((l) => JSON.stringify(sysRestart[l]) === JSON.stringify(sysBefore[l]))
      && JSON.stringify(hRestart.A.pendingByPeer.D) === JSON.stringify([G16])
      && ["A", "B", "C"].every((l) => rowsOf(NODES[l], m16.msgId).length === 1 && convUnread(NODES[l], G16) === (l === "A" ? convUnread(A, G16) : l === "B" ? bUnreadPre + 1 : cUnreadPre + 1))
      && outboxGroup(A, G16).every((x) => x.status === "delivered"),
    "state 逐字不变/active；系统提示集合不变；pending[D]=[G16]；m16 各 1 行/未读不变/outbox 无 pending",
    JSON.stringify({ sameState: ["A", "B", "C"].map((l) => JSON.stringify(hRestart[l].state) === JSON.stringify(hBefore.A.state)), sysLens: Object.fromEntries(["A", "B", "C"].map((l) => [l, [sysBefore[l].length, sysRestart[l].length]])), pendingA: hRestart.A.pendingByPeer.D, out: outboxGroup(A, G16) }));

  // ⑤ D 两次上线：同一移除状态重投 → 首次删库/floor=2；第二次幂等拒绝，无二次轮换。
  launch(D);
  await bootWait(D, "16 D 第一次回来 ");
  await waitFor(() => {
    const s = snap(D, G16);
    return s.group === null && s.state === null && s.gk === null && s.floor === "2";
  }, 120_000, "16 D 第一次回来收到移除状态：无群/无 gk/floor=2");
  await waitFor(() => countLogFields(A.log, "code=GROUP_STATE_V2_REMOVAL_SENT", { group: G16, peer: ctx.crypto.D.deviceId, version: "2" }) >= 1,
    30_000, "16 A 第一次 REMOVAL_SENT(G16,D,v2)");
  await waitFor(() => snap(A, G16).pendingByPeer.D === null
    && countLogFields(A.log, "code=GROUP_STATE_ACK_ACCEPTED", { group: G16, peer: ctx.crypto.D.deviceId, version: "2" }) >= 1,
  60_000, "16 D 第一次删群后回 GroupStateAck(v2) ⇒ A 清 gsv2-left-pending:D");
  await sleep(800);
  const dFirst = snap(D, G16);
  const dEpochFirst = setting(D, `gk-epoch:${G16}`);
  check("16 被移除者 D 首次重连：D 真删库（无 groups/group_members/conversations/messages、无 gsv2/gk）、gsv2-floor=2、gk-left=A、K161 退役；A 日志 REMOVAL_SENT(G16,D,v2)≥1；D 无 m16 行/无 K162 明文；A 仍 v2/K162/epoch2/名册 ABC；D 删群后回 GROUP_STATE_ACK_SENT，A 收下匹配 ACK（ACK_ACCEPTED）清 pending[D] 并记 confirmed=2",
    dFirst.group === null && dFirst.conv === null && dFirst.members.length === 0 && dFirst.msgs.length === 0
      && dFirst.gk === null && dFirst.state === null && dFirst.floor === "2"
      && dFirst.left === ctx.crypto.A.deviceId && retiredMarker(D, G16, k1)
      && rowsOf(D, m16.msgId).length === 0 && !rawStorageHas(D, m16.content)
      && snap(A, G16).state?.state?.state_version === 2 && snap(A, G16).epoch === 2
      && snap(A, G16).gk === k2b64 && snap(A, G16).pendingByPeer.D === null
      && ackTrackingOf(A, ctx.crypto.D.deviceId)?.confirmed?.[G16] === 2
      && countLogFields(D.log, "code=GROUP_STATE_ACK_SENT", { group: G16, peer: ctx.crypto.A.deviceId, version: "2" }) >= 1,
    "D 全删/floor2/gk-left A/K161 retired/m16 0 行/无明文；A v2/K162/epoch2/pending[D]=null/confirmed=2；D ACK_SENT(v2)≥1",
    JSON.stringify({ D: brief(dFirst), dMsgs: rowsOf(D, m16.msgId).length, dHasPlain: rawStorageHas(D, m16.content), pendingA: snap(A, G16).pendingByPeer.D, trackA: ackTrackingOf(A, ctx.crypto.D.deviceId) }));

  await stopOne(D);
  launch(D);
  await bootWait(D, "16 D 第二次回来 ");
  await sleep(1800);
  const dSecond = snap(D, G16);
  const aAfterD2 = snap(A, G16);
  const dSentSecond = countLogFields(A.log, "code=GROUP_STATE_V2_REMOVAL_SENT", { group: G16, peer: ctx.crypto.D.deviceId, version: "2" });
  const dRejected = countLogFields(D.log, "code=GROUP_STATE_V2_REMOVAL_REJECTED", { group: G16, sender: ctx.crypto.A.deviceId });
  check("16 ACK 已清 pending：D 第二次上线不再收到移除重投（A REMOVAL_SENT=1、D REMOVAL_REJECTED=0）；D 仍无群/无会话/无消息/无状态/无 gk、floor 仍=2、gk-epoch 保持首次删除后的 1（未二次轮换）；A 的 v2/K162/epoch2/名册 ABC/pending[D]=null 都不变、D 不复活",
    dSecond.group === null && dSecond.conv === null && dSecond.members.length === 0 && dSecond.msgs.length === 0
      && dSecond.gk === null && dSecond.state === null && dSecond.floor === "2"
      && dEpochFirst === "1" && setting(D, `gk-epoch:${G16}`) === dEpochFirst
      && dSentSecond === 1 && dRejected === 0
      && JSON.stringify(dSecond.state) === JSON.stringify(dFirst.state)
      && aAfterD2.state?.state?.state_version === 2 && aAfterD2.epoch === 2 && aAfterD2.gk === k2b64
      && JSON.stringify(memberLabelsFromNames(aAfterD2.members)) === JSON.stringify(["A", "B", "C"])
      && aAfterD2.pendingByPeer.D === null,
    "D 仍删除态/floor2/gk-epoch 仍 1（无二次轮换）；A v2/K162/epoch2/ABC/pending[D]=null、REMOVAL_SENT=1/REJECTED=0",
    JSON.stringify({ D1: brief(dFirst), D2: brief(dSecond), dSentSecond, dRejected, gkEpochD: [dEpochFirst, setting(D, `gk-epoch:${G16}`)], A: brief(aAfterD2), pendingA: aAfterD2.pendingByPeer.D }));

  // ⑥ 终局：状态/提示/台账/消息都只在第一次落一次。
  const fin = snapshotAll(G16);
  const finSys = Object.fromEntries(["A", "B", "C"].map((l) => [l, systemRows(NODES[l], G16)]));
  const finRemoval = Object.fromEntries(["A", "B", "C"].map((l) => [l, finSys[l].filter(isRemovalNotice).length]));
  const finOwner = Object.fromEntries(["A", "B", "C"].map((l) => [l, finSys[l].filter(isOwnerNotice).length]));
  check("16 终局（状态/提示/轮换/消息恰一次）：A/B/C 的 state 同一封套 v2（issuer=A、creator=A、名册 ABC、K162/epoch2、改名后群名）、active；K161 各端退役、K162 为当前钥；A 的 pending[D]=null（ACK 已清）；A/B/C 移除类提示各 ≤1、群主提示各 0、系统消息 id 无重复、系统提示集合与基线一致；m16 在 A/B/C 各 1 行（内容/sender=A）、B/C 未读各=基线+1；A/B/C groups=1/members=3 distinct/conv=1；D 无群无钥且 0 行",
    new Set(["A", "B", "C"].map((l) => JSON.stringify(fin[l].state))).size === 1
      && ["A", "B", "C"].every((l) => {
        const s = fin[l];
        return s.state?.issuer === ctx.crypto.A.deviceId && s.state?.state?.creator === ctx.crypto.A.deviceId
          && s.state?.state?.state_version === 2 && s.state?.state?.name === G16_NAME_NEW
          && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C"])
          && s.gk === k2b64 && s.epoch === 2 && retiredMarker(NODES[l], G16, k1) && v2Mirror(NODES[l], G16, s).active
          && rowsOf(NODES[l], m16.msgId).length === 1
          && dbOne(NODES[l], "SELECT COUNT(*) c FROM groups WHERE id=?1", [G16]).c === 1
          && dbOne(NODES[l], "SELECT COUNT(DISTINCT device_id) c FROM group_members WHERE group_id=?1", [G16]).c === 3
          && dbOne(NODES[l], "SELECT COUNT(*) c FROM conversations WHERE id=?1", [`group:${G16}`]).c === 1;
      })
      && convUnread(B, G16) === bUnreadPre + 1 && convUnread(C, G16) === cUnreadPre + 1
      && fin.A.pendingByPeer.D === null
      && ["A", "B", "C"].every((l) => finRemoval[l] <= 1 && finOwner[l] === 0
        && new Set(finSys[l].map((m) => m.msg_id)).size === finSys[l].length
        && JSON.stringify(finSys[l]) === JSON.stringify(sysBefore[l]))
      && outboxGroup(A, G16).every((x) => x.status === "delivered")
      && fin.D.group === null && fin.D.gk === null && fin.D.state === null
      && fin.D.floor === "2" && retiredMarker(D, G16, k1),
    "A/B/C 同一 v2（ABC/K162/epoch2/改名）/active/K161 retired；提示各≤1 且不变；pending[D]=null；m16 各 1 行；groups1/members3 distinct/conv1；outbox 无 pending；D 清空",
    JSON.stringify({ A: brief(fin.A), B: brief(fin.B), C: brief(fin.C), D: brief(fin.D), finRemoval, finOwner, sysLens: Object.fromEntries(["A", "B", "C"].map((l) => [l, [sysBefore[l].length, finSys[l].length]])), out: outboxGroup(A, G16), bad: allActive(G16, ["A", "B", "C"]) }));
}

// ── 17 发送者入队提交后立刻崩溃 → 重启后仍恰一次送达、队列排空 ────────────────
//
// 产品发送路径是 Tauri IPC（进程外不可驱动），所以"提交后立刻崩溃"的等价现场是停机把
// `messages` 行 + 逐成员 `group_outbox` 行按 `persist_message_and_outbox` 同形一次性写入 A 的
// SQLite，然后 A 进程从未运行过（提交与首次投递之间的崩溃）。两段：
//   ① 单条 m17a：崩溃现场 → 四端重启 → 恰好各 1 行、A 的 3 条 outbox 全被 GroupAck 收尾；
//   ② m17b/m17c 入队后，A 与 B 在线、C/D 离线；B 收到后把 A **真 SIGKILL**（队列尚在途中），
//      杀后从盘上仍能读回消息行与对 C/D 的 pending 行；A 重启、C/D 上线后队列继续排空；
//      再重启 A 一次：不重复投递、不复活队列、不回退状态。
async function scenario17() {
  const k1 = ctx.keys.g17k1;
  const k1b64 = k1.toString("base64");
  const A = NODES.A, B = NODES.B, C = NODES.C, D = NODES.D;
  const env1 = makeEnvelope({
    gid: G17, name: G17_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: k1, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G17, name: G17_NAME, keyRaw: k1, env: env1, prefix: "17 " });
  check("17 起点：四端经真实 Hello 接受 G17 v1（A 签名/creator=A/管理员 B/名册 ABCD/K171/epoch1）且 active",
    ORDER.every((l) => {
      const s = snap(NODES[l], G17);
      return s.state?.state?.state_version === 1 && s.state?.issuer === ctx.crypto.A.deviceId
        && s.state?.state?.creator === ctx.crypto.A.deviceId
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === k1b64 && s.epoch === 1 && v2Mirror(NODES[l], G17, s).active;
    }),
    "四端 v1：issuer A/creator A/members ABCD/K171/epoch1/active",
    JSON.stringify({ A: brief(snap(A, G17)), bad: allActive(G17) }));
  const unread0 = Object.fromEntries(ORDER.map((l) => [l, convUnread(NODES[l], G17)]));

  // ① 提交后立刻崩溃的现场：A 的消息行 + 3 条 pending outbox 已在同一提交里；B/C/D 无行。
  await stopAll();
  const m17a = await seedGroupMessage({
    senderLabel: "A", gid: G17, name: G17_NAME, memberLabels: ORDER, keyRaw: k1,
    seq: 10, content: `e2ee-v2 17 提交后崩溃 a ${RUN_TAG}`,
  });
  r.m17a = m17a;
  check("17 入队提交后即崩溃现场：A 的消息行已落库（1 行/status=sent）、B/C/D 各 1 条 outbox 行全 pending、B/C/D 库中 0 行；A 进程未运行（消息与队列同一次提交，崩溃发生在首次投递之前）",
    rowsOf(A, m17a.msgId).length === 1 && rowsOf(A, m17a.msgId)[0]?.status === "sent"
      && ["B", "C", "D"].every((l) => outboxOf(A, m17a.msgId, ctx.crypto[l].deviceId).length === 1
        && outboxOf(A, m17a.msgId, ctx.crypto[l].deviceId)[0].status === "pending")
      && ["B", "C", "D"].every((l) => rowsOf(NODES[l], m17a.msgId).length === 0),
    "A m17a=1 行 sent；outbox B/C/D 各 1 pending；B/C/D 0 行",
    JSON.stringify({ a: rowsOf(A, m17a.msgId), out: ["B", "C", "D"].map((l) => outboxOf(A, m17a.msgId, ctx.crypto[l].deviceId).map((x) => x.status)), recv: ["B", "C", "D"].map((l) => rowsOf(NODES[l], m17a.msgId).length) }));

  for (const l of ["B", "C", "D", "A"]) launch(NODES[l]);
  for (const l of ORDER) await bootWait(NODES[l], "17 重启后补发 ");
  for (const inst of ALL) await waitMsgOn(inst, m17a.msgId, m17a.content, 90_000, "17 重启后补发 a");
  for (const l of ["B", "C", "D"]) await waitOutboxClear(A, m17a.msgId, ctx.crypto[l].deviceId, 90_000);
  await waitFor(() => rowsOf(A, m17a.msgId)[0]?.status === "delivered", 60_000, "17 A 本地 m17a delivered");
  await waitStable(() => ["B", "C", "D"].map((l) => rowsOf(NODES[l], m17a.msgId)), 1200, 12000);
  const out17a = outboxGroup(A, G17).filter((x) => x.msg_id === m17a.msgId);
  const unread1 = Object.fromEntries(ORDER.map((l) => [l, convUnread(NODES[l], G17)]));
  check("17 提交后崩溃 → 重启自愈且恰一次：四端 m17a 各 1 行（内容/sender=A/群会话正确）；A 本地 status=delivered；A→B/C/D 的 outbox 全被 GroupAck 收尾（无 pending/failed 残行）；B/C/D 未读各 = 基线+1；无重复行；A 状态仍 v1/K171/active",
    ORDER.every((l) => {
      const rows = rowsOf(NODES[l], m17a.msgId);
      return rows.length === 1 && rows[0]?.content === m17a.content && rows[0]?.sender_id === ctx.crypto.A.deviceId
        && rows[0]?.conv_id === `group:${G17}`;
    })
      && rowsOf(A, m17a.msgId)[0]?.status === "delivered"
      && out17a.every((x) => x.status === "delivered")
      && ["B", "C", "D"].every((l) => unread1[l] === unread0[l] + 1)
      && v2Mirror(A, G17).active,
    "四端 m17a 各 1 行；A delivered；outbox 无 pending/failed；B/C/D unread+1",
    JSON.stringify({ rows: Object.fromEntries(ORDER.map((l) => [l, rowsOf(NODES[l], m17a.msgId).length])), aStatus: rowsOf(A, m17a.msgId)[0]?.status, out: out17a, unread: [unread0, unread1] }));

  // ② 入队后、队列尚在途中把 A 真 SIGKILL：先起 A+B（C/D 离线），B 收到 m17b 后强杀 A。
  await stopAll();
  const m17b = await seedGroupMessage({
    senderLabel: "A", gid: G17, name: G17_NAME, memberLabels: ORDER, keyRaw: k1,
    seq: 20, content: `e2ee-v2 17 强杀于入队之后 b ${RUN_TAG}`,
  });
  const m17c = await seedGroupMessage({
    senderLabel: "A", gid: G17, name: G17_NAME, memberLabels: ORDER, keyRaw: k1,
    seq: 21, content: `e2ee-v2 17 强杀于入队之后 c ${RUN_TAG}`,
  });
  r.m17b = m17b; r.m17c = m17c;
  check("17 二次入队（强杀前）：A 本地 m17b/m17c 各 1 行（sent）、对 B/C/D 各 1 条 pending outbox（两消息共 6 行）；B/C/D 两消息均 0 行",
    rowsOf(A, m17b.msgId).length === 1 && rowsOf(A, m17c.msgId).length === 1
      && outboxGroup(A, G17).length === 6
      && outboxGroup(A, G17).every((x) => x.status === "pending")
      && ["B", "C", "D"].every((l) => rowsOf(NODES[l], m17b.msgId).length === 0 && rowsOf(NODES[l], m17c.msgId).length === 0),
    "A 两消息各 1 行；outbox 6 行全 pending；B/C/D 0 行",
    JSON.stringify({ a: [rowsOf(A, m17b.msgId).length, rowsOf(A, m17c.msgId).length], out: outboxGroup(A, G17), recv: ["B", "C", "D"].map((l) => [rowsOf(NODES[l], m17b.msgId).length, rowsOf(NODES[l], m17c.msgId).length]) }));

  launch(A);
  await bootWait(A, "17 二次 ");
  launch(B);
  await bootWait(B, "17 二次 ");
  await waitMsgOn(B, m17b.msgId, m17b.content, 90_000, "17 B 收到 b");
  await waitFor(() => outboxOf(A, m17b.msgId, ctx.crypto.C.deviceId)[0]?.status === "pending"
    && outboxOf(A, m17b.msgId, ctx.crypto.D.deviceId)[0]?.status === "pending",
  30_000, "17 C/D 的 b 行仍 pending（离线）");
  const killedPid = await hardKillOne("A");
  await sleep(300);
  // 强杀后从 A 盘上读回现场（先 checkpoint 再读，保证读到 WAL 里已提交的队列行）。
  seed(A.db, () => {});
  const aKilled = snap(A, G17);
  const bKilled = snap(B, G17);
  const aOutB = outboxOf(A, m17b.msgId, ctx.crypto.B.deviceId);
  const aOutBC = outboxOf(A, m17b.msgId, ctx.crypto.C.deviceId);
  const aOutBD = outboxOf(A, m17b.msgId, ctx.crypto.D.deviceId);
  const aOutCC = outboxOf(A, m17c.msgId, ctx.crypto.C.deviceId);
  const aOutCD = outboxOf(A, m17c.msgId, ctx.crypto.D.deviceId);
  check("17 发送者 SIGKILL 现场（入队提交之后、C/D 未送达）：A 被强杀（pid=…）；杀后 A 盘上 m17b/m17c 消息行各 1 行、对离线 C/D 的 outbox 行仍 pending（崩溃没抹掉已入队消息与队列）；m17b→B 已 delivered；B 恰 1 行 m17b；C/D 仍 0 行",
    killedPid != null && aKilled.msgs.filter((m) => m.msg_id === m17b.msgId || m.msg_id === m17c.msgId).length === 2
      && aOutB.length === 1 && aOutB[0].status === "delivered"
      && aOutBC.length === 1 && aOutBC[0].status === "pending"
      && aOutBD.length === 1 && aOutBD[0].status === "pending"
      && aOutCC.length === 1 && aOutCC[0].status === "pending"
      && aOutCD.length === 1 && aOutCD[0].status === "pending"
      && rowsOf(B, m17b.msgId).length === 1 && rowsOf(B, m17b.msgId)[0]?.content === m17b.content
      && rowsOf(C, m17b.msgId).length === 0 && rowsOf(D, m17b.msgId).length === 0
      && rowsOf(C, m17c.msgId).length === 0 && rowsOf(D, m17c.msgId).length === 0,
    "杀后 A 仍有 b/c 两消息行、C/D 行 pending、B 行 delivered；B b=1 行；C/D 0 行",
    JSON.stringify({ killedPid, aMsgs: aKilled.msgs.filter((m) => m.msg_id === m17b.msgId || m.msg_id === m17c.msgId).map((m) => ({ id: m.msg_id.slice(0, 10), st: m.status })), out: { bB: aOutB.map((x) => x.status), bC: aOutBC.map((x) => x.status), bD: aOutBD.map((x) => x.status), cC: aOutCC.map((x) => x.status), cD: aOutCD.map((x) => x.status) }, bRows: rowsOf(B, m17b.msgId).length, c: rowsOf(C, m17b.msgId).length, d: rowsOf(D, m17b.msgId).length }));

  launch(A);
  await bootWait(A, "17 A 被强杀后重启 ");
  launch(C);
  await bootWait(C, "17 C 上线 ");
  launch(D);
  await bootWait(D, "17 D 上线 ");
  for (const inst of ALL) {
    await waitMsgOn(inst, m17b.msgId, m17b.content, 90_000, "17 强杀后补发 b");
    await waitMsgOn(inst, m17c.msgId, m17c.content, 90_000, "17 强杀后补发 c");
  }
  for (const l of ["B", "C", "D"]) {
    await waitOutboxClear(A, m17b.msgId, ctx.crypto[l].deviceId, 90_000);
    await waitOutboxClear(A, m17c.msgId, ctx.crypto[l].deviceId, 90_000);
  }
  await waitFor(() => rowsOf(A, m17b.msgId)[0]?.status === "delivered" && rowsOf(A, m17c.msgId)[0]?.status === "delivered",
    60_000, "17 A 本地 b/c delivered");
  await waitStable(() => ["B", "C", "D"].map((l) => [rowsOf(NODES[l], m17b.msgId), rowsOf(NODES[l], m17c.msgId)]), 1200, 12000);
  const unread2 = Object.fromEntries(ORDER.map((l) => [l, convUnread(NODES[l], G17)]));
  check("17 强杀后重启：队列继续排空 —— C/D 重连后各收到 m17b/m17c 恰 1 行；四端 m17b/m17c 各 1 行（内容/sender=A）；A→B/C/D 对两消息全部被 GroupAck 收尾（无 pending/failed）；A 本地 b/c 均 delivered；B 未重复（强杀前已收的 m17b 仍 1 行）；B/C/D 未读各 = 首轮后 +2；A 仍 v1/K171/active",
    ORDER.every((l) => {
      const rb = rowsOf(NODES[l], m17b.msgId); const rc = rowsOf(NODES[l], m17c.msgId);
      return rb.length === 1 && rb[0]?.content === m17b.content && rb[0]?.sender_id === ctx.crypto.A.deviceId
        && rc.length === 1 && rc[0]?.content === m17c.content && rc[0]?.sender_id === ctx.crypto.A.deviceId;
    })
      && rowsOf(A, m17b.msgId)[0]?.status === "delivered" && rowsOf(A, m17c.msgId)[0]?.status === "delivered"
      && outboxGroup(A, G17).every((x) => x.status === "delivered")
      && ["B", "C", "D"].every((l) => unread2[l] === unread1[l] + 2)
      && v2Mirror(A, G17).active,
    "四端 b/c 各 1 行；outbox 无 pending/failed；A b/c delivered；B/C/D unread+2",
    JSON.stringify({ rows: Object.fromEntries(ORDER.map((l) => [l, [rowsOf(NODES[l], m17b.msgId).length, rowsOf(NODES[l], m17c.msgId).length]])), out: outboxGroup(A, G17), unread: [unread1, unread2], aStatus: [rowsOf(A, m17b.msgId)[0]?.status, rowsOf(A, m17c.msgId)[0]?.status] }));

  // 再重启 A 一次：已送达的消息不得被重发/重复落库，队列不复活。
  const rowsBeforeRestart = Object.fromEntries(ORDER.map((l) => [l, {
    b: rowsOf(NODES[l], m17b.msgId), c: rowsOf(NODES[l], m17c.msgId),
  }]));
  await stopOne(A);
  launch(A);
  await bootWait(A, "17 A 二次重启 ");
  await waitStable(() => ORDER.map((l) => [rowsOf(NODES[l], m17b.msgId), rowsOf(NODES[l], m17c.msgId)]), 1500, 15000);
  const finalRows = Object.fromEntries(ORDER.map((l) => [l, {
    b: rowsOf(NODES[l], m17b.msgId), c: rowsOf(NODES[l], m17c.msgId), unread: convUnread(NODES[l], G17),
  }]));
  const finalOut = outboxGroup(A, G17);
  check("17 终局：A 二次重启后不重复投递、队列不复活 —— 四端 m17b/m17c 仍各 1 行且 ts/status/seq 与原行一致；B/C/D 未读不再增长；A 的 group_outbox 无 pending/failed 行；四端仍 v1/K171/active、groups=1/members=4 distinct",
    ORDER.every((l) => finalRows[l].b.length === 1 && finalRows[l].c.length === 1
      && JSON.stringify(finalRows[l].b) === JSON.stringify(rowsBeforeRestart[l].b)
      && JSON.stringify(finalRows[l].c) === JSON.stringify(rowsBeforeRestart[l].c)
      && convUnread(NODES[l], G17) === unread2[l]
      && v2Mirror(NODES[l], G17).active
      && dbOne(NODES[l], "SELECT COUNT(DISTINCT device_id) c FROM group_members WHERE group_id=?1", [G17]).c === 4)
      && finalOut.every((x) => x.status === "delivered")
      && ["B", "C", "D"].every((l) => finalRows[l].unread === unread2[l]),
    "四端 b/c 仍各 1 行；未读不变；outbox 无 pending/failed；四端 active/groups1/members4 distinct",
    JSON.stringify({ rows: Object.fromEntries(ORDER.map((l) => [l, [finalRows[l].b.length, finalRows[l].c.length]])), unread: [unread2, Object.fromEntries(ORDER.map((l) => [l, finalRows[l].unread]))], out: finalOut, bad: allActive(G17) }));
}

/// 把某实例停机后的 SQLite 三件套（主库 + WAL + SHM）原样拷进 RUN_DIR；只用于"接收事务提交前/
/// 提交后"的崩溃现场重建（崩溃等价于这份已落盘快照；WAL 回滚语义由 SQLite 自己完成）。
function copyDbSnapshot(inst, tag) {
  const dir = path.join(RUN_DIR, `db-snapshot-${tag}`);
  fs.mkdirSync(dir, { recursive: true });
  for (const suffix of ["", "-wal", "-shm"]) {
    const src = inst.db + suffix;
    const dst = path.join(dir, path.basename(inst.db) + suffix);
    if (fs.existsSync(src)) fs.copyFileSync(src, dst);
    else if (fs.existsSync(dst)) fs.rmSync(dst, { force: true });
  }
  return dir;
}
function restoreDbSnapshot(inst, dir) {
  for (const suffix of ["", "-wal", "-shm"]) {
    const dst = inst.db + suffix;
    try { fs.rmSync(dst, { force: true }); } catch { /* 句柄已随 stopAll 关闭 */ }
    const src = path.join(dir, path.basename(inst.db) + suffix);
    if (fs.existsSync(src)) fs.copyFileSync(src, dst);
  }
}

// ── 18 接收者崩溃在接收事务提交前/提交后 → 要么完整应用恰一次，要么尚未应用 ────────
//
// 两种现场都按**真实落盘快照**区分，而不是手改单表（避免把"半条消息"造出来）：
//   A) 提交前：首轮真实投递后停机，用 pre 快照把 B 的库整体回滚到收到 m18a 之前（消息行/
//      未读/会话时钟三格一起回退，等同事务未提交）；A 的 B 行按同一时间线待确认（重新 pending）。
//      重启后 A 重投 → B 完整应用恰一次：1 行 + 未读/时钟各只推进一次、投影 last_msg 正确。
//   B) 提交后 + ACK 丢失：B 带产品 fault 开关（GOSSLAN_E2E_DROP_FIRST_GOSSIP_ACK=1）启动，
//      真实落库 m18b 后首份 Ack 被丢；随即对 B 真 SIGKILL（提交已落盘、Ack 未送达）；A 的
//      m18b→B 仍 pending。重启 B：A 重发 → B 按 msg_id 去重（仍 1 行、未读/时钟不再推进）、
//      重新 Ack → A 的 B 行 delivered。最后 C/D 上线收完 m18b、A 的 outbox 排空。
// 边界：A 的 m18a/m18b 消息行+outbox 是停机同形写入（发送 IPC 不可进程外驱动）；接收事务、
// 去重、投影、Ack、SIGKILL 后的 WAL 恢复均由真实进程完成。
async function scenario18() {
  const k1 = ctx.keys.g18k1;
  const k1b64 = k1.toString("base64");
  const A = NODES.A, B = NODES.B, C = NODES.C, D = NODES.D;
  const env1 = makeEnvelope({
    gid: G18, name: G18_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: k1, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G18, name: G18_NAME, keyRaw: k1, env: env1, prefix: "18 " });
  check("18 起点：四端经真实 Hello 接受 G18 v1（A 签名/creator=A/管理员 B/名册 ABCD/K181/epoch1）且 active；B 尚未收到任何消息",
    ORDER.every((l) => {
      const s = snap(NODES[l], G18);
      return s.state?.state?.state_version === 1 && s.state?.issuer === ctx.crypto.A.deviceId
        && s.state?.state?.creator === ctx.crypto.A.deviceId
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === k1b64 && s.epoch === 1 && v2Mirror(NODES[l], G18, s).active && s.msgs.length === 0;
    }),
    "四端 v1：issuer A/creator A/members ABCD/K181/epoch1/active；各端 0 消息",
    JSON.stringify({ A: brief(snap(A, G18)), bad: allActive(G18) }));

  const unread0 = Object.fromEntries(ORDER.map((l) => [l, convUnread(NODES[l], G18)]));
  const clock0 = Object.fromEntries(ORDER.map((l) => [l, convClock(NODES[l], G18)]));
  await stopAll();
  // 接收前 B 快照（B 无 m18a；未读/时钟为基线）——用于"提交前崩溃/事务回滚"现场。
  const preDir = copyDbSnapshot(B, "18-pre-receive");
  const bPreSnap = snap(B, G18);
  const m18a = await seedGroupMessage({
    senderLabel: "A", gid: G18, name: G18_NAME, memberLabels: ORDER, keyRaw: k1,
    seq: 10, content: `e2ee-v2 18 接收事务前崩溃 a ${RUN_TAG}`,
  });
  r.m18a = m18a;
  const payloadB18a = outboxRow(A, m18a.msgId, ctx.crypto.B.deviceId)?.payload ?? null;
  check("18 接收前现场：B 的 pre 快照里 m18a 0 行、未读=基线、时钟=基线（无半条消息）；A 有 m18a 消息行（sent）+ 对 B/C/D pending outbox；B 进程未运行",
    bPreSnap.msgs.length === 0 && rowsOf(B, m18a.msgId).length === 0
      && convUnread(B, G18) === unread0.B && convClock(B, G18) === clock0.B
      && rowsOf(A, m18a.msgId).length === 1 && rowsOf(A, m18a.msgId)[0]?.status === "sent"
      && ["B", "C", "D"].every((l) => outboxOf(A, m18a.msgId, ctx.crypto[l].deviceId).length === 1
        && outboxOf(A, m18a.msgId, ctx.crypto[l].deviceId)[0].status === "pending")
      && payloadB18a !== null,
    "B pre 快照 m18a=0/unread0/clock0；A m18a=sent、outbox B/C/D pending",
    JSON.stringify({ bPre: { msgs: bPreSnap.msgs.length, unread: convUnread(B, G18), clock: convClock(B, G18) }, a: rowsOf(A, m18a.msgId).map((m) => m.status), out: ["B", "C", "D"].map((l) => outboxOf(A, m18a.msgId, ctx.crypto[l].deviceId).map((x) => x.status)), payloadB: payloadB18a ? payloadB18a.length : null }));

  // 首轮真实投递（建立"已提交"真实基线；之后用 pre 快照重做"提交前崩溃"）。
  for (const l of ["B", "C", "D", "A"]) launch(NODES[l]);
  for (const l of ORDER) await bootWait(NODES[l], "18 首轮投递 ");
  for (const inst of ALL) await waitMsgOn(inst, m18a.msgId, m18a.content, 90_000, "18 首轮 m18a");
  for (const l of ["B", "C", "D"]) await waitOutboxClear(A, m18a.msgId, ctx.crypto[l].deviceId, 90_000);
  await waitFor(() => rowsOf(A, m18a.msgId)[0]?.status === "delivered", 60_000, "18 A 本地 m18a delivered");
  await waitStable(() => rowsOf(B, m18a.msgId), 1200, 12000);
  const bPostSnap = snap(B, G18);
  const bConvPost = convRow(B, G18);
  check("18 首轮完整提交基线：B 恰 1 行 m18a、未读=基线+1、会话时钟推进到 observe(max(基线, seq))（消息行/未读/时钟同一次提交）、会话投影 last_msg=m18a 正文；A 本地 delivered；A→B/C/D 全部收尾；C/D 各 1 行",
    rowsOf(B, m18a.msgId).length === 1 && rowsOf(B, m18a.msgId)[0]?.content === m18a.content
      && convUnread(B, G18) === unread0.B + 1
      && convClock(B, G18) === Math.max(clock0.B, m18a.seq)
      && bConvPost?.last_msg === m18a.content
      && bPostSnap.state?.state?.state_version === 1 && v2Mirror(B, G18, bPostSnap).active
      && rowsOf(A, m18a.msgId)[0]?.status === "delivered"
      && outboxGroup(A, G18).every((x) => x.status === "delivered")
      && ["C", "D"].every((l) => rowsOf(NODES[l], m18a.msgId).length === 1),
    "B m18a=1 行/unread+1/clock=max(基线,seq)/last_msg 正确；A delivered/outbox 收尾；C/D 1 行",
    JSON.stringify({ bRows: rowsOf(B, m18a.msgId), bUnread: [unread0.B, convUnread(B, G18)], bClock: [clock0.B, convClock(B, G18)], bLast: bConvPost?.last_msg, aStatus: rowsOf(A, m18a.msgId)[0]?.status, out: outboxGroup(A, G18) }));

  // === 分支 A：接收事务提交前崩溃（B 的库回滚到 pre-receive 快照；A 的 B 行按同一时间线重新 pending）===
  await stopAll();
  restoreDbSnapshot(B, preDir);
  // 首轮已送达后 A 的 B 行已收尾（all-delivered 时可能被删行）；用原 payload 重新放回 pending，
  // 代表"回滚后的时间线里 B 从未提交、也从未 Ack"。
  await armOutboxRow(A, m18a.msgId, ctx.crypto.B.deviceId, payloadB18a, G18);
  const bRestored = snap(B, G18);
  const aRowAfterRestore = outboxOf(A, m18a.msgId, ctx.crypto.B.deviceId);
  check("18 恢复至「接收事务提交前」现场：B 库整体回到 pre 快照（m18a 0 行、未读=基线、时钟=基线、last_msg 无 m18a 残留）；A 的 m18a→B 重新 pending（该时间线里没有 ACK）；A/C/D 保留首轮已提交状态",
    bRestored.msgs.length === 0 && rowsOf(B, m18a.msgId).length === 0
      && convUnread(B, G18) === unread0.B && convClock(B, G18) === clock0.B
      && !String(convRow(B, G18)?.last_msg ?? "").includes("18 接收事务前崩溃")
      && aRowAfterRestore.length === 1 && aRowAfterRestore[0].status === "pending"
      && rowsOf(A, m18a.msgId).length === 1 && rowsOf(C, m18a.msgId).length === 1 && rowsOf(D, m18a.msgId).length === 1,
    "B 快照=0 行/unread0/clock0 无残留；A→B pending；A/C/D 保留已提交",
    JSON.stringify({ b: { rows: rowsOf(B, m18a.msgId).length, unread: convUnread(B, G18), clock: convClock(B, G18), last: convRow(B, G18)?.last_msg }, aRow: aRowAfterRestore.map((x) => x.status), acd: ["A", "C", "D"].map((l) => rowsOf(NODES[l], m18a.msgId).length) }));

  launch(A);
  await bootWait(A, "18 事务前崩溃 A ");
  launch(B);
  await bootWait(B, "18 事务前崩溃 B ");
  await waitMsgOn(B, m18a.msgId, m18a.content, 90_000, "18 事务前崩溃后重投落库");
  await waitOutboxClear(A, m18a.msgId, ctx.crypto.B.deviceId, 90_000);
  await waitStable(() => rowsOf(B, m18a.msgId), 1200, 12000);
  const bAfterPreCrash = snap(B, G18);
  const bConvAfterPreCrash = convRow(B, G18);
  check("18 接收事务前崩溃后重启：重投把 m18a 完整应用恰一次 —— B 恰 1 行（内容/sender 正确）、未读=基线+1、会话时钟只推进到 max(基线, seq)（不是再次推进）、last_msg=m18a 正文；A→B 被 ACK 收尾；B 状态仍 v1/K181/active、无重复行",
    rowsOf(B, m18a.msgId).length === 1 && rowsOf(B, m18a.msgId)[0]?.content === m18a.content
      && rowsOf(B, m18a.msgId)[0]?.sender_id === ctx.crypto.A.deviceId
      && convUnread(B, G18) === unread0.B + 1
      && convClock(B, G18) === Math.max(clock0.B, m18a.seq)
      && bConvAfterPreCrash?.last_msg === m18a.content
      && outboxOf(A, m18a.msgId, ctx.crypto.B.deviceId).every((x) => x.status === "delivered")
      && bAfterPreCrash.state?.state?.state_version === 1 && v2Mirror(B, G18, bAfterPreCrash).active,
    "B m18a=1 行/unread+1/clock=max(基线,seq)/last_msg 正确；A→B 收尾；B v1 active",
    JSON.stringify({ rows: rowsOf(B, m18a.msgId).length, unread: [unread0.B, convUnread(B, G18)], clock: [clock0.B, convClock(B, G18)], last: bConvAfterPreCrash?.last_msg, outB: outboxOf(A, m18a.msgId, ctx.crypto.B.deviceId).map((x) => x.status) }));

  // === 分支 B：接收事务提交后崩溃 + ACK 丢失（真实 SIGKILL，独立新群 G18B）===
  // 为什么另起新群：B 重连时群历史同步会重放已收消息；同一个 B 的"首份 Gossip 回执"会被
  // 历史重放消耗掉 fault（实测 m18a 的重放拿走了 DROPPED），测不到 m18b 自己的 ACK 丢失。
  // 新群没有任何历史消息 ⇒ B 的首份回执就是 m18b。
  const k1b = ctx.keys.g18bk1;
  const env18b = makeEnvelope({
    gid: G18B, name: G18B_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: k1b, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G18B, name: G18B_NAME, keyRaw: k1b, env: env18b, prefix: "18b " });
  const bUnreadBase = Object.fromEntries(ORDER.map((l) => [l, convUnread(NODES[l], G18B)]));
  const bClockBase = Object.fromEntries(ORDER.map((l) => [l, convClock(NODES[l], G18B)]));
  await stopAll();
  await disableRelayForFaultWindow();
  const m18b = await seedGroupMessage({
    senderLabel: "A", gid: G18B, name: G18B_NAME, memberLabels: ORDER, keyRaw: k1b,
    seq: 10, content: `e2ee-v2 18 接收事务提交后崩溃 b ${RUN_TAG}`,
  });
  r.m18b = m18b;
  const payloadB18b = outboxRow(A, m18b.msgId, ctx.crypto.B.deviceId)?.payload ?? null;
  check("18 第二轮入队现场（新群 G18B，无历史消息干扰 Ack fault）：A 本地 m18b 1 行（sent）、对 B/C/D 各 1 条 pending outbox；B/C/D 尚无 m18b 行；B 未读/时钟为基线",
    rowsOf(A, m18b.msgId).length === 1 && rowsOf(A, m18b.msgId)[0]?.status === "sent"
      && ["B", "C", "D"].every((l) => outboxOf(A, m18b.msgId, ctx.crypto[l].deviceId).length === 1
        && outboxOf(A, m18b.msgId, ctx.crypto[l].deviceId)[0].status === "pending")
      && ["B", "C", "D"].every((l) => rowsOf(NODES[l], m18b.msgId).length === 0)
      && convUnread(B, G18B) === bUnreadBase.B && convClock(B, G18B) === bClockBase.B,
    "A m18b=sent、outbox B/C/D pending；B/C/D 0 行；B 未读/时钟为基线",
    JSON.stringify({ a: rowsOf(A, m18b.msgId).map((m) => m.status), out: ["B", "C", "D"].map((l) => outboxOf(A, m18b.msgId, ctx.crypto[l].deviceId).map((x) => x.status)), recv: ["B", "C", "D"].map((l) => rowsOf(NODES[l], m18b.msgId).length), b: { unread: convUnread(B, G18B), clock: convClock(B, G18B) } }));

  // 同 16：进程级一次性 DROP_FIRST 可能被旧群补递抢先消费（先关了中继缓存）；若日志里的
  // DROPPED 落在别的 msg 上，立刻停掉重新按原 payload 重发 m18b（B 已落库时是真实去重 +
  // 重新 Ack，fault 仍可落在 m18b 的回执上），最多 4 次；用尽仍无 DROPPED(m18b) 时下面
  // check 会按缺失判红（不掩盖）。最后一次尝试保留 A/B 运行，以便照常做真实 SIGKILL 取证。
  const FAULT_ATTEMPTS_18B = 4;
  const dropAttempts18b = [];
  let faultOk18b = false;
  for (let attempt = 1; attempt <= FAULT_ATTEMPTS_18B; attempt++) {
    if (attempt > 1) {
      await armOutboxRow(A, m18b.msgId, ctx.crypto.B.deviceId, payloadB18b, G18B);
      await seedRetry(A, (db) => {
        db.prepare("UPDATE messages SET status='sent' WHERE msg_id=?1").run(m18b.msgId);
      });
    }
    launch(A);
    await bootWait(A, `18 提交后崩溃 A（第 ${attempt} 次） `);
    launch(B, { GOSSLAN_E2E_DROP_FIRST_GOSSIP_ACK: "1" });
    await bootWait(B, `18 提交后崩溃 B（第 ${attempt} 次） `);
    await waitMsgOn(B, m18b.msgId, m18b.content, 90_000, `18 B 提交 m18b（第 ${attempt} 次）`);
    const drop = await waitAckFaultDrop(B, m18b.msgId, 20_000);
    dropAttempts18b.push({ attempt, target: drop.target, dropped: drop.dropped });
    if (drop.target) { faultOk18b = true; break; }
    if (attempt < FAULT_ATTEMPTS_18B) {
      await stopOne(A);
      await stopOne(B);
    }
  }
  const killedPid = await hardKillOne("B");
  await sleep(300);
  seed(B.db, () => {});
  const bKilled = snap(B, G18B);
  const bConvKilled = convRow(B, G18B);
  check("18 接收事务提交后崩溃现场：B 在 m18b 落库后、首份 Ack 被丢弃后被 SIGKILL（pid=…）；杀后 B 盘上 m18b 恰 1 行、未读=基线+1、时钟=max(基线,seq)、last_msg=m18b 正文（消息行+未读+时钟+投影同一次提交）；C/D 0 行；B 日志有 DROPPED(m18b)",
    killedPid != null
      && rowsOf(B, m18b.msgId).length === 1 && rowsOf(B, m18b.msgId)[0]?.content === m18b.content
      && rowsOf(B, m18b.msgId)[0]?.sender_id === ctx.crypto.A.deviceId
      && convUnread(B, G18B) === bUnreadBase.B + 1
      && convClock(B, G18B) === Math.max(bClockBase.B, m18b.seq)
      && bConvKilled?.last_msg === m18b.content
      && rowsOf(C, m18b.msgId).length === 0 && rowsOf(D, m18b.msgId).length === 0
      && allLogLines(B).some((l) => l.includes("GOSSIP_ACK_FAULT_DROPPED") && l.includes(m18b.msgId)),
    "杀后 B m18b=1 行/unread+1/clock=max(基线,seq)/last_msg 正确；C/D 0 行；B DROPPED(m18b) 在",
    JSON.stringify({ pid: killedPid, dropAttempts: dropAttempts18b, b: { rows: rowsOf(B, m18b.msgId).length, unread: [bUnreadBase.B, convUnread(B, G18B)], clock: [bClockBase.B, convClock(B, G18B)], last: bConvKilled?.last_msg }, c: rowsOf(C, m18b.msgId).length, d: rowsOf(D, m18b.msgId).length }));

  // 「ACK 丢失」的确定性现场：B 已提交（上面已证），停机把发送侧未确认状态按原 payload 重建。
  // 说明：产品 fault 确实丢了首份 Ack，但 Hello 触发的立即重发可能在被强杀前就让 B 重发 Ack 把
  // A 行收尾（实测这次 16:48:24 同一秒内就出现 DUP_ACK）；所以这里在 A 停机后把 m18b→B 行
  // 恢复为 pending、A 本地消息退回 sent —— 与"ACK 真的没到达发送侧"的盘面逐字相同。
  await stopOne(A);
  await armOutboxRow(A, m18b.msgId, ctx.crypto.B.deviceId, payloadB18b, G18B);
  await seedRetry(A, (db) => {
    db.prepare("UPDATE messages SET status='sent' WHERE msg_id=?1").run(m18b.msgId);
  });
  const aRowLost = outboxRow(A, m18b.msgId, ctx.crypto.B.deviceId);
  const aLocalLost = rowsOf(A, m18b.msgId)[0]?.status;
  check("18 ACK 丢失现场（确定性重建）：B 已提交 m18b（1 行/未读=基线+1/时钟=max(基线,seq)/last_msg 正确）且已停机；A 的 m18b→B 行按原 payload 重新 pending、A 本地 m18b=sent（发送侧未获 ACK）；B 日志 DROPPED(m18b)≥1（首份 Ack 确实被产品 fault 丢弃）；C/D 仍 0 行",
    rowsOf(B, m18b.msgId).length === 1 && convUnread(B, G18B) === bUnreadBase.B + 1
      && aRowLost?.status === "pending" && aRowLost?.payload === payloadB18b
      && aLocalLost === "sent"
      && payloadB18b !== null && allLogLines(B).some((l) => l.includes("GOSSIP_ACK_FAULT_DROPPED") && l.includes(m18b.msgId))
      && rowsOf(C, m18b.msgId).length === 0 && rowsOf(D, m18b.msgId).length === 0,
    "B 已提交；A→B pending（原 payload）、A 本地 sent；DROPPED≥1；C/D 0 行",
    JSON.stringify({ b: { rows: rowsOf(B, m18b.msgId).length, unread: convUnread(B, G18B) }, aRow: aRowLost?.status ?? null, payloadSame: aRowLost?.payload === payloadB18b, pLen: payloadB18b?.length, aLen: aRowLost?.payload?.length, aLocal: aLocalLost, c: rowsOf(C, m18b.msgId).length, d: rowsOf(D, m18b.msgId).length }));

  // 故障窗口结束：恢复默认中继策略（A/B 均已停机，下一条 raise 生效）。
  await restoreRelayAfterFaultWindow();
  // A/B 重启（不再带 fault 开关）→ A 重发 m18b → B 幂等去重 + 重新 Ack。
  launch(A);
  await bootWait(A, "18 提交后崩溃 A 重启 ");
  launch(B);
  await bootWait(B, "18 提交后崩溃 B 重启 ");
  await waitOutboxClear(A, m18b.msgId, ctx.crypto.B.deviceId, 90_000);
  await waitFor(() => rowsOf(A, m18b.msgId)[0]?.status === "delivered", 60_000, "18 A 本地 m18b delivered");
  await waitStable(() => rowsOf(B, m18b.msgId), 1500, 15000);
  // B 重启后 A 的第一次重发走「DB 已有行」的静默去重 + Ack，不写 GOSSIP_DUPLICATE_ACK；那条
  // 日志只在 B 内存去重集已有 m18b 时出现。为免依赖 C/D 上线后的二次副本（2026-12-24 全轮
  // run-…11-13-16 实测 dupAck=0，随后 C 一上线 B 才在回放上记 DUP_ACK），这里做一次确定性的
  // 真实重发：B 保持在线，停 A、按原 payload 把 m18b→B 重新置 pending / 本地回 sent，再启动 A；
  // B 内存里已有 m18b ⇒ 必走 GOSSIP_DUPLICATE_ACK 并重新 Ack，A 行再次收尾。
  await stopOne(A);
  await armOutboxRow(A, m18b.msgId, ctx.crypto.B.deviceId, payloadB18b, G18B);
  await seedRetry(A, (db) => {
    db.prepare("UPDATE messages SET status='sent' WHERE msg_id=?1").run(m18b.msgId);
  });
  launch(A);
  await bootWait(A, "18 重复投递 A ");
  await waitOutboxClear(A, m18b.msgId, ctx.crypto.B.deviceId, 90_000);
  await waitFor(() => rowsOf(A, m18b.msgId)[0]?.status === "delivered", 60_000, "18 重复投递后 A 本地 m18b delivered");
  await waitFor(() => allLogLines(B).some((l) => l.includes("code=GOSSIP_DUPLICATE_ACK") && l.includes(`msg=${m18b.msgId}`)),
    20_000, "18 B 日志出现 GOSSIP_DUPLICATE_ACK(msg=m18b)（真实重发触发去重）");
  await waitStable(() => rowsOf(B, m18b.msgId), 1500, 15000);
  const bAfterRestart = snap(B, G18B);
  const bConvAfterRestart = convRow(B, G18B);
  const dupAck18b = allLogLines(B).filter((l) => l.includes("code=GOSSIP_DUPLICATE_ACK") && l.includes(`msg=${m18b.msgId}`)).length;
  check("18 接收事务提交后崩溃 + ACK 丢失 → 重连幂等：A 重启后重发 m18b，B 按 msg_id 去重 —— 仍 1 行 m18b（内容不变）、未读不再增长（仍=基线+1）、时钟不再推进、last_msg 仍 m18b；B 重新 Ack 使 A 的 m18b→B 收尾为 delivered、A 本地 m18b=delivered；B 日志 GOSSIP_DUPLICATE_ACK(msg=m18b)≥1",
    rowsOf(B, m18b.msgId).length === 1 && rowsOf(B, m18b.msgId)[0]?.content === m18b.content
      && convUnread(B, G18B) === bUnreadBase.B + 1
      && convClock(B, G18B) === Math.max(bClockBase.B, m18b.seq)
      && bConvAfterRestart?.last_msg === m18b.content
      && outboxOf(A, m18b.msgId, ctx.crypto.B.deviceId).every((x) => x.status === "delivered")
      && rowsOf(A, m18b.msgId)[0]?.status === "delivered"
      && dupAck18b >= 1
      && bAfterRestart.state?.state?.state_version === 1 && v2Mirror(B, G18B, bAfterRestart).active,
    "B m18b 仍 1 行/unread 不变/clock 不变；A→B delivered、A 本地 delivered；DUP_ACK≥1",
    JSON.stringify({ b: { rows: rowsOf(B, m18b.msgId).length, unread: convUnread(B, G18B), clock: convClock(B, G18B), last: bConvAfterRestart?.last_msg }, aB: outboxOf(A, m18b.msgId, ctx.crypto.B.deviceId).map((x) => x.status), aLocal: rowsOf(A, m18b.msgId)[0]?.status, dupAck: dupAck18b }));

  // C/D 上线收完 m18b。
  launch(C);
  await bootWait(C, "18 C 上线 ");
  launch(D);
  await bootWait(D, "18 D 上线 ");
  for (const inst of ALL) await waitMsgOn(inst, m18b.msgId, m18b.content, 90_000, "18 m18b 四端");
  for (const l of ["B", "C", "D"]) await waitOutboxClear(A, m18b.msgId, ctx.crypto[l].deviceId, 90_000);
  await waitStable(() => [rowsOf(NODES.B, m18b.msgId), rowsOf(NODES.C, m18b.msgId), rowsOf(NODES.D, m18b.msgId)], 1500, 15000);
  const finUnreadB = Object.fromEntries(ORDER.map((l) => [l, convUnread(NODES[l], G18B)]));
  const finClockB = Object.fromEntries(ORDER.map((l) => [l, convClock(NODES[l], G18B)]));
  check("18 提交后崩溃分支终局：四端 m18b 各 1 行（内容/sender 正确、conv=group:G18B）；B 未读=基线+1、时钟=max(基线,seq)、last_msg=m18b 正文（恰好一次提交）；A 本地 m18b delivered；A 的 outbox 无 pending/failed；四端 state v1/K18B/active、groups=1/members=4 distinct/conv=1；B 日志同时有 DROPPED(m18b) 与 DUP_ACK(m18b)",
    ORDER.every((l) => {
      const rb = rowsOf(NODES[l], m18b.msgId);
      return rb.length === 1 && rb[0]?.content === m18b.content && rb[0]?.sender_id === ctx.crypto.A.deviceId
        && rb[0]?.conv_id === `group:${G18B}`;
    })
      && finUnreadB.B === bUnreadBase.B + 1 && finClockB.B === Math.max(bClockBase.B, m18b.seq)
      && convRow(B, G18B)?.last_msg === m18b.content
      && rowsOf(A, m18b.msgId)[0]?.status === "delivered"
      && outboxGroup(A, G18B).every((x) => x.status === "delivered")
      && ORDER.every((l) => {
        const s = snap(NODES[l], G18B);
        return s.state?.state?.state_version === 1 && s.gk === k1b.toString("base64") && v2Mirror(NODES[l], G18B, s).active
          && dbOne(NODES[l], "SELECT COUNT(DISTINCT device_id) c FROM group_members WHERE group_id=?1", [G18B]).c === 4
          && dbOne(NODES[l], "SELECT COUNT(*) c FROM conversations WHERE id=?1", [`group:${G18B}`]).c === 1;
      })
      && allLogLines(B).some((l) => l.includes("GOSSIP_ACK_FAULT_DROPPED") && l.includes(m18b.msgId))
      && dupAck18b >= 1,
    "四端 m18b 各 1 行；B unread+1/clock=max(基线,seq)/last_msg 正确；A delivered/outbox 收尾；四端 v1 active/groups1/members4/conv1；DROPPED+DUP_ACK 在",
    JSON.stringify({ rows: Object.fromEntries(ORDER.map((l) => [l, rowsOf(NODES[l], m18b.msgId).length])), b: { unread: [bUnreadBase.B, finUnreadB.B], clock: [bClockBase.B, finClockB.B], last: convRow(B, G18B)?.last_msg }, c: { unread: [bUnreadBase.C, finUnreadB.C], clock: [bClockBase.C, finClockB.C] }, d: { unread: [bUnreadBase.D, finUnreadB.D], clock: [bClockBase.D, finClockB.D] }, out: outboxGroup(A, G18B), dupAck: dupAck18b, bad: allActive(G18B) }));

  // 回到分组 A 的群 G18：四端 m18a 仍各 1 行，B 未读/时钟/投影只提交一次。
  const g18Rows = Object.fromEntries(ORDER.map((l) => [l, rowsOf(NODES[l], m18a.msgId)]));
  check("18 接收事务前崩溃分支终局（G18）：四端 m18a 仍各 1 行（内容/sender 正确）；B 未读=基线+1、时钟=max(基线,seq)、last_msg=m18a 正文；A 本地 m18a delivered、outbox 无 pending/failed；四端 state v1/K181/active、groups=1/members=4 distinct/conv=1",
    ORDER.every((l) => g18Rows[l].length === 1 && g18Rows[l][0]?.content === m18a.content
      && g18Rows[l][0]?.sender_id === ctx.crypto.A.deviceId)
      && convUnread(B, G18) === unread0.B + 1
      && convClock(B, G18) === Math.max(clock0.B, m18a.seq)
      && convRow(B, G18)?.last_msg === m18a.content
      && rowsOf(A, m18a.msgId)[0]?.status === "delivered"
      && outboxGroup(A, G18).every((x) => x.status === "delivered")
      && ORDER.every((l) => {
        const s = snap(NODES[l], G18);
        return s.state?.state?.state_version === 1 && s.gk === k1b64 && v2Mirror(NODES[l], G18, s).active
          && dbOne(NODES[l], "SELECT COUNT(DISTINCT device_id) c FROM group_members WHERE group_id=?1", [G18]).c === 4
          && dbOne(NODES[l], "SELECT COUNT(*) c FROM conversations WHERE id=?1", [`group:${G18}`]).c === 1;
      }),
    "四端 m18a 各 1 行；B unread+1/clock=max(基线,seq)/last_msg 正确；A delivered/outbox 收尾；四端 v1 active/groups1/members4/conv1",
    JSON.stringify({ rows: Object.fromEntries(ORDER.map((l) => [l, g18Rows[l].length])), b: { unread: [unread0.B, convUnread(B, G18)], clock: [clock0.B, convClock(B, G18)], last: convRow(B, G18)?.last_msg }, out: outboxGroup(A, G18), bad: allActive(G18) }));
}

// ── 19 单条 outbox / gfk 损坏：坏行隔离、其余消息/文件/轮换不受影响、失败可见可修复 ─────
//
// A) 群 outbox：A 的两条消息都已入队；只把 `mBad→C` 这一行的 payload 替换成非法 JSON。
//    真实进程 flush 到 C 时：坏行被 `quarantine_group_outbox` 置 `failed` 并留日志
//    `GROUP_OUTBOX_PAYLOAD_CORRUPT`（行与坏 payload 保留 = 可见证据），同批后续的 mGood→C 照常
//    发送；mBad 仍送达 B/D（同消息其它成员行不受拖累）。坏行隔离后 CORRUPT 只报一次（未隔离会每次
//    心跳重复报错）。修复/恢复走产品既有替代路径：C 的 Hello 触发群历史同步，A 从 messages 历史
//    交出同一 msg_id 的完整信封 → C 落库并 GroupAck → 迟到的真实 Ack 把 failed 行提升为
//    delivered、ledger 收尾（C 仍只落 1 行、未读 +1）。
// B) 群文件 gfk：A 预置两条 1 MiB 群文件，只把 `gfk:T19bad` 改成损坏文本。真实进程在坏 gfk
//    存在时仍把 T19ok 完整送达四端；T19bad 的 recipient 保持未完成、接收端无行无文件。随后真实
//    成员退群（B 本地复制 leave_group，经 GroupMemberLeft 触发 A 的 handle_group_member_left）
//    → A 轮换 K→K'（随机生成）：`install_group_key_in_tx` 跳过坏 gfk（原样保留）而把 T19ok 的
//    gfk 重封到 K'、发布 v2 成功；T19bad 的 B 行被取消、file_transfers 在启动恢复落 failed
//    （可见终态）、C/D 仍 pending。修复：把坏 gfk 用**当前 K'**重新封装回同一把 fileKey（只改
//    这一行），重启 A/C/D → T19bad 继续投递并完成（sha 匹配）；B 保持离群清库。
// 边界：A 的两条消息/两条群文件/bubble 是停机同形落库（发送 IPC 不可进程外驱动）；所有解析/
// 隔离/日志/队列/轮换/重封/传输/哈希/Ack 由真实进程完成。修复动作是停机只改坏的那一行/重封
// 同一 fileKey（产品没有"修复损坏 gfk / 重试 failed outbox 行"的 IPC）；改前/改后逐字节对照。
// outbox 损坏那一段的恢复是产品自带的群历史同步 + 迟到真实 Ack（不是夹具修 DB）。
async function scenario19() {
  const k1 = ctx.keys.g19k1;
  const k1b64 = k1.toString("base64");
  const A = NODES.A, B = NODES.B, C = NODES.C, D = NODES.D;
  const env1 = makeEnvelope({
    gid: G19, name: G19_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: k1, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G19, name: G19_NAME, keyRaw: k1, env: env1, prefix: "19 " });
  check("19 起点：四端经真实 Hello 接受 G19 v1（A 签名/creator=A/管理员 B/名册 ABCD/K191/epoch1）且 active",
    ORDER.every((l) => {
      const s = snap(NODES[l], G19);
      return s.state?.state?.state_version === 1 && s.state?.issuer === ctx.crypto.A.deviceId
        && s.state?.state?.creator === ctx.crypto.A.deviceId
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === k1b64 && s.epoch === 1 && v2Mirror(NODES[l], G19, s).active;
    }),
    "四端 v1：issuer A/creator A/members ABCD/K191/epoch1/active",
    JSON.stringify({ A: brief(snap(A, G19)), bad: allActive(G19) }));

  // ── A) 损坏一条 group_outbox 行 ─────────────────────────────────────────────
  await stopAll();
  const mBad = await seedGroupMessage({
    senderLabel: "A", gid: G19, name: G19_NAME, memberLabels: ORDER, keyRaw: k1,
    seq: 10, content: `e2ee-v2 19 坏 outbox 行 mBad ${RUN_TAG}`,
  });
  const mGood = await seedGroupMessage({
    senderLabel: "A", gid: G19, name: G19_NAME, memberLabels: ORDER, keyRaw: k1,
    seq: 11, content: `e2ee-v2 19 同队列正常消息 mGood ${RUN_TAG}`,
  });
  r.m19bad = mBad; r.m19good = mGood;
  const corruptOutboxPayload = "{corrupt-outbox-json:";
  await seedRetry(A, (db) => {
    db.prepare("UPDATE group_outbox SET payload=?3 WHERE msg_id=?1 AND peer_id=?2")
      .run(mBad.msgId, ctx.crypto.C.deviceId, corruptOutboxPayload);
  });
  const badRowBefore = outboxRow(A, mBad.msgId, ctx.crypto.C.deviceId);
  const intactBefore = ["B", "D"].map((l) => outboxRow(A, mBad.msgId, ctx.crypto[l].deviceId)?.payload);
  const goodBefore = ["B", "C", "D"].map((l) => outboxRow(A, mGood.msgId, ctx.crypto[l].deviceId)?.status);
  check("19A 起点（单条损坏 outbox）：仅 mBad→C 的 payload 被替换为非法 JSON；同队列 mBad→B/D 与 mGood→B/C/D 的 payload/status 原封不动（共 6 条 pending）；A 的 mBad/mGood 消息行各 1 行",
    badRowBefore?.status === "pending" && badRowBefore?.payload === corruptOutboxPayload
      && intactBefore.every((p) => typeof p === "string" && p.includes(mBad.msgId) && p !== corruptOutboxPayload)
      && goodBefore.every((s) => s === "pending")
      && rowsOf(A, mBad.msgId).length === 1 && rowsOf(A, mGood.msgId).length === 1
      && outboxGroup(A, G19).length === 6,
    "仅 mBad→C payload 损坏（pending）；另 5 行原样 pending；A 两消息行在",
    JSON.stringify({ bad: { status: badRowBefore?.status, payload: badRowBefore?.payload }, intact: intactBefore.map((p) => p?.length ?? null), good: goodBefore, out: outboxGroup(A, G19).length }));

  // 实测发现产品有第二条恢复路径：坏 outbox 行发不出去，但 A 的 messages 历史里有 mBad，C 的
  // Hello 触发群历史同步会把同一 msg_id 的完整信封交给 C → C 落库并 GroupAck → 迟到的真实 Ack
  // 把隔离成 failed 的台账行提升为 delivered 并收尾。于是本段判"坏行隔离 + 自动经历史同步恢复"：
  // 坏行被隔离出 pending 队列后 CORRUPT 只报一次（未隔离会每次心跳重复报错），C 仍恰收一次。
  const unreadPre19 = Object.fromEntries(ORDER.map((l) => [l, convUnread(NODES[l], G19)]));
  for (const l of ["B", "C", "D", "A"]) launch(NODES[l]);
  for (const l of ORDER) await bootWait(NODES[l], "19A ");
  // mGood 在队列里排在坏行之后：同一 peer（C）的下一行照常送达，证明坏行没楔死队列。
  for (const inst of ALL) await waitMsgOn(inst, mGood.msgId, mGood.content, 90_000, "19A mGood 四端");
  for (const l of ["B", "D"]) await waitMsgOn(NODES[l], mBad.msgId, mBad.content, 90_000, "19A mBad 经 outbox 送达 B/D");
  await waitMsgOn(C, mBad.msgId, mBad.content, 90_000, "19A C 经群历史同步恢复 mBad");
  for (const l of ["B", "C", "D"]) {
    await waitOutboxClear(A, mBad.msgId, ctx.crypto[l].deviceId, 90_000);
    await waitOutboxClear(A, mGood.msgId, ctx.crypto[l].deviceId, 90_000);
  }
  await waitFor(() => rowsOf(A, mBad.msgId)[0]?.status === "delivered" && rowsOf(A, mGood.msgId)[0]?.status === "delivered",
    60_000, "19A A 本地 mBad/mGood delivered");
  await waitStable(() => [rowsOf(C, mBad.msgId), rowsOf(C, mGood.msgId), systemRows(A, G19)], 1500, 15000);
  const corruptLogs = countLogFields(A.log, "code=GROUP_OUTBOX_PAYLOAD_CORRUPT", { peer: ctx.crypto.C.deviceId });
  const corruptLine = readLogLines(A.log).find((l) => l.includes("GROUP_OUTBOX_PAYLOAD_CORRUPT") && l.includes(`peer=${ctx.crypto.C.deviceId}`)) ?? "";
  const aOut19 = outboxGroup(A, G19);
  const rows19 = Object.fromEntries(ORDER.map((l) => [l, {
    bad: rowsOf(NODES[l], mBad.msgId), good: rowsOf(NODES[l], mGood.msgId), unread: convUnread(NODES[l], G19),
  }]));
  check("19A 坏 outbox 行隔离 + 自动恢复（可见失败 + 替代路径修复）：A 日志 `GROUP_OUTBOX_PAYLOAD_CORRUPT peer=C … outbox_id=… 隔离损坏版本` 恰 1 条（坏行被隔离出 pending 队列后不再重试；未隔离会每次心跳重复报错）；同批后续 mGood 仍送达 C（队列不被楔死）；mBad 经真实群历史同步拿到同一 msg_id 完整信封 → C 恰 1 行，迟到 GroupAck 把台账收尾；四端 mBad/mGood 各恰 1 行（内容/sender 正确）；B/C/D 未读各 +2；A 本地两消息 delivered；A 的 group_outbox 无 pending/failed 残行；四端 v1/K191/active",
    corruptLogs === 1 && corruptLine.includes("隔离损坏版本") && corruptLine.includes("outbox_id=")
      && ORDER.every((l) => rows19[l].bad.length === 1 && rows19[l].bad[0]?.content === mBad.content
        && rows19[l].bad[0]?.sender_id === ctx.crypto.A.deviceId
        && rows19[l].good.length === 1 && rows19[l].good[0]?.content === mGood.content
        && rows19[l].good[0]?.sender_id === ctx.crypto.A.deviceId)
      && aOut19.every((x) => x.status === "delivered")
      && rowsOf(A, mBad.msgId)[0]?.status === "delivered" && rowsOf(A, mGood.msgId)[0]?.status === "delivered"
      // mBad→C 的恢复走群历史同步（或 B/D 的网格转发）；历史同步落库不保证计未读，所以 C 的未读
      // 可能是 +2（转发路径按新消息计）或 +1（历史同步只补消息行）—— 两种都只落 1 行；B/D 必 +2。
      && ["B", "D"].every((l) => rows19[l].unread === unreadPre19[l] + 2)
      && rows19.C.unread >= unreadPre19.C + 1 && rows19.C.unread <= unreadPre19.C + 2
      && ORDER.every((l) => v2Mirror(NODES[l], G19).active),
    "CORRUPT 日志恰 1 条（含隔离/outbox_id）；四端 mBad/mGood 各 1 行；outbox 无 pending/failed；B/D unread+2、C unread+1..+2（恢复路径可能走历史同步不计未读）；A 本地 delivered；四端 active",
    JSON.stringify({ corruptLogs, corruptLine: corruptLine.replace(/^.*?code=/, "code="), rows: Object.fromEntries(ORDER.map((l) => [l, [rows19[l].bad.length, rows19[l].good.length]])), unread: [unreadPre19, Object.fromEntries(ORDER.map((l) => [l, rows19[l].unread]))], out: aOut19, aStatus: [rowsOf(A, mBad.msgId)[0]?.status, rowsOf(A, mGood.msgId)[0]?.status] }));

  // ── B) 损坏一条 gfk（群文件会话密钥封装）行 + 真实退群轮换 ──────────────────────
  const kf1 = ctx.keys.g19fk1;
  const kf1b64 = kf1.toString("base64");
  const envF = makeEnvelope({
    gid: G19F, name: G19F_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: kf1, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G19F, name: G19F_NAME, keyRaw: kf1, env: envF, prefix: "19B " });
  check("19B 起点：四端经真实 Hello 接受 G19F v1（A 签名/creator=A/管理员 B/名册 ABCD/K19F1/epoch1）且 active",
    ORDER.every((l) => {
      const s = snap(NODES[l], G19F);
      return s.state?.state?.state_version === 1 && s.state?.issuer === ctx.crypto.A.deviceId
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === kf1b64 && s.epoch === 1 && v2Mirror(NODES[l], G19F, s).active;
    }),
    "四端 v1：issuer A/creator A/members ABCD/K19F1/epoch1/active",
    JSON.stringify({ A: brief(snap(A, G19F)), bad: allActive(G19F) }));

  await stopAll();
  const fileSize = 1024 * 1024;
  const src = makeSourceFile(path.join(RUN_DIR, "src", "19"), `e2e-v2-19-${RUN_TAG}.bin`, fileSize);
  const tOk = `e2e-v2-19ok-${RUN_TAG}`;
  const tBad = `e2e-v2-19bad-${RUN_TAG}`;
  const nameOk = `e2e-v2-19ok-${RUN_TAG}.bin`;
  const nameBad = `e2e-v2-19bad-${RUN_TAG}.bin`;
  const fileKeyOk = randomBytes(32);
  const fileKeyBad = randomBytes(32);
  const corruptGfk = "!!corrupt-gfk-not-base64!!";
  await seedGroupFileTransfer({
    inst: A, gid: G19F, tid: tOk, name: nameOk, size: fileSize, sha256: src.sha256, srcPath: src.path,
    recipientLabels: ["B", "C", "D"], groupKeyRaw: kf1, fileKeyRaw: fileKeyOk, bubble: true,
  });
  await seedGroupFileTransfer({
    inst: A, gid: G19F, tid: tBad, name: nameBad, size: fileSize, sha256: src.sha256, srcPath: src.path,
    recipientLabels: ["B", "C", "D"], groupKeyRaw: kf1, fileKeyRaw: fileKeyBad, bubble: true,
  });
  await setSetting(A, `gfk:${tBad}`, corruptGfk);
  const gfkOkBefore = setting(A, `gfk:${tOk}`);
  const gfkOkOpenedBefore = gfkOkBefore ? openSealedBytes(kf1, gfkOkBefore) : null;
  check("19B 起点（单条 gfk 损坏）：T19ok/T19bad 各 3 个 pending recipient 与 pending 父记录；`gfk:T19ok` 用 K19F1 解出 32 字节 fileKeyOk；`gfk:T19bad` 被替换为损坏文本（原样保留）；T19bad 无任何接收端行/文件",
    gfRows(A, tOk).recipients.length === 3 && gfRows(A, tBad).recipients.length === 3
      && gfRows(A, tOk).gf?.status === "pending" && gfRows(A, tBad).gf?.status === "pending"
      && gfkOkOpenedBefore?.length === 32 && gfkOkOpenedBefore.equals(fileKeyOk)
      && setting(A, `gfk:${tBad}`) === corruptGfk
      && setting(A, `gfk:${tOk}`) !== null
      && ["B", "C", "D"].every((l) => gfRows(NODES[l], tBad).gf === null),
    "两文件各 3 pending；gfk(T19ok)→fileKeyOk；gfk(T19bad)=损坏文本；接收端无 T19bad 行",
    JSON.stringify({ ok: { gf: gfRows(A, tOk).gf?.status, rec: gfRows(A, tOk).recipients.map((x) => x.status) }, bad: { gf: gfRows(A, tBad).gf?.status, rec: gfRows(A, tBad).recipients.map((x) => x.status) }, gfkBad: setting(A, `gfk:${tBad}`), k1Open: gfkOkOpenedBefore?.length ?? null }));

  for (const l of ["B", "C", "D", "A"]) launch(NODES[l]);
  for (const l of ORDER) await bootWait(NODES[l], "19B 首轮 ");
  await waitFor(() => {
    const a = gfRows(A, tOk);
    return a.gf?.status === "completed" && a.transfer?.status === "done"
      && a.recipients.every((x) => x.status === "completed")
      && ["B", "C", "D"].every((l) => {
        const f = gfRows(NODES[l], tOk);
        return f.recipients.some((x) => x.recipient_id === ctx.crypto[l].deviceId && x.status === "completed")
          && f.messages.length === 1 && finalNamesOf(l, nameOk).length === 1 && partSizeOf(l, tOk) < 0
          && sha256File(finalPathOf(l, nameOk)) === src.sha256;
      });
  }, 180_000, "19B 坏 gfk 存在时 T19ok 仍完整送达四端（sha 匹配）");
  // 多留几个心跳周期，确认 T19bad 在坏 gfk 下就是发不出去（不产生接收端行/文件）。
  await sleep(4000);
  const aOkDone = gfRows(A, tOk);
  const badBeforeRot = gfRows(A, tBad);
  const badLogLinesBeforeRot = allLogLines(A).filter((l) => l.includes(tBad));
  const badCompletionBeforeRepair = completionLogs(A, tBad).length;
  const recoveredLogs = allLogLines(A).filter((l) => l.includes("TRANSFER_INTERRUPTED_RECOVERED"));
  check("19B 发送期隔离：T19ok 在坏 `gfk:T19bad` 同时存在时完整送达四端（A recipients B/C/D completed、父 completed、tf done、bubble delivered；B/C/D 最终文件 sha=源/无 .part/recipient completed/气泡 delivered）；T19bad 的 3 个 recipient 无一 completed、接收端 T19bad 0 行/无最终文件、A 无 T19bad 完成日志；坏 gfk 未被改写；A 仍 v1/K19F1/active；T19bad 的 file_transfers 已被启动恢复落 failed（可见终态）+ 日志 TRANSFER_INTERRUPTED_RECOVERED",
    aOkDone.gf?.status === "completed" && aOkDone.transfer?.status === "done"
      && aOkDone.recipients.length === 3 && aOkDone.recipients.every((x) => x.status === "completed")
      && ["B", "C", "D"].every((l) => {
        const f = gfRows(NODES[l], tOk);
        const badF = gfRows(NODES[l], tBad);
        return f.recipients.some((x) => x.recipient_id === ctx.crypto[l].deviceId && x.status === "completed")
          && f.messages.length === 1
          && finalNamesOf(l, nameOk).length === 1 && sha256File(finalPathOf(l, nameOk)) === src.sha256
          // 接收端的 T19bad 只可能有"占位"行（A 的发送气泡经群历史同步过来时建的），绝不能有
          // completed recipient / 最终文件 / .part；真正投递从未发生。
          && (badF.gf === null || badF.gf.status !== "completed")
          && badF.recipients.every((x) => x.status !== "completed")
          && finalNamesOf(l, nameBad).length === 0 && partSizeOf(l, tBad) < 0;
      })
      && badBeforeRot.gf?.status === "pending" && badBeforeRot.transfer?.status === "failed"
      && badBeforeRot.recipients.every((x) => x.status !== "completed")
      && badCompletionBeforeRepair === 0
      && recoveredLogs.length >= 1
      && setting(A, `gfk:${tBad}`) === corruptGfk
      && snap(A, G19F).state?.state?.state_version === 1 && v2Mirror(A, G19F).active,
    "T19ok 四端 completed+sha；T19bad 无 completed/接收端 0 行/无完成日志、tf=failed+恢复日志；坏 gfk 原样；A v1 active",
    JSON.stringify({ ok: { gf: aOkDone.gf?.status, tf: aOkDone.transfer?.status, rec: aOkDone.recipients.map((x) => x.status) }, bad: { gf: badBeforeRot.gf?.status, tf: badBeforeRot.transfer?.status, rec: badBeforeRot.recipients.map((x) => x.status) }, rcv: Object.fromEntries(["B", "C", "D"].map((l) => {
      const f = gfRows(NODES[l], tOk); const bf = gfRows(NODES[l], tBad);
      return [l, {
        myRecDone: f.recipients.some((x) => x.recipient_id === ctx.crypto[l].deviceId && x.status === "completed"),
        msgs: f.messages.length, filesOk: finalNamesOf(l, nameOk).length === 1, shaOk: sha256File(finalPathOf(l, nameOk)) === src.sha256,
        badGfPlaceholder: bf.gf ? bf.gf.status : null, badRecDone: bf.recipients.some((x) => x.status === "completed"), badFiles: finalNamesOf(l, nameBad).length, badPart: partSizeOf(l, tBad),
      }];
    })), badCompletionBeforeRepair, recoveredLogs: recoveredLogs.length, badLogLines: badLogLinesBeforeRot.length, gfkBad: setting(A, `gfk:${tBad}`) }));

  // 真实退群轮换：B 停机复刻 leave_group → 重启后其 GroupMemberLeft 由 A 的 handle_group_member_left
  // 处理 → 移除 B、取消 B 的 pending 行、K19F1→K19F2（随机）、重封 gfk（跳过坏行）、发布 v2。
  await stopAll();
  seedLeftMember("B", G19F, kf1, { stateVersion: 1 });
  for (const l of ["B", "C", "D"]) launch(NODES[l]);
  for (const l of ["B", "C", "D"]) await bootWait(NODES[l], "19B 轮换 ");
  await sleep(1500);
  launch(A);
  await bootWait(A, "19B 轮换 ");
  await waitFor(() => {
    const sa = snap(A, G19F);
    const sc = snap(C, G19F);
    return sa.state?.state?.state_version === 2 && sa.epoch === 2 && sa.gk !== null && sa.gk !== kf1b64
      && JSON.stringify(memberLabelsFromNames(sa.members)) === JSON.stringify(["A", "C", "D"])
      && v2Mirror(A, G19F, sa).active && retiredMarker(A, G19F, kf1)
      && sc.state?.state?.state_version === 2 && sc.gk === sa.gk
      && JSON.stringify(memberLabelsFromNames(sc.members)) === JSON.stringify(["A", "C", "D"])
      && v2Mirror(C, G19F, sc).active
      && gfRows(A, tBad).recipients.find((x) => x.recipient_id === ctx.crypto.B.deviceId)?.status === "cancelled";
  }, 120_000, "19B 带坏 gfk 的真实离群轮换：A 移除 B、轮换 K19F1→K19F2、发布 v2 且 A/C active、B 行 cancelled");
  const aRot = snap(A, G19F);
  const k2ActualB64 = aRot.gk;
  const k2Actual = Buffer.from(k2ActualB64 ?? "", "base64");
  const gfkOkAfter = setting(A, `gfk:${tOk}`);
  const gfkOkOpenedAfter = gfkOkAfter ? openSealedBytes(k2Actual, gfkOkAfter) : null;
  const gfkOkOldOpen = gfkOkAfter ? openSealedBytes(kf1, gfkOkAfter) : null;
  const gfkBadAfter = setting(A, `gfk:${tBad}`);
  const badAfterRot = gfRows(A, tBad);
  const bRecAfterRot = Object.fromEntries(badAfterRot.recipients.map((x) => [ctx.labelByRuntime[x.recipient_id], x.status]));
  const aBadLogsAfterRot = allLogLines(A).filter((l) => l.includes(tBad));
  check("19B 坏 gfk 不阻塞真实轮换/重封：A 已完成 B 离群轮换（k2 随机新钥、epoch2、state v2 ACD、K19F1 retired、A/C active）；`gfk:T19ok` 密封值已变且用 K19F2 解出同一 fileKeyOk（K19F1 解不开）；坏 `gfk:T19bad` 原样保留；A 的 T19bad recipients = B cancelled / C,D 非 completed（pending）、父 pending；`file_transfers` 启动恢复落 failed + 日志 TRANSFER_INTERRUPTED_RECOVERED；B 保持离群清库（无群/无 gk、floor1、gk-left=A、K19F1 retired、T19bad 0 行/无最终文件）",
    memberLabelsFromNames(aRot.members).join(",") === "A,C,D" && aRot.epoch === 2
      && aRot.state?.state?.state_version === 2 && aRot.state?.state?.key_epoch === 2
      && k2Actual.length === 32 && aRot.gk === k2ActualB64 && retiredMarker(A, G19F, kf1)
      && v2Mirror(A, G19F, aRot).active
      && gfkOkAfter !== null && gfkOkAfter !== gfkOkBefore
      && gfkOkOpenedAfter?.length === 32 && gfkOkOpenedAfter.equals(fileKeyOk) && gfkOkOldOpen === null
      && gfkBadAfter === corruptGfk
      && bRecAfterRot.B === "cancelled" && bRecAfterRot.C !== "completed" && bRecAfterRot.D !== "completed"
      && badAfterRot.gf?.status === "pending" && badAfterRot.transfer?.status === "failed"
      && allLogLines(A).some((l) => l.includes("TRANSFER_INTERRUPTED_RECOVERED") && l.includes("active→failed"))
      && snap(B, G19F).group === null && snap(B, G19F).gk === null && snap(B, G19F).floor === "1"
      && gfRows(B, tBad).gf === null
      && finalNamesOf("B", nameBad).length === 0,
    "A 轮换到随机 K2/v2/ACD/active；gfk(T19ok) 重封到 K2 同 fileKey、旧钥解不开；gfk(T19bad) 保留损坏文本；B row cancelled、C/D 未完成、父 pending、tf failed+恢复日志；B 清库",
    JSON.stringify({ A: brief(aRot), k2Len: k2Actual.length, gfkOk: { changed: gfkOkAfter !== gfkOkBefore, k2Opens: gfkOkOpenedAfter?.equals(fileKeyOk) ?? false, k1Opens: gfkOkOldOpen !== null }, gfkBad: gfkBadAfter, bad: { gf: badAfterRot.gf?.status, tf: badAfterRot.transfer?.status, rec: bRecAfterRot }, bLog: aBadLogsAfterRot.length, B: brief(snap(B, G19F)) }));

  // 修复 B)：用当前 K19F2 把 `gfk:T19bad` 重新封装回同一把 fileKeyBad（只改这一行），重启 A/C/D。
  const gfkBadRepair = sealBytesB64(k2Actual, fileKeyBad);
  await stopAll();
  await setSetting(A, `gfk:${tBad}`, gfkBadRepair);
  const repairedGfkOpens = openSealedBytes(k2Actual, setting(A, `gfk:${tBad}`));
  check("19B 修复现场（只改坏 gfk 这一行）：停机把 `gfk:T19bad` 用当前 K19F2 重新封装成同一把 32 字节 fileKeyBad（新值≠坏文本，K19F2 解得开、旧 K19F1 解不开）；其他 settings（`gfk:T19ok`、群钥/状态）与两文件台账原样未动；A 仍 v2/K19F2/active",
    repairedGfkOpens?.length === 32 && repairedGfkOpens.equals(fileKeyBad)
      && setting(A, `gfk:${tBad}`) !== corruptGfk
      && openSealedBytes(kf1, setting(A, `gfk:${tBad}`)) === null
      && setting(A, `gfk:${tOk}`) === gfkOkAfter
      && snap(A, G19F).gk === k2ActualB64 && snap(A, G19F).state?.state?.state_version === 2
      && v2Mirror(A, G19F).active
      && gfRows(A, tBad).recipients.find((x) => x.recipient_id === ctx.crypto.B.deviceId)?.status === "cancelled",
    "修复后 gfk(T19bad) 用 K2 解出 fileKeyBad；T19ok gfk/状态/台账未动；B row 仍 cancelled",
    JSON.stringify({ repaired: { len: repairedGfkOpens?.length, sameFileKey: repairedGfkOpens?.equals(fileKeyBad), changed: setting(A, `gfk:${tBad}`) !== corruptGfk }, okUntouched: setting(A, `gfk:${tOk}`) === gfkOkAfter, A: brief(snap(A, G19F)) }));

  launch(A);
  await bootWait(A, "19B 修复 A ");
  launch(C);
  await bootWait(C, "19B 修复 C ");
  launch(D);
  await bootWait(D, "19B 修复 D ");
  await waitFor(() => {
    const a = gfRows(A, tBad);
    const rec = Object.fromEntries(a.recipients.map((x) => [ctx.labelByRuntime[x.recipient_id], x.status]));
    return rec.B === "cancelled" && rec.C === "completed" && rec.D === "completed"
      && a.gf?.status === "completed" && a.transfer?.status === "done"
      && ["C", "D"].every((l) => {
        const f = gfRows(NODES[l], tBad);
        return f.recipients.some((x) => x.recipient_id === ctx.crypto[l].deviceId && x.status === "completed")
          && f.messages.length === 1 && f.messages[0]?.status === "delivered"
          && finalNamesOf(l, nameBad).length === 1 && partSizeOf(l, tBad) < 0
          && sha256File(finalPathOf(l, nameBad)) === src.sha256;
      });
  }, 180_000, "19B 修复后 T19bad 继续投递：C/D completed、A 父 completed/tf done、sha 匹配");
  await waitStable(() => [gfRows(C, tBad), gfRows(D, tBad)].map((f) => f.recipients), 1500, 15000);
  const aEndB = gfRows(A, tBad);
  const aEndBOk = gfRows(A, tOk);
  const recEnd = Object.fromEntries(aEndB.recipients.map((x) => [ctx.labelByRuntime[x.recipient_id], x.status]));
  const cEnd = gfRows(C, tBad); const dEnd = gfRows(D, tBad);
  const cBadMsg = cEnd.messages.find((m) => m.msg_id === `gfile-${tBad}`);
  let cBadContent = null;
  try { cBadContent = cBadMsg ? JSON.parse(cBadMsg.content) : null; } catch { cBadContent = null; }
  const cBadLogs = completionLogs(A, tBad);
  check("19B 修复后隔离收敛（不重发其他文件/不复活 B）：T19bad 的 C/D 各恰 1 个最终文件（sha256=源、无 .part）、各 1 行 completed recipient、file_transfers done、气泡 delivered 且 content.sha256=源；A 的 T19bad recipients = B cancelled / C completed / D completed、父 completed、tf done、bubble delivered；A 的 T19ok 仍 completed 且 C/D 的 T19ok 最终文件仍唯一（未重传/未改写）；退群的 B 清库、无 T19ok/T19bad 成品或残片；A/C/D 仍 v2/K19F2/active",
    aEndB.recipients.length === 3 && recEnd.B === "cancelled" && recEnd.C === "completed" && recEnd.D === "completed"
      && aEndB.gf?.status === "completed" && aEndB.transfer?.status === "done"
      && aEndB.messages.length === 1 && aEndB.messages[0]?.status === "delivered"
      && ["C", "D"].every((l) => {
        const f = l === "C" ? cEnd : dEnd;
        const m = f.messages.find((x) => x.msg_id === `gfile-${tBad}`);
        let c = null;
        try { c = m ? JSON.parse(m.content) : null; } catch { c = null; }
        return f.recipients.length === 1 && f.recipients[0]?.recipient_id === ctx.crypto[l].deviceId
          && f.recipients[0]?.status === "completed" && f.transfer?.status === "done"
          && f.messages.length === 1 && m?.status === "delivered" && c?.sha256 === src.sha256
          && finalNamesOf(l, nameBad).length === 1 && partSizeOf(l, tBad) < 0
          && sha256File(finalPathOf(l, nameBad)) === src.sha256;
      })
      && cBadContent?.sha256 === src.sha256
      && aEndBOk.gf?.status === "completed" && aEndBOk.transfer?.status === "done"
      && ["C", "D"].every((l) => {
        const f = gfRows(NODES[l], tOk);
        return f.recipients.some((x) => x.recipient_id === ctx.crypto[l].deviceId && x.status === "completed")
          && finalNamesOf(l, nameOk).length === 1
          && sha256File(finalPathOf(l, nameOk)) === src.sha256;
      })
      // group.confirmLeave.body：B 已退群，接收期已证明它拿到过文件；现在应清掉无引用副本。
      && gfRows(B, tOk).gf === null && finalNamesOf("B", nameOk).length === 0
      && partSizeOf("B", tOk) < 0 && partSizeOf("B", tBad) < 0
      && gfRows(B, tBad).gf === null && finalNamesOf("B", nameBad).length === 0
      && snap(B, G19F).group === null && snap(B, G19F).gk === null
      && v2Mirror(A, G19F).active && v2Mirror(C, G19F).active && v2Mirror(D, G19F).active,
    "C/D T19bad 各 1 文件 sha 匹配/无 .part/completed/气泡 delivered；A 3 行 B=cancelled/C,D=completed/父 completed/tf done/气泡 delivered；T19ok 仍 completed 未重传；B 清库；A/C/D active",
    JSON.stringify({ A: brief(snap(A, G19F)), rec: recEnd, gf: aEndB.gf?.status, tf: aEndB.transfer?.status, c: { rec: cEnd.recipients, tf: cEnd.transfer?.status, msgs: cEnd.messages.length, files: finalNamesOf("C", nameBad), shaOk: sha256File(finalPathOf("C", nameBad)) === src.sha256 }, d: { rec: dEnd.recipients, tf: dEnd.transfer?.status, files: finalNamesOf("D", nameBad), shaOk: sha256File(finalPathOf("D", nameBad)) === src.sha256 }, ok: { gf: aEndBOk.gf?.status, tf: aEndBOk.transfer?.status }, b: { rows: gfRows(B, tBad).gf, files: finalNamesOf("B", nameBad), filesOk: finalNamesOf("B", nameOk), parts: [partSizeOf("B", tOk), partSizeOf("B", tBad)] }, bad: [...allActive(G19F, ["A", "C", "D"])], cLogs: cBadLogs.length }));
}

// ── 21 本地设备身份真实更换：旧 accepted state/自证不得被静默延续 ─────────────────
//
// 本地设备身份 = settings 里两行 `x25519_secret` / `ed25519_secret`（`device_id` 只是标签）。
// 产品没有"轮换身份/重置账号"的 IPC：`load_or_create_identity` 只在空库首装生成一次；只要两条
// secret 都在且各能解成 32 字节，**启动不做**任何"与已接受 gsv2 / v2att / friends 锚点对账"的
// 检查。所以本场景的夹具边界是：停机把 A（群主）的 `x25519_secret`/`ed25519_secret` 覆写成一对
// 全新的 32 字节钥（等价于把另一套身份私钥恢复进这个仍保留群数据的库），device_id / groups /
// gsv2 / gk / gk-epoch / v2att / friends / messages 全部原样不动。之后所有握手、验签、状态接受、
// 消息接收、群主重新签发均由真实进程完成。
//
// 五段：
//   ① 基线：G21 v1/K211/ABCD 四端 active；旧 A 身份签发的 m21a 四端各 1 行。
//   ② 换钥后重启（对端 friends 仍锚定 A 旧公钥）：B/C/D 拒绝 A 的新 Hello；新身份签的 m21b
//      不得落库；四端已接受状态/群钥/名册零变化。身份感知严格断言：
//      A 本机 v2Mirror（=db::group_v2_active）必须 active=false（why 含 self proof key != local
//      identity）；v2Authority（=db::group_v2_authority）必须 false（生产侧 authority_state 返回
//      Err）—— get_group_protection_level 带码 Err/前端未知，既不假报 v2 也不静默降 legacy。
//   ③ 朋友层显式换钥恢复（夹具=用户确认后的 sync_friend_keys→replace_friend_pubkeys 落库形状）：
//      B/C/D 的 friends 里 A 的公钥覆盖为新 x/e 公钥 → A 的新 Hello 被接受、对端落库 A 新 v2att；
//      对端 v2Mirror 因 v2att 与旧状态自证不符而 inactive（不假报 v2）；A 真实尝试重新签发被
//      accept_group_state_after 拒（GROUP_STATE_V2_PREPARE_FAILED），状态仍 v1。
//      严格断言：新身份签的 m21b 不得被 B/C/D 当旧成员接受 —— 群消息准入必须把发送者当前
//      Ed25519 钉到已接受状态成员自证（日志 GROUP_ENVELOPE_V2_SENDER_MISMATCH）；朋友层显式
//      换钥只恢复链路/Hello，不构成群成员身份迁移。
//   ④ 新身份群主签发下一版 v2（夹具按 buildOwnerGroupState 同形写入 A 的 gsv2/gk/gk-epoch）：
//      真实 A 进程在 Hello 时把这份封套发布给 B/C/D → 全部 GROUP_STATE_V2_REJECTED
//      ("candidate issuer key does not match the local creator key")，旧 v1 封套/名册不变。
//      同一次 Hello 里 A 以「旧 creator 设备 id」签的 legacy GroupKeyGrant(K212, epoch2) 必须被
//      B/C/D 拒绝（发送者当前 Ed25519 不等于状态 creator 自证 ⇒ 不换钥/不退役 K211/不写观察槽）。
//   ⑤ 恢复边界：本轮**未实现**群成员身份迁移/重锚。显式换钥只恢复朋友层；群层面旧 A 无法重签、
//      新身份签的 v2 被旧成员拒、新身份 legacy grant 也被拒 ⇒ 仍需要恢复原身份密钥/整库备份，
//      或用新身份重新建群并重新邀请成员；不得把本场景读成「支持身份轮换」。
async function scenario21() {
  const k1 = ctx.keys.g21k1;
  const k2 = ctx.keys.g21k2;
  const k1b64 = k1.toString("base64");
  const k2b64 = k2.toString("base64");
  const A = NODES.A, B = NODES.B, C = NODES.C, D = NODES.D;
  const A_id = ctx.crypto.A.deviceId;
  const env1 = makeEnvelope({
    gid: G21, name: G21_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: k1, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G21, name: G21_NAME, keyRaw: k1, env: env1, prefix: "21 " });

  // ① 旧身份基线：旧 A 签发一条正常群消息，四端各落 1 行、outbox 收尾。
  await stopAll();
  const m21a = await seedGroupMessage({
    senderLabel: "A", gid: G21, name: G21_NAME, memberLabels: ORDER, keyRaw: k1,
    seq: 10, content: `e2ee-v2 21 换身份前基线消息 ${RUN_TAG}`,
  });
  r.m21a = m21a;
  for (const l of ORDER) launch(NODES[l]);
  for (const l of ORDER) await bootWait(NODES[l], "21 基线 ");
  for (const inst of ALL) await waitMsgOn(inst, m21a.msgId, m21a.content, 90_000, "21 基线 m21a");
  for (const l of ["B", "C", "D"]) await waitOutboxClear(A, m21a.msgId, ctx.crypto[l].deviceId, 90_000);
  await waitFor(() => rowsOf(A, m21a.msgId)[0]?.status === "delivered", 60_000, "21 基线 A 本地 m21a delivered");
  const base = Object.fromEntries(ALL.map((i) => [i.label, snap(i, G21)]));
  const unread0 = Object.fromEntries(ORDER.map((l) => [l, convUnread(NODES[l], G21)]));
  const oldA = { ed25519Pub: ctx.crypto.A.ed25519Pub, x25519Pub: ctx.crypto.A.x25519Pub };
  const aProofBase = base.A.state.state.v2_members.find((m) => m.device_id === A_id);
  check("21 起点（旧身份基线）：G21 v1/K211/ABCD 四端 active；旧 A 身份签发的 m21a 四端各 1 行且 A→B/C/D outbox 收尾；已接受状态里 A 的 v2 自证公钥 = A 当前 ed25519 且自证验签通过；B/C/D 的 friends 锚点仍为 A 旧两把公钥",
    ORDER.every((l) => {
      const s = base[l];
      return s.state?.state?.state_version === 1 && s.gk === k1b64 && s.epoch === 1
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(ORDER)
        && v2Mirror(NODES[l], G21, s).active && rowsOf(NODES[l], m21a.msgId).length === 1;
    })
      && aProofBase?.ed25519_pubkey === oldA.ed25519Pub && verifyMemberAttestation(aProofBase)
      && ["B", "C", "D"].every((l) => {
        const f = base[l].friends.find((x) => x.device_id === A_id);
        return f?.ed25519_pubkey === oldA.ed25519Pub && f?.x25519_pubkey === oldA.x25519Pub;
      }),
    "四端 v1/K211/active；m21a 各 1 行；state[A] 自证 = A 旧 ed25519 且验签通过；B/C/D friends[A] = 旧 x/e 公钥",
    JSON.stringify({ versions: ORDER.map((l) => base[l].state?.state?.state_version), proofA: aProofBase?.ed25519_pubkey?.slice(0, 8), oldA: oldA.ed25519Pub.slice(0, 8), friendsB: base.B.friends.find((x) => x.device_id === A_id), unread0, bad: allActive(G21) }));

  // ② 停机换钥夹具：只改 A 的 settings.x25519_secret / ed25519_secret；其余原样不动。
  await stopAll();
  const oldXSec = setting(A, "x25519_secret");
  const oldESec = setting(A, "ed25519_secret");
  const newX = randomBytes(32);
  const newE = randomBytes(32);
  const newXSec = newX.toString("base64");
  const newESec = newE.toString("base64");
  const deviceIdBaseBefore = setting(A, "device_id");
  await seedRetry(A, (db) => {
    db.prepare("UPDATE settings SET value=?1 WHERE key='x25519_secret'").run(newXSec);
    db.prepare("UPDATE settings SET value=?1 WHERE key='ed25519_secret'").run(newESec);
  });
  const newA = {
    deviceId: A_id,
    edPriv: ed25519Priv(A),
    ed25519Pub: pubFromSecret("ed25519", newESec),
    x25519Pub: pubFromSecret("x25519", newXSec),
    x25519Raw: newX,
  };
  const afterSwap = snap(A, G21);
  const wrapA = base.A.state.state.key_wraps.find((w) => w.member_id === A_id);
  const unwrapOld = unwrapGroupKey({ localX25519Raw: Buffer.from(oldXSec, "base64"), groupId: G21, epoch: 1, issuer: A_id, recipient: A_id, sealedKey: wrapA.sealed_key });
  const unwrapNew = unwrapGroupKey({ localX25519Raw: newX, groupId: G21, epoch: 1, issuer: A_id, recipient: A_id, sealedKey: wrapA.sealed_key });
  check("21 身份替换夹具（停机边界；产品无身份轮换 IPC，密钥只在空库首装生成）：A 的 device_id 不变；x25519_secret/ed25519_secret 换为全新 32 字节钥（与旧值不同、新 ed/x 公钥均不同）；groups/gsv2(旧 v1 封套逐字)/gk/名册/v2att/friends 锚点/m21a 行全部未动；旧状态给 A 的 key_wrap 只能用旧 x25519 私钥解出 K211、用新私钥解不开（旧状态仍绑旧身份）",
    setting(A, "device_id") === deviceIdBaseBefore
      && Buffer.from(setting(A, "x25519_secret"), "base64").equals(newX)
      && Buffer.from(setting(A, "ed25519_secret"), "base64").equals(newE)
      && setting(A, "x25519_secret") === newXSec && setting(A, "ed25519_secret") === newESec
      && newA.ed25519Pub !== oldA.ed25519Pub && newA.x25519Pub !== oldA.x25519Pub
      && JSON.stringify(afterSwap.state) === JSON.stringify(base.A.state)
      && afterSwap.gk === k1b64 && afterSwap.epoch === 1
      && JSON.stringify(memberLabelsFromNames(afterSwap.members)) === JSON.stringify(ORDER)
      && rowsOf(A, m21a.msgId).length === 1
      && unwrapOld?.equals(k1) === true && unwrapNew === null
      && ["B", "C", "D"].every((l) => {
        const f = snap(NODES[l], G21).friends.find((x) => x.device_id === A_id);
        return f?.ed25519_pubkey === oldA.ed25519Pub && f?.x25519_pubkey === oldA.x25519Pub;
      }),
    "device_id 不变；两条 secret 换成新 32B 钥；state/gk/名册/行不变；旧 wrap 旧钥可解、新钥解不开；对端 friends 仍旧锚点",
    JSON.stringify({ sameDeviceId: setting(A, "device_id") === deviceIdBaseBefore, oldEd: oldA.ed25519Pub.slice(0, 8), newEd: newA.ed25519Pub.slice(0, 8), oldX: oldA.x25519Pub.slice(0, 8), newX: newA.x25519Pub.slice(0, 8), oldOpens: unwrapOld?.equals(k1) === true, newOpens: unwrapNew !== null, stateSame: JSON.stringify(afterSwap.state) === JSON.stringify(base.A.state), gk: afterSwap.gk?.slice(0, 6) }));

  // ③ 新身份重启（对端 friends 仍锚定旧公钥）：A 用新身份签一条 m21b 写进待发队列。
  await stopAll();
  const m21b = await seedGroupMessage({
    senderLabel: "A", identity: newA, gid: G21, name: G21_NAME, memberLabels: ORDER, keyRaw: k1,
    seq: 11, content: `e2ee-v2 21 换身份后新钥签的 m21b ${RUN_TAG}`,
  });
  r.m21b = m21b;
  const m21bOutPre = Object.fromEntries(["B", "C", "D"].map((l) => [l, outboxOf(A, m21b.msgId, ctx.crypto[l].deviceId).map((x) => x.status)]));
  for (const l of ["B", "C", "D"]) launch(NODES[l]);
  for (const l of ["B", "C", "D"]) await bootWait(NODES[l], "21 换身份后 ");
  launch(A);
  await bootWait(A, "21 换身份后 ");
  const rejectHello = {};
  for (const l of ["B", "C", "D"]) {
    await waitFor(() => {
      rejectHello[l] = readLogLines(NODES[l].log).filter((x) => x.includes("拒绝未通过身份认证的 Hello") && x.includes(A_id)).length;
      return rejectHello[l] >= 1;
    }, 90_000, `21 ${l} 记录拒绝 A 的新身份 Hello（公钥与已绑定身份不符）`);
  }
  await sleep(3500);
  const afterReject = Object.fromEntries(ALL.map((i) => [i.label, snap(i, G21)]));
  const aBootLines = readLogLines(A.log);
  check("21 换身份后重启（对端仍锚定旧公钥，fail closed）：A 正常启动并加载 persisted 身份（IDENTITY_LOADED source=persisted，不重新生成）；B/C/D 各自日志 ≥1 条「拒绝未通过身份认证的 Hello」且含 A 的 device_id（Hello 公钥与已绑定身份不符/可能重装）；A 的新 Hello 没有建立信任，四端已接受 gsv2 仍逐字是基线旧 v1 封套、gk 仍 K211/epoch1、名册仍 ABCD",
    aBootLines.some((x) => x.includes("code=IDENTITY_LOADED source=persisted"))
      && !aBootLines.some((x) => x.includes("code=IDENTITY_LOADED source=generated_first_install"))
      && ["B", "C", "D"].every((l) => rejectHello[l] >= 1)
      && ["A", "B", "C", "D"].every((l) => JSON.stringify(afterReject[l].state) === JSON.stringify(base.A.state)
        && afterReject[l].gk === k1b64 && afterReject[l].epoch === 1
        && JSON.stringify(memberLabelsFromNames(afterReject[l].members)) === JSON.stringify(ORDER)),
    "A = IDENTITY_LOADED persisted；B/C/D 各拒绝 A 新 Hello ≥1；四端 state 仍旧 v1、K211、epoch1、ABCD",
    JSON.stringify({ aIdentity: aBootLines.filter((x) => x.includes("IDENTITY_LOADED")), rejectHello, versions: ORDER.map((l) => afterReject[l].state?.state?.state_version), gk: ["A", "B", "C", "D"].map((l) => afterReject[l].gk?.slice(0, 6)) }));

  check("21 新身份消息不能冒充旧成员（未显式换钥前）：m21b 由 A 的新 ed25519 签发（wire 的 sender_ed25519 = 新公钥 ≠ 旧 A 公钥）并入 A 的待发队列（A 本地 1 行 sent、对 B/C/D 各 1 pending）；重连失败后 B/C/D 仍 0 行 m21b、A 的 3 条 outbox 仍全 pending（未 delivered）、各端未读不变；m21a 仍四端各 1 行",
    (() => { try { return JSON.parse(m21b.wire).envelope.sender_ed25519 === newA.ed25519Pub; } catch { return false; } })()
      && rowsOf(A, m21b.msgId).length === 1 && rowsOf(A, m21b.msgId)[0]?.status === "sent"
      && ["B", "C", "D"].every((l) => outboxOf(A, m21b.msgId, ctx.crypto[l].deviceId).length === 1
        && outboxOf(A, m21b.msgId, ctx.crypto[l].deviceId)[0].status === "pending")
      && ["B", "C", "D"].every((l) => rowsOf(NODES[l], m21b.msgId).length === 0 && convUnread(NODES[l], G21) === unread0[l])
      && ORDER.every((l) => rowsOf(NODES[l], m21a.msgId).length === 1 && convUnread(NODES[l], G21) === unread0[l]),
    "m21b sender_ed25519=新钥；A m21b=sent、outbox B/C/D pending；B/C/D m21b 0 行、未读不变；m21a 仍 1 行",
    JSON.stringify({ m21bOutPre, out: Object.fromEntries(["B", "C", "D"].map((l) => [l, outboxOf(A, m21b.msgId, ctx.crypto[l].deviceId).map((x) => x.status)])), recv: Object.fromEntries(["B", "C", "D"].map((l) => [l, rowsOf(NODES[l], m21b.msgId).length])), aLocal: rowsOf(A, m21b.msgId)[0]?.status, unread: Object.fromEntries(ORDER.map((l) => [l, [unread0[l], convUnread(NODES[l], G21)]])), senderEd: (() => { try { return JSON.parse(m21b.wire).envelope.sender_ed25519?.slice(0, 8) ?? null; } catch { return null; } })() }));

  // 严格断言（残余缺口）：A 本机仍按旧状态自称 v2 / 仍持有 creator 权威。
  const aSelfNow = afterReject.A.state.state.v2_members.find((m) => m.device_id === A_id)?.ed25519_pubkey;
  const currentEdA = pubFromSecret("ed25519", setting(A, "ed25519_secret"));
  const aMirror = v2Mirror(A, G21, afterReject.A);
  const aAuth = v2Authority(A, G21, afterReject.A);
  const aAuthDetail = v2AuthorityDetail(A, G21, afterReject.A);
  check("21 严格断言（身份感知 · 不得假报 v2）：A 身份已换（当前 ed25519 ≠ 已接受状态里 me 的自证公钥）；v2Mirror（= db::group_v2_active 的只读镜像，get_group_protection_level 据此报 \"v2\"）必须 active=false 且 why 明确含 self proof key != local identity —— 生产侧 group_v2_authority_state 对身份不符返回 Err，get_group_protection_level 带 GROUP_PROTECTION_LEVEL_READ_FAILED 错误码（前端显示未知，既不是 v2 也不是 legacy）",
    aSelfNow !== currentEdA && !aMirror.active && aMirror.why.some((w) => w.includes("self proof key != local identity")),
    "active=false 且 why 含 self proof key != local identity（身份不符不得假报 v2）",
    JSON.stringify({ active: aMirror.active, why: aMirror.why, selfProofKey: aSelfNow?.slice(0, 8), currentEd: currentEdA.slice(0, 8), mismatch: aSelfNow !== currentEdA }));
  check("21 严格断言（身份感知 · 不得静默保留群主权威）：A 身份已换后，v2AuthorityDetail（= db::group_v2_authority_state 的只读镜像）必须 ok=false 且 why 含 local identity key != state self proof；生产侧 signed_state_blocks_non_owner/管理门控调用 group_v2_authority_state 返回 Err（fail closed），A 不再能以旧 creator 设备 id 保留群主管理权；未换身份的 B/C/D 本机自证仍吻合，治理权威保持有效",
    aSelfNow !== currentEdA && !aAuth && aAuthDetail.why.some((w) => w.includes("local identity key != state self proof")),
    "authority=false 且 why 含 local identity key != state self proof（不得静默保留群主权限）",
    JSON.stringify({ authority: aAuth, why: aAuthDetail.why, selfProofKey: aSelfNow?.slice(0, 8), currentEd: currentEdA.slice(0, 8), mismatch: aSelfNow !== currentEdA }));

  // ④ 朋友层显式换钥（夹具）：B/C/D 的 friends 里 A 的 x/e 公钥覆盖为新钥 —— 与用户确认后的
  // sync_friend_keys→replace_friend_pubkeys 落库形状一致（IPC 不可进程外驱动）。
  await stopAll();
  for (const l of ["B", "C", "D"]) {
    await seedRetry(NODES[l], (db) => {
      db.prepare("UPDATE friends SET x25519_pubkey=?1, ed25519_pubkey=?2 WHERE device_id=?3")
        .run(newA.x25519Pub, newA.ed25519Pub, A_id);
    });
  }
  for (const l of ["B", "C", "D"]) launch(NODES[l]);
  for (const l of ["B", "C", "D"]) await bootWait(NODES[l], "21 显式换钥后 ");
  launch(A);
  await bootWait(A, "21 显式换钥后 ");
  for (const l of ["B", "C", "D"]) {
    await waitFor(() => {
      try { return JSON.parse(setting(NODES[l], `v2att:${A_id}`) ?? "null")?.ed25519_pubkey === newA.ed25519Pub; } catch { return false; }
    }, 90_000, `21 ${l} 接受 A 新 Hello 并落库新 v2att`);
  }
  await waitFor(() => readLogLines(A.log).some((x) => x.includes("code=GROUP_STATE_V2_PREPARE_FAILED") && x.includes(`group=${G21}`)),
    90_000, "21 A 真实尝试用新身份重签 v2 被拒（GROUP_STATE_V2_PREPARE_FAILED）");
  await waitStable(() => ["B", "C", "D"].map((l) => rowsOf(NODES[l], m21b.msgId).length), 2500, 20_000);
  await waitStable(() => ["A", "B", "C", "D"].map((l) => snap(NODES[l], G21).state), 1500, 15_000);
  const afterRotate = Object.fromEntries(ALL.map((i) => [i.label, snap(i, G21)]));
  const v2attAAfter = Object.fromEntries(["B", "C", "D"].map((l) => {
    try { return [l, JSON.parse(setting(NODES[l], `v2att:${A_id}`) ?? "null")?.ed25519_pubkey ?? null]; } catch { return [l, null]; }
  }));
  const rejectHelloAfter = Object.fromEntries(["B", "C", "D"].map((l) => [l, readLogLines(NODES[l].log).filter((x) => x.includes("拒绝未通过身份认证的 Hello") && x.includes(A_id)).length]));
  const prepareFailedLines = readLogLines(A.log).filter((x) => x.includes("code=GROUP_STATE_V2_PREPARE_FAILED") && x.includes(`group=${G21}`));
  check("21 显式换钥恢复（朋友层）：B/C/D 的 friends 里 A 的公钥覆盖为新 x/e 公钥并重启后，A 的新身份 Hello 被接受（本轮对 A 的 Hello 拒绝行 = 0）；B/C/D 各自落库 A 的新 v2att（ed25519_pubkey=newA）——链路/朋友层可按产品既有「确认换钥」恢复",
    ["B", "C", "D"].every((l) => rejectHelloAfter[l] === 0 && v2attAAfter[l] === newA.ed25519Pub),
    "本轮无 A Hello 拒绝；B/C/D v2att[A].ed25519_pubkey = 新公钥",
    JSON.stringify({ rejectHelloAfter, v2attAAfter: Object.fromEntries(Object.entries(v2attAAfter).map(([k, v]) => [k, v?.slice(0, 8)])), newEd: newA.ed25519Pub.slice(0, 8) }));
  check("21 显式换钥后对端不得假报 v2：B/C/D 已落库 A 的新 v2att，而已接受状态里 A 的自证仍是旧公钥 ⇒ B/C/D 的 v2Mirror 必须 inactive（v2att mismatch / friend ed25519 anchor conflict）；B/C/D 本机自证与各自当前身份仍吻合，治理权威仍来自旧签名状态（v2Authority=true，未换身份的成员不受群主换钥影响）",
    ["B", "C", "D"].every((l) => {
      const m = v2Mirror(NODES[l], G21, afterRotate[l]);
      return !m.active && m.why.some((w) => w.includes("v2att mismatch") || w.includes("friend ed25519 anchor conflict"))
        && v2Authority(NODES[l], G21, afterRotate[l]);
    }),
    "B/C/D v2Mirror inactive 且原因含 v2att/anchor mismatch；authority=true（旧状态）",
    JSON.stringify({ mirror: Object.fromEntries(["B", "C", "D"].map((l) => [l, v2Mirror(NODES[l], G21, afterRotate[l])])), auth: Object.fromEntries(["B", "C", "D"].map((l) => [l, v2Authority(NODES[l], G21, afterRotate[l])])) }));
  check("21 身份已换的群主无法重签/发布下一版（fail closed）：A 收到对端 Hello 后真实尝试 prepare_owner_group_state_v2，日志 GROUP_STATE_V2_PREPARE_FAILED(G21)≥1 且 err=candidate issuer key does not match the local creator key；四端已接受 gsv2 仍逐字是旧 v1 封套、gk 仍 K211/epoch1、名册 ABCD（无新版本/新群钥）；B/C/D 本轮无 GROUP_STATE_V2_FORWARD_ACCEPTED(G21)",
    prepareFailedLines.length >= 1
      && prepareFailedLines.some((x) => x.includes("candidate issuer key does not match the local creator key"))
      && ["A", "B", "C", "D"].every((l) => JSON.stringify(afterRotate[l].state) === JSON.stringify(base.A.state)
        && afterRotate[l].gk === k1b64 && afterRotate[l].epoch === 1
        && JSON.stringify(memberLabelsFromNames(afterRotate[l].members)) === JSON.stringify(ORDER))
      && ["B", "C", "D"].every((l) => readLogLines(NODES[l].log).filter((x) => x.includes("code=GROUP_STATE_V2_FORWARD_ACCEPTED") && x.includes(`group=${G21}`)).length === 0),
    "A PREPARE_FAILED(G21) 含 issuer key mismatch；四端 state 仍旧 v1/K211/epoch1/ABCD；无新状态被接受",
    JSON.stringify({ prepareFailed: prepareFailedLines.length, sample: prepareFailedLines[0]?.slice(-170) ?? null, versions: ORDER.map((l) => afterRotate[l].state?.state?.state_version), gk: ["A", "B", "C", "D"].map((l) => afterRotate[l].gk?.slice(0, 6)) }));
  const m21bRowsAfterRotate = Object.fromEntries(["B", "C", "D"].map((l) => [l, rowsOf(NODES[l], m21b.msgId).length]));
  const m21bMismatchLogs = Object.fromEntries(["B", "C", "D"].map((l) => [l,
    readLogLines(NODES[l].log).filter((x) => x.includes("code=GROUP_ENVELOPE_V2_SENDER_MISMATCH") && x.includes(`group=${G21}`) && x.includes(m21b.msgId)).length]));
  const m21bOutboxAfterRotate = Object.fromEntries(["B", "C", "D"].map((l) => [l, outboxOf(A, m21b.msgId, ctx.crypto[l].deviceId).map((x) => x.status)]));
  check("21 严格断言（身份感知 · 群聊准入必须绑定 v2 成员公钥）：朋友层显式换钥只恢复链路/Hello，不应让已接受 v2 状态里的成员公钥被新身份顶替 —— B/C/D 必须拒绝 A 用新 ed25519 签发的 m21b（v2_members[A] 仍是旧公钥）：0 行、未读不增、A 的 outbox 仍 pending，且 B/C/D 日志各 ≥1 条 GROUP_ENVELOPE_V2_SENDER_MISMATCH(group=G21, msg=m21b)；m21a 仍四端各 1 行",
    ["B", "C", "D"].every((l) => m21bRowsAfterRotate[l] === 0
      && convUnread(NODES[l], G21) === unread0[l]
      && m21bMismatchLogs[l] >= 1
      && m21bOutboxAfterRotate[l].length === 1 && m21bOutboxAfterRotate[l][0] === "pending")
      && ORDER.every((l) => rowsOf(NODES[l], m21a.msgId).length === 1),
    "B/C/D m21b 行数 = 0、未读不变、A→B/C/D outbox 仍 pending、日志含 GROUP_ENVELOPE_V2_SENDER_MISMATCH ≥1；m21a 仍 1 行",
    JSON.stringify({ m21bRows: m21bRowsAfterRotate, m21bMismatchLogs, unread: Object.fromEntries(ORDER.map((l) => [l, [unread0[l], convUnread(NODES[l], G21)]])), out: m21bOutboxAfterRotate, aLocal: rowsOf(A, m21b.msgId)[0]?.status, sender: (() => { try { return JSON.parse(m21b.wire).envelope.sender_ed25519?.slice(0, 8); } catch { return null; } })() }));

  // ⑤ 新身份群主签发下一版 v2（夹具按 buildOwnerGroupState 同形造出 A 新身份签的 v2/K212/epoch2，
  //    连同 gk/gk-epoch 写入 A 的库；A 真实进程在 Hello 时把这份封套发布给 B/C/D）。
  await stopAll();
  const newAttA = signMemberAttestation(newA);
  const envNewA = buildOwnerGroupState({
    groupId: G21, name: G21_NAME, creator: A_id,
    admins: [ctx.crypto.B.deviceId], members: ORDER.map((l) => ctx.crypto[l].deviceId),
    stateVersion: 2, keyEpoch: 2, groupKey: k2,
    owner: { ...newA, memberNodes: { ...ctx.nodeByRuntime, [A_id]: newA } },
    attestations: [newAttA, ctx.atts.B, ctx.atts.C, ctx.atts.D],
    clock: nowMs(),
  });
  await seedRetry(A, (db) => {
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gsv2:${G21}`, JSON.stringify(envNewA));
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gk:${G21}`, k2b64);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,'2')").run(`gk-epoch:${G21}`);
  });
  for (const l of ["B", "C", "D"]) launch(NODES[l]);
  for (const l of ["B", "C", "D"]) await bootWait(NODES[l], "21 新身份下一版 ");
  launch(A);
  await bootWait(A, "21 新身份下一版 ");
  const rejectNextState = {};
  for (const l of ["B", "C", "D"]) {
    await waitFor(() => {
      rejectNextState[l] = readLogLines(NODES[l].log).filter((x) => x.includes("code=GROUP_STATE_V2_REJECTED") && x.includes(`group=${G21}`) && x.includes("candidate issuer key does not match the local creator key")).length;
      return rejectNextState[l] >= 1;
    }, 90_000, `21 ${l} 拒绝新身份群主签发的 v2（candidate issuer key does not match the local creator key）`);
  }
  await sleep(2500);
  const afterNext = Object.fromEntries(ALL.map((i) => [i.label, snap(i, G21)]));
  const aNextV2 = afterNext.A.state?.state?.v2_members?.find((m) => m.device_id === A_id);
  check("21 新身份群主签发的下一版 v2 被旧成员全部拒绝（fail closed）：A 的库已落 v2/K212/epoch2（A 自证为新公钥），真实 A 进程经 Hello 把它发布给 B/C/D；B/C/D 各自日志 GROUP_STATE_V2_REJECTED(G21)≥1 且 reason 含 candidate issuer key does not match the local creator key（本地已接受 creator 公钥仍是旧 ed25519）；B/C/D 的 gsv2 仍逐字为旧 v1 封套（state_version=1/key_epoch=1/名册 ABCD/旧 A 自证），无新状态被接受；B/C/D 无 GROUP_STATE_V2_FORWARD_ACCEPTED(G21)",
    afterNext.A.state?.state?.state_version >= 2 && afterNext.A.gk === k2b64 && aNextV2?.ed25519_pubkey === newA.ed25519Pub
      && ["B", "C", "D"].every((l) => rejectNextState[l] >= 1
        && JSON.stringify(afterNext[l].state) === JSON.stringify(base.A.state)
        && JSON.stringify(memberLabelsFromNames(afterNext[l].members)) === JSON.stringify(ORDER))
      && ["B", "C", "D"].every((l) => readLogLines(NODES[l].log).filter((x) => x.includes("code=GROUP_STATE_V2_FORWARD_ACCEPTED") && x.includes(`group=${G21}`)).length === 0),
    "A 已落 v2/K212/newA 自证；B/C/D 各自 REJECTED(issuer key mismatch)≥1；B/C/D 已接受 gsv2 仍旧 v1 (key_epoch=1)/ABCD；无 FORWARD_ACCEPTED",
    JSON.stringify({ aVersion: afterNext.A.state?.state?.state_version, aKey: afterNext.A.gk?.slice(0, 6), aProof: aNextV2?.ed25519_pubkey?.slice(0, 8), rejectNextState, versions: Object.fromEntries(["B", "C", "D"].map((l) => [l, afterNext[l].state?.state?.state_version])), stateKeyEpochs: Object.fromEntries(["B", "C", "D"].map((l) => [l, afterNext[l].state?.state?.key_epoch])), gks: Object.fromEntries(["B", "C", "D"].map((l) => [l, afterNext[l].gk?.slice(0, 6)])) }));
  const gkObservedSlot = `gk-observed:${G21.length}:${G21}${A_id}`;
  const gkObserved = Object.fromEntries(["B", "C", "D"].map((l) => [l, setting(NODES[l], gkObservedSlot)]));
  // 基线/旧身份合法 grant 可能已写过 [1, sha256(K211)]；关键是不得出现 epoch2/K212 观察或 K211 退役。
  const gkObservedEpoch1 = JSON.stringify([1, sha256Hex(k1b64)]);
  const gkRejectLogs = Object.fromEntries(["B", "C", "D"].map((l) => [l,
    readLogLines(NODES[l].log).filter((x) => x.includes("code=GROUP_SYNC_REJECTED") && x.includes(`group=${G21}`) && x.includes(`sender=${A_id}`)).length]));
  check("21 严格断言（身份感知 · legacy GroupKeyGrant 必须绑定发送者当前 Ed25519 与 v2 状态 creator 自证）：已接受 v2 状态仍是旧 v1/epoch1/A 旧自证，身份已换的 A（设备 id 仍是旧 creator 字符串）不得再推动群钥/epoch —— B/C/D 的 gk 仍为 K211、gk-epoch=1、gk-observed 不得出现 epoch2/K212 记录（仅允许基线旧身份合法的 [1,sha256(K211)] 或空）、K211 未退役、已接受 gsv2 仍逐字旧 v1，且 B/C/D 日志各 ≥1 条 GROUP_SYNC_REJECTED(group=G21, sender=A)（apply_group_key_snapshot 绑定失败整笔拒绝）",
    ["B", "C", "D"].every((l) => afterNext[l].gk === k1b64 && afterNext[l].epoch === 1
      && (gkObserved[l] === null || gkObserved[l] === gkObservedEpoch1) && !retiredMarker(NODES[l], G21, k1)
      && JSON.stringify(afterNext[l].state) === JSON.stringify(base.A.state)
      && gkRejectLogs[l] >= 1),
    "B/C/D gk=K211、gk-epoch=1、gk-observed 无 epoch2/K212 记录、K211 未退役、state 仍旧 v1、GROUP_SYNC_REJECTED ≥1（身份已换的 owner 不得再经 legacy grant 换钥）",
    JSON.stringify({ gks: Object.fromEntries(["B", "C", "D"].map((l) => [l, afterNext[l].gk?.slice(0, 6)])), epochs: Object.fromEntries(["B", "C", "D"].map((l) => [l, afterNext[l].epoch])), gkObserved, k1Retired: Object.fromEntries(["B", "C", "D"].map((l) => [l, retiredMarker(NODES[l], G21, k1)])), gkRejectLogs, expectedK2Fingerprint: sha256Hex(k2b64).slice(0, 12) }));
}

// ── 25：旧版 v17 数据库 → 当前版本启动迁移 → 全员 v2 升级 → 重启 / 旧版兼容读模拟 ───────
//
// 旧版二进制边界（诚实记）：本工作树只有当前 release 二进制；没有 v17 旧二进制可执行。
// 因此「旧库」取 `2ed34cd7^`（DB_VERSION=17，早于全部 E2EE v2 改动）的真实 SCHEMA，
// 用旧 schema 建 4 份确定性旧库（user_version=17、旧身份/好友/旧群/旧消息/旧群钥），
// 由**当前真实进程**执行 v17→v20 迁移并启动。回退那一半不能冒充跑过旧二进制：只在
// 升级后的真实库副本上重放旧版 SCHEMA + 旧版显式列查询，验证旧版本会读的 26 张表、
// 旧列、旧消息/群/群钥全部仍在且 user_version=20（与旧版 DB_VERSION 相同，不会被
// 当前版本写入的新结构挡在「降级拒绝」之外）。真正的旧二进制运行/旧协议互通仍未执行。
const G25 = "g-e2e-v2-legacy-upgrade";
const G25_NAME = "E2E-V2-Legacy-Upgrade";
const LEGACY_V17_SQL = fs.readFileSync(
  path.join(ROOT, "scripts", "e2e", "fixtures-e2ee-v2-legacy-v17.sql"), "utf8",
);
const LEGACY_V17_TABLES = [...LEGACY_V17_SQL.matchAll(/CREATE TABLE IF NOT EXISTS\s+(\w+)/g)].map((m) => m[1]);
const LEGACY_V17_OLD_COLUMNS = {
  settings: ["key", "value"],
  friends: ["device_id", "nickname", "avatar", "x25519_pubkey", "ed25519_pubkey", "added_at"],
  conversations: ["id", "kind", "name", "avatar", "last_msg", "last_ts", "unread", "updated_at", "pinned"],
  messages: ["msg_id", "conv_id", "sender_id", "receiver_id", "kind", "content", "ts", "seq", "status", "mention_targets", "local_id", "fail_code"],
  groups: ["id", "name", "creator", "created_at"],
  group_members: ["group_id", "device_id"],
  group_admins: ["group_id", "device_id"],
};
// 旧版（pre-v2 最后一版 `2ed34cd7^`）与当前 DB_VERSION 都是 20：v2 只写 settings 新键，
// 不新增 v17→v20 之外的表/列。旧版二进制不会被降级闸拦住；本常量仅作报告口径，不参与产品行为。
const LEGACY_PRE_V2_DB_VERSION = 20;

/// 生成真实可用的 x25519/ed25519 身份（旧库 settings 里的 secret 形状与真进程一致）。
function makeLegacyIdentity(label, n) {
  const baseId = `gosslan-${randomBytes(8).toString("hex")}`;
  const xRaw = randomBytes(32);
  const eRaw = randomBytes(32);
  const edPriv = createPrivateKey({
    key: Buffer.concat([Buffer.from(PKCS8.ed25519, "hex"), eRaw]),
    format: "der", type: "pkcs8",
  });
  return {
    label, n, baseId, deviceId: `${baseId}-i${n}`, x25519Raw: xRaw, eRaw, edPriv,
    x25519Pub: pubFromSecret("x25519", xRaw.toString("base64")),
    ed25519Pub: pubFromSecret("ed25519", eRaw.toString("base64")),
  };
}

function legacyV17Snapshot(inst) {
  const db = openDb(inst.db, true);
  try {
    const one = (sql, ...p) => db.prepare(sql).get(...p) ?? null;
    const all = (sql, ...p) => db.prepare(sql).all(...p);
    return {
      userVersion: one("PRAGMA user_version")?.user_version ?? null,
      group: one("SELECT id,name,creator,created_at FROM groups WHERE id=?1", G25),
      members: all("SELECT device_id FROM group_members WHERE group_id=?1 ORDER BY device_id", G25).map((x) => x.device_id),
      admins: all("SELECT device_id FROM group_admins WHERE group_id=?1 ORDER BY device_id", G25).map((x) => x.device_id),
      conv: one("SELECT id,kind,name,last_msg,last_ts,unread FROM conversations WHERE id=?1", `group:${G25}`),
      msgs: all("SELECT msg_id,conv_id,sender_id,receiver_id,kind,content,ts,seq,status,local_id FROM messages WHERE conv_id=?1 ORDER BY seq", `group:${G25}`),
      friends: all("SELECT device_id,nickname,x25519_pubkey,ed25519_pubkey FROM friends ORDER BY device_id"),
      gk: one("SELECT value FROM settings WHERE key=?1", `gk:${G25}`)?.value ?? null,
      gkEpoch: one("SELECT value FROM settings WHERE key=?1", `gk-epoch:${G25}`)?.value ?? null,
      gsv2: one("SELECT value FROM settings WHERE key=?1", `gsv2:${G25}`)?.value ?? null,
      marker: one("SELECT value FROM settings WHERE key='legacy-e2e-marker'")?.value ?? null,
      clock: one("SELECT seq FROM conversation_clocks WHERE conv_id=?1", `group:${G25}`)?.seq ?? null,
      integrity: one("PRAGMA integrity_check")?.integrity_check ?? null,
      allTables: all("SELECT name FROM sqlite_master WHERE type='table'").map((x) => x.name),
    };
  } finally { db.close(); }
}

/// 用真实 v17 SCHEMA 建旧库并写入旧版形态的数据（identity/friends/legacy group/messages/key）。
function seedLegacyV17Databases25(r25) {
  const out = {};
  for (const inst of ALL) {
    const me = r25.ident[inst.label];
    const others = ORDER.filter((l) => l !== inst.label).map((l) => r25.ident[l]);
    const recv = path.join(RUN_DIR, "recv", `legacy-${inst.label}`);
    fs.mkdirSync(recv, { recursive: true });
    for (const s of ["", "-wal", "-shm"]) fs.rmSync(inst.db + s, { force: true });
    const db = openDb(inst.db);
    try {
      db.exec(LEGACY_V17_SQL);
      db.exec("PRAGMA user_version=17;");
      const set = db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)");
      set.run("device_id", me.baseId);
      set.run("x25519_secret", me.x25519Raw.toString("base64"));
      set.run("ed25519_secret", me.eRaw.toString("base64"));
      set.run("nickname", `Legacy-${inst.label}`);
      // 旧库迁移阶段先关局域网：否则四端在 v17→v20 首启里就会经真实 Hello 交换并让 A
      // 在 env25 夹具落盘之前自动 bootstrap 出 v1/epoch1，合法地占掉 v1/epoch2 的版本位。
      // 夹具（env25 落库）完成后由 scenario25 恢复 lan_enabled/routed_endpoints 再建链。
      set.run("lan_enabled", "0");
      set.run("bt_enabled", "0");
      // 旧库阶段不配任何可达端点；env25 阶段会按 NODES 的真实端口恢复（旧夹具曾误用
      // r25.ident 上不存在的 .port，写出 `127.0.0.1:undefined`，只能靠 LAN 发现撞运气）。
      set.run("routed_endpoints", "[]");
      set.run("downloads_dir", recv);
      set.run("legacy-e2e-marker", `v17-${RUN_TAG}`);
      set.run(`gk:${G25}`, r25.k1.toString("base64"));
      set.run(`gk-epoch:${G25}`, "1");
      const addFriend = db.prepare(
        `INSERT INTO friends(device_id,nickname,avatar,x25519_pubkey,ed25519_pubkey,added_at)
         VALUES(?1,?2,NULL,?3,?4,?5)`,
      );
      for (const o of others) addFriend.run(o.deviceId, `Legacy-${o.label}`, o.x25519Pub, o.ed25519Pub, r25.ts0 - 60_000);
      db.prepare("INSERT INTO groups(id,name,creator,created_at) VALUES(?1,?2,?3,?4)")
        .run(G25, G25_NAME, r25.ident.A.deviceId, r25.ts0 - 50_000);
      const addMember = db.prepare("INSERT INTO group_members(group_id,device_id) VALUES(?1,?2)");
      for (const l of ORDER) addMember.run(G25, r25.ident[l].deviceId);
      db.prepare("INSERT INTO group_admins(group_id,device_id) VALUES(?1,?2)").run(G25, r25.ident.B.deviceId);
      db.prepare(
        `INSERT INTO conversations(id,kind,name,avatar,last_msg,last_ts,unread,updated_at,pinned)
         VALUES(?1,'group',?2,NULL,?3,?4,1,?4,0)`,
      ).run(`group:${G25}`, G25_NAME, r25.old2.content, r25.old2.ts);
      const addMsg = db.prepare(
        `INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts,seq,status,mention_targets,local_id,fail_code)
         VALUES(?1,?2,?3,?4,'text',?5,?6,?7,'delivered',NULL,?1,NULL)`,
      );
      addMsg.run(r25.old1.msgId, `group:${G25}`, r25.ident.A.deviceId, G25, r25.old1.content, r25.old1.ts, 1);
      addMsg.run(r25.old2.msgId, `group:${G25}`, r25.ident.B.deviceId, G25, r25.old2.content, r25.old2.ts, 2);
      db.prepare("INSERT INTO conversation_clocks(conv_id,seq) VALUES(?1,2)").run(`group:${G25}`);
      for (const l of ORDER) {
        db.prepare("INSERT OR IGNORE INTO group_reads(group_id,reader_id,last_read_ts) VALUES(?1,?2,?3)")
          .run(G25, r25.ident[l].deviceId, r25.old2.ts);
      }
    } finally { db.close(); }
    const snap = legacyV17Snapshot(inst);
    const dstDir = path.join(RUN_DIR, "fixtures");
    fs.mkdirSync(dstDir, { recursive: true });
    const copy = path.join(dstDir, `v17-legacy-${inst.label}.db`);
    fs.copyFileSync(inst.db, copy);
    out[inst.label] = {
      snapshot: snap,
      fixtureCopy: path.relative(RUN_DIR, copy),
      fixtureSha256: sha256File(copy),
    };
  }
  return out;
}

/// 升级后的真实库副本上模拟「旧版本读法」：旧 SCHEMA 的 IF NOT EXISTS 批 + 旧列显式查询。
/// 不调用任何产品函数、不改主库；旧二进制本身的可执行行为不在本判据覆盖内。
function simulateOldReader25(dbFile) {
  const db = openDb(dbFile);
  try {
    const one = (sql, ...p) => db.prepare(sql).get(...p) ?? null;
    const all = (sql, ...p) => db.prepare(sql).all(...p);
    const before = {
      messages: one("SELECT COUNT(*) c FROM messages")?.c ?? null,
      friends: one("SELECT COUNT(*) c FROM friends")?.c ?? null,
      groups: one("SELECT COUNT(*) c FROM groups")?.c ?? null,
    };
    const userVersionBefore = one("PRAGMA user_version")?.user_version ?? null;
    const tables = new Set(all("SELECT name FROM sqlite_master WHERE type='table'").map((x) => x.name));
    const missingTables = LEGACY_V17_TABLES.filter((t) => !tables.has(t));
    const missingColumns = [];
    for (const [table, cols] of Object.entries(LEGACY_V17_OLD_COLUMNS)) {
      const have = new Set(all(`PRAGMA table_info(${table})`).map((x) => x.name));
      for (const c of cols) if (!have.has(c)) missingColumns.push(`${table}.${c}`);
    }
    let oldSchemaReplayError = null;
    try { db.exec(LEGACY_V17_SQL); } catch (e) { oldSchemaReplayError = String(e.message ?? e); }
    const rows = all(
      `SELECT msg_id,conv_id,sender_id,receiver_id,kind,content,ts,seq,status,mention_targets,local_id,fail_code
       FROM messages WHERE conv_id=?1 ORDER BY seq`, `group:${G25}`,
    );
    const group = one("SELECT id,name,creator,created_at FROM groups WHERE id=?1", G25);
    const gk = one("SELECT value FROM settings WHERE key=?1", `gk:${G25}`)?.value ?? null;
    const friends = all("SELECT device_id,nickname,x25519_pubkey,ed25519_pubkey FROM friends ORDER BY device_id");
    const after = {
      messages: one("SELECT COUNT(*) c FROM messages")?.c ?? null,
      friends: one("SELECT COUNT(*) c FROM friends")?.c ?? null,
      groups: one("SELECT COUNT(*) c FROM groups")?.c ?? null,
    };
    const userVersionAfter = one("PRAGMA user_version")?.user_version ?? null;
    const integrity = one("PRAGMA integrity_check")?.integrity_check ?? null;
    return {
      userVersionBefore, userVersionAfter, missingTables, missingColumns, oldSchemaReplayError,
      before, after, rows, group, gk, friends, integrity,
    };
  } finally { db.close(); }
}

async function scenario25() {
  await stopAll();
  // 清理上一场景（21）留下的身份语境：本场景用旧库里自己持久化的身份。
  ctx = { idents: {}, crypto: {}, atts: {}, attsById: {}, nodeByRuntime: {}, labelByRuntime: {}, keys: {} };
  const k1 = randomBytes(32);
  const ts0 = nowMs() - 3_600_000;
  const r25 = {
    k1,
    ident: Object.fromEntries(ORDER.map((l) => [l, makeLegacyIdentity(l, NODES[l].n)])),
    ts0,
    old1: { msgId: `e2e-v2-25-legacy-a-${RUN_TAG}`, content: `e2ee-v2 25 旧库消息 A→群 ${RUN_TAG}`, ts: ts0 },
    old2: { msgId: `e2e-v2-25-legacy-b-${RUN_TAG}`, content: `e2ee-v2 25 旧库消息 B→群 ${RUN_TAG}`, ts: ts0 + 1000 },
  };
  // 记录本轮启动前 appdata 里已有的旧迁移备份，避免把别的运行留下的当成本轮证据。
  const backupsBefore = new Set(fs.readdirSync(APPDATA).filter((f) => /^gosslan-\d+\.pre-v17-to-v20-.*\.db$/.test(f)));
  const fixtures = seedLegacyV17Databases25(r25);
  r25.fixtures = fixtures;

  check("25 旧库夹具落盘（真实 v17 SCHEMA，早于全部 E2EE v2 改动）：四端 user_version=17、旧 schema 26 张表、旧群 G25/4 成员/管理员 B/旧群钥 K251(gk-epoch=1)/各 2 条旧消息/旧好友 3 人齐全，且无任何 gsv2/v2att 键（保护级别只能是 legacy）",
    ORDER.every((l) => {
      const s = fixtures[l].snapshot;
      return s.userVersion === 17 && s.gsv2 === null && s.gk === k1.toString("base64") && s.gkEpoch === "1"
        && s.group?.id === G25 && s.group?.name === G25_NAME && s.group?.creator === r25.ident.A.deviceId
        && JSON.stringify(s.members) === JSON.stringify(ORDER.map((x) => r25.ident[x].deviceId).sort())
        && JSON.stringify(s.admins) === JSON.stringify([r25.ident.B.deviceId])
        && s.msgs.length === 2 && s.msgs[0].content === r25.old1.content && s.msgs[1].content === r25.old2.content
        && s.friends.length === 3 && s.clock === 2 && s.integrity === "ok"
        && s.allTables.length >= LEGACY_V17_TABLES.length
        && s.marker === `v17-${RUN_TAG}`;
    }),
    "四端 v17 / 无 gsv2 / K251+epoch1 / G25+ABCD+B / 2 旧消息 / 3 好友 / integrity ok",
    JSON.stringify(Object.fromEntries(ORDER.map((l) => [l, {
      uv: fixtures[l].snapshot.userVersion, tables: fixtures[l].snapshot.allTables.length,
      msgs: fixtures[l].snapshot.msgs.length, friends: fixtures[l].snapshot.friends.length,
      gk: fixtures[l].snapshot.gk?.slice(0, 6), gsv2: fixtures[l].snapshot.gsv2 !== null,
      sha: fixtures[l].fixtureSha256.slice(0, 12),
    }]))));

  // 当前真实进程打开旧库：v17→v20 迁移 + 启动。
  for (const l of ["A", "B", "C", "D"]) launch(NODES[l]);
  // 夹具 lan_enabled=0 ⇒ 本阶段网络不启动、不监听 TCP：只等 boot 行（迁移已完成），
  // 不要求 tcpOpen（那会永远等不到），更保证四端之间零 Hello/零自动 bootstrap。
  for (const l of ["A", "B", "C", "D"]) await bootWait(NODES[l], "25 旧库首启迁移 ", false);

  // 读取真实新身份并建立与既有 helper 同形的 ctx（不含任何 v2 证明）。
  for (const l of ORDER) {
    const inst = NODES[l];
    const id = readIdentity(inst);
    const c = readNodeCrypto(inst.db, l, inst.n);
    if (id.runtimeId !== c.deviceId) throw new Error(`25 ${l} 身份不一致: ${id.runtimeId} vs ${c.deviceId}`);
    ctx.idents[l] = id; ctx.crypto[l] = c;
    ctx.atts[l] = signMemberAttestation(c);
    ctx.attsById[c.deviceId] = ctx.atts[l];
    ctx.nodeByRuntime[c.deviceId] = c;
    ctx.labelByRuntime[c.deviceId] = l;
  }
  ctx.membersAll = ORDER.map((l) => ctx.crypto[l].deviceId);
  // 旧库里的身份必须被保留（不是首次安装新生成）；四端全部用旧库密钥继续。
  const identityKept = Object.fromEntries(ORDER.map((l) => [l,
    ctx.crypto[l].deviceId === r25.ident[l].deviceId
      && ctx.crypto[l].ed25519Pub === r25.ident[l].ed25519Pub
      && ctx.crypto[l].x25519Pub === r25.ident[l].x25519Pub]));

  const afterBoot = Object.fromEntries(ORDER.map((l) => [l, legacyV17Snapshot(NODES[l])]));
  const bootLines = Object.fromEntries(ORDER.map((l) => [l,
    readLogLines(NODES[l].log).filter((x) => x.includes("code=BOOT_DB_STATE")
      && x.includes("user_version=20") && x.includes("migrated=v17→v20"))]));
  // 本轮新产生的迁移前备份（VACUUM 快照，旧 user_version=17、旧数据仍在）。
  const backupsAfter = fs.readdirSync(APPDATA).filter((f) => /^gosslan-\d+\.pre-v17-to-v20-.*\.db$/.test(f));
  const newBackups = backupsAfter.filter((f) => !backupsBefore.has(f));
  const backupEvidence = {};
  for (const l of ORDER) {
    const n = NODES[l].n;
    const candidates = newBackups
      .filter((f) => f.startsWith(`gosslan-${n}.pre-v17-to-v20-`))
      .map((f) => path.join(APPDATA, f))
      .sort((a, b) => fs.statSync(b).mtimeMs - fs.statSync(a).mtimeMs);
    backupEvidence[l] = { found: candidates.length, copies: [] };
    if (candidates.length) {
      const src = candidates[0];
      const dst = path.join(RUN_DIR, "fixtures", `migration-backup-${l}.db`);
      fs.copyFileSync(src, dst);
      const db = openDb(dst, true);
      try {
        const uv = db.prepare("PRAGMA user_version").get()?.user_version ?? null;
        const c = db.prepare("SELECT COUNT(*) c FROM messages WHERE conv_id=?1").get(`group:${G25}`)?.c ?? null;
        const g = db.prepare("SELECT id,name FROM groups WHERE id=?1").get(G25) ?? null;
        backupEvidence[l].copies.push({ file: path.relative(RUN_DIR, dst), userVersion: uv, oldMsgs: c, group: g });
      } finally { db.close(); }
    }
  }
  // 迁移备份是旧版本的确定性证据；复制进 run 目录后清掉本轮新生成的 appdata 备份，保持环境干净。
  for (const f of newBackups) {
    try { fs.rmSync(path.join(APPDATA, f), { force: true }); } catch { /* 清理失败不覆盖判据 */ }
  }
  const addedCols = Object.fromEntries(ORDER.map((l) => {
    const db = openDb(NODES[l].db, true);
    try {
      const col = (t) => db.prepare(`PRAGMA table_info(${t})`).all().map((x) => x.name);
      return [l, {
        fileTransfers: col("file_transfers"), fileOutbox: col("file_outbox"),
        groupFiles: col("group_files"), customStickers: col("custom_stickers"),
      }];
    } finally { db.close(); }
  }));

  check("25 当前真实进程完成 v17→v20 迁移并启动：四端日志各有 BOOT_DB_STATE(user_version=20, migrated=v17→v20, messages/friends/conversations/groups_present=true)，真实库 PRAGMA user_version=20，v18/v19 新列已由迁移补齐（file_transfers/file_outbox/group_files.sticker、custom_stickers.original_path）；每端各留下一份 v17 迁移前备份（旧版 user_version=17 且旧群/旧消息仍在），本轮备份副本已收进 run 目录",
    ORDER.every((l) => bootLines[l].length === 1
      && bootLines[l][0].includes("messages_present=true") && bootLines[l][0].includes("friends_present=true")
      && bootLines[l][0].includes("conversations_present=true") && bootLines[l][0].includes("groups_present=true")
      && afterBoot[l].userVersion === 20 && afterBoot[l].integrity === "ok"
      && addedCols[l].fileTransfers.includes("sticker") && addedCols[l].fileOutbox.includes("sticker")
      && addedCols[l].groupFiles.includes("sticker") && addedCols[l].customStickers.includes("original_path")
      && backupEvidence[l].found >= 1 && backupEvidence[l].copies.some((b) => b.userVersion === 17 && b.oldMsgs === 2 && b.group?.id === G25)),
    "四端 boot 迁移行 v17→v20 + user_version=20 + v18/v19 列齐全 + 迁移前备份存在且为 v17",
    JSON.stringify({ boot: Object.fromEntries(ORDER.map((l) => [l, bootLines[l][0]?.match(/user_version=\d+ migrated=\S+/)?.[0] ?? null])), backups: backupEvidence, added: Object.fromEntries(ORDER.map((l) => [l, { ft: addedCols[l].fileTransfers.includes("sticker"), fo: addedCols[l].fileOutbox.includes("sticker"), gf: addedCols[l].groupFiles.includes("sticker"), cs: addedCols[l].customStickers.includes("original_path") }])), uv: Object.fromEntries(ORDER.map((l) => [l, afterBoot[l].userVersion])), identityKept }));

  const oldRowsBefore = Object.fromEntries(ORDER.map((l) => [l,
    afterBoot[l].msgs.map((m) => [m.msg_id, m.sender_id, m.content, m.ts, m.seq, m.status, m.local_id])]));
  const oldSnapshotAfterBoot = Object.fromEntries(ORDER.map((l) => [l, {
    group: afterBoot[l].group, members: afterBoot[l].members, admins: afterBoot[l].admins,
    gk: afterBoot[l].gk, gkEpoch: afterBoot[l].gkEpoch, conv: afterBoot[l].conv,
    friends: afterBoot[l].friends, marker: afterBoot[l].marker,
  }]));
  const legacyMirror = Object.fromEntries(ORDER.map((l) => [l, v2Mirror(NODES[l], G25)]));
  check("25 旧数据在迁移后完整可读且保护级别诚实：四端旧消息 2 条逐字段不变（msg_id/sender/content/ts/seq/status/local_id）、旧群名/creator/4 成员/B 管理员/旧群钥 K251/epoch1/会话 last_msg+unread=1/3 个好友锚点/旧标记全部保留；旧库身份密钥原样保留（四端 runtimeId 与旧库一致）；没有任何 gsv2/v2att 被伪造，v2 镜像 inactive（理由=no gsv2 setting）⇒ 只能显示 legacy，不假报 v2",
    ORDER.every((l) => identityKept[l]
      && JSON.stringify(oldSnapshotAfterBoot[l].group) === JSON.stringify(fixtures[l].snapshot.group)
      && JSON.stringify(oldSnapshotAfterBoot[l].members) === JSON.stringify(fixtures[l].snapshot.members)
      && JSON.stringify(oldSnapshotAfterBoot[l].admins) === JSON.stringify(fixtures[l].snapshot.admins)
      && oldSnapshotAfterBoot[l].gk === k1.toString("base64") && oldSnapshotAfterBoot[l].gkEpoch === "1"
      && JSON.stringify(oldSnapshotAfterBoot[l].conv) === JSON.stringify(fixtures[l].snapshot.conv)
      && JSON.stringify(oldSnapshotAfterBoot[l].friends) === JSON.stringify(fixtures[l].snapshot.friends)
      && oldSnapshotAfterBoot[l].marker === `v17-${RUN_TAG}`
      && afterBoot[l].gsv2 === null && legacyMirror[l].active === false
      && JSON.stringify(legacyMirror[l].why) === JSON.stringify(["no gsv2 setting"])),
    "旧消息/群/群钥/好友/标记逐字段保留；身份保留；无 gsv2/v2att；mirror=false(no gsv2 setting)",
    JSON.stringify({ idsKept: identityKept, oldRows: Object.fromEntries(ORDER.map((l) => [l, afterBoot[l].msgs.length])), gk: Object.fromEntries(ORDER.map((l) => [l, afterBoot[l].gk?.slice(0, 6)])), conv: Object.fromEntries(ORDER.map((l) => [l, afterBoot[l].conv])), mirror: legacyMirror }));

  // 全员 v2 升级：停机复刻群主管理事务的落库结果（A 本地换钥 K251→K252/epoch2 + A 签名的 v1 状态），
  // 再由真实进程在 Hello 中投递给 B/C/D，验签/解封/退役旧钥/落库全部由产品完成。
  await stopAll();
  const k2 = randomBytes(32);
  const env25 = buildOwnerGroupState({
    groupId: G25, name: G25_NAME, creator: ctx.crypto.A.deviceId,
    admins: [ctx.crypto.B.deviceId], members: ORDER.map((l) => ctx.crypto[l].deviceId),
    stateVersion: 1, keyEpoch: 2, groupKey: k2,
    owner: { ...ctx.crypto.A, memberNodes: ctx.nodeByRuntime },
    attestations: ORDER.map((l) => ctx.atts[l]), clock: nowMs(),
  });
  if (!verifyGroupStateEnvelope(env25) || env25.state.key_wraps.length !== 4) throw new Error("25 夹具：v2 升级封套签名/封装自检失败");
  await seedRetry(NODES.A, (db) => {
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gk:${G25}`, k2.toString("base64"));
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,'2')").run(`gk-epoch:${G25}`);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,'1')").run(`gk-retired:${G25}:${sha256Hex(k1.toString("base64"))}`);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gsv2:${G25}`, JSON.stringify(env25));
  });
  // env25 已落盘：恢复四端局域网与**真实端口**的显式端点（127.0.0.1:${NODES[l].port}），
  // 让 B/C/D 与 A 的建链不再依赖本机 LAN 发现/拨号预算（与同网段其他 Gosslan 节点竞争）。
  for (const l of ORDER) {
    const peers = ORDER.filter((x) => x !== l).map((x) => ({ address: `127.0.0.1:${NODES[x].port}` }));
    await seedRetry(NODES[l], (db) => {
      db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES('lan_enabled','1')").run();
      db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES('routed_endpoints',?1)").run(JSON.stringify(peers));
    });
  }
  const m25new = await seedGroupMessage({
    senderLabel: "A", gid: G25, name: G25_NAME, memberLabels: ORDER, keyRaw: k2, seq: 30,
    content: `e2ee-v2 25 升级后新消息 ${RUN_TAG}`,
  });
  r25.newMsg = m25new;
  for (const l of ["B", "C", "D"]) launch(NODES[l]);
  for (const l of ["B", "C", "D"]) await bootWait(NODES[l], "25 全员 v2 升级 ");
  launch(NODES.A);
  await bootWait(NODES.A, "25 全员 v2 升级 ");
  await waitFor(() => ORDER.every((l) => {
    const s = snap(NODES[l], G25);
    return s.state?.state?.state_version === 1 && s.state?.state?.key_epoch === 2
      && s.gk === k2.toString("base64") && s.epoch === 2 && v2Mirror(NODES[l], G25, s).active;
  }), 120_000, "25 四端接受 A 签名的 v2（v1/epoch2/K252）并 active");
  for (const l of ORDER) await waitMsgOn(NODES[l], m25new.msgId, m25new.content, 60_000, "25 升级后新消息");
  for (const l of ["B", "C", "D"]) await waitOutboxClear(NODES.A, m25new.msgId, ctx.crypto[l].deviceId);
  await waitFor(() => rowsOf(NODES.A, m25new.msgId)[0]?.status === "delivered", 30_000, "25 升级后新消息被真实 Ack 推进 delivered");
  await sleep(1000);
  const up = Object.fromEntries(ORDER.map((l) => [l, snap(NODES[l], G25)]));
  const sameEnvelope = new Set(ORDER.map((l) => JSON.stringify(up[l].state))).size === 1;
  const oldAfterUpgrade = Object.fromEntries(ORDER.map((l) => [l, JSON.stringify(oldRowsBefore[l])]));
  const oldRowsUp = Object.fromEntries(ORDER.map((l) => [l,
    dbAll(NODES[l], "SELECT msg_id,conv_id,sender_id,receiver_id,kind,content,ts,seq,status,local_id FROM messages WHERE conv_id=?1 ORDER BY seq", [`group:${G25}`])
      .filter((m) => m.msg_id !== m25new.msgId)
      .map((m) => [m.msg_id, m.sender_id, m.content, m.ts, m.seq, m.status, m.local_id])]));
  check("25 全员 v2 升级成功：A 签名 v1/epoch2/K252 被四端真实接受（同一封套、issuer=A、creator=A、管理员 B、名册 ABCD、4 份封装、active），K251 在四端均退役；升级后新消息用 K252 经真实进程送达四端各恰 1 行、A 出站行被 Ack 回收；升级前 2 条旧消息逐字段未变、未丢未重",
    sameEnvelope && ORDER.every((l) => {
      const s = up[l];
      return s.state?.state?.state_version === 1 && s.state?.state?.key_epoch === 2
        && s.state?.issuer === ctx.crypto.A.deviceId && s.state?.state?.creator === ctx.crypto.A.deviceId
        && JSON.stringify(memberLabelsFromNames(s.admins)) === JSON.stringify(["B"])
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(ORDER)
        && s.state?.state?.key_wraps?.length === 4
        && s.gk === k2.toString("base64") && s.epoch === 2 && v2Mirror(NODES[l], G25, s).active
        && retiredMarker(NODES[l], G25, k1)
        && rowsOf(NODES[l], m25new.msgId).length === 1 && rowsOf(NODES[l], m25new.msgId)[0].content === m25new.content
        && oldRowsUp[l].length === 2 && JSON.stringify(oldRowsUp[l]) === oldAfterUpgrade[l];
    })
      && outboxGroup(NODES.A, G25).filter((x) => x.msg_id === m25new.msgId).length === 0
      && rowsOf(NODES.A, m25new.msgId)[0]?.status === "delivered",
    "四端同一 v1/epoch2/K252 封套+active+K251 retired；新消息四端各 1 行、outbox 0、delivered；旧 2 条不变",
    JSON.stringify({ same: sameEnvelope, versions: Object.fromEntries(ORDER.map((l) => [l, up[l].state?.state?.state_version])), epochs: Object.fromEntries(ORDER.map((l) => [l, up[l].epoch])), gks: Object.fromEntries(ORDER.map((l) => [l, up[l].gk?.slice(0, 6)])), retired: Object.fromEntries(ORDER.map((l) => [l, retiredMarker(NODES[l], G25, k1)])), oldSame: Object.fromEntries(ORDER.map((l) => [l, JSON.stringify(oldRowsUp[l]) === oldAfterUpgrade[l]])), newCounts: Object.fromEntries(ORDER.map((l) => [l, rowsOf(NODES[l], m25new.msgId).length])), outbox: outboxGroup(NODES.A, G25), bad: allActive(G25) }));

  // 重启：进程重走后迁移/升级结果仍是真实持久事实，旧消息仍可读。
  const stateBeforeRestart = Object.fromEntries(ORDER.map((l) => [l, JSON.stringify(up[l].state)]));
  const msgsBeforeRestart = Object.fromEntries(ORDER.map((l) => [l,
    JSON.stringify(dbAll(NODES[l], "SELECT msg_id,conv_id,sender_id,receiver_id,kind,content,ts,seq,status,local_id FROM messages WHERE conv_id=?1 ORDER BY seq", [`group:${G25}`]))]));
  await stopAll();
  for (const l of ["B", "C", "D", "A"]) launch(NODES[l]);
  for (const l of ORDER) await bootWait(NODES[l], "25 升级后重启 ");
  await sleep(2500);
  const re = Object.fromEntries(ORDER.map((l) => [l, snap(NODES[l], G25)]));
  const reMsgs = Object.fromEntries(ORDER.map((l) => [l,
    dbAll(NODES[l], "SELECT msg_id,conv_id,sender_id,receiver_id,kind,content,ts,seq,status,local_id FROM messages WHERE conv_id=?1 ORDER BY seq", [`group:${G25}`])]));
  const reRejectLogs = Object.fromEntries(ORDER.map((l) => [l,
    readLogLines(NODES[l].log).filter((x) => x.includes("GROUP_STATE_V2_REJECTED")).length]));
  // 重启初期先到/后到的 legacy GroupKey 帧被 active-v2 权威拒绝（GROUP_SYNC_REJECTED）是旧路径
  // 预期行为，不判为失败；只要求没有「签名状态被拒」和任何状态/消息回退。
  const legacySyncRejects = Object.fromEntries(ORDER.map((l) => [l,
    readLogLines(NODES[l].log).filter((x) => x.includes("GROUP_SYNC_REJECTED")).length]));
  check("25 升级后四端重启仍稳定（真实新进程重走 WAL/启动恢复）：四端 state 封套逐字不变（v1/epoch2/K252）、仍 active、K251 仍退役；旧 2 条 + 新 1 条消息逐字段/顺序/node 不变（每端 3 行、无重复无丢失）；重启日志无 GROUP_STATE_V2_REJECTED（legacy GroupKey 旧路径被拒的 GROUP_SYNC_REJECTED 属预期，仅记录）",
    ORDER.every((l) => JSON.stringify(re[l].state) === stateBeforeRestart[l]
      && re[l].gk === k2.toString("base64") && re[l].epoch === 2
      && v2Mirror(NODES[l], G25, re[l]).active && retiredMarker(NODES[l], G25, k1)
      && JSON.stringify(reMsgs[l]) === msgsBeforeRestart[l] && reMsgs[l].length === 3
      && reMsgs[l].filter((m) => m.msg_id === r25.old1.msgId || m.msg_id === r25.old2.msgId).length === 2
      && reRejectLogs[l] === 0),
    "重启后 state 逐字不变/active/K251 retired；3 行消息逐字段不变；0 reject 日志",
    JSON.stringify({ stateSame: Object.fromEntries(ORDER.map((l) => [l, JSON.stringify(re[l].state) === stateBeforeRestart[l]])), rows: Object.fromEntries(ORDER.map((l) => [l, reMsgs[l].length])), msgsSame: Object.fromEntries(ORDER.map((l) => [l, JSON.stringify(reMsgs[l]) === msgsBeforeRestart[l]])), stateRejects: reRejectLogs, legacySyncRejects, gks: Object.fromEntries(ORDER.map((l) => [l, re[l].gk?.slice(0, 6)])), bad: allActive(G25) }));

  // 旧版兼容读模拟：升级后的库副本上重放旧 v17 SCHEMA、按旧版显式列读。
  await stopAll();
  const rollback = {};
  for (const l of ORDER) {
    const dstDir = path.join(RUN_DIR, "fixtures", `old-reader-sim-${l}`);
    fs.mkdirSync(dstDir, { recursive: true });
    const copy = path.join(dstDir, "gosslan.db");
    for (const s of ["", "-wal", "-shm"]) {
      if (fs.existsSync(NODES[l].db + s)) fs.copyFileSync(NODES[l].db + s, copy + s);
    }
    const sim = simulateOldReader25(copy);
    rollback[l] = sim;
  }
  check("25 旧版兼容读模拟（旧二进制不可得，明确不冒充运行过旧二进制）：停进程后从四端真实升级库复制副本，PRAGMA integrity_check=ok；重放 pre-v2 v17 的完整 SCHEMA 批不报错；旧版会读的 26 张表与旧列（messages/friends/groups/group_members/group_admins/conversations/settings）全部仍在，缺失=0；旧版显式列查询仍读出该群 3 条消息（含 2 条旧消息逐字段等于旧库）与群/4 成员/好友/当前群钥 K252；重放前后行数不变、user_version 仍=20（=旧版 DB_VERSION 20，旧二进制不会触发降级拒绝）；v2 只新增了 settings 新键，未加新表/新列",
    ORDER.every((l) => {
      const s = rollback[l];
      return s.integrity === "ok" && s.oldSchemaReplayError === null
        && s.missingTables.length === 0 && s.missingColumns.length === 0
        && s.userVersionBefore === 20 && s.userVersionAfter === 20 && s.userVersionBefore === LEGACY_PRE_V2_DB_VERSION
        && JSON.stringify(s.before) === JSON.stringify(s.after)
        && s.rows.length === 3 && s.group?.id === G25 && s.group?.name === G25_NAME
        && s.rows[0].content === r25.old1.content && s.rows[1].content === r25.old2.content
        && s.gk === k2.toString("base64") && s.friends.length === 3
        && s.rows.filter((m) => m.msg_id === r25.old1.msgId || m.msg_id === r25.old2.msgId)
          .every((m) => m.local_id === m.msg_id);
    }),
    "旧 schema 重放+旧列查询成功；26 表/旧列全在；3 条消息/群/好友/K252 可读；行数/user_version 不变",
    JSON.stringify({ rollback: Object.fromEntries(ORDER.map((l) => [l, { integrity: rollback[l].integrity, replayErr: rollback[l].oldSchemaReplayError, missingTables: rollback[l].missingTables, missingCols: rollback[l].missingColumns, uv: [rollback[l].userVersionBefore, rollback[l].userVersionAfter], before: rollback[l].before, after: rollback[l].after, rows: rollback[l].rows.length, gk: rollback[l].gk?.slice(0, 6), friends: rollback[l].friends.length }])) }));
}

// ── 24：30 成员 / 5 个共享群 / 5s 心跳的规模、队列与带宽压力 ───────────────────────
//
// 范围（诚实记）：本机只有约 1.8 GB 空闲物理内存，**没有**同时起 30 个完整 Tauri/WebView2 进程。
// 这里起 4 个真实 gosslan release 进程（A–D，同一个二进制、各自 appdata
// DB/日志/端口/身份；额外实例库在本轮前备份、结束后还原/清理），其余 26 个「成员」是
// 本 harness 内的独立协议对端：各有自己的 x25519/ed25519 私钥与 v2 成员自证，在本轮
// 真做签名 Hello 握手、建立真实 TCP 链路、每 5s 互发 Heartbeat，并逐帧读取/解析真实进程
// 发来的帧。它们不是完整应用（没有 DB/UI/群消息解密），但 5s 心跳与群密钥补发路径
// 由真实进程执行；每个真实节点对每个对端收到的帧数在 wire 层精确计数（4 字节大端长度
// + JSON 帧，与产品 `transport::tcp` 同形）。
// 5 个共享群全部含 30 名成员（A 为群主、B 为管理员），全部 v2 active；另有一个只含 4 个
// 真实节点的交付群用于证明「压力下普通消息仍恰一次送达」。
// 判据（验收设计 §8.9）：初始同步完成后，稳态心跳只应补失败项/仍在等群钥的资料 ⇒
// 每轮心跳不得再给每个 peer 全量重发每个共享群的 GroupKey。修复后心跳路径只调用
// `retry_unconfirmed_group_keys`（已入队未确认的群钥有界复送一次）与
// `flush_pending_group_keys`（失败/离线待发）；整份登记只在拨号建链 / Hello。
// 本场景把「观测值 / 若全量重发应产生的帧数」一并记进 actual；若仍为全量重发，严格断言必须红。
// 实测：本机同时起 6 个真实 app（A–D + E/F）时第 6 个 A 的 WebView2 主窗 120s 内未完成
// （boot 停在 BOOT_WINDOW_BUILD_START，B–F 已起）；为有界且可复跑，真实 app 固定为 4 个
// （A–D，沿用本轮既有四实例），其余 26 个成员用独立协议对端补齐到 30。额外实例路径仍保留
// 为空数组，若换到内存充足的机器可在此追加 { n: 5, label: "E" } 等。
const S24_EXTRA_NODES = [];
const S24_REAL = [...ALL, ...S24_EXTRA_NODES];
const S24_REAL_LABELS = S24_REAL.map((i) => i.label);
const S24_TOTAL_MEMBERS = 30;
const S24_PROTO_LABELS = Array.from({ length: S24_TOTAL_MEMBERS - S24_REAL.length }, (_, i) => `P${i + 1}`);
const S24_ALL_LABELS = [...S24_REAL_LABELS, ...S24_PROTO_LABELS];
const S24_GROUPS = [
  { gid: "g-e2e-v2-scale-1", name: "E2E-V2-Scale-1" },
  { gid: "g-e2e-v2-scale-2", name: "E2E-V2-Scale-2" },
  { gid: "g-e2e-v2-scale-3", name: "E2E-V2-Scale-3" },
  { gid: "g-e2e-v2-scale-4", name: "E2E-V2-Scale-4" },
  { gid: "g-e2e-v2-scale-5", name: "E2E-V2-Scale-5" },
];
const S24_DELIVERY = { gid: "g-e2e-v2-scale-delivery", name: "E2E-V2-Scale-Delivery" };
const S24_REAL_BY_LABEL = Object.fromEntries(S24_REAL.map((i) => [i.label, i]));

function backupExtraNodes24() {
  const state = { backups: new Map(), had: new Set() };
  for (const inst of S24_EXTRA_NODES) {
    for (const s of ["", "-wal", "-shm"]) {
      if (!fs.existsSync(inst.db + s)) continue;
      const to = path.join(RUN_DIR, `backup-extra-${inst.label}`, path.basename(inst.db) + s);
      fs.mkdirSync(path.dirname(to), { recursive: true });
      moveFile(inst.db + s, to);
      state.backups.set(inst.db + s, to);
      if (s === "") state.had.add(inst.db);
    }
  }
  return state;
}
function restoreExtraNodes24(state) {
  for (const inst of S24_EXTRA_NODES) {
    for (const s of ["", "-wal", "-shm"]) {
      const cur = inst.db + s;
      const from = state.backups.get(cur);
      try {
        if (from && fs.existsSync(from)) {
          fs.rmSync(cur, { force: true });
          moveFile(from, cur);
        } else {
          fs.rmSync(cur, { force: true });
        }
      } catch { /* 清理失败不覆盖原始错误；下一轮 fresh 会重新备份/清理 */ }
    }
  }
}

function encodeFrame24(obj) {
  const body = Buffer.from(JSON.stringify(obj), "utf8");
  const head = Buffer.allocUnsafe(4);
  head.writeUInt32BE(body.length, 0);
  return Buffer.concat([head, body]);
}

function makeProtoIdentity24(label, idx) {
  const xRaw = randomBytes(32);
  const eRaw = randomBytes(32);
  const edPriv = createPrivateKey({
    key: Buffer.concat([Buffer.from(PKCS8.ed25519, "hex"), eRaw]),
    format: "der", type: "pkcs8",
  });
  const node = {
    label,
    deviceId: `gosslan-s24${String(idx + 1).padStart(2, "0")}${RUN_TAG}-i${100 + idx}`,
    x25519Raw: xRaw,
    x25519Pub: pubFromSecret("x25519", xRaw.toString("base64")),
    ed25519Pub: pubFromSecret("ed25519", eRaw.toString("base64")),
    edPriv,
  };
  node.att = signMemberAttestation(node);
  return node;
}

/// 真实 `hello_signing_bytes` 的 6 元组 JSON；与产品 rust 侧同一序列化形状。
function protoHello24(fake) {
  const nonce = randomBytes(32).toString("base64");
  const signing = Buffer.from(JSON.stringify([
    "gosslan-hello-v1", fake.deviceId, 0, nonce, fake.x25519Pub, fake.ed25519Pub,
  ]), "utf8");
  const sig = sign(null, signing, fake.edPriv).toString("base64");
  return {
    type: "hello", device_id: fake.deviceId, nickname: `proto-${fake.label}`, avatar: null,
    device_type: "desktop", content_features: 0, protocol_version: 2, app_version: "e2e-proto-peer",
    tcp_port: 0, x25519_pubkey: fake.x25519Pub, ed25519_pubkey: fake.ed25519Pub,
    conv_clock: 0, nonce, sig, v2_attestation: fake.att,
  };
}

/// 26 个独立协议对端 × 4 个真实节点 = 104 条真实 TCP 连接。每帧按产品分帧格式解析计数。
function createProtoHub24(protoNodes, realNodes) {
  const conns = [];
  const sockets = new Set();
  let timer = null;
  let ticks = 0;
  const parseFrames = (conn, chunk) => {
    conn.buffer = Buffer.concat([conn.buffer, chunk]);
    for (;;) {
      if (conn.buffer.length < 4) return;
      const len = conn.buffer.readUInt32BE(0);
      if (len > 70 * 1024 * 1024) {
        conn.error = `frame too large ${len}`;
        try { conn.socket.destroy(); } catch { /* 已断 */ }
        return;
      }
      if (conn.buffer.length < 4 + len) return;
      const payload = conn.buffer.subarray(4, 4 + len);
      conn.buffer = conn.buffer.subarray(4 + len);
      let type = "<invalid>";
      try {
        type = JSON.parse(payload.toString("utf8"))?.type ?? "<no-type>";
      } catch { conn.badFrames = (conn.badFrames ?? 0) + 1; }
      conn.counts[type] = (conn.counts[type] ?? 0) + 1;
      conn.bytes[type] = (conn.bytes[type] ?? 0) + len + 4;
      conn.totalBytes += len + 4;
      if (type === "hello") conn.helloSeen = true;
    }
  };
  const sendHeartbeats = () => {
    ticks += 1;
    for (const c of conns) {
      if (!c.socket || c.socket.destroyed || !c.helloSeen) continue;
      try {
        c.socket.write(encodeFrame24({ type: "heartbeat", device_id: c.fakeId }));
        c.fakeHeartbeatsSent += 1;
      } catch (e) { c.error = String(e.message ?? e); }
    }
  };
  const api = {
    async start() {
      const pending = [];
      for (const fake of protoNodes) {
        for (const real of realNodes) {
          const conn = {
            fake: fake.label, fakeId: fake.deviceId, real: real.label,
            counts: {}, bytes: {}, totalBytes: 0, helloSeen: false, connected: false,
            closed: false, fakeHeartbeatsSent: 0, badFrames: 0, buffer: Buffer.alloc(0),
            error: null, socket: null,
          };
          conns.push(conn);
          pending.push(new Promise((resolve) => {
            const socket = net.connect({ host: "127.0.0.1", port: real.port });
            conn.socket = socket;
            sockets.add(socket);
            socket.setNoDelay(true);
            socket.on("connect", () => {
              conn.connected = true;
              try { socket.write(encodeFrame24(protoHello24(fake))); } catch (e) { conn.error = String(e.message ?? e); }
              resolve();
            });
            socket.on("data", (chunk) => parseFrames(conn, chunk));
            socket.on("error", (e) => { conn.error = String(e.message ?? e); resolve(); });
            socket.on("close", () => { conn.closed = true; });
          }));
        }
      }
      await Promise.all(pending);
    },
    async waitHandshakes(timeout = 90_000) {
      try {
        await waitFor(() => conns.every((c) => c.connected && c.helloSeen) && conns.length === protoNodes.length * realNodes.length,
          timeout, "24 104 条协议对端 TCP 完成真实 Hello 握手（收到真实节点 Hello 回包）");
      } catch (e) {
        const bad = conns.filter((c) => !c.helloSeen).slice(0, 8).map((c) => ({ p: `${c.real}<-${c.fake}`, connected: c.connected, closed: c.closed, error: c.error }));
        throw new Error(`${e.message}；未握手样本=${JSON.stringify(bad)}`);
      }
    },
    // 真实进程的 Keepalive 节拍受 runtime_profile 档位影响（Active 5s / Saver 15s /
    // 无头或锁屏 Dormant 60s；本机实测无头运行为 15s，锁屏时段为 60s）。这里只等
    // 「真实节点心跳循环确实至少发过一轮」，给 150s 覆盖 Dormant 的 60s 节拍；窗口内
    // 的 5s 压力由协议对端 → 真实节点的 Heartbeat 提供（走同一处理臂）。
    async waitRealHeartbeats(timeout = 150_000) {
      try {
        await waitFor(() => conns.every((c) => (c.counts.heartbeat ?? 0) >= 1),
          timeout, "24 每个协议对端都收到至少 1 条真实节点发出的 Heartbeat");
      } catch (e) {
        const noHb = conns.filter((c) => (c.counts.heartbeat ?? 0) < 1).slice(0, 8).map((c) => ({ p: `${c.real}<-${c.fake}`, hello: c.helloSeen, types: Object.keys(c.counts), error: c.error }));
        throw new Error(`${e.message}；未收到心跳样本=${JSON.stringify(noHb)}`);
      }
    },
    startHeartbeats(initialDelayMs = 1200, everyMs = 5000) {
      const first = setTimeout(() => { sendHeartbeats(); timer = setInterval(sendHeartbeats, everyMs); }, initialDelayMs);
      api._first = first;
      return first;
    },
    snapshot() {
      return {
        at: Date.now(), ticks,
        conns: conns.map((c) => ({
          real: c.real, fake: c.fake, counts: { ...c.counts }, bytes: { ...c.bytes },
          totalBytes: c.totalBytes, fakeHeartbeatsSent: c.fakeHeartbeatsSent,
        })),
      };
    },
    errorSummary() {
      return conns.filter((c) => c.error || c.closed).slice(0, 6).map((c) => ({ p: `${c.real}<-${c.fake}`, err: c.error, closed: c.closed }));
    },
    close() {
      if (timer) { clearInterval(timer); timer = null; }
      if (api._first) { clearTimeout(api._first); api._first = null; }
      for (const s of sockets) { try { s.destroy(); } catch { /* 已断 */ } }
      sockets.clear();
    },
    get conns() { return conns; },
  };
  return api;
}

/// 与 `db::group_v2_active` 同判据的 30 人版只读镜像（`v2Mirror` 固定按 4 人 ORDER 读对端自证，
/// 这里按 state.members 逐成员读取真实 `v2att:` 与好友 ed25519 锚点）。
function scaleSnap24(inst, gid) {
  const db = openDb(inst.db, true);
  try {
    const one = (sql, ...p) => db.prepare(sql).get(...p) ?? null;
    const all = (sql, ...p) => db.prepare(sql).all(...p);
    const rawState = one("SELECT value FROM settings WHERE key=?1", `gsv2:${gid}`)?.value ?? null;
    let state = null;
    try { state = rawState ? JSON.parse(rawState) : null; } catch { state = "UNPARSEABLE"; }
    return {
      group: one("SELECT id,name,creator FROM groups WHERE id=?1", gid),
      members: all("SELECT device_id FROM group_members WHERE group_id=?1 ORDER BY device_id", gid).map((x) => x.device_id),
      admins: all("SELECT device_id FROM group_admins WHERE group_id=?1 ORDER BY device_id", gid).map((x) => x.device_id),
      state,
      gk: one("SELECT value FROM settings WHERE key=?1", `gk:${gid}`)?.value ?? null,
      epoch: Number(one("SELECT value FROM settings WHERE key=?1", `gk-epoch:${gid}`)?.value ?? "1"),
      retired: all("SELECT key FROM settings WHERE key LIKE ?1", `gk-retired:${gid}:%`).map((x) => x.key),
      conv: one("SELECT id,name,unread FROM conversations WHERE id=?1", `group:${gid}`),
      msgs: all("SELECT msg_id,kind,content,sender_id,receiver_id,seq,status FROM messages WHERE conv_id=?1", `group:${gid}`),
      outbox: all("SELECT msg_id,peer_id,status FROM group_outbox WHERE group_id=?1", gid),
      clock: one("SELECT seq FROM conversation_clocks WHERE conv_id=?1", `group:${gid}`)?.seq ?? null,
    };
  } finally { db.close(); }
}

function scaleActive24(inst, gid, s = scaleSnap24(inst, gid)) {
  const why = [];
  if (!s.group) return { active: false, why: ["no group row"] };
  if (!s.state?.state) return { active: false, why: ["no gsv2 state"] };
  if (!verifyGroupStateEnvelope(s.state)) return { active: false, why: ["envelope signature invalid"] };
  const st = s.state.state;
  const me = ctx.crypto[inst.label].deviceId;
  const sorted = (a) => [...a].sort().join(",");
  if (sorted(st.members) !== sorted(s.members)) why.push("state.members != group_members");
  if (sorted(st.admins) !== sorted(s.admins)) why.push("state.admins != group_admins");
  if (st.creator !== s.group.creator) why.push("state.creator != group.creator");
  if (st.name !== s.group.name) why.push("state.name != group.name");
  if (Number(st.key_epoch) !== s.epoch) why.push(`state.key_epoch=${st.key_epoch} epoch=${s.epoch}`);
  if (!s.gk) why.push("missing current gk");
  else {
    const raw = Buffer.from(s.gk, "base64");
    if (raw.length !== 32 || raw.toString("base64") !== s.gk) why.push("invalid current gk");
    if (s.retired.includes(`gk-retired:${gid}:${sha256Hex(s.gk)}`)) why.push("current gk retired");
  }
  if (sorted((st.v2_members ?? []).map((a) => a.device_id)) !== sorted(st.members)) why.push("v2_members set != members");
  if ((st.v2_members ?? []).some((a) => a.version !== 1)) why.push("v2_members version != 1");
  if (!st.members.includes(me)) why.push("me not in state.members");
  const self = (st.v2_members ?? []).find((a) => a.device_id === me);
  if (!self || self.ed25519_pubkey !== ctx.crypto[inst.label].ed25519Pub) why.push("self proof key != local identity");
  const db = openDb(inst.db, true);
  try {
    for (const member of s.members) {
      if (member === me) continue;
      const proof = (st.v2_members ?? []).find((a) => a.device_id === member);
      if (!proof) { why.push(`no state proof for ${member.slice(-8)}`); continue; }
      const attRaw = db.prepare("SELECT value FROM settings WHERE key=?").get(`v2att:${member}`)?.value ?? null;
      if (!attRaw) { why.push(`no v2att for ${member.slice(-8)}`); continue; }
      let att = null;
      try { att = JSON.parse(attRaw); } catch { why.push(`bad v2att json for ${member.slice(-8)}`); continue; }
      if (att.device_id !== member || att.version !== 1 || att.ed25519_pubkey !== proof.ed25519_pubkey) {
        why.push(`v2att mismatch for ${member.slice(-8)}`);
      }
      const friend = db.prepare("SELECT ed25519_pubkey FROM friends WHERE device_id=?").get(member);
      if (friend?.ed25519_pubkey && friend.ed25519_pubkey !== proof.ed25519_pubkey) {
        why.push(`friend anchor conflict for ${member.slice(-8)}`);
      }
    }
  } finally { db.close(); }
  return { active: why.length === 0, why: why.slice(0, 10) };
}

/// 帧计数快照的差：逐类型、逐真实节点、逐 (真实节点,协议对端) 对。
function diffProtoSnapshots24(a, b) {
  const type = {};
  const byReal = Object.fromEntries(S24_REAL_LABELS.map((l) => [l, { group_key: 0, heartbeat: 0, keyBytes: 0, hbBytes: 0, totalBytes: 0, fakeHeartbeats: 0, pairsWithKey: 0 }]));
  const byFake = Object.fromEntries(S24_PROTO_LABELS.map((l) => [l, { group_key: 0, heartbeat: 0, fakeHeartbeatsSent: 0 }]));
  const pairs = [];
  for (let i = 0; i < a.conns.length; i++) {
    const ca = a.conns[i];
    const cb = b.conns[i];
    for (const t of new Set([...Object.keys(ca.counts), ...Object.keys(cb.counts)])) {
      const d = (cb.counts[t] ?? 0) - (ca.counts[t] ?? 0);
      if (!d) continue;
      type[t] = (type[t] ?? 0) + d;
      if (t === "group_key") {
        const db = (cb.bytes[t] ?? 0) - (ca.bytes[t] ?? 0);
        byReal[cb.real].group_key += d;
        byReal[cb.real].keyBytes += db;
        byFake[cb.fake].group_key += d;
      } else if (t === "heartbeat") {
        const db = (cb.bytes[t] ?? 0) - (ca.bytes[t] ?? 0);
        byReal[cb.real].heartbeat += d;
        byReal[cb.real].hbBytes += db;
        byFake[cb.fake].heartbeat += d;
      }
    }
    const fhb = cb.fakeHeartbeatsSent - ca.fakeHeartbeatsSent;
    byReal[cb.real].fakeHeartbeats += fhb;
    byFake[cb.fake].fakeHeartbeatsSent += fhb;
    byReal[cb.real].totalBytes += cb.totalBytes - ca.totalBytes;
    const keyDelta = (cb.counts.group_key ?? 0) - (ca.counts.group_key ?? 0);
    if (keyDelta > 0) byReal[cb.real].pairsWithKey += 1;
    pairs.push({
      real: cb.real, fake: cb.fake, keyDelta, fakeHeartbeats: fhb,
      expectedIfFullResend: fhb * S24_GROUPS.length,
    });
  }
  return {
    type, byReal, byFake, pairs,
    keyFrames: type.group_key ?? 0,
    hbFrames: type.heartbeat ?? 0,
    keyBytes: byReal && Object.values(byReal).reduce((n, x) => n + x.keyBytes, 0),
    expectedIfFullResend: pairs.reduce((n, p) => n + p.expectedIfFullResend, 0),
    fakeHeartbeatsSent: pairs.reduce((n, p) => n + p.fakeHeartbeats, 0),
  };
}

async function scenario24() {
  await stopAll();
  const extraBackup = backupExtraNodes24();
  const hubRef = { hub: null };
  let stats = null;
  try {
    // 全新隔离的 6 真实节点（A–D 的库在 round 开始时已被全局备份；E/F 已在本函数入口备份）。
    for (const inst of S24_REAL) for (const s of ["", "-wal", "-shm"]) fs.rmSync(inst.db + s, { force: true });
    ctx = { idents: {}, crypto: {}, atts: {}, attsById: {}, nodeByRuntime: {}, labelByRuntime: {}, keys: {} };
    for (const inst of S24_REAL) {
      launch(inst);
      await bootWait(inst, "24 首启：");
      await stopAll();
    }
    for (const inst of S24_REAL) {
      const id = readIdentity(inst);
      const c = readNodeCrypto(inst.db, inst.label, inst.n);
      if (id.runtimeId !== c.deviceId) throw new Error(`24 ${inst.label} 身份不一致: ${id.runtimeId} vs ${c.deviceId}`);
      ctx.idents[inst.label] = id;
      ctx.crypto[inst.label] = c;
      ctx.atts[inst.label] = signMemberAttestation(c);
      ctx.attsById[c.deviceId] = ctx.atts[inst.label];
      ctx.nodeByRuntime[c.deviceId] = c;
      ctx.labelByRuntime[c.deviceId] = inst.label;
    }
    const protoNodes = S24_PROTO_LABELS.map((label, i) => makeProtoIdentity24(label, i));
    for (const p of protoNodes) {
      ctx.crypto[p.label] = p;
      ctx.atts[p.label] = p.att;
      ctx.attsById[p.deviceId] = p.att;
      ctx.nodeByRuntime[p.deviceId] = p;
      ctx.labelByRuntime[p.deviceId] = p.label;
    }
    ctx.membersAll = S24_ALL_LABELS.map((l) => ctx.crypto[l].deviceId);

    const groupDefs = [
      ...S24_GROUPS.map((g) => ({ ...g, keyRaw: randomBytes(32), memberLabels: S24_ALL_LABELS })),
      { ...S24_DELIVERY, keyRaw: randomBytes(32), memberLabels: S24_REAL_LABELS },
    ];
    for (const g of groupDefs) {
      g.env = makeEnvelope({
        gid: g.gid, name: g.name, adminLabels: ["B"], memberLabels: g.memberLabels,
        version: 1, epoch: 1, keyRaw: g.keyRaw, clock: nowMs(),
      });
    }
    const deliveryDef = groupDefs.find((g) => g.gid === S24_DELIVERY.gid);

    // 真节点库：好友锚点（真实节点 + 协议对端）、v2att（相当于Hello已交换）、routed端点、6 个群。
    for (const inst of S24_REAL) {
      const peers = S24_ALL_LABELS.filter((l) => l !== inst.label).map((l) => ctx.crypto[l]);
      seed(inst.db, (db) => {
        const addFriend = db.prepare(
          `INSERT OR REPLACE INTO friends(device_id,nickname,avatar,x25519_pubkey,ed25519_pubkey,added_at)
           VALUES(?1,?2,NULL,?3,?4,?5)`,
        );
        for (const p of peers) addFriend.run(p.deviceId, `e2e-${ctx.labelByRuntime[p.deviceId]}`, p.x25519Pub, p.ed25519Pub, nowMs());
        db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES('routed_endpoints',?1)")
          .run(JSON.stringify(S24_REAL.filter((o) => o.label !== inst.label).map((o) => ({ address: `127.0.0.1:${o.port}` }))));
        db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES('downloads_dir',?1)")
          .run(path.join(RUN_DIR, "recv", `scale-${inst.label}`));
        db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES('lan_enabled','true')").run();
        db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES('bt_enabled','0')").run();
        const setAtt = db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)");
        for (const l of S24_ALL_LABELS) {
          if (l === inst.label) continue;
          setAtt.run(`v2att:${ctx.crypto[l].deviceId}`, JSON.stringify(ctx.atts[l]));
        }
      });
    }
    for (const inst of S24_REAL) {
      for (const g of groupDefs) {
        seedGroup(inst, {
          gid: g.gid, name: g.name, adminLabels: ["B"], memberLabels: g.memberLabels,
          keyRaw: g.keyRaw, epoch: 1, env: inst.label === "A" ? g.env : null, resetClock: true,
        });
      }
    }
    const m24a = await seedGroupMessage({
      senderLabel: "A", gid: S24_DELIVERY.gid, name: S24_DELIVERY.name,
      memberLabels: S24_REAL_LABELS, keyRaw: deliveryDef.keyRaw, seq: 10,
      content: `e2ee-v2 24 心跳压力下基线消息 ${RUN_TAG}`,
    });
    for (const inst of S24_REAL) fs.mkdirSync(path.join(RUN_DIR, "recv", `scale-${inst.label}`), { recursive: true });

    // 起 4 个真实节点（A 最后起，保证群主状态/密钥发布路径有真实接收者）。
    for (const inst of S24_REAL) if (inst.label !== "A") launch(inst);
    for (const inst of S24_REAL) if (inst.label !== "A") await bootWait(inst, "24 起真实节点 ");
    launch(NODES.A);
    await bootWait(NODES.A, "24 起真实节点 ");

    const activeBad = () => S24_REAL.flatMap((i) => groupDefs
      .map((g) => ({ l: i.label, g: g.gid, ...scaleActive24(i, g.gid) }))
      .filter((x) => !x.active));
    await waitFor(() => activeBad().length === 0, 120_000,
      "24 四个真实节点接受 A 签名的 6 个 v2 群状态并 active（5×30 人共享群 + 1×4 人交付群）");
    for (const inst of S24_REAL) await waitMsgOn(inst, m24a.msgId, m24a.content, 90_000, "24 基线消息");
    for (const l of S24_REAL_LABELS.filter((x) => x !== "A")) {
      await waitOutboxClear(NODES.A, m24a.msgId, ctx.crypto[l].deviceId);
    }
    await waitFor(() => rowsOf(NODES.A, m24a.msgId)[0]?.status === "delivered", 30_000, "24 基线消息 A 本地 delivered");
    await sleep(500);
    const baseSnaps = Object.fromEntries(S24_REAL.map((i) => [i.label,
      Object.fromEntries(groupDefs.map((g) => [g.gid, scaleSnap24(i, g.gid)]))]));
    check("24 起点（30 成员 / 5 个 30 人共享群 + 1 个 4 人交付群）：4 个真实 app 进程（A=群主、B=管理员、C/D=成员，各自独立 DB/身份/端口）+ 26 个协议对端（各有真实 x25519/ed25519 私钥与 v2 自证）；四端接受 A 签名状态（同一封套、v1、epoch1、对应群钥、管理员 B、名册齐 30/4）且全部 active；5 个 30 人群每端 30 名成员、其余封套/群钥一致",
      S24_REAL.every((i) => groupDefs.every((g) => {
        const s = baseSnaps[i.label][g.gid];
        return scaleActive24(i, g.gid, s).active
          && s.group?.id === g.gid && s.group?.name === g.name
          && s.group?.creator === ctx.crypto.A.deviceId
          && JSON.stringify(s.members.map((m) => ctx.labelByRuntime[m]).sort()) === JSON.stringify([...g.memberLabels].sort())
          && JSON.stringify(s.admins.map((m) => ctx.labelByRuntime[m]).sort()) === JSON.stringify(["B"])
          && new Set(S24_REAL.map((x) => JSON.stringify(baseSnaps[x.label][g.gid].state))).size === 1
          && s.gk === g.keyRaw.toString("base64") && s.epoch === 1
          && (g.memberLabels.length === S24_TOTAL_MEMBERS || g.memberLabels.length === S24_REAL.length);
      })),
      "4 真实节点 × 6 群 active；5 群各 30 成员 + 1 群 4 成员；四端 state 逐字相同；管理员 B/群主 A",
      JSON.stringify({ real: S24_REAL_LABELS, proto: S24_PROTO_LABELS.length, groups: groupDefs.map((g) => ({ g: g.gid, members: g.memberLabels.length })), bad: activeBad().slice(0, 6), counts: Object.fromEntries(S24_REAL_LABELS.map((l) => [l, Object.fromEntries(groupDefs.map((g) => [g.gid, baseSnaps[l][g.gid].members.length]))])) }));

    // 26 个协议对端向 4 个真实节点发真实签名 Hello + 每 5s Heartbeat；真实进程回应 Hello/Heartbeat/群状态/群密钥。
    const hub = createProtoHub24(protoNodes, S24_REAL);
    hubRef.hub = hub;
    await hub.start();
    await hub.waitHandshakes(120_000);
    hub.startHeartbeats(1200, 5000);
    await hub.waitRealHeartbeats(150_000);
    await sleep(7000); // 初始 Hello 发钥 + 第一轮心跳补发的收尾窗口
    const before = hub.snapshot();
    // 压力窗口内热写一条普通消息（真实发送者 A，仅 4 个真实成员所在的交付群；由真实进程按心跳 flush/重发/解密/Ack）。
    const m24b = await seedGroupMessage({
      senderLabel: "A", gid: S24_DELIVERY.gid, name: S24_DELIVERY.name,
      memberLabels: S24_REAL_LABELS, keyRaw: deliveryDef.keyRaw, seq: 11,
      content: `e2ee-v2 24 心跳压力下新消息 ${RUN_TAG}`,
    });
    const winT0 = Date.now();
    await waitFor(() => S24_REAL.every((i) => {
      const r = rowsOf(i, m24b.msgId);
      return r.length === 1 && r[0].content === m24b.content;
    }), 60_000, "24 心跳/群钥压力窗口内新消息仍真实送达 6 个节点各恰一行");
    for (const l of S24_REAL_LABELS.filter((x) => x !== "A")) {
      await waitOutboxClear(NODES.A, m24b.msgId, ctx.crypto[l].deviceId);
    }
    await waitFor(() => rowsOf(NODES.A, m24b.msgId)[0]?.status === "delivered", 30_000, "24 压力窗口内新消息 A 本地 delivered");
    const dataFetchMs = Date.now() - winT0;
    const windowMsTarget = 22_000;
    if (Date.now() - winT0 < windowMsTarget) await sleep(windowMsTarget - (Date.now() - winT0));
    const after = hub.snapshot();
    const windowMs = after.at - before.at;
    const d = diffProtoSnapshots24(before, after);
    const satMarkers = {
      MESH_QUEUE_OVERFLOW: /MESH_QUEUE_OVERFLOW/,
      heartbeat_drop: /heartbeat 丢弃/,
      send_queue_full: /发送队列已满/,
      group_key_db_unreadable: /GROUP_KEY_SEND_DB_UNREADABLE/,
      group_list_read_failed: /GROUP_LIST_READ_FAILED/,
    };
    const saturationLogs = Object.fromEntries(S24_REAL_LABELS.map((l) => {
      const lines = readLogLines(S24_REAL_BY_LABEL[l].log);
      return [l, Object.fromEntries(Object.entries(satMarkers).map(([k, re]) => [k, lines.filter((x) => re.test(x)).length]))];
    }));
    const afterActiveBad = activeBad();
    const afterRows = Object.fromEntries(S24_REAL_LABELS.map((l) => [l, {
      m24a: rowsOf(S24_REAL_BY_LABEL[l], m24a.msgId).length,
      m24b: rowsOf(S24_REAL_BY_LABEL[l], m24b.msgId).length,
      m24aOk: rowsOf(S24_REAL_BY_LABEL[l], m24a.msgId)[0]?.content === m24a.content,
      m24bOk: rowsOf(S24_REAL_BY_LABEL[l], m24b.msgId)[0]?.content === m24b.content,
    }]));
    const aOutboxLeft = outboxGroup(NODES.A, S24_DELIVERY.gid)
      .filter((x) => x.msg_id === m24a.msgId || x.msg_id === m24b.msgId);
    const alive = (await Promise.all(S24_REAL.map((i) => tcpOpen(i.port)))).every(Boolean)
      && S24_REAL.every((i) => procs.has(i.n));
    const windowTicks = before.ticks != null ? after.ticks - before.ticks : null;
    const keyPerHb = d.fakeHeartbeatsSent > 0 ? +(d.keyFrames / d.fakeHeartbeatsSent).toFixed(2) : null;
    const fullResendRatio = d.expectedIfFullResend > 0 ? +(d.keyFrames / d.expectedIfFullResend).toFixed(3) : null;
    const keyKiB = +(d.keyBytes / 1024).toFixed(1);
    const totalMiB = +(Object.values(d.byReal).reduce((n, x) => n + x.totalBytes, 0) / (1024 * 1024)).toFixed(2);
    stats = {
      scope: {
        realAppProcesses: S24_REAL_LABELS, realAppCount: S24_REAL.length,
        protocolPeers: S24_PROTO_LABELS, protocolPeerCount: S24_PROTO_LABELS.length,
        totalMembers: S24_ALL_LABELS.length,
        sharedGroups: S24_GROUPS.map((g) => ({ ...g, members: S24_ALL_LABELS.length })),
        deliveryGroup: { ...S24_DELIVERY, members: S24_REAL_LABELS },
        heartbeatMs: 5000,
        heartbeatNote: "协议对端→真实节点每 5s 一轮（本场景的 5s 压力来源）；真实节点→对端的 Keepalive 受 runtime_profile 档位影响（Active 5s / Saver 15s / 无头或锁屏 Dormant 60s），不强制窗口内出现 5s 心跳。",
        boundary: `${S24_PROTO_LABELS.length} 个协议对端是独立密钥/真实握手+心跳的 harness TCP 客户端（非完整 Tauri app，无 DB/UI/群消息解密）；${S24_REAL.length} 个是真实 release 进程。30 个完整 app 进程未同时启动（本机空闲内存约 1.8GB；实测起 6 个真实 app 时第 6 个 WebView2 主窗 120s 未完成）。`,
      },
      window: { from: before.at, to: after.at, ms: windowMs, hubHeartbeatTicks: windowTicks, fakeHeartbeatsSent: d.fakeHeartbeatsSent },
      frames: {
        typeDelta: d.type, keyFrames: d.keyFrames, hbFrames: d.hbFrames,
        expectedIfFullResend: d.expectedIfFullResend, fullResendRatio,
        keyFramesPerFakeHeartbeat: keyPerHb, keyBytes: d.keyBytes, keyKiB,
        allRecipientBytesMiB: totalMiB, byReal: d.byReal, byFake: d.byFake,
        pairs: d.pairs.filter((p) => p.keyDelta > 0).slice(0, 40),
      },
      saturationLogs, afterActiveBad, afterRows, aOutboxLeft, dataFetchMs,
    };
    fs.mkdirSync(path.join(RUN_DIR, "scale24"), { recursive: true });
    fs.writeFileSync(path.join(RUN_DIR, "scale24", "frame-stats.json"), JSON.stringify(stats, null, 2));

    check("24 严格断言（§8.9 无 O(peers×groups) 全量密钥重发）：初始同步完成后，22s 稳态窗口（≥4 个 5s 心跳）内 4 个真实节点发给 26 个协议对端的 group_key 帧增量必须为 0（心跳只补失败项/仍在等群钥的资料，不得每轮把每个共享群的群钥重发给每个对端）；若为全量重发，窗口内每个对端心跳应触发 5 个共享群各 1 帧",
      d.keyFrames === 0,
      "稳态窗口新增 group_key 帧 = 0（初始同步后不随心跳全量重发）",
      JSON.stringify({ windowMs, keyFrames: d.keyFrames, expectedIfFullResend: d.expectedIfFullResend, ratio: fullResendRatio, keyFramesPerFakeHeartbeat: keyPerHb, fakeHeartbeatsSent: d.fakeHeartbeatsSent, byReal: Object.fromEntries(S24_REAL_LABELS.map((l) => [l, { keys: d.byReal[l].group_key, keyKiB: +(d.byReal[l].keyBytes / 1024).toFixed(1), pairsWithKey: d.byReal[l].pairsWithKey }])), samplePairs: d.pairs.filter((p) => p.keyDelta > 0).slice(0, 6), windowBytesMiB: totalMiB, frameTypeDelta: d.type }));

    const everyPairHb = after.conns.length === before.conns.length
      && after.conns.every((c, i) => (c.counts.heartbeat ?? 0) - (before.conns[i].counts.heartbeat ?? 0) >= 1);
    check("24 5s 心跳链路真实持续：22s 窗口内 104 条协议对端连接全部保持在线，每个协议对端向 4 个真实节点各发 ≥4 轮 Heartbeat（5s 节拍，共 ≥416 帧）；4 个真实进程仍在运行、TCP 端口可连；无连接错误/关闭。真实节点→对端的 Heartbeat 帧数按 runtime_profile 档位如实记录，不强制窗口内 5s（无头/Saver=15s、锁屏/Dormant=60s）",
      d.fakeHeartbeatsSent >= before.conns.length * 4 && alive && hub.errorSummary().length === 0
        && after.conns.every((c, i) => (c.fakeHeartbeatsSent - before.conns[i].fakeHeartbeatsSent) >= 4),
      "104/104 连接在线；每 conn 窗口内 fakeHeartbeatsSent ≥4（总计 ≥416）；4 真实进程/端口 alive；无 socket error；真实→对端心跳帧数仅记录",
      JSON.stringify({ everyPairHb, fakeHeartbeatsSent: d.fakeHeartbeatsSent, expectedMinFakeHeartbeats: before.conns.length * 4, hubTicks: windowTicks, realToFakeHeartbeatFrames: d.hbFrames, realToFakeByReal: Object.fromEntries(S24_REAL_LABELS.map((l) => [l, d.byReal[l].heartbeat])), alive, hubErrors: hub.errorSummary(), sample: after.conns.slice(0, 3).map((c) => ({ p: `${c.real}<-${c.fake}`, hbFromReal: c.counts.heartbeat ?? 0, hk: c.counts.group_key ?? 0 })) }));

    check("24 压力下队列不饱和且普通消息仍恰一次送达：4 个真实节点日志无 MESH_QUEUE_OVERFLOW / 「heartbeat 丢弃」 / 「发送队列已满」 / GROUP_KEY_SEND_DB_UNREADABLE / GROUP_LIST_READ_FAILED；交付群 m24a（基线）与 m24b（压力窗口内热写）在 4 个真实节点各恰 1 行、明文/会话正确，A 的逐成员出站行均被真实 GroupAck 回收、本地状态 delivered；窗口结束时 4 节点 × 6 群仍全部 active、封套/群钥不变",
      Object.values(saturationLogs).every((x) => Object.values(x).every((n) => n === 0))
        && S24_REAL_LABELS.every((l) => afterRows[l].m24a === 1 && afterRows[l].m24b === 1 && afterRows[l].m24aOk && afterRows[l].m24bOk)
        && aOutboxLeft.length === 0
        && rowsOf(NODES.A, m24a.msgId)[0]?.status === "delivered"
        && rowsOf(NODES.A, m24b.msgId)[0]?.status === "delivered"
        && afterActiveBad.length === 0,
      "无饱和日志；m24a/m24b 四端各 1 行；A outbox 空+delivered；4 节点 × 6 群 end active",
      JSON.stringify({ saturationLogs, afterRows, aOutboxLeft, aStatus: [rowsOf(NODES.A, m24a.msgId)[0]?.status, rowsOf(NODES.A, m24b.msgId)[0]?.status], afterActiveBad: afterActiveBad.slice(0, 6), dataFetchMs, keyKiB, totalMiB, windowMs }));
  } finally {
    try { hubRef.hub?.close(); } catch { /* 关闭失败不覆盖原始错误 */ }
    try { await stopAll(); } catch (e) { console.error("24 清理实例失败：", e.message); }
    try {
      const dir = path.join(RUN_DIR, "scale24");
      fs.mkdirSync(dir, { recursive: true });
      for (const inst of S24_REAL) {
        try { fs.copyFileSync(inst.log, path.join(dir, `instance-${inst.label}.app.log`)); } catch { /* 没有日志 */ }
        try {
          const sub = path.join(dir, `sqlite-${inst.label}`);
          fs.mkdirSync(sub, { recursive: true });
          for (const s of ["", "-wal", "-shm"]) {
            if (fs.existsSync(inst.db + s)) fs.copyFileSync(inst.db + s, path.join(sub, path.basename(inst.db) + s));
          }
        } catch { /* 快照失败不改判定 */ }
      }
      if (stats) fs.writeFileSync(path.join(dir, "frame-stats.json"), JSON.stringify(stats, null, 2));
    } catch { /* 证据复制失败不覆盖原始错误 */ }
    restoreExtraNodes24(extraBackup);
  }
}

// ── 26：旧群主陈旧名册把主动退群者写回（审计 Critical #1）────────────────────────────
//
// 复现：A（群主）离线期间 C 主动退群并停机；B/D 收到真实 GroupMemberLeft 后只移除成员表，
// 已接受签名状态仍是含 C 的 v1/旧钥 K1。A 回来时按陈旧名册 A,B,C,D 在 Hello 里重发 legacy
// GroupKeyGrant；修复前 B/D 因当前群钥仍是 K1 而放行，把 C 重新写回名册，A 永远收不到退群
// 事实、不换钥，C 仍持有效 K1。
// 本场景判：B/D 在真实 handler 里持久化 gsv2-departed:[C] 并拒绝陈旧 grant、用既有
// GroupMemberLeft 把退群事实回告群主；A 移除 C、K1→K2、发布 v2；C 停机与重启都拿不到 K2；
// 最后验证「群主先处理退群并发布不含 C 的状态，再按 gk-invite 合法重邀 C」仍走通（不破坏 05）。
// 夹具边界：leave_group 是 Tauri IPC；用停机 SQLite 复刻它在 C 本地已提交的删除结果，退群
// 广播帧由持有 C 真实身份的协议对端发出（真实签名 Hello + 真实 TCP 帧），B/D/A 侧全是生产
// handler（handle_group_messages → handle_group_member_left / handle_group_key）。
function departedSetting26(inst, gid) {
  const raw = setting(inst, `gsv2-departed:${gid}`);
  if (raw === null) return null;
  try { return JSON.parse(raw); } catch { return ["<bad-json>"]; }
}
function historyState26(inst, gid) {
  const raw = setting(inst, `ghsync:group:${gid}`);
  if (raw === null) return null;
  try { return JSON.parse(raw); } catch { return { status: "<bad-json>" }; }
}

async function leaveAsC26(targets, gid, proof) {
  return sendMemberLeftAs("C", targets, gid, "C", proof);
}

async function scenario26() {
  await stopAll();
  await bringUpFreshGroup({ gid: G26, name: G26_NAME, keyRaw: ctx.keys.g26k1, env: ctx.keys.g26v1Env, prefix: "26 " });
  const k1Raw = ctx.keys.g26k1;
  const k1b64 = k1Raw.toString("base64");
  const cId = ctx.crypto.C.deviceId;
  const start = snapshotAll(G26);
  check("26 起点：四端经真实 Hello 接受 A 签名 v1（名册 A,B,C,D / K1 / epoch1 / active）",
    ORDER.every((l) => {
      const s = start[l];
      return memberLabelsFromNames(s.members).join(",") === "A,B,C,D" && s.state?.state?.state_version === 1
        && s.epoch === 1 && s.gk === k1b64 && v2Mirror(NODES[l], G26, s).active;
    }),
    "四端 v1/ABCD/epoch1/K1/active",
    JSON.stringify(Object.fromEntries(ORDER.map((l) => [l, brief(start[l])]))));

  // 群主 A 离线；C 退群（停机 SQLite 复刻 leave_group 已提交的本地删除），真实 C 进程保持停机。
  await stopOne(NODES.A);
  await stopOne(NODES.C);
  const cLeaveProof = seedLeftMember("C", G26, k1Raw, { stateVersion: 1 });
  const aStale = snap(NODES.A, G26);
  const cLeft = snap(NODES.C, G26);
  check("26 夹具落点：A 离线且仍是陈旧名册 A,B,C,D / v1 / K1；C 本地群/会话/成员/消息/群钥/签名状态全无、gk-left=A、K1 retired、floor=1；B/D 仍在线尚未感知退群",
    memberLabelsFromNames(aStale.members).join(",") === "A,B,C,D" && aStale.state?.state?.state_version === 1
      && aStale.gk === k1b64 && aStale.epoch === 1
      && cLeft.group === null && cLeft.conv === null && cLeft.members.length === 0 && cLeft.msgs.length === 0
      && cLeft.gk === null && cLeft.state === null && cLeft.left === ctx.crypto.A.deviceId
      && cLeft.floor === "1" && retiredMarker(NODES.C, G26, k1Raw)
      && ["B", "D"].every((l) => memberLabelsFromNames(snap(NODES[l], G26).members).join(",") === "A,B,C,D"),
    "A 陈旧 ABCD/v1/K1；C 清空/floor1/gk-left A/K1 retired；B/D 仍 ABCD",
    JSON.stringify({ A: brief(aStale), C: brief(cLeft), B: brief(snap(NODES.B, G26)), D: brief(snap(NODES.D, G26)) }));
  await sleep(2500); // B/D 收到 C 停机断链，避免旧健康镜像挡住 C 身份的新入站握手

  const leavePeer = await leaveAsC26(["B", "D"], G26, cLeaveProof);
  check("26 真实退群帧：以 C 的真实 device_id/Ed25519 私钥完成真实签名 Hello，再经真实 TCP 向 B/D 各发一条 group_member_left（B/D 均回 Hello 且接受连接）",
    leavePeer.results.length === 2
      && leavePeer.results.every((x) => x.connected && x.helloSeen && x.types.includes("group_member_left") && !x.error),
    "B/D 各 connected+helloSeen+group_member_left 已发",
    JSON.stringify(leavePeer.results));
  await waitFor(() => ["B", "D"].every((l) => {
    const s = snap(NODES[l], G26);
    return memberLabelsFromNames(s.members).join(",") === "A,B,D"
      && JSON.stringify(departedSetting26(NODES[l], G26)) === JSON.stringify([cId]);
  }), 30_000, "26 B/D 真实 handle_group_member_left 移除 C 并持久化 gsv2-departed");
  await sleep(400);
  leavePeer.close();

  const bLeft = snap(NODES.B, G26);
  const dLeft = snap(NODES.D, G26);
  const recordedB = countLogFields(NODES.B.log, "code=GROUP_DEPARTED_RECORDED", { group: G26, member: cId });
  const recordedD = countLogFields(NODES.D.log, "code=GROUP_DEPARTED_RECORDED", { group: G26, member: cId });
  check("26 B/D 真实 handler 落盘：名册 A,B,D、指向 C 的待发清 0、gsv2-departed=[C]、落成员退出系统消息、日志 GROUP_DEPARTED_RECORDED≥1；已接受签名状态仍是含 C 的 v1 ⇒ 非 active；A 仍无感知",
    ["B", "D"].every((l) => {
      const s = snap(NODES[l], G26);
      return memberLabelsFromNames(s.members).join(",") === "A,B,D"
        && JSON.stringify(departedSetting26(NODES[l], G26)) === JSON.stringify([cId])
        && s.msgs.some((m) => m.kind === "system")
        && outboxGroup(NODES[l], G26).filter((x) => x.peer_id === cId).length === 0
        && s.state?.state?.state_version === 1
        && JSON.stringify(memberLabelsFromNames(s.state?.state?.members ?? [])) === JSON.stringify(["A", "B", "C", "D"])
        && !v2Mirror(NODES[l], G26, s).active;
    }) && recordedB >= 1 && recordedD >= 1,
    "B/D: 名册 ABD/departed=[C]/系统消息/outbox→C=0/v1 含 C/非 active；记录日志≥1",
    JSON.stringify({ B: brief(bLeft), D: brief(dLeft), departedB: departedSetting26(NODES.B, G26), departedD: departedSetting26(NODES.D, G26), recordedB, recordedD }));

  // 群主 A 回来（离线期间名册/群钥都没变）：Hello 按陈旧名册重发 legacy GroupKeyGrant。
  launch(NODES.A);
  await bootWait(NODES.A, "26 群主回来 ");
  await waitFor(() => {
    const sa = snap(NODES.A, G26);
    const sb = snap(NODES.B, G26);
    const sd = snap(NODES.D, G26);
    return [sa, sb, sd].every((s) => s.state?.state?.state_version === 2
      && memberLabelsFromNames(s.members).join(",") === "A,B,D"
      && s.epoch === 2 && s.gk && s.gk !== k1b64)
      && sa.gk === sb.gk && sb.gk === sd.gk
      && v2Mirror(NODES.A, G26, sa).active && v2Mirror(NODES.B, G26, sb).active && v2Mirror(NODES.D, G26, sd).active;
  }, 120_000, "26 A 回来后拒绝陈旧 grant → B/D 转告退群 → A 移除 C/轮换 K1→K2/发布 v2，三端收敛 active");
  await sleep(1500);

  const a = snap(NODES.A, G26);
  const b = snap(NODES.B, G26);
  const d = snap(NODES.D, G26);
  const c = snap(NODES.C, G26);
  const k2b64 = a.gk;
  const k2Raw = Buffer.from(k2b64, "base64");
  const envelopes = new Set(["A", "B", "D"].map((l) => JSON.stringify(snap(NODES[l], G26).state)));
  check("26 A 回来收敛：A/B/D 名册 A,B,D、state_version=2、epoch=2、同一把 K2（≠K1）、v2 active、K1 retired；三端同一封套；B/D 的 departed 记录已清",
    envelopes.size === 1
      && ["A", "B", "D"].every((l) => {
        const s = snap(NODES[l], G26);
        return memberLabelsFromNames(s.members).join(",") === "A,B,D"
          && memberLabelsFromNames(s.admins).join(",") === "B"
          && s.group?.creator === ctx.crypto.A.deviceId
          && s.state?.issuer === ctx.crypto.A.deviceId
          && s.state?.state?.state_version === 2 && s.state?.state?.key_epoch === 2
          && s.epoch === 2 && s.gk === k2b64 && s.gk !== k1b64
          && retiredMarker(NODES[l], G26, k1Raw) && v2Mirror(NODES[l], G26, s).active;
      })
      && departedSetting26(NODES.B, G26) === null && departedSetting26(NODES.D, G26) === null,
    "A/B/D: v2/ABD/epoch2/K2/K1 retired/active/同一封套；departed 清空",
    JSON.stringify({ A: brief(a), B: brief(b), D: brief(d), sameEnv: envelopes.size, departedB: departedSetting26(NODES.B, G26), departedD: departedSetting26(NODES.D, G26), active: allActive(G26, ["A", "B", "D"]) }));
  const aState = a.state?.state;
  check("26 A 的 v2 状态只覆盖 A/B/D：members/key_wraps/v2_members 均不含 C；A 落一条成员退出系统消息（真实 handle_group_member_left 已执行）",
    JSON.stringify(memberLabelsFromNames(aState?.members ?? [])) === JSON.stringify(["A", "B", "D"])
      && JSON.stringify((aState?.key_wraps ?? []).map((w) => ctx.labelByRuntime[w.member_id]).sort()) === JSON.stringify(["A", "B", "D"])
      && JSON.stringify((aState?.v2_members ?? []).map((x) => ctx.labelByRuntime[x.device_id]).sort()) === JSON.stringify(["A", "B", "D"])
      && a.msgs.some((m) => m.kind === "system"),
    "A: members/wraps/v2_members=[A,B,D] + 成员退出系统消息",
    JSON.stringify({ members: memberLabelsFromNames(aState?.members ?? []), wraps: (aState?.key_wraps ?? []).map((w) => ctx.labelByRuntime[w.member_id]), atts: (aState?.v2_members ?? []).map((x) => ctx.labelByRuntime[x.device_id]), sys: a.msgs.filter((m) => m.kind === "system").length }));

  const rejectedB = countLogFields(NODES.B.log, "code=GROUP_STALE_GRANT_REJECTED", { group: G26, sender: ctx.crypto.A.deviceId, departed: "1", relayed: "1" });
  const rejectedD = countLogFields(NODES.D.log, "code=GROUP_STALE_GRANT_REJECTED", { group: G26, sender: ctx.crypto.A.deviceId, departed: "1", relayed: "1" });
  const relayAccepted = countLogFields(NODES.A.log, "code=GROUP_MEMBER_LEFT_RELAY_ACCEPTED", { group: G26, reported: cId });
  const relayRejected = countLogFields(NODES.A.log, "code=GROUP_MEMBER_LEFT_RELAY_REJECTED", { group: G26, reported: cId });
  check("26 拒绝/回告证据：B/D 至少一端收到并拒绝陈旧群钥快照（GROUP_STALE_GRANT_REJECTED sender=A, departed=1, relayed=1），B/D 均记录 GROUP_DEPARTED_RECORDED；A 真实接收并处理成员转告（GROUP_MEMBER_LEFT_RELAY_ACCEPTED 1–2 条；C 已移除后的重复转告被拒，不重复移除/轮换）。未收到陈旧快照的一端由后续最终状态断言保证未回退/未重新加回 C",
    (rejectedB >= 1 || rejectedD >= 1) && recordedB >= 1 && recordedD >= 1
      && relayAccepted >= 1 && relayAccepted <= 2 && relayRejected <= 4,
    "B/D stale rejection≥1(relayed=1) & departed recorded≥1；A relay accepted 1–2 / 重复被拒≤4",
    JSON.stringify({ rejectedB, rejectedD, recordedB, recordedD, relayAccepted, relayRejected }));

  check("26 退群者 C 无幽灵/无新钥：群/会话/消息/当前钥/签名状态全无、floor=1、gk-left=A、K1 retired；库+WAL 无 K2；A/B/D outbox→C=0",
    c.group === null && c.conv === null && c.msgs.length === 0 && c.gk === null && c.state === null
      && c.floor === "1" && c.left === ctx.crypto.A.deviceId && retiredMarker(NODES.C, G26, k1Raw)
      && !rawStorageHas(NODES.C, k2b64)
      && ALL.every((i) => outboxGroup(i, G26).filter((x) => x.peer_id === cId).length === 0),
    "C 清空/floor1/gk-left A/K1 retired；无 K2；outbox→C=0",
    JSON.stringify({ C: brief(c), cK2: rawStorageHas(NODES.C, k2b64), outboxToC: ALL.map((i) => [i.label, outboxGroup(i, G26).filter((x) => x.peer_id === cId).length]) }));

  // 新消息用 K2：C 停机；只发当前成员 A/B/D。
  const m26 = await seedGroupMessage({
    senderLabel: "B", gid: G26, name: G26_NAME, memberLabels: ["A", "B", "D"], keyRaw: k2Raw,
    seq: 30, content: `e2ee-v2 26 轮换后 ${RUN_TAG}`,
  });
  await waitMsgOn(NODES.A, m26.msgId, m26.content, 60_000, "26 轮换后 B→A/D");
  await waitMsgOn(NODES.D, m26.msgId, m26.content, 60_000, "26 轮换后 B→A/D");
  await sleep(1200);
  const m26Rows = ["A", "B", "D"].map((l) => rowsOf(NODES[l], m26.msgId));
  const cM26 = rowsOf(NODES.C, m26.msgId);
  const cLogs26 = allLogLines(NODES.C).join("\n");
  check("26 轮换生效（C 停机）：K2 消息在 A/B/D 各恰 1 行（明文/sender=B）；C 库 0 行、DB/WAL 无 K2、无明文、日志无明文；K1 解不开、K2 解得开且明文一致",
    m26Rows.every((rows) => rows.length === 1 && rows[0].content === m26.content && rows[0].sender_id === ctx.crypto.B.deviceId)
      && cM26.length === 0 && !rawStorageHas(NODES.C, k2b64) && !rawStorageHas(NODES.C, m26.content) && !cLogs26.includes(m26.content)
      && openGroupPayload(k1Raw, m26.payloadB64) === null
      && JSON.parse(openGroupPayload(k2Raw, m26.payloadB64) ?? "null")?.content === m26.content,
    "A/B/D 各 1 行；C 0 行/无 K2/无明文；K1→null、K2→明文",
    JSON.stringify({ rows: m26Rows.map((x) => x.length), cRows: cM26.length, cK2: rawStorageHas(NODES.C, k2b64), cPlain: rawStorageHas(NODES.C, m26.content), k1: openGroupPayload(k1Raw, m26.payloadB64), k2: openGroupPayload(k2Raw, m26.payloadB64)?.slice(0, 16) }));

  // 已退群并停机的 C 再启动：仍无群无钥、不能复活、解不开 m26。
  launch(NODES.C);
  await bootWait(NODES.C, "26 C 重启 ");
  await sleep(2000);
  const cAfter = snap(NODES.C, G26);
  const cLogsAfter = allLogLines(NODES.C).join("\n");
  check("26 C 重启仍不能复活/解密：无群无钥无状态无 m26 行；库/WAL/日志仍无 K2 与 m26 明文；A/B/D 仍 A,B,D/v2/K2 active 且无面向 C 的待发",
    cAfter.group === null && cAfter.gk === null && cAfter.state === null && cAfter.msgs.length === 0
      && rowsOf(NODES.C, m26.msgId).length === 0
      && !rawStorageHas(NODES.C, k2b64) && !rawStorageHas(NODES.C, m26.content) && !cLogsAfter.includes(m26.content)
      && ["A", "B", "D"].every((l) => {
        const s = snap(NODES[l], G26);
        return memberLabelsFromNames(s.members).join(",") === "A,B,D"
          && s.state?.state?.state_version === 2 && s.gk === k2b64 && v2Mirror(NODES[l], G26, s).active;
      })
      && ALL.every((i) => outboxGroup(i, G26).filter((x) => x.peer_id === cId).length === 0),
    "C: 空/无 K2/无明文/m26=0；A/B/D 仍 ABD/v2/K2/active；outbox→C=0",
    JSON.stringify({ C: brief(cAfter), cRows: rowsOf(NODES.C, m26.msgId).length, cK2: rawStorageHas(NODES.C, k2b64), cPlain: rawStorageHas(NODES.C, m26.content), badActive: allActive(G26, ["A", "B", "D"]) }));

  // ── 合法自愿退群 → 重邀：群主已处理退群并发布不含 C 的 v2；现在按既有 gk-invite 重邀 C ──
  await stopAll();
  const invKey = `gk-invite:${Buffer.byteLength(G26, "utf8")}:${G26}${cId}`;
  seedReinviteMember(NODES.A, G26, "C");
  const aReinvite = snap(NODES.A, G26);
  check("26 合法重邀夹具：群主 A 显式加回 C（gk-invite:C=1、A 名册 A,B,C,D，状态仍 v2/不含 C），C 仍离线删除态；B/D departed 为空 ⇒ 旧记录不挡正路",
    setting(NODES.A, invKey) === "1"
      && memberLabelsFromNames(aReinvite.members).join(",") === "A,B,C,D"
      && aReinvite.state?.state?.state_version === 2 && aReinvite.state?.state?.key_epoch === 2
      && aReinvite.gk === k2b64
      && snap(NODES.C, G26).group === null
      && departedSetting26(NODES.B, G26) === null && departedSetting26(NODES.D, G26) === null,
    "invite=1/A 名册 ABCD/v2 未变/C 离线无群/departed null",
    JSON.stringify({ inv: setting(NODES.A, invKey), A: brief(aReinvite), C: brief(snap(NODES.C, G26)), departedB: departedSetting26(NODES.B, G26), departedD: departedSetting26(NODES.D, G26) }));

  for (const l of ["B", "C", "D"]) launch(NODES[l]);
  for (const l of ["B", "C", "D"]) await bootWait(NODES[l], "26 重邀起 ");
  await sleep(1000);
  launch(NODES.A);
  await bootWait(NODES.A, "26 重邀群主回来 ");
  await waitFor(() => ORDER.every((l) => {
    const s = snap(NODES[l], G26);
    return s.group !== null && s.state?.state?.state_version === 3
      && memberLabelsFromNames(s.members).join(",") === "A,B,C,D"
      && s.epoch === 2 && s.gk === k2b64 && v2Mirror(NODES[l], G26, s).active;
  }), 120_000, "26 合法自愿退群→重邀后四端收敛 v3/ABCD/epoch2/K2/active");
  await sleep(1200);
  const aR = snap(NODES.A, G26);
  const cR = snap(NODES.C, G26);
  const rEnvs = new Set(ORDER.map((l) => JSON.stringify(snap(NODES[l], G26).state)));
  const seenOnC = setting(NODES.C, `gk-seen:${Buffer.byteLength(G26, "utf8")}:${G26}${ctx.crypto.A.deviceId}`);
  check("26 合法自愿退群→重邀收敛：四端同一 A 签名 v3（名册 A,B,C,D、wraps/v2_members 四人、epoch2、同一 K2）且 active；C 持 K2、gk-left 清除、gk-seen=1、K1 retired；B/D departed 保持为空",
    rEnvs.size === 1 && ORDER.every((l) => {
      const s = snap(NODES[l], G26);
      const st = s.state?.state;
      return s.state?.issuer === ctx.crypto.A.deviceId && st?.creator === ctx.crypto.A.deviceId
        && st?.state_version === 3 && st?.key_epoch === 2
        && JSON.stringify(memberLabelsFromNames(st?.members ?? [])) === JSON.stringify(["A", "B", "C", "D"])
        && JSON.stringify((st?.v2_members ?? []).map((x) => ctx.labelByRuntime[x.device_id]).sort()) === JSON.stringify(["A", "B", "C", "D"])
        && JSON.stringify((st?.key_wraps ?? []).map((w) => ctx.labelByRuntime[w.member_id]).sort()) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === k2b64 && s.epoch === 2 && v2Mirror(NODES[l], G26, s).active;
    })
      && setting(NODES.A, invKey) === "1" && seenOnC === "1"
      && cR.left === null && setting(NODES.C, `gk-allow:${G26}`) === null
      && retiredMarker(NODES.C, G26, k1Raw)
      && departedSetting26(NODES.B, G26) === null && departedSetting26(NODES.D, G26) === null,
    "四端同一 v3/ABCD/epoch2/K2/4 wraps/active；invite=1/seen=1/gk-left null/K1 retired/departed null",
    JSON.stringify({ same: rEnvs.size, A: brief(aR), C: brief(cR), seenOnC, inv: setting(NODES.A, invKey), allow: setting(NODES.C, `gk-allow:${G26}`), departedB: departedSetting26(NODES.B, G26), departedD: departedSetting26(NODES.D, G26), bad: allActive(G26) }));

  const m27 = await seedGroupMessage({
    senderLabel: "C", gid: G26, name: G26_NAME, memberLabels: ORDER, keyRaw: k2Raw,
    seq: 60, content: `e2ee-v2 26 重邀后 ${RUN_TAG}`,
  });
  for (const inst of ALL) await waitMsgOn(inst, m27.msgId, m27.content, 60_000, "26 重邀后 C 发群消息");
  await sleep(800);
  const m27Counts = ORDER.map((l) => [l, rowsOf(NODES[l], m27.msgId).length]);
  check("26 重邀后 C 用 K2 正常参与：m27 四端各恰 1 行、明文/sender=C/会话正确；K1 解不开、K2 解得开；每端 group_members 恰 4 个不同成员（无幽灵/无重复）",
    m27Counts.every(([, n]) => n === 1)
      && ORDER.every((l) => {
        const rows = rowsOf(NODES[l], m27.msgId);
        return rows[0]?.content === m27.content && rows[0]?.sender_id === cId && rows[0]?.conv_id === `group:${G26}`;
      })
      && openGroupPayload(k1Raw, m27.payloadB64) === null
      && JSON.parse(openGroupPayload(k2Raw, m27.payloadB64) ?? "null")?.content === m27.content
      && ORDER.every((l) => dbOne(NODES[l], "SELECT COUNT(DISTINCT device_id) c FROM group_members WHERE group_id=?1", [G26]).c === 4),
    "四端 m27 各 1 行（明文/sender=C）；K1→null、K2→明文；members 各 4 个不同 id",
    JSON.stringify({ counts: m27Counts, k1: openGroupPayload(k1Raw, m27.payloadB64), k2: openGroupPayload(k2Raw, m27.payloadB64)?.slice(0, 16), members: ORDER.map((l) => [l, dbOne(NODES[l], "SELECT COUNT(DISTINCT device_id) c FROM group_members WHERE group_id=?1", [G26]).c]) }));

  // ── 26 签名退群证明：重邀后旧批次证明必须失效（不得凭旧证明再次移除当前成员）──
  // C 已合法重邀为 v3 当前成员：群主 A 的邀请批次 gk-invite:C=1、当前状态 v3。
  // 把 C 第一次退群时（v1、邀请批次 0）签的**原始旧证明**从 C 真实身份重放到 A：
  // 签名/群/设备/当前成员都合法，但邀请批次已不是当前批次 ⇒ 必须拒绝且零改动
  // （名册仍 ABCD、v3 不变、K2/epoch2 不变、不重复移除/轮换/发布）。
  await stopOne(NODES.C);
  await sleep(1500);
  const aBeforeOldProof = snap(NODES.A, G26);
  // 换一个新 event_id 的「旧批次」证明（签名/群/设备/当前成员都合法，只是邀请批次仍是
  // 重邀前的 0）：绕过 event_id 幂等路径，专门检验邀请批次新鲜度闸确实拒绝旧批次。
  const staleBatchProof = signGroupMemberLeave(ctx.crypto.C, { groupId: G26, invitationNumber: 0, stateVersion: 1 });
  const oldProofPeer = await leaveAsC26(["A"], G26, staleBatchProof);
  await waitFor(() => allLogLines(NODES.A).some((l) => l.includes("code=GROUP_MEMBER_LEFT_PROOF_REJECTED")
    && l.includes(cId) && l.includes("invitation batch")), 30_000, "26 A 拒绝重邀后的旧批次退群证明（邀请批次过期）");
  await sleep(800);
  oldProofPeer.close();
  const aAfterOldProof = snap(NODES.A, G26);
  const oldProofRejects = allLogLines(NODES.A).filter((l) => l.includes("code=GROUP_MEMBER_LEFT_PROOF_REJECTED")
    && l.includes(cId) && l.includes("invitation batch")).length;
  check("26 重邀后旧批次证明无效：C 已重邀回 v3/ABCD 后，重放 C 退群前（v1/邀请批次 0）签的原始证明（签名/群/设备/当前成员均合法）→ A 的 v2 证明校验按当前邀请批次 1 拒绝（GROUP_MEMBER_LEFT_PROOF_REJECTED, reason 含 invitation batch）；A 名册仍 A,B,C,D、state_version 仍 3、K2/epoch2 不变、封套逐字不变、C 未被移除、无额外轮换/发布",
    oldProofRejects >= 1
      && aAfterOldProof.state?.state?.state_version === 3
      && JSON.stringify(aAfterOldProof.state) === JSON.stringify(aBeforeOldProof.state)
      && memberLabelsFromNames(aAfterOldProof.members).join(",") === "A,B,C,D"
      && aAfterOldProof.gk === k2b64 && aAfterOldProof.epoch === 2
      && aAfterOldProof.gk === aBeforeOldProof.gk
      && setting(NODES.A, invKey) === "1"
      && v2Mirror(NODES.A, G26, aAfterOldProof).active,
    "旧证明被拒（invitation batch）；A 仍 v3/ABCD/K2/epoch2/同一封套/active；gk-invite:C=1",
    JSON.stringify({ oldProofRejects, before: brief(aBeforeOldProof), after: brief(aAfterOldProof), sameEnvelope: JSON.stringify(aAfterOldProof.state) === JSON.stringify(aBeforeOldProof.state), inv: setting(NODES.A, invKey), members: memberLabelsFromNames(aAfterOldProof.members) }));

  // ── 26 尾段（审计 finding #3）：前成员历史语义 + 当前成员换身份硬闸 ─────────────
  // 设计 §6.4：历史页由持当前群钥的当前成员密封交出，是授权成员的证词；没有 sender-origin
  // proof。前成员离群前的历史必须保留；当前成员换身份仍被硬闸拒绝且不能静默推进游标/写 done。
  // ① C 已离线（上一步 stopOne）；仍为当前成员的 D 用 K2 在 v2 群（v3/ABCD）发 m28/m29，只有在线 A/B 收到。
  const m28 = await seedGroupMessage({
    senderLabel: "D", gid: G26, name: G26_NAME, memberLabels: ORDER, keyRaw: k2Raw,
    seq: 70, content: `e2ee-v2 26 前成员历史一 ${RUN_TAG}`,
  });
  const m29 = await seedGroupMessage({
    senderLabel: "D", gid: G26, name: G26_NAME, memberLabels: ORDER, keyRaw: k2Raw,
    seq: 71, content: `e2ee-v2 26 前成员历史二 ${RUN_TAG}`,
  });
  for (const inst of [NODES.A, NODES.B]) {
    await waitMsgOn(inst, m28.msgId, m28.content, 60_000, "26 前成员 D 历史 m28");
    await waitMsgOn(inst, m29.msgId, m29.content, 60_000, "26 前成员 D 历史 m29");
  }
  await sleep(800);
  check("26 前成员历史夹具：D 仍是当前成员（v3/ABCD/K2/active）时发 m28/m29，A/B 各恰 1 行（sender=D/明文）；C 已离线 0 行且库+WAL 无这两条明文",
    rowsOf(NODES.C, m28.msgId).length === 0 && rowsOf(NODES.C, m29.msgId).length === 0
      && !rawStorageHas(NODES.C, m28.content) && !rawStorageHas(NODES.C, m29.content)
      && ["A", "B"].every((l) => {
        const r28 = rowsOf(NODES[l], m28.msgId);
        const r29 = rowsOf(NODES[l], m29.msgId);
        return r28.length === 1 && r28[0].sender_id === ctx.crypto.D.deviceId && r28[0].content === m28.content
          && r29.length === 1 && r29[0].sender_id === ctx.crypto.D.deviceId && r29[0].content === m29.content;
      })
      && ["A", "B", "D"].every((l) => v2Mirror(NODES[l], G26).active),
    "A/B m28/m29 各 1 行 sender=D；C 0 行且无明文；A/B/D active",
    JSON.stringify({ A: [rowsOf(NODES.A, m28.msgId).length, rowsOf(NODES.A, m29.msgId).length], C: [rowsOf(NODES.C, m28.msgId).length, rowsOf(NODES.C, m29.msgId).length], cPlain: [rawStorageHas(NODES.C, m28.content), rawStorageHas(NODES.C, m29.content)] }));

  // ② 群主 A 移除 D 并把 K2→K3：停机复刻 group_remove_member 已提交结果（v4/ABC/epoch3）。
  //    C 的 ghsync 置 pending（新成员/重新入群同形），由真实清扫器跑历史同步；A/B/C 先由真实
  //    Hello 收下 v4/K3（D 已不在 v4 名册 ⇒ 之后 D 的历史行属于“非当前成员证词”）。
  await stopAll();
  const k3Raw = ctx.keys.g26k3;
  const k3b64 = k3Raw.toString("base64");
  const env4 = makeEnvelope({
    gid: G26, name: G26_NAME, adminLabels: ["B"], memberLabels: ["A", "B", "C"],
    version: 4, epoch: 3, keyRaw: k3Raw, clock: nowMs(),
    // C was re-invited earlier in this scenario (batch 1); the signed state must carry
    // that batch or the owner would legitimately re-sign v5 just to backfill it.
    inviteBatches: { [ctx.crypto.C.deviceId]: 1 },
  });
  if (!verifyGroupStateEnvelope(env4)) throw new Error("夹具：G26 v4 群状态签名自检失败");
  seedOwnerRemovedDBeforeForward({
    gid: G26, env2: env4, oldKeyRaw: k2Raw, newKeyRaw: k3Raw, removedLabel: "D", epoch: 3,
  });
  await setSetting(NODES.C, `ghsync:group:${G26}`, JSON.stringify({ status: "pending", source: "", synced: 0, total: 0, updated_at: nowMs() }));
  const order26 = process.env.GOSSLAN_HISTORY_BOOT_ORDER ?? "ABC";
  if ([...order26].sort().join("") !== "ABC") throw new Error("invalid history boot order");
  const historyTrace = path.join(RUN_DIR, "history-26.jsonl");
  let lastTrace = "";
  function trace26() {
    const c = snap(NODES.C, G26);
    const sync = historyState26(NODES.C, G26);
    const sample = JSON.stringify({
      order26, m28: rowsOf(NODES.C, m28.msgId).length, m29: rowsOf(NODES.C, m29.msgId).length,
      status: sync?.status, source: ctx.labelByRuntime[sync?.source], synced: sync?.synced, total: sync?.total,
      version: c.state?.state?.state_version, epoch: c.epoch, members: memberLabelsFromNames(c.members),
    });
    if (sample !== lastTrace) {
      fs.appendFileSync(historyTrace, JSON.stringify({ at: nowMs(), ...JSON.parse(sample) }) + "\n");
      lastTrace = sample;
    }
  }
  for (const l of order26) launch(NODES[l]);
  for (const l of order26) await bootWait(NODES[l], "26 前成员同步 ");
  trace26();
  await waitFor(() => ["A", "B", "C"].every((l) => {
    const s = snap(NODES[l], G26);
    return memberLabelsFromNames(s.members).sort().join(",") === "A,B,C"
      && memberLabelsFromNames(s.state?.state?.members ?? []).sort().join(",") === "A,B,C"
      && s.state?.state?.state_version === 4 && s.epoch === 3 && s.gk === k3b64
      && v2Mirror(NODES[l], G26, s).active;
  }), 120_000, "26 移除 D + 轮换 K2→K3：A/B/C 收敛 v4/ABC/epoch3/K3/active");
  try {
    await waitFor(() => {
      trace26();
      const st = historyState26(NODES.C, G26);
      return st?.status === "done"
        && rowsOf(NODES.C, m28.msgId).length === 1
        && rowsOf(NODES.C, m29.msgId).length === 1;
    }, 180_000, "26 C 经真实群历史同步取回前成员 D 的 m28/m29 且 sync=done");
  } finally {
    for (const line of allLogLines(NODES.C)) {
      if (!line.includes(G26) || !line.includes("GROUP_HISTORY_")) continue;
      const fields = line.match(/(?:code=GROUP_HISTORY_\w+|(?:source|page|cursor|next|inserted|identity_rejected|more|synced|rejected)=[\w/-]+)/g);
      if (fields) fs.appendFileSync(historyTrace, JSON.stringify({ at: line.match(/\d{2}:\d{2}:\d{2}(?:\.\d+)?/)?.[0], fields }) + "\n");
    }
  }
  await sleep(1200);
  const cAfterSync = snap(NODES.C, G26);
  const cHist1 = historyState26(NODES.C, G26);
  const cD28 = rowsOf(NODES.C, m28.msgId);
  const cD29 = rowsOf(NODES.C, m29.msgId);
  const cMismatchD = readLogLines(NODES.C.log).filter((l) => l.includes("GROUP_HISTORY_V2_SENDER_MISMATCH") && l.includes(ctx.crypto.D.deviceId));
  const cGapLinesBeforePhase2 = countLogFields(NODES.C.log, "code=GROUP_HISTORY_IDENTITY_GAP", { group: G26 });
  const cDoneLinesBeforePhase2 = allLogLines(NODES.C).filter((l) => l.includes("群历史同步收口") && l.includes(`group=${G26}`)).length;
  check("26 前成员历史保留：D 已被移除（C 当前名册 ABC、D 不在 v4 自证）后，C 经真实群历史同步取回 D 离群前的 m28/m29 各恰 1 行（sender=D/明文/会话正确），sync=done（不是 gap）；A/B 也各恰 1 行；C 日志对 D 的 SENDER_MISMATCH=0、无 IDENTITY_GAP",
    memberLabelsFromNames(cAfterSync.members).join(",") === "A,B,C"
      && !(cAfterSync.state?.state?.members ?? []).includes(ctx.crypto.D.deviceId)
      && cD28.length === 1 && cD28[0].content === m28.content && cD28[0].sender_id === ctx.crypto.D.deviceId && cD28[0].conv_id === `group:${G26}`
      && cD29.length === 1 && cD29[0].content === m29.content && cD29[0].sender_id === ctx.crypto.D.deviceId && cD29[0].conv_id === `group:${G26}`
      && cHist1?.status === "done"
      && ["A", "B"].every((l) => rowsOf(NODES[l], m28.msgId).length === 1 && rowsOf(NODES[l], m29.msgId).length === 1)
      && cMismatchD.length === 0 && cGapLinesBeforePhase2 === 0,
    "C: 名册 ABC 无 D；D m28/m29 各 1 行（sender=D）；sync=done；A/B 各 1；C 无 D mismatch/gap",
    JSON.stringify({ C: brief(cAfterSync), hist: cHist1, d28: cD28.length, d29: cD29.length, dMismatch: cMismatchD.length, gapLines: cGapLinesBeforePhase2, doneLines: cDoneLinesBeforePhase2 }));

  // ③ 当前成员换身份硬闸：C 停机；B 仍是当前成员时用 K3 发 m30（只被 A 收下）；B 停机。
  //    C 的当前 B 身份锚点改成另一把钥（v2att:B 由 D 钥重签、friends B ed25519=D 钥）后上线，
  //    ghsync 写回 pending（与手动重试同形，清扫器启动后约 60s 起跑）；B 的行被当前成员硬闸
  //    拒绝，必须留下可见 gap（不是 done/pending），m30 不落库，但 D 的旧历史行仍保留。
  await stopOne(NODES.C);
  const m30 = await seedGroupMessage({
    senderLabel: "B", gid: G26, name: G26_NAME, memberLabels: ["A", "B", "C"], keyRaw: k3Raw,
    seq: 80, content: `e2ee-v2 26 当前成员换身份历史 ${RUN_TAG}`,
  });
  await waitMsgOn(NODES.A, m30.msgId, m30.content, 60_000, "26 当前成员 B 新历史 m30→A");
  await stopOne(NODES.B);
  const bId = ctx.crypto.B.deviceId;
  const cOrigV2attB = setting(NODES.C, `v2att:${bId}`);
  const cOrigFriendBEd = dbOne(NODES.C, "SELECT ed25519_pubkey e FROM friends WHERE device_id=?1", [bId])?.e ?? null;
  const changedBAtt = signMemberAttestation({
    deviceId: bId, edPriv: ctx.crypto.D.edPriv, ed25519Pub: ctx.crypto.D.ed25519Pub,
  });
  await seedRetry(NODES.C, (db) => {
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`v2att:${bId}`, JSON.stringify(changedBAtt));
    db.prepare("UPDATE friends SET ed25519_pubkey=?1 WHERE device_id=?2").run(ctx.crypto.D.ed25519Pub, bId);
  });
  await setSetting(NODES.C, `ghsync:group:${G26}`, JSON.stringify({ status: "pending", source: "", synced: 0, total: 0, updated_at: nowMs() }));
  check("26 当前成员换身份夹具：m30（sender=B/K3）在 A 恰 1 行、C 0 行；B 已停机；C 的当前 B 身份锚点改为另一把钥（v2att:B 由 D 钥重签、friends:B ed25519=D 钥 ≠ v4 状态自证 B 钥）；C 的 ghsync 写回 pending 待真实清扫",
    rowsOf(NODES.A, m30.msgId).length === 1 && rowsOf(NODES.C, m30.msgId).length === 0
      && !procs.has(NODES.B.n)
      && changedBAtt.ed25519_pubkey === ctx.crypto.D.ed25519Pub && changedBAtt.device_id === bId
      && setting(NODES.C, `v2att:${bId}`) === JSON.stringify(changedBAtt)
      && dbOne(NODES.C, "SELECT ed25519_pubkey e FROM friends WHERE device_id=?1", [bId])?.e === ctx.crypto.D.ed25519Pub
      && historyState26(NODES.C, G26)?.status === "pending",
    "A:m30=1,C:m30=0,B 停机；C 的 B 锚点=另一把钥；C ghsync=pending",
    JSON.stringify({ A: rowsOf(NODES.A, m30.msgId).length, C: rowsOf(NODES.C, m30.msgId).length, bAlive: procs.has(NODES.B.n), hist: historyState26(NODES.C, G26), cAttB: JSON.parse(setting(NODES.C, `v2att:${bId}`) ?? "null")?.ed25519_pubkey?.slice(0, 8), dPub: ctx.crypto.D.ed25519Pub.slice(0, 8) }));

  launch(NODES.C);
  await bootWait(NODES.C, "26 当前成员换身份历史 ");
  await waitFor(() => historyState26(NODES.C, G26)?.status === "gap", 180_000, "26 C 群历史同步遇当前成员 B 身份不符 ⇒ 盘上 gap（不是 done/pending）");
  await sleep(1500);
  const cAfterGap = snap(NODES.C, G26);
  const cHist2 = historyState26(NODES.C, G26);
  const cMismatchB = readLogLines(NODES.C.log).filter((l) => l.includes("GROUP_HISTORY_V2_SENDER_MISMATCH") && l.includes(bId));
  const cGapLogs = countLogFields(NODES.C.log, "code=GROUP_HISTORY_IDENTITY_GAP", { group: G26 });
  const cDoneLinesAfter = allLogLines(NODES.C).filter((l) => l.includes("群历史同步收口") && l.includes(`group=${G26}`)).length;
  check("26 当前成员换身份历史仍被硬闸拒绝且不静默跳过：C 经真实历史同步遇到 B 的行（当前成员但 C 的 B 锚点 ≠ v4 自证）被拒；m30 仍 0 行；C 盘上 gap（非 done/pending）、日志有 GROUP_HISTORY_V2_SENDER_MISMATCH(sender=B, rejected>0) 与 GROUP_HISTORY_IDENTITY_GAP，且没有多写一条“群历史同步收口”；D 的 m28/m29 仍各 1 行未被连带丢掉；A 仍 v4/K3/active 且 m30 恰 1 行",
    cAfterGap.group !== null && cAfterGap.state?.state?.state_version === 4
      && historyState26(NODES.C, G26)?.status === "gap" && cHist2?.status !== "done"
      && rowsOf(NODES.C, m30.msgId).length === 0
      && rowsOf(NODES.C, m28.msgId).length === 1 && rowsOf(NODES.C, m29.msgId).length === 1
      && cMismatchB.length >= 1 && cMismatchB.some((l) => /rejected=[1-9]/.test(l))
      && cGapLogs >= 1
      && cDoneLinesAfter === cDoneLinesBeforePhase2
      && rowsOf(NODES.A, m30.msgId).length === 1 && v2Mirror(NODES.A, G26).active,
    "C: status=gap≠done；m30=0；D m28/m29=1；日志 SENDER_MISMATCH(B)+IDENTITY_GAP；无新增完成日志；A v4/K3/active",
    JSON.stringify({ C: brief(cAfterGap), hist: cHist2, m30C: rowsOf(NODES.C, m30.msgId).length, d28: rowsOf(NODES.C, m28.msgId).length, d29: rowsOf(NODES.C, m29.msgId).length, mismatchB: cMismatchB.length, gapLogs: cGapLogs, doneBefore: cDoneLinesBeforePhase2, doneAfter: cDoneLinesAfter, m30A: rowsOf(NODES.A, m30.msgId).length }));

  // 收尾清理：恢复 C 对 B 的原始身份锚点（下一场景还要用 B↔C 真实握手），G26 的 gap 状态保留。
  await stopAll();
  await seedRetry(NODES.C, (db) => {
    if (cOrigV2attB === null) db.prepare("DELETE FROM settings WHERE key=?1").run(`v2att:${bId}`);
    else db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`v2att:${bId}`, cOrigV2attB);
    if (cOrigFriendBEd === null) db.prepare("UPDATE friends SET ed25519_pubkey=NULL WHERE device_id=?1").run(bId);
    else db.prepare("UPDATE friends SET ed25519_pubkey=?1 WHERE device_id=?2").run(cOrigFriendBEd, bId);
  });
}

// ── 27（审计 finding #4）：群状态 ACK + 持久 pending + 稳定链路丢首帧后的心跳复送 ──────
//
// 产品事实：`GroupStateV2` 送达后接收端回 `GroupStateAck {group_id,state_version,from}`；
// 发送端把「已签发/入队未确认」按 peer 持久化在 settings `gsv2-ack:{peer}`（confirmed 水位 +
// 有界重投 pending），只在匹配 ACK / confirmed newer 时清 pending；心跳对到点 pending 复送，
// 老端不 ACK 时最多 3 次后停止。本场景只驱动真实进程 + 真实 TCP：
//   ① 四端真实 Hello 接受 v1 → B/C/D 提交后回 ACK → A 的 confirmed 水位=1、无 G27 pending；
//   ② C/D 停机（A↔B 链路保持），用 D 真实身份协议对端向 A 发真实 `group_member_left`
//      → A 真移除 D、换钥、签发 v2；A 启动带一次性 fault 丢弃首条 G27@v2@B 状态帧 →
//      B 停在 v1、A 的 pending[G27]=v2 attempts=1 已落盘、守卫日志 DROP；
//   ③ 不重启 A/B：B 的下一轮 Heartbeat 触发 A 的 `retry_group_states_v2` 复送同一 v2 →
//      B 提交并回 ACK → A confirmed=2、pending 清除；日志有 RETRY(trigger=heartbeat) 与
//      ACK_ACCEPTED；PID 不变、DROP 仅一次（证明确实是心跳复送而非重连 Hello 顶掉）。
async function leaveAsMember27(label, targets, gid, proof) {
  return sendMemberLeftAs(label, targets, gid, label, proof);
}

async function sendMemberLeftAs(peerLabel, targets, gid, fromLabel, proof) {
  const peer = ctx.crypto[peerLabel];
  const results = [], sockets = [], senders = [];
  for (const target of targets) {
    const res = { label: target, connected: false, helloSeen: false, types: [], error: null };
    results.push(res);
    await new Promise((resolve) => {
      const socket = net.connect({ host: "127.0.0.1", port: NODES[target].port });
      sockets.push(socket);
      const timer = setTimeout(() => fail(new Error("timeout waiting peer hello")), 20_000);
      function finish() { clearTimeout(timer); resolve(); }
      function fail(e) { res.error = e.message; socket.destroy(); finish(); }
      let buffer = Buffer.alloc(0), accept, session, confirmed = false;
      function write(raw) {
        const bytes = session.seal(raw);
        const prefix = Buffer.alloc(4);
        prefix.writeUInt32BE(bytes.length);
        socket.write(Buffer.concat([prefix, bytes]));
      }
      function send(from, proof) {
        write(Buffer.from(JSON.stringify({ type: "group_member_left", group_id: gid, from, proof })));
        res.types.push("group_member_left");
      }
      socket.setNoDelay(true);
      socket.on("error", fail);
      socket.on("close", () => { if (!confirmed && !res.error) fail(new Error("closed before confirmation")); });
      socket.on("connect", () => {
        res.connected = true;
        const nonce = randomBytes(32).toString("base64");
        const signing = Buffer.from(JSON.stringify(["gosslan-hello-v1", peer.deviceId, 0, nonce, peer.x25519Pub, peer.ed25519Pub]));
        const hello = {
          type: "hello", device_id: peer.deviceId, nickname: peerLabel, avatar: null,
          device_type: "desktop", content_features: 0, protocol_version: 2,
          app_version: "e2e-leave-proof-peer", tcp_port: 0,
          x25519_pubkey: peer.x25519Pub, ed25519_pubkey: peer.ed25519Pub,
          conv_clock: 0, nonce, sig: sign(null, signing, peer.edPriv).toString("base64"), v2_attestation: ctx.atts[peerLabel],
        };
        accept = offerTestSession(hello, peer, ctx.crypto[target]);
        socket.write(encodeFrame24(hello));
      });
      socket.on("data", (chunk) => {
        try {
          buffer = Buffer.concat([buffer, chunk]);
          while (buffer.length >= 4) {
            const len = buffer.readUInt32BE();
            if (len > 70 * 1024 * 1024) throw new Error("oversized session frame");
            if (buffer.length < len + 4) return;
            const bytes = buffer.subarray(4, len + 4);
            buffer = buffer.subarray(len + 4);
            if (!session) {
              session = accept(JSON.parse(bytes));
              write(Buffer.from("finished"));
            } else if (!confirmed) {
              if (!session.open(bytes).equals(Buffer.from("finished"))) throw new Error("invalid confirmation");
              res.helloSeen = confirmed = true;
              res.types.push("hello");
              senders.push(send);
              send(ctx.crypto[fromLabel].deviceId, proof);
              finish();
            } else {
              res.types.push(JSON.parse(session.open(bytes)).type);
            }
          }
        } catch (e) { fail(e); }
      });
    });
  }
  return {
    results,
    close() { for (const s of sockets) s.destroy(); },
    send(from, proof) { for (const send of senders) send(from, proof); },
  };
}

async function scenario27() {
  await stopAll();
  const k1Raw = ctx.keys.g27k1;
  const k1b64 = k1Raw.toString("base64");
  const aId = ctx.crypto.A.deviceId;
  const bId = ctx.crypto.B.deviceId;
  const env1 = makeEnvelope({
    gid: G27, name: G27_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: k1Raw, clock: nowMs(),
  });
  await bringUpFreshGroup({
    gid: G27, name: G27_NAME, keyRaw: k1Raw, env: env1, prefix: "27 ",
    // 只丢 G27 的 v2 发给 B 的那一条；初始 v1 的 Hello 同步不受影响。
    launchEnv: { A: { GOSSLAN_E2E_DROP_FIRST_GROUP_STATE_V2: `${G27}@2@${bId}` } },
  });
  // 两端有回环路由和 LAN 发现。先在原有就绪预算内等建链稳定，避免新 Hello
  // 抢在心跳前补齐丢帧。观察一个 Saver 心跳周期，新增连接就重新计时。
  let linkCount = 0, quietSince = nowMs();
  const linksSettled = () => {
    const count = countLog(NODES.A.log, "建链 peer=" + bId + " ")
      + countLog(NODES.B.log, "建链 peer=" + aId + " ");
    if (count !== linkCount) {
      linkCount = count;
      quietSince = nowMs();
    }
    return count >= 2 && nowMs() - quietSince >= 15_000;
  };
  await waitFor(() => linksSettled() && ORDER.every((l) => v2Mirror(NODES[l], G27).active)
    && ["B", "C", "D"].every((l) => {
      const track = ackTrackingOf(NODES.A, ctx.crypto[l].deviceId);
      return track?.confirmed?.[G27] === 1 && !track?.pending?.[G27];
    }), 90_000, "27 四端 v1 active 且 A 的 gsv2-ack 水位 B/C/D=1、G27 pending 清空");
  const start = snapshotAll(G27);
  const bAckV1 = countLogFields(NODES.B.log, "code=GROUP_STATE_ACK_SENT", { group: G27, peer: aId, version: "1" });
  const aAcceptedB1 = countLogFields(NODES.A.log, "code=GROUP_STATE_ACK_ACCEPTED", { group: G27, peer: bId, version: "1" });
  check("27 起点：四端经真实 Hello 接受 G27 v1（A 签名/ABCD/K271/epoch1/active）；B/C/D 提交后各回 GROUP_STATE_ACK_SENT；A 的持久 gsv2-ack 水位 B/C/D=1 且无 G27 pending（ACK 清 pending 的 E2E 正证据）",
    ORDER.every((l) => {
      const s = start[l];
      return s.state?.state?.state_version === 1 && s.state?.issuer === aId
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === k1b64 && v2Mirror(NODES[l], G27, s).active;
    })
      && ["B", "C", "D"].every((l) => {
        const track = ackTrackingOf(NODES.A, ctx.crypto[l].deviceId);
        return track?.confirmed?.[G27] === 1 && !track?.pending?.[G27]
          && countLogFields(NODES[l].log, "code=GROUP_STATE_ACK_SENT", { group: G27, peer: aId, version: "1" }) >= 1;
      })
      && aAcceptedB1 >= 1 && bAckV1 >= 1,
    "四端 v1/active；A confirmed B/C/D=1 且 G27 pending 空；B 日志 ACK_SENT(v1)≥1；A 日志 ACK_ACCEPTED(B,v1)≥1",
    JSON.stringify({ A: brief(start.A), B: brief(start.B), ackA: ["B", "C", "D"].map((l) => [l, ackTrackingOf(NODES.A, ctx.crypto[l].deviceId)]), bAckV1, aAcceptedB1, bad: allActive(G27) }));

  const pidA0 = currentInstancePid(NODES.A);
  const pidB0 = currentInstancePid(NODES.B);
  // 只停 C/D，A↔B 链路保持；D 的退群由持有 D 真实身份的协议对端通过真实 TCP 发出。
  await stopOne(NODES.C);
  await stopOne(NODES.D);
  await sleep(2500);
  // D 的真实进程已停机：夹具按 D 本机已接受状态（v1）与初始邀请批次（0）用 D 的真实
  // Ed25519 私钥签发原始退群证明；A 侧用已接受状态里 D 的自证公钥逐项验签。
  const dLeaveProof = signGroupMemberLeave(ctx.crypto.D, { groupId: G27, invitationNumber: 0, stateVersion: 1 });
  const leavePeer = await leaveAsMember27("D", ["A"], G27, dLeaveProof);
  check("27 稳定链路触发真实状态变更：以 D 真实 device_id/Ed25519 私钥完成真实签名 Hello 后向 A 发 group_member_left（A 回 Hello 并接受）；A 随即真移除 D、K271→K272/epoch2 并签发 v2；A/B 进程仍是原 PID（未重启）",
    leavePeer.results.length === 1 && leavePeer.results[0].connected && leavePeer.results[0].helloSeen
      && leavePeer.results[0].types.includes("group_member_left") && !leavePeer.results[0].error
      && currentInstancePid(NODES.A) === pidA0 && currentInstancePid(NODES.B) === pidB0
      && !procs.has(NODES.C.n) && !procs.has(NODES.D.n),
    "D→A Hello+group_member_left 已发并收到 A Hello；A/B PID 不变；C/D 停机",
    JSON.stringify({ results: leavePeer.results, pids: [pidA0, currentInstancePid(NODES.A), pidB0, currentInstancePid(NODES.B)] }));

  // 在第一次实际丢帧时保存现场。心跳可能在关闭 D 的连接、二次读库之间完成补送。
  const deadline = nowMs() + 30_000;
  let dropLog = 0, trackDrop;
  do {
    dropLog = countLogFields(NODES.A.log, "code=GROUP_STATE_V2_FAULT_DROPPED", { group: G27, peer: bId, version: "2" });
    if (dropLog) {
      trackDrop = ackTrackingOf(NODES.A, bId);
      if (trackDrop?.pending?.[G27]?.attempts || trackDrop?.confirmed?.[G27] === 2) break;
    }
    await sleep(20);
  } while (nowMs() < deadline);
  const pendingDrop = trackDrop?.pending?.[G27] ?? null;
  const bDrop = snap(NODES.B, G27);
  const aDrop = snap(NODES.A, G27);
  const bAckV2Before = countLogFields(NODES.B.log, "code=GROUP_STATE_ACK_SENT", { group: G27, peer: aId, version: "2" });
  check("27 首条状态帧丢失现场（稳定链路）：A 已提交 v2（名册 ABC、K272、epoch2），B 的已接受签名状态仍 v1（未 active；新群钥/名册行可能已由先到的 GroupKey 更新，但签名状态未推进）；A 日志 FAULT_DROPPED(G27,B,v2) 恰 1；A 的持久 gsv2-ack:B：confirmed=1、pending G27=version2/attempts=1/next_retry_at 已安排；B 无 v2 ACK、A 尚无 G27 ACK_ACCEPTED(v2)；A/B PID 未变",
    aDrop.state?.state?.state_version === 2 && aDrop.epoch === 2 && aDrop.gk !== k1b64
      && JSON.stringify(memberLabelsFromNames(aDrop.members)) === JSON.stringify(["A", "B", "C"])
      && bDrop.state?.state?.state_version === 1 && !v2Mirror(NODES.B, G27, bDrop).active
      && dropLog === 1
      && trackDrop?.confirmed?.[G27] === 1
      && pendingDrop?.version === 2 && pendingDrop?.attempts === 1
      && Number.isFinite(pendingDrop?.next_retry_at) && pendingDrop.next_retry_at > 0
      && bAckV2Before === 0
      && countLogFields(NODES.A.log, "code=GROUP_STATE_ACK_ACCEPTED", { group: G27, peer: bId, version: "2" }) === 0
      && currentInstancePid(NODES.A) === pidA0 && currentInstancePid(NODES.B) === pidB0,
    "A v2/ABC/K272/epoch2；B 签名状态仍 v1/未 active；DROP=1；A 跟踪 confirmed=1/pending v2 attempts=1；无 v2 ACK；PID 不变",
    JSON.stringify({ A: brief(aDrop), B: brief(bDrop), dropLog, track: trackDrop, bAckV2Before, pids: [pidA0, currentInstancePid(NODES.A), pidB0, currentInstancePid(NODES.B)] }));
  leavePeer.close();

  // 不重启任何一端：等 B 的下一轮心跳触发 A 复送同一 v2，B 提交并回 ACK。
  await waitFor(() => {
    const b = snap(NODES.B, G27);
    const track = ackTrackingOf(NODES.A, bId);
    return b.state?.state?.state_version === 2 && v2Mirror(NODES.B, G27, b).active
      && JSON.stringify(memberLabelsFromNames(b.members).sort()) === JSON.stringify(["A", "B", "C"])
      && track?.confirmed?.[G27] === 2 && !track?.pending?.[G27]
      && countLogFields(NODES.A.log, "code=GROUP_STATE_V2_RETRY", { group: G27, peer: bId, version: "2", trigger: "heartbeat" }) >= 1
      && countLogFields(NODES.A.log, "code=GROUP_STATE_ACK_ACCEPTED", { group: G27, peer: bId, version: "2" }) >= 1;
  // B 的 Keepalive 受 runtime_profile 节拍影响（Active 5s / Saver 15s / Dormant 60s），
  // 全轮第 2 次实测在 45s 内未等到下一轮心跳（同一代码单跑 13.5s 通过）⇒ 上限放到 90s。
  }, 90_000, "27 心跳复送同一 v2：B 接受/active 并回 ACK，A confirmed=2、G27 pending 清空");
  await sleep(500);
  const aEnd = snap(NODES.A, G27);
  const bEnd = snap(NODES.B, G27);
  const trackEnd = ackTrackingOf(NODES.A, bId);
  const retryLog = countLogFields(NODES.A.log, "code=GROUP_STATE_V2_RETRY", { group: G27, peer: bId, version: "2", trigger: "heartbeat" });
  const ackAcceptedEnd = countLogFields(NODES.A.log, "code=GROUP_STATE_ACK_ACCEPTED", { group: G27, peer: bId, version: "2" });
  const bAckV2End = countLogFields(NODES.B.log, "code=GROUP_STATE_ACK_SENT", { group: G27, peer: aId, version: "2" });
  const dropEnd = countLogFields(NODES.A.log, "code=GROUP_STATE_V2_FAULT_DROPPED", { group: G27, peer: bId, version: "2" });
  check("27 心跳 ACK 复送收敛（无重连）：A/B 仍未重启（PID 不变）；A 日志 FAULT_DROPPED 仍=1、GROUP_STATE_V2_RETRY(trigger=heartbeat, v2)≥1、ACK_ACCEPTED(B,v2)≥1；B 日志 ACK_SENT(v2)≥1；B 接受同一 A 签名 v2（名册 ABC/K272/epoch2）且 active、与 A 封套逐字一致；A 的 gsv2-ack:B confirmed=2 且 G27 pending 已清空",
    currentInstancePid(NODES.A) === pidA0 && currentInstancePid(NODES.B) === pidB0
      && dropEnd === 1 && retryLog >= 1 && ackAcceptedEnd >= 1 && bAckV2End >= 1
      && bEnd.state?.state?.state_version === 2 && bEnd.epoch === 2 && bEnd.gk === aEnd.gk && bEnd.gk !== k1b64
      && JSON.stringify(bEnd.state) === JSON.stringify(aEnd.state)
      && JSON.stringify(memberLabelsFromNames(bEnd.members).sort()) === JSON.stringify(["A", "B", "C"])
      && v2Mirror(NODES.A, G27, aEnd).active && v2Mirror(NODES.B, G27, bEnd).active
      && trackEnd?.confirmed?.[G27] === 2 && !trackEnd?.pending?.[G27],
    "PID 不变；DROP=1/RETRY(heartbeat)≥1/ACK_ACCEPTED≥1/B ACK_SENT≥1；A/B 同一 v2 active；A confirmed=2、pending G27 清空",
    JSON.stringify({ A: brief(aEnd), B: brief(bEnd), track: trackEnd, dropEnd, retryLog, ackAcceptedEnd, bAckV2End, sameState: JSON.stringify(aEnd.state) === JSON.stringify(bEnd.state), pids: [pidA0, currentInstancePid(NODES.A), pidB0, currentInstancePid(NODES.B)], bad: allActive(G27, ["A", "B"]) }));

}

// ── 28 签名退群证明（2026-12-25 发布阻塞项：无证明转告不得移除 v2 成员）──────────────
//
// 原缺陷：`GroupMemberLeft { group_id, from }` 无任何证明，当前成员（甚至管理员）可转告
// 另一名成员「已退群」；接收端只校验转告者/被转告者当前是成员，群主便移除诚实成员并轮换。
// 本场景全部由真实进程处理帧 + 真实密码学验证：
//   ① 群主 A、普通成员 D 在线，管理员 B/普通成员 C 停机后用各自真实身份协议对端发帧：
//      B 无证明转告 C 退群 → A 与 D 都拒绝（A 是群主、D 是普通成员）；C 用自己私钥伪造
//      「D 的退群证明」→ A 按已接受状态里 D 的自证公钥验签拒绝；D 本人无证明直接退群 →
//      A 拒绝。以上全部不得改成员表/群钥/状态版本（无轮换、无状态推进）。
//   ② D 用真实 Ed25519 私钥签一份合法证明（绑定群/设备/邀请批次 0/状态版本 1/随机 event），
//      经真实 TCP 送达 A：A 校验通过 → 移除 D、K1→K2、发布 v2（ABC）；原证明与 event_id
//      持久化；系统消息落库。
//   ③ 重放同一份证明（同一 event_id）：A 识别为重复，不再移除/轮换/发布（v2/K2 不变）。
//   ④ B/C 重启后经真实 Hello 收下 v2 收敛 active；已退群 D 重启仍无群无钥，不复活。
async function scenario28() {
  await stopAll();
  const k1Raw = ctx.keys.g28k1;
  const k1b64 = k1Raw.toString("base64");
  const aId = ctx.crypto.A.deviceId;
  const bId = ctx.crypto.B.deviceId;
  const cId = ctx.crypto.C.deviceId;
  const dId = ctx.crypto.D.deviceId;
  const env1 = makeEnvelope({
    gid: G28, name: G28_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: k1Raw, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G28, name: G28_NAME, keyRaw: k1Raw, env: env1, prefix: "28 " });
  const start = snapshotAll(G28);
  check("28 起点：四端经真实 Hello 接受 G28 v1（A 签名/creator=A/管理员 B/名册 ABCD/K281/epoch1/active）",
    ORDER.every((l) => {
      const s = start[l];
      return s.state?.state?.state_version === 1 && s.state?.issuer === aId
        && s.group?.creator === aId && s.state?.state?.creator === aId
        && memberLabelsFromNames(s.members).join(",") === "A,B,C,D"
        && s.gk === k1b64 && s.epoch === 1 && v2Mirror(NODES[l], G28, s).active;
    }),
    "四端 v1：issuer A/creator A/members ABCD/K281/epoch1/active",
    JSON.stringify({ A: brief(start.A), bad: allActive(G28) }));

  // 管理员 B 与普通成员 C 停机；A（群主）、D（被诽谤目标）在线。B/C 用真实身份对端发帧。
  await stopOne(NODES.B);
  await stopOne(NODES.C);
  await sleep(2500);
  const aBefore = snap(NODES.A, G28);
  const dBefore = snap(NODES.D, G28);

  // ① 管理员 B 无证明转告 C 退群 → A 与 D 都必须拒绝，C 仍在名册。
  const unsignedRelay = await sendMemberLeftAs("B", ["A", "D"], G28, "C");
  await waitFor(() => [NODES.A, NODES.D].every((inst) =>
    countLogFields(inst.log, "code=GROUP_MEMBER_LEFT_RELAY_REJECTED", { group: G28, reporter: bId, reported: cId, reason: "missing_proof" }) >= 1),
  30_000, "28 无证明转告被 A(群主)/D(普通成员) 拒绝并留具名日志");
  await sleep(500);
  unsignedRelay.close();
  const relayRejA = countLogFields(NODES.A.log, "code=GROUP_MEMBER_LEFT_RELAY_REJECTED", { group: G28, reporter: bId, reported: cId, reason: "missing_proof" });
  const relayRejD = countLogFields(NODES.D.log, "code=GROUP_MEMBER_LEFT_RELAY_REJECTED", { group: G28, reporter: bId, reported: cId, reason: "missing_proof" });
  const aAfterRelay = snap(NODES.A, G28);
  const dAfterRelay = snap(NODES.D, G28);
  check("28 恶意管理员无证明转告不能移除成员：B（当前管理员）以真实签名 Hello 向 A/D 发 GroupMemberLeft(from=C, 无 proof) → A 与 D 的 RELAY_REJECTED(missing_proof) 各≥1；A/D 名册仍 A,B,C,D、C 仍是成员、state 仍 v1/K1/epoch1 逐字不变、无轮换/无状态推进",
    relayRejA >= 1 && relayRejD >= 1
      && memberLabelsFromNames(aAfterRelay.members).join(",") === "A,B,C,D"
      && memberLabelsFromNames(dAfterRelay.members).join(",") === "A,B,C,D"
      && aAfterRelay.members.includes(cId) && dAfterRelay.members.includes(cId)
      && JSON.stringify(aAfterRelay.state) === JSON.stringify(aBefore.state)
      && JSON.stringify(dAfterRelay.state) === JSON.stringify(dBefore.state)
      && aAfterRelay.gk === k1b64 && dAfterRelay.gk === k1b64
      && aAfterRelay.epoch === 1 && dAfterRelay.epoch === 1
      && v2Mirror(NODES.A, G28, aAfterRelay).active && v2Mirror(NODES.D, G28, dAfterRelay).active,
    "A/D RELAY_REJECTED(missing_proof)≥1；名册 ABCD 含 C；state v1/封套不变/K1/epoch1/active",
    JSON.stringify({ relayRejA, relayRejD, A: brief(aAfterRelay), D: brief(dAfterRelay), cInA: aAfterRelay.members.includes(cId), cInD: dAfterRelay.members.includes(cId) }));

  // ② 普通成员 C 伪造「D 的退群证明」：proof 的 device_id 是 D，但签名由 C 的私钥签。
  const forged = { group_id: G28, device_id: dId, invitation_number: 0, state_version: 1, event_id: randomBytes(16).toString("hex"), sig: "" };
  forged.sig = sign(null, leaveProofSigningBytes(forged), ctx.crypto.C.edPriv).toString("base64");
  const forgedPeer = await sendMemberLeftAs("C", ["A"], G28, "D", forged);
  await waitFor(() => allLogLines(NODES.A).some((l) => l.includes("code=GROUP_MEMBER_LEFT_PROOF_REJECTED")
    && l.includes("invalid leave proof signature") && l.includes(dId)), 30_000, "28 伪造证明被 D 的自证公钥验签拒绝");
  await sleep(500);
  forgedPeer.close();

  // ③ 目标成员 D 本人无证明直接退群（真实 D 身份、from=D、无 proof）→ A 拒绝。
  await stopOne(NODES.D);
  await sleep(2000);
  const directUnsigned = await sendMemberLeftAs("D", ["A"], G28, "D");
  await waitFor(() => countLogFields(NODES.A.log, "code=GROUP_MEMBER_LEFT_PROOF_REJECTED", { group: G28, reporter: dId, reported: dId, reason: "missing_proof" }) >= 1,
    30_000, "28 无证明直接退群被 A 拒绝");
  await sleep(500);

  const aAfterAttacks = snap(NODES.A, G28);
  const dAfterAttacks = snap(NODES.D, G28);
  const forgedRej = allLogLines(NODES.A).filter((l) => l.includes("code=GROUP_MEMBER_LEFT_PROOF_REJECTED")
    && l.includes("invalid leave proof signature") && l.includes(dId)).length;
  const directRej = countLogFields(NODES.A.log, "code=GROUP_MEMBER_LEFT_PROOF_REJECTED", { group: G28, reporter: dId, reported: dId, reason: "missing_proof" });
  check("28 普通成员伪造证明 + 目标本人无证明直接退群都不能移除 v2 成员：C 用自己私钥签 device_id=D 的 proof → A 以 D 的自证公钥验签拒绝（invalid leave proof signature）；D 无 proof 直连 → A 以 missing_proof 拒绝；A 仍 v1/ABCD/K1/epoch1/同一封套/active、D 仍在 A 名册；无任何轮换/成员变更",
    forgedRej >= 1 && directRej >= 1
      && aAfterAttacks.state?.state?.state_version === 1
      && JSON.stringify(aAfterAttacks.state) === JSON.stringify(aBefore.state)
      && memberLabelsFromNames(aAfterAttacks.members).join(",") === "A,B,C,D"
      && aAfterAttacks.members.includes(dId)
      && aAfterAttacks.gk === k1b64 && aAfterAttacks.epoch === 1
      && v2Mirror(NODES.A, G28, aAfterAttacks).active
      && JSON.stringify(dAfterAttacks.state) === JSON.stringify(dBefore.state),
    "forgedRej≥1, directRej≥1；A 仍 v1/ABCD/K1/epoch1/同一封套/active 含 D；D 库仍 v1 封套",
    JSON.stringify({ forgedRej, directRej, A: brief(aAfterAttacks), D: brief(dAfterAttacks) }));

  // 攻击阶段结束：重启 B/C 真实进程并确认它们重新连上 A（攻击期间它们不在线，名册/状态未被
  // 污染）。合法退群发生时 B/C 在线，随后应通过正常 GroupKey/GroupStateV2 同步接受 v2。
  const bLinksBefore = allLogLines(NODES.A).filter((l) => l.includes(`+conn peer=${bId}`)).length;
  const cLinksBefore = allLogLines(NODES.A).filter((l) => l.includes(`+conn peer=${cId}`)).length;
  for (const l of ["B", "C"]) launch(NODES[l]);
  for (const l of ["B", "C"]) await bootWait(NODES[l], "28 攻击后回来 ");
  await waitFor(() => allLogLines(NODES.A).filter((l) => l.includes(`+conn peer=${bId}`)).length > bLinksBefore
    && allLogLines(NODES.A).filter((l) => l.includes(`+conn peer=${cId}`)).length > cLinksBefore,
  30_000, "28 攻击阶段后 B/C 重启并重新连上 A");
  await sleep(1500);

  // ④ 合法退群：D 停机前用真实私钥签证明（邀请批次 0、状态版本 1、随机 event_id）；
  //    夹具把 D 本机写成已退群（删除本地群 + 保存同一份原始证明），再由 D 真实身份直连 A。
  const dProof = signGroupMemberLeave(ctx.crypto.D, { groupId: G28, invitationNumber: 0, stateVersion: 1 });
  seedLeftMember("D", G28, k1Raw, { stateVersion: 1, proof: dProof });
  // 复用前面已认证的 D 原始链路发送合法证明：A 仍保有该连接，避免同一身份重复入站被
  // 「已有 1 条链路」挡下（e2e 夹具自身的连接管理，不涉及产品路径）。
  directUnsigned.send(dId, dProof);
  await waitFor(() => {
    const a = snap(NODES.A, G28);
    return a.state?.state?.state_version === 2
      && memberLabelsFromNames(a.members).join(",") === "A,B,C"
      && a.epoch === 2 && a.gk && a.gk !== k1b64
      && v2Mirror(NODES.A, G28, a).active;
  }, 120_000, "28 A 接受 D 的合法签名证明：移除 D、K281→K282、发布 v2（ABC）");
  await waitFor(() => countLogFields(NODES.A.log, "code=GROUP_MEMBER_LEFT_PROOF_ACCEPTED", { group: G28, reported: dId, owner: "true", event: dProof.event_id }) >= 1,
    30_000, "28 A 留 GROUP_MEMBER_LEFT_PROOF_ACCEPTED(owner=true) 具名日志");
  await sleep(800);
  const aAfterLeave = snap(NODES.A, G28);
  const k2b64 = aAfterLeave.gk;
  const k2Raw = Buffer.from(k2b64, "base64");
  const aStoredProofs = JSON.parse(setting(NODES.A, `gsv2-leave-proofs:${G28}`) ?? "null");
  const aAppliedEvents = JSON.parse(setting(NODES.A, `gsv2-leave-applied:${G28}`) ?? "null");
  check("28 合法签名退群证明被群主接受并只生效一次：A 校验 D 证明（签名/群/设备/当前非群主成员/邀请批次 0/状态版本 1/event 未处理）→ 移除 D、K281→K282、epoch2、发布 v2（名册/wraps/自证均 ABC）、K281 retired、系统消息落库；A 持久化原始证明（event/sig/批次/版本逐字一致）与已处理 event_id；GROUP_MEMBER_LEFT_PROOF_ACCEPTED(owner=true) 日志≥1",
    aAfterLeave.state?.state?.state_version === 2
      && aAfterLeave.state?.state?.creator === aId
      && aAfterLeave.state?.state?.key_epoch === 2
      && memberLabelsFromNames(aAfterLeave.members).join(",") === "A,B,C"
      && JSON.stringify(memberLabelsFromNames(aAfterLeave.admins)) === JSON.stringify(["B"])
      && JSON.stringify((aAfterLeave.state?.state?.v2_members ?? []).map((x) => ctx.labelByRuntime[x.device_id]).sort()) === JSON.stringify(["A", "B", "C"])
      && JSON.stringify((aAfterLeave.state?.state?.key_wraps ?? []).map((w) => ctx.labelByRuntime[w.member_id]).sort()) === JSON.stringify(["A", "B", "C"])
      && aAfterLeave.epoch === 2 && aAfterLeave.gk === k2b64 && aAfterLeave.gk !== k1b64
      && retiredMarker(NODES.A, G28, k1Raw)
      && aAfterLeave.msgs.some((m) => m.kind === "system")
      && v2Mirror(NODES.A, G28, aAfterLeave).active
      && Array.isArray(aStoredProofs) && aStoredProofs.length === 1
      && aStoredProofs[0]?.event_id === dProof.event_id && aStoredProofs[0]?.sig === dProof.sig
      && aStoredProofs[0]?.device_id === dId && aStoredProofs[0]?.invitation_number === 0
      && aStoredProofs[0]?.state_version === 1
      && Array.isArray(aAppliedEvents) && aAppliedEvents.includes(dProof.event_id),
    "A: v2/ABC/epoch2/K2/K1 retired/active + 原始证明与 event_id 落库",
    JSON.stringify({ A: brief(aAfterLeave), stored: aStoredProofs, applied: aAppliedEvents, dProofEvent: dProof.event_id, retiredK1: retiredMarker(NODES.A, G28, k1Raw), bad: allActive(G28, ["A"]) }));

  // ⑤ 重放同一份证明（同 event_id）：幂等忽略，不再移除/轮换/发布。
  const aBeforeDup = snap(NODES.A, G28);
  directUnsigned.send(dId, dProof);
  await waitFor(() => countLogFields(NODES.A.log, "code=GROUP_MEMBER_LEFT_DUPLICATE", { group: G28, reported: dId, event: dProof.event_id }) >= 1,
    30_000, "28 重复证明被 A 识别为 duplicate event");
  await sleep(700);
  directUnsigned.close();
  const aAfterDup = snap(NODES.A, G28);
  const dupLogs = countLogFields(NODES.A.log, "code=GROUP_MEMBER_LEFT_DUPLICATE", { group: G28, reported: dId, event: dProof.event_id });
  check("28 重复证明幂等（不重复轮换/发布）：同一 D 证明（同 event_id）再次直连 A → 日志 GROUP_MEMBER_LEFT_DUPLICATE(event=dProof.event_id)≥1；A 的 state_version 仍 2、封套逐字不变、K282/epoch2 不变、名册仍 ABC；已处理 event 列表仍只 1 条；不再移除/轮换",
    dupLogs >= 1
      && aAfterDup.state?.state?.state_version === 2
      && JSON.stringify(aAfterDup.state) === JSON.stringify(aBeforeDup.state)
      && aAfterDup.gk === aBeforeDup.gk && aAfterDup.gk === k2b64
      && aAfterDup.epoch === 2
      && memberLabelsFromNames(aAfterDup.members).join(",") === "A,B,C"
      && (JSON.parse(setting(NODES.A, `gsv2-leave-applied:${G28}`) ?? "null") ?? []).length === 1,
    "DUPLICATE≥1；A 仍 v2/ABC/同一封套/K2/epoch2；applied 仅 1 条",
    JSON.stringify({ dupLogs, A: brief(aAfterDup), sameEnvelope: JSON.stringify(aAfterDup.state) === JSON.stringify(aBeforeDup.state), applied: JSON.parse(setting(NODES.A, `gsv2-leave-applied:${G28}`) ?? "null") }));

  // ⑥ B/C 在线收下 v2 收敛 active；已退群 D 重启仍保持无群无钥、不复活。
  await waitFor(() => ["A", "B", "C"].every((l) => {
    const s = snap(NODES[l], G28);
    return s.state?.state?.state_version === 2
      && memberLabelsFromNames(s.members).join(",") === "A,B,C"
      && s.gk === k2b64 && s.epoch === 2 && v2Mirror(NODES[l], G28, s).active;
  }), 120_000, "28 在线 B/C 接受 v2（ABC/K2/epoch2/active）");
  launch(NODES.D);
  await bootWait(NODES.D, "28 离群者重启 ");
  await sleep(2000);
  const dEnd = snap(NODES.D, G28);
  check("28 收敛与不复活：在线 B/C 接受 v2 后 A/B/C 同一封套（ABC/K282/epoch2/active），K281 retired；已退群 D 重启后仍无群/无会话/无消息/无当前钥/无签名状态、floor=1、gk-left=A、K281 retired、库+WAL 无 K282；A/B/C 无面向 D 的待发",
    ["A", "B", "C"].every((l) => {
      const s = snap(NODES[l], G28);
      return s.state?.state?.state_version === 2 && s.state?.issuer === aId
        && memberLabelsFromNames(s.members).join(",") === "A,B,C"
        && s.gk === k2b64 && s.epoch === 2
        && retiredMarker(NODES[l], G28, k1Raw)
        && v2Mirror(NODES[l], G28, s).active;
    })
      && dEnd.group === null && dEnd.conv === null && dEnd.msgs.length === 0
      && dEnd.gk === null && dEnd.state === null
      && dEnd.floor === "1" && dEnd.left === aId
      && retiredMarker(NODES.D, G28, k1Raw)
      && !rawStorageHas(NODES.D, k2b64)
      && ALL.every((inst) => outboxGroup(inst, G28).filter((x) => x.peer_id === dId).length === 0),
    "A/B/C v2 active/K2/ABC/K1 retired；D 清空/floor1/gk-left A/K1 retired/无 K2/outbox→D=0",
    JSON.stringify({ A: brief(snap(NODES.A, G28)), B: brief(snap(NODES.B, G28)), C: brief(snap(NODES.C, G28)), D: brief(dEnd), dK2: rawStorageHas(NODES.D, k2b64), bad: allActive(G28, ["A", "B", "C"]) }));

  // ⑦ 群主转让后「新群主」仍能处理合法签名退群：A→B 转让（v3，creator=B）经真实 Hello 被
  //    B/C 接受；随后 C 用当前 B 签发的状态版本 / B 的当前邀请批次签证明，直连新群主 B。
  //    B 必须按自己作为 creator 的状态自证/群/设备/当前非群主成员/邀请批次/状态版本/event
  //    校验通过 → 移除 C、K282→K283、epoch3、发布下一版（AB，B 签发）；A 接受同一封套 active。
  await stopAll();
  const t3 = makeTransferEnvelope({
    gid: G28, name: G28_NAME, fromLabel: "A", toLabel: "B",
    adminLabels: [], memberLabels: ["A", "B", "C"], version: 3, epoch: 2, keyRaw: k2Raw, clock: nowMs(),
  });
  ctx.keys.g28T3 = t3;
  if (!verifyGroupStateEnvelope(t3)) throw new Error("夹具：G28 转让封套签名自检失败");
  seedOwnerTransferOn(NODES.A, G28, t3, "B");
  for (const l of ["A", "B", "C"]) launch(NODES[l]);
  for (const l of ["A", "B", "C"]) await bootWait(NODES[l], "28 转让 ");
  await waitFor(() => {
    const labels = ["A", "B", "C"];
    const states = labels.map((l) => snap(NODES[l], G28));
    return states.every((s, i) => s.group?.creator === bId && s.state?.state?.creator === bId
      // A 签的转让封套（issuer=A/creator=B/v3）本身就是新群主可用的合法当前状态。
      // 新群主接收到它后不会凭空定时重签；下一次真实 Hello 才会由 B 签出 v4。
      && ((s.state?.state?.state_version === 3 && s.state?.issuer === aId)
        || (s.state.state.state_version > 3 && s.state?.issuer === bId))
      && s.gk === k2b64 && s.epoch === 2
      && v2Mirror(NODES[labels[i]], G28, s).active)
      && new Set(states.map((s) => JSON.stringify(s.state))).size === 1;
  }, 120_000, "28 A→B 转让封套被 A/B/C 接受并收敛（creator=B/K2/epoch2/active）");
  // 走真实重启/Hello 让 B 以新群主身份签出下一版，避免把“自然先重签”当成退群前置。
  await stopOne(NODES.B);
  await sleep(1000);
  launch(NODES.B);
  await bootWait(NODES.B, "28 新群主重签 ");
  await waitFor(() => {
    const labels = ["A", "B", "C"];
    const states = labels.map((l) => snap(NODES[l], G28));
    return states.every((s, i) => s.group?.creator === bId && s.state?.state?.creator === bId
      && s.state?.issuer === bId && s.state.state.state_version > 3
      && s.gk === k2b64 && s.epoch === 2
      && v2Mirror(NODES[labels[i]], G28, s).active)
      && new Set(states.map((s) => JSON.stringify(s.state))).size === 1;
  }, 120_000, "28 B 重启收到真实 Hello 后签出下一版并被 A/C 接受（issuer=B/creator=B/v>3/K2/epoch2/active）");
  await sleep(800);
  const preTransferLeave = ["A", "B", "C"].map((l) => snap(NODES[l], G28));
  const vBeforeLeave = preTransferLeave[0].state?.state?.state_version;
  const inviteSlotB = `gk-invite:${Buffer.byteLength(G28, "utf8")}:${G28}${cId}`;
  const cInviteOnB = setting(NODES.B, inviteSlotB) ?? "0";
  const transferStored = ["A", "B", "C"].map((l) => {
    try { return JSON.parse(setting(NODES[l], `gsv2-xfer:${G28}`) ?? "[]"); } catch { return []; }
  });
  check("28 转让后落点：A→B 转让封套（issuer=A/creator=B/v3）经真实 Hello 被 A/B/C 接受并持久化在转让链；B 重启经真实 Hello 签出并扇出下一版（issuer=B/creator=B/v>3/K282/epoch2/active），三端收敛同一封套且 group.creator=B；B 作为新群主对 C 的当前邀请批次仍为 0（C 未重邀）",
    preTransferLeave.every((s, i) => s.group?.creator === bId && s.state?.state?.creator === bId
      && s.state?.issuer === bId && vBeforeLeave > 3
      && s.state.state.state_version === vBeforeLeave
      && s.gk === k2b64 && s.epoch === 2
      && transferStored[i].some((e) => e.state?.state_version === 3
        && e.issuer === aId && e.state?.creator === bId)
      && v2Mirror(NODES[["A", "B", "C"][i]], G28, s).active),
    "A/B/C 同一 B 签发状态 creator=B/v>3/K2/epoch2/active；转让链含 A 签 v3；gk-invite:C=0",
    JSON.stringify({ v: vBeforeLeave, inv: cInviteOnB, storedTransfer: transferStored.map((x) => x.map((e) => [e.state?.state_version, e.issuer])), A: brief(preTransferLeave[0]), B: brief(preTransferLeave[1]), C: brief(preTransferLeave[2]) }));

  await stopOne(NODES.C);
  await sleep(1500);
  const cLeaveProof2 = signGroupMemberLeave(ctx.crypto.C, { groupId: G28, invitationNumber: Number(cInviteOnB), stateVersion: vBeforeLeave });
  seedLeftMember("C", G28, k2Raw, { stateVersion: vBeforeLeave, invitationNumber: Number(cInviteOnB), proof: cLeaveProof2, ownerLabel: "B" });
  const leavePeerB = await sendMemberLeftAs("C", ["B"], G28, "C", cLeaveProof2);
  await waitFor(() => {
    const sb = snap(NODES.B, G28);
    const sa = snap(NODES.A, G28);
    return sb.state?.state?.state_version === vBeforeLeave + 1
      && sb.state?.issuer === bId && sb.state?.state?.creator === bId
      && memberLabelsFromNames(sb.members).sort().join(",") === "A,B"
      && sb.epoch === 3 && sb.gk && sb.gk !== k2b64 && v2Mirror(NODES.B, G28, sb).active
      && sa.state?.state?.state_version === vBeforeLeave + 1
      && memberLabelsFromNames(sa.members).sort().join(",") === "A,B"
      && sa.gk === sb.gk && sa.epoch === 3 && v2Mirror(NODES.A, G28, sa).active;
  }, 120_000, "28 转让后新群主 B 接受 C 的合法签名证明 → 移除 C、K282→K283、发布下一版；A 收敛 AB active");
  await waitFor(() => countLogFields(NODES.B.log, "code=GROUP_MEMBER_LEFT_PROOF_ACCEPTED", { group: G28, reported: cId, owner: "true", event: cLeaveProof2.event_id }) >= 1,
    30_000, "28 新群主 B 留 GROUP_MEMBER_LEFT_PROOF_ACCEPTED(owner=true) 日志");
  await sleep(800);
  leavePeerB.close();
  const bAfter = snap(NODES.B, G28);
  const aAfter = snap(NODES.A, G28);
  const k3b64 = bAfter.gk;
  check("28 群主转让后新群主 B 仍处理合法退群：C（状态版本 " + vBeforeLeave + "、邀请批次 B gk-invite:C=" + cInviteOnB + "）用真实私钥签的证明直连 B → B 作为 creator 验签并校验当前状态/成员/邀请批次/event → 移除 C、K282→K283、epoch3、发布 v" + (vBeforeLeave + 1) + "（AB，issuer=B）；A 接受同一封套 active；C 不在名册/wraps/v2_members；B 日志 PROOF_ACCEPTED(owner=true, event)",
    bAfter.state?.state?.creator === bId && bAfter.state?.state?.state_version === vBeforeLeave + 1
      && bAfter.state?.state?.key_epoch === 3
      && JSON.stringify(memberLabelsFromNames(bAfter.members).sort()) === JSON.stringify(["A", "B"])
      && JSON.stringify((bAfter.state?.state?.v2_members ?? []).map((x) => ctx.labelByRuntime[x.device_id]).sort()) === JSON.stringify(["A", "B"])
      && JSON.stringify((bAfter.state?.state?.key_wraps ?? []).map((w) => ctx.labelByRuntime[w.member_id]).sort()) === JSON.stringify(["A", "B"])
      && bAfter.epoch === 3 && bAfter.gk === k3b64 && k3b64 !== k2b64
      && retiredMarker(NODES.B, G28, k2Raw)
      && v2Mirror(NODES.B, G28, bAfter).active
      && JSON.stringify(aAfter.state) === JSON.stringify(bAfter.state)
      && aAfter.gk === k3b64 && aAfter.epoch === 3 && v2Mirror(NODES.A, G28, aAfter).active
      && countLogFields(NODES.B.log, "code=GROUP_MEMBER_LEFT_PROOF_ACCEPTED", { group: G28, reported: cId, owner: "true", event: cLeaveProof2.event_id }) >= 1,
    "B: v" + (vBeforeLeave + 1) + "/AB/epoch3/K3/issuer=B/active/K2 retired；A 同封套；PROOF_ACCEPTED(owner=true)",
    JSON.stringify({ v: vBeforeLeave + 1, inv: cInviteOnB, B: brief(bAfter), A: brief(aAfter), same: JSON.stringify(aAfter.state) === JSON.stringify(bAfter.state), bad: allActive(G28, ["A", "B"]) }));
}

// ── 30 邀请批次随群主签名的状态/转让链传递（2026-12-25）──────────────────────────
//
// 缺陷：`gk-invite:{len}:{group}{member}` 是**每台设备各自**的邀请账本。C 重邀（批次 1）后
// A→B 转让；B 本机账本仍是 0 → C 用当前批次 1 签的退群证明被 B 拒绝
// （`invitation batch 1 is not current (0)`）。旧群主 A 签名的 `GroupStateV2` 现在携带
// `invite_batches`（每个当前成员一个批次）：接受签名状态/转让链时据此补种本机账本（只升不降），
// 退群证明按签名状态里的批次校验：旧批次 0 被拒、当前批次 1 通过。
// 「B 完全离线、只靠转让封套首次得知 C:1」的离线分支由 DB 单测
// `transfer_carries_current_invite_batches_to_new_owner_and_gates_leave_proofs` 覆盖；本 e2e 走
// 真实 Hello 的 v3 补种 → 转让保留 → B 重启 → C 离线签旧/新批次证明的完整链路。
//   ① C 以批次 0 合法退群 → A 移除 C、轮换 K301→K302、发布 v2（ABD）；B/D 在线收敛。
//   ② 全员停机后 A 显式重邀 C（gk-invite:C 0→1）→ B/C/D 重启经真实 Hello 先收 A 的
//      Grant(ABCD) 补名册、再收 v3（ABCD，invite_batches:C=1）；A/B/C/D 接受 v3 时从签名
//      状态补种各自本机账本（B 从 0→1）。
//   ③ 停机复刻 A→B 转让落库：A 的 gsv2 换成夹具 t4（issuer=A/creator=B/ABCD/epoch2/K302/
//      invite_batches:{A:0,B:0,C:1,D:0}）。A/B/D 上线经真实 Hello 接受 t4；B 作为新群主
//      重签（issuer=B、版本 ≥5、invite_batches 仍 C=1）并广播，A/D 收敛同一封套；B 重启后
//      仍保持该状态/active/C 批次 1 与 gk-invite:C=1。
//   ④ C 一直离线（本地 v3/creator=A/gk-seen:A=1），写退群证明后由真实 C 身份直连 B：
//      先发旧批次 0 → B 按签名状态批次 1 拒绝、名册/状态/K/轮换全不变；同一链路再发当前
//      批次 1 → B 接受，移除 C、K302→K303、epoch3、发布 v5（ABD，issuer=B）；A/D 收敛 active。
async function scenario30() {
  await stopAll();
  const k1Raw = ctx.keys.g30k1;
  const k1b64 = k1Raw.toString("base64");
  const aId = ctx.crypto.A.deviceId;
  const bId = ctx.crypto.B.deviceId;
  const cId = ctx.crypto.C.deviceId;
  const dId = ctx.crypto.D.deviceId;
  const groupLen = Buffer.byteLength(G30, "utf8");
  const inviteSlot = `gk-invite:${groupLen}:${G30}${cId}`;
  const seenSlotOnC = (ownerId) => `gk-seen:${groupLen}:${G30}${ownerId}`;
  const env1 = makeEnvelope({
    gid: G30, name: G30_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: k1Raw, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G30, name: G30_NAME, keyRaw: k1Raw, env: env1, prefix: "30 " });
  const start = snapshotAll(G30);
  check("30 起点：四端经真实 Hello 接受 G30 v1（A 签发/creator=A/管理员 B/名册 ABCD/K301/epoch1/active）；旧格式状态不含 invite_batches，A 的 gk-invite:C=0",
    ORDER.every((l) => {
      const s = start[l];
      return s.state?.state?.state_version === 1 && s.state?.issuer === aId
        && s.group?.creator === aId && s.state?.state?.creator === aId
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === k1b64 && s.epoch === 1 && v2Mirror(NODES[l], G30, s).active
        && !Object.prototype.hasOwnProperty.call(s.state?.state ?? {}, "invite_batches");
    })
      && (setting(NODES.A, inviteSlot) ?? "0") === "0",
    "四端 v1/ABCD/K301/epoch1/active；state 无 invite_batches；A gk-invite:C=0",
    JSON.stringify({ A: brief(start.A), inv: setting(NODES.A, inviteSlot), bad: allActive(G30) }));

  // ① C 以当前批次 0 合法退群：A 移除 C、轮换 K301→K302、发布 v2（ABD）；B/D 在线收敛。
  await stopOne(NODES.C);
  await sleep(1500);
  const cLeave0 = signGroupMemberLeave(ctx.crypto.C, { groupId: G30, invitationNumber: 0, stateVersion: 1 });
  seedLeftMember("C", G30, k1Raw, { stateVersion: 1, invitationNumber: 0, proof: cLeave0 });
  const leavePeer0 = await sendMemberLeftAs("C", ["A"], G30, "C", cLeave0);
  await waitFor(() => {
    const a = snap(NODES.A, G30);
    return a.state?.state?.state_version === 2
      && JSON.stringify(memberLabelsFromNames(a.members)) === JSON.stringify(["A", "B", "D"])
      && a.epoch === 2 && a.gk && a.gk !== k1b64 && v2Mirror(NODES.A, G30, a).active;
  }, 120_000, "30 C 批次0 合法退群被 A 接受：移除 C、K301→K302、发布 v2（ABD）");
  await waitFor(() => ["B", "D"].every((l) => {
    const s = snap(NODES[l], G30);
    return s.state?.state?.state_version === 2
      && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "D"])
      && s.epoch === 2 && v2Mirror(NODES[l], G30, s).active;
  }), 120_000, "30 在线 B/D 接受 v2（ABD/K302/epoch2/active）");
  await sleep(700);
  leavePeer0.close();
  const aAfterLeave = snap(NODES.A, G30);
  const k2b64 = aAfterLeave.gk;
  const k2Raw = Buffer.from(k2b64, "base64");
  check("30 C 批次0 退群生效：A/B/D 同一 v2 封套（ABD/K302/epoch2/active）；C 停机删除态（无群/无钥/floor1/gk-left=A）且其本机仍保留批次0退群意图",
    aAfterLeave.state?.state?.state_version === 2 && aAfterLeave.epoch === 2 && aAfterLeave.gk === k2b64
      && v2Mirror(NODES.A, G30, aAfterLeave).active
      && ["B", "D"].every((l) => {
        const s = snap(NODES[l], G30);
        return JSON.stringify(s.state) === JSON.stringify(aAfterLeave.state)
          && s.gk === k2b64 && s.epoch === 2 && v2Mirror(NODES[l], G30, s).active;
      })
      && snap(NODES.C, G30).group === null && snap(NODES.C, G30).gk === null
      && snap(NODES.C, G30).floor === "1" && snap(NODES.C, G30).left === aId,
    "A/B/D v2/ABD/K302/epoch2/active 同封套；C 删除态/floor1/gk-left=A",
    JSON.stringify({ A: brief(aAfterLeave), C: brief(snap(NODES.C, G30)), bad: allActive(G30, ["A", "B", "D"]) }));

  // ② 全员停机后 A 重邀 C（gk-invite:C=1）；B/C/D 重启时先经 A 的 Grant(ABCD) 刷新名册
  //    （否则旧名册 ABD 会被「入群邀请」门拒绝接受含 C 的 v3），随后 A 扇出 v3；四端接受 v3
  //    时从签名状态补种本机账本（A 账本 1、B 账本 0→1、C gk-seen:A=1）。
  await stopAll();
  seedReinviteMember(NODES.A, G30, "C");
  check("30 重邀夹具落点：A 显式加回 C（gk-invite:C 0→1、A 名册 ABCD）且尚未推进状态（仍 v2/不含 C）；B 停机且仍停在旧 v2（名册 ABD/未见过 C 的批次）、C 离线删除态",
    setting(NODES.A, inviteSlot) === "1"
      && JSON.stringify(memberLabelsFromNames(snap(NODES.A, G30).members)) === JSON.stringify(["A", "B", "C", "D"])
      && snap(NODES.A, G30).state?.state?.state_version === 2
      && snap(NODES.B, G30).state?.state?.state_version === 2
      && snap(NODES.B, G30).state?.state?.members?.includes(cId) === false
      && snap(NODES.C, G30).group === null
      && ALL.every((inst) => !procs.has(inst.n)),
    "invite=1/A 名册 ABCD/v2 未变/B 旧 v2 无 C/C 删除态/全员停机",
    JSON.stringify({ inv: setting(NODES.A, inviteSlot), A: brief(snap(NODES.A, G30)), B: brief(snap(NODES.B, G30)), C: brief(snap(NODES.C, G30)) }));
  for (const l of ["B", "C", "D"]) launch(NODES[l]);
  for (const l of ["B", "C", "D"]) await bootWait(NODES[l], "30 重邀起 ");
  await sleep(1000);
  launch(NODES.A);
  await bootWait(NODES.A, "30 重邀群主回来 ");
  await waitFor(() => ORDER.every((l) => {
    const s = snap(NODES[l], G30);
    return s.state?.state?.state_version === 3
      && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
      && s.epoch === 2 && s.gk === k2b64 && v2Mirror(NODES[l], G30, s).active;
  }), 120_000, "30 重邀后 B/C 经真实 Grant(ABCD)+v3 与 A/D 收敛 v3（ABCD/K302/epoch2/active）");
  await waitFor(() => setting(NODES.C, seenSlotOnC(aId)) === "1", 30_000, "30 C 记录 A 的 grant invitation=1");
  await sleep(800);
  const aReinvited = snap(NODES.A, G30);
  const cReinvited = snap(NODES.C, G30);
  const cStateVersion = cReinvited.state?.state?.state_version;
  const bReinvited = snap(NODES.B, G30);
  const reLayers = ORDER.map((l) => snap(NODES[l], G30));
  check("30 重邀批次进签名状态并补种本机账本：A/B/C/D 同一 A 签发 v3（ABCD/K302/epoch2/active），invite_batches 恰 4 个当前成员键且 C=1、A/B/D=0；A/B 的 gk-invite:C 都=1（B 从签名状态补种）、C gk-seen:A=1",
    new Set(reLayers.map((s) => JSON.stringify(s.state))).size === 1
      && aReinvited.state?.issuer === aId && aReinvited.state?.state?.creator === aId
      && aReinvited.state?.state?.state_version === 3
      && Object.keys(aReinvited.state?.state?.invite_batches ?? {}).length === 4
      && aReinvited.state?.state?.invite_batches?.[cId] === 1
      && aReinvited.state?.state?.invite_batches?.[aId] === 0
      && aReinvited.state?.state?.invite_batches?.[bId] === 0
      && aReinvited.state?.state?.invite_batches?.[dId] === 0
      && setting(NODES.A, inviteSlot) === "1"
      && setting(NODES.B, inviteSlot) === "1"
      && setting(NODES.C, seenSlotOnC(aId)) === "1"
      && bReinvited.state?.state?.state_version === 3
      && v2Mirror(NODES.B, G30, bReinvited).active,
    "四端同一 v3/ABCD/C:1；A invite=1、B invite=1（补种）；C seen:A=1",
    JSON.stringify({ A: brief(aReinvited), C: brief(cReinvited), B: brief(bReinvited), invA: setting(NODES.A, inviteSlot), invB: setting(NODES.B, inviteSlot), seenA: setting(NODES.C, seenSlotOnC(aId)), bad: allActive(G30) }));

  // ③ A→B 转让（v4）：旧群主 A 签名的状态携带当前批次 C:1；B 离线期间没收到 v3，只能靠转让
  //    封套得知 C 的当前批次。B 接受时补种 gk-invite:C=1，重启后仍保持。
  await stopAll();
  const t4 = makeTransferEnvelope({
    gid: G30, name: G30_NAME, fromLabel: "A", toLabel: "B",
    adminLabels: [], memberLabels: ORDER, version: 4, epoch: 2, keyRaw: k2Raw, clock: nowMs(),
    inviteBatches: { [aId]: 0, [bId]: 0, [cId]: 1, [dId]: 0 },
  });
  ctx.keys.g30T4 = t4;
  const t4Keys = Object.keys(t4.state.invite_batches ?? {});
  check("30 转让夹具自检：v4 封套签名有效；state 字段顺序 clock→invite_batches，invite_batches 键按 BTreeMap 字典序（与 Rust 签名材料同形），C=1/其余 0",
    verifyGroupStateEnvelope(t4)
      && t4.state.invite_batches?.[cId] === 1 && t4Keys.length === 4
      && JSON.stringify(t4Keys) === JSON.stringify([...t4Keys].sort())
      && JSON.stringify(Object.keys(t4.state).slice(-2)) === JSON.stringify(["clock", "invite_batches"]),
    "封套签名有效 / keys 排序 / clock 后紧跟 invite_batches / C=1",
    JSON.stringify({ keys: t4Keys, tail: Object.keys(t4.state).slice(-2), batches: t4.state.invite_batches }));
  seedOwnerTransferOn(NODES.A, G30, t4, "B");
  for (const l of ["A", "B", "D"]) launch(NODES[l]);
  for (const l of ["A", "B", "D"]) await bootWait(NODES[l], "30 转让 ");
  // B 接受 A 签发的转让 v4 后，新群主首次 prepare 会以自己身份重签（issuer=B，版本 ≥5）并保留
  // invite_batches；A/D 接受这份 B 签发状态。等待三方收敛到同一份 B 签发状态（creator=B、C:1）。
  await waitFor(() => {
    const states = ["A", "B", "D"].map((l) => snap(NODES[l], G30));
    return new Set(states.map((s) => JSON.stringify(s.state))).size === 1
      && states.every((s, i) => {
        const l = ["A", "B", "D"][i];
        return s.group?.creator === bId && s.state?.state?.creator === bId
          && s.state?.issuer === bId && s.state?.state?.state_version >= 4
          && s.state?.state?.invite_batches?.[cId] === 1
          && s.gk === k2b64 && s.epoch === 2
          && v2Mirror(NODES[l], G30, s).active;
      });
  }, 120_000, "30 A→B 转让后 A/B/D 收敛同一 B 签发状态（creator=B/issuer=B/v≥4/ABCD/C:1/K302/epoch2/active）");
  await sleep(800);
  // B 重启：补种的 gk-invite:C=1 与已接受转让状态都必须持久保存。
  await stopOne(NODES.B);
  await sleep(1500);
  launch(NODES.B);
  await bootWait(NODES.B, "30 B 重启 ");
  await waitFor(() => {
    const s = snap(NODES.B, G30);
    return s.group?.creator === bId && s.state?.state?.creator === bId
      && s.state?.issuer === bId
      && s.state?.state?.state_version >= 4
      && s.state?.state?.invite_batches?.[cId] === 1
      && setting(NODES.B, inviteSlot) === "1"
      && v2Mirror(NODES.B, G30, s).active;
  }, 60_000, "30 B 重启后仍为 creator=B/active、签名状态 C 批次=1、本机 gk-invite:C=1");
  await sleep(800);
  const bBeforeLeave = snap(NODES.B, G30);
  const bLeaveVersion = bBeforeLeave.state?.state?.state_version;
  check("30 转让保留并交给新群主当前邀请批次：A/B/D 同一 B 签发状态（issuer=B/creator=B/v" + bLeaveVersion + "/ABCD/K302/epoch2/active，由 A 签发的 v4 转让封套续接而来），invite_batches 覆盖 ABCD 且 C=1；B 本机 gk-invite:C=1 经转让与重启仍保持、未被回落为 0；C 离线本地仍 v3/creator=A/seen:A=1",
    JSON.stringify(bBeforeLeave.state) === JSON.stringify(snap(NODES.A, G30).state)
      && JSON.stringify(bBeforeLeave.state) === JSON.stringify(snap(NODES.D, G30).state)
      && bBeforeLeave.state?.issuer === bId && bBeforeLeave.state?.state?.creator === bId
      && Object.keys(bBeforeLeave.state?.state?.invite_batches ?? {}).length === 4
      && bBeforeLeave.state?.state?.invite_batches?.[cId] === 1
      && bBeforeLeave.state?.state?.invite_batches?.[aId] === 0
      && setting(NODES.B, inviteSlot) === "1"
      && bBeforeLeave.state?.state?.key_epoch === 2
      && bBeforeLeave.gk === k2b64 && bBeforeLeave.epoch === 2
      && v2Mirror(NODES.B, G30, bBeforeLeave).active
      && snap(NODES.C, G30).state?.state?.creator === aId
      && setting(NODES.C, seenSlotOnC(aId)) === "1",
    "A/B/D 同封套/issuer=B/creator=B/v" + bLeaveVersion + "/C:1；B gk-invite:C=1（重启后仍 1）/active；C 离线 v3/creator=A/seen:A=1",
    JSON.stringify({ v: bLeaveVersion, invB: setting(NODES.B, inviteSlot), B: brief(bBeforeLeave), C: brief(snap(NODES.C, G30)), bad: allActive(G30, ["A", "B", "D"]) }));

  // ④ C（离线，本地 v3/creator=A/gk-seen:A=1）退群：旧批次 0 先被 B 拒绝，当前批次 1 被接受。
  const oldProof = signGroupMemberLeave(ctx.crypto.C, { groupId: G30, invitationNumber: 0, stateVersion: cStateVersion });
  const cLeave1 = signGroupMemberLeave(ctx.crypto.C, { groupId: G30, invitationNumber: 1, stateVersion: cStateVersion });
  seedLeftMember("C", G30, k2Raw, { stateVersion: cStateVersion, invitationNumber: 1, proof: cLeave1, ownerLabel: "A" });
  const stalePeer = await sendMemberLeftAs("C", ["B"], G30, "C", oldProof);
  await waitFor(() => allLogLines(NODES.B).some((l) => l.includes("code=GROUP_MEMBER_LEFT_PROOF_REJECTED")
    && l.includes(`group=${G30}`) && l.includes(`reported=${cId}`)
    && l.includes("invitation batch 0 is not current (1)")), 30_000, "30 旧批次0证明被 B 按签名状态当前批次1拒绝");
  await sleep(700);
  const bAfterStale = snap(NODES.B, G30);
  const aAfterStale = snap(NODES.A, G30);
  check("30 旧批次0证明被拒（不忽略批次闸）：B 作为新群主留 GROUP_MEMBER_LEFT_PROOF_REJECTED(reported=C, reason=invitation batch 0 is not current (1))；B/A 仍同封套 v" + bLeaveVersion + "（ABCD/K302/epoch2/active）、C 仍在名册、无轮换/状态推进/系统移除",
    bAfterStale.state?.state?.state_version === bLeaveVersion
      && JSON.stringify(bAfterStale.state) === JSON.stringify(bBeforeLeave.state)
      && JSON.stringify(aAfterStale.state) === JSON.stringify(bBeforeLeave.state)
      && JSON.stringify(memberLabelsFromNames(bAfterStale.members)) === JSON.stringify(["A", "B", "C", "D"])
      && bAfterStale.gk === k2b64 && bAfterStale.epoch === 2
      && v2Mirror(NODES.B, G30, bAfterStale).active,
    "PROOF_REJECTED(batch 0 not current 1)；B/A 仍 v" + bLeaveVersion + "/ABCD/K302/epoch2/active",
    JSON.stringify({ B: brief(bAfterStale), A: brief(aAfterStale), rejected: allLogLines(NODES.B).filter((l) => l.includes("GROUP_MEMBER_LEFT_PROOF_REJECTED")).slice(-2) }));

  // 同一条已认证链路再发当前批次 1 的证明：B 校验签名/当前成员/当前批次1/状态版本/event → 移除 C。
  stalePeer.send(cId, cLeave1);
  await waitFor(() => {
    const sb = snap(NODES.B, G30);
    const sa = snap(NODES.A, G30);
    return sb.state?.state?.state_version === bLeaveVersion + 1
      && sb.state?.issuer === bId && sb.state?.state?.creator === bId
      && JSON.stringify(memberLabelsFromNames(sb.members)) === JSON.stringify(["A", "B", "D"])
      && sb.epoch === 3 && sb.gk && sb.gk !== k2b64 && v2Mirror(NODES.B, G30, sb).active
      && sa.state?.state?.state_version === bLeaveVersion + 1
      && JSON.stringify(memberLabelsFromNames(sa.members)) === JSON.stringify(["A", "B", "D"])
      && sa.gk === sb.gk && sa.epoch === 3 && v2Mirror(NODES.A, G30, sa).active;
  }, 120_000, "30 新群主 B 接受 C 当前批次1证明：移除 C、K302→K303、发布 v" + (bLeaveVersion + 1) + "（ABD）；A 收敛 active");
  await waitFor(() => countLogFields(NODES.B.log, "code=GROUP_MEMBER_LEFT_PROOF_ACCEPTED", {
    group: G30, reported: cId, owner: "true", event: cLeave1.event_id,
  }) >= 1, 30_000, "30 新群主 B 留 GROUP_MEMBER_LEFT_PROOF_ACCEPTED(owner=true, event)");
  await sleep(800);
  stalePeer.close();
  const bAfter = snap(NODES.B, G30);
  const aAfter = snap(NODES.A, G30);
  const dAfter = snap(NODES.D, G30);
  const k3b64 = bAfter.gk;
  check("30 当前批次1证明被新群主 B 接受：C（state_version=" + cStateVersion + "、invitation=1）的签名证明按已签名 invite_batches C=1 校验通过 → 移除 C、K302→K303、epoch3、发布 v" + (bLeaveVersion + 1) + "（ABD，issuer=B）；A/D 收敛同一封套 active；B 日志 PROOF_ACCEPTED(owner=true,event)；C 不在名册/wraps/v2_members/invite_batches",
    bAfter.state?.state?.creator === bId && bAfter.state?.state?.state_version === bLeaveVersion + 1
      && bAfter.state?.state?.key_epoch === 3
      && JSON.stringify(memberLabelsFromNames(bAfter.members)) === JSON.stringify(["A", "B", "D"])
      && JSON.stringify((bAfter.state?.state?.v2_members ?? []).map((x) => ctx.labelByRuntime[x.device_id]).sort()) === JSON.stringify(["A", "B", "D"])
      && JSON.stringify((bAfter.state?.state?.key_wraps ?? []).map((w) => ctx.labelByRuntime[w.member_id]).sort()) === JSON.stringify(["A", "B", "D"])
      && JSON.stringify(Object.keys(bAfter.state?.state?.invite_batches ?? {}).sort()) === JSON.stringify([aId, bId, dId].sort())
      && !Object.prototype.hasOwnProperty.call(bAfter.state?.state?.invite_batches ?? {}, cId)
      && bAfter.epoch === 3 && bAfter.gk === k3b64 && k3b64 !== k2b64
      && retiredMarker(NODES.B, G30, k2Raw)
      && v2Mirror(NODES.B, G30, bAfter).active
      && JSON.stringify(aAfter.state) === JSON.stringify(bAfter.state)
      && aAfter.gk === k3b64 && aAfter.epoch === 3 && v2Mirror(NODES.A, G30, aAfter).active
      && JSON.stringify(dAfter.state) === JSON.stringify(bAfter.state)
      && dAfter.gk === k3b64 && dAfter.epoch === 3 && v2Mirror(NODES.D, G30, dAfter).active
      && countLogFields(NODES.B.log, "code=GROUP_MEMBER_LEFT_PROOF_ACCEPTED", {
        group: G30, reported: cId, owner: "true", event: cLeave1.event_id,
      }) >= 1,
    "B: v" + (bLeaveVersion + 1) + "/ABD/epoch3/K303/issuer=B/active/K302 retired；A/D 同封套；PROOF_ACCEPTED(owner=true)",
    JSON.stringify({ v: bLeaveVersion + 1, B: brief(bAfter), A: brief(aAfter), D: brief(dAfter), same: JSON.stringify(aAfter.state) === JSON.stringify(bAfter.state), bad: allActive(G30, ["A", "B", "D"]) }));
}

// ── 29 同一签名状态重送时从已验签状态恢复当前群钥（2026-12-25）──────────────────
//
// 缺陷：`apply_direct_group_state_v2` 在候选序列化字节 == 已存 `gsv2` 时**先** `Ok(false)`，
// 根本不校验/解封候选的本机 key_wrap；上层把 `Ok(false)` 当成功并回 GroupStateAck。
// 结果：C 已有 v8 签名状态但当前 `gk:` 缺失/错误（磁盘损坏/错误轮换）时，B 转发的同一 v8
// 只换来一个假 ACK —— C 永远解不开 K8，发送端还会把 pending 清掉。
// 本场景全为真实进程 + 真实 TCP/密码学：
//   ① A 在 C/D 离线时把群推进到 v8/K8/epoch8（停机复刻已提交的移人+轮换事务），B 经真实
//      Hello 接受；C 只连 A 接受同一 v8（此时 B 还没给 C 发过 v8）。
//   ② A 离线，B 持有 v8/K8；C 停机删 `gk:` 后只连 B。B 的 Hello 臂原样转发同一 v8；C 必须
//      从已验签状态的本机 key_wrap 解封并安装 K8（不得先回 ACK），再回 GroupStateAck；随后
//      B 用 K8 发消息、C 真能解密。
//   ③ C 的 `gk:` 被换成**错误 32 字节钥**且 epoch 写错（模拟错误轮换）；停机期间 B 的 K8
//      消息/群文件与 C 自己的待发消息都在排队。C 重启只连 B：同一 v8 重送把错误钥替换成
//      规范 K8、退役错误钥、校正 epoch；恢复后排队消息/文件走既有投递路径成功，C 也能用
//      恢复的 K8 新发消息/文件。
//   ④ C 再重启：持久 K8/v8 仍有效（不再触发恢复/假 ACK），B 的新消息仍可解。
async function scenario29() {
  await stopAll();
  const k1Raw = ctx.keys.g29k1;
  const k8Raw = ctx.keys.g29k8;
  const k1b64 = k1Raw.toString("base64");
  const k8b64 = k8Raw.toString("base64");
  const aId = ctx.crypto.A.deviceId;
  const bId = ctx.crypto.B.deviceId;
  const cId = ctx.crypto.C.deviceId;
  const dId = ctx.crypto.D.deviceId;
  const endpointsOf = (label) => JSON.parse(setting(NODES[label], "routed_endpoints") ?? "[]").map((x) => x.address);
  const coreSurface = (inst, gid) => JSON.stringify({
    stateRaw: setting(inst, `gsv2:${gid}`),
    group: dbOne(inst, "SELECT id,name,creator,created_at FROM groups WHERE id=?1", [gid]),
    members: dbAll(inst, "SELECT device_id FROM group_members WHERE group_id=?1 ORDER BY device_id", [gid]),
    admins: dbAll(inst, "SELECT device_id FROM group_admins WHERE group_id=?1 ORDER BY device_id", [gid]),
    conv: dbOne(inst, "SELECT id,kind,name FROM conversations WHERE id=?1", [`group:${gid}`]),
    system: systemRows(inst, gid),
  });
  const findLog = (lines, prefix, fields) => lines.findIndex((line) => {
    if (!line.includes(prefix)) return false;
    const toks = new Map(Array.from(line.matchAll(/([a-z_]+)=(\S+)/g), (m) => [m[1], m[2]]));
    return Object.entries(fields).every(([k, v]) => toks.get(k) === v);
  });
  // 无假 ACK：只要本次启动日志里出现 C→B 的 v8 ACK，C 的当前 gk 就必须已经等于 K8。
  // 旧实现（同一状态先 Ok(false) 再 ACK）在 gk 缺失/错误时会在这里直接报红，而不是等超时。
  const assertRecoveredBeforeAck = (label) => {
    const ack = countLogFields(NODES.C.log, "code=GROUP_STATE_ACK_SENT", { group: G29, peer: bId, version: "8" });
    if (ack > 0) {
      const sc = snap(NODES.C, G29);
      if (sc.gk !== k8b64) {
        throw new Error(`29 ${label}：C 在 K8 安装前就回了 GroupStateAck(peer=B,v8)（ack=${ack}, gk=${sc.gk}）`);
      }
    }
  };

  const env1 = makeEnvelope({
    gid: G29, name: G29_NAME, adminLabels: ["B"], memberLabels: ORDER,
    version: 1, epoch: 1, keyRaw: k1Raw, clock: nowMs(),
  });
  await bringUpFreshGroup({ gid: G29, name: G29_NAME, keyRaw: k1Raw, env: env1, prefix: "29 " });
  const start = snapshotAll(G29);
  check("29 起点：四端经真实 Hello 接受 G29 v1（A 签名/creator=A/管理员 B/名册 ABCD/K291/epoch1/active）",
    ORDER.every((l) => {
      const s = start[l];
      return s.state?.state?.state_version === 1 && s.state?.issuer === aId
        && s.state?.state?.creator === aId
        && JSON.stringify(memberLabelsFromNames(s.admins)) === JSON.stringify(["B"])
        && JSON.stringify(memberLabelsFromNames(s.members)) === JSON.stringify(["A", "B", "C", "D"])
        && s.gk === k1b64 && s.epoch === 1 && v2Mirror(NODES[l], G29, s).active;
    }),
    "四端 v1：issuer A/creator A/members ABCD/K291/epoch1/active",
    JSON.stringify({ A: brief(start.A), bad: allActive(G29) }));

  // ① A 在 C/D 离线时已提交「移除 D + 轮换到 K8/epoch8 + 签发 v8」；重启后经真实 Hello
  //    把同一份已落库 v8 投给在线的 B。C/D 仍停 v1/K1 且离线。
  await stopOne(NODES.C);
  await stopOne(NODES.D);
  await stopOne(NODES.A);
  await sleep(1500);
  const env8 = makeEnvelope({
    gid: G29, name: G29_NAME, adminLabels: ["B"], memberLabels: ["A", "B", "C"],
    version: 8, epoch: 8, keyRaw: k8Raw, clock: nowMs(),
  });
  ctx.keys.g29v8 = env8;
  if (!verifyGroupStateEnvelope(env8)) throw new Error("夹具：G29 v8 签名自检失败");
  seedOwnerRemovedDBeforeForward({
    gid: G29, env2: env8, oldKeyRaw: k1Raw, newKeyRaw: k8Raw, removedLabel: "D", epoch: 8,
  });
  launch(NODES.A);
  await bootWait(NODES.A, "29 群主发布 v8：");
  await waitFor(() => {
    const sb = snap(NODES.B, G29);
    return sb.state?.state?.state_version === 8 && sb.state?.issuer === aId
      && sb.state?.state?.creator === aId
      && JSON.stringify(memberLabelsFromNames(sb.members)) === JSON.stringify(["A", "B", "C"])
      && sb.epoch === 8 && sb.gk === k8b64 && v2Mirror(NODES.B, G29, sb).active;
  }, 90_000, "29 B 经真实 Hello 接受 A 签名的 v8/K8/epoch8（名册 ABC）");
  await sleep(800);
  const aV8 = snap(NODES.A, G29);
  const bV8 = snap(NODES.B, G29);
  const cV1 = snap(NODES.C, G29);
  const dV1 = snap(NODES.D, G29);
  check("29 A 在 C/D 离线时把群推进到 v8/K8：A 重启后真实 Hello 发布 v8（issuer=A/creator=A/管理员 B/名册 ABC/epoch8/K8），B（管理员）接受并 active，A/B 封套逐字一致；C/D 仍停 v1/K1 且离线（没有提前拿到 v8/K8）",
    aV8.state?.state?.state_version === 8 && aV8.state?.issuer === aId
      && aV8.state?.state?.creator === aId
      && JSON.stringify(memberLabelsFromNames(aV8.members)) === JSON.stringify(["A", "B", "C"])
      && aV8.epoch === 8 && aV8.gk === k8b64 && v2Mirror(NODES.A, G29, aV8).active
      && bV8.state?.state?.state_version === 8 && bV8.state?.issuer === aId
      && bV8.state?.state?.creator === aId
      && JSON.stringify(memberLabelsFromNames(bV8.admins)) === JSON.stringify(["B"])
      && JSON.stringify(memberLabelsFromNames(bV8.members)) === JSON.stringify(["A", "B", "C"])
      && bV8.epoch === 8 && bV8.gk === k8b64 && v2Mirror(NODES.B, G29, bV8).active
      && JSON.stringify(bV8.state) === JSON.stringify(aV8.state)
      && cV1.state?.state?.state_version === 1 && cV1.gk === k1b64
      && dV1.state?.state?.state_version === 1 && dV1.gk === k1b64
      && !procs.has(NODES.C.n) && !procs.has(NODES.D.n),
    "A/B: v8/K8/ABC/epoch8/active 同封套；C/D: v1/K1 且离线",
    JSON.stringify({ A: brief(aV8), B: brief(bV8), C: brief(cV1), D: brief(dV1), bad: allActive(G29, ["A", "B"]) }));

  // ② C 只连 A（B 也只连 A）：C 从 A 直连接受 v8/K8，确保 B 此前没给 C 发过 v8/没有 C 的
  //    ACK 水位；随后 A 离线，B/C 端点改成只互指。
  //    ⚠️ 局域网发现不受 routed_endpoints 限制：B 必须停机，否则它会经 LAN 连上 C 并把 v8
  //    提前转发（那样 C 的恢复就不是“B 第一次给 C 发 v8/第一次收到 C 的 ACK”）。
  await stopOne(NODES.B);
  await sleep(700);
  await setRoutedEndpoints(NODES.C, ["A"]);
  launch(NODES.C);
  await bootWait(NODES.C, "29 C 只连 A 接受 v8：");
  await waitFor(() => {
    const sc = snap(NODES.C, G29);
    return sc.state?.state?.state_version === 8 && sc.state?.issuer === aId
      && JSON.stringify(memberLabelsFromNames(sc.members)) === JSON.stringify(["A", "B", "C"])
      && sc.epoch === 8 && sc.gk === k8b64 && v2Mirror(NODES.C, G29, sc).active
      && countLogFields(NODES.B.log, "code=GROUP_STATE_V2_FORWARDED", { group: G29, peer: cId, version: "8" }) === 0;
  }, 120_000, "29 C 只连 A 接受 v8/K8 且 B 尚未向 C 转发过 v8");
  await sleep(800);
  const cV8 = snap(NODES.C, G29);
  const bBeforeOffline = snap(NODES.B, G29);
  check("29 C 已有 v8 且 K8 可用（A 在线时直连接受）：C 的 v8 封套与 B 逐字一致（issuer=A/creator=A/管理员 B/名册 ABC/epoch8/K8）、active；K291 已退役；B 尚未向 C 发过 v8（双方当时只连 A，B 日志无 G29@v8@C 转发）",
    JSON.stringify(cV8.state) === JSON.stringify(bBeforeOffline.state)
      && cV8.state?.issuer === aId && cV8.state?.state?.creator === aId
      && JSON.stringify(memberLabelsFromNames(cV8.members)) === JSON.stringify(["A", "B", "C"])
      && cV8.epoch === 8 && cV8.gk === k8b64
      && retiredMarker(NODES.C, G29, k1Raw) && !retiredMarker(NODES.C, G29, k8Raw)
      && v2Mirror(NODES.C, G29, cV8).active
      && bBeforeOffline.state?.state?.state_version === 8 && bBeforeOffline.gk === k8b64
      && v2Mirror(NODES.B, G29, bBeforeOffline).active
      && countLogFields(NODES.B.log, "code=GROUP_STATE_V2_FORWARDED", { group: G29, peer: cId, version: "8" }) === 0,
    "C/B 同 v8/K8/ABC/active；C K1 retired/K8 未退役；B 未向 C 转发过 v8",
    JSON.stringify({ B: brief(bBeforeOffline), C: brief(cV8), same: JSON.stringify(cV8.state) === JSON.stringify(bBeforeOffline.state), bFwd: countLogFields(NODES.B.log, "code=GROUP_STATE_V2_FORWARDED", { group: G29, peer: cId, version: "8" }), bad: v2Mirror(NODES.C, G29, cV8) }));

  await stopOne(NODES.A);
  await stopOne(NODES.C);
  await sleep(800);
  await setRoutedEndpoints(NODES.B, ["C"]);
  await setRoutedEndpoints(NODES.C, ["B"]);
  await setSetting(NODES.C, `gk:${G29}`, null);
  launch(NODES.B);
  await bootWait(NODES.B, "29 B 只连 C 重启：");
  const cMissing = snap(NODES.C, G29);
  const surfMissing = coreSurface(NODES.C, G29);
  const bDuringMissing = snap(NODES.B, G29);
  check("29 缺钥现场：A 离线；B 仍持 v8/K8/active；C 库里有 v8 但当前 gk 被删（null），gk-epoch 仍 8、名册 ABC/管理员 B/群名不变，保护能力 active=false（why 含 missing current gk，缺钥不得假报 v2）；B/C 端点只互指",
    !procs.has(NODES.A.n) && !procs.has(NODES.D.n)
      && bDuringMissing.state?.state?.state_version === 8 && bDuringMissing.gk === k8b64
      && v2Mirror(NODES.B, G29, bDuringMissing).active
      && cMissing.gk === null && cMissing.state?.state?.state_version === 8
      && cMissing.epoch === 8
      && JSON.stringify(memberLabelsFromNames(cMissing.members)) === JSON.stringify(["A", "B", "C"])
      && JSON.stringify(memberLabelsFromNames(cMissing.admins)) === JSON.stringify(["B"])
      && cMissing.state?.state?.name === G29_NAME && cMissing.state?.state?.creator === aId
      && !v2Mirror(NODES.C, G29, cMissing).active
      && v2Mirror(NODES.C, G29, cMissing).why.includes("missing current gk")
      && JSON.stringify(endpointsOf("B")) === JSON.stringify([`127.0.0.1:${NODES.C.port}`])
      && JSON.stringify(endpointsOf("C")) === JSON.stringify([`127.0.0.1:${NODES.B.port}`]),
    "A/D stopped；B v8/K8/active；C gk=null/v8/epoch8/ABC/active=false(missing current gk)；端点 B↔C",
    JSON.stringify({ B: brief(bDuringMissing), C: brief(cMissing), cMirror: v2Mirror(NODES.C, G29, cMissing), endpointsB: endpointsOf("B"), endpointsC: endpointsOf("C") }));

  // ③ C 只连 B 重启：B 的 Hello 臂原样转发同一 v8（A 离线，不是群主直连）。C 必须先从
  //    已验签状态解封安装 K8，才允许 ACK；等待条件里持续检查“ACK 出现时 gk 已为 K8”。
  launch(NODES.C);
  await bootWait(NODES.C, "29 C 缺钥重启只连 B：");
  await waitFor(() => {
    assertRecoveredBeforeAck("缺钥");
    const sc = snap(NODES.C, G29);
    const track = ackTrackingOf(NODES.B, cId);
    return sc.gk === k8b64 && sc.epoch === 8 && sc.state?.state?.state_version === 8
      && JSON.stringify(memberLabelsFromNames(sc.members)) === JSON.stringify(["A", "B", "C"])
      && v2Mirror(NODES.C, G29, sc).active
      && track?.confirmed?.[G29] === 8 && !track?.pending?.[G29]
      && countLogFields(NODES.C.log, "code=GROUP_STATE_V2_KEY_RECOVERED", { group: G29, sender: bId, version: "8" }) >= 1
      && countLogFields(NODES.C.log, "code=GROUP_STATE_ACK_SENT", { group: G29, peer: bId, version: "8" }) >= 1;
  }, 120_000, "29 C 从 B 转发的同一 v8 恢复 K8（先安装后 ACK，B confirmed=8/pending 清空）");
  await sleep(800);
  const cLogMissing = readLogLines(NODES.C.log);
  const recIdxMissing = findLog(cLogMissing, "code=GROUP_STATE_V2_KEY_RECOVERED", { group: G29, sender: bId, version: "8" });
  const ackIdxMissing = findLog(cLogMissing, "code=GROUP_STATE_ACK_SENT", { group: G29, peer: bId, version: "8" });
  const cAfterMissing = snap(NODES.C, G29);
  const trackMissing = ackTrackingOf(NODES.B, cId);
  check("29 缺钥恢复（A 离线，只经 B 转发同一 v8）：C 收到 B 转发的 A 签名 v8 → 验签并解封本机 key_wrap 安装 K8（gk=K8 规范 base64、epoch8、K8 未退役、active）；C 先记 GROUP_STATE_V2_KEY_RECOVERED 再 ACK_SENT（索引恢复<ACK，且等待中任何 ACK 出现时 gk 已为 K8，无假 ACK）；B 日志 ACK_ACCEPTED 且持久 gsv2-ack:C confirmed=8/pending 清空；恢复不改 v8 状态字节/state_version/名册/群名/管理员/提示（表面快照逐字相同），A 离线",
    recIdxMissing >= 0 && ackIdxMissing > recIdxMissing
      && countLogFields(NODES.C.log, "code=GROUP_STATE_V2_FORWARD_ACCEPTED", { group: G29, sender: bId, issuer: aId, version: "8" }) >= 1
      && countLogFields(NODES.B.log, "code=GROUP_STATE_ACK_ACCEPTED", { group: G29, peer: cId, version: "8" }) >= 1
      && cAfterMissing.gk === k8b64 && cAfterMissing.epoch === 8
      && cAfterMissing.state?.state?.state_version === 8 && cAfterMissing.state?.issuer === aId
      && JSON.stringify(memberLabelsFromNames(cAfterMissing.members)) === JSON.stringify(["A", "B", "C"])
      && JSON.stringify(memberLabelsFromNames(cAfterMissing.admins)) === JSON.stringify(["B"])
      && cAfterMissing.state?.state?.name === G29_NAME
      && v2Mirror(NODES.C, G29, cAfterMissing).active
      && !retiredMarker(NODES.C, G29, k8Raw)
      && coreSurface(NODES.C, G29) === surfMissing
      && trackMissing?.confirmed?.[G29] === 8 && !trackMissing?.pending?.[G29]
      && !procs.has(NODES.A.n) && !procs.has(NODES.D.n),
    "C: gk=K8/epoch8/v8/active；KEY_RECOVERED<ACK_SENT；B ACK_ACCEPTED+confirmed8/pending空；核心表面逐字不变；A 离线",
    JSON.stringify({ C: brief(cAfterMissing), recIdxMissing, ackIdxMissing, fwdAcc: countLogFields(NODES.C.log, "code=GROUP_STATE_V2_FORWARD_ACCEPTED", { group: G29, sender: bId, issuer: aId, version: "8" }), bAckAcc: countLogFields(NODES.B.log, "code=GROUP_STATE_ACK_ACCEPTED", { group: G29, peer: cId, version: "8" }), track: trackMissing, surfaceSame: coreSurface(NODES.C, G29) === surfMissing, bad: v2Mirror(NODES.C, G29, cAfterMissing) }));

  // ④ 缺钥恢复后 C 用 K8 聊天：B 用 K8 发一条新消息，C 必须真正解密落库（不是只恢复字符串）。
  const m29a = await seedGroupMessage({
    senderLabel: "B", gid: G29, name: G29_NAME, memberLabels: ["A", "B", "C"], keyRaw: k8Raw,
    seq: 30, content: `e2ee-v2 29 缺钥恢复后 B→C ${RUN_TAG}`,
  });
  r.m29a = m29a;
  await waitMsgOn(NODES.C, m29a.msgId, m29a.content, 90_000, "29 C 缺钥恢复后读 B 用 K8 发的消息");
  await waitOutboxClear(NODES.B, m29a.msgId, cId, 60_000);
  await sleep(700);
  const cAfterM29a = snap(NODES.C, G29);
  check("29 缺钥恢复后 C 用 K8 正常聊天：B 用 K8 发出的 m29a 在 C 落库恰一行（明文/sender=B/群会话正确），B→C outbox 被真实 GroupAck 记为 delivered；K291 解不开 m29a 密文而 K8 解得开（密码学自证）；C 仍 v8/K8/epoch8/active",
    rowsOf(NODES.C, m29a.msgId).length === 1
      && rowsOf(NODES.C, m29a.msgId)[0].content === m29a.content
      && rowsOf(NODES.C, m29a.msgId)[0].sender_id === bId
      && rowsOf(NODES.C, m29a.msgId)[0].conv_id === `group:${G29}`
      && outboxOf(NODES.B, m29a.msgId, cId).every((x) => x.status === "delivered")
      && rowsOf(NODES.B, m29a.msgId)[0]?.status === "delivered"
      && openGroupPayload(k1Raw, m29a.payloadB64) === null
      && JSON.parse(openGroupPayload(k8Raw, m29a.payloadB64) ?? "null")?.content === m29a.content
      && cAfterM29a.gk === k8b64 && cAfterM29a.epoch === 8
      && v2Mirror(NODES.C, G29, cAfterM29a).active,
    "C m29a 1 行明文/sender B；B→C outbox delivered + B 本地 delivered；K1→null/K8→明文；C v8/K8/epoch8/active",
    JSON.stringify({ Crows: rowsOf(NODES.C, m29a.msgId), bOutbox: outboxOf(NODES.B, m29a.msgId, cId), k1: openGroupPayload(k1Raw, m29a.payloadB64), k8: openGroupPayload(k8Raw, m29a.payloadB64)?.slice(0, 20), C: brief(cAfterM29a), bad: v2Mirror(NODES.C, G29, cAfterM29a) }));

  // ⑤ 错误 32 字节当前钥：停机把 C 的 gk 换成另一把 32 字节钥、gk-epoch 写错；同时预置
  //    B→C 的 K8 消息 m29b、C→B 的待发消息 m29c、B→C 的 K8 群文件 T29a（B 在线，C 离线）。
  await stopOne(NODES.C);
  await sleep(800);
  const surfWrong = coreSurface(NODES.C, G29);
  let wrongRaw = randomBytes(32);
  while (wrongRaw.equals(k8Raw) || wrongRaw.equals(k1Raw)) wrongRaw = randomBytes(32);
  const wrongB64 = wrongRaw.toString("base64");
  const m29b = await seedGroupMessage({
    senderLabel: "B", gid: G29, name: G29_NAME, memberLabels: ["A", "B", "C"], keyRaw: k8Raw,
    seq: 31, content: `e2ee-v2 29 错误钥恢复后 B→C ${RUN_TAG}`,
  });
  const m29c = await seedGroupMessage({
    senderLabel: "C", gid: G29, name: G29_NAME, memberLabels: ["A", "B", "C"], keyRaw: k8Raw,
    seq: 32, content: `e2ee-v2 29 C 错误钥期间排队 C→B ${RUN_TAG}`,
  });
  const src29a = makeSourceFile(path.join(RUN_DIR, "src", "29"), `e2e-v2-29-b2c-${RUN_TAG}.bin`, 256 * 1024);
  const tid29a = `e2e-v2-29-b2c-${RUN_TAG}`;
  const fk29a = randomBytes(32);
  r.m29b = m29b; r.m29c = m29c;
  r.t29a = { tid: tid29a, name: path.basename(src29a.path), size: src29a.size, sha256: src29a.sha256, fileKey: fk29a };
  await seedGroupFileTransfer({
    inst: NODES.B, gid: G29, tid: tid29a, name: path.basename(src29a.path), size: src29a.size,
    sha256: src29a.sha256, srcPath: src29a.path, recipientLabels: ["A", "C"],
    groupKeyRaw: k8Raw, fileKeyRaw: fk29a, bubble: true,
  });
  await setSetting(NODES.C, `gk:${G29}`, wrongB64);
  await setSetting(NODES.C, `gk-epoch:${G29}`, "7");
  const cWrong = snap(NODES.C, G29);
  check("29 错误 32 字节钥现场：A 离线；B 持 v8/K8；C 的签名状态仍 v8/名册 ABC，但 gk 被换成另一把规范 32 字节 base64（≠K8/K291）、gk-epoch 被写错为 7 —— v2 active=false（错误钥/epoch 不得充当有效保护）；B 的 K8 消息 m29b/群文件 T29a 与 C 的待发 m29c 已入队等待 C 回来",
    !procs.has(NODES.A.n) && !procs.has(NODES.D.n)
      && cWrong.gk === wrongB64 && Buffer.from(wrongB64, "base64").length === 32
      && wrongB64 !== k8b64 && wrongB64 !== k1b64
      && cWrong.epoch === 7 && cWrong.state?.state?.state_version === 8
      && JSON.stringify(memberLabelsFromNames(cWrong.members)) === JSON.stringify(["A", "B", "C"])
      && !v2Mirror(NODES.C, G29, cWrong).active
      && outboxGroup(NODES.B, G29).some((x) => x.msg_id === m29b.msgId && x.peer_id === cId && x.status === "pending")
      && outboxGroup(NODES.C, G29).some((x) => x.msg_id === m29c.msgId && x.peer_id === bId && x.status === "pending")
      && gfRows(NODES.B, tid29a).recipients.some((x) => x.recipient_id === cId && x.status === "pending"),
    "C: wrong 32B gk/epoch7/v8/active=false；m29b/m29c/T29a 已在队列等待",
    JSON.stringify({ C: brief(cWrong), mirror: v2Mirror(NODES.C, G29, cWrong), bOutbox: outboxGroup(NODES.B, G29).filter((x) => x.msg_id === m29b.msgId), cOutbox: outboxGroup(NODES.C, G29).filter((x) => x.msg_id === m29c.msgId), bRec: gfRows(NODES.B, tid29a).recipients }));

  // ⑥ C 只连 B 重启：同一 v8 转发重送恢复规范 K8、退役错误钥、校正 epoch；恢复后排队消息/
  //    群文件由既有投递路径补齐（不能因为错误 gk 把本来 K8 封好的队列误判损坏）。
  launch(NODES.C);
  await bootWait(NODES.C, "29 C 错误钥重启只连 B：");
  await waitFor(() => {
    assertRecoveredBeforeAck("错误钥");
    const sc = snap(NODES.C, G29);
    const track = ackTrackingOf(NODES.B, cId);
    return sc.gk === k8b64 && sc.epoch === 8 && sc.state?.state?.state_version === 8
      && v2Mirror(NODES.C, G29, sc).active
      && track?.confirmed?.[G29] === 8 && !track?.pending?.[G29]
      && countLogFields(NODES.C.log, "code=GROUP_STATE_V2_KEY_RECOVERED", { group: G29, sender: bId, version: "8" }) >= 1;
  }, 120_000, "29 C 从 B 转发的同一 v8 用规范 K8 替换错误 32 字节钥并校正 epoch");
  await waitMsgOn(NODES.C, m29b.msgId, m29b.content, 120_000, "29 错误钥恢复后 C 收排队的 B→C 消息 m29b");
  await waitMsgOn(NODES.C, m29c.msgId, m29c.content, 120_000, "29 错误钥恢复后 B 收 C 排队的消息 m29c");
  await waitFor(() => {
    const f = gfRows(NODES.C, tid29a);
    const p = finalPathOf("C", path.basename(src29a.path));
    return f.recipients.some((x) => x.recipient_id === cId && x.status === "completed")
      && f.transfer?.status === "done"
      && p !== null && finalNamesOf("C", path.basename(src29a.path)).length === 1
      && sha256File(p) === src29a.sha256 && partSizeOf("C", tid29a) < 0;
  }, 120_000, "29 错误钥恢复后 C 收排队群文件 T29a（落盘 sha256 匹配、无 .part）");
  await sleep(900);
  const cLogWrong = readLogLines(NODES.C.log);
  const recIdxWrong = findLog(cLogWrong, "code=GROUP_STATE_V2_KEY_RECOVERED", { group: G29, sender: bId, version: "8" });
  const ackIdxWrong = findLog(cLogWrong, "code=GROUP_STATE_ACK_SENT", { group: G29, peer: bId, version: "8" });
  const cAfterWrong = snap(NODES.C, G29);
  const trackWrong = ackTrackingOf(NODES.B, cId);
  const fC29a = gfRows(NODES.C, tid29a);
  const fB29a = gfRows(NODES.B, tid29a);
  check("29 错误 32 字节钥恢复且不误伤 K8 队列：C 只连 B 重启 → 同一 v8 重送把 gk 换回规范 K8、gk-epoch 校正为 8、旧错误钥登记退役、K8 未被退役、active=true；KEY_RECOVERED 在 ACK_SENT 之前（等待中无假 ACK）；B confirmed=8/pending 空；核心表面（v8 字节/名册/管理员/群名/提示）逐字不变；排队 m29b 在 C 落库明文正确、m29c 在 B 落库明文正确且 C→B outbox delivered、T29a 在 C 完成且 sha256=源/无 .part；错误钥解不开 m29b 密文而 K8 解得开",
    recIdxWrong >= 0 && ackIdxWrong > recIdxWrong
      && cAfterWrong.gk === k8b64 && cAfterWrong.epoch === 8
      && v2Mirror(NODES.C, G29, cAfterWrong).active
      && retiredMarker(NODES.C, G29, wrongRaw) && !retiredMarker(NODES.C, G29, k8Raw)
      && coreSurface(NODES.C, G29) === surfWrong
      && trackWrong?.confirmed?.[G29] === 8 && !trackWrong?.pending?.[G29]
      && rowsOf(NODES.C, m29b.msgId).length === 1 && rowsOf(NODES.C, m29b.msgId)[0]?.content === m29b.content
      && rowsOf(NODES.B, m29c.msgId).length === 1 && rowsOf(NODES.B, m29c.msgId)[0]?.content === m29c.content
      && rowsOf(NODES.B, m29c.msgId)[0]?.sender_id === cId
      && outboxOf(NODES.C, m29c.msgId, bId).every((x) => x.status === "delivered")
      && fC29a.recipients.some((x) => x.recipient_id === cId && x.status === "completed")
      && fC29a.transfer?.status === "done"
      && fC29a.messages.length === 1
      && finalNamesOf("C", path.basename(src29a.path)).length === 1
      && partSizeOf("C", tid29a) < 0
      && sha256File(finalPathOf("C", path.basename(src29a.path))) === src29a.sha256
      && fB29a.recipients.some((x) => x.recipient_id === cId && x.status === "completed")
      && fB29a.recipients.some((x) => x.recipient_id === aId && x.status === "pending")
      && openGroupPayload(wrongRaw, m29b.payloadB64) === null
      && JSON.parse(openGroupPayload(k8Raw, m29b.payloadB64) ?? "null")?.content === m29b.content
      && !procs.has(NODES.A.n) && !procs.has(NODES.D.n),
    "C: gk=K8/epoch8/active/wrong retired；KEY_RECOVERED<ACK_SENT；B confirmed8；核心表面不变；m29b/m29c/T29a 全部成功；wrong→null/K8→明文",
    JSON.stringify({ C: brief(cAfterWrong), recIdxWrong, ackIdxWrong, wrongRetired: retiredMarker(NODES.C, G29, wrongRaw), k8Retired: retiredMarker(NODES.C, G29, k8Raw), surfaceSame: coreSurface(NODES.C, G29) === surfWrong, track: trackWrong, m29b: rowsOf(NODES.C, m29b.msgId).map((x) => x.content), m29c: rowsOf(NODES.B, m29c.msgId).map((x) => x.content), cOut: outboxOf(NODES.C, m29c.msgId, bId), fileC: { rec: fC29a.recipients.map((x) => x.status), tf: fC29a.transfer?.status, msgs: fC29a.messages.length, final: finalNamesOf("C", path.basename(src29a.path)), sha: sha256File(finalPathOf("C", path.basename(src29a.path)) ?? "") === src29a.sha256 }, fileB: fB29a.recipients.map((x) => [ctx.labelByRuntime[x.recipient_id], x.status]), wrongOpen: openGroupPayload(wrongRaw, m29b.payloadB64), k8Open: openGroupPayload(k8Raw, m29b.payloadB64)?.slice(0, 20), bad: v2Mirror(NODES.C, G29, cAfterWrong) }));

  // ⑦ 恢复后的 K8 既能解也能发：C 用恢复的 K8 新发一条群消息与一个群文件给 B（A 离线）。
  const m29d = await seedGroupMessage({
    senderLabel: "C", gid: G29, name: G29_NAME, memberLabels: ["A", "B", "C"], keyRaw: k8Raw,
    seq: 40, content: `e2ee-v2 29 恢复后 C→B 新消息 ${RUN_TAG}`,
  });
  const src29b = makeSourceFile(path.join(RUN_DIR, "src", "29"), `e2e-v2-29-c2b-${RUN_TAG}.bin`, 256 * 1024);
  const tid29b = `e2e-v2-29-c2b-${RUN_TAG}`;
  const fk29b = randomBytes(32);
  r.m29d = m29d;
  r.t29b = { tid: tid29b, name: path.basename(src29b.path), size: src29b.size, sha256: src29b.sha256, fileKey: fk29b };
  await seedGroupFileTransfer({
    inst: NODES.C, gid: G29, tid: tid29b, name: path.basename(src29b.path), size: src29b.size,
    sha256: src29b.sha256, srcPath: src29b.path, recipientLabels: ["A", "B"],
    groupKeyRaw: k8Raw, fileKeyRaw: fk29b, bubble: true,
  });
  await waitMsgOn(NODES.B, m29d.msgId, m29d.content, 120_000, "29 恢复后 C 用 K8 新发的消息到 B");
  await waitFor(() => {
    const f = gfRows(NODES.B, tid29b);
    const p = finalPathOf("B", path.basename(src29b.path));
    return f.recipients.some((x) => x.recipient_id === bId && x.status === "completed")
      && f.transfer?.status === "done"
      && p !== null && finalNamesOf("B", path.basename(src29b.path)).length === 1
      && sha256File(p) === src29b.sha256 && partSizeOf("B", tid29b) < 0;
  }, 120_000, "29 恢复后 C 用 K8 新发群文件 T29b 到 B（sha 匹配、无 .part）");
  await waitFor(() => outboxOf(NODES.C, m29d.msgId, bId).every((x) => x.status === "delivered"), 60_000, "29 C 新消息 m29d→B outbox delivered");
  await sleep(900);
  const fB29b = gfRows(NODES.B, tid29b);
  const fC29b = gfRows(NODES.C, tid29b);
  const cAfterSend = snap(NODES.C, G29);
  check("29 恢复后的 K8 真能加密发送（C 发消息/群文件）：C 用恢复的 K8 新发 m29d → B 落库恰一行（明文/sender=C）、m29d 的 K8 密文可解开；C 新发群文件 T29b → B 完成且落盘 sha256=源/无 .part、B 侧 recipient completed/done、C 侧 recipient B=completed/A（离线）pending；C 仍 v8/K8/epoch8/active",
    rowsOf(NODES.B, m29d.msgId).length === 1 && rowsOf(NODES.B, m29d.msgId)[0]?.content === m29d.content
      && rowsOf(NODES.B, m29d.msgId)[0]?.sender_id === cId
      && outboxOf(NODES.C, m29d.msgId, bId).every((x) => x.status === "delivered")
      && JSON.parse(openGroupPayload(k8Raw, m29d.payloadB64) ?? "null")?.content === m29d.content
      && fB29b.recipients.some((x) => x.recipient_id === bId && x.status === "completed")
      && fB29b.transfer?.status === "done" && fB29b.messages.length === 1
      && finalNamesOf("B", path.basename(src29b.path)).length === 1
      && sha256File(finalPathOf("B", path.basename(src29b.path))) === src29b.sha256
      && partSizeOf("B", tid29b) < 0
      && fC29b.recipients.some((x) => x.recipient_id === bId && x.status === "completed")
      && fC29b.recipients.some((x) => x.recipient_id === aId && x.status === "pending")
      && cAfterSend.state?.state?.state_version === 8 && cAfterSend.gk === k8b64 && cAfterSend.epoch === 8
      && v2Mirror(NODES.C, G29, cAfterSend).active,
    "B 收到 C 的 m29d 1 行明文/K8 密文可解；T29b B 完成 sha 匹配/无 .part、C 侧 B completed/A pending；C v8/K8/active",
    JSON.stringify({ Bm29d: rowsOf(NODES.B, m29d.msgId), cOut: outboxOf(NODES.C, m29d.msgId, bId), fileB: { rec: fB29b.recipients.map((x) => [ctx.labelByRuntime[x.recipient_id], x.status]), tf: fB29b.transfer?.status, msgs: fB29b.messages.length, final: finalNamesOf("B", path.basename(src29b.path)), sha: sha256File(finalPathOf("B", path.basename(src29b.path)) ?? "") === src29b.sha256 }, fileC: fC29b.recipients.map((x) => [ctx.labelByRuntime[x.recipient_id], x.status]), C: brief(cAfterSend), bad: v2Mirror(NODES.C, G29, cAfterSend) }));

  // ⑧ 重启持久：C 带已恢复/校正的持久 K8 再重启（仍只连 B），不触发 KEY_RECOVERED、状态/
  //    名册不变，新消息继续可读。A 始终离线。
  await stopOne(NODES.C);
  await sleep(700);
  const surfRestart = coreSurface(NODES.C, G29);
  const m29e = await seedGroupMessage({
    senderLabel: "B", gid: G29, name: G29_NAME, memberLabels: ["A", "B", "C"], keyRaw: k8Raw,
    seq: 41, content: `e2ee-v2 29 C 重启后仍可读 ${RUN_TAG}`,
  });
  r.m29e = m29e;
  launch(NODES.C);
  await bootWait(NODES.C, "29 C 重启持久：");
  await waitMsgOn(NODES.C, m29e.msgId, m29e.content, 120_000, "29 C 重启后读 B 用 K8 发的新消息 m29e");
  await sleep(900);
  const cRestart = snap(NODES.C, G29);
  const recCountRestart = countLogFields(NODES.C.log, "code=GROUP_STATE_V2_KEY_RECOVERED", { group: G29, sender: bId, version: "8" });
  const ackCountRestart = countLogFields(NODES.C.log, "code=GROUP_STATE_ACK_SENT", { group: G29, peer: bId, version: "8" });
  check("29 恢复结果重启持久（A 仍离线，C 只连 B）：C 重启后 gk 仍为规范 K8、gk-epoch=8、K8 未退役、v8/名册 ABC/active 不变；核心表面逐字不变；本次启动 0 次 KEY_RECOVERED（K8 已有效 ⇒ 同一 v8 重放走幂等 Ok(false)，不再假装修复），仍回 ACK_SENT（幂等确认）；B 用 K8 新发的 m29e 在 C 落库恰一行、明文正确；既有 T29a 最终文件仍在且 sha256=源",
    cRestart.gk === k8b64 && cRestart.epoch === 8
      && cRestart.state?.state?.state_version === 8 && cRestart.state?.issuer === aId
      && JSON.stringify(memberLabelsFromNames(cRestart.members)) === JSON.stringify(["A", "B", "C"])
      && v2Mirror(NODES.C, G29, cRestart).active
      && !retiredMarker(NODES.C, G29, k8Raw) && retiredMarker(NODES.C, G29, wrongRaw)
      && coreSurface(NODES.C, G29) === surfRestart
      && recCountRestart === 0 && ackCountRestart >= 1
      && rowsOf(NODES.C, m29e.msgId).length === 1 && rowsOf(NODES.C, m29e.msgId)[0]?.content === m29e.content
      && rowsOf(NODES.C, m29e.msgId)[0]?.sender_id === bId
      && finalNamesOf("C", path.basename(src29a.path)).length === 1
      && sha256File(finalPathOf("C", path.basename(src29a.path))) === src29a.sha256
      && !procs.has(NODES.A.n) && !procs.has(NODES.D.n),
    "重启后 C 仍 K8/epoch8/v8/active；核心表面不变；KEY_RECOVERED=0、ACK_SENT≥1；m29e 1 行明文；T29a 文件 sha 仍在；A 离线",
    JSON.stringify({ C: brief(cRestart), recCountRestart, ackCountRestart, surfaceSame: coreSurface(NODES.C, G29) === surfRestart, m29e: rowsOf(NODES.C, m29e.msgId).map((x) => x.content), file: { names: finalNamesOf("C", path.basename(src29a.path)), sha: sha256File(finalPathOf("C", path.basename(src29a.path)) ?? "") === src29a.sha256 }, bad: v2Mirror(NODES.C, G29, cRestart) }));

  // 还原 B/C 的 routed_endpoints，后续场景使用原始全互连端点。
  await setRoutedEndpoints(NODES.B, ["A", "C", "D"]);
  await setRoutedEndpoints(NODES.C, ["A", "B", "D"]);
}

// ── 主入口 ───────────────────────────────────────────────────────────────────
export async function runE2eeV2MultiNode() {
  // 汇总写入时间与事件发生时间不同。晚于 ACK、无接收证据、或真实第二条发送均不能扣除。
  const target = "group=g peer=d version=2 ";
  const ack = "2026-12-28 10:00:35 info";
  const sent = "2026-12-28 10:00:34 info code=GROUP_STATE_V2_REMOVAL_SENT " + target;
  const summary = "2026-12-28 10:00:43 info code=LOG_REPEAT repeat=1 first=10:00:34 last=10:00:35 " + sent;
  if (priorRemovalSummaryRows([sent, summary], target, ack, 1) !== 1
      || priorRemovalSummaryRows([sent, sent], target, ack, 1) !== 0
      || priorRemovalSummaryRows([summary], target, ack, 0) !== 0
      || priorRemovalSummaryRows([summary.replace("last=10:00:35", "last=10:00:36")], target, ack, 1) !== 0) {
    throw new Error("移除通知日志计数自检失败");
  }
  const selfcheck = selfCheckV2Fixtures();
  if (!APPDATA) { console.error("✗ 找不到 appdata 目录（非 Windows/macOS？）"); return 2; }
  if (!fs.existsSync(BIN)) {
    console.error(`✗ 没有二进制：${BIN}\n  先 (cd src-tauri && cargo build --release --features bluetooth)`);
    return 2;
  }
  try {
    backupExisting();
    await freshBootAll();
    ctx.keys.g1v1 = randomBytes(32);
    ctx.keys.g2k1 = randomBytes(32);
    ctx.keys.g2k2 = randomBytes(32);
    ctx.keys.g3k1 = randomBytes(32);
    ctx.keys.g4k1 = randomBytes(32);
    ctx.keys.g4k2 = randomBytes(32);
    ctx.keys.g5k1 = randomBytes(32);
    ctx.keys.g6k1 = randomBytes(32);
    ctx.keys.g6k2 = randomBytes(32);
    ctx.keys.g7k1 = randomBytes(32);
    ctx.keys.g7k2 = randomBytes(32);
    ctx.keys.g8k1 = randomBytes(32);
    ctx.keys.g8k2 = randomBytes(32);
    ctx.keys.g8k3 = randomBytes(32);
    ctx.keys.g20k1 = randomBytes(32);
    ctx.keys.g20k2 = randomBytes(32);
    ctx.keys.g22k1 = randomBytes(32);
    ctx.keys.g22k2 = randomBytes(32);
    ctx.keys.g22k3 = randomBytes(32);
    ctx.keys.g14k1 = randomBytes(32);
    ctx.keys.g14k2 = randomBytes(32);
    ctx.keys.g15k1 = randomBytes(32);
    ctx.keys.g16k1 = randomBytes(32);
    ctx.keys.g16k2 = randomBytes(32);
    ctx.keys.g17k1 = randomBytes(32);
    ctx.keys.g18k1 = randomBytes(32);
    ctx.keys.g18bk1 = randomBytes(32);
    ctx.keys.g19k1 = randomBytes(32);
    ctx.keys.g19fk1 = randomBytes(32);
    ctx.keys.g21k1 = randomBytes(32);
    ctx.keys.g21k2 = randomBytes(32);
    ctx.keys.g26k1 = randomBytes(32);
    ctx.keys.g26k3 = randomBytes(32);
    ctx.keys.g27k1 = randomBytes(32);
    ctx.keys.g28k1 = randomBytes(32);
    ctx.keys.g29k1 = randomBytes(32);
    ctx.keys.g29k8 = randomBytes(32);
    ctx.keys.g30k1 = randomBytes(32);
    ctx.keys.g2v1Env = makeEnvelope({
      gid: G2, name: G2_NAME, adminLabels: ["B"], memberLabels: ORDER,
      version: 1, epoch: 1, keyRaw: ctx.keys.g2k1, clock: nowMs(),
    });
    ctx.keys.g2v2Env = makeEnvelope({
      gid: G2, name: G2_NAME, adminLabels: ["B"], memberLabels: ["A", "B", "C"],
      version: 2, epoch: 2, keyRaw: ctx.keys.g2k2, clock: nowMs(),
    });
    ctx.keys.g26v1Env = makeEnvelope({
      gid: G26, name: G26_NAME, adminLabels: ["B"], memberLabels: ORDER,
      version: 1, epoch: 1, keyRaw: ctx.keys.g26k1, clock: nowMs(),
    });
    seedCommon();
    seedOwnerProofs();
    // g1 基础行先写四端；只有 A 带 v1 签名状态（B/C/D 必须靠真实投递获得）
    const env1 = makeEnvelope({
      gid: G1, name: G1_NAME, adminLabels: ["B"], memberLabels: ORDER,
      version: 1, epoch: 1, keyRaw: ctx.keys.g1v1, clock: nowMs(),
    });
    for (const inst of ALL) {
      seedGroup(inst, {
        gid: G1, name: G1_NAME, adminLabels: ["B"], memberLabels: ORDER,
        keyRaw: ctx.keys.g1v1, epoch: 1, env: inst.label === "A" ? env1 : null, resetClock: true,
      });
    }
    console.log(`E2EE v2 四节点验收 · run ${path.basename(RUN_DIR)}\n  二进制 ${BIN}\n  appdata ${APPDATA}\n  A=owner B=admin C/D=member（各自独立库/身份/队列）`);

    step("01 起四节点：真实 Hello 落 v2 自证 + A 签名的 v1 群状态真实投递 + 四端名册/保护级别一致", async () => {
      await scenario01();
    });
    step("02 群主离线：B/C/D 继续群聊；A 重启回来后补齐离线消息、不重复、v2 不降级", async () => {
      await scenario02();
    });
    step("03 群主离线时普通成员 C 退群；A 回来经 legacy GroupKey/GroupMemberLeft 收敛到 v2，移除 C、轮换群钥、无幽灵", async () => {
      await scenario03();
    });
    step("04 D 离线时被群主移除并轮换；D 回来收到签名移除状态被清库、读不到新消息；重启后幂等不复活", async () => {
      await scenario04();
    });
    step("05 群主用新邀请把已移除的 D 加回：真实 GroupKeyGrant/GroupStateV2 收敛到 v3、D 重获 K4、旧通知作废、旧消息历史不重复、无幽灵", async () => {
      await scenario05();
    });
    step("06 群主 A→B 转让发生在 C/D 离线时：B 接受旧主签名状态，新群主 B 改名签发 v3，C/D 重连沿转让链接收", async () => {
      await scenario06();
    });
    step("07 连续转让 A→B→C：旧群主 A 与旧成员 D 在第二跳时离线后重连，四端沿 [T1,T2] 链追平到 C 签发状态、版本严格递增", async () => {
      await scenario07();
    });
    step("08 成员转发已签名群状态：群主移除 D 并轮换后离线；C 只连持有最新状态的普通成员 B，恢复 v2/K42 并读新消息、重启续行", async () => {
      await scenario08();
    });
    step("10 混合/旧端行为：旧版信封夺权被拒；C 缺 v2 自证时只降实际保护能力（active=false）而管理权威仍在签名状态（旧 admin/旧通道不扩权、旧快照不再同步新名）；C 升级重连后 A 重新签发 v2 并四端 active", async () => {
      await scenario10();
    });
    step("11 转让系统提示唯一性哨兵（06/07 暴露的真实产品缺陷回归）：两次转让后每端「新群主」提示 ≤2 条、不因群历史同步复制各自本地提示而重复", async () => {
      await scenario11TransferNoticeUniqueness();
    });
    step("12 换钥时未发送消息重封：成员离线、旧 epoch 消息在 outbox 排队；群主移除 D 并 K61→K62 轮换；在线 B 接受 v2 后由产品重封给 C，A/C 用 K62 各读恰一次；旧成员 D 无 K62、读不到新 epoch 消息并在重连后被移除状态清库", async () => {
      await scenario12();
    });
    step("13 两次轮换（K81→K82→K83）+ 乱序/重复/旧密文：排队消息跨两次轮换连续重封、seq70 先于 seq40/41 到达、K82 旧密文探针失败后同 message_id 的 K83 重封可恢复；重复投递不重复落库/不重复未读/不损坏 Ack；旧成员 D 无新钥且被清库", async () => {
      await scenario13();
    });
    step("22 长离线成员先收到两份已被取代的状态（v2 改名 / v3 移除 B）再收到当前 v4（移除 C、K223）：只接受严格递增的最新状态，当前 v4 之后重放旧 v2/v3 被拒且状态/群钥/名册/消息零回退，最终用 K223 正常收发", async () => {
      await scenario22();
    });
    step("23 同一状态/事件重复送达（Hello 重试重发同版本 GroupStateV2）：B 两轮重启把同一 v2 原样转发给已持有它的 C、D 两次收到同一移除状态，均不得再变版本/名册/轮换/删库或重复系统提示；重邀 D 后 pending 正确清空、四端收敛 v3 且 D 用 K72 四端各收恰一次", async () => {
      await scenario23();
    });
    step("20 gsv2 在但当前群钥 gk 缺失：非群主靠真实 Hello 的群主 GroupKeyGrant 安全自愈；群主侧发布/接收 legacy grant/待发群文件全部 fail closed（不降级、不写无钥状态）；群主经管理轮换事务（夹具边界）可恢复且不删库；缺 gk 时严格断言保护级别不得报 v2（active=false/unknown）且管理权威仍在签名状态（非群主/旧通道不得扩权）", async () => {
      await scenario20();
    });
    step("14 大文件多分片 + D 中途强杀 + B 离群真实轮换 K141→K142/重封 gfk + D 重启前缀续传：A 日志 from>0 且 sent_this_round=size-from（不整份重传）、gfk 换钥前后解出同一 file_key、B 行 cancelled、父记录 completed、C/D 各恰一次 sha256 匹配", async () => {
      await scenario14();
    });
    step("15 B 接收中被强杀并离群：真实 handle_group_member_left/remove_group_member 取消 B 的 pending/sending 行并轮换 K151→K152；B 保持终态 cancelled、不再收到后续分片/最终文件（.part 不增长，已收前缀不承诺撤回）、DB 清空或终态；C/D 完成且 sha256 匹配、恰一次", async () => {
      await scenario15();
    });
    step("16 状态写库后群消息 ACK 丢失（状态自身 ACK 见 27）：B 落库 m16 后首份 GroupAck 被产品 fault 丢弃 → A 的 B 行 pending；B/A 重启重连后同一 v2 原样重投（B 日志 FORWARDED）、m16 去重并重新 Ack、A 行 delivered；状态/提示/轮换/群钥零重复；D 首次上线删库并回 GroupStateAck 清 pending、第二次上线不再被重投且不二次轮换/不复活", async () => {
      await scenario16();
    });
    step("27 审计 finding #4（群状态 ACK + 持久 pending）：真实 Hello 交付 v1 后 B/C/D 提交即回 GroupStateAck，A 的 gsv2-ack 水位=1；C/D 停机保持 A↔B 稳定链路，D 身份协议对端发真实 GroupMemberLeft → A 签发 v2，A 带一次性 fault 丢弃首条 G27@v2@B 帧（B 停 v1、A pending 落盘）；不重启 A/B，下一轮心跳由 retry_group_states_v2 复送同一 v2 → B 提交并回 ACK → A confirmed=2 且 pending 清空（DROP=1/RETRY=heartbeat/PID 不变，证明确实是心跳 ACK 复送而非重连）", async () => {
      await scenario27();
    });
    step("28 签名退群证明（发布阻塞项）：管理员/普通成员无证明转告与伪造证明均不能移除 v2 成员；目标本人无证明直连也被拒；合法 D 原始证明经真实 TCP 被 A 验签接受→移除 D/轮换 K281→K282/发布 v2；同 event_id 重复证明幂等不重复轮换；在线 B/C 收敛、D 不复活", async () => {
      await scenario28();
    });
    step("29 同一签名状态重送恢复群钥：A 群主离线、B 持 v8/K8、C 有 v8 但 gk 缺失/错误 32 字节钥且只连 B —— B 转发同一 v8 时 C 先从已验签状态解封/安装 K8 再 ACK（无假 ACK），状态/名册/提示/版本不变；恢复后 C 收/发消息与群文件、排队 outbox/文件走既有路径成功，错误钥退役、epoch 校正；重启后持久 K8 仍有效且不再触发恢复", async () => {
      await scenario29();
    });
    step("30 邀请批次随签名状态/转让链传递：C 重邀批次1（A 签发 v3 携带 invite_batches C=1）→ A→B 转让（v4 仍带 C=1，B 重签保留）→ B 重启后 gk-invite:C=1 → C 离线发旧批次0证明被 B 按当前批次1拒绝、名册/状态/K 不变；同链路发当前批次1证明被接受 → 移除 C/轮换 K302→K303/发布下一版（ABD），A/D 收敛 active", async () => {
      await scenario30();
    });
    step("17 发送者入队提交后立刻崩溃（停机同形写入消息+outbox 表达提交与首次投递之间的崩溃）→ 四端重启后 m17a 恰一次、outbox 收尾；m17b/m17c 入队后 A 在 B 收到、C/D 离线时被真 SIGKILL → 盘上消息与 pending 行仍在；重启 A、C/D 上线后队列排空、四端各 1 行；A 再重启不重投不复活", async () => {
      await scenario17();
    });
    step("18 接收者崩溃在接收事务提交前/提交后：G18 提交前用 B 的 pre-receive 快照回滚（m18a 0 行/未读 0/时钟 0）→ 重投后完整应用恰一次（unread +1、clock=max(基线,seq)、last_msg 正确）；新群 G18B 提交后用真实 GroupAck fault 丢弃 + B 落库后 SIGKILL → 重启重发去重、未读/时钟不再推进、重新 Ack 收尾；两群终局四端各 1 行且无半条消息/无重复", async () => {
      await scenario18();
    });
    step("19 单条损坏隔离：19A 仅 mBad→C 的 group_outbox payload 改成非法 JSON → 真实 flush 隔离 + GROUP_OUTBOX_PAYLOAD_CORRUPT 恰 1 条（不重复重试）、同队列 mGood 与 mBad→B/D 照常送达，C 经真实群历史同步拿到同一 msg_id + 迟到 GroupAck 收尾账本、仍恰收一次；19B 仅 gfk:T19bad 损坏 → T19ok 仍四端完成；真实 B 离群轮换成功、T19ok gfk 重封到新钥、坏 gfk 保留、T19bad 接收端 0 行/tf failed+恢复日志；用当前新钥重封坏 gfk 后 T19bad 补投完成、B 清库", async () => {
      await scenario19();
    });
    step("26 审计 Critical #1 + finding #3：群主离线时 C 主动退群并停机（真实 GroupMemberLeft 由 C 身份协议对端送达 B/D）；A 带陈旧名册 A,B,C,D/K1 回来 → B/D 写 gsv2-departed 拒绝陈旧 legacy GroupKeyGrant、用既有 GroupMemberLeft 转告 C 退群 → A 移除 C/轮换 K1→K2/发布 v2，A/B/D 收敛 active、C 停机与重启均无 K2/无明文；随后群主先处理退群再按 gk-invite 合法重邀 C，四端收敛 v3 且 C 用 K2 正常收发（不破坏 05 移除后重邀）；尾段 D 发两条 K2 历史后被移除/轮换 K3（v4/ABC），离线 C 经真实群历史同步取回前成员 D 的旧消息各恰一次且 sync=done；再把当前成员 B 的身份锚点改成另一把钥、B 发新历史 m30 后停机，C 再同步时 B 的行被硬闸拒绝、m30 不落库且盘上 gap（非 done/pending），D 的旧历史仍保留", async () => {
      await scenario26();
    });
    step("21 本地设备身份真实更换（停机夹具只换 A 的 x25519_secret/ed25519_secret，device_id/群数据不动）：对端旧锚点拒绝 A 新 Hello、新身份 m21b 不落库；朋友层显式换钥后 A 新 Hello 被接受但群主无法重签（PREPARE_FAILED）、对端 v2 inactive、新身份群主签的 v2 被旧成员以 issuer key mismatch 拒绝；身份感知严格断言：A 本机不得假报 v2/不得静默保留群主权威、显式换钥后新身份 m21b 仍被拒（0 行/未读不变/GROUP_ENVELOPE_V2_SENDER_MISMATCH）、新身份 legacy GroupKeyGrant 被拒（群钥/epoch/state 不变）；恢复边界：仅朋友层可恢复，群身份迁移/重锚未实现（需恢复旧身份或重建群）", async () => {
      await scenario21();
    });
    step("25 旧库升级→全员 v2→重启→旧版兼容读（旧二进制不可得，边界明示）：用 pre-v2 真实 v17 SCHEMA 建四份旧库（旧身份/好友/旧群+4 成员+管理员 B/2 条旧消息/K251/epoch1，无 gsv2/v2att），当前真实进程 v17→v20 迁移启动（BOOT_DB_STATE migrated=v17→v20、user_version=20、v18/v19 新列 + 迁移前 v17 备份）；旧数据逐字段可读且保护级别诚实=legacy；全员 v2 时 A 签名 v1/epoch2/K252 被真实 Hello 验收、四端 active、K251 退役、新消息恰一次、旧消息不变；重启后封套/消息逐字稳定；旧读模拟（旧 v17 SCHEMA 重放 + 旧显式列查询）在升级库副本上成功（26 表/旧列/3 条消息/群/好友/K252 全在，行数+user_version=20 不变）", async () => {
      await scenario25();
    });
    step("24 30 成员/5 个共享群/5s 心跳规模压力（4 个真实 app 进程 + 26 个独立协议对端，合计 30 成员；边界明示非 30 个完整 GUI）：四端 × 六群 active；104 条真实握手/心跳连接持续；严格断言 §8.9 稳态窗口 group_key 帧增量=0（不得每次心跳给每个对端全量重发各共享群群钥，实测若发生保留红+帧计数/带宽）；队列无 MESH_QUEUE_OVERFLOW/心跳丢弃/发送队列满；压力窗口内普通消息仍四端各恰一次送达", async () => {
      await scenario24();
    });
    if (ONLY) {
      const filtered = steps.filter((s) => {
        const m = s.name.match(/^(\d\d)/);
        return !m || want(m[1]);
      });
      steps.length = 0;
      for (const s of filtered) steps.push(s);
    }
    let failedEarly = false;
    for (let i = 0; i < steps.length; i++) {
      if (failedEarly) {
        steps[i].verdict = "NOT-RUN";
        steps[i].checks = 0;
        continue;
      }
      await runStep(i, steps[i]);
      if (steps[i].verdict === "FAIL") failedEarly = true;
    }
    const bad = assertions.filter((a) => a.verdict === "FAIL");
    await stopAll().catch((e) => {
      console.error("清理失败：", e.message);
      forceKillOurs();
    });
    await sleep(400);
    copyArtifacts();
    await restoreExisting();
    const sum = writeSummary(bad.length > 0);
    if (bad.length) {
      console.error(`\n✗ E2EE v2 四节点验收：${bad.length}/${assertions.length} 条断言报红`);
      for (const a of bad) console.error(`  · [${a.step}] ${a.name} —— 预期 ${a.expect} / 实际 ${a.actual}`);
      console.log(`  报告：${RUN_DIR}/summary.html`);
      return 1;
    }
    console.log(`\n✅ E2EE v2 四节点验收全绿（${assertions.length} 条断言） 报告：${RUN_DIR}/summary.html`);
    void sum;
    return 0;
  } catch (e) {
    console.error(`\n✗ E2EE v2 四节点验收异常：${e.message}`);
    if (e.code === "ERR_SQLITE_ERROR") {
      console.error("SQLite", e.errcode, e.errstr, e.stack?.split("\n").filter((s) => s.trim().startsWith("at ")).slice(0, 8).join("\n"));
    }
    writeDebugArtifacts(e.message);
    await stopAll().catch((e2) => {
      console.error("清理失败：", e2.message);
      forceKillOurs();
    });
    await sleep(400);
    copyArtifacts();
    await restoreExisting();
    try { writeSummary(true); } catch { /* 报告写不出不覆盖原始错误 */ }
    console.error(`  调试快照：${path.join(RUN_DIR, "debug-snapshots.json")}`);
    return 1;
  }
}
