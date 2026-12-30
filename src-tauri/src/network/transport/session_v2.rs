//! 每条 TCP 连接单独协商。Hello 仍可由旧端解析，确认完成前不注册链路。
use super::{decode_frame, read_frame, write_frame, Message, WriteError};
use crate::{crypto, transport::tcp};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::io::{self, ErrorKind};
use tokio::io::{AsyncRead, AsyncWrite};
use x25519_dalek::{PublicKey, StaticSecret};

// Pin only after both encrypted Finished frames have been verified.
fn check_session_floor(
    conn: &rusqlite::Connection,
    peer: &str,
    confirmed: bool,
) -> rusqlite::Result<bool> {
    let key = format!("tcp-session-v2:{peer}");
    match crate::db::get_setting_checked(conn, &key)? {
        Some(_) => Ok(confirmed),
        None if confirmed => {
            crate::db::set_setting(conn, &key, "1")?;
            Ok(true)
        }
        None => Ok(true),
    }
}

pub(super) fn allow_session(state: &crate::state::AppState, peer: &str, confirmed: bool) -> bool {
    let result = {
        let conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
        check_session_floor(&conn, peer, confirmed)
    };
    match result {
        Ok(true) => true,
        Ok(false) => {
            state.logger.warn(
                "transport",
                format!("code=TCP_SESSION_DOWNGRADE_BLOCKED peer={peer}"),
            );
            false
        }
        Err(e) => {
            state.logger.error(
                "transport",
                format!("code=TCP_SESSION_FLOOR_FAILED peer={peer} err={e}"),
            );
            false
        }
    }
}

/// 公网中转链路里的 V2 会话角色。
///
/// 普通 TCP 的发起/应答由「谁拨了 socket」决定；公网中转两端都在拨**服务器**，
/// 所以必须由双方已验证的设备身份派生出同一个、互补的角色，否则两端都会发
/// `prior=None` 的 dial offer，再各自拿 `Some(对方 Hello)` 去验签 ⇒ 必然
/// `invalid v2 handshake`（7.27.x 的真实故障）。字典序大的一方当拨号方，
/// 与普通 TCP/LAN 的确定性拨号方一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RelaySessionRole {
    Dialer,
    Acceptor,
}

pub(super) fn relay_session_role(my_id: &str, peer_id: &str) -> Option<RelaySessionRole> {
    if my_id == peer_id {
        return None;
    }
    Some(if my_id > peer_id {
        RelaySessionRole::Dialer
    } else {
        RelaySessionRole::Acceptor
    })
}

/// 中转会话握手失败的阶段分型：外层 `RELAY_DIAL_FAILED` 日志据此给出可定位的错误码。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum HandshakeError {
    Write(String),
    Read(String),
    Rejected(String),
    InvalidV2,
    Confirm(String),
}

impl HandshakeError {
    pub(super) fn stage(&self) -> &'static str {
        match self {
            Self::Write(_) => "hello_write",
            Self::Read(_) => "hello_read",
            Self::Rejected(_) => "identity",
            Self::InvalidV2 => "session_v2_verify",
            Self::Confirm(_) => "session_v2_confirm",
        }
    }
}

pub(super) struct EstablishedSession {
    pub peer_hello: Message,
    pub peer_id: String,
    pub x25519_pubkey: String,
    pub ed25519_pubkey: String,
    pub send: Option<Direction>,
    pub recv: Option<Direction>,
}

fn hello_identity(hello: &Message) -> Option<(&str, &str, &str)> {
    match hello {
        Message::Hello {
            device_id,
            x25519_pubkey,
            ed25519_pubkey,
            ..
        } => Some((device_id, x25519_pubkey, ed25519_pubkey)),
        _ => None,
    }
}

