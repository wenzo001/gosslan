// 职责边界：
// - peer 投递槽位闸门（mark_peer_sending / release_peer_send / PeerSendGuard）的行为断言
// - 源码守卫：两条投递循环都必须走这个家，不许再把 remove 手写在任务体末尾
#[cfg(test)]
mod helpers_gate_tests {
    use super::{mark_peer_sending, release_peer_send, PeerSendGuard};
    use std::sync::Mutex;

    type Gate = Mutex<std::collections::HashSet<String>>;

    fn empty_gate() -> Gate {
        Mutex::new(std::collections::HashSet::new())
    }

    /// 抢占的互斥面：同一 peer 第二次必须抢不到（这就是"串行"的全部含义），
    /// 不同 peer 之间必须并行（闸门的键是 peer，不是全局）。
    #[test]
    fn second_claim_for_the_same_peer_is_refused() {
        let set = empty_gate();
        assert!(
            mark_peer_sending(&set, "peer-a"),
            "空闲时必须抢得到 peer-a"
        );
        assert!(
            !mark_peer_sending(&set, "peer-a"),
            "同一个 peer 不能同时跑两个投递任务"
        );
        assert!(
            mark_peer_sending(&set, "peer-b"),
            "不同 peer 之间必须并行"
        );
    }

    /// 正常离开作用域要归还，否则下一次连接事件永远抢不到 ⇒ 文件永远卡在「发送中 0%」。
    #[test]
    fn guard_releases_when_the_scope_ends() {
        let set = empty_gate();
        assert!(mark_peer_sending(&set, "peer-a"));
        {
            let _guard = PeerSendGuard::new(&set, "peer-a");
            assert!(!mark_peer_sending(&set, "peer-a"), "持有期间不许被抢走");
        }
        assert!(
            mark_peer_sending(&set, "peer-a"),
            "守卫离开作用域后必须能再次抢占"
        );
    }

    /// ★ 这条才是本轮修的东西：投递体里一次 panic 之后槽位必须跟着展开一起归还。
    /// 旧写法把 `remove` 手写在 spawn 体的**末尾**，panic 会跳过它 ⇒
    /// 这个 peer 之后所有文件永远发不出去，而且不报任何错。
    #[test]
    fn guard_releases_when_the_body_panics() {
        let set = empty_gate();
        assert!(mark_peer_sending(&set, "peer-a"));
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = PeerSendGuard::new(&set, "peer-a");
            panic!("投递体里的一次意外崩溃");
        }));
        assert!(r.is_err(), "夹具必须真的 panic，否则这条断言是空转的");
        assert!(
            mark_peer_sending(&set, "peer-a"),
            "panic 展开后槽位必须已归还，否则这个 peer 之后所有文件永远发不出去"
        );
    }

    /// 锁中毒（别的任务持锁时 panic）不许让闸门卡死：取与放两侧都抗中毒。
    #[test]
    fn guard_releases_after_the_lock_is_poisoned() {
        let set = empty_gate();
        assert!(mark_peer_sending(&set, "peer-a"));
        let guard = PeerSendGuard::new(&set, "peer-a");
        let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _held = set.lock().unwrap(); // 持锁时 panic ⇒ 锁中毒
            panic!("持锁时崩");
        }));
        assert!(poisoned.is_err(), "夹具必须真的把锁弄中毒");
        drop(guard);
        assert!(mark_peer_sending(&set, "peer-a"), "中毒锁也要能取放槽位");
    }

    /// 手动归还仍是早退路径的出口之一，但它和 Drop 走的是同一个家。
    #[test]
    fn release_helper_uses_the_same_set() {
        let set = empty_gate();
        assert!(mark_peer_sending(&set, "peer-a"));
        release_peer_send(&set, "peer-a");
        assert!(mark_peer_sending(&set, "peer-a"));
    }

    // ---------------- 源码守卫 ----------------

    /// 两条投递循环（1:1 与群文件）都必须把槽位交给 `PeerSendGuard`。
    ///
    /// 这条是"同一个开关的另一半会继续漏"的钉子：本轮只修 1:1 那条是不够的 ——
    /// 群文件那条是逐字复制出来的同一个形状，两个都得走这个家。
    /// 反向钉子：任务体末尾手写 `remove` 的那种写法不许回来（它挡不住 panic）。
    #[test]
    fn both_dispatch_loops_use_the_guard() {
        let direct = include_str!("files.rs");
        let group = include_str!("group_file_keys.rs");
        for (name, src, field) in [
            ("files.rs", direct, "file_sending"),
            ("group_file_keys.rs", group, "group_file_sending"),
        ] {
            assert!(
                src.contains(&format!("PeerSendGuard::new(&st.{field}, &peer)")),
                "{name} 的投递任务必须用 PeerSendGuard 归还槽位（panic 也要收得回）"
            );
            assert!(
                src.contains("mark_peer_sending("),
                "{name} 的抢占必须走 helpers 的那一个家，不许再手写 insert"
            );
            assert!(
                !src.contains("remove(peer_id)") && !src.contains("remove(&peer)"),
                "{name} 里不许再手写归还槽位（早退走 release_peer_send，任务体走守卫的 Drop）"
            );
        }
    }
}

