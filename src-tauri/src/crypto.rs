//! 端到端加密（E2EE）模块。
//!
//! 密码学原语：
//! - **X25519**：ECDH 密钥交换，为单聊双方派生共享密钥；
//! - **Ed25519**：消息签名，用于身份校验（防伪造 / 防中间人）；
//! - **ChaCha20-Poly1305**：AEAD 对称加密，密文格式 = `nonce(12B) || ciphertext`。
//!
//! 密钥持久化：私钥以 base64 存于本地 SQLite `settings` 表，重启后身份不变。

use base64::{engine::general_purpose::STANDARD, Engine as _};
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use rand_core::{OsRng, RngCore};
use x25519_dalek::{PublicKey, StaticSecret};

const NONCE_LEN: usize = 12;

/// 节点身份：X25519 私钥（ECDH）+ Ed25519 私钥（签名）。
pub struct Identity {
    /// X25519 私钥**字段私有**（INV-P18 B-1a，2026-10-29）：跨 FFI 交出私钥的唯一现实路径
    /// 是"顺手把字段读出来"，把字段改成私有就让这类写法**编译不过**，而不是靠人记得。
    /// ECDH 只经 [`Identity::dh`]；持久化只经两个 base64 导出器，两者的**落点边界**由
    /// `scripts/check-key-boundary.mjs` 的判据 C 守着（字段只许本文件内被读、导出器只许 `state.rs` 调）。
    /// ⚠️ `ed25519_signing` 自 5.15.45 起**也是私有**（INV-P18 的另一半）：对外只剩
    /// [`Identity::signer`] 交出的 [`IdentitySigner`] —— 拿到它只能**签**，拿不到私钥本身。
    /// 中继拨号原先 `identity.ed25519_signing.clone()` 把 owned `SigningKey` 跨 `spawn` 传下去，
    /// 现在传的是 `Signer`（同样能满足 `Send + 'static`，但"能签"不再等于"私钥到处流"）。
    x25519_secret: StaticSecret,
    ed25519_signing: SigningKey,
}

/// 「签名能力」：持有签名私钥的人只能**签**，拿不到私钥本身。
///
/// 为什么要有这一层（INV-P18 的第二半）：字段 `pub` 的年代，任何模块都能 clone 出私钥、
/// 拿它去做**任意**用途（导字节、换算法、拼另一条协议）。私有化字段之后，其他模块能拿到的
/// 只有这个类型给出的两个动作：签一段、读公钥。
///
/// `Clone` 是刻意的：中继拨号要为**每个对端**各起一个 `spawn`，原先 clone 的是
/// `SigningKey`，现在 clone 的是它（内含的仍是同一份私钥，但对外只有一个动作用得上）。
///
/// 不提供"读公钥"的方法：公钥那件事已经有名字了（`Identity::ed25519_public_b64()`），
/// 同一个事实两个名字就是等着分叉（review 2026-10-30）。
#[derive(Clone)]
pub struct IdentitySigner {
    key: SigningKey,
}

impl IdentitySigner {
    /// 对一段字节签名。
    pub fn sign(&self, msg: impl AsRef<[u8]>) -> Signature {
        self.key.sign(msg.as_ref())
    }
}

impl Identity {
    /// 生成全新身份。
    pub fn generate() -> Self {
        let x25519_secret = StaticSecret::random_from_rng(OsRng);
        let ed25519_signing = SigningKey::generate(&mut OsRng);
        Self {
            x25519_secret,
            ed25519_signing,
        }
    }

    /// 交出**签名能力**（INV-P18）：只有"签一段"，没有私钥本身。
    pub fn signer(&self) -> IdentitySigner {
        IdentitySigner {
            key: self.ed25519_signing.clone(),
        }
    }