/// 公网中转的 Hello + V2 会话握手：与普通 TCP 共用同一套 `offer`/`verify`/`confirm`，
/// 唯一差别是角色来自已验签身份的稳定排序（见 [`relay_session_role`]）。
///
/// - 拨号方：发带 offer 的 Hello → 收对端应答 → 验签/验 V2 → `confirm(inbound=false)`；
/// - 应答方：收对端 Hello → 验签 → 以 `prior=Some(first)` 发带 offer 的应答 → `confirm(inbound=true)`。
///
/// `authorize` 由调用方提供：中转外层已用好友表绑定的 Ed25519 验过协商线，这里再把
/// Hello 的 device_id / 绑定公钥 / 签名核一遍（与入站同一安全等级）。确认完成前绝不
/// 返回成功，调用方不得在此之前登记链路。
#[allow(clippy::too_many_arguments)]
pub(super) async fn relay_handshake<R, W, A>(
    r: &mut R,
    w: &mut W,
    role: RelaySessionRole,
    me: &str,
    peer: &str,
    identity: &crypto::Identity,
    mut hello: Message,
    authorize: A,
) -> Result<EstablishedSession, HandshakeError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    A: FnOnce(&Message) -> Result<(), String>,
{
    match role {
        RelaySessionRole::Dialer => {
            let secret =
                offer(&mut hello, identity, peer, None).map_err(|_| HandshakeError::InvalidV2)?;
            write_frame(w, &hello)
                .await
                .map_err(|e| HandshakeError::Write(e.reason()))?;
            let first = read_frame(r)
                .await
                .map_err(|e| HandshakeError::Read(e.to_string()))?;
            let Some((peer_id, x25519_pubkey, ed25519_pubkey)) = hello_identity(&first) else {
                return Err(HandshakeError::Rejected(
                    "握手失败: 对端首帧不是 Hello".to_string(),
                ));
            };
            let (peer_id, x25519_pubkey, ed25519_pubkey) = (
                peer_id.to_string(),
                x25519_pubkey.to_string(),
                ed25519_pubkey.to_string(),
            );
            authorize(&first).map_err(HandshakeError::Rejected)?;
            let public = verify(&first, me, Some(&hello)).map_err(|_| HandshakeError::InvalidV2)?;
            let (send, recv) = match public {
                Some(public) => {
                    let pair = confirm(r, w, secret, public, &hello, &first, false)
                        .await
                        .map_err(|e| HandshakeError::Confirm(e.to_string()))?;
                    (pair.0, pair.1)
                }
                None => (None, None),
            };
            Ok(EstablishedSession {
                peer_hello: first,
                peer_id,
                x25519_pubkey,
                ed25519_pubkey,
                send,
                recv,
            })
        }
        RelaySessionRole::Acceptor => {
            let first = read_frame(r)
                .await
                .map_err(|e| HandshakeError::Read(e.to_string()))?;
            let Some((peer_id, x25519_pubkey, ed25519_pubkey)) = hello_identity(&first) else {
                return Err(HandshakeError::Rejected(
                    "握手失败: 对端首帧不是 Hello".to_string(),
                ));
            };
            let (peer_id, x25519_pubkey, ed25519_pubkey) = (
                peer_id.to_string(),
                x25519_pubkey.to_string(),
                ed25519_pubkey.to_string(),
            );
            authorize(&first).map_err(HandshakeError::Rejected)?;
            let public = verify(&first, me, None).map_err(|_| HandshakeError::InvalidV2)?;
            let secret = match public {
                Some(_) => Some(
                    offer(&mut hello, identity, peer, Some(&first))
                        .map_err(|_| HandshakeError::InvalidV2)?,
                ),
                None => None,
            };
            write_frame(w, &hello)
                .await
                .map_err(|e| HandshakeError::Write(e.reason()))?;
            let (send, recv) = match (secret, public) {
                (Some(secret), Some(public)) => {
                    let pair = confirm(r, w, secret, public, &first, &hello, true)
                        .await
                        .map_err(|e| HandshakeError::Confirm(e.to_string()))?;
                    (pair.0, pair.1)
                }
                _ => (None, None),
            };
            Ok(EstablishedSession {
                peer_hello: first,
                peer_id,
                x25519_pubkey,
                ed25519_pubkey,
                send,
                recv,
            })
        }
    }
}

fn invalid() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "invalid v2 session")
}

fn transcript(
    hello: &Message,
    prior: Option<&Message>,
    target: &str,
    public: &str,
) -> io::Result<Vec<u8>> {
    let mut frame = hello.clone();
    let Message::Hello { session_v2, .. } = &mut frame else {
        return Err(invalid());
    };
    *session_v2 = None;
    serde_json::to_vec(&(
        "gosslan/tcp/v2/X25519-HKDF-SHA256-ChaCha20Poly1305",
        prior,
        frame,
        target,
        public,
    ))
    .map_err(|_| invalid())
}

pub(super) fn offer(
    hello: &mut Message,
    identity: &crypto::Identity,
    target: &str,
    prior: Option<&Message>,
) -> io::Result<StaticSecret> {
    let secret = StaticSecret::random_from_rng(rand_core::OsRng);
    let public = STANDARD.encode(PublicKey::from(&secret).as_bytes());
    let sig = identity.sign_b64(&transcript(hello, prior, target, &public)?);
    let Message::Hello { session_v2, .. } = hello else {
        return Err(invalid());
    };
    *session_v2 = Some(Box::new([target.to_owned(), public, sig]));
    Ok(secret)
}

