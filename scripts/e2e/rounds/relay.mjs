#!/usr/bin/env node
// 职责边界：公网中转（ADR-0020）的**真实多进程**回归轮。
//
// 拓扑（全部 127.0.0.1，但 A 的 LAN/BT 显式关闭，C 不配置中转）：
//   A --(公网中转 TCP, 模拟 GSRL1 服务器)--> B --(LAN TCP)--> C
// 目标：
//   1. A/B 两端都主动连模拟中转、配对后完成 V2 会话握手（修复前 invalid v2 handshake）。
//   2. A↔B 单聊文本 + Ack；A→B→C / C→B→A 跨跳消息 + Ack；A→B 文件落盘且 SHA 一致。
//   3. 反例：中转关闭时 A/B 不通；重新开启自动恢复；B 退出后 A/C 不通，B 恢复后自动恢复；
//      中转服务器重启后 A/B 重新建链。
//   4. 通过日志里的真实 `path=relay` / `path=lan` 与无 A-C 直连记录证明流量确实走预期路径。
//
// 边界：本轮的发送侧素材一部分来自停机 SQLite 预置（outbox 跨跳信封按协议线格式由 Node
// 独立签名/加密），消息的入队补发、中转配对、V2 握手、mesh 转发、落库与回执全部由生产进程
// 自己完成。完整 UI/群文件/30 好友压力不在本轮内。
export const MODE = "RELAY";

import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import {
  createCipheriv, createHash, createPrivateKey, createPublicKey, diffieHellman,
  randomBytes, randomUUID, sign,
} from "node:crypto";
import {
  APPDATA, BIN, PKCS8, RUN_DIR, TCP_BASE, assertions, bootBaseOf, check, ed25519Priv,
  launch, nowMs, openDb, procs, readIdentity, runStep, sleep, step, steps,
  stopAll, stopOne, waitFor,
} from "../core.mjs";
import { BOOT_LINE, bootReady, countLog } from "../../e2e-logtail.mjs";

const ORDER = ["A", "B", "C"];
const RELAY_PORT = 60193;
const TOKEN = "e2e-relay-token-0123456789";
const RUN_TAG = randomBytes(3).toString("hex");

function nodeDef(n, label) {
  return {
    n,
    label,
    port: TCP_BASE + n * 10,
    db: path.join(APPDATA, `gosslan-${n}.db`),
    log: path.join(APPDATA, "logs", `gosslan-${n}.log`),
  };
}
const NODES = { A: nodeDef(11, "A"), B: nodeDef(12, "B"), C: nodeDef(13, "C") };
const ALL = ORDER.map((l) => NODES[l]);
const recvDir = (label) => path.join(RUN_DIR, "relay-recv", label);
const launchNode = (inst) => launch(inst, { GOSSLAN_AUTOSTART: "0", GOSSLAN_E2E_LOOPBACK: "1" });

let ctx = { identities: {}, relay: null };

// ── 模拟 GSRL1 盲中继：只读首行、按同一通道哈希配对、随后逐字节双向搬运 ──────────
class MockRelay {
  constructor(port, token) {
    this.port = port;
    this.token = token;
    this.waiting = new Map();
    this.sockets = new Set();
    this.pairs = 0;
    this.accepted = 0;
    this.rejected = 0;
    this.pairLog = [];
  }
  start() {
    return new Promise((resolve, reject) => {
      this.server = net.createServer((socket) => this.onConn(socket));
      this.server.once("error", reject);
      this.server.listen(this.port, "127.0.0.1", () => resolve());
    });
  }
  onConn(socket) {
    this.sockets.add(socket);
    socket.on("close", () => this.sockets.delete(socket));
    let headerDone = false;
    let buf = Buffer.alloc(0);
    const onData = (chunk) => {
      if (headerDone) return;
      buf = Buffer.concat([buf, chunk]);
      const nl = buf.indexOf(0x0a);
      if (nl < 0) {
        if (buf.length > 512) {
          this.rejected++;
          socket.destroy();
        }
        return;
      }
      headerDone = true;
      socket.off("data", onData);
      const line = buf.subarray(0, nl).toString("utf8");
      const leftover = buf.subarray(nl + 1);
      const parts = line.split(" ");
      if (parts.length !== 3 || parts[0] !== "GSRL1" || parts[1] !== this.token
          || !/^[0-9a-f]{64}$/.test(parts[2] ?? "")) {
        this.rejected++;
        socket.destroy();
        return;
      }
      this.accepted++;
      const ch = parts[2];
      socket.pause();
      const other = this.waiting.get(ch);
      if (other) {
        this.waiting.delete(ch);
        clearTimeout(other.timer);
        this.pairs++;
        this.pairLog.push({ ch: ch.slice(0, 8), at: nowMs() });
        if (other.leftover.length) socket.write(other.leftover);
        if (leftover.length) other.socket.write(leftover);
        other.socket.pipe(socket);
        socket.pipe(other.socket);
        const drop = () => {
          for (const s of [socket, other.socket]) {
            if (!s.destroyed) s.destroy();
          }
        };
        socket.on("close", drop);
        other.socket.on("close", drop);
        socket.on("error", drop);
        other.socket.on("error", drop);
        socket.resume();
        other.socket.resume();
        return;
      }
      const entry = {
        socket,
        leftover,
        timer: setTimeout(() => {
          if (this.waiting.get(ch) === entry) this.waiting.delete(ch);
          socket.destroy();
        }, 30_000),
      };
      this.waiting.set(ch, entry);
      socket.on("close", () => {
        if (this.waiting.get(ch) === entry) {
          this.waiting.delete(ch);
          clearTimeout(entry.timer);
        }
      });
      socket.on("error", () => {});
    };
    socket.on("data", onData);
    socket.on("error", () => {});
  }
  async stop() {
    for (const e of this.waiting.values()) clearTimeout(e.timer);
    this.waiting.clear();
    for (const s of this.sockets) {
      if (!s.destroyed) s.destroy();
    }
    this.sockets.clear();
    if (!this.server) return;
    await new Promise((resolve) => this.server.close(() => resolve()));
    this.server = null;
  }
}