    /// 从持久化的 base64 私钥重建身份。
    pub fn from_secrets(x25519_b64: &str, ed25519_b64: &str) -> Option<Self> {
        let xs = STANDARD.decode(x25519_b64).ok()?;
        let es = STANDARD.decode(ed25519_b64).ok()?;
        let xs: [u8; 32] = xs.try_into().ok()?;
        let es: [u8; 32] = es.try_into().ok()?;
        Some(Self {
            x25519_secret: StaticSecret::from(xs),
            ed25519_signing: SigningKey::from_bytes(&es),
        })
    }

    pub fn x25519_secret_b64(&self) -> String {
        STANDARD.encode(self.x25519_secret.to_bytes())
    }

    pub fn ed25519_secret_b64(&self) -> String {
        STANDARD.encode(self.ed25519_signing.to_bytes())
    }

    pub fn x25519_public_b64(&self) -> String {
        STANDARD.encode(self.x25519_public().as_bytes())
    }

    pub fn ed25519_public_b64(&self) -> String {
        STANDARD.encode(self.ed25519_signing.verifying_key().to_bytes())
    }

    pub fn x25519_public(&self) -> PublicKey {
        PublicKey::from(&self.x25519_secret)
    }

    /// **ECDH 的唯一出口**（INV-P18 B-1a）：交共享密钥，不交私钥本身。
    ///
    /// 语义与 `crypto::shared_secret` 逐字相同（就是它的转发），所以线格式与既有实现零差异；
    /// 对端公钥形状不对（非 32 字节 / 非法 base64）返回 `None`，与旧函数同一口径。
    pub fn dh(&self, their_public_b64: &str) -> Option<[u8; 32]> {
        shared_secret(&self.x25519_secret, their_public_b64)
    }

    /// 用 Ed25519 私钥签名，返回 base64。
    pub fn sign_b64(&self, data: &[u8]) -> String {
        STANDARD.encode(self.ed25519_signing.sign(data).to_bytes())
    }
}

/// RP 专属登录密钥的「能力封装」（INV-P18 延伸，外部应用设备认证 #3，2026-11-14）。
///
/// 与 [`IdentitySigner`] 同一立场：私钥字段**私有**，对外只有「生成 / 重建 / 签一段 /
/// 读公钥 / 导出持久化 blob」这几个动作，拿不到私钥本身。RP 私钥的**生成、字节编码、
/// 签名**全部收在本文件内 —— 协议层（`device_auth.rs`）与命令层只拿到公钥面与本能力，
/// 绝不触碰原始 `SigningKey` 或 `.to_bytes()`（这正是 #3 修掉的「私钥材料离开 crypto.rs」）。
///
/// 落库导出器 [`RpKey::rp_secret_b64`] 只许**持久化那一家**（`db/device_auth.rs`）调用，
/// 与身份密钥的两个导出器只许 `state.rs` 调同一条口径；边界由
/// `scripts/check-key-boundary.mjs` 判据 C 守着（把 RP secret 挪回命令层即红）。
///
/// **不 derive Serialize / Debug**：私钥不许被序列化或 `{:?}` 带进日志/前端。
pub struct RpKey {
    signing: SigningKey,
}

impl RpKey {
    /// 生成一把全新的 RP 专属密钥（**绝不**复用 P2P 身份密钥，避免跨站关联）。
    pub fn generate() -> Self {
        Self {
            signing: SigningKey::generate(&mut OsRng),
        }
    }

    /// 从持久化的 base64(std) 32B seed 重建；非法 base64 / 非 32 字节 ⇒ `None`
    /// （密钥损坏由调用方明确报错，不静默用新密钥覆盖）。
    pub fn from_secret_b64(secret_b64: &str) -> Option<Self> {
        let seed = STANDARD.decode(secret_b64).ok()?;
        let seed: [u8; 32] = seed.try_into().ok()?;
        Some(Self {
            signing: SigningKey::from_bytes(&seed),
        })
    }

    /// 持久化导出器（**只许 `db/device_auth.rs` 落库时调**，判据 C）：base64(std) 32B seed。
    pub fn rp_secret_b64(&self) -> String {
        STANDARD.encode(self.signing.to_bytes())
    }

