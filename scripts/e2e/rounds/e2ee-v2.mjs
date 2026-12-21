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
import path from "node:path";
import { spawnSync } from "node:child_process";
import { createDecipheriv, createHash, randomBytes } from "node:crypto";
import {
  APPDATA, BIN, ROOT, RUN_DIR, S, TCP_BASE, assertions, bootBaseOf, buildGroupEnvelope,
  check, ed25519Priv, launch, moveFile, noteId, nowMs, openDb, procs, readIdentity, runStep,
  seed, sleep, step, steps, stopAll, stopOne, tcpOpen, waitFor,
} from "../core.mjs";
import { BOOT_LINE, bootReady, countLog, countLogFields, readLogTail } from "../../e2e-logtail.mjs";
import {
  buildOwnerGroupState, readNodeCrypto, signMemberAttestation, verifyGroupStateEnvelope,
  selfCheckV2Fixtures,
} from "../e2ee-v2-fixtures.mjs";

const ORDER = ["A", "B", "C", "D"];
const ROLE = { A: "owner", B: "admin", C: "member", D: "member" };
const G1 = "g-e2e-v2-multi";
const G1_NAME = "E2E-V2-Multi";
const G2 = "g-e2e-v2-rot";
const G2_NAME = "E2E-V2-Rot";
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
function dbAll(inst, sql, params = []) {
  const db = openDb(inst.db, true);
  try { return db.prepare(sql).all(...params); } finally { db.close(); }
}
function dbOne(inst, sql, params = []) {
  const db = openDb(inst.db, true);
  try { return db.prepare(sql).get(...params) ?? null; } finally { db.close(); }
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

/// 某一端关于某个群的**只读现场**：名册/creator/管理员/已接受状态/群钥/epoch/下限/v2 自证/消息。
function snap(inst, gid) {
  const db = openDb(inst.db, true);
  try {
    const group = db.prepare("SELECT id,name,creator FROM groups WHERE id=?1").get(gid) ?? null;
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
      epochRaw, floor, left, pendingByPeer, v2att, friends, conv, msgs, outbox, retiredKeys,
    };
  } finally { db.close(); }
}