// ── DB 辅助 ───────────────────────────────────────────────────────────────────
function openRetry(file, readOnly = false) {
  for (let attempt = 0; ; attempt++) {
    const db = openDb(file, readOnly);
    try {
      db.exec("PRAGMA busy_timeout=5000");
      if (!readOnly) db.exec("BEGIN IMMEDIATE; ROLLBACK;");
      return db;
    } catch (e) {
      db.close();
      if (process.platform !== "win32" || e.errcode !== 1546 || attempt >= 3) throw e;
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 50 * (attempt + 1));
    }
  }
}
/// 应用可能正在运行（WAL 允许并发写）：用 busy_timeout + 显式事务写入，不抢
/// `wal_checkpoint(TRUNCATE)`。测试里的消息/文件队列预置都走这里。
function seedLive(inst, fn) {
  const db = openRetry(inst.db);
  try {
    db.exec("BEGIN IMMEDIATE");
    fn(db);
    db.exec("COMMIT");
  } catch (e) {
    try { db.exec("ROLLBACK"); } catch { /* 已回滚 */ }
    throw e;
  } finally {
    db.close();
  }
}
function qAll(inst, sql, params = []) {
  const db = openRetry(inst.db, true);
  try { return db.prepare(sql).all(...params); } finally { db.close(); }
}
function qOne(inst, sql, params = []) {
  const db = openRetry(inst.db, true);
  try { return db.prepare(sql).get(...params) ?? null; } finally { db.close(); }
}
function settingOf(inst, key) {
  return qOne(inst, "SELECT value FROM settings WHERE key=?1", [key])?.value ?? null;
}
function setSettings(inst, entries) {
  seedLive(inst, (db) => {
    for (const [k, v] of Object.entries(entries)) {
      db.prepare("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)").run(k, v);
    }
  });
}
function seedFriends(inst, peers) {
  seedLive(inst, (db) => {
    for (const p of peers) {
      db.prepare("DELETE FROM friends WHERE device_id=?1").run(p.runtimeId);
      db.prepare(
        `INSERT INTO friends(device_id,nickname,avatar,x25519_pubkey,ed25519_pubkey,added_at)
         VALUES(?1,?2,NULL,?3,?4,?5)`,
      ).run(p.runtimeId, `relay-${p.label}`, p.x25519Pub, p.ed25519Pub, Date.now());
    }
  });
}
function msgRows(inst, msgId) {
  return qAll(inst, "SELECT msg_id,content,sender_id,receiver_id,status FROM messages WHERE msg_id=?1", [msgId]);
}
function outboxLeft(inst, msgId) {
  return qOne(inst, "SELECT COUNT(*) c FROM outbox WHERE msg_id=?1", [msgId]).c;
}

async function bootWait(inst, prefix = "") {
  await waitFor(
    () => bootReady(inst.log, bootBaseOf.get(inst.n), BOOT_LINE),
    60_000,
    `${prefix}${inst.label} 打出 boot 完成行`,
  );
}