    /// 原始 32B **公钥**（公钥面，非密）：供协议层算 kid / 编码 public_key。
    pub fn public_key_bytes(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
    }

    /// 对一段字节签名，返回 64B 签名。私钥只在此**本地使用**，绝不返回（INV-P18）。
    pub fn sign(&self, msg: &[u8]) -> [u8; 64] {
        self.signing.sign(msg).to_bytes()
    }
}

/// ECDH：用对方 X25519 公钥（base64）+ 自己私钥派生共享密钥。
pub fn shared_secret(my_secret: &StaticSecret, their_public_b64: &str) -> Option<[u8; 32]> {
    let bytes = STANDARD.decode(their_public_b64).ok()?;
    let arr: [u8; 32] = bytes.try_into().ok()?;
    let their = PublicKey::from(arr);
    let shared = my_secret.diffie_hellman(&their);
    shared.was_contributory().then(|| *shared.as_bytes())
}

/// ChaCha20-Poly1305 加密：返回 `nonce || ciphertext`。
pub fn seal(shared: &[u8; 32], plaintext: &[u8]) -> Option<Vec<u8>> {
    let cipher = ChaCha20Poly1305::new(Key::from_slice(shared));
    let mut nonce = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce);
    let ct = cipher.encrypt(Nonce::from_slice(&nonce), plaintext).ok()?;
    let mut out = Vec::with_capacity(NONCE_LEN + ct.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Some(out)
}

/// ChaCha20-Poly1305 解密：输入 `nonce || ciphertext`。
pub fn open(shared: &[u8; 32], data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < NONCE_LEN {
        return None;
    }
    let (nonce, ct) = data.split_at(NONCE_LEN);
    let cipher = ChaCha20Poly1305::new(Key::from_slice(shared));
    cipher.decrypt(Nonce::from_slice(nonce), ct).ok()
}

/// 按协议上下文分离用途和方向。AAD 同时绑定密钥派生和 AEAD。
pub(crate) fn derive_v2(shared: &[u8; 32], context: &[u8]) -> Option<[u8; 32]> {
    use ring::hkdf::{Salt, HKDF_SHA256};
    let prk = Salt::new(HKDF_SHA256, b"gosslan/e2ee/v2").extract(shared);
    let mut key = [0u8; 32];
    prk.expand(&[context], HKDF_SHA256)
        .ok()?
        .fill(&mut key)
        .ok()?;
    Some(key)
}

pub(crate) fn seal_v2(key: &[u8; 32], aad: &[u8], msg: &[u8]) -> Option<Vec<u8>> {
    let mut nonce = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce);
    let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
    let ct = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            chacha20poly1305::aead::Payload { msg, aad },
        )
        .ok()?;
    Some([nonce.as_slice(), &ct].concat())
}

pub(crate) fn open_v2(key: &[u8; 32], aad: &[u8], bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < NONCE_LEN + 16 {
        return None;
    }
    let (nonce, msg) = bytes.split_at(NONCE_LEN);
    ChaCha20Poly1305::new(Key::from_slice(key))
        .decrypt(
            Nonce::from_slice(nonce),
            chacha20poly1305::aead::Payload { msg, aad },
        )
        .ok()
}

/// 封装使用一次性发送密钥，公钥与密文都由外层群主签名覆盖。
pub(crate) fn wrap_group_v2(recipient: &str, aad: &[u8], raw: &[u8; 32]) -> Option<String> {
    let secret = StaticSecret::random_from_rng(OsRng);
    let key = derive_v2(&shared_secret(&secret, recipient)?, aad)?;
    let sealed = seal_v2(&key, aad, raw)?;
    Some(STANDARD.encode([PublicKey::from(&secret).as_bytes().as_slice(), &sealed].concat()))
}

pub(crate) fn unwrap_group_v2(local: &Identity, aad: &[u8], sealed: &str) -> Option<[u8; 32]> {
    let data = STANDARD.decode(sealed).ok()?;
    if data.len() != 32 + NONCE_LEN + 32 + 16 {
        return None;
    }
    let (public, payload) = data.split_at(32);
    let key = derive_v2(&local.dh(&STANDARD.encode(public))?, aad)?;
    open_v2(&key, aad, payload)?.try_into().ok()
}

