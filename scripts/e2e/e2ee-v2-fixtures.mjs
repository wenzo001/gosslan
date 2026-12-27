#!/usr/bin/env node
// 职责边界：E2EE v2 多节点验收轮的**测试夹具构造器**（只造签名群状态/成员自证/群钥封装）。
//
// 为什么需要它：群创建/加人/踢人/退群在应用里都是 Tauri IPC 命令，进程外没有
// "让应用执行一次命令"的入口（现有 harness 同样只能停机写 SQLite 表达用户动作）。
// 为了用**真进程**验证 v2 的接收/轮换/移除状态投递，本文件按 Rust 侧
// `src-tauri/src/e2ee_v2.rs` 与 `crypto.rs` 的线格式，用 Node 原生 crypto 生成
// 生产可验签的 `gsv2:{group}` 封套与 `v2att:` 成员自证。
// 判据不在这里：真进程自己验签/解封失败时，下面的等待会超时并把两侧日志带出来。
// 线格式依据（逐字对齐，改 Rust 侧时必须同步这里，否则验收轮会在真实进程上红）：
//   - 成员自证签名材料 = JSON([域字节数组, device_id, ed25519_pubkey, version, features])
//     （e2ee_v2.rs:74-123：serde 把 &[u8] 序列化成数字数组）
//   - 群状态签名材料 = JSON([域字节数组, issuer, issuer_ed25519, state])
//     （e2ee_v2.rs:94-162；state 字段顺序照 GroupStateV2 声明）
//   - 群钥封装 AAD = JSON(["gosslan/v2/group-key-wrap", group_id, epoch, issuer, recipient])
//     （db/group_state_v2.rs:203-206）
//   - HKDF-SHA256：salt="gosslan/e2ee/v2"，ikm=X25519 shared，info=AAD，输出 32 字节
//   - 密文 = nonce(12) || ChaCha20-Poly1305 ct || tag(16)，sealed_key = ephPub(32) || 密文
//     （crypto.rs:202-255）
import {
  createCipheriv, createDecipheriv, createHash, createPrivateKey, createPublicKey,
  diffieHellman, hkdfSync, randomBytes, sign, verify,
} from "node:crypto";
import { PKCS8, openDb, pubFromSecret } from "./core.mjs";

export const MEMBER_V2_DOMAIN = "gosslan-e2ee-v2-member";
export const GROUP_STATE_V2_DOMAIN = "gosslan-e2ee-v2-group-state";
export const GROUP_KEY_WRAP_DOMAIN = "gosslan/v2/group-key-wrap";
export const GROUP_MEMBER_LEAVE_V2_DOMAIN = "gosslan-leave-v1";
export const MEMBER_V2_VERSION = 1;

const X25519_PUB_PREFIX = "302a300506032b656e032100";
const ED25519_PUB_PREFIX = "302a300506032b6570032100";

function domainBytes(s) {
  return [...Buffer.from(s, "utf8")];
}

/// 从实例库读出构造夹具需要的私钥材料（与 core.ed25519Priv / readIdentity 同源）。
export function readNodeCrypto(dbPath, label, instance = 0) {
  const db = openDb(dbPath, true);
  try {
    const get = (k) => db.prepare("SELECT value FROM settings WHERE key=?1").get(k)?.value ?? null;
    const xSec = get("x25519_secret");
    const eSec = get("ed25519_secret");
    const deviceId = get("device_id");
    if (!xSec || !eSec || !deviceId) throw new Error(`${label} 库里缺身份材料`);
    const xRaw = Buffer.from(xSec, "base64");
    const eRaw = Buffer.from(eSec, "base64");
    if (xRaw.length !== 32 || eRaw.length !== 32) throw new Error(`${label} 私钥长度不对`);
    const edPriv = createPrivateKey({
      key: Buffer.concat([Buffer.from(PKCS8.ed25519, "hex"), eRaw]),
      format: "der", type: "pkcs8",
    });
    return {
      // instance>0 的运行时身份 = base-iN（见 core.readIdentity 的陷阱 1）。
      deviceId: instance > 0 ? `${deviceId}-i${instance}` : deviceId,
      edPriv,
      ed25519Pub: pubFromSecret("ed25519", eSec),
      x25519Pub: pubFromSecret("x25519", xSec),
      x25519Raw: xRaw,
    };
  } finally { db.close(); }
}

export function memberSigningBytes(a) {
  return Buffer.from(JSON.stringify([
    domainBytes(MEMBER_V2_DOMAIN), a.device_id, a.ed25519_pubkey, a.version, a.features,
  ]), "utf8");
}

export function signMemberAttestation(node, { version = MEMBER_V2_VERSION, features = 0 } = {}) {
  const base = {
    device_id: node.deviceId,
    ed25519_pubkey: node.ed25519Pub,
    version,
    features,
  };
  const sig = sign(null, memberSigningBytes(base), node.edPriv).toString("base64");
  return { ...base, sig };
}