/// `db::group_v2_active` 的只读镜像（判据是 DB 里的真事实，不调用产品函数）。
/// 任何一项不吻合都要把原因写进 `why`，失败时能从 actual 里看出是哪一端哪一格。
function v2Mirror(inst, gid, s = snap(inst, gid)) {
  const why = [];
  if (!s.group) return { active: false, why: ["no group row"] };
  if (!s.state) return { active: false, why: [`no gsv2 setting${s.stateError ? ` (${s.stateError})` : ""}`] };
  const st = s.state?.state;
  if (!st) return { active: false, why: ["gsv2 state missing .state"] };
  const sorted = (a) => [...a].sort().join(",");
  if (sorted(st.members) !== sorted(s.members)) why.push(`members state=[${st.members}] row=[${s.members}]`);
  if (sorted(st.admins) !== sorted(s.admins)) why.push(`admins state=[${st.admins}] row=[${s.admins}]`);
  if (st.creator !== s.group.creator) why.push(`creator state=${st.creator} row=${s.group.creator}`);
  if (st.name !== s.group.name) why.push(`name state=${st.name} row=${s.group.name}`);
  if (Number(st.key_epoch) !== s.epoch) why.push(`key_epoch state=${st.key_epoch} epoch=${s.epoch}`);
  if (sorted((st.v2_members ?? []).map((a) => a.device_id)) !== sorted(st.members)) why.push("v2_members set != members");
  if ((st.v2_members ?? []).some((a) => a.version !== 1)) why.push("v2_members version != 1");
  if (!st.members.includes(ctx.crypto[inst.label].deviceId)) why.push("me not in state.members");
  if (!verifyGroupStateEnvelope(s.state)) why.push("envelope signature invalid");
  for (const member of s.members) {
    if (member === ctx.crypto[inst.label].deviceId) {
      if (!(st.v2_members ?? []).some((a) => a.device_id === member)) why.push("self proof missing");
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

function makeEnvelope({ gid, name, ownerLabel = "A", adminLabels, memberLabels, version, epoch, keyRaw, clock }) {
  const owner = ctx.crypto[ownerLabel];
  return buildOwnerGroupState({
    groupId: gid, name, creator: owner.deviceId,
    admins: adminLabels.map((l) => ctx.crypto[l].deviceId),
    members: memberLabels.map((l) => ctx.crypto[l].deviceId),
    stateVersion: version, keyEpoch: epoch, groupKey: keyRaw,
    owner: { ...owner, memberNodes: ctx.nodeByRuntime },
    attestations: Object.values(ctx.attsById), clock,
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
function retiredMarker(inst, gid, keyRaw) {
  return setting(inst, `gk-retired:${gid}:${sha256Hex(keyRaw.toString("base64"))}`) !== null;
}
function sha256Hex(s) {
  // 与 db/groups.rs 的 sha256_hex 同口径：对 base64 文本的 UTF-8 字节哈希。
  return createHash("sha256").update(s, "utf8").digest("hex");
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
async function seedGroupMessage({ senderLabel, gid, name, ownerLabel = "A", memberLabels, keyRaw, seq, content }) {
  const senderInst = NODES[senderLabel];
  const senderCrypto = ctx.crypto[senderLabel];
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
  return { msgId: env.messageId, content, senderLabel, recipients, seq, payloadB64 };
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

async function bootWait(inst, prefix = "") {
  await waitFor(() => tcpOpen(inst.port), 60_000, `${prefix}${inst.label} TCP ${inst.port} 可连`);
  await waitFor(() => bootReady(inst.log, bootBaseOf.get(inst.n), BOOT_LINE), 30_000, `${prefix}${inst.label} 打出 boot 完成行`);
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
    scenarios: { g1: G1, g2: G2 },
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
  const expectM1 = LIE ? `${m1.content}-LIE` : m1.content;
  check("01 A 发的群消息在四端各恰一行且明文/发送者/会话正确（不丢不重不串）",
    allM1.every(({ rows }) => rows.length === 1 && rows[0].content === expectM1
      && rows[0].sender_id === ctx.crypto.A.deviceId && rows[0].conv_id === `group:${G1}`),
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

/// 模拟 `leave_group` 在 C 本地已完成：删群/删历史/删群钥/记 gk-left 与退役钥/抬 gsv2-floor。
/// （命令本体是 Tauri IPC，进程外没有入口 —— 这是本轮明确记下的夹具边界。）
function seedDepartedC() {
  const c = NODES.C;
  const oldFingerprint = sha256Hex(ctx.keys.g1v1.toString("base64"));
  seed(c.db, (db) => {
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(`gk-left:${G1}`, ctx.crypto.A.deviceId);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,'1')").run(`gk-retired:${G1}:${oldFingerprint}`);
    db.prepare("DELETE FROM settings WHERE key=?1").run(`gk:${G1}`);
    db.prepare("DELETE FROM settings WHERE key IN (?1,?2)").run(`gsv2:${G1}`, `gsv2-xfer:${G1}`);
    db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,'1')").run(`gsv2-floor:${G1}`);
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
  const cLogTail = readLogTail(NODES.C.log, 4000);
  const cSawNoPlain = countLogFields(NODES.C.log, `已放行补发重入 msg=${m5.msgId}`, { reason: "no_plaintext" });
  const cSawAny = countLog(NODES.C.log, m5.msgId);
  check("03 轮换后新消息（K2）在 A/B/D 各恰一行；C 即使经转发收到密文也解不开（日志 reason=no_plaintext）、库里无该行、无明文",
    rowsOf(NODES.A, m5.msgId).length === 1 && rowsOf(NODES.D, m5.msgId).length === 1
      && rowsOf(NODES.B, m5.msgId).length === 1 && rowsOf(NODES.A, m5.msgId)[0].content === m5.content
      && cRowsM5.length === 0 && cSawNoPlain === cSawAny && !cLogTail.includes(m5.content),
    "A/B/D 各 1 行；C 0 行 / 凡看到该 msg 必是 no_plaintext / 无明文",
    JSON.stringify({ A: rowsOf(NODES.A, m5.msgId).length, B: rowsOf(NODES.B, m5.msgId).length, D: rowsOf(NODES.D, m5.msgId).length, C: cRowsM5.length, cSawAny, cNoPlain: cSawNoPlain, cHasPlain: cLogTail.includes(m5.content) }));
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
  check("04 移除通知由 A 的 Hello 臂重投（日志 GROUP_STATE_V2_REMOVAL_SENT 命中 g2/D/version=2），且 A 按设计保留 pending（无回执帧）",
    countLogFields(NODES.A.log, "code=GROUP_STATE_V2_REMOVAL_SENT", { group: G2, peer: ctx.crypto.D.deviceId, version: "2" }) >= 1
      && JSON.stringify(snap(NODES.A, G2).pendingByPeer.D) === JSON.stringify([G2]),
    "A 日志 ≥1 条 SENT(g2,D,v2)；pending 仍=[g2]",
    JSON.stringify({ sent: countLogFields(NODES.A.log, "code=GROUP_STATE_V2_REMOVAL_SENT", { group: G2, peer: ctx.crypto.D.deviceId, version: "2" }), pending: snap(NODES.A, G2).pendingByPeer.D }));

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
  const dLog = readLogTail(NODES.D.log, 4000);
  const dSawNoPlain = countLogFields(NODES.D.log, `已放行补发重入 msg=${m6.msgId}`, { reason: "no_plaintext" });
  const dSawAny = countLog(NODES.D.log, m6.msgId);
  check("04 移除后的新消息（K4）在 A/B/C 各恰一行；D 即使经转发收到密文也解不开（no_plaintext）、库无该行、无 K4、无明文",
    rowsOf(NODES.A, m6.msgId).length === 1 && rowsOf(NODES.C, m6.msgId).length === 1
      && rowsOf(NODES.B, m6.msgId).length === 1 && rowsOf(NODES.A, m6.msgId)[0].content === m6.content
      && dRowsM6.length === 0 && snap(NODES.D, G2).gk === null
      && dSawNoPlain === dSawAny && !dLog.includes(m6.content),
    "A/B/C 各 1 行；D 0 行 / 无 K4 / 凡看到该 msg 必是 no_plaintext / 无明文",
    JSON.stringify({ A: rowsOf(NODES.A, m6.msgId).length, B: rowsOf(NODES.B, m6.msgId).length, C: rowsOf(NODES.C, m6.msgId).length, D: dRowsM6.length, Dgk: snap(NODES.D, G2).gk, dSawAny, dNoPlain: dSawNoPlain, dHasPlain: dLog.includes(m6.content) }));
  check("04 轮换生效的密码学自证：旧群钥 K3 解不开 m6 的密文，新群钥 K4 解得开且明文一致（D 的 K3 已退役/无 K4）",
    openGroupPayload(ctx.keys.g2k1, m6.payloadB64) === null
      && JSON.parse(openGroupPayload(ctx.keys.g2k2, m6.payloadB64) ?? "null")?.content === m6.content
      && retiredMarker(NODES.D, G2, ctx.keys.g2k1) && snap(NODES.D, G2).gk === null,
    "K3→null；K4→明文；D 无当前群钥",
    JSON.stringify({ k3: openGroupPayload(ctx.keys.g2k1, m6.payloadB64), k4: openGroupPayload(ctx.keys.g2k2, m6.payloadB64)?.slice(0, 16), dGk: snap(NODES.D, G2).gk }));

  // 重启续行：A 重启后 pending 仍在、Hello 再次重投；D 已是无群状态 → 幂等拒绝，不复活幽灵
  await stopOne(NODES.A);
  const pendingAfterStop = snap(NODES.A, G2).pendingByPeer.D;
  launch(NODES.A);
  await bootWait(NODES.A, "04 A 重启 ");
  await waitFor(() => countLogFields(NODES.D.log, "code=GROUP_STATE_V2_REMOVAL_REJECTED", { group: G2, sender: ctx.crypto.A.deviceId }) >= 1,
    60_000, "04 A 重启后重投移除状态，D 已无锚点 ⇒ 幂等拒绝（GROUP_STATE_V2_REMOVAL_REJECTED）");
  await sleep(800);
  const dAfter = snap(NODES.D, G2);
  check("04 A 重启后 gsv2-left-pending:D 仍在；重复投递被 D 幂等拒绝，D 仍无群无钥、floor=2（不复活幽灵）",
    JSON.stringify(pendingAfterStop) === JSON.stringify([G2])
      && JSON.stringify(snap(NODES.A, G2).pendingByPeer.D) === JSON.stringify([G2])
      && dAfter.group === null && dAfter.gk === null && dAfter.state === null && dAfter.floor === "2"
      && countLogFields(NODES.D.log, "code=GROUP_STATE_V2_REMOVAL_REJECTED", { group: G2, sender: ctx.crypto.A.deviceId }) >= 1,
    "pending=[g2]；D 日志有 REJECTED、DB 仍删除且 floor=2",
    JSON.stringify({ pendingAfterStop, pendingNow: snap(NODES.A, G2).pendingByPeer.D, rejected: countLogFields(NODES.D.log, "code=GROUP_STATE_V2_REMOVAL_REJECTED", { group: G2, sender: ctx.crypto.A.deviceId }), D: brief(dAfter) }));
  check("04 A 重启后 A/B/C 仍 active 且 state_version=2/K4，新消息 m6 不重复",
    ["A", "B", "C"].every((l) => {
      const s = snap(NODES[l], G2);
      return v2Mirror(NODES[l], G2, s).active && s.state?.state?.state_version === 2
        && s.gk === ctx.keys.g2k2.toString("base64") && rowsOf(NODES[l], m6.msgId).length === 1;
    }),
    "A/B/C active v2、K4、m6 各 1 行",
    JSON.stringify({ bad: allActive(G2, ["A", "B", "C"]), counts: ["A", "B", "C"].map((l) => [l, rowsOf(NODES[l], m6.msgId).length]) }));
}

// ── 主入口 ───────────────────────────────────────────────────────────────────
export async function runE2eeV2MultiNode() {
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
    ctx.keys.g2v1Env = makeEnvelope({
      gid: G2, name: G2_NAME, adminLabels: ["B"], memberLabels: ORDER,
      version: 1, epoch: 1, keyRaw: ctx.keys.g2k1, clock: nowMs(),
    });
    ctx.keys.g2v2Env = makeEnvelope({
      gid: G2, name: G2_NAME, adminLabels: ["B"], memberLabels: ["A", "B", "C"],
      version: 2, epoch: 2, keyRaw: ctx.keys.g2k2, clock: nowMs(),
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