/// 群密钥加密（对称）。
pub fn seal_symmetric(key: &[u8; 32], plaintext: &[u8]) -> Option<Vec<u8>> {
    seal(key, plaintext)
}

/// 群密钥解密（对称）。
pub fn open_symmetric(key: &[u8; 32], data: &[u8]) -> Option<Vec<u8>> {
    open(key, data)
}

/// 生成随机对称密钥（群密钥）。
pub fn random_key() -> [u8; 32] {
    let mut k = [0u8; 32];
    OsRng.fill_bytes(&mut k);
    k
}

/// 字节 → **小写**十六进制。全仓唯一的一份（审计 DUP-04）。
///
/// ## 为什么住在这里
/// 这个域是叶子（`docs/domains.data.mjs` 里 `identity` 的 `consumes: []`）：协议层、传输层、
/// 文件层、命令层全都在它下面，所以"给摘要/密钥写成可读串"这件事放在这里**不会新增任何向上依赖**。
/// 放 `network/file.rs` 会让 `protocol.rs` 反过来依赖网络层 —— 那是方向错误，不是风格问题。
///
/// ## 为什么值得收成一家
/// 原先生产码与测试里各有 14 处逐字相同的 `.iter().map(|b| format!("{b:02x}")).collect()`。
/// 重复不报错，坏起来是一格一格地坏：谁写成 `{b:02X}`（大写）或与某处 `eq_ignore_ascii_case`
/// 的宽松比较一错开，校验就会在**特定那条内容**上失败，而现场只看到"完整性校验失败"。
/// 现在形状只有一处，判据 `crypto::tests::hex_encoding_has_exactly_one_home` 守着它。
pub fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        // 常量格式串不会真的失败；`let _` 是为了不引入 unwrap 这条 panic 站点。
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// 字节的 SHA-256（小写 hex）。哈希与表示**必须一起定**，否则两侧会漂。
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(bytes);
    hex_lower(&h.finalize())
}

/// 用 Ed25519 公钥校验签名。
/// 一方的身份三元组（设备 ID + 两把公钥），用于派生安全码。
pub struct SafetyParty<'a> {
    pub device_id: &'a str,
    pub x25519_pubkey: &'a str,
    pub ed25519_pubkey: &'a str,
}