export function verifyMemberAttestation(a) {
  try {
    const pub = createPublicKey({
      key: Buffer.concat([Buffer.from(ED25519_PUB_PREFIX, "hex"), Buffer.from(a.ed25519_pubkey, "base64")]),
      format: "der", type: "spki",
    });
    return verify(null, memberSigningBytes(a), pub, Buffer.from(a.sig, "base64"));
  } catch { return false; }
}

/// 主动退群证明的签名材料：域前缀 + group_id + device_id + invitation_number +
/// state_version + event_id（与 Rust `group_member_leave_v2_signing_bytes` 同形）。
export function leaveProofSigningBytes(p) {
  return Buffer.from(JSON.stringify([
    domainBytes(GROUP_MEMBER_LEAVE_V2_DOMAIN), p.group_id, p.device_id,
    p.invitation_number, p.state_version, p.event_id,
  ]), "utf8");
}

/// 用成员真实 Ed25519 私钥签发一份主动退群证明；event_id 默认随机（每次退群唯一）。
/// `node` 形如 `{ deviceId, edPriv }`；`stateVersion` / `invitationNumber` 默认
/// 0/1 只适合初代群夹具，调用方应按该成员本机已接受状态与群主邀请批次显式传入。
export function signGroupMemberLeave(node, {
  groupId, invitationNumber = 0, stateVersion = 1,
  eventId = randomBytes(16).toString("hex"),
}) {
  const base = {
    group_id: groupId,
    device_id: node.deviceId,
    invitation_number: invitationNumber,
    state_version: stateVersion,
    event_id: eventId,
  };
  const sig = sign(null, leaveProofSigningBytes(base), node.edPriv).toString("base64");
  return { ...base, sig };
}

export function groupStateSigningBytes(issuer, issuerEd25519, state) {
  return Buffer.from(JSON.stringify([
    domainBytes(GROUP_STATE_V2_DOMAIN), issuer, issuerEd25519, state,
  ]), "utf8");
}

export function signGroupState({ issuer, edPriv, ed25519Pub, state }) {
  const sig = sign(null, groupStateSigningBytes(issuer, ed25519Pub, state), edPriv).toString("base64");
  return { state, issuer, issuer_ed25519: ed25519Pub, sig };
}

export function verifyGroupStateEnvelope(env) {
  try {
    const pub = createPublicKey({
      key: Buffer.concat([Buffer.from(ED25519_PUB_PREFIX, "hex"), Buffer.from(env.issuer_ed25519, "base64")]),
      format: "der", type: "spki",
    });
    return verify(null,
      groupStateSigningBytes(env.issuer, env.issuer_ed25519, env.state),
      pub, Buffer.from(env.sig, "base64"));
  } catch { return false; }
}

export function groupWrapContext(groupId, epoch, issuer, recipient) {
  return Buffer.from(JSON.stringify([GROUP_KEY_WRAP_DOMAIN, groupId, epoch, issuer, recipient]), "utf8");
}

// Exercise the same authenticated TCP session as the real client for leave-proof peers.
export function offerTestSession(hello, local, remote) {
  const secret = createPrivateKey({
    key: Buffer.concat([Buffer.from(PKCS8.x25519, "hex"), randomBytes(32)]),
    format: "der", type: "pkcs8",
  });
  const pub = Buffer.from(createPublicKey(secret).export({ format: "jwk" }).x, "base64url").toString("base64");
  const transcript = (...args) => Buffer.from(JSON.stringify(["gosslan/tcp/v2/X25519-HKDF-SHA256-ChaCha20Poly1305", ...args]));
  const target = remote.deviceId;
  hello.session_v2 = [target, pub, sign(null, transcript(null, hello, target, pub), local.edPriv).toString("base64")];
  return (reply) => {
    const { session_v2: [to, key, sig], ...unsigned } = reply;
    const publicKey = (prefix, raw) => createPublicKey({
      key: Buffer.concat([Buffer.from(prefix, "hex"), Buffer.from(raw, "base64")]),
      format: "der", type: "spki",
    });
    if (to !== local.deviceId || reply.device_id !== target || reply.ed25519_pubkey !== remote.ed25519Pub ||
        !verify(null, transcript(hello, unsigned, to, key), publicKey(ED25519_PUB_PREFIX, remote.ed25519Pub), Buffer.from(sig, "base64"))) {
      throw new Error("invalid signed session reply");
    }
    const shared = diffieHellman({ privateKey: secret, publicKey: publicKey(X25519_PUB_PREFIX, key) });
    const hash = createHash("sha256").update(JSON.stringify([hello, reply])).digest("hex");
    function direction(name) {
      const context = Buffer.from(`gosslan/v2/tcp/${name}/${hash}`);
      const key = deriveKey(shared, context);
      let seq = 0n;
      return (cipher) => {
        const counter = Buffer.alloc(8);
        counter.writeBigUInt64BE(seq++);
        const instance = cipher(key);
        instance.setAAD(Buffer.concat([context, counter]));
        return instance;
      };
    }
    const tx = direction("dial-to-accept"), rx = direction("accept-to-dial");
    return {
      seal(raw) {
        const nonce = randomBytes(12);
        const c = tx((k) => createCipheriv("chacha20-poly1305", k, nonce, { authTagLength: 16 }));
        return Buffer.concat([nonce, c.update(raw), c.final(), c.getAuthTag()]);
      },
      open(bytes) {
        const c = rx((k) => createDecipheriv("chacha20-poly1305", k, bytes.subarray(0, 12), { authTagLength: 16 }));
        c.setAuthTag(bytes.subarray(-16));
        return Buffer.concat([c.update(bytes.subarray(12, -16)), c.final()]);
      },
    };
  };
}