// ── 跨跳消息夹具：按生产协议签名+单聊 E2EE 密封，存进 outbox.relay 由真进程补发 ──────
function privKey(kind, secretB64) {
  return createPrivateKey({
    key: Buffer.concat([Buffer.from(PKCS8[kind], "hex"), Buffer.from(secretB64, "base64")]),
    format: "der",
    type: "pkcs8",
  });
}
function x25519PublicKey(b64) {
  return createPublicKey({
    key: Buffer.concat([Buffer.from("302a300506032b656e032100", "hex"), Buffer.from(b64, "base64")]),
    format: "der",
    type: "spki",
  });
}
function buildChatEnvelope(senderInst, recipient, content, ts) {
  const xSec = settingOf(senderInst, "x25519_secret");
  const eSec = settingOf(senderInst, "ed25519_secret");
  if (!xSec || !eSec) throw new Error(`${senderInst.label} 缺身份密钥`);
  const sender = ctx.identities[senderInst.label];
  const shared = diffieHellman({
    privateKey: privKey("x25519", xSec),
    publicKey: x25519PublicKey(recipient.x25519Pub),
  });
  const plain = JSON.stringify({ kind: "text", content });
  const iv = randomBytes(12);
  const cipher = createCipheriv("chacha20-poly1305", shared, iv, { authTagLength: 16 });
  const sealed = Buffer.concat([
    cipher.update(Buffer.from(plain, "utf8")),
    cipher.final(),
    cipher.getAuthTag(),
  ]);
  const payload = Buffer.concat([iv, sealed]).toString("base64");
  const nonce = randomUUID();
  const messageId = createHash("sha256")
    .update(Buffer.concat([
      Buffer.from(sender.runtimeId, "utf8"),
      Buffer.from(nonce, "utf8"),
      Buffer.from(payload, "utf8"),
    ]))
    .digest("hex");
  const signing = JSON.stringify([
    messageId, sender.runtimeId, nonce, sender.x25519Pub, sender.ed25519Pub,
    "chat", null, null, null, [], payload, ts, 1, true, recipient.runtimeId,
  ]);
  const env = {
    message_id: messageId,
    sender_id: sender.runtimeId,
    nonce,
    sender_pubkey: sender.x25519Pub,
    sender_ed25519: sender.ed25519Pub,
    sender_sig: sign(null, Buffer.from(signing, "utf8"), ed25519Priv(senderInst)).toString("base64"),
    ttl: 6,
    kind: "chat",
    group_id: null,
    group_name: null,
    group_creator: null,
    group_members: [],
    payload,
    ts,
    seq: 1,
    encrypted: true,
    target: recipient.runtimeId,
  };
  return { messageId, env };
}

function seedDirectChat(senderLabel, recipientLabel, msgId, content) {
  const sender = NODES[senderLabel];
  const senderId = rid(senderLabel);
  const recipientId = rid(recipientLabel);
  const ts = nowMs();
  seedLive(sender, (db) => {
    db.prepare("DELETE FROM messages WHERE msg_id=?1").run(msgId);
    db.prepare("DELETE FROM outbox WHERE msg_id=?1").run(msgId);
    db.prepare(
      `INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts,seq,status)
       VALUES(?1,?2,?3,?4,'text',?5,?6,1,'sending')`,
    ).run(msgId, recipientId, senderId, recipientId, content, ts);
    const payload = JSON.stringify({
      type: "chat_message",
      msg_id: msgId,
      from: senderId,
      to: recipientId,
      kind: "text",
      content: "enc1:harness-placeholder",
      ts,
      seq: 1,
    });
    db.prepare("INSERT INTO outbox(msg_id,peer_id,payload,created_at) VALUES(?1,?2,?3,?4)")
      .run(msgId, recipientId, payload, ts);
  });
  return msgId;
}

function seedCrossChat(senderLabel, recipientLabel, content) {
  const sender = NODES[senderLabel];
  const senderId = rid(senderLabel);
  const recipient = ctx.identities[recipientLabel];
  const ts = nowMs();
  const { messageId, env } = buildChatEnvelope(sender, recipient, content, ts);
  const direct = {
    type: "chat_message",
    msg_id: messageId,
    from: senderId,
    to: recipient.runtimeId,
    kind: "text",
    content: "enc1:harness-placeholder",
    ts,
    seq: 1,
  };
  const payload = JSON.stringify({ direct, relay: env });
  seedLive(sender, (db) => {
    db.prepare("DELETE FROM messages WHERE msg_id=?1").run(messageId);
    db.prepare("DELETE FROM outbox WHERE msg_id=?1").run(messageId);
    db.prepare(
      `INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts,seq,status)
       VALUES(?1,?2,?3,?4,'text',?5,?6,1,'sending')`,
    ).run(messageId, recipient.runtimeId, senderId, recipient.runtimeId, content, ts);
    db.prepare("INSERT INTO outbox(msg_id,peer_id,payload,created_at) VALUES(?1,?2,?3,?4)")
      .run(messageId, recipient.runtimeId, payload, ts);
  });
  return messageId;
}

async function waitMessage(inst, msgId, content, ms = 75_000, what = "") {
  await waitFor(
    () => msgRows(inst, msgId).some((r) => r.content === content),
    ms,
    `${what || inst.label} 收到 ${msgId}`,
  );
  return msgRows(inst, msgId);
}

function relayLinkCount(side, peer) {
  return countLog(NODES[side].log, `建链 peer=${rid(peer)} path=relay`);
}

function rid(label) {
  return ctx.identities[label]?.runtimeId ?? "";
}

async function waitRelayLink(side, peer, minCount = 1, ms = 75_000) {
  await waitFor(
    () => relayLinkCount(side, peer) >= minCount,
    ms,
    `${side} 建链 ${peer} path=relay（第 ${minCount} 次）`,
  );
}