/// **安全码**（Safety Number）：由双方身份派生的短数字串，供**带外核对**。
///
/// ## 为什么必须对称
/// 核对的前提是双方各自算出的码**一致**。若把「我」和「对方」按位置喂进哈希，
/// A 看到的和 B 看到的会是两个完全不同的串，当面或电话核对就无从比起。
/// 这里把两方按 `device_id` 的**字典序**排列后再哈希 —— device_id 恒为 ASCII，
/// 两端排序结果必然相同，于是双方得到同一个码。
///
/// ## 它解决什么
/// 这是 TOFU（首次接触）唯一的解法。广播/Hello 里的公钥即便自签名也只证明
/// 「持有该私钥」，不证明「他就是那个 device_id」—— 攻击者可以抢先冒充。
/// 但只要双方在带外（当面、电话、另一条已知可信的信道）比对这串数字，
/// 就能发现中间人的存在：中间人持有的密钥对与真实对端不同，算出的码必然不同。
///
/// ## 覆盖范围
/// 两方的 device_id + 各自的 X25519 与 Ed25519 公钥，共 6 个字段，
/// **任一被替换码都会变**。域前缀 `gosslan-safety-v1` 与其它哈希隔离。
///
/// 输出 6 组 × 5 位十进制（30 位 ≈ 100 bit），比完整公钥好读、比 4 位尾码有实际强度。
pub fn safety_number(a: &SafetyParty<'_>, b: &SafetyParty<'_>) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"gosslan-safety-v1");
    // 规范序：字典序小的排前面，保证双方算出同一个码
    let (first, second) = if a.device_id <= b.device_id {
        (a, b)
    } else {
        (b, a)
    };
    for p in [first, second] {
        for field in [p.device_id, p.x25519_pubkey, p.ed25519_pubkey] {
            h.update(field.as_bytes());
            h.update([0u8]); // 分隔符：防止 "ab"+"c" 与 "a"+"bc" 撞成同一串
        }
    }
    let digest = h.finalize();
    // 每 5 字节取 4 字节 → 0..100000 → 5 位十进制（截断取模，与 Signal 的展示法同源）
    digest
        .chunks(5)
        .take(6)
        .map(|c| {
            let mut buf = [0u8; 4];
            buf.copy_from_slice(&c[..4]);
            format!("{:05}", u32::from_be_bytes(buf) % 100_000)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn verify_signature(pubkey_b64: &str, data: &[u8], sig_b64: &str) -> bool {
    let Ok(pk) = STANDARD.decode(pubkey_b64) else {
        return false;
    };
    let Ok(sig) = STANDARD.decode(sig_b64) else {
        return false;
    };
    let Ok(pk): Result<[u8; 32], _> = pk.try_into() else {
        return false;
    };
    let Ok(sig): Result<[u8; 64], _> = sig.try_into() else {
        return false;
    };
    let Ok(vk) = VerifyingKey::from_bytes(&pk) else {
        return false;
    };
    let sig = Signature::from_bytes(&sig);
    vk.verify(data, &sig).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn party<'a>(id: &'a Identity, device_id: &'a str) -> (String, String, String) {
        (
            device_id.to_string(),
            id.x25519_public_b64(),
            id.ed25519_public_b64(),
        )
    }

    fn as_party<'a>(t: &'a (String, String, String)) -> SafetyParty<'a> {
        SafetyParty {
            device_id: &t.0,
            x25519_pubkey: &t.1,
            ed25519_pubkey: &t.2,
        }
    }

    /// **对称性**是安全码能用于核对的前提：A 看到的必须与 B 看到的完全相同，
    /// 否则当面/电话核对无从比起（这道题错了整个功能就是白做的）。
    #[test]
    fn safety_number_is_symmetric() {
        let a = Identity::generate();
        let b = Identity::generate();
        let pa = party(&a, "device-aaa");
        let pb = party(&b, "device-bbb");

        let from_a = safety_number(&as_party(&pa), &as_party(&pb));
        let from_b = safety_number(&as_party(&pb), &as_party(&pa));
        assert_eq!(from_a, from_b, "双方必须算出同一个码");
        // 字典序与传入顺序无关：把 id 换成反序也要一致
        let pa2 = party(&a, "zzz-last");
        let pb2 = party(&b, "aaa-first");
        assert_eq!(
            safety_number(&as_party(&pa2), &as_party(&pb2)),
            safety_number(&as_party(&pb2), &as_party(&pa2)),
        );
    }

    #[test]
    fn safety_number_is_deterministic_and_well_formed() {
        let a = Identity::generate();
        let b = Identity::generate();
        let pa = party(&a, "d1");
        let pb = party(&b, "d2");
        let n = safety_number(&as_party(&pa), &as_party(&pb));
        assert_eq!(
            n,
            safety_number(&as_party(&pa), &as_party(&pb)),
            "同输入同输出"
        );

        let groups: Vec<&str> = n.split(' ').collect();
        assert_eq!(groups.len(), 6, "6 组");
        for g in &groups {
            assert_eq!(g.len(), 5, "每组 5 位：{g}");
            assert!(g.bytes().all(|c| c.is_ascii_digit()), "只含十进制数字：{g}");
        }
    }

    /// 中间人检测的根据：**任一方任一字段被替换，码都必须变**。
    /// 尤其要覆盖 X25519 —— 攻击者能做的最有价值的事就是把加密公钥换成自己的。
    #[test]
    fn safety_number_changes_on_any_field_replacement() {
        let a = Identity::generate();
        let b = Identity::generate();
        let base_a = party(&a, "d-a");
        let base_b = party(&b, "d-b");
        let base = safety_number(&as_party(&base_a), &as_party(&base_b));

        // 换对方的 device_id（冒充者最省事的伪装：只改 id 不改密钥）
        let mut t = base_b.clone();
        t.0 = "d-b-impersonated".to_string();
        assert_ne!(
            base,
            safety_number(&as_party(&base_a), &as_party(&t)),
            "换 device_id"
        );

        // 换对方的加密公钥（真正的中间人攻击：把 ECDH 目标换成攻击者）
        let mut t = base_b.clone();
        t.1 = Identity::generate().x25519_public_b64();
        assert_ne!(
            base,
            safety_number(&as_party(&base_a), &as_party(&t)),
            "换 X25519"
        );

        // 换对方的签名公钥
        let mut t = base_b.clone();
        t.2 = Identity::generate().ed25519_public_b64();
        assert_ne!(
            base,
            safety_number(&as_party(&base_a), &as_party(&t)),
            "换 Ed25519"
        );

        // 换我自己的字段同样要变（否则「只有对方变了才报警」会漏掉另一半）
        let mut t = base_a.clone();
        t.1 = Identity::generate().x25519_public_b64();
        assert_ne!(
            base,
            safety_number(&as_party(&t), &as_party(&base_b)),
            "换我自己的 X25519"
        );
    }

    /// 字段分隔：`("ab","c")` 与 `("a","bc")` 不得撞成同一个码。
    #[test]
    fn safety_number_separates_concatenated_fields() {
        let a = Identity::generate();
        let b = Identity::generate();
        let t1 = ("ab".to_string(), "c".to_string(), "x".to_string());
        let t2 = ("a".to_string(), "bc".to_string(), "x".to_string());
        let anchor = party(&b, "d-b");
        assert_ne!(
            safety_number(&as_party(&t1), &as_party(&anchor)),
            safety_number(&as_party(&t2), &as_party(&anchor)),
            "拼接歧义必须由分隔符消除"
        );
        let _ = a; // a 仅为保持生成的设备身份互不相同
    }

    #[test]
    fn ecdh_symmetry() {
        let a = Identity::generate();
        assert!(a.dh(&STANDARD.encode([0u8; 32])).is_none());
        let b = Identity::generate();
        let sa = a.dh(&b.x25519_public_b64()).unwrap();
        let sb = b.dh(&a.x25519_public_b64()).unwrap();
        assert_eq!(sa, sb);
    }

    #[test]
    fn seal_open_roundtrip() {
        let key = random_key();
        let msg = b"hello p2p";
        let sealed = seal_symmetric(&key, msg).unwrap();
        assert_eq!(open_symmetric(&key, &sealed).unwrap(), msg);
    }

    #[test]
    fn signature_verifies() {
        let id = Identity::generate();
        let msg = b"message id";
        let sig = id.sign_b64(msg);
        assert!(verify_signature(&id.ed25519_public_b64(), msg, &sig));
        assert!(!verify_signature(
            &id.ed25519_public_b64(),
            b"tampered",
            &sig
        ));
    }

    // ---------------- RP 专属密钥能力封装（INV-P18 延伸，#3） ----------------

    /// 生成 → 持久化导出 → 重建 → 签名 全链路在 crypto 边界内自洽：
    /// 重建出的密钥与原件签同一份消息得到**可被同一公钥验证**的签名。
    #[test]
    fn rp_key_secret_roundtrip_and_signature_verifies() {
        let key = RpKey::generate();
        let secret = key.rp_secret_b64();
        // 导出的是 32B seed 的 base64(std)。
        assert_eq!(STANDARD.decode(&secret).unwrap().len(), 32);
        let restored = RpKey::from_secret_b64(&secret).expect("合法 seed 必须能重建");
        let msg = b"gosslan-device-auth assertion";
        let sig = restored.sign(msg);
        let vk = VerifyingKey::from_bytes(&key.public_key_bytes()).unwrap();
        assert!(vk.verify(msg, &Signature::from_bytes(&sig)).is_ok());
        // 反例：篡改消息后验签必失败。
        assert!(vk
            .verify(b"tampered", &Signature::from_bytes(&sig))
            .is_err());
    }

    /// 每次生成独立密钥（跨 RP 不关联）；损坏的 seed 明确拒绝，不静默兜底。
    #[test]
    fn rp_keys_are_distinct_and_corrupt_seed_rejected() {
        let a = RpKey::generate();
        let b = RpKey::generate();
        assert_ne!(a.public_key_bytes(), b.public_key_bytes());
        assert_ne!(a.rp_secret_b64(), b.rp_secret_b64());
        assert!(RpKey::from_secret_b64("not-base64!!").is_none());
        assert!(
            RpKey::from_secret_b64(&STANDARD.encode([1u8; 16])).is_none(),
            "非 32 字节拒"
        );
    }

    // ---------------- 字节 → hex 只有一个家（审计 DUP-04） ----------------

    #[test]
    fn hex_lower_prints_two_digit_lowercase_groups() {
        assert_eq!(hex_lower(&[]), "");
        assert_eq!(hex_lower(&[0x00, 0x0f, 0xa1, 0xff]), "000fa1ff");
    }

    #[test]
    fn sha256_hex_matches_a_known_vector() {
        // 已知向量（空串的 SHA-256）。哈希与**表示**必须一起定：有人改大写或换编码，
        // 这条与 `hex_encoding_has_exactly_one_home` 会一起红。
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    /// **形状判据**：`:02x` 这种逐字节 hex 表达式只许住在 `crypto.rs`。
    ///
    /// 为什么按形状而不是按清单：本仓的重复实现从来不是"抄了一份没登记"，而是
    /// "第 N+1 处又写了一遍" —— 清单看不见新增那一处，形状可以。
    /// `{b:02x}` 与 `{:02x}` 两种写法都算（历史上就是这样分叉出两种的）。
    #[test]
    fn hex_encoding_has_exactly_one_home() {
        let files = crate::logging::production_rs_files();
        assert!(
            files.len() > 100,
            "只扫到 {} 个 .rs ⇒ 目录走错了，这条判据是在空集上恒绿",
            files.len()
        );
        let offenders: Vec<String> = files
            .iter()
            .filter_map(|p| {
                let text = std::fs::read_to_string(p).ok()?;
                text.contains(":02x").then(|| crate::logging::rel_to_src(p))
            })
            .collect();
        assert_eq!(
            offenders,
            vec!["crypto.rs".to_string()],
            "字节→hex 的形状出现在家之外（每多一处就多一份会漂的实现）：{offenders:?}"
        );
        // 家必须真在跑数据：调用点太少 = 加了家没人接（本仓判过的形状）。
        let callers: usize = files
            .iter()
            .filter_map(|p| std::fs::read_to_string(p).ok())
            .filter(|t| !t.contains("pub fn hex_lower"))
            .map(|t| {
                t.matches("crypto::hex_lower(").count() + t.matches("crypto::sha256_hex(").count()
            })
            .sum();
        assert!(
            callers >= 10,
            "那个家只有 {callers} 处调用 ⇒ 大概是加了家没接线"
        );
    }

    /// 正控：同一把尺子必须认得出"外面又长了一份"，也不许把"调用家"误判成第二份。
    #[test]
    fn the_shape_matcher_actually_catches_a_second_copy() {
        let copy =
            "fn other(b: &[u8]) -> String { b.iter().map(|x| format!(\"{x:02x}\")).collect() }";
        assert!(
            copy.contains(":02x"),
            "matcher 认不出新的拷贝 ⇒ 上面那条判据不作数"
        );
        let call_home = "fn ok(b: &[u8]) -> String { crate::crypto::hex_lower(b) }";
        assert!(!call_home.contains(":02x"), "调用家的写法不该被判成第二份");
    }
}