function deriveKey(shared, aad) {
  return Buffer.from(hkdfSync("sha256", shared, Buffer.from("gosslan/e2ee/v2"), aad, 32));
}

/// 生产 `crypto::wrap_group_v2` 的镜像：一次性 X25519 密钥 + HKDF + ChaCha20-Poly1305(AAD)。
export function wrapGroupKey({ groupId, epoch, issuer, recipient, recipientX25519Pub, groupKey }) {
  const aad = groupWrapContext(groupId, epoch, issuer, recipient);
  const eph = createPrivateKey({
    key: Buffer.concat([Buffer.from(PKCS8.x25519, "hex"), randomBytes(32)]),
    format: "der", type: "pkcs8",
  });
  const ephPub = createPublicKey(eph).export({ format: "jwk" }).x;
  const ephPubRaw = Buffer.from(ephPub, "base64url");
  const recip = createPublicKey({
    key: Buffer.concat([Buffer.from(X25519_PUB_PREFIX, "hex"), Buffer.from(recipientX25519Pub, "base64")]),
    format: "der", type: "spki",
  });
  const shared = diffieHellman({ privateKey: eph, publicKey: recip });
  const key = deriveKey(shared, aad);
  const nonce = randomBytes(12);
  const cipher = createCipheriv("chacha20-poly1305", key, nonce, { authTagLength: 16 });
  cipher.setAAD(aad);
  const ct = Buffer.concat([cipher.update(groupKey), cipher.final(), cipher.getAuthTag()]);
  return Buffer.concat([ephPubRaw, nonce, ct]).toString("base64");
}

/// 仅用于夹具自检/归属证明的镜像解封（生产路径是 Rust 的 `unwrap_group_v2`）。
export function unwrapGroupKey({ localX25519Raw, groupId, epoch, issuer, recipient, sealedKey }) {
  try {
    const data = Buffer.from(sealedKey, "base64");
    if (data.length !== 32 + 12 + 32 + 16) return null;
    const ephPub = data.subarray(0, 32);
    const payload = data.subarray(32);
    const aad = groupWrapContext(groupId, epoch, issuer, recipient);
    const priv = createPrivateKey({
      key: Buffer.concat([Buffer.from(PKCS8.x25519, "hex"), localX25519Raw]),
      format: "der", type: "pkcs8",
    });
    const pub = createPublicKey({
      key: Buffer.concat([Buffer.from(X25519_PUB_PREFIX, "hex"), ephPub]),
      format: "der", type: "spki",
    });
    const key = deriveKey(diffieHellman({ privateKey: priv, publicKey: pub }), aad);
    const nonce = payload.subarray(0, 12);
    const ct = payload.subarray(12, payload.length - 16);
    const tag = payload.subarray(payload.length - 16);
    const d = createDecipheriv("chacha20-poly1305", key, nonce, { authTagLength: 16 });
    d.setAAD(aad);
    d.setAuthTag(tag);
    const raw = Buffer.concat([d.update(ct), d.final()]);
    return raw.length === 32 ? raw : null;
  } catch { return null; }
}