pub(super) fn verify<'a>(
    hello: &'a Message,
    me: &str,
    prior: Option<&Message>,
) -> io::Result<Option<&'a str>> {
    let Message::Hello {
        session_v2,
        ed25519_pubkey,
        ..
    } = hello
    else {
        return Err(invalid());
    };
    let Some(proof) = session_v2.as_deref() else {
        return Ok(None);
    };
    let [target, public, sig] = proof;
    if !(target == me || (target.is_empty() && prior.is_none()))
        || !crypto::verify_signature(
            ed25519_pubkey,
            &transcript(hello, prior, target, public)?,
            sig,
        )
    {
        return Err(invalid());
    }
    Ok(Some(public))
}

pub(super) struct Direction {
    key: [u8; 32],
    context: Vec<u8>,
    seq: u64,
}

impl Direction {
    fn aad(&self) -> Vec<u8> {
        [self.context.as_slice(), &self.seq.to_be_bytes()].concat()
    }
    fn seal(&self, raw: &[u8]) -> io::Result<Vec<u8>> {
        crypto::seal_v2(&self.key, &self.aad(), raw).ok_or_else(invalid)
    }
    fn open(&mut self, bytes: &[u8]) -> io::Result<Vec<u8>> {
        let raw = crypto::open_v2(&self.key, &self.aad(), bytes).ok_or_else(invalid)?;
        self.advance()?;
        Ok(raw)
    }
    fn advance(&mut self) -> io::Result<()> {
        self.seq = self.seq.checked_add(1).ok_or_else(invalid)?;
        Ok(())
    }
}

fn directions(
    secret: StaticSecret,
    public: &str,
    dial: &Message,
    reply: &Message,
) -> io::Result<(Direction, Direction)> {
    let shared = crypto::shared_secret(&secret, public).ok_or_else(invalid)?;
    let hash = crypto::sha256_hex(&serde_json::to_vec(&(dial, reply)).map_err(|_| invalid())?);
    let build = |purpose: &str| -> io::Result<Direction> {
        let context = format!("gosslan/v2/tcp/{purpose}/{hash}").into_bytes();
        Ok(Direction {
            key: crypto::derive_v2(&shared, &context).ok_or_else(invalid)?,
            context,
            seq: 0,
        })
    };
    Ok((build("dial-to-accept")?, build("accept-to-dial")?))
}

pub(super) async fn confirm<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    r: &mut R,
    w: &mut W,
    secret: StaticSecret,
    public: &str,
    dial: &Message,
    reply: &Message,
    inbound: bool,
) -> io::Result<(Option<Direction>, Option<Direction>)> {
    let (a, b) = directions(secret, public, dial, reply)?;
    let (mut tx, mut rx) = if inbound { (b, a) } else { (a, b) };
    tcp::write_bytes(w, &tx.seal(b"finished")?).await?;
    tx.advance()?;
    if rx.open(&tcp::read_bytes_capped(r, 64).await?)? != b"finished" {
        return Err(invalid());
    }
    Ok((Some(tx), Some(rx)))
}

pub(super) async fn write<W: AsyncWrite + Unpin>(
    w: &mut W,
    msg: &Message,
    session: &mut Option<Direction>,
) -> Result<(), WriteError> {
    let Some(tx) = session else {
        return write_frame(w, msg).await;
    };
    let raw = serde_json::to_vec(msg).map_err(|e| WriteError::Local(e.to_string()))?;
    let sealed = tx.seal(&raw).map_err(WriteError::Socket)?;
    if sealed.len() > crate::protocol::MAX_FRAME {
        return Err(WriteError::Local("v2 frame too large".into()));
    }
    tcp::write_bytes(w, &sealed)
        .await
        .map_err(WriteError::Socket)?;
    tx.advance().map_err(WriteError::Socket)
}

