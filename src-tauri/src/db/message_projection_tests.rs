// 职责边界：
// - message_projection.rs 的行为测试（消息落库与会话投影的原子性）
//!
//! 钉住的是 F4 的整条命脉：**消息行与会话投影要么一起成、要么一起不成**。
//! 以前是"先写消息、再单独写投影"，投影失败只留一行 warn ⇒ 留下
//! 「消息在库里、会话摘要与未读停在旧值」的半状态，而 unread 是只增计数器
//! ⇒ 漏加一次就是**永久偏差**，没有任何重建路径。
use super::*;
use rusqlite::Connection;

fn mem() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    conn
}

fn rec(msg_id: &str, conv_id: &str) -> MessageRecord {
    MessageRecord {
        fail_code: None,
        id: 0,
        msg_id: msg_id.into(),
        conv_id: conv_id.into(),
        sender_id: "peer-a".into(),
        receiver_id: "me".into(),
        kind: "text".into(),
        content: "hi".into(),
        ts: 1,
        seq: 1,
        status: "delivered".into(),
        mention_targets: None,
        local_id: None,
    }
}

fn touch_projection(unread_inc: i64) -> ConversationProjection {
    ConversationProjection::Touch {
        kind: "single",
        name: "peer-a".into(),
        avatar: None,
        preview: "hi".into(),
        unread_inc,
    }
}

/// 正常路径：消息、会话摘要、未读三者一起落地。
#[test]
fn message_and_projection_land_together() {
    let conn = mem();
    let inserted =
        persist_message_and_project(&conn, &rec("m1", "peer-a"), &touch_projection(1)).unwrap();
    assert!(inserted);
    let conv = get_conversation(&conn, "peer-a").expect("会话行应当存在");
    assert_eq!(conv.last_msg.as_deref(), Some("hi"));
    assert_eq!(conv.unread, 1);
}

/// **核心反例**：投影写失败 ⇒ 消息**不许**留在库里。
///
/// 投影失败必须上抛（调用方据此不回 Ack ⇒ 发送方重试），
/// 而不是"收到一条看不见的消息"。
#[test]
fn projection_failure_rolls_the_message_back() {
    let conn = mem();
    // 让会话表写不进去：给它挂一个一写就报的触发器。
    conn.execute_batch(
        "CREATE TRIGGER block_conv BEFORE INSERT ON conversations
         BEGIN SELECT RAISE(ABORT, 'simulated projection failure'); END",
    )
    .unwrap();
    let r = persist_message_and_project(&conn, &rec("m1", "peer-a"), &touch_projection(1));
    assert!(r.is_err(), "投影失败必须上抛，不能被吞");
    assert!(
        !message_exists(&conn, "m1"),
        "投影失败时消息不许留在库里（那正是半状态）"
    );
}

/// 重复投递（同一 msg_id）不产生投影副作用 —— 未读不会被 +2。
#[test]
fn duplicate_delivery_does_not_touch_the_conversation_again() {
    let conn = mem();
    let r = rec("m1", "peer-a");
    assert!(persist_message_and_project(&conn, &r, &touch_projection(1)).unwrap());
    // 第二次：命中幂等 ⇒ Ok(false) ⇒ 不再投影 ⇒ 未读仍是 1。
    assert!(!persist_message_and_project(&conn, &r, &touch_projection(1)).unwrap());
    let conv = get_conversation(&conn, "peer-a").unwrap();
    assert_eq!(conv.unread, 1, "重复投递不得让未读 +2");
}

/// 静默形状（表情回应 / system）：会话行必须存在，但**不计未读、不改预览**。
#[test]
fn silent_projection_creates_the_row_without_counting_unread() {
    let conn = mem();
    let projection = ConversationProjection::Ensure {
        kind: "single",
        name: "peer-a".into(),
        avatar: None,
    };
    assert!(persist_message_and_project(&conn, &rec("m1", "peer-a"), &projection).unwrap());
    let conv = get_conversation(&conn, "peer-a").expect("会话行应当存在");
    assert_eq!(conv.unread, 0, "静默类不计未读");
    assert_eq!(conv.last_msg.as_deref(), None, "静默类不改预览");
}

/// 会话时钟随消息一起推进（漏掉它 ⇒ 本机后续消息会排到历史前面）。
#[test]
fn the_conversation_clock_moves_with_the_message() {
    let conn = mem();
    let mut r = rec("m1", "peer-a");
    r.seq = 42;
    assert!(persist_message_and_project(&conn, &r, &touch_projection(1)).unwrap());
    assert_eq!(get_clock(&conn, "peer-a"), 42);
}