/// 审计 P1 #10：`save_data_file` 的字节通道必须有上限（前端解多大就写多大 = OOM 面）。
#[test]
fn save_data_file_rejects_oversized_payload_after_decode() {
    use base64::Engine as _;
    // 上限 +1 字节（解码后），用真 base64 编码。
    let too_big = vec![0u8; crate::commands::MAX_OUTGOING_IMAGE_BYTES as usize + 1];
    let b64 = base64::engine::general_purpose::STANDARD.encode(&too_big);
    let dest = std::env::temp_dir().join("gosslan-save-data-file-oversize.bin");
    let err = crate::commands::save_data_file_blocking(b64, dest.to_string_lossy().to_string())
        .expect_err("超过上限必须拒绝");
    assert!(err.contains("图片过大"), "错误必须说明原因：{err}");
    assert!(!dest.exists(), "拒绝时不许留下半截文件");
    let _ = std::fs::remove_file(&dest);
}

/// F-PLF-010：另存的**字节通道**本身（不是上传限流那一格）：编码、落盘、失败不留半截。
///
/// `save_data_file_blocking` 是「图片另存」唯一的写盘出口；它错一步的后果是用户拿到一张
/// 截断/错内容的文件，而界面上写着"已保存"。
#[test]
fn save_data_file_writes_exact_bytes_and_never_leaves_a_half_file() {
    use base64::Engine as _;
    let dir = std::env::temp_dir();
    let dest = dir.join(format!("gosslan-save-ok-{}.bin", std::process::id()));
    let payload = b"\x89PNG\r\n\x1a\n-with-nul\x00-inside".to_vec();
    let b64 = base64::engine::general_purpose::STANDARD.encode(&payload);
    crate::commands::save_data_file_blocking(b64, dest.to_string_lossy().to_string())
        .expect("正常载荷必须写成功");
    assert_eq!(
        std::fs::read(&dest).expect("读回"),
        payload,
        "写出来的字节必须与解码后逐一相同（含 NUL），否则用户拿到的是坏文件"
    );
    let _ = std::fs::remove_file(&dest);

    // 非法 base64：必须在**写之前**失败，且不留下任何文件
    let bad_dest = dir.join(format!("gosslan-save-bad-{}.bin", std::process::id()));
    let err = crate::commands::save_data_file_blocking(
        "这不是 base64".to_string(),
        bad_dest.to_string_lossy().to_string(),
    )
    .expect_err("非法 base64 必须拒绝");
    assert!(!err.is_empty(), "错误必须有内容");
    assert!(!bad_dest.exists(), "解码失败不许留下空文件");
    let _ = std::fs::remove_file(&bad_dest);

    // 目的地目录不存在：必须报错，不许静默成功
    let nowhere = dir
        .join(format!("gosslan-nonexistent-{}/x.bin", std::process::id()))
        .to_string_lossy()
        .to_string();
    let b64b = base64::engine::general_purpose::STANDARD.encode(b"abc");
    assert!(
        crate::commands::save_data_file_blocking(b64b, nowhere).is_err(),
        "目录不存在却返回 Ok ⇒ 界面会说「已保存」而磁盘上没有这个文件"
    );
}

/// F-PLF-014：`media_present` 的**极性**是刻意不对称的。
///
/// 只有能确定「已被删除」才说 `false`；`Unknown` 必须按「可能还在」——反过来会把一次
/// 查询失败画成「文件没了」，那是不可逆的假事实。这里钉三臂 + 钉命令真的调这个映射。
#[test]
fn media_presence_is_false_only_when_gone() {
    use crate::commands::MediaPath;
    use crate::commands::media_present_from;
    assert!(media_present_from(MediaPath::Unknown("x".into())), "Unknown 不许当成「没了」");
    assert!(!media_present_from(MediaPath::Gone), "Gone 才是 false");
    let src = include_str!("helpers.rs");
    assert!(
        src.contains("Ok(media_present_from(resolve_media_path(&s, &msg_id)))"),
        "命令没走那条唯一映射（有人把极性又写回内联了？）"
    );
}

/// Finder 文件粘贴：去重、只留普通文件、目录与失效路径必须剔除。
#[test]
fn macos_clipboard_paths_are_canonical_files_only() {
    use crate::commands::normalize_clipboard_file_paths;
    let dir = tempfile::TempDir::new().unwrap();
    let file = dir.path().join("photo.heic");
    std::fs::write(&file, b"not decoded here").unwrap();
    let alias = dir.path().join(".").join("photo.heic");
    let folder = dir.path().join("folder");
    std::fs::create_dir(&folder).unwrap();
    let missing = dir.path().join("missing.heic");

    let got = normalize_clipboard_file_paths(vec![
        file.to_string_lossy().to_string(),
        file.to_string_lossy().to_string(),
        alias.to_string_lossy().to_string(),
        folder.to_string_lossy().to_string(),
        missing.to_string_lossy().to_string(),
    ]);
    assert_eq!(got, vec![std::fs::canonicalize(file).unwrap().to_string_lossy().to_string()]);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_clipboard_source_reads_public_file_url_on_main_thread() {
    let src = include_str!("helpers.rs");
    let prod = src.split_once("#[cfg(test)]").map(|(p, _)| p).unwrap_or(src);
    assert!(prod.contains("public.file-url"));
    assert!(prod.contains("run_on_main_thread"));
    assert!(prod.contains("recv_timeout(Duration::from_secs(3))"));
    let gutted = prod.replace("run_on_main_thread", "run_on_worker_thread");
    assert!(!gutted.contains("run_on_main_thread"));
}