pub(super) async fn read<R: AsyncRead + Unpin>(
    r: &mut R,
    session: &mut Option<Direction>,
) -> io::Result<Message> {
    let Some(rx) = session else {
        return read_frame(r).await;
    };
    let bytes = tcp::read_bytes(r).await?;
    decode_frame(&rx.open(&bytes)?).map_err(|_| invalid())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmed_tcp_session_disallows_legacy_reconnect_only_for_that_peer() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        assert!(check_session_floor(&conn, "a", false).is_err());
        conn.execute_batch("CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT)")
            .unwrap();
        assert!(check_session_floor(&conn, "a", false).unwrap());
        assert!(check_session_floor(&conn, "a", true).unwrap());
        assert!(!check_session_floor(&conn, "a", false).unwrap());
        assert!(check_session_floor(&conn, "b", false).unwrap());
        assert!(check_session_floor(&conn, "a", true).unwrap());
    }

    fn hello(id: &str, identity: &crypto::Identity) -> Message {
        serde_json::from_value(serde_json::json!({
            "type":"hello", "device_id":id, "nickname":id, "tcp_port":1,
            "x25519_pubkey":identity.x25519_public_b64(), "ed25519_pubkey":identity.ed25519_public_b64(),
            "nonce":STANDARD.encode(crypto::random_key())
        })).unwrap()
    }

    /// 7.27.x 现场 `code=RELAY_DIAL_FAILED invalid v2 handshake` 的最小复现：
    /// 中转两端都走原先的主动拨号握手（各自 `offer(prior=None)`、再各自拿对方的
    /// Hello 当 `prior` 验签）⇒ 双方 transcript 不同，验签必然失败。
    #[test]
    fn both_relay_peers_as_dialers_fail_v2_verification() {
        let a = crypto::Identity::generate();
        let b = crypto::Identity::generate();
        let mut hello_a = hello("gosslan-aaa", &a);
        let mut hello_b = hello("gosslan-bbb", &b);
        let _sa = offer(&mut hello_a, &a, "gosslan-bbb", None).unwrap();
        let _sb = offer(&mut hello_b, &b, "gosslan-aaa", None).unwrap();
        // 主动方把对端回发的 Hello 当 prior；但对方也按 prior=None 签了自己的 offer。
        assert!(
            verify(&hello_b, "gosslan-aaa", Some(&hello_a)).is_err(),
            "两端都当发起方必须验签失败（这正是 invalid v2 handshake 的来源）"
        );
        assert!(verify(&hello_a, "gosslan-bbb", Some(&hello_b)).is_err());
    }

    #[test]
    fn relay_session_roles_are_complementary_and_stable() {
        for (a, b) in [
            ("gosslan-aaa", "gosslan-bbb"),
            ("gosslan-abcdef1234567", "gosslan-00000000001"),
            ("z", "a"),
        ] {
            let ra = relay_session_role(a, b).unwrap();
            let rb = relay_session_role(b, a).unwrap();
            assert_ne!(ra, rb, "两端必须得到互补角色：{a} vs {b}");
            assert_eq!(ra, relay_session_role(a, b).unwrap(), "角色必须稳定");
            assert_eq!(rb, relay_session_role(b, a).unwrap(), "角色必须稳定");
        }
        assert_eq!(
            relay_session_role("same", "same"),
            None,
            "身份相同必须拒绝，不能两端算出同一角色"
        );
    }

    #[tokio::test]
    async fn confirmed_session_binds_both_hellos_and_rejects_replay_reflection_and_plaintext() {
        let a = crypto::Identity::generate();
        let b = crypto::Identity::generate();
        let mut dial = hello("a", &a);
        let mut reply = hello("b", &b);
        assert_eq!(verify(&reply, "a", Some(&dial)).unwrap(), None);
        let sa = offer(&mut dial, &a, "b", None).unwrap();
        assert!(verify(&dial, "c", None).is_err());
        let sb = offer(&mut reply, &b, "a", Some(&dial)).unwrap();
        assert!(verify(&reply, "a", Some(&hello("a", &a))).is_err());
        let pa = verify(&dial, "b", None).unwrap().unwrap();
        let pb = verify(&reply, "a", Some(&dial)).unwrap().unwrap();
        let (left, right) = tokio::io::duplex(4096);
        let (mut ar, mut aw) = tokio::io::split(left);
        let (mut br, mut bw) = tokio::io::split(right);
        let (one, two) = tokio::join!(
            confirm(&mut ar, &mut aw, sa, pb, &dial, &reply, false),
            confirm(&mut br, &mut bw, sb, pa, &dial, &reply, true)
        );
        let (mut at, mut ax) = one.unwrap();
        let (_, mut bx) = two.unwrap();
        let sealed = at.as_ref().unwrap().seal(b"test").unwrap();
        assert!(ax.as_mut().unwrap().open(&sealed).is_err());
        assert!(bx.as_mut().unwrap().open(b"plaintext").is_err());
        write(&mut aw, &dial, &mut at).await.unwrap();
        let frame = read(&mut br, &mut bx).await.unwrap();
        assert!(matches!(frame, Message::Hello { .. }));
        assert!(bx.as_mut().unwrap().open(&sealed).is_err());
    }
}
