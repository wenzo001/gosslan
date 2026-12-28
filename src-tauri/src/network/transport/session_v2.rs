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