/// 产出一份群主签名的群状态。members/admins 一律排序（与 `prepare_owner_group_state_v2`
/// 里 `group.members.sort()` 后的形状一致）；每个成员恰一条自证、每个成员一份群钥封装。
///
/// `issuerNode` 省略时签发者 = `creator`（正常群主状态）。转让证明的签发者是**旧群主**、
/// 而 `state.creator` 已是新群主 ⇒ 传入 `issuerNode`（旧群主），密钥封装 AAD 与签名都用
/// 旧群主身份，和 Rust `sign_group_transfer_v2` 的线格式一致。
export function buildOwnerGroupState({
  groupId, name, creator, admins, members, stateVersion, keyEpoch, groupKey,
  owner, issuerNode = null, attestations, clock, includeWraps = true, inviteBatches = null,
}) {
  const issuer = issuerNode ?? owner;
  const sortedMembers = [...members].sort();
  const sortedAdmins = [...admins].sort();
  const byId = new Map(attestations.map((a) => [a.device_id, a]));
  for (const m of sortedMembers) {
    if (!byId.has(m)) throw new Error(`夹具缺成员自证：${m}`);
  }
  const v2Members = sortedMembers.map((m) => byId.get(m));
  const keyWraps = [];
  if (includeWraps && keyEpoch > 0) {
    for (const m of sortedMembers) {
      const node = owner.memberNodes[m];
      if (!node) throw new Error(`夹具缺成员公钥：${m}`);
      keyWraps.push({
        member_id: m,
        sealed_key: wrapGroupKey({
          groupId, epoch: keyEpoch, issuer: issuer.deviceId, recipient: m,
          recipientX25519Pub: node.x25519Pub, groupKey,
        }),
      });
    }
  }
  const state = {
    group_id: groupId,
    state_version: stateVersion,
    key_epoch: keyEpoch,
    name,
    creator,
    admins: sortedAdmins,
    members: sortedMembers,
    v2_members: v2Members,
    key_wraps: keyWraps,
    clock,
  };
  // 可选邀请批次快照：与 Rust `GroupStateV2.invite_batches` 同形——必须放在 `clock` 之后，
  // 且 BTreeMap 序列化按成员 id 字典序（JS 对象插入序必须显式排序，否则签名材料不一致）。
  // 空映射/未传时不写该字段：旧夹具签出的旧状态字节与旧签名保持兼容。
  const batchKeys = Object.keys(inviteBatches ?? {});
  if (batchKeys.length > 0) {
    const sortedBatches = {};
    for (const key of [...batchKeys].sort()) sortedBatches[key] = inviteBatches[key];
    state.invite_batches = sortedBatches;
  }
  const envelope = signGroupState({
    issuer: issuer.deviceId, edPriv: issuer.edPriv, ed25519Pub: issuer.ed25519Pub, state,
  });
  if (!verifyGroupStateEnvelope(envelope)) throw new Error("夹具自检失败：群状态签名验不过");
  for (const a of v2Members) {
    if (!verifyMemberAttestation(a)) throw new Error(`夹具自检失败：成员自证验不过 ${a.device_id}`);
  }
  if (includeWraps && keyEpoch > 0) {
    for (const w of keyWraps) {
      const node = owner.memberNodes[w.member_id];
      const raw = unwrapGroupKey({
        localX25519Raw: node.x25519Raw, groupId, epoch: keyEpoch, issuer: issuer.deviceId,
        recipient: w.member_id, sealedKey: w.sealed_key,
      });
      if (!raw || !raw.equals(groupKey)) throw new Error(`夹具自检失败：群钥封装解不开 ${w.member_id}`);
    }
  }
  return envelope;
}

/// 夹具级的整体自检（不碰数据库/进程）：签名、自证、密钥封装自洽。
export function selfCheckV2Fixtures() {
  const mk = () => {
    const x = randomBytes(32);
    const e = randomBytes(32);
    const xk = createPrivateKey({ key: Buffer.concat([Buffer.from(PKCS8.x25519, "hex"), x]), format: "der", type: "pkcs8" });
    const ek = createPrivateKey({ key: Buffer.concat([Buffer.from(PKCS8.ed25519, "hex"), e]), format: "der", type: "pkcs8" });
    return {
      deviceId: `dev-${randomBytes(4).toString("hex")}`,
      x25519Raw: x,
      x25519Pub: Buffer.from(createPublicKey(xk).export({ format: "jwk" }).x, "base64url").toString("base64"),
      edPriv: ek,
      ed25519Pub: Buffer.from(createPublicKey(ek).export({ format: "jwk" }).x, "base64url").toString("base64"),
    };
  };
  const owner = mk(); const admin = mk(); const c = mk();
  const memberNodes = { [owner.deviceId]: owner, [admin.deviceId]: admin, [c.deviceId]: c };
  const atts = [owner, admin, c].map((n) => signMemberAttestation(n));
  const key = randomBytes(32);
  const env = buildOwnerGroupState({
    groupId: "g-self", name: "self", creator: owner.deviceId,
    admins: [admin.deviceId], members: [owner.deviceId, admin.deviceId, c.deviceId],
    stateVersion: 1, keyEpoch: 1, groupKey: key,
    owner: { ...owner, memberNodes }, attestations: atts, clock: 1,
  });
  return {
    ok: verifyGroupStateEnvelope(env),
    wraps: env.state.key_wraps.length,
    sha: createHash("sha256").update(JSON.stringify(env)).digest("hex").slice(0, 12),
  };
}