// 独占空实例号，已有库（含 WAL/SHM）一律拒绝动。只清理由本轮独占创建的库。
const reserved = [];
function reserveInstances() {
  fs.mkdirSync(RUN_DIR, { recursive: true });
  for (const { db } of ALL) {
    for (const suffix of ["-wal", "-shm", "-journal"]) {
      if (fs.existsSync(db + suffix)) throw new Error("已有测试实例文件：" + db + suffix);
    }
    fs.closeSync(fs.openSync(db, "wx"));
    reserved.push(db);
  }
}
function releaseInstances() {
  for (const db of reserved) {
    for (const suffix of ["-wal", "-shm", "-journal", ""]) fs.rmSync(db + suffix, { force: true });
  }
}

function relayIdleFor(label) {
  // 供断言/报告：A 的 LAN 关闭，C 未配中继；任何 A-C 的建链都说明测试串了路径。
  return { label, lan: settingOf(NODES[label], "lan_enabled"), relay: settingOf(NODES[label], "relay_enabled") };
}

export async function runRelayRound() {
  if (!APPDATA) {
    console.error("✗ 找不到 appdata 目录（非 Windows/macOS？）");
    return 2;
  }
  if (!fs.existsSync(BIN)) {
    console.error(`✗ 没有二进制：${BIN}\n  先 (cd src-tauri && cargo build --release --features bluetooth)`);
    return 2;
  }
  const t0 = nowMs();
  let failure = null;
  try {
    if (process.env.GOSSLAN_E2E_LEGACY_B_BIN || !fs.readFileSync(BIN).includes("GOSSLAN_E2E_LOOPBACK")) {
      throw new Error("请先重新构建支持回环隔离的当前客户端，并取消旧版 B 覆盖");
    }
    reserveInstances();

    // ① 首启一次建立身份/库（逐台起停，避免首启阶段互相发现）。
    step("首启三台测试实例并读取身份", async () => {
      for (const inst of ALL) {
        launchNode(inst);
        await bootWait(inst, "首启：");
        await stopAll();
      }
      for (const inst of ALL) {
        const id = readIdentity(inst);
        ctx.identities[inst.label] = id;
      }
      check(
        "三台测试实例各自生成不同 device_id（前缀 gosslan-…-i11/12/13）",
        new Set(ALL.map((i) => ctx.identities[i.label].runtimeId)).size === 3
          && ALL.every((i) => ctx.identities[i.label].runtimeId.endsWith(`-i${i.n}`)),
        "3 个不同 runtimeId",
        JSON.stringify(ALL.map((i) => ctx.identities[i.label].runtimeId)),
      );
    });

    // ② 停机预置好友 + 网络配置（A: LAN off + relay on；B: LAN on + relay on；C: LAN on + relay off）。
    step("停机预置：互加好友（含绑定公钥）、A 仅中转 / B 双通道 / C 仅 LAN", async () => {
      seedFriends(NODES.A, [ctx.identities.B, ctx.identities.C]);
      seedFriends(NODES.B, [ctx.identities.A, ctx.identities.C]);
      seedFriends(NODES.C, [ctx.identities.A, ctx.identities.B]);
      for (const inst of ALL) {
        fs.mkdirSync(recvDir(inst.label), { recursive: true });
      }
      setSettings(NODES.A, {
        lan_enabled: "0", bt_enabled: "0", routed_endpoints: "[]", relay_policy: "all",
        relay_enabled: "1", relay_server: `127.0.0.1:${RELAY_PORT}`, relay_token: TOKEN,
        downloads_dir: recvDir("A"),
      });
      setSettings(NODES.B, {
        lan_enabled: "1", bt_enabled: "0", routed_endpoints: JSON.stringify([{ device_id: rid("C"), address: `127.0.0.1:${NODES.C.port}` }]), relay_policy: "all",
        relay_enabled: "1", relay_server: `127.0.0.1:${RELAY_PORT}`, relay_token: TOKEN,
        downloads_dir: recvDir("B"),
      });
      setSettings(NODES.C, {
        lan_enabled: "1", bt_enabled: "0", routed_endpoints: "[]", relay_policy: "all",
        relay_enabled: "0", relay_server: "", relay_token: "",
        downloads_dir: recvDir("C"),
      });
      const snap = ORDER.map((l) => relayIdleFor(l));
      check(
        "配置满足预期拓扑前提：A 关闭 LAN（中继独立运行）+ 中继；B LAN+中继；C 只 LAN 未配中继",
        snap[0].lan === "0" && snap[0].relay === "1"
          && snap[1].lan === "1" && snap[1].relay === "1"
          && snap[2].lan === "1" && snap[2].relay === "0",
        "A(LAN0,relay1) B(LAN1,relay1) C(LAN1,relay0)",
        JSON.stringify(snap),
      );
    });

    // ③ 起模拟中转 + 三台客户端：A/B 中转建链，B/C LAN 建链，A/C 无直连。
    step("启动模拟中转与三台客户端：A↔B 真实 path=relay、B↔C 真实 path=lan、A↔C 无直连", async () => {
      ctx.relay = new MockRelay(RELAY_PORT, TOKEN);
      await ctx.relay.start();
      for (const l of ["B", "C", "A"]) launchNode(NODES[l]);
      for (const inst of ALL) await bootWait(inst, "三节点：");
      await waitRelayLink("A", "B");
      await waitRelayLink("B", "A");
      await waitFor(
        () => countLog(NODES.B.log, `建链 peer=${rid("C")} path=lan`) >= 1
          || countLog(NODES.C.log, `建链 peer=${rid("B")} path=lan`) >= 1,
        60_000,
        "B/C 至少一侧出现 path=lan 建链",
      );
      await sleep(1500);
      const localLinks = ALL.flatMap(i => fs.readFileSync(i.log, "utf8").split(/\r?\n/))
        .filter(line => line.includes("建链 peer=") && /path=(lan|routed) /.test(line));
      check("B/C 仅在回环地址建链，没有接入办公网设备",
        localLinks.length >= 2 && localLinks.every(line => line.includes("ep=Tcp(127.0.0.1:"))
          && localLinks.some(line => line.includes(`peer=${rid("C")} path=routed`))
          && localLinks.some(line => line.includes(`peer=${rid("B")} path=lan`)),
        "B 主动拨号，C 被动接入，均为 127.0.0.1", String(localLinks.length));
      const aToC = countLog(NODES.A.log, `建链 peer=${rid("C")}`);
      const cToA = countLog(NODES.C.log, `建链 peer=${rid("A")}`);
      check("A/B 双方日志都出现真实 path=relay 建链，且 A/B 之间没有 path=lan 直连",
        relayLinkCount("A", "B") >= 1 && relayLinkCount("B", "A") >= 1
          && countLog(NODES.A.log, `建链 peer=${rid("B")} path=lan`) === 0
          && countLog(NODES.B.log, `建链 peer=${rid("A")} path=lan`) === 0,
        "A 与 B 各 ≥1 条 relay、0 条 lan",
        `A relay=${relayLinkCount("A", "B")} lan=${countLog(NODES.A.log, `建链 peer=${rid("B")} path=lan`)}; B relay=${relayLinkCount("B", "A")} lan=${countLog(NODES.B.log, `建链 peer=${rid("A")} path=lan`)}`);
      check("A/C 之间没有任何直连建链（A 只有到 B 的中转链路、C 只连 LAN）",
        aToC === 0 && cToA === 0,
        "0 / 0",
        `A→C=${aToC} C→A=${cToA}; A links: ${JSON.stringify(ORDER.map((l) => relayIdleFor(l)))}`);
      check("模拟中转记录到真实电路配对（准入首行通过、通道哈希一致）",
        ctx.relay.pairs >= 1 && ctx.relay.accepted >= 2 && ctx.relay.rejected === 0,
        "pairs≥1 accepted≥2 rejected=0",
        `pairs=${ctx.relay.pairs} accepted=${ctx.relay.accepted} rejected=${ctx.relay.rejected}`);
      check("A/B 两端日志都没有出现 invalid v2 handshake（修复前该错误会阻断建链）",
        countLog(NODES.A.log, "invalid v2 handshake") === 0
          && countLog(NODES.B.log, "invalid v2 handshake") === 0,
        0,
        `A=${countLog(NODES.A.log, "invalid v2 handshake")} B=${countLog(NODES.B.log, "invalid v2 handshake")}`);
    });

    // ④ A↔B 单聊文本 + Ack（走两端中转链路）。
    step("同地址轮换口令：旧电路断开，恢复口令后无需重启即可重连", async () => {
      const before = relayLinkCount("B", "A");
      const pairs = ctx.relay.pairs;
      const rejected = ctx.relay.rejected;
      setSettings(NODES.B, { relay_token: TOKEN + "-changed" });
      try {
        await waitFor(() => ctx.relay.rejected > rejected, 55_000, "B 放弃旧连接，使用新口令重新准入");
        const id = seedDirectChat("B", "A", `rotated-${RUN_TAG}`, "pending after token rotation");
        await sleep(5_000);
        check("旧通道不能继续投递", msgRows(NODES.A, id).length === 0 && outboxLeft(NODES.B, id) === 1,
          "A 未收到，B 保留待发", JSON.stringify(msgRows(NODES.A, id)));
        setSettings(NODES.B, { relay_token: TOKEN });
        await waitRelayLink("B", "A", before + 1);
        await waitMessage(NODES.A, id, "pending after token rotation");
        await waitFor(() => outboxLeft(NODES.B, id) === 0, 40_000, "重配后收到 Ack");
        check("恢复后新电路恰好补发一次", ctx.relay.pairs > pairs && msgRows(NODES.A, id).length === 1,
          "新配对、单次送达", ctx.relay.pairs);
      } finally {
        setSettings(NODES.B, { relay_token: TOKEN });
      }
    });

    step("A↔B 单聊：A→B 与 B→A 均真实落库，outbox 被 Ack 清空", async () => {
      const a2bContent = `relay A→B ${RUN_TAG}`;
      const b2aContent = `relay B→A ${RUN_TAG}`;
      const a2b = seedDirectChat("A", "B", `e2e-relay-a2b-${RUN_TAG}`, a2bContent);
      const b2a = seedDirectChat("B", "A", `e2e-relay-b2a-${RUN_TAG}`, b2aContent);
      await waitMessage(NODES.B, a2b, a2bContent, 60_000, "B 收到 A→B");
      await waitFor(() => outboxLeft(NODES.A, a2b) === 0, 30_000, "A→B outbox 被 Ack 清空");
      await waitMessage(NODES.A, b2a, b2aContent, 60_000, "A 收到 B→A");
      await waitFor(() => outboxLeft(NODES.B, b2a) === 0, 30_000, "B→A outbox 被 Ack 清空");
      await sleep(1000);
      check("A→B 恰一条且内容一致（经中转，无重复）",
        msgRows(NODES.B, a2b).length === 1 && msgRows(NODES.B, a2b)[0]?.content === a2bContent,
        1, JSON.stringify(msgRows(NODES.B, a2b)));
      check("B→A 恰一条且内容一致（经中转，无重复）",
        msgRows(NODES.A, b2a).length === 1 && msgRows(NODES.A, b2a)[0]?.content === b2aContent,
        1, JSON.stringify(msgRows(NODES.A, b2a)));
    });

    // ⑤ A→B→C 与 C→B→A：A/C 无直连，B 是应用层桥接节点。
    step("跨网段 Mesh 桥接：A→B→C 与 C→B→A 跨跳消息落库 + 跨跳 ChatAck 清 outbox", async () => {
      const a2cContent = `relay A→B→C ${RUN_TAG}`;
      const c2aContent = `relay C→B→A ${RUN_TAG}`;
      const a2c = seedCrossChat("A", "C", a2cContent);
      const c2a = seedCrossChat("C", "A", c2aContent);
      await waitMessage(NODES.C, a2c, a2cContent, 80_000, "C 经 B 收到 A 的跨跳消息");
      await waitFor(() => outboxLeft(NODES.A, a2c) === 0, 45_000, "A→C 跨跳 outbox 被 ChatAck 清空");
      await waitMessage(NODES.A, c2a, c2aContent, 80_000, "A 经 B 收到 C 的跨跳消息");
      await waitFor(() => outboxLeft(NODES.C, c2a) === 0, 45_000, "C→A 跨跳 outbox 被 ChatAck 清空");
      await sleep(1200);
      check("A→B→C：C 恰好收到一次，且 A/C 无直连（只能经 B）",
        msgRows(NODES.C, a2c).length === 1 && msgRows(NODES.C, a2c)[0]?.content === a2cContent
          && msgRows(NODES.C, a2c)[0]?.sender_id === ctx.identities.A.runtimeId,
        "C 1 条 sender=A",
        JSON.stringify(msgRows(NODES.C, a2c)));
      check("C→B→A：A 恰好收到一次，且 C 未配置中转",
        msgRows(NODES.A, c2a).length === 1 && msgRows(NODES.A, c2a)[0]?.content === c2aContent
          && msgRows(NODES.A, c2a)[0]?.sender_id === ctx.identities.C.runtimeId
          && settingOf(NODES.C, "relay_enabled") === "0",
        "A 1 条 sender=C 且 C relay=0",
        JSON.stringify(msgRows(NODES.A, c2a)));
      check("A/C 全程无直连建链记录（跨跳消息不是 LOCAL 直连假阳性）",
        countLog(NODES.A.log, `建链 peer=${rid("C")}`) === 0
          && countLog(NODES.C.log, `建链 peer=${rid("A")}`) === 0,
        0,
        `A→C=${countLog(NODES.A.log, `建链 peer=${rid("C")}`)} C→A=${countLog(NODES.C.log, `建链 peer=${rid("A")}`)}`);
    });

    // ⑥ A→B 文件：跨中转链路真实传输、sha256 一致、接收终态 done。
    step("A→B 文件经中转：落盘字节/ SHA-256 一致、发送/接收终态 done", async () => {
      const xferId = `e2e-relay-file-${RUN_TAG}`;
      const srcDir = path.join(RUN_DIR, "relay-src");
      fs.mkdirSync(srcDir, { recursive: true });
      const src = path.join(srcDir, `${xferId}.bin`);
      const bytes = randomBytes(512 * 1024);
      fs.writeFileSync(src, bytes);
      const sha = createHash("sha256").update(bytes).digest("hex");
      seedLive(NODES.A, (db) => {
        db.prepare("DELETE FROM file_outbox WHERE transfer_id=?1").run(xferId);
        db.prepare(
          `INSERT INTO file_outbox(transfer_id,peer_id,group_id,local_path,name,size,status,attempts,next_attempt_at,created_at)
           VALUES(?1,?2,NULL,?3,?4,?5,'pending',0,0,?6)`,
        ).run(xferId, ctx.identities.B.runtimeId, src, `${xferId}.bin`, bytes.length, nowMs());
      });
      const target = path.join(recvDir("B"), `${xferId}.bin`);
      await waitFor(() => fs.existsSync(target), 120_000, `B 接收目录出现 ${xferId}.bin`);
      const got = fs.readFileSync(target);
      const gotSha = createHash("sha256").update(got).digest("hex");
      await waitFor(
        () => qOne(NODES.A, "SELECT status FROM file_transfers WHERE id=?1", [xferId])?.status === "done",
        45_000,
        "A 侧 file_transfers 终态 done",
      );
      const bRow = qOne(NODES.B, "SELECT status,path FROM file_transfers WHERE id=?1", [xferId]);
      check("文件经 A→Relay→B 落盘：大小与 SHA-256 与源文件一致",
        got.length === bytes.length && gotSha === sha,
        `${bytes.length}B ${sha.slice(0, 12)}…`,
        `${got.length}B ${gotSha.slice(0, 12)}…`);
      check("接收侧 file_transfers 终态 done 且发送侧也已 done",
        bRow?.status === "done"
          && qOne(NODES.A, "SELECT status FROM file_transfers WHERE id=?1", [xferId])?.status === "done",
        "done/done",
        `${bRow?.status}/${qOne(NODES.A, "SELECT status FROM file_transfers WHERE id=?1", [xferId])?.status}`);
    });

    // ⑦ 反例：关闭中转后 A/B 不通；重新开启自动恢复。
    step("反例：关闭中转（断其他路径）A/B 不通；重新开启后自动恢复", async () => {
      await stopAll();
      setSettings(NODES.A, { relay_enabled: "0" });
      setSettings(NODES.B, { relay_enabled: "0" });
      for (const l of ["B", "C", "A"]) launchNode(NODES[l]);
      for (const inst of ALL) await bootWait(inst, "关中转：");
      await sleep(9000);
      const negContent = `relay off must fail ${RUN_TAG}`;
      const neg = seedDirectChat("A", "B", `e2e-relay-off-${RUN_TAG}`, negContent);
      await sleep(9000);
      check("关闭 A/B 中转后：A/B 没有 path=relay 建链，消息未送达 B",
        msgRows(NODES.B, neg).length === 0,
        "B 未收到该消息",
        `B 行数=${msgRows(NODES.B, neg).length} A relay links=${relayLinkCount("A", "B")}`);
      await stopAll();
      setSettings(NODES.A, { relay_enabled: "1" });
      setSettings(NODES.B, { relay_enabled: "1" });
      for (const l of ["B", "C", "A"]) launchNode(NODES[l]);
      for (const inst of ALL) await bootWait(inst, "开中转：");
      await waitRelayLink("A", "B", 1, 80_000);
      await waitMessage(NODES.B, neg, negContent, 80_000, "重新开启中转后 B 收到此前排队的消息");
      await waitFor(() => outboxLeft(NODES.A, neg) === 0, 40_000, "恢复后 outbox 被 Ack 清空");
      check("重新开启中转后 A/B 自动重新配对并补发离线消息（无需重启用户操作之外的动作）",
        msgRows(NODES.B, neg).length === 1 && msgRows(NODES.B, neg)[0]?.content === negContent,
        1, JSON.stringify(msgRows(NODES.B, neg)));
    });

    // ⑧ 反例：B 退出后 A/C 不通；B 恢复后 A/C 自动恢复。
    step("反例：桥接节点 B 退出 ⇒ A/C 不可达；B 恢复 ⇒ A/C 自动恢复", async () => {
      const before = relayLinkCount("A", "B");
      await stopOne(NODES.B);
      await sleep(9000);
      const blocked = `bridge down ${RUN_TAG}`;
      const blockedId = seedCrossChat("A", "C", blocked);
      await sleep(18_000);
      check("B 退出后 A/C 没有可用桥接路径：跨跳消息未送达 C",
        msgRows(NODES.C, blockedId).length === 0,
        0, JSON.stringify(msgRows(NODES.C, blockedId)));
      // 强制 B 先接到 A 的补发，后恢复到 C 的路径，防止启动顺序碰巧掩盖去重错误。
      const routes = settingOf(NODES.B, "routed_endpoints");
      setSettings(NODES.B, { routed_endpoints: "[]" });
      launchNode(NODES.B);
      await bootWait(NODES.B, "桥接恢复：");
      await waitRelayLink("A", "B", before + 1, 80_000);
      await waitFor(() => countLog(NODES.B.log, `msg=${blockedId} reason=relay_no_egress`) > 0,
        45_000, "B 已收到该消息，但尚无下一跳");
      setSettings(NODES.B, { routed_endpoints: routes });
      await waitMessage(NODES.C, blockedId, blocked, 90_000, "B 恢复后 C 收到跨跳消息");
      await waitFor(() => outboxLeft(NODES.A, blockedId) === 0, 40_000, "后恢复的路径返回跨跳 Ack");
      check("B 先连 A 后连 C，跨跳消息只补发一次且发件箱清空",
        msgRows(NODES.C, blockedId).length === 1,
        1, JSON.stringify(msgRows(NODES.C, blockedId)));
    });

    step("中继范围关闭不影响 B 自己收信，但不能替 A 向 C 转发", async () => {
      const restartBridge = async (policy) => {
        const before = relayLinkCount("A", "B");
        await stopOne(NODES.B);
        setSettings(NODES.B, { relay_policy: policy });
        launchNode(NODES.B);
        await bootWait(NODES.B, "中继策略切换：");
        await waitRelayLink("A", "B", before + 1, 85_000);
        // 两边分别送达 B，排除禁转测试实际只断了一条链路的假阳性。
        for (const source of ["A", "C"]) {
          const tag = `policy-${policy}-${source}-${RUN_TAG}`;
          const direct = seedDirectChat(source, "B", tag, tag);
          await waitMessage(NODES.B, direct, tag);
          await waitFor(() => outboxLeft(NODES[source], direct) === 0, 40_000, "直连对照收到 Ack");
        }
      };
      await restartBridge("off");
      const content = `policy blocked ${RUN_TAG}`;
      const blocked = seedCrossChat("A", "C", content);
      await sleep(18_000);
      check("两侧均可到达 B，off 策略仍然阻止代转",
        msgRows(NODES.C, blocked).length === 0 && outboxLeft(NODES.A, blocked) === 1,
        "C 没有收到，A 保留队列", JSON.stringify(msgRows(NODES.C, blocked)));
      await restartBridge("all");
      await waitMessage(NODES.C, blocked, content, 90_000);
      await waitFor(() => outboxLeft(NODES.A, blocked) === 0, 40_000, "恢复代转后跨跳 Ack");
      check("恢复 all 后原消息只补发一次", msgRows(NODES.C, blocked).length === 1,
        1, msgRows(NODES.C, blocked).length);
    });

    // ⑨ 中转服务器重启：A/B 重新建链并可继续收发。
    step("中转服务器重启：A/B 自动重连并继续双向收发", async () => {
      const beforeA = relayLinkCount("A", "B");
      const beforeB = relayLinkCount("B", "A");
      const pairsBefore = ctx.relay.pairs;
      await ctx.relay.stop();
      await sleep(1500);
      ctx.relay = new MockRelay(RELAY_PORT, TOKEN);
      await ctx.relay.start();
      await waitRelayLink("A", "B", beforeA + 1, 90_000);
      await waitRelayLink("B", "A", beforeB + 1, 90_000);
      const afterA = seedDirectChat("A", "B", `e2e-relay-srv-a-${RUN_TAG}`, `server restart A→B ${RUN_TAG}`);
      const afterB = seedDirectChat("B", "A", `e2e-relay-srv-b-${RUN_TAG}`, `server restart B→A ${RUN_TAG}`);
      await waitMessage(NODES.B, afterA, `server restart A→B ${RUN_TAG}`, 70_000, "服务器重启后 A→B");
      await waitMessage(NODES.A, afterB, `server restart B→A ${RUN_TAG}`, 70_000, "服务器重启后 B→A");
      await waitFor(async () => outboxLeft(NODES.A, afterA) === 0 && outboxLeft(NODES.B, afterB) === 0,
        40_000, "服务器重启后双向 outbox 被 Ack 清空");
      check("服务器重启后 A/B 重新配对（新电路）、双向消息与 Ack 全部成功",
        ctx.relay.pairs >= 1
          && msgRows(NODES.B, afterA).length === 1
          && msgRows(NODES.A, afterB).length === 1,
        `新服务器 pairs≥1（旧服务器 ${pairsBefore}）且双向各 1 条`,
        `pairs ${pairsBefore}→${ctx.relay.pairs} A→B=${msgRows(NODES.B, afterA).length} B→A=${msgRows(NODES.A, afterB).length}`);
    });
    // step() 只登记闭包；所有步骤登记完后按顺序执行（与 e2ee-v2 轮同一模式）。
    for (let i = 0; i < steps.length; i++) await runStep(i, steps[i]);
  } catch (e) {
    failure = e;
    check("RELAY 轮次执行未抛异常", false, "不抛错", String(e?.stack ?? e));
  } finally {
    try { await stopAll(); } catch { /* 收尾尽力 */ }
    try { await ctx.relay?.stop(); } catch { /* 收尾尽力 */ }
    try { releaseInstances(); } catch (e) { check("释放测试实例", false, "无残留", String(e)); }
  }

  const bad = assertions.filter((a) => a.verdict === "FAIL");
  const duration = ((nowMs() - t0) / 1000).toFixed(1);
  console.log(`\n${bad.length ? "❌" : "✅"} 公网中转多进程回归：${assertions.length - bad.length}/${assertions.length} 条通过，${duration}s`);
  if (failure) console.error(failure);
  return bad.length ? 1 : 0;
}
