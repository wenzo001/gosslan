// 职责边界：
// - file.rs 的行为测试（从主文件搬出来，`include!` 回同一模块 ⇒ 模块路径 file_tests::tests::* 一字不变）
// 为什么搬：主文件 4396 行里这一段占 1942 行（约 44%），生产码只 2454 行。
// 搬动机制与 db/favorites_tests.rs 同一条：include! 是文本粘贴 ⇒ 同一模块、同一 use、同一可见性，
// 编译器判等价，测试路径不变 ⇒ 测试清单基线也不该有任何差异。
#[cfg(test)]
mod tests {
    use super::{
        ble_file_flow_window_chunks, build_group_resume_receiver, chunk_exceeds_declared,
        chunk_seq_decision, clamp_resume_to_size, classify_file_subtype,
        clear_file_wire_progress_in, data_frame_stale_for_entry, derive_file_name, file_peer_key,
        finish_group_receive_into, inbound_quota_verdict, needs_send_snapshot,
        prefix_identity_usable, pull_part_stem, pull_part_sweep_decision, quota_error,
        receive_is_stale, safe_file_name, safe_transfer_id, sweepable_part_name, unique_path,
        wire_progress_bytes, ChunkSeq, FileAckWindow, PrefixIdentity, PullPartSkip,
        PullPartSweepVerdict, QuotaBreach, WireLedger, BLE_FILE_CHUNK, BLE_FILE_FLOW_WINDOW_CHUNKS,
        FILE_RECEIVE_IDLE_ABORT_MS, MAX_CONCURRENT_RECEIVES, MAX_FILE_OUTBOX_RETRIES,
        MAX_INCOMING_FILE_BYTES, MAX_INCOMING_TOTAL_BYTES, PART_SWEEP_TTL_MS,
    };

    /// 24h 清扫只许删"本应用自己的"分片：UUID 形状 + 不在活跃表里。
    ///
    /// 反面对照是 `draft.part`：按后缀盲删会把它当残留删掉，而它是**用户的**文件
    /// （接收目录是用户的目录，见 `prune_retained_parts` 的同一条注释）。
    #[test]
    fn stale_part_sweep_only_touches_our_own_uuid_shaped_files() {
        use std::collections::HashSet;
        let empty: HashSet<String> = HashSet::new();
        let uuid = "550e8400-e29b-41d4-a716-446655440000";
        assert_eq!(
            sweepable_part_name(&format!("{uuid}.part"), &empty),
            Some(uuid),
            "UUID 形状的残留分片必须可清（否则续传前缀永远占盘）"
        );
        assert_eq!(
            sweepable_part_name("draft.part", &empty),
            None,
            "用户自己的 draft.part 不许被当残留删掉"
        );
        assert_eq!(
            sweepable_part_name("合同终稿.part", &empty),
            None,
            "收到的正常文件名（哪怕以 .part 结尾）也不是我们的临时分片"
        );
        let mut active: HashSet<String> = HashSet::new();
        active.insert(uuid.to_string());
        assert_eq!(
            sweepable_part_name(&format!("{uuid}.part"), &active),
            None,
            "正在接收的那一片绝不能被清扫（会在 hasher 半途删掉文件）"
        );
    }

    /// 群文件补拉的 `pull-<uuid>.part`：超 24h + 台账终态才可删。
    ///
    /// 这类 transfer_id 每次新生成、设计上不续传，失败后没有改名/删除路径；
    /// 只按裸 UUID 匹配会让它们永久留盘（生产实测 6 个、约 29 天）。
    #[test]
    fn stale_pull_part_sweep_deletes_only_with_terminal_ledgers() {
        use std::collections::HashSet;
        use std::time::Duration;
        let uuid = "550e8400-e29b-41d4-a716-446655440000";
        let tid = format!("pull-{uuid}");
        let name = format!("{tid}.part");
        assert_eq!(
            pull_part_stem(&name),
            Some(tid.as_str()),
            "补拉形态必须被认出来"
        );
        let empty: HashSet<String> = HashSet::new();
        let old = Some(Duration::from_millis(PART_SWEEP_TTL_MS + 1));
        for status in ["failed", "cancelled", "done"] {
            assert_eq!(
                pull_part_sweep_decision(
                    &name,
                    old,
                    &empty,
                    Some(status),
                    &["rejected".to_string()]
                ),
                Some(PullPartSweepVerdict::Delete),
                "超 24h 且 file_transfers={status}、content 终态 ⇒ 必须删"
            );
        }
    }

    /// 台账仍是 `active` ⇒ 不删（杀进程 / 在途的兜底）。
    #[test]
    fn stale_pull_part_sweep_keeps_when_file_ledger_active() {
        use std::collections::HashSet;
        use std::time::Duration;
        let name = "pull-550e8400-e29b-41d4-a716-446655440000.part";
        let empty: HashSet<String> = HashSet::new();
        assert_eq!(
            pull_part_sweep_decision(
                name,
                Some(Duration::from_millis(PART_SWEEP_TTL_MS + 1)),
                &empty,
                Some("active"),
                &[]
            ),
            Some(PullPartSweepVerdict::Skip(PullPartSkip::FileNotTerminal)),
            "file_transfers 还在 active ⇒ 一律不删"
        );
        assert_eq!(
            pull_part_sweep_decision(
                name,
                Some(Duration::from_millis(PART_SWEEP_TTL_MS + 1)),
                &empty,
                None,
                &[]
            ),
            Some(PullPartSweepVerdict::Skip(PullPartSkip::NoFileLedger)),
            "台账里没有这一行 ⇒ 无法证明终态，不删"
        );
    }

    /// 未满 24h ⇒ 不删（可能正在写，或刚失败留给用户重试）。
    #[test]
    fn fresh_pull_part_sweep_keeps_even_when_terminal() {
        use std::collections::HashSet;
        use std::time::Duration;
        let name = "pull-550e8400-e29b-41d4-a716-446655440000.part";
        let empty: HashSet<String> = HashSet::new();
        assert_eq!(
            pull_part_sweep_decision(
                name,
                Some(Duration::from_millis(PART_SWEEP_TTL_MS)),
                &empty,
                Some("failed"),
                &["rejected".to_string()]
            ),
            Some(PullPartSweepVerdict::Skip(PullPartSkip::Fresh)),
            "恰好 24h 仍属未满，不删（边界）"
        );
    }

    /// 仍在活跃接收表里 ⇒ 不删（哪怕文件很旧、台账终态）。
    #[test]
    fn active_pull_part_sweep_keeps_even_when_old() {
        use std::collections::HashSet;
        use std::time::Duration;
        let uuid = "550e8400-e29b-41d4-a716-446655440000";
        let tid = format!("pull-{uuid}");
        let name = format!("{tid}.part");
        let mut active: HashSet<String> = HashSet::new();
        active.insert(tid);
        assert_eq!(
            pull_part_sweep_decision(
                &name,
                Some(Duration::from_millis(PART_SWEEP_TTL_MS + 1)),
                &active,
                Some("failed"),
                &[]
            ),
            Some(PullPartSweepVerdict::Skip(PullPartSkip::Active)),
            "活跃集合命中的那一份绝不能删"
        );
    }

    /// 内容层只有 queued/active 才是"在途"；incomplete 对补拉不可续传，放行。
    #[test]
    fn pull_part_sweep_blocks_only_queued_or_active_content() {
        use std::collections::HashSet;
        use std::time::Duration;
        let name = "pull-550e8400-e29b-41d4-a716-446655440000.part";
        let empty: HashSet<String> = HashSet::new();
        let old = Some(Duration::from_millis(PART_SWEEP_TTL_MS + 1));
        for status in ["queued", "active"] {
            assert_eq!(
                pull_part_sweep_decision(name, old, &empty, Some("failed"), &[status.to_string()]),
                Some(PullPartSweepVerdict::Skip(PullPartSkip::ContentInProgress)),
                "content_transfers={status} ⇒ 内容仍在流转，前缀不能删"
            );
        }
        for status in ["incomplete", "verifying", "complete", "rejected"] {
            assert_eq!(
                pull_part_sweep_decision(
                    name,
                    old,
                    &empty,
                    Some("failed"),
                    &[status.to_string()]
                ),
                Some(PullPartSweepVerdict::Delete),
                "content_transfers={status} 不是补拉的续传凭据（每次新 tid + 群续传拒绝 ≥24h）⇒ 可删"
            );
        }
    }

    /// `.relay.part`、裸 UUID 与非 UUID 的 `pull-*.part` 都不归补拉分支管。
    #[test]
    fn pull_part_shape_excludes_relay_and_bare_uuid() {
        let uuid = "550e8400-e29b-41d4-a716-446655440000";
        assert_eq!(pull_part_stem("t1.relay.part"), None, "中继文件不许纳入");
        assert_eq!(
            pull_part_stem(&format!("pull-{uuid}.relay.part")),
            None,
            "带 .relay 的形态一律不认"
        );
        assert_eq!(
            pull_part_stem(&format!("{uuid}.part")),
            None,
            "裸 UUID 走原有分支，不重复处理"
        );
        assert_eq!(
            pull_part_stem("pull-not-a-uuid.part"),
            None,
            "名字像补拉但不是 UUID ⇒ 不认"
        );
        assert_eq!(pull_part_stem("draft.part"), None, "用户文件一律不认");
    }

    /// 不读日志内容的用例共用这一份。
    fn throwaway_logger() -> &'static crate::logging::Logger {
        static L: std::sync::OnceLock<crate::logging::Logger> = std::sync::OnceLock::new();
        L.get_or_init(|| {
            let dir =
                std::env::temp_dir().join(format!("gosslan-recv-throwaway-{}", std::process::id()));
            crate::logging::Logger::new(dir, "t-throwaway", "[dev:test]".to_string())
        })
    }

    /// 写出记账必须**随发送尝试一起回收**（v4.22.38）。
    ///
    /// 重点是"提前 return 那条路"：`stream_file` 有十来处早退（取消/链路关闭/加密失败/`?`），
    /// 旧写法只在成功路径清一次 ⇒ 失败后重试会读到上一次的 `chunks`，进度悄悄退回
    /// "按入队算"，也就是把 v4.22.37 那条修复抹掉。这里用本地表复现同一个 Drop 语义
    /// （造不出也不需要造 AppState —— 要验的就是"离开作用域就没残留"）。
    ///
    /// 键用的是 `file_peer_key(transfer, 收件人)`：回收的单位是"这一次给这个人的尝试"。
    #[test]
    fn wire_ledger_is_reclaimed_on_every_exit_path() {
        use crate::state::FileWireProgress;
        use std::collections::HashMap;
        use std::sync::Mutex;

        let table: Mutex<HashMap<String, FileWireProgress>> = Mutex::new(HashMap::new());
        let key = file_peer_key("t1", "peer-a");
        let attempt = |early: bool| -> Result<(), ()> {
            let _ledger = WireLedger {
                table: &table,
                wire_key: key.clone(),
            };
            // 模拟 writer 记账：这一片真的写出去了
            crate::network::transport::bump_file_wire_progress_in(&table, &key, 1);
            if early {
                return Err(());
            }
            Ok(())
        };

        assert!(attempt(false).is_ok());
        assert!(table.lock().unwrap().is_empty(), "正常结束必须回收这条记账");
        assert!(attempt(true).is_err());
        assert!(
            table.lock().unwrap().is_empty(),
            "提前 return 也必须回收 —— 旧写法漏的就是这一条"
        );
    }

    /// 同一次群投递里，每个收件人必须有**自己那份**写出记账（#35）。
    ///
    /// 为什么单独立一条：群发是 N 个任务共用一个 `transfer_id`（`group_file_dispatch.rs`），
    /// 键只按 id 记时两种坏行为都是静默的 ——
    ///   · `at_ms` 被任何一个人的写出刷新 ⇒ 真卡死的那个人永远判不出停滞；
    ///   · 进度按 `chunks` 折算 ⇒ 别人走过的量算进这一条链路，界面比实际快。
    /// 回收同理：谁先收尾就把整条传输的记录删掉，剩下还在写的人从此没有记账。
    #[test]
    fn wire_progress_is_counted_per_recipient_within_one_group_transfer() {
        use crate::state::FileWireProgress;
        use std::collections::HashMap;
        use std::sync::Mutex;

        let table: Mutex<HashMap<String, FileWireProgress>> = Mutex::new(HashMap::new());
        let a = file_peer_key("t1", "peer-a");
        let b = file_peer_key("t1", "peer-b");
        assert_ne!(a, b, "同一个 transfer 的两个收件人必须各自成键");
        assert_ne!(
            a,
            "t1".to_string(),
            "裸 transfer_id 不能是合法键 —— 否则新旧口径会互相读到"
        );

        for i in 0..3 {
            crate::network::transport::bump_file_wire_progress_in(&table, &a, i + 1);
        }
        crate::network::transport::bump_file_wire_progress_in(&table, &b, 9);

        let snap = table.lock().unwrap();
        assert_eq!(snap.get(&a).unwrap().chunks, 3);
        assert_eq!(
            snap.get(&b).unwrap().chunks,
            1,
            "甲走过的片数不许算到乙头上（进度与停滞判定都会偏）"
        );
        assert_eq!(snap.get(&b).unwrap().at_ms, 9, "各自的时刻也必须各自记");
        drop(snap);

        // 甲先收尾：只许删甲自己那一条。
        clear_file_wire_progress_in(&table, &a);
        let after = table.lock().unwrap();
        assert!(
            after.contains_key(&b),
            "回收必须按收件人，否则先结束的成员会把还在写的成员的记账删掉"
        );
        assert_eq!(after.get(&b).unwrap().chunks, 1);
    }

    /// 发送进度必须按"**已写出链路**"算，不按入队算（v4.22.37）。
    ///
    /// 症状（真机 600MB）：`send_on_link` 成功只代表进了那条链路的 1024 槽队列，
    /// LAN 一片 256KB ⇒ 最多 262MB 还在排队时界面已经 100%。①⑤ 就是这条主症状；
    /// ②③④ 各钉一个换算边界（续传前缀、短片、计数器残留）。
    #[test]
    fn progress_counts_written_chunks_not_enqueued_bytes() {
        let chunk = 256 * 1024usize;
        let enqueued = 1024 * chunk as u64; // 一整条队列都灌满了
                                            // ① 主症状：1024 片全入队、链路只走了 1 片 ⇒ 进度就是 1 片
        assert_eq!(
            wire_progress_bytes(0, chunk, enqueued, 1, enqueued * 2),
            chunk as u64
        );
        // ⑤ 一片都没写出 ⇒ 0（旧口径这里已经是 262MB）
        assert_eq!(wire_progress_bytes(0, chunk, enqueued, 0, enqueued * 2), 0);
        // ② 断点续传：from_bytes 是对端已持有的前缀，天然算"已上路"，必须计入
        assert_eq!(
            wire_progress_bytes(
                1_000_000,
                chunk,
                1_000_000 + 5 * chunk as u64,
                3,
                10_000_000
            ),
            1_000_000 + 3 * chunk as u64
        );
        // ③ 最后一片是短片：按整片折算会越过文件总大小 ⇒ 钳到 size
        let size = 3 * chunk as u64 + 10;
        assert_eq!(wire_progress_bytes(0, chunk, size, 4, size), size);
        // ④ 计数器残留得比本机读出来的还多 ⇒ 绝不能超过已入队量
        assert_eq!(wire_progress_bytes(0, chunk, 7, 999, 10_000), 7);
    }

    /// **收到分片的判定规则**（2026-09-13 审计的真缺陷，必须钉住）。
    ///
    /// 反例就是用户报的那条「文件分片顺序错误」：发送方重试时 `seq` 从 0 重来，
    /// 而旧实现把"重复/迟到"也当成致命错误 ⇒ 接收方整单失败 ⇒ 新 attempt 永远拼不齐。
    #[test]
    fn chunk_seq_rule_only_rejects_real_gaps() {
        // 正好下一片 ⇒ 写入
        assert_eq!(chunk_seq_decision(0, 0), ChunkSeq::Accept);
        assert_eq!(chunk_seq_decision(7, 7), ChunkSeq::Accept);
        // 重复 / 迟到（重传时上一轮的残片）⇒ **忽略**，不许失败
        assert_eq!(chunk_seq_decision(0, 3), ChunkSeq::Duplicate);
        assert_eq!(chunk_seq_decision(2, 3), ChunkSeq::Duplicate);
        // 跳号（中间真缺片）⇒ 报错，靠重传补齐
        assert_eq!(chunk_seq_decision(4, 3), ChunkSeq::Gap);
        // 边界：u32 极值也不 panic
        assert_eq!(chunk_seq_decision(u32::MAX, u32::MAX - 1), ChunkSeq::Gap);
    }

    #[test]
    fn image_extensions() {
        for n in ["a.png", "a.jpg", "a.jpeg", "a.gif", "a.webp"] {
            assert_eq!(classify_file_subtype(n), "image", "{n}");
        }
    }

    #[test]
    fn code_extensions() {
        for n in [
            "a.rs", "a.ts", "a.tsx", "a.js", "a.jsx", "a.vue", "a.py", "a.go", "a.java", "a.c",
            "a.cpp", "a.h", "a.hpp", "a.json", "a.yaml", "a.yml", "a.html", "a.css", "a.sql",
            "a.sh",
        ] {
            assert_eq!(classify_file_subtype(n), "code", "{n}");
        }
    }

    #[test]
    fn markdown_is_a_document_not_code() {
        // Markdown 是文档不是代码：发送 .md 文件应按文件卡片渲染，而不是代码预览块。
        assert_eq!(classify_file_subtype("a.md"), "file");
        assert_eq!(classify_file_subtype("README.MD"), "file");
    }

    #[test]
    fn other_files() {
        for n in [
            "a.exe", "a.zip", "a.pdf", "a.docx", "a.txt", "Makefile", "LICENSE",
        ] {
            assert_eq!(classify_file_subtype(n), "file", "{n}");
        }
    }

    #[test]
    fn case_insensitive_and_multidot_and_chinese() {
        assert_eq!(classify_file_subtype("PHOTO.PNG"), "image");
        assert_eq!(classify_file_subtype("App.Vue"), "code");
        assert_eq!(classify_file_subtype("archive.tar.gz"), "file"); // 末段 gz 不在清单
        assert_eq!(classify_file_subtype("min.bundle.js"), "code"); // 末段 js
        assert_eq!(classify_file_subtype("报告 截图.JPG"), "image"); // 中文名 + 空格
        assert_eq!(classify_file_subtype("代码.rs"), "code");
        assert_eq!(classify_file_subtype(".gitignore"), "file"); // 隐藏文件无有效扩展
        assert_eq!(classify_file_subtype(""), "file");
    }

    #[test]
    fn rejects_path_traversal_file_names() {
        for name in ["../secret.txt", "..\\secret.txt", "/tmp/secret", "..", ""] {
            assert!(safe_file_name(name).is_none(), "{name} must be rejected");
        }
        assert_eq!(safe_file_name("report.txt").as_deref(), Some("report.txt"));
    }

    /// 接收名来自对端：控制符/bidi/零宽/换行/超长要在 `safe_file_name` 这一道就收口，
    /// 不能等写盘（ext4/APFS 255 字节 ⇒ `ENAMETOOLONG`）或界面展示才出问题。
    #[test]
    fn safe_file_name_sanitizes_received_names_and_bounds_utf8_bytes() {
        assert_eq!(
            safe_file_name("报告\u{202E}txt\u{200B}.pdf").as_deref(),
            Some("报告txt.pdf"),
            "bidi 覆盖 + 零宽空格不得进入落盘名/显示名"
        );
        assert_eq!(
            safe_file_name("a\tb\nc.png").as_deref(),
            Some("a b c.png"),
            "换行/tab/连续空白折叠成一个空格"
        );
        assert_eq!(
            safe_file_name("\u{200B}\u{202E}   "),
            None,
            "只剩不可见字符/空白 ⇒ 视为非法，不落一个空名"
        );
        let long = format!("{}.pdf", "名".repeat(200));
        let safe = safe_file_name(&long).unwrap();
        assert!(
            safe.len() <= 180,
            "接收名必须按 UTF-8 字节截断（不是字符）：实际 {} 字节",
            safe.len()
        );
        assert!(safe.ends_with(".pdf"), "截断要保住扩展名：{safe}");
        assert_eq!(
            safe_file_name("  报告  终稿 .pdf  ").as_deref(),
            Some("报告 终稿 .pdf"),
            "首尾 trim、内部连续空白折叠"
        );
    }

    #[test]
    fn derive_file_name_normal() {
        // 正常路径有扩展名 → 直接取
        assert_eq!(
            derive_file_name("/storage/emulated/0/DCIM/Camera/VID_001.mp4"),
            "VID_001.mp4"
        );
        assert_eq!(
            derive_file_name("/home/user/Downloads/report.pdf"),
            "report.pdf"
        );
    }

    #[test]
    fn derive_file_name_temporal_file_missing_ext() {
        // Tauri Android 临时文件：file_name() 没扩展名，但完整路径末尾有 .mp4
        assert_eq!(
            derive_file_name("content://media/external/video/media/123456/VID_20250918.mp4"),
            "VID_20250918.mp4"
        );
        assert_eq!(
            derive_file_name("/data/data/com.gosslan.app/cache/478812312.jpg"),
            "478812312.jpg"
        );
    }

    #[test]
    fn derive_file_name_no_ext_anywhere() {
        // 真的没有扩展名 → 原样返回
        assert_eq!(derive_file_name("/tmp/README"), "README");
        assert_eq!(derive_file_name("/tmp/478812312"), "478812312");
    }

    /// `transfer_id` 会被拼成 `{id}.part` 落盘，必须与文件名同级消毒。
    /// 未校验时一个 `../../../../Users/me/Documents/x` 就能让 `File::create`
    /// 在下载目录之外创建/截断文件（内容由对端控制）。
    #[test]
    fn rejects_path_traversal_transfer_ids() {
        for id in [
            "../../../../Users/me/Documents/report",
            "..\\..\\windows\\system32\\x",
            "/etc/passwd",
            "a/b",
            "a\\b",
            "..",
            ".",
            "",
            "with space",
            "null\0byte",
            "中文 id",
        ] {
            assert!(safe_transfer_id(id).is_none(), "{id:?} 必须被拒");
        }
        // 长度上限：超长 id 会成为超长文件名
        assert!(safe_transfer_id(&"a".repeat(65)).is_none());
        assert!(safe_transfer_id(&"a".repeat(64)).is_some());
    }

    /// 生产端用 UUID、E2E 用连字符短 id —— 合法形态一个都不能被误杀。
    #[test]
    fn accepts_real_world_transfer_ids() {
        for id in [
            "3f2504e0-4f89-11d3-9a0c-0305e82c3301", // Uuid::new_v4()
            "e2e-file-001",
            "e2e-group-image-001",
            "e2e-dl-001",
            "ABCdef123_-",
        ] {
            assert_eq!(safe_transfer_id(id).as_deref(), Some(id), "{id} 不应被拒");
        }
    }

    /// `unique_path` 在任何分支下都不得返回已存在的路径。
    /// 旧实现在「同名文件已达 999 个」时直接 `return base`（base 必定已存在），
    /// 会静默覆盖用户已有文件——这条测试锁定该兜底分支。
    #[test]
    fn unique_path_never_returns_existing_path() {
        use std::fs;
        let tmp = tempfile::TempDir::new().unwrap();
        let dir = tmp.path().to_path_buf();

        // 无冲突：原样返回
        assert_eq!(unique_path(&dir, "a.txt"), dir.join("a.txt"));

        // 占满基准名与 1..999 全部候选名，逼出随机后缀分支
        fs::write(dir.join("a.txt"), b"x").unwrap();
        for i in 1..1000 {
            fs::write(dir.join(format!("a ({i}).txt")), b"x").unwrap();
        }
        let got = unique_path(&dir, "a.txt");
        assert!(!got.exists(), "返回了已存在的路径，会覆盖用户文件：{got:?}");
        assert_ne!(got, dir.join("a.txt"));

        // 无扩展名走同一分支
        fs::write(dir.join("README"), b"x").unwrap();
        for i in 1..1000 {
            fs::write(dir.join(format!("README ({i})")), b"x").unwrap();
        }
        let got2 = unique_path(&dir, "README");
        assert!(!got2.exists(), "返回了已存在的路径：{got2:?}");
    }

    // ---------- 文件传输 E2EE（协议层模拟，不依赖 AppState） ----------

    use super::super::super::crypto;
    use super::chunk_size_for_path;
    use super::{
        frame_is_current, refuse_reason_for_best_link, send_deadline_for, sha256_file_hex,
        stall_verdict, valid_sha256_hex, StallVerdict, BLE_FILE_SIZE_LIMIT, FILE_SEND_DEADLINE,
        FILE_STALL_ABORT_MS, FILE_STALL_WARN_MS,
    };
    use crate::protocol::FILE_CHUNK;
    use std::time::Duration;

    /// **分块大小必须能真的被 BLE 分片层发出去**（真机 2026-09-13：大图两边都显示成功、
    /// 对方列表里却没有）。这条测试是**行为级**的：直接把两种分块大小喂给真正的
    /// `fragment()`，用默认 MTU（23 ⇒ 20 字节载荷 ⇒ 每片 14 字节）。
    ///
    /// 旧行为（256 KiB）在这一步会返回 `None` ⇒ 写循环把它当写失败并**拆掉整条链路**
    /// ⇒ 传输永远完不成，而发送方界面照样显示"已发送/已读"。
    #[test]
    fn ble_file_chunk_actually_fits_the_ble_fragment_layer() {
        use crate::transport::ble_framing::{fragment, MAX_BLE_CHUNKS_PER_MESSAGE};
        let mtu = 20; // MTU 23 - 3 字节 ATT 头

        // ① BLE 的分块大小必须能分片成功，且离上限有充足余量
        let ble_chunk = vec![0u8; chunk_size_for_path("bluetooth")];
        let chunks = fragment(&ble_chunk, mtu, 1)
            .expect("BLE 分块大小必须能被分片 —— 否则写循环会拆掉整条链路");
        assert!(
            chunks.len() * 4 <= MAX_BLE_CHUNKS_PER_MESSAGE,
            "分片数 {} 必须离上限 {} 有 ≥4× 余量",
            chunks.len(),
            MAX_BLE_CHUNKS_PER_MESSAGE
        );

        // ② 对照：桌面默认的 256 KiB 在小 MTU 上**分不出片**（这正是那个 bug 的形态）
        assert!(
            fragment(&vec![0u8; FILE_CHUNK], mtu, 1).is_none(),
            "256 KiB 在 MTU=23 上必然超过分片上限 —— 这条断言把 bug 的成因钉在测试里"
        );

        // ③ 非蓝牙链路仍用大块（局域网带宽高，小块会拖慢吞吐）
        assert_eq!(chunk_size_for_path("lan"), FILE_CHUNK);
        assert_eq!(chunk_size_for_path("routed"), FILE_CHUNK);
    }

    use base64::Engine as _;

    /// 在系统临时目录创建唯一的 .part 文件（测试接收端用），返回句柄与路径。
    fn temp_part(tag: &str) -> (std::fs::File, std::path::PathBuf) {
        let path =
            std::env::temp_dir().join(format!("gosslan-test-{tag}-{}.part", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let f = std::fs::File::create(&path).unwrap();
        (f, path)
    }

    /// 模拟接收端 write_chunk 的核心序列：AEAD 解密 → 增量哈希 → 写 .part。
    /// （write_chunk 本体需要 AppState，此处按相同操作序列驱动 FileReceiver。）
    fn receive_one_chunk(r: &mut crate::state::FileReceiver, seq: u32, sealed: &[u8]) {
        assert_eq!(seq, r.next_seq, "write_chunk 语义：seq 必须严格递增");
        use sha2::Digest;
        let plaintext = crypto::open_symmetric(&r.file_key, sealed).expect("解密失败");
        r.hasher.update(&plaintext);
        std::io::Write::write_all(&mut r.file, &plaintext).unwrap();
        r.received += plaintext.len() as u64;
        r.next_seq += 1;
    }

    /// 模拟 finish_receive 的最终裁决：size 一致 + SHA-256 一致才算完成。
    fn finish_verdict(r: &mut crate::state::FileReceiver) -> Result<(), String> {
        use sha2::Digest;
        if r.received != r.size {
            return Err(crate::error_codes::FILE_RECEIVE_INCOMPLETE.to_string());
        }
        let actual_hex = crate::crypto::hex_lower(&r.hasher.clone().finalize());
        if !actual_hex.eq_ignore_ascii_case(&r.expected_sha256) {
            return Err(crate::error_codes::FILE_INTEGRITY_FAILED.to_string());
        }
        Ok(())
    }

    fn hex_of(bytes: &[u8]) -> String {
        crate::crypto::sha256_hex(bytes)
    }

    /// 1. FileOffer.sealed_file_key：发送方以接收方公钥封装、接收方解封，
    ///    必须还原出同一个文件会话密钥（ECDH 对称性）。
    #[test]
    fn file_offer_sealed_key_roundtrip() {
        let sender = crypto::Identity::generate();
        let receiver = crypto::Identity::generate();
        let file_key = crypto::random_key();

        // 发送端（send_file_from_path 同逻辑）：receiver 公钥封装
        let shared = sender.dh(&receiver.x25519_public_b64()).expect("ECDH 失败");
        let sealed_key_b64 = base64::engine::general_purpose::STANDARD
            .encode(crypto::seal(&shared, &file_key).expect("封装失败"));

        // 接收端（handle_message FileOffer 同逻辑）：sender 公钥解封
        let shared_rx = receiver.dh(&sender.x25519_public_b64()).expect("ECDH 失败");
        let sealed = base64::engine::general_purpose::STANDARD
            .decode(&sealed_key_b64)
            .expect("base64 非法");
        let opened = crypto::open(&shared_rx, &sealed).expect("解封失败");
        assert_eq!(opened.len(), 32);
        assert_eq!(opened, file_key, "解封出的文件会话密钥必须与原密钥一致");
    }

    /// 2. FileChunk 加密→解密 roundtrip：原始 bytes 完整还原。
    #[test]
    fn file_chunk_encrypt_roundtrip() {
        let file_key = crypto::random_key();
        let plaintext: Vec<u8> = (0u8..=255).cycle().take(FILE_CHUNK).collect();
        let sealed = crypto::seal_symmetric(&file_key, &plaintext).expect("加密失败");
        let opened = crypto::open_symmetric(&file_key, &sealed).expect("解密失败");
        assert_eq!(opened, plaintext);
    }

    /// 3. 密文被篡改后解密必须失败（AEAD 完整性），不能产出可用明文。
    #[test]
    fn tampered_chunk_fails_to_decrypt() {
        let file_key = crypto::random_key();
        let plaintext = b"gosslan file chunk";
        let mut sealed = crypto::seal_symmetric(&file_key, plaintext).expect("加密失败");
        let last = sealed.len() - 1;
        sealed[last] ^= 0xFF; // 翻转密文最后一比特
        assert!(
            crypto::open_symmetric(&file_key, &sealed).is_none(),
            "篡改后的密文必须解密失败"
        );
    }

    /// 4. 每个 transfer 生成独立的随机文件会话密钥，不得共用。
    #[test]
    fn distinct_transfers_have_distinct_keys() {
        let a = crypto::random_key();
        let b = crypto::random_key();
        assert_ne!(a, b, "两次 random_key() 必须产生不同密钥（CSPRNG）");
        // 密文互换后必须解不开：证明密钥确实互不通用
        let msg = b"content of transfer";
        let sealed_with_a = crypto::seal_symmetric(&a, msg).unwrap();
        assert!(crypto::open_symmetric(&b, &sealed_with_a).is_none());
    }

    /// 5. 中继节点原样转发密文（RelayChunk 只透传 data），
    ///    接收端用自己解封的会话密钥仍可解密——中继无需也无法解密。
    #[test]
    fn relay_forwarded_ciphertext_still_decryptable() {
        let sender = crypto::Identity::generate();
        let receiver = crypto::Identity::generate();
        let file_key = crypto::random_key();

        // 发送端：封装会话密钥 + 加密 chunk
        let shared = sender.dh(&receiver.x25519_public_b64()).unwrap();
        let sealed_key_b64 = base64::engine::general_purpose::STANDARD
            .encode(crypto::seal(&shared, &file_key).unwrap());
        let plaintext = b"chunk travels through relay nodes";
        let ciphertext_b64 = base64::engine::general_purpose::STANDARD
            .encode(crypto::seal_symmetric(&file_key, plaintext).unwrap());

        // 模拟中继：data 原样透传（无密钥、无修改）——中继不可见明文
        let forwarded = ciphertext_b64.clone();

        // 接收端：解封密钥 → 解密转发的密文
        let shared_rx = receiver.dh(&sender.x25519_public_b64()).unwrap();
        let opened_key: [u8; 32] = crypto::open(
            &shared_rx,
            &base64::engine::general_purpose::STANDARD
                .decode(&sealed_key_b64)
                .unwrap(),
        )
        .unwrap()
        .try_into()
        .unwrap();
        let decrypted = crypto::open_symmetric(
            &opened_key,
            &base64::engine::general_purpose::STANDARD
                .decode(&forwarded)
                .unwrap(),
        )
        .expect("中继转发后的密文必须仍可解密");
        assert_eq!(decrypted, plaintext);
    }

    /// 6. 完整传输生命周期（协议层）：解封密钥 → 多分片逐片加解密 →
    ///    拼接还原 + 大小校验通过——与 finish_receive 的裁决一致。
    #[test]
    fn full_transfer_lifecycle_still_completes() {
        let sender = crypto::Identity::generate();
        let receiver = crypto::Identity::generate();

        // 原始文件：3 片（末片不满 256KB，覆盖边界）
        let mut original: Vec<u8> = Vec::new();
        for i in 0..(FILE_CHUNK * 3 - 1234) {
            original.push((i % 251) as u8);
        }
        let chunks: Vec<&[u8]> = original.chunks(FILE_CHUNK).collect();

        // 发送端生命周期：random_key → 封装 → 逐片加密
        let file_key = crypto::random_key();
        let shared = sender.dh(&receiver.x25519_public_b64()).unwrap();
        let sealed_key_b64 = base64::engine::general_purpose::STANDARD
            .encode(crypto::seal(&shared, &file_key).unwrap());
        let wire_chunks: Vec<Vec<u8>> = chunks
            .iter()
            .map(|c| crypto::seal_symmetric(&file_key, c).unwrap())
            .collect();

        // 接收端生命周期：解封密钥 → 逐片解密重组 → 大小校验
        let shared_rx = receiver.dh(&sender.x25519_public_b64()).unwrap();
        let restored_key: [u8; 32] = crypto::open(
            &shared_rx,
            &base64::engine::general_purpose::STANDARD
                .decode(&sealed_key_b64)
                .unwrap(),
        )
        .unwrap()
        .try_into()
        .unwrap();
        let mut assembled: Vec<u8> = Vec::new();
        for (seq, wire) in wire_chunks.iter().enumerate() {
            // seq 严格递增校验（write_chunk 语义）：乱序片在这里被拒绝
            assert_eq!(seq, assembled.chunks(FILE_CHUNK).count());
            let plain = crypto::open_symmetric(&restored_key, wire)
                .unwrap_or_else(|| panic!("分片 {seq} 解密失败"));
            assembled.extend_from_slice(&plain);
        }
        assert_eq!(assembled.len(), original.len(), "重组大小必须一致");
        assert_eq!(assembled, original, "重组内容必须与原文件一致");
    }

    // ---------- 文件级 SHA-256 完整性校验 ----------

    /// attempt epoch 的过滤判据（2026-09-23 真机 600MB 的根治点，用户拍板选 B）。
    ///
    /// 病根形状：一轮超时后 outbox 重投，而**上一轮已经塞进链路队列的分片不会被撤回**
    /// （Low 队列 1024 槽 ≈ 262MB）。它们带着上一轮的序号落到新一轮上，旧代码会判成
    /// "跳号"⇒ 整单打死。三条设计各自都要钉住：老端不带字段 ⇒ 恒真（升级不许改行为）、
    /// 只有相等才算当前轮、**比本机新的轮次也不算当前**。
    #[test]
    fn stale_attempt_frames_are_filtered_but_legacy_frames_never_are() {
        // 老端 / 对端没声明能力 ⇒ 字段缺席 ⇒ 完全旧语义
        assert!(frame_is_current(None, 0), "legacy 帧永远是当前轮");
        assert!(
            frame_is_current(None, 7),
            "本机已经在第 7 轮时，legacy 帧也不许被丢掉 —— 那是「升级就把对端发死」"
        );
        assert!(frame_is_current(Some(7), 7), "同轮 = 当前");
        assert!(
            !frame_is_current(Some(6), 7),
            "上一轮的残留必须丢：不丢就被下面的序号判据打成跳号、整单判死"
        );
        assert!(
            !frame_is_current(Some(8), 7),
            "未来轮次的帧也不能写：它的 Offer 还在另一条链路上排队。丢掉由「Offer + 续传」自愈，\
             写进文件里才是真事故（末尾 SHA 只能判死，救不回内容）"
        );
        assert!(
            frame_is_current(Some(0), 0),
            "0 不是哨兵，就是第一轮/未知轮的同值"
        );
    }

    /// 大文件在只剩蓝牙时不启动（详见 `BLE_FILE_SIZE_LIMIT` 的推导）。
    ///
    /// 钉的是**判据**而不是接线：BLE 上分片被压到 4KiB、带宽 ≈14KB/s，600MB 要十几小时，
    /// 而单轮 deadline 封顶 1h ⇒ 必然反复超窗重投 ⇒ 重新选路 + 重新编号 ⇒ 接收端 Gap 判死，
    /// 并且 `file_sending` 按 peer 去重，会把同 peer 的其它文件一起堵死。
    ///
    /// 2026-12-25 真机 1.85MB JPG 在 BLE 上 80s 后失联（本地写完 453 片却等不到完成）⇒
    /// 阈值从 16MiB 收紧到 1MiB：**1.85MB 必须不再默认走 BLE**，而小 BLE 文件照旧。
    #[test]
    fn ble_only_link_must_not_start_a_hopeless_large_file() {
        use crate::mesh::PathKind::*;
        let mb = 1024 * 1024;
        // 阈值内照发：这道闸不是"BLE 上一律不发文件"，那会牺牲既有的小图能力。
        assert_eq!(
            refuse_reason_for_best_link(Some(Bluetooth), 4 * 1024),
            None,
            "小 BLE 文件必须仍可发送"
        );
        assert_eq!(
            refuse_reason_for_best_link(Some(Bluetooth), 256 * 1024),
            None,
            "阈值内的图片/短文档不得被误拦"
        );
        assert_eq!(
            refuse_reason_for_best_link(Some(Bluetooth), BLE_FILE_SIZE_LIMIT),
            None,
            "边界取「不超过就发」，别把阈值当成开区间悄悄改语义"
        );
        // 真机回归：1.85MB JPG 在 BLE-only 下必须被挡住，不能静默开始然后 5 次重投失败。
        let reason_185 = refuse_reason_for_best_link(Some(Bluetooth), 1_850_000);
        assert!(
            reason_185.is_some(),
            "1.85MB 在只有蓝牙时必须拒绝启动（2026-12-25 真机 BLE 大文件失败）"
        );
        assert!(
            reason_185.unwrap().contains("蓝牙"),
            "原因必须点名蓝牙不适合，不能说成普通网络故障"
        );
        assert!(
            refuse_reason_for_best_link(Some(Bluetooth), 4 * mb).is_some(),
            "超过 1MiB 的 BLE-only 文件不再默认发送"
        );
        // 超阈值 ⇒ 不启动，且原因是给用户看的句子（要能看出是"等更好的链路"不是故障）
        let reason = refuse_reason_for_best_link(Some(Bluetooth), 600 * mb);
        assert!(reason.is_some(), "600MB 在只有蓝牙时必须拒绝启动");
        assert!(
            reason.unwrap().contains("蓝牙"),
            "原因必须点名是哪条链路不适合，不能只说“发送失败”"
        );
        // 只要还有别的链路可选就与蓝牙无关（判据只看**最佳**链路，不看是否存在蓝牙）
        assert_eq!(refuse_reason_for_best_link(Some(Lan), 600 * mb), None);
        assert_eq!(refuse_reason_for_best_link(Some(Routed), 2048 * mb), None);
        assert_eq!(refuse_reason_for_best_link(Some(Relay), 2048 * mb), None);
        // 完全没有链路时这里不表态（调用方另有 has_link 分支，两处不许互相抢判据）
        assert_eq!(refuse_reason_for_best_link(None, 600 * mb), None);
    }

    /// BLE 窗口只在"蓝牙链路 + 对端会回分片确认"时启用；其它路径保持原流水。
    #[test]
    fn ble_flow_window_is_enabled_only_for_bluetooth_with_confirmed_peer() {
        use crate::mesh::PathKind::*;
        assert_eq!(
            ble_file_flow_window_chunks(Bluetooth, true),
            Some(BLE_FILE_FLOW_WINDOW_CHUNKS),
            "BLE + 分片确认能力 ⇒ 必须启用有界窗口"
        );
        assert_eq!(
            ble_file_flow_window_chunks(Bluetooth, false),
            None,
            "老对端没有 FileChunkAck：不能凭空等一个永远不会来的确认"
        );
        assert_eq!(ble_file_flow_window_chunks(Lan, true), None);
        assert_eq!(ble_file_flow_window_chunks(Routed, true), None);
        assert_eq!(ble_file_flow_window_chunks(Relay, true), None);
    }

    /// 窗口只按**接收端确认的连续字节**退休在飞分片；本地 note_sent 不算确认。
    #[test]
    fn file_ack_window_only_advances_on_receiver_confirmed_bytes() {
        let mut w = FileAckWindow::new(10_000, 2);
        assert!(w.can_send(), "空窗口可发");
        assert!(!w.note_confirm(10_000), "无在飞分片时确认不得凭空推进");
        w.note_sent(4096);
        w.note_sent(4096);
        assert_eq!(w.in_flight(), 2);
        assert!(!w.can_send(), "窗口满时不得再放分片");
        // 只确认了半片（低于第一片结束偏移）⇒ 水位前进但一片都不能退休。
        assert!(w.note_confirm(10_000 + 4095));
        assert_eq!(w.in_flight(), 2, "未确认完整分片不得放行");
        assert_eq!(w.confirmed_bytes(), 10_000 + 4095);
        assert!(w.note_confirm(10_000 + 4096));
        assert_eq!(w.in_flight(), 1, "第一片确认后只退休一片");
        assert!(w.can_send(), "窗口腾出一格才允许下一片");
        assert!(!w.note_confirm(10_000 + 100), "迟到/倒退的确认不得回退水位");
        assert_eq!(w.confirmed_bytes(), 10_000 + 4096);
        w.note_sent(100);
        assert!(w.note_confirm(u64::MAX), "确认水位必须钳到已发送字节");
        assert_eq!(w.in_flight(), 0);
        assert_eq!(w.in_flight_bytes(), 0);
        assert_eq!(w.confirmed_bytes(), 10_000 + 4096 + 4096 + 100);
    }

    /// **慢 BLE 链路 + 1MB+**：有限 tick 内完成；Low 队列/在飞永远 ≤ 窗口；
    /// High 的 ACK/心跳永远先于排队分片被写循环取走。
    ///
    /// 仿真直接驱动生产 `FileAckWindow`：窗口只由接收端处理完分片后回的
    /// `FileChunkAck(received)` 推进；本地"入队"从不被当成进展。接收端每片 3 tick
    /// 才处理完（比发送端慢），旧实现会把数百片一次灌进队列并误把本地写出当进展；
    /// 现在发送端必须在窗口满时停下等确认。
    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn ble_flow_window_completes_slow_1mb_link_and_never_starves_control() {
        use std::collections::VecDeque;
        const FILE_BYTES: usize = 1_200_000; // > 1MB
        const RECEIVER_TICKS: usize = 3;
        let window_chunks = BLE_FILE_FLOW_WINDOW_CHUNKS;
        assert!(FILE_BYTES > 1024 * 1024, "必须覆盖 1MB+ 的大文件");
        let chunks: Vec<usize> = {
            let mut v = vec![BLE_FILE_CHUNK; FILE_BYTES / BLE_FILE_CHUNK];
            if FILE_BYTES % BLE_FILE_CHUNK != 0 {
                v.push(FILE_BYTES % BLE_FILE_CHUNK);
            }
            v
        };
        enum Control {
            Heartbeat(usize),
            Ack(u64),
        }
        let mut win = FileAckWindow::new(0, window_chunks);
        let mut next = 0usize;
        let mut low_q: VecDeque<usize> = VecDeque::new();
        let mut high_q: VecDeque<Control> = VecDeque::new();
        let mut processing: Option<(usize, usize)> = None;
        let mut received = 0u64;
        let mut confirmed = 0u64;
        let mut max_low_q = 0usize;
        let mut max_in_flight = 0usize;
        let mut high_preempted_low = 0usize;
        let mut max_heartbeat_delay = 0usize;
        let mut ticks = 0usize;
        let mut next_heartbeat_tick = 5usize;
        while confirmed < FILE_BYTES as u64 {
            ticks += 1;
            assert!(
                ticks < 100_000,
                "1MB+ 慢链路必须在有限 tick 内完成，实际 tick={ticks}"
            );
            // 只有窗口有空位才入队下一片（本地写出/入队不推进 confirmed）。
            while win.can_send() && next < chunks.len() {
                low_q.push_back(next);
                win.note_sent(chunks[next]);
                next += 1;
            }
            max_low_q = max_low_q.max(low_q.len());
            max_in_flight = max_in_flight.max(win.in_flight());
            if ticks == next_heartbeat_tick {
                high_q.push_back(Control::Heartbeat(ticks));
                next_heartbeat_tick += 17;
            }
            // 写循环：biased High > Low。High 有帧时绝不允许 Low 分片插队。
            if let Some(ctrl) = high_q.pop_front() {
                if !low_q.is_empty() {
                    high_preempted_low += 1;
                }
                match ctrl {
                    Control::Heartbeat(enqueued_tick) => {
                        max_heartbeat_delay = max_heartbeat_delay.max(ticks - enqueued_tick);
                    }
                    Control::Ack(bytes) => {
                        if bytes > confirmed {
                            confirmed = bytes;
                            assert!(win.note_confirm(bytes), "接收端确认必须推进窗口");
                        }
                    }
                }
                continue;
            }
            assert!(
                high_q.is_empty(),
                "High 非空却走到 Low 分支 = 控制帧被分片压住"
            );
            if processing.is_none() {
                if let Some(idx) = low_q.pop_front() {
                    processing = Some((idx, RECEIVER_TICKS));
                }
            }
            if let Some((idx, remaining)) = processing.as_mut() {
                *remaining -= 1;
                if *remaining == 0 {
                    let done = *idx;
                    processing = None;
                    received += chunks[done] as u64;
                    // 只有真正写入后才回确认（与 handle_file 的 write_chunk Ok 分支一致）。
                    high_q.push_back(Control::Ack(received));
                }
            }
        }
        assert_eq!(confirmed, FILE_BYTES as u64);
        assert_eq!(received, FILE_BYTES as u64);
        assert_eq!(next, chunks.len(), "所有分片都必须发出");
        assert_eq!(win.in_flight(), 0);
        assert_eq!(win.confirmed_bytes(), FILE_BYTES as u64);
        assert!(
            max_low_q <= window_chunks,
            "Low 队列最多只能压 {window_chunks} 片，实际 {max_low_q}"
        );
        assert!(
            max_in_flight <= window_chunks,
            "在飞分片最多 {window_chunks}，实际 {max_in_flight}"
        );
        assert!(high_preempted_low > 0, "必须观察到控制帧抢占排队分片");
        assert!(
            max_heartbeat_delay <= 1,
            "High 心跳最多等前面一条 High 帧；不得排在 Low 分片后面（实际等待 {max_heartbeat_delay} tick）"
        );
        assert!(
            ticks <= chunks.len() * (RECEIVER_TICKS + 2),
            "慢接收端下总 tick 必须线性有限（{} > {}）",
            ticks,
            chunks.len() * (RECEIVER_TICKS + 2)
        );
    }

    /// **断链/重试**：旧链路队列清空；新 attempt 从接收端已确认偏移续传（不是 0）；
    /// 旧 attempt 分片与新 attempt 槽位同时存在时被 writer 过滤/接收端丢弃。
    #[test]
    fn ble_flow_disconnect_drops_old_queue_and_resumes_from_confirmed_offset() {
        use crate::state::FileWireProgress;
        use std::collections::VecDeque;
        const FILE_BYTES: usize = 1024 * 1024 + 12_345;
        let window_chunks = BLE_FILE_FLOW_WINDOW_CHUNKS;
        let chunks: Vec<usize> = {
            let mut v = vec![BLE_FILE_CHUNK; FILE_BYTES / BLE_FILE_CHUNK];
            if FILE_BYTES % BLE_FILE_CHUNK != 0 {
                v.push(FILE_BYTES % BLE_FILE_CHUNK);
            }
            v
        };
        let confirmed_chunks = 2usize;
        let confirmed_offset: u64 = chunks[..confirmed_chunks].iter().map(|n| *n as u64).sum();

        // attempt 1：窗口塞满 4 片；接收端只确认了前 2 片，链路就断了。
        let mut win1 = FileAckWindow::new(0, window_chunks);
        let mut old_low_q: VecDeque<usize> = VecDeque::new();
        for (i, chunk) in chunks.iter().enumerate().take(window_chunks) {
            old_low_q.push_back(i);
            win1.note_sent(*chunk);
        }
        assert_eq!(win1.in_flight(), window_chunks);
        assert!(!win1.can_send());
        assert!(win1.note_confirm(confirmed_offset));
        assert_eq!(win1.confirmed_bytes(), confirmed_offset);
        let old_pending = old_low_q.len();
        assert!(
            old_pending >= window_chunks - 1,
            "旧队列里必须还有未确认分片"
        );
        // 断链：旧队列与正在处理的片一起丢弃（不是带着旧片进新链路）。
        old_low_q.clear();
        assert!(old_low_q.is_empty());

        // 新 attempt 的活跃流记录：旧 attempt 分片在 writer 与接收端都被判旧。
        let old_entry = FileWireProgress {
            at_ms: 0,
            chunks: 0,
            confirmed_bytes: confirmed_offset,
            confirmed_at_ms: 1,
            attempt: Some(1),
        };
        let new_entry = FileWireProgress {
            attempt: Some(2),
            confirmed_bytes: confirmed_offset,
            confirmed_at_ms: 0,
            ..old_entry
        };
        assert!(
            !data_frame_stale_for_entry(Some(&old_entry), Some(1)),
            "attempt 1 活跃时，同轮分片必须放行"
        );
        assert!(
            data_frame_stale_for_entry(Some(&new_entry), Some(1)),
            "attempt 2 活跃后，旧 attempt 分片必须在 writer 被丢弃 —— 不能顺着旧队列混进新链路"
        );
        assert!(
            !super::frame_is_current(Some(1), 2),
            "即使旧片漏到接收端，attempt 过滤也会把它判为陈旧"
        );

        // 续传起点 = 接收端已确认偏移（不是 0），新段序号从 0 重编。
        let resume_from = win1.confirmed_bytes();
        assert!(resume_from > 0, "不得从 0 重发");
        assert_eq!(resume_from, confirmed_offset);
        let resume_idx = confirmed_chunks;
        let mut win2 = FileAckWindow::new(resume_from, window_chunks);
        assert!(
            !win2.note_confirm(confirmed_offset - 1),
            "旧 attempt 的迟到确认不得回退/推进新窗口"
        );

        let mut next = resume_idx;
        let mut low_q: VecDeque<usize> = VecDeque::new();
        let mut processing: Option<(usize, usize)> = None;
        let mut high_q: VecDeque<u64> = VecDeque::new();
        let mut received = resume_from;
        let mut delivered: Vec<(usize, u32)> = Vec::new();
        let mut ticks = 0usize;
        while win2.confirmed_bytes() < FILE_BYTES as u64 {
            ticks += 1;
            assert!(ticks < 100_000, "续传必须有限时间完成");
            while win2.can_send() && next < chunks.len() {
                low_q.push_back(next);
                win2.note_sent(chunks[next]);
                next += 1;
            }
            if let Some(bytes) = high_q.pop_front() {
                if bytes > win2.confirmed_bytes() {
                    win2.note_confirm(bytes);
                }
                continue;
            }
            if processing.is_none() {
                if let Some(idx) = low_q.pop_front() {
                    processing = Some((idx, 2));
                }
            }
            if let Some((idx, remaining)) = processing.as_mut() {
                *remaining -= 1;
                if *remaining == 0 {
                    let done = *idx;
                    processing = None;
                    assert!(
                        done >= resume_idx,
                        "新 attempt 不得重发已确认前缀里的分片（idx={done} resume_idx={resume_idx}）"
                    );
                    delivered.push((done, 2));
                    received += chunks[done] as u64;
                    high_q.push_back(received);
                }
            }
        }
        assert_eq!(received, FILE_BYTES as u64);
        assert_eq!(next, chunks.len());
        assert!(
            delivered.iter().all(|(_, attempt)| *attempt == 2),
            "新链路上只能出现新 attempt 的分片"
        );
        assert_eq!(
            delivered.first().map(|(idx, _)| *idx),
            Some(resume_idx),
            "新 attempt 必须从接收端确认的偏移续传"
        );
        assert_eq!(win2.in_flight(), 0);
        assert_eq!(win2.confirmed_bytes(), FILE_BYTES as u64);
    }

    /// writer 的陈旧帧判据必须区分：同轮放行、旧轮丢弃、无活跃流丢弃、legacy 同轮放行。
    #[test]
    fn file_data_frames_from_old_attempt_or_finished_stream_are_stale() {
        use crate::state::FileWireProgress;
        let active = FileWireProgress {
            at_ms: 0,
            chunks: 0,
            confirmed_bytes: 0,
            confirmed_at_ms: 0,
            attempt: Some(2),
        };
        assert!(!data_frame_stale_for_entry(Some(&active), Some(2)));
        assert!(data_frame_stale_for_entry(Some(&active), Some(1)));
        assert!(data_frame_stale_for_entry(Some(&active), None));
        let legacy = FileWireProgress {
            attempt: None,
            ..active
        };
        assert!(
            !data_frame_stale_for_entry(Some(&legacy), None),
            "老对端同轮帧必须照常发送（升级不许把老端发死）"
        );
        assert!(data_frame_stale_for_entry(Some(&legacy), Some(1)));
        assert!(
            data_frame_stale_for_entry(None, Some(2)),
            "流已收尾/没有活跃记录 ⇒ 残留分片必须被 writer 丢弃"
        );
        assert!(data_frame_stale_for_entry(None, None));
    }

    /// 大文件的发送期限必须随体积伸缩，**且按线上字节估**（2026-09-23 真机 600MB 复核）。
    /// 两个真机根因都钉在这里：固定 10min 窗口 = 必失败；按明文估 = 少给 25% 窗口 ⇒
    /// 慢链路上单轮注定超窗 ⇒ 只能靠重投 + `.part` 接力 ⇒ 撞上接收端的 Gap 判死。
    #[test]
    fn send_deadline_scales_with_size() {
        assert_eq!(
            send_deadline_for(1024),
            FILE_SEND_DEADLINE,
            "小文件保持 10min 下限"
        );
        // 600MiB：线上 = ×4/3 = 800MiB ⇒ 800MiB ÷ 512KiB/s = 1600s，+60s 余量 = 1660s。
        // 明文口径只会给 1260s（21min），所以这个精确值同时钉住了"不许退回明文估算"。
        assert_eq!(
            send_deadline_for(600 * 1024 * 1024),
            Duration::from_secs(1660),
            "600MiB 的窗口必须按线上字节算（明文口径是 1260s）"
        );
        assert!(
            send_deadline_for(600 * 1024 * 1024) > Duration::from_secs(25 * 60),
            "512KiB/s 下 600MiB 实需 26.7min，窗口必须容得下"
        );
        assert_eq!(
            send_deadline_for(u64::MAX),
            Duration::from_secs(60 * 60),
            "再大也封顶 1h，超出交给断点续传重试而不是吊死任务"
        );
    }

    /// 停滞判定的三档边界。钉的是"什么时候该提醒、什么时候该放弃"，
    /// 阈值本身写死在常量里，改常量必须同时改这里（防止有人顺手把 abort 调成 warn）。
    /// 接收侧静默回收的边界（P1 的另一半：延后"断链就清"之后，必须有东西来清）。
    ///
    /// 为什么这条判据必须存在（实测出来的，不是设想）：协议里**没有 cancel 帧**
    /// （`protocol.rs` 里 `Cancel` 零命中），发送侧 60s 停滞就自己 abort 并把这一单退回
    /// `file_outbox` —— 但它**从不告诉接收端**。而 `sweep_stale_parts` 的规矩是
    /// "只删不在这两张表里的 `.part`" ⇒ 一个被放弃的接收器会把**文件句柄 + `.part`
    /// 一起永久钉住**（24h 的清扫反而永远跳过它）。
    /// 所以"断一条链不再立刻清"必须配这条回收，否则只是把「杀错人」换成「泄漏」。
    #[test]
    #[allow(clippy::assertions_on_constants)] // 钉的是两个窗口常量的相对关系（失败信息要带数值）
    fn stalled_receiver_is_reclaimed_only_after_the_idle_window() {
        use super::FILE_STALL_ABORT_MS;
        // 窗口内一律不回收：对端可能正在重连后重新 Offer（同一 transfer_id 会覆盖表项）
        assert!(!receive_is_stale(FILE_RECEIVE_IDLE_ABORT_MS - 1));
        assert!(!receive_is_stale(0));
        // 到点即回收（含恰好等于边界）
        assert!(receive_is_stale(FILE_RECEIVE_IDLE_ABORT_MS));
        assert!(receive_is_stale(i64::MAX));
        // 时钟倒挂（未来时间戳）不得被当成"已经静默了 2^63 毫秒"
        assert!(!receive_is_stale(-1));
        // 回收窗口必须**宽于**发送侧的 abort：否则接收端会在发送端还在重试的间隙里
        // 把自己那半截清掉，续传点位与对端的记录就此分裂。
        assert!(
            FILE_RECEIVE_IDLE_ABORT_MS > FILE_STALL_ABORT_MS,
            "接收侧窗口必须大于发送侧 abort（{} vs {}）",
            FILE_RECEIVE_IDLE_ABORT_MS,
            FILE_STALL_ABORT_MS
        );
    }

    #[test]
    #[allow(clippy::assertions_on_constants)] // 钉的是提醒/放弃/期限三个常量的相对顺序
    fn stall_verdict_boundaries() {
        assert_eq!(stall_verdict(0), StallVerdict::Healthy);
        assert_eq!(
            stall_verdict(FILE_STALL_WARN_MS - 1),
            StallVerdict::Healthy,
            "还没到提醒线不得提前吓用户"
        );
        assert_eq!(stall_verdict(FILE_STALL_WARN_MS), StallVerdict::Warn);
        assert_eq!(
            stall_verdict(FILE_STALL_ABORT_MS - 1),
            StallVerdict::Warn,
            "提醒与放弃之间只有 Warn"
        );
        assert_eq!(stall_verdict(FILE_STALL_ABORT_MS), StallVerdict::Abort);
        assert_eq!(stall_verdict(i64::MAX), StallVerdict::Abort);
        assert!(
            FILE_STALL_WARN_MS < FILE_STALL_ABORT_MS,
            "提醒必须早于放弃，否则用户只看到突然失败"
        );
        assert!(
            FILE_STALL_ABORT_MS < FILE_SEND_DEADLINE.as_millis() as i64,
            "停滞放弃要早于最短 deadline，否则 deadline 才是唯一出口（界面会冻住十分钟）"
        );
    }

    /// sha256_file_hex：流式分块结果必须与一次性内存计算一致（发送端正确性）。
    #[test]
    fn sha256_file_hex_matches_in_memory_hash() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("sha.bin");
        std::fs::write(&path, b"gosslan sha-256 streaming test body").unwrap();
        let got = sha256_file_hex(&path).unwrap();
        let want = hex_of(b"gosslan sha-256 streaming test body");
        assert_eq!(got, want);
        assert_eq!(got.len(), 64, "hex 表示必须为 64 字符");
    }

    /// SHA-256 hex 字段格式校验（FileOffer 元数据），非法即拒绝。
    #[test]
    fn invalid_sha256_format_is_rejected() {
        assert!(valid_sha256_hex(&hex_of(b"ok")));
        assert!(
            valid_sha256_hex(&hex_of(b"ok").to_uppercase()),
            "大写 hex 也合法"
        );
        assert!(!valid_sha256_hex(""), "空串");
        assert!(!valid_sha256_hex("abc"), "长度不足");
        assert!(!valid_sha256_hex(&"a".repeat(63)), "63 位");
        assert!(!valid_sha256_hex(&"a".repeat(65)), "65 位");
        assert!(
            !valid_sha256_hex(&format!("{}g", "a".repeat(63))),
            "非 hex 字符"
        );
    }

    /// 空文件边界：SHA-256 已知值 + sha256_file_hex 对 0 字节文件正确。
    #[test]
    fn empty_file_sha256_matches_known_value() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("empty.bin");
        std::fs::write(&path, b"").unwrap();
        let got = sha256_file_hex(&path).unwrap();
        assert_eq!(
            got, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "空文件 SHA-256 必须是标准已知值"
        );
    }

    /// 取消登记必须**按收件人分键**（真机：三成员以上群文件只有一人收得到）。
    ///
    /// 钉的判据：单键时后注册的 `insert` 挤掉前一个任务的 `Sender`，对方的 oneshot
    /// 立刻 `Err(RecvError)` 完成，而投递循环的取消分支分不清"被取消"与"登记被顶替"
    /// ⇒ N-1 个成员以「用户取消发送」这个假原因当场中断。
    #[test]
    fn file_cancel_keys_are_scoped_per_recipient() {
        let a = super::file_cancel_key("t1", "peer-a");
        let b = super::file_cancel_key("t1", "peer-b");
        assert_ne!(a, b, "同一 transfer_id 的不同收件人必须各自成键");
        let prefix = super::file_cancel_prefix("t1");
        assert!(
            a.starts_with(prefix.as_str()) && b.starts_with(prefix.as_str()),
            "取消入口要能按前缀一次命中该 transfer 的全部在途流"
        );
        assert!(
            !super::file_cancel_key("t11", "peer-a").starts_with(prefix.as_str()),
            "前缀匹配不得误伤 id 恰好同前缀的兄弟传输"
        );
        assert_eq!(
            a.split('\u{0}').count(),
            2,
            "键必须恰好 transfer_id + recipient 两段"
        );
    }

    /// 正常文件：多分片经「解密 → 增量哈希 → 写盘」后，最终 SHA-256 一致 → 完成。
    #[test]
    fn receiver_hash_lifecycle_success() {
        let original: Vec<u8> = (0..FILE_CHUNK * 2 + 777u32 as usize)
            .map(|i| (i % 251) as u8)
            .collect();
        let expected = hex_of(&original);
        let file_key = crypto::random_key();

        let (f, part_path) = temp_part("ok");
        let mut r = crate::state::FileReceiver {
            file: f,
            name: "ok.bin".into(),
            size: original.len() as u64,
            received: 0,
            next_seq: 0,
            attempt: 0,
            stale_dropped: 0,
            tmp_path: part_path.clone(),
            final_path: part_path.clone(),
            peer_id: "a".into(),
            last_report_ms: 0,
            fed_at_ms: 0,
            file_key,
            expected_sha256: expected.clone(),
            hasher: {
                use sha2::Digest as _;
                sha2::Sha256::new()
            },
        };

        for (seq, chunk) in original.chunks(FILE_CHUNK).enumerate() {
            let sealed = crypto::seal_symmetric(&file_key, chunk).unwrap();
            receive_one_chunk(&mut r, seq as u32, &sealed);
        }
        assert!(finish_verdict(&mut r).is_ok(), "内容一致时校验必须通过");
        let _ = std::fs::remove_file(&part_path);
    }

    /// 篡改某个明文分片：最终 SHA-256 不一致 → failed（不得视为完成）。
    #[test]
    fn receiver_hash_mismatch_fails() {
        let original: Vec<u8> = (0..FILE_CHUNK + 100u32 as usize)
            .map(|i| (i % 199) as u8)
            .collect();
        let expected = hex_of(&original);
        let file_key = crypto::random_key();

        let (f, part_path) = temp_part("bad");
        let mut r = crate::state::FileReceiver {
            file: f,
            name: "bad.bin".into(),
            size: original.len() as u64,
            received: 0,
            next_seq: 0,
            attempt: 0,
            stale_dropped: 0,
            tmp_path: part_path.clone(),
            final_path: part_path.clone(),
            peer_id: "a".into(),
            last_report_ms: 0,
            fed_at_ms: 0,
            file_key,
            expected_sha256: expected,
            hasher: {
                use sha2::Digest as _;
                sha2::Sha256::new()
            },
        };

        for (seq, chunk) in original.chunks(FILE_CHUNK).enumerate() {
            let mut plain = chunk.to_vec();
            if seq == 0 {
                plain[0] ^= 0x01; // 篡改首片一个比特
            }
            let sealed = crypto::seal_symmetric(&file_key, &plain).unwrap();
            receive_one_chunk(&mut r, seq as u32, &sealed);
        }
        let verdict = finish_verdict(&mut r);
        assert_eq!(
            verdict.unwrap_err(),
            crate::error_codes::FILE_INTEGRITY_FAILED
        );
        let _ = std::fs::remove_file(&part_path);
    }

    /// relay 场景（2026-09-23 审计 1.8 修复后）：最终接收方逐片解密，重组完成后
    /// 对按 seq 组装的明文**一次性**算 SHA-256；中继只透传密文，不参与哈希。
    #[test]
    fn relay_receiver_hash_lifecycle_success() {
        use crate::state::RelayFileReceive;
        let original: Vec<u8> = (0..FILE_CHUNK + 500u32 as usize)
            .map(|i| (i % 241) as u8)
            .collect();
        let expected = hex_of(&original);
        let file_key = crypto::random_key();

        let rs = RelayFileReceive {
            file_key,
            expected_sha256: expected,
            created_at: crate::db::now_ms(),
            last_progress_at: 0,
            size: original.len() as u64,
        };

        // 模拟 handle_relay_chunk 的接收路径：解密 → add_chunk（去重 + 按 seq 组装）。
        // 分片**故意乱序到达且 seq=0 重复投递一次**（多邻居泛洪 + 多路径时延不同
        // 是该链路的常态）—— 修复前的增量哈希在这两种情况下都会算错，导致
        // 「分片齐了却报文件完整性校验失败」，发送端却显示成功。
        // 乱序 + 重复投递的语义没变，变的只是"组出来的东西在哪"：
        // 现在每片直接按 `seq × chunk_size` 落进 `.part`，完成时给的是**文件路径**。
        let dir = std::env::temp_dir().join(format!("gosslan-relay-hash-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut relay = crate::file_relay::RelayManager::new();
        relay
            .begin_reassemble(
                "t",
                "f.bin",
                2,
                original.len() as u64,
                FILE_CHUNK as u32,
                &dir,
            )
            .unwrap();
        let sealed: Vec<Vec<u8>> = original
            .chunks(FILE_CHUNK)
            .map(|c| crypto::seal_symmetric(&rs.file_key, c).unwrap())
            .collect();
        // 乱序：先到 seq=1，再到 seq=0（此刻重组完成），然后 seq=0 再来一份（重复）
        let mut done: Option<(String, u64, std::path::PathBuf)> = None;
        for (seq, s) in [(1u32, &sealed[1]), (0, &sealed[0]), (0, &sealed[0])] {
            let plain = crypto::open_symmetric(&rs.file_key, s).unwrap();
            if let crate::file_relay::ChunkOutcome::Complete { name, size, path } =
                relay.add_chunk("t", seq, &plain)
            {
                done = Some((name, size, path));
            }
        }
        let Some((_, _, part)) = done else {
            panic!("三条分片后必须完成重组");
        };
        let full = std::fs::read(&part).unwrap();
        assert_eq!(full, original, "乱序+重复到达也要落出原始明文");

        // 修复后的校验点：对**已归位的字节**整体算一次哈希（生产用同一份流式实现）
        assert!(
            sha256_file_hex(&part)
                .unwrap()
                .eq_ignore_ascii_case(&rs.expected_sha256),
            "乱序+重复分片场景最终校验必须通过"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------- 群文件 session key（GroupFileOffer 阶段） ----------

    /// 5. file_key 用 GroupKey seal/open round-trip：群内成员可解封。
    #[test]
    fn group_file_key_roundtrip_with_group_key() {
        let group_key = crypto::random_key();
        let file_key = crypto::random_key();
        let sealed = crypto::seal_symmetric(&group_key, &file_key).unwrap();
        let opened: [u8; 32] = crypto::open_symmetric(&group_key, &sealed)
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(opened, file_key);
    }

    /// 6. 错误 GroupKey / 篡改密文 → 解封失败（群外与篡改者无法获得 file_key）。
    #[test]
    fn group_file_key_rejects_wrong_key_or_tampered_ciphertext() {
        let group_key = crypto::random_key();
        let wrong_key = crypto::random_key();
        let file_key = crypto::random_key();
        let sealed = crypto::seal_symmetric(&group_key, &file_key).unwrap();

        // 错误群密钥（群外 peer 用自己的“群密钥”）
        assert!(crypto::open_symmetric(&wrong_key, &sealed).is_none());
        // 篡改密文
        let mut tampered = sealed.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xFF;
        assert!(crypto::open_symmetric(&group_key, &tampered).is_none());
    }

    /// 9. 一个 transfer 的多个 recipient 使用同一个 file session key：
    ///    同一份 sealed 密文被每个成员解封，得到同一个 file_key。
    #[test]
    fn all_recipients_share_one_session_key() {
        let group_key = crypto::random_key(); // 全体成员相同的群密钥
        let file_key = crypto::random_key();
        let sealed = crypto::seal_symmetric(&group_key, &file_key).unwrap();

        let mut opened_keys = Vec::new();
        for _recipient in ["b", "c", "d"] {
            let opened: [u8; 32] = crypto::open_symmetric(&group_key, &sealed)
                .unwrap()
                .try_into()
                .unwrap();
            opened_keys.push(opened);
        }
        assert!(opened_keys.iter().all(|k| *k == file_key));
    }

    /// 4. 每个 transfer 生成独立的随机 file session key（群文件版断言）。
    #[test]
    fn group_file_keys_distinct_across_transfers() {
        let k1 = crypto::random_key();
        let k2 = crypto::random_key();
        assert_ne!(k1, k2);
        let msg = b"group file content";
        let sealed = crypto::seal_symmetric(&k1, msg).unwrap();
        assert!(crypto::open_symmetric(&k2, &sealed).is_none());
    }

    /// P1-03 S2：保留前缀重建接收器 —— 只读现有 `.part`、append 打开、哈希包含前缀。
    #[test]
    fn group_resume_receiver_keeps_the_prefix_and_hashes_it() {
        use sha2::Digest;
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("gosslan-group-resume-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let prefix = b"hello-prefix";
        std::fs::write(dir.join("t1.part"), prefix).unwrap();
        let mut r = build_group_resume_receiver(
            &dir,
            "t1",
            "peer",
            "a.bin",
            100,
            [7u8; 32],
            "deadbeef".into(),
        )
        .unwrap();
        assert_eq!(r.received, prefix.len() as u64, "接收进度必须等于磁盘前缀");
        assert_eq!(r.next_seq, 0, "新段序号从 0 重编");
        let got = crate::crypto::hex_lower(&r.hasher.clone().finalize());
        // 直接写 file 不会喂哈希器（真实分片路径由 write_chunk 负责）；这里只证前缀被哈希进去。
        let want = crate::crypto::hex_lower(&sha2::Sha256::digest(prefix.as_slice()));
        assert_eq!(got, want, "哈希器必须包含磁盘前缀，否则最终 SHA 校验必失败");
        r.file.write_all(b"-suffix").unwrap();
        r.file.sync_all().unwrap();
        assert_eq!(
            std::fs::metadata(&r.tmp_path).unwrap().len(),
            (prefix.len() + 7) as u64,
            "append 模式必须接在前缀之后，而不是截断重写"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P1-03 S5：断点续传的落盘完整性 —— 磁盘前缀 + 后续分片拼起来必须与整份 SHA 一致。
    #[test]
    fn group_resume_prefix_plus_suffix_finishes_with_the_original_sha() {
        use sha2::Digest;
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("gosslan-resume-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let payload: Vec<u8> = (0..10_000).map(|i| (i % 251) as u8).collect();
        let split = 3_700; // 故意不是分片边界：覆盖“部分写入”的磁盘长度
        let sha = crate::crypto::hex_lower(&sha2::Sha256::digest(&payload));
        std::fs::write(dir.join("t1.part"), &payload[..split]).unwrap();
        let mut r = build_group_resume_receiver(
            &dir,
            "t1",
            "peer",
            "a.bin",
            payload.len() as u64,
            [7u8; 32],
            sha,
        )
        .unwrap();
        assert_eq!(r.received, split as u64, "前缀进度取磁盘实际长度");
        // 模拟后续 write_chunk：写盘 + 喂哈希 + 更新 received（真实路径由 write_chunk 做）。
        r.file.write_all(&payload[split..]).unwrap();
        r.hasher.update(&payload[split..]);
        r.received += (payload.len() - split) as u64;
        let final_path = finish_group_receive_into(r, throwaway_logger()).unwrap();
        assert_eq!(
            std::fs::read(&final_path).unwrap(),
            payload,
            "续传拼起来的字节必须与原件逐字节一致（最终 SHA 已由 finish 校验）"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// S5 第 2 项（发送方重启）：接收端把"当前轮次"存在内存里，`attempt < 当前` 的 Offer
    /// 会被当成上一轮残留丢掉。所以轮次种子必须是**纳秒级 epoch 时间**，不能从 0 数：
    /// 否则发送端一重启，新轮次就永远小于接收端记住的旧值，续传永远接不上。
    #[test]
    fn group_file_round_seed_is_epoch_nanos_so_a_sender_restart_stays_ahead() {
        let first = crate::state::group_file_round_seed();
        let second = crate::state::group_file_round_seed();
        assert!(
            first > 1_700_000_000_000_000_000,
            "种子必须是纳秒级 epoch（毫秒=1.7e12、从 0 数=小整数，都会让重启后的轮次变小）"
        );
        assert!(second >= first, "后取到的种子不能变小");
    }

    /// 拍板 4A(8) 的配套不变量：并发闸让任务**排队**，而排队期间行保持 `pending`
    /// ⇒ 离线补发可能捞到同一行。内存闸必须按 (transfer, recipient) 去重，
    /// 且用 RAII 在所有退出路径（含取消/超时/panic）自动释放。
    #[test]
    fn group_file_dispatch_gate_is_per_member_and_releases_on_drop() {
        use std::collections::HashSet;
        use std::sync::{Arc, Mutex};
        let set = Arc::new(Mutex::new(HashSet::new()));
        let first = crate::state::GroupFileDispatchGuard::try_acquire(&set, "t1|p1".into());
        assert!(first.is_some(), "第一个任务应当拿到闸");
        assert!(
            crate::state::GroupFileDispatchGuard::try_acquire(&set, "t1|p1".into()).is_none(),
            "同一 (transfer, recipient) 的第二个任务必须被拒（否则排队 + 补发 = 两个任务）"
        );
        let other = crate::state::GroupFileDispatchGuard::try_acquire(&set, "t1|p2".into());
        assert!(other.is_some(), "不同成员互不阻塞");
        drop(first);
        assert!(
            crate::state::GroupFileDispatchGuard::try_acquire(&set, "t1|p1".into()).is_some(),
            "任务结束后（守卫 Drop）必须能重新投递"
        );
    }

    // ---------- GroupFileChunk（协议 + 接收语义） ----------

    use crate::protocol::Message;

    /// 1+2. GroupFileChunk JSON round-trip：字段完整保留（serde tag + 字段名）。
    #[test]
    fn group_file_chunk_roundtrip_preserves_fields() {
        let msg = Message::GroupFileChunk {
            transfer_id: "gf-1".into(),
            group_id: "g-1".into(),
            sender_id: "dev-a".into(),
            seq: 7,
            data: "bm9uY2UrY2lwaGVydGV4dA==".into(),
            attempt: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(
            json.contains("\"group_file_chunk\""),
            "serde tag 必须是 group_file_chunk"
        );
        assert!(json.contains("\"transfer_id\":\"gf-1\""));
        assert!(json.contains("\"group_id\":\"g-1\""));
        assert!(json.contains("\"sender_id\":\"dev-a\""));
        assert!(json.contains("\"seq\":7"));
        let back: Message = serde_json::from_str(&json).unwrap();
        match back {
            Message::GroupFileChunk {
                transfer_id,
                group_id,
                sender_id,
                seq,
                data,
                attempt: _,
            } => {
                assert_eq!(transfer_id, "gf-1");
                assert_eq!(group_id, "g-1");
                assert_eq!(sender_id, "dev-a");
                assert_eq!(seq, 7);
                assert_eq!(data, "bm9uY2UrY2lwaGVydGV4dA==");
            }
            _ => panic!("应为 GroupFileChunk"),
        }
    }

    /// 6. 同一 file_key 加密同一明文两次 → 密文不同（每片独立随机 nonce，无重用）。
    #[test]
    fn group_chunks_use_distinct_nonces() {
        let file_key = crypto::random_key();
        let plaintext = vec![42u8; 1024];
        let c1 = crypto::seal_symmetric(&file_key, &plaintext).unwrap();
        let c2 = crypto::seal_symmetric(&file_key, &plaintext).unwrap();
        assert_ne!(c1, c2, "随机 nonce 下相同明文的两次密文必须不同");
        // 但都能解回同一明文
        assert_eq!(crypto::open_symmetric(&file_key, &c1).unwrap(), plaintext);
        assert_eq!(crypto::open_symmetric(&file_key, &c2).unwrap(), plaintext);
    }

    /// 构造群文件接收状态的测试 helper（与 handle_group_file_chunk 写入序列一致）。
    fn group_receiver(
        tag: &str,
        size: u64,
        expected: String,
        file_key: [u8; 32],
    ) -> crate::state::FileReceiver {
        let (f, part_path) = temp_part(tag);
        crate::state::FileReceiver {
            file: f,
            name: format!("{tag}.bin"),
            size,
            received: 0,
            next_seq: 0,
            attempt: 0,
            stale_dropped: 0,
            tmp_path: part_path.clone(),
            final_path: part_path,
            peer_id: "dev-a".into(),
            last_report_ms: 0,
            fed_at_ms: 0,
            file_key,
            expected_sha256: expected,
            hasher: {
                use sha2::Digest as _;
                sha2::Sha256::new()
            },
        }
    }

    /// 群分片处理的夹具：**两道判定都调生产侧的纯函数**，不再在这里抄一份规则。
    ///
    /// 为什么必须这样写（这条测试自己就是反面教材）：原来这个夹具里写的是
    /// `if seq != r.next_seq { return Err(..) }` —— 那是对生产码那段内联判断的**抄本**，
    /// 于是它钉的是抄本：把生产侧改成"重复忽略"，这条用例照样全绿，
    /// 而矩阵与 protocol-invariants 却拿它的名字当"群侧已覆盖"的证据（假覆盖）。
    /// 现在 seq 走 [`chunk_seq_decision`]、越界走 [`chunk_exceeds_declared`]，
    /// 生产侧改规则 ⇒ 这里当场跟着红。
    ///
    /// 第三种结局用 `Ignored` 表达（重复片：不写盘、不报错、不终止），
    /// 与生产侧 `ChunkSeq::Duplicate` 那一支一一对应。
    #[derive(Debug, PartialEq)]
    enum ChunkOutcome {
        Written(f64),
        Ignored,
        Fatal(String),
    }

    /// 断言口：这一片**必须被写入**，并把进度交回去；其它结局直接 panic。
    fn must_write(o: ChunkOutcome) -> f64 {
        match o {
            ChunkOutcome::Written(p) => p,
            other => panic!("期望写入，实得 {other:?}"),
        }
    }

    /// 断言口：这一片**必须致命**（真跳号 / 越界 / 解不开）。
    fn must_fatal(o: ChunkOutcome) {
        assert!(
            matches!(o, ChunkOutcome::Fatal(_)),
            "期望致命结局，实得 {o:?}"
        );
    }

    fn receive_group_chunk(
        r: &mut crate::state::FileReceiver,
        seq: u32,
        sealed: &[u8],
    ) -> ChunkOutcome {
        use std::io::Write;
        match chunk_seq_decision(seq, r.next_seq) {
            ChunkSeq::Duplicate => return ChunkOutcome::Ignored,
            ChunkSeq::Gap => {
                return ChunkOutcome::Fatal("文件分片顺序错误".to_string());
            }
            ChunkSeq::Accept => {}
        }
        let plaintext = match crypto::open_symmetric(&r.file_key, sealed) {
            Some(p) => p,
            None => return ChunkOutcome::Fatal("分片解密失败".to_string()),
        };
        if chunk_exceeds_declared(r.size, r.received, plaintext.len() as u64) {
            return ChunkOutcome::Fatal("超出声明大小".to_string());
        }
        use sha2::Digest;
        r.hasher.update(&plaintext);
        if let Err(e) = r.file.write_all(&plaintext) {
            return ChunkOutcome::Fatal(format!("写盘失败: {e}"));
        }
        r.received += plaintext.len() as u64;
        r.next_seq += 1;
        ChunkOutcome::Written(if r.size == 0 {
            1.0
        } else {
            (r.received as f64 / r.size as f64).min(1.0)
        })
    }

    /// 8+11+17+20. seq 0→1→2 正常、明文写入 `.part`、进度递增且不超过 1.0。
    #[test]
    fn group_receive_seq_progress_and_part_writes() {
        let original: Vec<u8> = (0..1024).map(|i| (i % 97) as u8).collect();
        let file_key = crypto::random_key();
        let mut r = group_receiver("seq-ok", original.len() as u64, hex_of(&original), file_key);

        let mut last_progress = 0.0;
        for (seq, chunk) in original.chunks(400).enumerate() {
            let sealed = crypto::seal_symmetric(&file_key, chunk).unwrap();
            let progress = must_write(receive_group_chunk(&mut r, seq as u32, &sealed));
            assert!(progress > last_progress && progress <= 1.0);
            last_progress = progress;
        }
        assert_eq!(r.received, original.len() as u64);
        assert_eq!(r.next_seq, 3);
        assert_eq!(last_progress, 1.0);
        let _ = std::fs::remove_file(&r.tmp_path);
    }

    /// 9+10. **跳号致命、重复忽略**（群侧与单聊同一份规则），而且重复之后下一片照常能进来。
    ///
    /// 这条改的是规格而不只是实现：群里同一片经中继会被送两次，把它当致命就等于
    /// "群里收到的文件注定失败"。最后一行是这条判据的重点 —— 忽略必须是**可恢复的忽略**。
    #[test]
    fn group_receive_rejects_gap_but_ignores_duplicate_seq() {
        let file_key = crypto::random_key();
        let mut r = group_receiver("seq-mixed", 4096, hex_of(b"whatever"), file_key);
        let c0 = crypto::seal_symmetric(&file_key, b"chunk0").unwrap();
        let c1 = crypto::seal_symmetric(&file_key, b"chunk1").unwrap();

        assert!(matches!(
            receive_group_chunk(&mut r, 0, &c0),
            ChunkOutcome::Written(_)
        ));
        // 重复 0 ⇒ 忽略：不写盘、不报错、next_seq 不动
        assert_eq!(receive_group_chunk(&mut r, 0, &c0), ChunkOutcome::Ignored);
        assert_eq!(
            r.next_seq, 1,
            "重复片不许推进序号（否则下一片会被判成跳号）"
        );
        // 紧接着的 1 必须照常收下 —— 只忽略不可恢复的话，这一行会红
        assert!(matches!(
            receive_group_chunk(&mut r, 1, &c1),
            ChunkOutcome::Written(_)
        ));
        // 真跳号（要 3 却给 5）⇒ 仍然致命
        assert!(matches!(
            receive_group_chunk(&mut r, 5, &c1),
            ChunkOutcome::Fatal(_)
        ));
        let _ = std::fs::remove_file(&r.tmp_path);
    }

    /// 群侧**必须**调那份共享规则，不许在自己文件里另写一遍 `seq != next_seq`。
    /// （形状判据：本仓撞过太多次"点名式判据 = 半个守卫"，这条钉的是"只有一个家"。）
    #[test]
    fn group_chunk_seq_rule_has_exactly_one_home() {
        let transport = crate::network::transport_src_for_guards();
        let at = transport
            .find("fn handle_group_file_chunk")
            .expect("群分片入口改名了 ⇒ 同步改这条判据");
        // 窗口取"到下一个函数头为止"，而不是拍一个固定字符数：
        // 固定窗口会盖不住真正的分片判断（那条函数有 400+ 行），也会越界读到邻居函数。
        let rest = &transport[at..];
        let next_fn = rest[10..]
            .find("\nasync fn ")
            .map(|i| i + 10)
            .unwrap_or_else(|| rest.len());
        let body = &rest[..next_fn];
        assert!(
            body.contains("chunk_seq_decision"),
            "群分片入口没有走那份共享规则 ⇒ 规则又分成两个家"
        );
        // 比"抄本回来了"之前先剥掉注释：这一族判据第一次跑就红在我自己写的那句
        // "以前这里是 if seq != r.next_seq"上 —— 拿原文子串比代码，等于把解释当代码。
        let code_only: String = body
            .lines()
            .map(|l| match l.find("//") {
                Some(i) => &l[..i],
                None => l,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            !code_only.contains("seq != r.next_seq"),
            "群分片入口里还留着自写的 seq 比较 ⇒ 抄本回来了"
        );
    }

    /// 12. 分片总明文超过声明大小 → 拒绝（防恶意 sender 溢出写）。
    #[test]
    fn group_receive_rejects_oversize() {
        let file_key = crypto::random_key();
        let mut r = group_receiver("oversize", 10, hex_of(b"0123456789"), file_key);
        // 第一片 6 字节 OK
        let s0 = crypto::seal_symmetric(&file_key, b"012345").unwrap();
        must_write(receive_group_chunk(&mut r, 0, &s0));
        // 第二片 6 字节：6+6 > 10 → 拒绝
        let s1 = crypto::seal_symmetric(&file_key, b"abcdef").unwrap();
        must_fatal(receive_group_chunk(&mut r, 1, &s1));
        let _ = std::fs::remove_file(&r.tmp_path);
    }

    /// 14（AEAD 面）. 错误 file_key 解密失败 → 调用方终止接收（返回 Err）。
    #[test]
    fn group_receive_rejects_wrong_file_key() {
        let right_key = crypto::random_key();
        let wrong_key = crypto::random_key();
        // 接收端持有 wrong_key（模拟 session key 不匹配）
        let mut r = group_receiver("wrong-key", 1024, hex_of(b"x"), wrong_key);
        let sealed = crypto::seal_symmetric(&right_key, b"secret chunk").unwrap();
        // 接收端持有 wrong_key：解密失败 → handle_group_file_chunk 走 fail 收尾
        must_fatal(receive_group_chunk(&mut r, 0, &sealed));
        let _ = std::fs::remove_file(&r.tmp_path);
    }

    // ---------- GroupFileDone（最终校验 + 正式文件落盘） ----------

    use crate::protocol::Message as ProtocolMessage;

    /// 1. GroupFileDone JSON round-trip：字段完整保留。
    #[test]
    fn group_file_done_roundtrip_preserves_fields() {
        let msg = ProtocolMessage::GroupFileDone {
            transfer_id: "gf-1".into(),
            group_id: "g-1".into(),
            sender_id: "dev-a".into(),
            attempt: None,
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(
            json.contains("\"group_file_done\""),
            "serde tag 必须是 group_file_done"
        );
        assert!(json.contains("\"transfer_id\":\"gf-1\""));
        assert!(json.contains("\"group_id\":\"g-1\""));
        assert!(json.contains("\"sender_id\":\"dev-a\""));
        let back: ProtocolMessage = serde_json::from_str(&json).unwrap();
        match back {
            ProtocolMessage::GroupFileDone {
                transfer_id,
                group_id,
                sender_id,
                attempt: _,
            } => {
                assert_eq!(transfer_id, "gf-1");
                assert_eq!(group_id, "g-1");
                assert_eq!(sender_id, "dev-a");
            }
            _ => panic!("应为 GroupFileDone"),
        }
    }

    /// 群收尾**由生产码驱动**（`finish_group_receive_into`），不在测试里重写序列。
    ///
    /// 这里原来是一份"size → SHA-256 → sync_all → drop → rename"的**抄本**：抄本钉的是抄本，
    /// 生产侧把任一格改坏（漏 fsync、漏清 `.part`、把校验顺序换掉）这五条用例照样全绿，
    /// 而台账却拿它们的名字当"群侧已覆盖"的证据 —— 与本册 `receive_group_chunk` 那处
    /// 已经改掉的假覆盖是同一种病。2026-10-15：慢活整体搬进 `spawn_blocking` 时一并收成生产调用。
    fn finalize_group_receive(r: crate::state::FileReceiver) -> Result<std::path::PathBuf, String> {
        finish_group_receive_into(r, throwaway_logger())
    }

    /// 2+3+4. 正常多 chunk + Done：SHA-256 正确 → rename 成功 → 正式文件内容一致，
    /// progress 对应 1.0 / completed 语义。
    #[test]
    fn group_done_success_renames_part() {
        let original: Vec<u8> = (0..2048).map(|i| (i % 173) as u8).collect();
        let file_key = crypto::random_key();
        let mut r = group_receiver(
            "done-ok",
            original.len() as u64,
            hex_of(&original),
            file_key,
        );
        for (seq, chunk) in original.chunks(700).enumerate() {
            let sealed = crypto::seal_symmetric(&file_key, chunk).unwrap();
            must_write(receive_group_chunk(&mut r, seq as u32, &sealed));
        }
        assert_eq!(
            r.received as f64 / r.size as f64,
            1.0,
            "progress 必须为 1.0"
        );

        let final_path = finalize_group_receive(r).expect("最终校验应通过");
        assert!(!final_path.as_os_str().is_empty());
        let saved = std::fs::read(&final_path).unwrap();
        assert_eq!(saved, original, "正式文件内容必须与原文件一致");
        let _ = std::fs::remove_file(&final_path);
    }

    /// 5. received < size → failed（不 rename、删 .part）。
    #[test]
    fn group_done_short_receive_fails() {
        let file_key = crypto::random_key();
        let mut r = group_receiver("done-short", 1024, hex_of(b"0123456789"), file_key);
        let sealed = crypto::seal_symmetric(&file_key, b"012345").unwrap();
        must_write(receive_group_chunk(&mut r, 0, &sealed)); // 只收 6 字节 < 1024

        let part = r.tmp_path.clone();
        let err = finalize_group_receive(r).unwrap_err();
        assert_eq!(err, crate::error_codes::FILE_RECEIVE_INCOMPLETE);
        assert!(!part.exists(), "失败后 .part 必须被删除");
    }

    /// **STB-03 的量具**（`#[ignore]`：它不是判据，是给人拍板用的读数）。
    ///
    /// 量的是 `write_chunk` 在 `file_receivers` 锁里做的那一段：一片 `FILE_CHUNK` 的
    /// AEAD 解密 + SHA-256 + `write_all`。这段在并发时**串行** ⇒ 聚合上限 = 一片 / 单次耗时。
    /// 第二段起两个线程抢同一把锁再量一次，验证「K 条并发时聚合不涨」（不是猜的）。
    /// 复跑：`cd src-tauri && cargo test --lib --features bluetooth -- --ignored stb03 --nocapture`
    #[test]
    #[ignore = "量具：量 STB-03 的代价，不参与门禁"]
    fn stb03_receiver_critical_section_cost() {
        use sha2::Digest;
        use std::io::Write;
        const N: usize = 200;
        let chunk = crate::network::file::FILE_CHUNK;
        let key = crypto::random_key();
        let plain: Vec<u8> = (0..chunk).map(|i| (i % 251) as u8).collect();
        let sealed = crypto::seal_symmetric(&key, &plain).unwrap();
        let dir = std::env::temp_dir().join(format!("stb03-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        // 一段 = 线上锁内的全部工作（解密 + 哈希 + 写）。
        let run = |path: std::path::PathBuf,
                   key: [u8; 32],
                   sealed: Vec<u8>,
                   lock: Option<&'static std::sync::Mutex<()>>,
                   warm: bool| {
            let mut f = std::fs::File::create(&path).unwrap();
            let mut hasher = sha2::Sha256::new();
            let one = |f: &mut std::fs::File, hasher: &mut sha2::Sha256| {
                let p = crypto::open_symmetric(&key, &sealed).unwrap();
                hasher.update(&p);
                f.write_all(&p).unwrap();
            };
            if warm {
                for _ in 0..5 {
                    one(&mut f, &mut hasher);
                }
            }
            let t0 = std::time::Instant::now();
            for _ in 0..N {
                match lock {
                    Some(l) => {
                        let _g = l.lock().unwrap();
                        one(&mut f, &mut hasher);
                    }
                    None => one(&mut f, &mut hasher),
                }
            }
            let dt = t0.elapsed().as_secs_f64();
            // Windows 上"文件还开着就删"会失败（被 `let _` 吞掉 ⇒ 临时文件残留）⇒ 先关句柄。
            drop(f);
            let _ = std::fs::remove_file(&path);
            dt
        };

        let solo = run(dir.join("bench-solo.part"), key, sealed.clone(), None, true) / N as f64;
        eprintln!(
            "STB03 solo: chunk={chunk}B per_chunk={:.3}ms ceiling={:.1}MB/s",
            solo * 1000.0,
            (chunk as f64 / 1048576.0) / solo
        );

        let lock: &'static std::sync::Mutex<()> = Box::leak(Box::new(std::sync::Mutex::new(())));
        let t0 = std::time::Instant::now();
        let handles: Vec<_> = ["a", "b"]
            .into_iter()
            .map(|tag| {
                let p = dir.join(format!("bench-{tag}.part"));
                let k = key;
                let sd = sealed.clone();
                std::thread::spawn(move || run(p, k, sd, Some(lock), false))
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let both = t0.elapsed().as_secs_f64();
        eprintln!(
            "STB03 2x concurrent: wall={:.3}s for {} chunks => aggregate={:.1}MB/s",
            both,
            2 * N,
            (2 * N) as f64 * (chunk as f64 / 1048576.0) / both
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 1:1 接收的「不 emit」那两支必须真的是内部控制（5.15.36）。
    ///
    /// 为什么值得单独钉：前端那条形状判据（`fileFailReason.test.ts` 的「1:1 接收上屏的出口
    /// 都不许是中文散文」）给 `未知传输` 与 `文件传输来源不匹配` 开了**豁免**，理由就是
    /// 「这两支走 `fail_receive` 的 `return false`，根本不 emit」。豁免没有这条凭据，
    /// 就变成"写判据的人说了算"——那是本仓最忌讳的假绿形状。
    #[test]
    fn fail_receive_stays_silent_for_unknown_and_mismatched_transfer() {
        let src = crate::network::file_src_for_guards();
        let at = src
            .find("pub fn fail_receive(")
            .expect("fail_receive 搬家/改名 ⇒ 同步改这条判据");
        let rest = &src[at..];
        let end = rest.find("\n}\n").map(|i| i + 3).unwrap_or(rest.len());
        let body = &rest[..end];
        // 两支 return false 的凭据形状：表里没这一单 / 来源不符（后者还要把接收器**放回表里**）
        assert!(
            body.contains("let Some(r) = recv.remove(transfer_id) else {"),
            "缺「表里没有这一单 ⇒ 返回 false」那一支"
        );
        assert!(
            body.contains("if r.peer_id != peer_id {")
                && body.contains("recv.insert(transfer_id.to_string(), r);"),
            "来源不符那一支必须把接收器放回表里再返回 false（摘错了别人的单不该被终止）"
        );
        // 数量：`return false` 恰好两处 ⇒ 以后新加一支"静默 false"会被这条抓到
        assert_eq!(
            body.matches("return false").count(),
            2,
            "return false 现在有 {} 处；豁免名单只有两条，加一支就得同时改前端豁免",
            body.matches("return false").count()
        );
        // 本函数自己不许 emit：终态通知的唯一出口是 `fail_taken_receive`
        // ⚠️ 这条断言**不能**把「点 emit、左括号、引号」三个记号连起来写成一个字符串：
        // `src/api/events.test.ts` 的事件扫描器正是按那个形状认事件名，会把整条断言读成
        // 一个名叫「右括号逗号空格」的假事件（10-30 实测 npm test 当场红）。
        // 改用 `state.app.emit` 这九个字同样钉住「本函数不许自己发事件」，不制造假阳性。
        assert!(
            !body.contains("state.app.emit"),
            "fail_receive 本体不许直接发事件"
        );
    }

    /// 7. SHA-256 mismatch → failed + .part 删除（绝不 rename）。
    #[test]
    fn group_done_sha_mismatch_fails_and_cleans_part() {
        let file_key = crypto::random_key();
        let mut r = group_receiver("done-mismatch", 8, hex_of(b"deadbeef"), file_key);
        let sealed = crypto::seal_symmetric(&file_key, b"content8").unwrap();
        must_write(receive_group_chunk(&mut r, 0, &sealed)); // size 对但内容不同

        let part = r.tmp_path.clone();
        let err = finalize_group_receive(r).unwrap_err();
        assert_eq!(err, crate::error_codes::FILE_INTEGRITY_FAILED);
        assert!(!part.exists(), "SHA 不匹配后 .part 必须被删除");
    }

    /// 9. rename 失败 → failed（final_path 的父目录不存在），不报告完成。
    ///
    /// ⚠️ 这一格的安排换过：旧写法是把 `final_path` 指向一个**已存在的目录**，而生产侧在 rename
    /// 之前有一道"名字被占就换名"的 `unique_path` 兜底（同名并发传输那条竞态的修法）——
    /// 已存在 ⇒ 会被换成一个新名字 ⇒ rename 反而成功，判的就不是 rename 失败那一格了。
    /// 现在把 `final_path` 放到一个不存在的目录下：`exists()` 为假 ⇒ 不换名 ⇒ rename 必错。
    #[test]
    fn group_done_rename_failure_fails() {
        let file_key = crypto::random_key();
        let mut r = group_receiver("done-rename", 4, hex_of(b"data"), file_key);
        let sealed = crypto::seal_symmetric(&file_key, b"data").unwrap();
        must_write(receive_group_chunk(&mut r, 0, &sealed));

        let missing =
            std::env::temp_dir().join(format!("gosslan-missing-dir-{}", std::process::id()));
        r.final_path = missing.join("x.bin");

        let part = r.tmp_path.clone();
        assert!(finalize_group_receive(r).is_err());
        assert!(!part.exists(), "rename 失败后 .part 必须被清理");
    }

    /// 19. 空文件：无 Chunk，Done 阶段 size==0 → 空文件 SHA-256 → 正式文件创建，
    ///
    /// completed / progress 1.0 语义成立。
    #[test]
    fn group_done_empty_file_creates_zero_byte_file() {
        // 空文件 SHA-256（发送端对 0 字节文件计算的结果）
        let expected = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let file_key = crypto::random_key();
        let r = group_receiver("done-empty", 0, expected.to_string(), file_key);
        assert_eq!(r.received, 0, "空文件无任何 Chunk");

        let final_path = finalize_group_receive(r).expect("空文件必须能正常完成");
        let meta = std::fs::metadata(&final_path).unwrap();
        assert_eq!(meta.len(), 0, "正式文件必须是 0 字节");
        let _ = std::fs::remove_file(&final_path);
    }

    // ---------- GroupFileCompleteAck（协议 round-trip） ----------

    /// 1+2+3. GroupFileCompleteAck JSON round-trip：success=true / false 均完整保留。
    #[test]
    fn group_file_complete_ack_roundtrip() {
        for success in [true, false] {
            let msg = ProtocolMessage::GroupFileCompleteAck {
                transfer_id: "gf-1".into(),
                group_id: "g-1".into(),
                sender_id: "dev-b".into(),
                success,
            };
            let json = serde_json::to_string(&msg).unwrap();
            assert!(json.contains("\"group_file_complete_ack\""));
            assert!(json.contains(&format!("\"success\":{}", success)));
            let back: ProtocolMessage = serde_json::from_str(&json).unwrap();
            match back {
                ProtocolMessage::GroupFileCompleteAck {
                    transfer_id,
                    group_id,
                    sender_id,
                    success: s,
                } => {
                    assert_eq!(transfer_id, "gf-1");
                    assert_eq!(group_id, "g-1");
                    assert_eq!(sender_id, "dev-b");
                    assert_eq!(s, success);
                }
                _ => panic!("应为 GroupFileCompleteAck"),
            }
        }
    }

    // ---------------- 续传：offer 位置判据（`decide_offer`）----------------

    /// 真机事故形状（2026-09-22 跨网首测，160MB 永远传不完）：接收器**还活着**、已收 40MB，
    /// 而发送端每一轮重试都从 `from_bytes = 0` 重发（`flush_pending_files` 就是调
    /// `send_file_from_path`，不携带位置）。这时接收端必须把真实位置回给它，
    /// 而不是回 `Accept` 再把前 40MB 当"迟到的重复片"静默丢掉 ——
    /// 后者等于"每一轮都要重新传一遍已收前缀"，慢链路上永远跑不完。
    #[test]
    fn live_receiver_must_tell_the_sender_where_it_actually_is() {
        use super::{decide_offer, OfferDecision};
        let held = 40 * 1024 * 1024;
        assert_eq!(
            decide_offer(true, held, held, 100 * 1024 * 1024, 0, false),
            OfferDecision::ResumeFrom(held),
            "活跃接收器已收 40MB、对方却从 0 重发 ⇒ 必须回真实位置，不能裸 Accept"
        );
    }

    /// 位置本来就对得上 ⇒ 仍然要 `Accept`。这条不许被上一条"顺手改坏"：
    /// 幂等 Accept 修的是真机缺陷（"两边都显示成功、接收侧列表里没有"），
    /// 对端没收到我们的 accept 时会**重发同一个 offer**，那时 from_bytes 是一致的。
    #[test]
    fn matching_position_still_accepts_idempotently() {
        use super::{decide_offer, OfferDecision};
        let held = 40 * 1024 * 1024;
        // 位置对得上 ⇒ 答复仍然属于"接受"这一族，绝不退回 reject（那是被真机教育过的旧行为：
        // 两边都显示成功、接收侧列表里没有）。但**续传段**必须连带把段号归零 ⇒ 判据要能区分。
        assert_eq!(
            decide_offer(true, held, held, 100 * 1024 * 1024, held, false),
            OfferDecision::AcceptResumeSegment,
            "位置一致的续传段：接受 + 段号归零"
        );
        // 同一起点的重复 offer ⇒ **不许**归零：上一轮 attempt 已入队的分片还在排空，
        // 归零会把它们判成「跳号」⇒ `Err(文件分片顺序错误)` ⇒ 整单死。
        assert_eq!(
            decide_offer(true, 0, 0, 1024, 0, false),
            OfferDecision::Accept
        );
        // 全新传输：什么都没有，对方也从 0 开始
        assert_eq!(
            decide_offer(false, 0, 0, 1024, 0, false),
            OfferDecision::Accept
        );
    }

    /// 回归（2026-09-23 审计 A6）：「本机已收完」必须优先于一切位置判据。
    ///
    /// 收完之后 `.part` 已改名、活跃接收器已清空 ⇒ 三输入全归零（与全新传输同形），
    /// 旧判据把重复 Offer 判成 Accept ⇒ 整份重推落「名字(1)」副本
    /// （重复 Offer 的常见来源：终态回执丢失 → 发送端 outbox 重试）。
    #[test]
    fn completed_transfer_rejects_duplicate_offer_without_resend() {
        use super::{decide_offer, OfferDecision};
        // 三输入全零但已收完：必须 AlreadyHave，绝不能 Accept
        assert_eq!(
            decide_offer(false, 0, 0, 1024, 0, true),
            OfferDecision::AlreadyHave,
            "已收完的传输收到重复 Offer：拒绝重推（审计 A6）"
        );
        // 即使残留了活跃接收器/磁盘前缀的形态，已收完也一票否决
        assert_eq!(
            decide_offer(true, 1024, 1024, 1024, 1024, true),
            OfferDecision::AlreadyHave
        );
    }

    /// 权威是"**我有什么**"，而活跃接收器的内存计数比磁盘 `.part` 更靠前
    /// （`write_chunk` 每片都 `write_all`，但进度落库是 500ms 节流）。
    /// 回一个偏小的位置会让发送端重灌已写进文件的字节 ⇒ 文件超长、校验必失败。
    #[test]
    fn the_active_receiver_is_the_authority_not_the_disk_prefix() {
        use super::{decide_offer, OfferDecision};
        let (live, disk) = (30 * 1024 * 1024, 20 * 1024 * 1024);
        assert_eq!(
            decide_offer(true, live, disk, 100 * 1024 * 1024, 0, false),
            OfferDecision::ResumeFrom(live),
            "有活跃接收器时必须报内存里的真实值，不是 .part 大小"
        );
        // 没有活跃接收器（断链后进程没重启）⇒ 磁盘前缀才是唯一事实
        assert_eq!(
            decide_offer(false, 0, disk, 100 * 1024 * 1024, 0, false),
            OfferDecision::ResumeFrom(disk),
            "无活跃接收器时仍以 .part 前缀为准（这条是既有行为，锁住别退回去）"
        );
    }

    /// ★ A-12（2026-09-26 由注入⑧在真实双实例上照出）：**`.part` 字节数够了 ≠ 本机已收完**。
    ///
    /// 「rename 才算完成」的反面形状：上一次收尾那刀没落地（接收目录只读 / 磁盘满 /
    /// 进程被杀在半步）⇒ 字节是整份的，但**磁盘上没有成品文件**。此时把 `size` 当"已收位置"
    /// 回出去是致命的：发送端读的是 `received >= size ⇒ 对方已完整收下`，于是它记 `done`、
    /// **删掉队列行**（此后再没有人重试这一单），而接收端只有一个改不了名的 `.part`。
    /// 一次 `FileReject.received` 承载两个含义，而字节数恰好落在"整份"这个值上。
    #[test]
    fn a_full_length_part_without_rename_is_not_progress() {
        use super::{decide_offer, OfferDecision};
        let size = 1024 * 1024;
        assert_eq!(
            decide_offer(false, 0, size, size, 0, false),
            OfferDecision::Accept,
            "字节数够了却没有成品文件 ⇒ 既不认已收完，也不许把这个数当续传位置报出去"
        );
        // 超长（上一轮被改坏的前缀）同理：越界的"进度"一律不算进度
        assert_eq!(
            decide_offer(false, 0, size + 4096, size, 0, false),
            OfferDecision::Accept
        );
        // ⚠️ 反向半边：**没到 size 的真前缀仍然必须照常续传**。
        // 把它退化成"一律重收"会打掉跨 attempt 的进度累积 —— 那正是 160MB 传不完的老病根，
        // 也是注入②（真前缀续传）/ 注入③（SIGKILL 后按真实字节数续完）两条活实例证明。
        assert_eq!(
            decide_offer(false, 0, size - 1, size, 0, false),
            OfferDecision::ResumeFrom(size - 1),
            "小于 size 的磁盘前缀仍是合法续传位置，不许被这条新判据顺手废掉"
        );
        // 真的收完过（台账 done）⇒ `AlreadyHave` 的一票否决不受影响（审计 A6）
        assert_eq!(
            decide_offer(false, 0, size, size, 0, true),
            OfferDecision::AlreadyHave
        );
    }

    /// 造一个"分片已全部收完、只差收尾裁决"的接收器：真的写进一个临时文件，并按写入顺序
    /// 喂增量哈希（与 `write_chunk` 的操作序列一致）。`declared_size` / `expected` 允许与
    /// 实收不一致 —— 那正是要验的两种"假成功"。
    fn receiver_holding(
        tag: &str,
        got: &[u8],
        declared_size: u64,
        expected: &str,
    ) -> crate::state::FileReceiver {
        use std::io::Write;
        let (mut f, tmp) = temp_part(tag);
        f.write_all(got).unwrap();
        use sha2::Digest as _;
        let mut h = sha2::Sha256::new();
        h.update(got);
        let final_path = tmp.with_extension("done");
        let _ = std::fs::remove_file(&final_path);
        crate::state::FileReceiver {
            file: f,
            name: format!("{tag}.bin"),
            size: declared_size,
            received: got.len() as u64,
            next_seq: 0,
            attempt: 0,
            stale_dropped: 0,
            tmp_path: tmp,
            final_path,
            peer_id: "dev-a".into(),
            last_report_ms: 0,
            fed_at_ms: 0,
            file_key: [7u8; 32],
            expected_sha256: expected.to_string(),
            hasher: h,
        }
    }

    /// 与生产 `db::init` 同一对调用（`db.rs:705-707`）⇒ 两张表都在，测试不自建第二份建表口径。
    fn db_with_both_schemas() -> crate::db_hold::DbLock<rusqlite::Connection> {
        let db = crate::db_hold::DbLock::new(rusqlite::Connection::open_in_memory().unwrap());
        let dbc = db.lock().unwrap();
        dbc.execute_batch(crate::db::SCHEMA).unwrap();
        crate::content::store::ensure_schema(&dbc).unwrap();
        drop(dbc);
        db
    }

    /// Offer 到达时生产登记的那一行 Active（`transport/handle_file.rs` 的接收臂同形状）。
    /// 只造"开始收"的状态，**不**碰完成态 —— 完成态必须由被测的生产码自己写出来。
    fn seed_active_content(
        db: &crate::db_hold::DbLock<rusqlite::Connection>,
        cid: &str,
        tid: &str,
        size: u64,
    ) {
        let now = crate::db::now_ms();
        let dbc = db.lock().unwrap();
        crate::content::store::upsert(
            &dbc,
            &crate::content::model::TransferRecord {
                cid: cid.to_string(),
                transfer_id: Some(tid.to_string()),
                peer_id: "dev-a".into(),
                group_id: None,
                name: format!("{tid}.bin"),
                size,
                direction: crate::content::model::Direction::Receive,
                status: crate::content::model::TransferStatus::Active,
                received: 0,
                attempts: 0,
                next_attempt_at: 0,
                last_error: None,
                path: None,
                created_at: now,
                updated_at: now,
            },
        )
        .unwrap();
    }

    use crate::crypto::sha256_hex as sha_hex;

    /// **B1**：单聊**收完**一个文件之后，内容台账必须跟着收口成 `complete` + 真实 `path`。
    ///
    /// 为什么必须有（2026-10-13 真机第 7 条的永动重试）：完成判定今天住在两张表里，而单聊收尾
    /// 只写 `file_transfers`（`upsert_transfer(…, "done", path, 1.0)`），**没有任何一处**写
    /// `content_transfers`。`TransferStatus::Complete` 的构造点全仓只有 `content::store::record_local`
    /// 一个，而它 5 个调用点都在群文件 / 群公告 / 待办 / 中继 ⇒ 单聊那一行永远停在
    /// `active`（后被 `record_failure` 判成 `incomplete`），而拉取队列正是按
    /// `status IN ('queued','active','incomplete')` 决定要不要再投 ⇒ 每次建链整批重投。
    ///
    /// 这条驱动的是**生产收尾函数** `finish_receiver_into`（#25 把它拆成只要
    /// 那把 db 锁、不要 `AppState`，就是为了这一格能被单测跑；夹具因此也用 `DbLock`，
    /// 那五处取锁才和生产一样计入持锁观测），不是测试里重写一遍操作序列。
    #[test]
    fn one_to_one_receive_finalize_completes_the_content_ledger() {
        use super::finish_receiver_into;
        use crate::content::model::{Direction, TransferStatus};
        let bytes: Vec<u8> = vec![0xC3u8; 5000];
        let cid = sha_hex(&bytes);
        let db = db_with_both_schemas();
        seed_active_content(&db, &cid, "xfer-b1", bytes.len() as u64);

        let r = receiver_holding("b1-ok", &bytes, bytes.len() as u64, &cid);
        let (name, size, final_path, peer) =
            finish_receiver_into(&db, throwaway_logger(), "self-dev", "xfer-b1", r)
                .expect("字节齐、SHA 对、rename 成 ⇒ 生产收尾必须成功");
        assert_eq!(
            (name.as_str(), size, peer.as_str()),
            ("b1-ok.bin", 5000, "dev-a")
        );

        // ① 完成的前提是实物：成品真在盘上、字节与源逐字节相同、摘要就是那个 cid
        let on_disk = std::fs::read(&final_path).expect("rename 之后成品必须存在");
        assert_eq!(on_disk, bytes, "落盘字节与源不等");
        assert_eq!(sha_hex(&on_disk), cid);

        // ② 内容台账那一行必须跟着收口（今天的实现 ⇒ 这一条必红）
        let dbc = db.lock().unwrap();
        let rec = crate::content::store::get(&dbc, &cid, "dev-a", Direction::Receive)
            .unwrap()
            .expect("那一行必须还在（不许靠删行来「停止重试」）");
        assert_eq!(
            rec.status,
            TransferStatus::Complete,
            "单聊收尾必须把内容台账收成 Complete，否则 `list_resumable_for_peer` 会永远再投它"
        );
        assert_eq!(
            rec.received, size,
            "收口时 received 要等于 size（断点续传的起点就是它）"
        );
        assert_eq!(
            rec.path.as_deref(),
            Some(final_path.to_string_lossy().as_ref()),
            "path 要指向刚落地的那份成品 —— `find_source` 就是按 path 非空决定能不能替别人服务"
        );

        // ③ 收口之后不再进重试队列（"重复投递"停下来的那一步）
        let resumable = crate::content::store::list_resumable_for_peer(&dbc, "dev-a").unwrap();
        assert!(
            resumable.iter().all(|x| x.cid != cid),
            "已完整持有的内容不许再被拉取队列捞起，实得 {resumable:?}"
        );
    }

    /// **B1 的反面**：SHA 不符时**绝不允许**把内容台账收成 complete。
    ///
    /// 这条今天就会通过（今天根本没有完成写入，也就无从过度标记），它钉的是**修完之后**的边界：
    /// 完成只能由"实物 + 逐字节校验 + 真 rename"三件一起成立来触发；而失败那支必须仍然
    /// 留在可恢复队列里（不许把"这次没成"写成"永远不要了"，那是 `db/file_transfer.rs` 里
    /// 判死过的那类"一判死就停在失败"）。
    #[test]
    fn sha_mismatch_does_not_complete_the_content_ledger() {
        use super::finish_receiver_into;
        use crate::content::model::{Direction, TransferStatus};
        let bytes: Vec<u8> = vec![0x5Au8; 4096];
        let cid = sha_hex(&bytes);
        let db = db_with_both_schemas();
        seed_active_content(&db, &cid, "xfer-b1-bad", bytes.len() as u64);

        // 发送方声明的摘要与真实内容不符 ⇒ fail-closed
        let r = receiver_holding("b1-bad", &bytes, bytes.len() as u64, &"f".repeat(64));
        let err = finish_receiver_into(&db, throwaway_logger(), "self-dev", "xfer-b1-bad", r)
            .expect_err("SHA 不符必须判失败，不许落盘");
        assert_eq!(
            err,
            crate::error_codes::FILE_INTEGRITY_FAILED,
            "实得：{err}"
        );

        let dbc = db.lock().unwrap();
        let rec = crate::content::store::get(&dbc, &cid, "dev-a", Direction::Receive)
            .unwrap()
            .expect("行必须还在");
        assert_ne!(
            rec.status,
            TransferStatus::Complete,
            "校验不过的那条不许收成 Complete（否则半截文件会被 `find_source` 当完整种子发给别人）"
        );
        assert!(rec.path.is_none(), "没有成品就不许留下 path");

        let resumable = crate::content::store::list_resumable_for_peer(&dbc, "dev-a").unwrap();
        assert!(
            resumable.iter().any(|x| x.cid == cid),
            "这次失败要还能被重试捞起，实得 {resumable:?}"
        );
    }

    /// **B1 的第三支：内容台账自己写不进去**（这里用"只建了 `SCHEMA`、没跑
    /// `content::store::ensure_schema`"来真实触发一次写失败 —— 走的就是生产那条错误路径，
    /// 不是 mock 一个返回值）。
    ///
    /// 要钉住的是两侧：① 事务回滚 ⇒ **绝不出现假 Complete**（宁可下次重投，不能把没有台账的
    /// 内容当完整种子发出去）；② 退回今天的形状 ⇒ `file_transfers` 仍写 done、
    /// `finish_receiver_into` 仍返回 Ok（文件确实在盘上，UI 那句"已收到"是真的），
    /// 于是这一格**不会**因为台账写坏而把一次成功接收判成失败。
    #[test]
    fn content_ledger_write_failure_leaves_no_false_complete() {
        use super::finish_receiver_into;
        let bytes: Vec<u8> = vec![0x77u8; 3072];
        let cid = sha_hex(&bytes);
        // 只建 SCHEMA ⇒ `content_transfers` 这张表不存在 ⇒ record_local 必然失败
        let db = crate::db_hold::DbLock::new(rusqlite::Connection::open_in_memory().unwrap());
        db.lock().unwrap().execute_batch(crate::db::SCHEMA).unwrap();

        let r = receiver_holding("b1-dberr", &bytes, bytes.len() as u64, &cid);
        let out = finish_receiver_into(&db, throwaway_logger(), "self-dev", "xfer-b1-dberr", r);
        assert!(
            out.is_ok(),
            "台账写不进去不该把一次真实成功的接收判成失败，实得 {out:?}"
        );
        let final_path = out.as_ref().unwrap().2.clone();
        assert_eq!(
            std::fs::read(&final_path).unwrap(),
            bytes,
            "成品必须真在盘上"
        );

        let dbc = db.lock().unwrap();
        let st: String = dbc
            .query_row(
                "SELECT status FROM file_transfers WHERE id = ?1",
                rusqlite::params!["xfer-b1-dberr"],
                |r| r.get(0),
            )
            .expect("file_transfers 那一行要按今天的语义留下 done");
        assert_eq!(st, "done");
        // 没有这张表 ⇒ 结构上不可能有假 Complete；这里显式把"没有完成态"读出来，
        // 以免将来有人把兜底改成"吞掉错误继续往下走"而没人发现。
        let tables: Vec<String> = dbc
            .prepare(
                "SELECT name FROM sqlite_master WHERE type='table' AND name='content_transfers'",
            )
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert!(
            tables.is_empty(),
            "本用例的前提是内容台账不可写；若它存在了，这条判据就是在判一个不存在的失败"
        );
        // 有表时的那一半由另外两条用例钉：`one_to_one_receive_finalize_completes_…`（真完成才写
        // Complete）与 `sha_mismatch_does_not_complete_…`（校验失败绝不写 Complete）。
    }

    /// §七「两个 offer 都在任一次 rename 之前到达」＝ 两份**不同内容**的同名文件同时在途。
    ///
    /// 机制（不是猜测，逐处可查）：单聊的 `final_path` 在 `begin` 就用 `unique_path` 定死
    /// （`make_receiver` 里那行注释自己写着"两张同名图同时在途时 begin 一刻磁盘上还没有同名文件"），
    /// 而那一刻谁都没落地 ⇒ 两份拿到**同一个** `final_path` ⇒ 收尾那次 `rename` 在 POSIX 上
    /// **直接覆盖前一份** ⇒ 两行台账都是 `done`、两个气泡都在，其中一份字节已经不在了。
    /// 群聊收尾（`transport.rs`）已有"落盘前再确认名字、被占走就换名"的兜底，其注释断言
    /// "单聊本来就是在写盘时才定名 ⇒ 没有这个竞态" —— 这句与 `make_receiver` 不符 ⇒ 钉这条。
    /// 用户已拍板：改名让两份共存（不拒第二份）。
    #[test]
    fn two_same_named_transfers_do_not_overwrite_each_other() {
        use super::finish_receiver_into;
        let sha = |b: &[u8]| crate::crypto::sha256_hex(b);
        let first: Vec<u8> = vec![0xA1u8; 4096];
        let second: Vec<u8> = vec![0xB2u8; 4096];
        let db = crate::db_hold::DbLock::new(rusqlite::Connection::open_in_memory().unwrap());
        db.lock().unwrap().execute_batch(crate::db::SCHEMA).unwrap();
        let path_of = |id: &str| -> Option<String> {
            db.lock()
                .unwrap()
                .query_row(
                    "SELECT status, path FROM file_transfers WHERE id = ?1",
                    rusqlite::params![id],
                    |r| {
                        let st: String = r.get(0)?;
                        assert_eq!(st, "done", "{id} 的终态必须是 done，实得 {st}");
                        r.get::<_, Option<String>>(1)
                    },
                )
                .unwrap_or_else(|e| panic!("{id} 必须留下一行终态，实得 {e}"))
        };

        let a = receiver_holding("same-name-a", &first, first.len() as u64, &sha(&first));
        let mut b = receiver_holding("same-name-b", &second, second.len() as u64, &sha(&second));
        // 忠实复刻 begin 的结果：两次 unique_path 给出同一个名字（谁都没落地 ⇒ 都以为名字是空的）。
        // 只改夹具读的输入，不改断言。
        b.final_path = a.final_path.clone();
        b.name = a.name.clone();

        assert!(
            finish_receiver_into(&db, throwaway_logger(), "self-dev", "xfer-a", a).is_ok(),
            "第一份收尾应当成功"
        );
        assert!(
            finish_receiver_into(&db, throwaway_logger(), "self-dev", "xfer-b", b).is_ok(),
            "第二份也该收下（拍板＝改名共存，不是拒收）"
        );

        let pa = path_of("xfer-a").expect("xfer-a 要留下真实路径");
        let pb = path_of("xfer-b").expect("xfer-b 要留下真实路径");
        assert_ne!(
            pa, pb,
            "两份同名文件落在同一个路径 ⇒ 其中一份必然不存在（气泡指着空路径）"
        );
        assert_eq!(
            std::fs::read(&pa).ok().as_deref(),
            Some(first.as_slice()),
            "先到的那份必须还在、内容还是它自己的字节（被后到的覆盖＝静默丢用户文件）"
        );
        assert_eq!(
            std::fs::read(&pb).ok().as_deref(),
            Some(second.as_slice()),
            "后到的那份也必须自己完整地落在另一个名字下"
        );
        let _ = std::fs::remove_file(&pa);
        let _ = std::fs::remove_file(&pb);
    }

    /// 「界面上那句『已收到』到底是不是真话」—— 直接驱动生产收尾 `finish_receiver_into`（#25）。
    ///
    /// 为什么值得单独一条：这条链上真机事故的共同形状就是"显示成功而文件其实不在"
    /// （R4 的假成功 Ack、A6 的捷径不落终态）。而在此之前的接收端测试全是**影子副本**
    /// （`receive_one_chunk` / `receive_group_chunk` 各自重写一遍操作序列 —— 生产码被改坏
    /// 它们照样绿）。`finish_receiver_into` 不要 `AppState`，所以这是第一次能拿真码验。
    #[test]
    fn receive_is_done_only_when_size_and_sha_both_prove_it() {
        use super::finish_receiver_into;
        let payload: Vec<u8> = (0..300u32).map(|i| (i % 251) as u8).collect();
        let real_sha = crate::crypto::sha256_hex(&payload);
        let db = crate::db_hold::DbLock::new(rusqlite::Connection::open_in_memory().unwrap());
        db.lock().unwrap().execute_batch(crate::db::SCHEMA).unwrap();
        let row = |id: &str| -> (String, Option<String>) {
            db.lock()
                .unwrap()
                .query_row(
                    "SELECT status, path FROM file_transfers WHERE id = ?1",
                    rusqlite::params![id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
                )
                .unwrap_or_else(|e| panic!("{id} 必须留下一行终态，实得 {e}"))
        };

        // ① 绿路：字节齐 + 哈希对 ⇒ 改名落盘、行是 done 且带真实路径
        let ok = receiver_holding("rcv-ok", &payload, payload.len() as u64, &real_sha);
        let (tmp, final_path) = (ok.tmp_path.clone(), ok.final_path.clone());
        assert!(finish_receiver_into(&db, throwaway_logger(), "self-dev", "t-ok", ok).is_ok());
        assert!(!tmp.exists(), "临时文件必须被改名带走（留下就是双份）");
        assert_eq!(
            std::fs::read(&final_path).unwrap(),
            payload,
            "落盘内容必须就是收到的那些字节"
        );
        assert_eq!(
            row("t-ok"),
            (
                "done".to_string(),
                Some(final_path.to_string_lossy().to_string())
            ),
            "done 必须同时留下可打开的路径，否则前端只会显示一个不存在的气泡"
        );

        // ② 少收一片（size 与实收不符）⇒ 不得算成功，且不得把半截文件改名"冒充成品"
        let short = receiver_holding(
            "rcv-short",
            &payload[..payload.len() - 1],
            payload.len() as u64,
            &real_sha,
        );
        let (tmp, final_path) = (short.tmp_path.clone(), short.final_path.clone());
        assert_eq!(
            finish_receiver_into(&db, throwaway_logger(), "self-dev", "t-short", short).err(),
            Some(crate::error_codes::FILE_RECEIVE_INCOMPLETE.to_string())
        );
        assert!(
            !tmp.exists(),
            "半截临时文件必须删掉（它不在任何索引里，留着就是垃圾）"
        );
        assert!(!final_path.exists(), "没收完绝不许出现成品文件");
        assert_eq!(row("t-short"), ("failed".to_string(), None));

        // ③ 分片被改过：长度对、内容错 ⇒ 只有 SHA 抓得住（这就是"分片损坏"的应用层形状）
        let mut corrupted = payload.clone();
        corrupted[7] ^= 0xff;
        let bad = receiver_holding("rcv-bad", &corrupted, payload.len() as u64, &real_sha);
        let (tmp, final_path) = (bad.tmp_path.clone(), bad.final_path.clone());
        assert_eq!(
            finish_receiver_into(&db, throwaway_logger(), "self-dev", "t-bad", bad).err(),
            Some(crate::error_codes::FILE_INTEGRITY_FAILED.to_string())
        );
        assert!(
            !tmp.exists() && !final_path.exists(),
            "哈希不过同样不许落盘"
        );
        assert_eq!(row("t-bad"), ("failed".to_string(), None));

        // ④ 发送方没声明哈希（空期望）⇒ **fail-closed**：没有期望值不等于通过
        let nodecl = receiver_holding("rcv-nodecl", &payload, payload.len() as u64, "");
        assert_eq!(
            finish_receiver_into(&db, throwaway_logger(), "self-dev", "t-nodecl", nodecl).err(),
            Some(crate::error_codes::FILE_INTEGRITY_FAILED.to_string()),
            "空 expected_sha256 必须判失败 —— 否则一条不带哈希的 FileDone 就能宣布成功"
        );
        assert_eq!(row("t-nodecl"), ("failed".to_string(), None));

        // ⑤ 大小写不同的 hex 仍是同一个哈希（对端实现差异不得变成"传不过去"）
        let upper = receiver_holding(
            "rcv-upper",
            &payload,
            payload.len() as u64,
            &real_sha.to_uppercase(),
        );
        assert!(
            finish_receiver_into(&db, throwaway_logger(), "self-dev", "t-upper", upper).is_ok()
        );
        assert_eq!(row("t-upper").0, "done");
    }

    /// 「目标目录变化」（§七 列的那一格）在生产收尾路径上的覆盖。
    ///
    /// 为什么这条不是 ①–⑤ 的重复：那五条没有一条走进 rename 出口（全部在 size / SHA 两处
    /// 就被判掉了），而唯一碰过 rename 失败的历史用例走的是 `finalize_group_receive` ——
    /// 群侧另一份实现，生产单聊收尾改坏它照样绿。
    ///
    /// 真实形状：接收中途用户把下载目录删掉/移走。`FileReceiver.file` 是**已打开的句柄**，
    /// POSIX 下目录被 unlink 后写入与 fsync 照旧成功（inode 还在），于是整条收尾只剩最后
    /// 一次 rename 能发现"成品无处安放"。这条就是把 §三「rename 才算完成」钉在文件系统
    /// 故障边界上：字节齐 + 哈希对都**不许**顶替它。
    #[test]
    fn rotted_receive_directory_finishes_failed_never_done() {
        use super::finish_receiver_into;
        use sha2::Digest as _;
        use std::io::Write as _;

        let payload: Vec<u8> = (0..257u32).map(|i| (i % 251) as u8).collect();
        let real_sha = crate::crypto::sha256_hex(&payload);

        // 不复用 temp_part：它把 .part 直接放在 temp_dir() 根上，要模拟"整个下载目录消失"
        // 就得连别人的临时文件一起删 —— 不碰。
        let root = std::env::temp_dir().join(format!("gosslan-test-rot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dl = root.join("Downloads");
        std::fs::create_dir_all(&dl).unwrap();

        let db = crate::db_hold::DbLock::new(rusqlite::Connection::open_in_memory().unwrap());
        db.lock().unwrap().execute_batch(crate::db::SCHEMA).unwrap();
        let row = |id: &str| -> (String, Option<String>) {
            db.lock()
                .unwrap()
                .query_row(
                    "SELECT status, path FROM file_transfers WHERE id = ?1",
                    rusqlite::params![id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
                )
                .unwrap_or_else(|e| panic!("{id} 必须留下一行终态，实得 {e}"))
        };

        let tmp = dl.join("t-rot.part");
        let final_path = dl.join("photo.jpg");
        let mut f = std::fs::File::create(&tmp).unwrap();
        f.write_all(&payload).unwrap();
        let mut hasher = sha2::Sha256::new();
        hasher.update(&payload);
        let r = crate::state::FileReceiver {
            file: f,
            name: "photo.jpg".into(),
            size: payload.len() as u64,
            received: payload.len() as u64,
            next_seq: 0,
            attempt: 0,
            stale_dropped: 0,
            tmp_path: tmp,
            final_path: final_path.clone(),
            peer_id: "dev-a".into(),
            last_report_ms: 0,
            fed_at_ms: 0,
            file_key: [7u8; 32],
            expected_sha256: real_sha,
            hasher,
        };

        std::fs::remove_dir_all(&root).unwrap();

        let err = finish_receiver_into(&db, throwaway_logger(), "self-dev", "t-rot", r).err();
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            err.is_some(),
            "目录已消失 ⇒ 收尾必须失败（实得 Ok 意味着报成功而磁盘上根本没有成品）"
        );
        assert_eq!(
            row("t-rot"),
            ("failed".to_string(), None),
            "只能记 failed 且不带路径 —— 带路径的 done 会让前端渲染一个点开就是「文件不存在」的气泡"
        );
        assert!(
            !final_path.exists(),
            "放不下的东西不能被凭空造出来：不许出现成品文件"
        );
    }

    /// 零字节文件走**单聊**收尾（§七里最后那半格）：群路径早就有 `group_done_empty_file_creates_zero_byte_file`，
    /// 1:1 的 `finish_receiver_into` 却没有 —— 而 `size = 0` 恰好让两处判据都落到特殊分支上
    /// （`decide_offer` 的磁盘前缀钳制带着 `size > 0` 条件、`chunk_exceeds_declared` 在 0 上恒拒），
    /// 所以"空文件也必须能正常完成、且成品就是 0 字节"这条只能在这里钉住。
    #[test]
    fn empty_file_finishes_done_on_the_one_to_one_path_too() {
        use super::finish_receiver_into;
        let empty_sha = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let recv = receiver_holding("rcv-empty", b"", 0, empty_sha);
        let (tmp, final_path) = (recv.tmp_path.clone(), recv.final_path.clone());
        let db = crate::db_hold::DbLock::new(rusqlite::Connection::open_in_memory().unwrap());
        db.lock().unwrap().execute_batch(crate::db::SCHEMA).unwrap();

        finish_receiver_into(&db, throwaway_logger(), "self-dev", "t-empty", recv)
            .expect("0 字节的空文件必须能正常完成，不许因 size=0 被判成「没收完」");
        assert_eq!(
            std::fs::metadata(&final_path).unwrap().len(),
            0,
            "成品必须是真实存在的 0 字节文件（用户点开应当看到空文件，而不是「文件不存在」）"
        );
        assert!(!tmp.exists(), "收尾之后不许留下 .part");
        let row: (String, Option<String>) = db
            .lock()
            .unwrap()
            .query_row(
                "SELECT status, path FROM file_transfers WHERE id = ?1",
                rusqlite::params!["t-empty"],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
            )
            .unwrap();
        assert_eq!(row.0, "done", "空文件的终态只能是 done");
        assert_eq!(
            row.1.as_deref(),
            Some(final_path.to_string_lossy().as_ref()),
            "done 必须带着能打开的路径，否则前端显示一个不存在的气泡"
        );
        let _ = std::fs::remove_file(&final_path);

        // ★ 反面（这条才让上面的用例真的能咬人）：`size = 0` **不是免检通行证**。
        // 最像"合理优化"的回归就是把空文件写成"0 字节哪来的哈希可比，跳过校验"，
        // 那等于让对端用一个空 payload 顶掉任何声明为空的文件。所以空文件也必须真比对。
        let bad = receiver_holding("rcv-empty-bad", b"", 0, "不是真的哈希");
        let bad_final = bad.final_path.clone();
        assert!(
            finish_receiver_into(&db, throwaway_logger(), "self-dev", "t-empty-bad", bad).is_err(),
            "空文件摘要不符 ⇒ 必须失败，不许因 size=0 免检"
        );
        assert!(!bad_final.exists(), "摘要不符的空文件不许被改名成交付成品");
        let bad_status: String = db
            .lock()
            .unwrap()
            .query_row(
                "SELECT status FROM file_transfers WHERE id = ?1",
                rusqlite::params!["t-empty-bad"],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bad_status, "failed", "failed 只能由这里裁决一次");
    }

    // ---------------- 「错误 size」：分片长度越过声明长度（§七那一格） ----------------

    /// 接收端对"声明的 size"的裁决必须是**边界正确**的，两个方向都不能错：
    /// - 把它写成 `>=` ⇒ **每一单**都在最后一片上失败（`stream_file` 的最后一片通常正好补到 size）；
    /// - 写成 `>` 的反面（不设上限）⇒ 对端可以多灌任意字节，而 `.part` 会越写越大，
    ///   最后 `finish_receiver_into` 才因"字节数与声明不符"判死 —— 用户看到的是"传到 100% 然后失败"，
    ///   而且这段时间里磁盘被写掉了超出声明的量。
    #[test]
    fn chunk_length_may_fill_declared_size_but_must_not_exceed_it() {
        use super::chunk_exceeds_declared;

        // ① 恰好填满 ⇒ 允许（这条是防"过度加固"的那一半）
        assert!(
            !chunk_exceeds_declared(1024, 1000, 24),
            "最后一片正好补到 size 必须放行"
        );
        assert!(
            !chunk_exceeds_declared(1024, 0, 1024),
            "单片就是整份（小文件只有一片）必须放行"
        );
        // ② 超一个字节 ⇒ 拒
        assert!(
            chunk_exceeds_declared(1024, 1000, 25),
            "多一个字节就是越界，不能等到收尾才发现"
        );
        // ③ 已经收满还来一片 ⇒ 拒（`saturating_sub` 在这里是承重的：不许下溢成 u64 的天文数字）
        assert!(
            chunk_exceeds_declared(1024, 1024, 1),
            "收完之后任何一片都是多余的，不许因减法下溢被判成合法"
        );
        // ④ 声明 0 字节的空文件 ⇒ 任何内容都算越界（空文件应当只有 Offer + Done，没有分片）
        assert!(chunk_exceeds_declared(0, 0, 1), "size=0 时不许写进任何字节");
    }

    // ---------------- 投递失败之后的重试裁决（#25 第 2 段） ----------------
    //
    // 这一格判据原先inline 在 `flush_pending_files` 的循环里 ⇒ 要吃 `AppState` 才能触发，
    // 而它恰恰是"用户看到永久转圈"还是"看到失败"的唯一分岔口（真机 160MB 那次就是
    // 连续 5 次从头重灌，每次都"可重试"）。所以先把它抽成纯函数再测。

    /// 永久错误必须当场放弃，而且**理由就是原始错误文案** —— 换成一句笼统的"发送失败"
    /// 等于把"文件不存在"这种用户能自己解决的事藏起来。
    #[test]
    fn permanent_send_failure_gives_up_with_the_real_reason() {
        use super::{send_retry_verdict, RetryVerdict, SendFileError};
        let e = SendFileError::permanent("文件不存在或不可读：No such file");
        assert_eq!(
            send_retry_verdict(&e, Some(1)),
            RetryVerdict::GiveUp("文件不存在或不可读：No such file".into()),
            "永久错误不得进入重试队列"
        );
    }

    /// 预算内的可恢复错误 ⇒ 回到 pending 等下一次（链路回来了 / 心跳触发）。
    #[test]
    fn retryable_failure_within_budget_is_rescheduled() {
        use super::{send_retry_verdict, RetryVerdict, SendFileError};
        let e = SendFileError::retryable("未建立连接");
        assert_eq!(
            send_retry_verdict(&e, Some(1)),
            RetryVerdict::Retry { backoff_ms: 5_000 }
        );
        // 边界：预算是 5 次，第 4 次失败之后必须还留着一次机会
        assert_eq!(
            send_retry_verdict(&e, Some(MAX_FILE_OUTBOX_RETRIES - 1)),
            RetryVerdict::Retry { backoff_ms: 5_000 },
            "差一次就放弃 = 少给用户一次机会"
        );
    }

    /// **retryable 也要查预算**（这条是历史缺陷的形状）：只按 `retryable` 分岔的话，
    /// 一个永远跑不完的 160MB 会每 5 秒从头重灌、无限次，界面永远显示"发送中"。
    #[test]
    fn retryable_failure_at_the_budget_limit_gives_up() {
        use super::{send_retry_verdict, RetryVerdict, SendFileError};
        let e = SendFileError::retryable("接收方未确认文件完成");
        assert!(
            matches!(
                send_retry_verdict(&e, Some(MAX_FILE_OUTBOX_RETRIES)),
                RetryVerdict::GiveUp(_)
            ),
            "到预算上限必须停 —— 否则\"可重试\"就是\"永远转圈\""
        );
        // 超上限之后继续加也不能被"再试一次"救回来（比较是 >=，不是 ==）
        assert!(matches!(
            send_retry_verdict(&e, Some(MAX_FILE_OUTBOX_RETRIES + 3)),
            RetryVerdict::GiveUp(_)
        ));
    }

    /// 读不到次数（prepare 失败 / 行已被别的出口删掉）时**不得判死**：
    /// 那是本机自己的一时故障，把它当成"这个文件已经试了 5 次"会直接毁掉一次可恢复的投递。
    #[test]
    fn unknown_attempt_count_is_not_a_death_sentence() {
        use super::{send_retry_verdict, RetryVerdict, SendFileError};
        let e = SendFileError::retryable("链路已关闭");
        assert_eq!(
            send_retry_verdict(&e, None),
            RetryVerdict::Retry { backoff_ms: 5_000 },
            "计数读不到时宁可多试一次"
        );
        // 但永久错误与计数无关，仍然当场放弃
        assert!(matches!(
            send_retry_verdict(&SendFileError::permanent("文件不存在或不可读"), None),
            RetryVerdict::GiveUp(_)
        ));
    }

    /// 用户取消是**第三种**，既不进重试队列也不落 `failed`（INV-P26）。
    ///
    /// 为什么单独立一档而不是复用 `permanent`：`GiveUp` 的落库口径是 `FileJobEnd::GiveUp`
    /// ⇒ 台账写 `failed`、进度打回 0%。取消信号是异步回流的（投递任务在下一个观测点才退出），
    /// 回来时若顺着 `permanent` 那一格走，用户刚按下的"已取消"就被改成"失败"。
    /// 这条同时证明**取消优先于预算**：`cancelled` 也是 `retryable=false`，
    /// 判据若先走 `!retryable` 那一格就会落错状态。
    #[test]
    fn a_user_cancel_never_enters_the_retry_queue_and_is_not_a_failure() {
        use super::{send_retry_verdict, RetryVerdict, SendFileError};
        let e = SendFileError::cancelled("用户取消发送");
        assert_eq!(
            send_retry_verdict(&e, Some(1)),
            RetryVerdict::Cancelled,
            "取消必须判成 Cancelled —— 既不进重试队列，也不许顺着 GiveUp 落 failed"
        );
        // 预算耗尽时也仍然要说"取消"，不能说"重试超限"（那是两件事）
        assert_eq!(
            send_retry_verdict(&e, Some(MAX_FILE_OUTBOX_RETRIES + 5)),
            RetryVerdict::Cancelled,
            "取消不许被重试上限改写成失败"
        );
        // 读不到次数同理
        assert_eq!(send_retry_verdict(&e, None), RetryVerdict::Cancelled);
        // 反向：取消是"不重发"，但不能把普通永久错误也判成取消
        assert_ne!(
            send_retry_verdict(&SendFileError::permanent("文件不存在或不可读"), None),
            RetryVerdict::Cancelled
        );
    }
    // ---------------- 台账终态写入失败的留痕 ----------------

    /// 需要读日志内容的用例各自建一份，避免共用实例被别的用例写脏。
    fn capture_logger(tag: &str) -> crate::logging::Logger {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "gosslan-recv-note-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        crate::logging::Logger::new(dir, "t-note", "[dev:test]".to_string())
    }

    fn file_error_notes(logger: &crate::logging::Logger) -> Vec<String> {
        logger
            .snapshot(None)
            .into_iter()
            .filter(|e| e.target == "file" && e.level == "error")
            .map(|e| e.message)
            .collect()
    }

    /// 注入通道用"表不存在"触发真实的 rusqlite 错误，不 mock 返回值。
    fn db_missing_content_table() -> crate::db_hold::DbLock<rusqlite::Connection> {
        let db = crate::db_hold::DbLock::new(rusqlite::Connection::open_in_memory().unwrap());
        db.lock().unwrap().execute_batch(crate::db::SCHEMA).unwrap();
        db
    }

    fn db_missing_file_transfers() -> crate::db_hold::DbLock<rusqlite::Connection> {
        let db = db_missing_content_table();
        db.lock()
            .unwrap()
            .execute_batch("DROP TABLE file_transfers;")
            .unwrap();
        db
    }

    /// 主写失败、补偿成功：一条痕，带 stage / 传输 id / 错误原因，不带文件名与路径。
    #[test]
    fn ledger_primary_write_failure_emits_one_diagnostic_note() {
        use super::finish_receiver_into;
        let bytes: Vec<u8> = vec![0x31u8; 2048];
        let cid = sha_hex(&bytes);
        let db = db_missing_content_table();
        let logger = capture_logger("primary");

        let r = receiver_holding("note-primary", &bytes, bytes.len() as u64, &cid);
        let out = finish_receiver_into(&db, &logger, "self-dev", "xfer-note-primary", r);
        assert!(
            out.is_ok(),
            "台账写不进去不该把真实成功的接收判成失败，实得 {out:?}"
        );

        let notes = file_error_notes(&logger);
        assert_eq!(notes.len(), 1, "主写失败应恰好一条痕，实得 {notes:?}");
        let note = &notes[0];
        assert!(note.contains("stage=done-tx-repaired"), "实得：{note}");
        assert!(
            note.contains("xfer-note-primary"),
            "痕里要带传输 id：{note}"
        );
        assert!(note.contains("content_transfers"), "错误原因要进来：{note}");
        assert!(!note.contains("note-primary.bin"), "痕里不带文件名：{note}");
        assert!(
            !note.contains("/tmp/") && !note.contains("/var/"),
            "痕里不带落盘路径：{note}"
        );
    }

    /// 主写与补偿都失败：两次错误分开可读，并写出后果（行可能停在 active）。
    #[test]
    fn ledger_primary_and_fallback_both_failing_says_the_row_may_stay_active() {
        use super::finish_receiver_into;
        let bytes: Vec<u8> = vec![0x32u8; 2048];
        let cid = sha_hex(&bytes);
        let db = db_missing_file_transfers();
        let logger = capture_logger("both");

        let r = receiver_holding("note-both", &bytes, bytes.len() as u64, &cid);
        let out = finish_receiver_into(&db, &logger, "self-dev", "xfer-note-both", r);
        assert!(out.is_ok(), "文件已在盘上，收尾返回值不谎报失败：{out:?}");

        let notes = file_error_notes(&logger);
        assert_eq!(notes.len(), 1, "两条路都坏也只合成一句，实得 {notes:?}");
        let note = &notes[0];
        assert!(note.contains("stage=done-tx-and-fallback"), "实得：{note}");
        assert!(
            note.contains("主写=") && note.contains("补偿也失败="),
            "两次错误要各自可读：{note}"
        );
        assert!(note.contains("仍停在 active"), "要写出后果：{note}");
    }

    /// 正常完成路径不留痕。
    #[test]
    fn normal_completion_writes_no_ledger_note() {
        use super::finish_receiver_into;
        let bytes: Vec<u8> = vec![0x33u8; 2048];
        let cid = sha_hex(&bytes);
        let db = db_with_both_schemas();
        let logger = capture_logger("clean");

        let r = receiver_holding("note-ok", &bytes, bytes.len() as u64, &cid);
        finish_receiver_into(&db, &logger, "self-dev", "xfer-note-ok", r)
            .expect("两张表都在，收尾应成功");
        assert!(
            logger.snapshot(None).is_empty(),
            "正常路径不该留痕，实得 {:?}",
            file_error_notes(&logger)
        );
    }

    /// 判死那一支在台账也写不进去时同样留痕。
    #[test]
    fn size_mismatch_with_broken_ledger_still_leaves_its_stage_note() {
        use super::finish_receiver_into;
        let bytes: Vec<u8> = vec![0x34u8; 128];
        let db = db_missing_file_transfers();
        let logger = capture_logger("size");

        // declared 256、实收 128 ⇒ 走"字节数不符"那一支
        let r = receiver_holding("note-size", &bytes, 256, &sha_hex(&bytes));
        let err = finish_receiver_into(&db, &logger, "self-dev", "xfer-note-size", r)
            .expect_err("字节数不符必须判失败");
        assert_eq!(
            err,
            crate::error_codes::FILE_RECEIVE_INCOMPLETE,
            "实得：{err}"
        );
        let notes = file_error_notes(&logger);
        assert_eq!(notes.len(), 1, "实得 {notes:?}");
        assert!(
            notes[0].contains("stage=size-mismatch-failed") && notes[0].contains("xfer-note-size"),
            "实得：{}",
            notes[0]
        );
    }

    /// 收尾那五处取锁必须真的走带计时的锁。2026-10-17 之前这个函数收的是
    /// `&Mutex<Connection>`（`&state.db` 被 Deref 成裸 Mutex），于是"台账停在 active"
    /// 那一段一次读数都没有 —— 而那正是持锁观测要查的第一现场。
    #[test]
    fn receive_finalize_locks_are_counted_by_the_timer() {
        use super::finish_receiver_into;
        let bytes: Vec<u8> = vec![0x35u8; 2048];
        let cid = sha_hex(&bytes);

        // 绿路：只有收尾那一笔终态写 ⇒ 恰好一次取锁
        let db = db_with_both_schemas();
        let logger = capture_logger("count-ok");
        let r = receiver_holding("count-ok", &bytes, bytes.len() as u64, &cid);
        let _ = db.take_summary(); // 夹具建表那几次先读走，下面只判被测那一段
        finish_receiver_into(&db, &logger, "self-dev", "xfer-count-ok", r).expect("收尾应成功");
        let s = db.take_summary();
        assert_eq!(
            s.takes, 1,
            "绿路上收尾恰好取锁一次；计到 0 就是那条路又退回裸 Mutex"
        );
        assert_eq!(s.slow, 0, "内存库里这一次收尾不该被读成慢持锁，实得 {s:?}");

        // 判死那一支：写 failed 那一次同样要有读数
        let db2 = db_missing_file_transfers();
        let logger2 = capture_logger("count-fail");
        let r2 = receiver_holding("count-fail", &bytes, 256, &cid);
        let _ = db2.take_summary();
        assert!(
            finish_receiver_into(&db2, &logger2, "self-dev", "xfer-count-fail", r2).is_err(),
            "声明 256、实收 2048 必须判失败"
        );
        assert_eq!(
            db2.take_summary().takes,
            1,
            "字节数不符那一支也得经带计时的锁取一次"
        );
    }

    /// 发送侧收口那三笔写的注入夹具：从生产 `SCHEMA` 出发，**只准"缺一张表"这一种坏法**
    /// （与接收侧 `db_missing_*` 同一思路 —— 错误必须是真实 rusqlite 错误，不手搓错误变体）。
    fn db_missing_one_table(table: &str) -> crate::db_hold::DbLock<rusqlite::Connection> {
        let db = crate::db_hold::DbLock::new(rusqlite::Connection::open_in_memory().unwrap());
        db.lock().unwrap().execute_batch(crate::db::SCHEMA).unwrap();
        db.lock()
            .unwrap()
            .execute_batch(&format!("DROP TABLE {table};"))
            .unwrap();
        db
    }

    /// 一张"发送中"的现场：`file_transfers` 行 active/0 + 那条 `file-<tid>` 气泡 + 队列行。
    fn seed_send_in_progress(db: &crate::db_hold::DbLock<rusqlite::Connection>, tid: &str) {
        let dbc = db.lock().unwrap();
        crate::db::upsert_transfer(
            &dbc,
            tid,
            "peer-1",
            &format!("{tid}.bin"),
            10,
            "send",
            "active",
            None,
            0.0,
        )
        .unwrap();
        dbc.execute(
            "INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts,seq,status)
             VALUES(?1,?2,'me','peer-1','file','{}',1,1,'sending')",
            rusqlite::params![format!("file-{tid}"), "peer-1"],
        )
        .unwrap();
        crate::db::insert_file_outbox(
            &dbc,
            tid,
            "peer-1",
            None,
            "/tmp/x.bin",
            &format!("{tid}.bin"),
            10,
        )
        .unwrap();
    }

    fn read_send_row(
        db: &crate::db_hold::DbLock<rusqlite::Connection>,
        tid: &str,
    ) -> (String, f64) {
        db.lock()
            .unwrap()
            .query_row(
                "SELECT status, progress FROM file_transfers WHERE id = ?1",
                rusqlite::params![tid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)),
            )
            .unwrap()
    }

    /// ① 正常收口：三笔写都落地，且**一条痕都不留**（绿路径不产噪声，与接收侧同口径）。
    #[test]
    fn send_finalize_closes_the_send_ledger() {
        use super::{drop_sent_outbox_row, send_finalize_rows};
        let db = crate::db_hold::DbLock::new(rusqlite::Connection::open_in_memory().unwrap());
        db.lock().unwrap().execute_batch(crate::db::SCHEMA).unwrap();
        seed_send_in_progress(&db, "s1");
        let _ = db.take_summary();

        let notes = send_finalize_rows(&db, "s1", "peer-1", "s1.bin", 10, "file-s1");
        assert!(notes.is_empty(), "两张表都在 ⇒ 不该有痕，实得 {notes:?}");
        assert_eq!(
            db.take_summary().takes,
            1,
            "收尾那两笔写共用一次取锁，且必须经带计时的锁"
        );
        assert_eq!(
            read_send_row(&db, "s1"),
            ("done".to_string(), 1.0),
            "对方已确认收下 ⇒ 终态必须是 done/1"
        );
        let msg: String = db
            .lock()
            .unwrap()
            .query_row(
                "SELECT status FROM messages WHERE msg_id='file-s1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(msg, "delivered");

        assert_eq!(drop_sent_outbox_row(&db, "s1"), None, "队列行删除不该留痕");
        let left: i64 = db
            .lock()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM file_outbox WHERE transfer_id='s1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0, "投递成功后队列行必须被收掉");
        // 删队列行那一次同样要经带计时的锁（前面那些读各算各的，这里单独量）
        let _ = db.take_summary();
        assert_eq!(drop_sent_outbox_row(&db, "s1"), None);
        assert_eq!(
            db.take_summary().takes,
            1,
            "队列行收尾也走这把锁；计到 0 就是那条路又是裸 Mutex"
        );
    }

    /// ② 传输终态写坏了：不许再是"静默"。一条痕、stage 认得出来、正文不含文件名与路径。
    #[test]
    fn send_transfer_terminal_failure_is_not_silent() {
        use super::send_finalize_rows;
        let db = db_missing_one_table("file_transfers");
        let notes = send_finalize_rows(&db, "s2", "peer-1", "s2.bin", 10, "file-s2");
        assert_eq!(notes.len(), 1, "只该有传输那一笔的痕，实得 {notes:?}");
        assert!(
            notes[0].contains("stage=send-transfer-done id=s2"),
            "实得：{}",
            notes[0]
        );
        assert!(
            !notes[0].contains("send-message-delivered"),
            "两个 stage 混了：{}",
            notes[0]
        );
        assert!(
            !notes[0].contains("s2.bin"),
            "文件名不许进日志：{}",
            notes[0]
        );
    }

    /// ③ 消息记录那一笔单独失败：stage 必须是它自己，且不许冒充传输那一笔。
    #[test]
    fn send_message_status_failure_has_its_own_stage() {
        use super::send_finalize_rows;
        let db = db_missing_one_table("messages");
        let notes = send_finalize_rows(&db, "s3", "peer-1", "s3.bin", 10, "file-s3");
        assert_eq!(
            notes.len(),
            1,
            "传输那一笔成了 ⇒ 只该有消息的痕，实得 {notes:?}"
        );
        assert!(
            notes[0].contains("stage=send-message-delivered id=s3"),
            "实得：{}",
            notes[0]
        );
        assert!(
            !notes[0].contains("send-transfer-done"),
            "两个 stage 混了：{}",
            notes[0]
        );
    }

    /// ④ 队列行删不掉：单独一个 stage。留着它 = 同一单会被清扫器再投一次。
    #[test]
    fn send_outbox_drop_failure_has_its_own_stage() {
        use super::drop_sent_outbox_row;
        let db = db_missing_one_table("file_outbox");
        let note = drop_sent_outbox_row(&db, "s4").expect("表被删掉了 ⇒ 必须有痕");
        assert!(
            note.contains("stage=send-outbox-dropped id=s4"),
            "实得：{note}"
        );
    }

    /// ⑤ 终态降级保护在这条路上照样有效：重复收尾不产痕，之后的 active 也压不回 done。
    #[test]
    fn send_finalize_is_idempotent_and_done_is_never_downgraded() {
        use super::send_finalize_rows;
        let db = crate::db_hold::DbLock::new(rusqlite::Connection::open_in_memory().unwrap());
        db.lock().unwrap().execute_batch(crate::db::SCHEMA).unwrap();
        seed_send_in_progress(&db, "s5");
        assert!(send_finalize_rows(&db, "s5", "peer-1", "s5.bin", 10, "file-s5").is_empty());
        assert!(
            send_finalize_rows(&db, "s5", "peer-1", "s5.bin", 10, "file-s5").is_empty(),
            "第二次收尾不该报错，也不该留痕"
        );
        assert_eq!(read_send_row(&db, "s5"), ("done".to_string(), 1.0));
        let dbc = db.lock().unwrap();
        crate::db::upsert_transfer(
            &dbc, "s5", "peer-1", "s5.bin", 10, "send", "active", None, 0.0,
        )
        .unwrap();
        drop(dbc);
        assert_eq!(
            read_send_row(&db, "s5"),
            ("done".to_string(), 1.0),
            "INV-P26：done 不许被晚到的进度写回 active"
        );
    }

    /// 接线判据：三个 stage 各有调用点、那三处 `.ok()` 不许长回来。
    /// 上面五条都直接驱动生产函数，但**调用点被摘掉时它们照样绿** ⇒ 这一条补那一格。
    #[test]
    fn the_three_send_side_swallow_points_are_closed() {
        let send = include_str!("file/send.rs");
        for (name, value) in [
            ("LEDGER_STAGE_SEND_TRANSFER_DONE", "send-transfer-done"),
            (
                "LEDGER_STAGE_SEND_MESSAGE_DELIVERED",
                "send-message-delivered",
            ),
            ("LEDGER_STAGE_SEND_OUTBOX_DROP", "send-outbox-dropped"),
        ] {
            assert!(
                send.contains(&format!("\"{value}\"")),
                "{name} 的取值字面量不在源码里"
            );
            assert!(
                send.match_indices(name).count() >= 2,
                "{name} 只有定义、没有调用点"
            );
        }
        let at = send
            .find("fn finalize_send_accepted(")
            .expect("找不到 finalize_send_accepted ⇒ 这条判据失去落点");
        // `\n}\n`（第 0 列）只在函数结尾出现：块内缩进的 `}` 不算 ⇒ 切出来的就是这个函数的体
        let end = send[at..]
            .find("\n}\n")
            .map(|e| at + e + 3)
            .unwrap_or(send.len());
        let body = &send[at..end];
        assert!(
            body.contains("send_finalize_rows("),
            "收尾函数不再走那两笔带的留痕 ⇒ 又回到 .ok() 吞错"
        );
        assert!(
            body.contains("drop_sent_outbox_row("),
            "成功收尾必须同时清掉 file_outbox 行：AlreadyHave/重启续传/内容拉取等路径\
             都可能绕过 flush_pending_files 的 Ok 分支；行还在 = 清扫器会再投一次"
        );
        assert_eq!(
            body.matches(".ok();").count(),
            0,
            "收尾函数里还剩 `.ok()` —— 库写失败又会变静默"
        );
        let files = include_str!("../commands/files.rs");
        assert_eq!(
            files.matches("delete_file_outbox(&dbc").count(),
            0,
            "删队列行那一处又回到锁内 `.ok()`"
        );
        assert_eq!(
            files.matches("drop_sent_outbox_row(").count(),
            1,
            "队列行收尾的调用点只许一处，且必须走带留痕的那个"
        );
        // 两个调用点都得走这一份收尾：少一个就是"AlreadyHave 那一路又静默停在 active"
        assert!(
            send.matches("finalize_send_accepted(").count() >= 3,
            "收尾函数只剩一个调用点 ⇒ AlreadyHave 快路或成功回执那一路被摘掉了"
        );
        let have = send
            .find("接收端已完整收下该文件，直接完成")
            .expect("AlreadyHave 那条留痕不在了 ⇒ 这条判据失去落点");
        // 按**字符**数取窗口，不用固定字节偏移：锚点附近有中文注释，字节切片会踩中
        // 多字节字符中间（end byte index is not a char boundary）让判据假红。
        let tail = &send[have..];
        let window = tail
            .char_indices()
            .nth(600)
            .map(|(i, _)| i)
            .unwrap_or(tail.len());
        assert!(
            tail[..window].contains("finalize_send_accepted("),
            "AlreadyHave 快路没有接上这份收尾"
        );
    }

    /// 回执出口的留痕形状（生产函数 `ack_send_failure_note` 本身）：分支 stage、`transfer_id`
    /// 和 `try_send` 的**错误类别**要同时在场 —— 现场要分的正是"未建立连接"还是"队列已满"。
    /// 五个 stage 取值互不相同，不许两条分支冒充同一格。
    #[test]
    fn ack_send_note_carries_the_branch_stage_and_error_category() {
        let note = super::ack_send_failure_note(super::ACK_STAGE_COMPLETED, "t-1", "  未建立连接 ");
        assert!(
            note.contains("stage=ack-completed id=t-1: 未建立连接"),
            "实得：{note}"
        );

        let all = [
            (super::ACK_STAGE_CHUNK_ABORTED, "ack-chunk-aborted"),
            (super::ACK_STAGE_FINISH_FAILED, "ack-finish-failed"),
            (super::ACK_STAGE_DUP_DONE, "ack-duplicate-done"),
            (super::ACK_STAGE_NO_RECEIVER, "ack-no-receiver"),
            (super::ACK_STAGE_COMPLETED, "ack-completed"),
        ];
        for (stage, expected) in all.iter() {
            let n = super::ack_send_failure_note(stage, "t-9", "连接已关闭");
            assert!(n.contains(&format!("stage={expected} id=t-9")), "实得：{n}");
            assert!(n.contains("连接已关闭"), "错误类别被丢了：{n}");
        }
        for (i, (stage, _)) in all.iter().enumerate() {
            for (other, _) in all[i + 1..].iter() {
                assert_ne!(
                    stage, other,
                    "两条回执分支共用一个 stage ⇒ 现场读不出是哪一条"
                );
            }
        }
    }

    /// 错误文本上界与台账那几条同口径（SQLite / 队列原文长度不可控），且类别前缀仍留在开头。
    #[test]
    fn ack_send_note_bounds_the_error_text() {
        let long = format!("no such column: {}", "x".repeat(400));
        let note = super::ack_send_failure_note(super::ACK_STAGE_NO_RECEIVER, "t-2", &long);
        let tail = note
            .split_once("id=t-2: ")
            .map(|(_, rest)| rest)
            .expect("留痕里没有错误文本那段");
        assert!(
            tail.starts_with("no such column:") && tail.ends_with('…'),
            "截断把开头或结尾吃掉了：{tail}"
        );
        assert!(
            tail.chars().count() <= 241,
            "实得长度 {}",
            tail.chars().count()
        );
    }

    /// 接线判据：五处回执出口真的各带自己的 stage，且 `let _ = try_send(FileCompleteAck)`
    /// 那个吞错形状一处都不许留。上面两条直接驱动生产函数，但**调用点被摘掉时它们照样绿**
    /// ⇒ 这一条补那一格：吞错形状、留痕调用次数、每个 stage 的引用次数各钉一刀。
    #[test]
    fn the_five_ack_send_points_are_all_wired_to_their_stage() {
        let src = include_str!("transport/handle_file.rs");
        let flat: String = src.chars().filter(|c| !c.is_whitespace()).collect();
        assert_eq!(
            flat.matches("let_=try_send(state,peer_id,&Message::FileCompleteAck")
                .count(),
            0,
            "又出现了吞掉回执发送结果的写法 ⇒ 发送失败重新变回无痕"
        );
        assert_eq!(
            flat.matches("ifletErr(se)=try_send(state,peer_id,&Message::FileCompleteAck")
                .count(),
            5,
            "五处回执出口各自要接一次失败处理"
        );
        let names = [
            "ACK_STAGE_CHUNK_ABORTED",
            "ACK_STAGE_FINISH_FAILED",
            "ACK_STAGE_DUP_DONE",
            "ACK_STAGE_NO_RECEIVER",
            "ACK_STAGE_COMPLETED",
        ];
        for name in names {
            assert_eq!(
                src.matches(&format!("file::{name}")).count(),
                1,
                "{name} 在 transport 这册里的调用点只许恰好一处（0＝被摘掉，≥2＝两条分支共用一格）"
            );
            assert_eq!(
                include_str!("file/receive.rs")
                    .matches(&format!("pub(crate) const {name}: &str"))
                    .count(),
                1,
                "{name} 的定义只许一处"
            );
        }
        assert_eq!(
            src.matches("file::ack_send_failure_note(").count(),
            5,
            "留痕调用点少一处就是一处新的静默"
        );
    }

    /// writer 出口的留痕（生产函数 `ack_writer_failure_note`）：只有这一帧确实是
    /// `FileCompleteAck` 才记 —— writer 同时扛着心跳、群消息和几百万条分片，
    /// 把别人的写失败报成"回执故障"会把归因指错地方。两种出口要分得开。
    #[test]
    fn ack_writer_note_fires_only_for_the_complete_ack_frame() {
        use crate::protocol::Message;
        let ack = Message::FileCompleteAck {
            transfer_id: "t-7".into(),
            success: true,
        };
        let n = super::ack_writer_failure_note(&ack, "socket", " Broken pipe (os error 32) ")
            .expect("回执帧必须留痕");
        assert!(
            n.contains(
                "stage=ack-writer id=t-7 success=true 出口=socket: Broken pipe (os error 32)"
            ),
            "实得：{n}"
        );
        let local = super::ack_writer_failure_note(&ack, "local", "长度超过 MAX_FRAME")
            .expect("本机写不出去那一支也要留痕");
        assert!(
            local.contains("出口=local") && !local.contains("出口=socket"),
            "实得：{local}"
        );

        for other in [
            Message::Heartbeat {
                device_id: "dev-x".into(),
            },
            Message::FileDone {
                transfer_id: "t-7".into(),
                attempt: Some(1),
            },
            Message::FileAccept {
                transfer_id: "t-7".into(),
            },
        ] {
            assert!(
                super::ack_writer_failure_note(&other, "socket", "boom").is_none(),
                "非回执帧不得冒用 ack-writer 这一格：{:?}",
                other
            );
        }
        let long = format!("no such column: {}", "x".repeat(400));
        let bounded = super::ack_writer_failure_note(&ack, "socket", &long).unwrap();
        let tail = bounded.split_once("出口=socket: ").map(|(_, r)| r).unwrap();
        assert!(
            tail.ends_with('…') && tail.chars().count() <= 241,
            "实得长度 {}",
            tail.chars().count()
        );
    }

    /// 接线判据：writer 那两条出口（Local / Socket）各自真的接上留痕，且 `Socket` 的错误对象
    /// 不许再被 `_` 丢掉 —— 丢掉就等于"进了 mpsc 还是上了链路"两种现场在日志里长一样。
    /// `queue_policy.rs` 里 writer 循环吃 `Arc<AppState>`（单测造不出真 tauri `AppHandle`），
    /// 所以这一格只能按调用点判，与仓里既有的 `writer_loop` 源码护栏同一口径。
    #[test]
    fn the_ack_writer_egress_is_wired_on_both_outcomes() {
        let raw = include_str!("transport/queue_policy.rs");
        // 先去注释再数：这一族的注释本来就会复述被断言的那句字面量（本次写完就被自己的注释
        // 判红过一次），留下注释当"代码"等于把尺子架在散文上。
        let src: String = raw
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        let flat: String = src.chars().filter(|c| !c.is_whitespace()).collect();
        assert_eq!(
            flat.matches("crate::network::file::ack_writer_failure_note(&msg,")
                .count(),
            2,
            "Local 与 Socket 两支出口各要接一次留痕"
        );
        assert!(src.contains("\"socket\""), "Socket 出口的类型标记不见了");
        assert!(src.contains("\"local\""), "Local 出口的类型标记不见了");
        assert_eq!(
            src.match_indices("WriteError::Socket(_)").count(),
            0,
            "又回到把 socket 错误整个丢掉的 `_` ⇒ 错误类别无从读出"
        );
        assert_eq!(
            flat.matches("Err(WriteError::Socket(e))").count(),
            1,
            "socket 错误的绑定点只许一处（两处说明分流被复制）"
        );
    }

    /// 接线判据：每个 stage 常量除定义外都要有调用点。
    #[test]
    fn every_declared_ledger_stage_has_a_real_call_site() {
        let src = include_str!("file/receive.rs");
        for (name, value) in [
            ("LEDGER_STAGE_BEGIN", "begin-active"),
            ("LEDGER_STAGE_FAILED", "failed-terminal"),
            ("LEDGER_STAGE_INCOMPLETE", "incomplete-record"),
            ("LEDGER_STAGE_PROGRESS", "progress-touch"),
            ("LEDGER_STAGE_SIZE", "size-mismatch-failed"),
            ("LEDGER_STAGE_SHA", "sha-mismatch-failed"),
            ("LEDGER_STAGE_FSYNC", "fsync-failed"),
            ("LEDGER_STAGE_RENAME", "rename-failed"),
            ("LEDGER_STAGE_DONE_REPAIRED", "done-tx-repaired"),
            ("LEDGER_STAGE_DONE_BOTH", "done-tx-and-fallback"),
        ] {
            assert!(
                src.contains(&format!("\"{value}\"")),
                "{name} 的取值字面量不在源码里"
            );
            let occurrences = src.match_indices(name).count();
            assert!(occurrences >= 2, "{name} 只有定义、没有调用点");
        }
    }

    /// note 文本形状（纯函数）：三段都在，内容与路径一个不带。
    #[test]
    fn terminal_ledger_note_shape_has_ids_and_never_content() {
        use super::{terminal_ledger_failure_note, LEDGER_STAGE_SHA};
        let db = rusqlite::Connection::open_in_memory().unwrap();
        let real = db
            .execute("UPDATE no_such_table SET a = 1", [])
            .expect_err("这条语句必然报错");

        let one = terminal_ledger_failure_note(LEDGER_STAGE_SHA, "t-1", &real, None);
        assert!(one.contains("stage=sha-mismatch-failed"), "实得：{one}");
        assert!(one.contains("id=t-1"), "实得：{one}");
        assert!(one.contains("no_such_table"), "错误原因要进来：{one}");
        assert!(!one.contains("补偿"), "没有补偿失败时不提补偿：{one}");

        let two = terminal_ledger_failure_note(LEDGER_STAGE_SHA, "t-1", &real, Some(&real));
        assert!(
            two.contains("主写=") && two.contains("补偿也失败="),
            "实得：{two}"
        );
    }

    /// 错误文本要**有上界**：SQLite 的原文长度不可控（列名多长它就回多长），而这一句进的是
    /// 有界的内存日志环和一键复制。超长文本用一条真实的 `execute` 失败造，不手搓错误变体。
    #[test]
    fn ledger_note_bounds_the_sqlite_error_text() {
        use super::{
            bounded_err_text, terminal_ledger_failure_note, LEDGER_ERR_TEXT_MAX,
            LEDGER_STAGE_DONE_REPAIRED,
        };
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute("CREATE TABLE t (a INTEGER)", []).unwrap();
        // 尾巴上放一个哨兵：它出现在日志里就说明截断没生效（上界之内全是重复字符，看不出边界）。
        let long_col = format!("zzzzzzzzzz{}tail_sentinel", "x".repeat(4000));
        let err = db
            .execute(&format!("UPDATE t SET {long_col} = 1"), [])
            .expect_err("不存在的列必然报错");
        let raw = err.to_string();
        let head: String = raw.chars().take(80).collect();
        assert!(
            raw.chars().count() > LEDGER_ERR_TEXT_MAX,
            "这条用例的前提是原文确实超长，实得 {} 字符，开头：{head}",
            raw.chars().count()
        );

        let bounded = bounded_err_text(&err);
        assert_eq!(
            bounded.chars().count(),
            LEDGER_ERR_TEXT_MAX + 1,
            "截断后应当正好是上界加一个省略号"
        );
        assert!(!bounded.contains("tail_sentinel"), "尾巴不许跟着进日志");

        let note =
            terminal_ledger_failure_note(LEDGER_STAGE_DONE_REPAIRED, "t-bound", &err, Some(&err));
        assert!(
            note.contains("stage=done-tx-repaired") && note.contains("id=t-bound"),
            "实得：{note}"
        );
        assert_eq!(
            note.matches('…').count(),
            2,
            "主写与补偿两段各一个省略号 ⇒ 两段都截了，实得 {}",
            note.matches('…').count()
        );
        assert!(!note.contains(&long_col), "整条长列名不许原样进日志");
    }

    /// SEC-05 回归：入站配额判据。
    ///
    /// 旧实现**没有任何会话级上限** —— 对端连续发 Offer，本机就连续建 `.part`、连续插接收表，
    /// 直到磁盘写满或表撑大。这里把三条闸门逐条钉住：并发数、单文件、总字节。
    #[test]
    fn inbound_quota_rejects_the_offer_that_would_exceed_the_budget() {
        assert_eq!(
            inbound_quota_verdict(MAX_CONCURRENT_RECEIVES, 0, false, 1024),
            Err(QuotaBreach::Concurrent),
            "接收槽位已满时第 N+1 个新 Offer 必须被拒"
        );
        assert_eq!(
            inbound_quota_verdict(0, 0, false, MAX_INCOMING_FILE_BYTES + 1),
            Err(QuotaBreach::FileTooLarge),
            "单文件上限必须挡住超大文件（否则 .part 长度由对端决定）"
        );
        assert_eq!(
            inbound_quota_verdict(0, MAX_INCOMING_TOTAL_BYTES, false, 1),
            Err(QuotaBreach::TotalBytes),
            "在途总字节加不下这一份时必须拒绝"
        );
        assert_eq!(
            inbound_quota_verdict(0, 0, false, 1024),
            Ok(()),
            "额度内必须放行（否则正常传输全被误拒）"
        );
    }

    /// 同一 `transfer_id` 的重试/续传**不吃新槽位**：否则槽位一打满，重试永远接不上，
    /// 那一单会卡在「对端一直重发、本机一直拒绝、界面永远 0%」。
    #[test]
    fn a_retry_of_the_same_transfer_is_not_counted_against_the_quota() {
        assert_eq!(
            inbound_quota_verdict(
                MAX_CONCURRENT_RECEIVES,
                MAX_INCOMING_TOTAL_BYTES,
                true,
                1024
            ),
            Ok(())
        );
        // 但单文件上限是硬边界：换个 transfer_id 也不许拿超大字号的单。
        assert_eq!(
            inbound_quota_verdict(0, 0, true, MAX_INCOMING_FILE_BYTES + 1),
            Err(QuotaBreach::FileTooLarge)
        );
    }

    /// 拒绝必须**可定位**：上层把这个串写进日志并回 `FileReject`，
    /// 用户/排障时能直接搜到 `RECV_QUOTA_EXCEEDED`、当时的占用读数，以及**是哪一单**。
    #[test]
    fn a_quota_rejection_is_traceable() {
        let msg = quota_error(QuotaBreach::Concurrent, 8, 1234, 1024, "t9", "peer-a");
        assert!(msg.contains("code=RECV_QUOTA_EXCEEDED"), "{msg}");
        assert!(msg.contains("kind=concurrent"), "{msg}");
        assert!(msg.contains("active=8"), "{msg}");
        assert!(msg.contains("inflight=1234"), "{msg}");
        assert!(
            msg.contains("transfer=t9") && msg.contains("peer=peer-a"),
            "只记「超了」不记哪一单，现场归因不到具体对端：{msg}"
        );
    }

    /// 占用累加是纯函数：中继表也要算进来（SEC-05 的侧门就是漏掉它）。
    #[test]
    fn inbound_usage_sums_every_receiver_table() {
        use super::usage_sum;
        assert_eq!(usage_sum(&[]), (0, 0));
        assert_eq!(
            usage_sum(&[(2, 100), (0, 0), (3, 250)]),
            (5, 350),
            "三张表（单聊 / 群 / 中继）必须逐表相加，空表不改变结果"
        );
        assert_eq!(
            usage_sum(&[(usize::MAX, u64::MAX), (1, 1)]),
            (usize::MAX, u64::MAX),
            "溢出必须饱和而不是回绕成小数字（回绕会让配额瞬间失效）"
        );
    }

    /// 断链保留的 `.part` 也必须受预算约束：
    /// 只清"UUID 形状"（本应用建的）且最旧的先删，直到放得下新的一份。
    #[test]
    fn retained_parts_are_pruned_oldest_first_within_budget() {
        use super::{owned_part_stem, parts_to_prune, MAX_RETAINED_PART_BYTES};
        const GIB: u64 = 1024 * 1024 * 1024;

        // 用户自己的 `.part` 不是本应用建的 ⇒ 永远不许被预算清理删掉
        assert!(owned_part_stem("6f1c2a44-6d1b-4b0e-9d6f-4f3f0e5d2c11.part").is_some());
        assert!(owned_part_stem("backup.part").is_none());
        assert!(owned_part_stem("draft.part").is_none());
        assert!(owned_part_stem("6f1c2a44-6d1b-4b0e-9d6f-4f3f0e5d2c11").is_none());

        let a = std::path::PathBuf::from("a.part");
        let b = std::path::PathBuf::from("b.part");
        let c = std::path::PathBuf::from("c.part");
        let entries = vec![
            (b.clone(), 6 * GIB, 200),
            (a.clone(), 6 * GIB, 100),
            (c.clone(), 6 * GIB, 300),
        ];
        // 总量 18 GiB、预算 16 GiB ⇒ 只清最旧的一份
        assert_eq!(parts_to_prune(&entries, 0), vec![a.clone()]);

        // 还要给新来的一份腾地方：预算 16 − 8 = 8 GiB ⇒ 从最旧开始清到 ≤ 8
        assert_eq!(parts_to_prune(&entries, 8 * GIB), vec![a, b]);

        // 新的一份本身就超过预算 ⇒ 现有保留全部清掉（仍然放不下，由调用方拒绝）
        assert_eq!(
            parts_to_prune(&entries, MAX_RETAINED_PART_BYTES + 1),
            vec![
                std::path::PathBuf::from("a.part"),
                std::path::PathBuf::from("b.part"),
                std::path::PathBuf::from("c.part"),
            ]
        );
        assert!(parts_to_prune(&[], 8 * GIB).is_empty());
    }

    /// 四个入站入口都必须走同一把准入闸（`admit_inbound`），
    /// 且占用统计必须包含中继表 —— 否则配额只是"三条路里的一条"。
    ///
    /// 这是形状判据：配额是安全边界，删掉任意一处的调用都必须在测试里红，
    /// 不能靠读代码相信它还在。
    #[test]
    fn every_inbound_entry_goes_through_the_admission_gate() {
        let receive = include_str!("file/receive.rs");
        assert!(
            receive.contains("admit_inbound(state, replacing, transfer_id, peer_id, size)"),
            "新建接收器（单聊/群共用）必须过闸"
        );
        assert!(
            receive.contains("admit_inbound(state, replacing_now, transfer_id, peer_id, size)"),
            "续传读完前缀哈希后必须**再判一次**（初判只防白读）"
        );
        // 只断言"文件里出现过 relay_file_keys"太松：把它从 `inbound_usage` 里删掉、
        // 留在别处（例如清扫器）仍然会绿。判据必须落在**统计函数体**里。
        let at = receive
            .find("fn inbound_usage(")
            .expect("占用统计函数必须叫这个名字（改名时同步改这里）");
        let body_end = receive[at..]
            .find("\n}\n")
            .map(|i| at + i)
            .expect("函数体必须以顶层 `}` 结束");
        let usage = &receive[at..body_end];
        assert!(
            usage.contains("relay_file_keys"),
            "占用统计必须把中继接收表算进来，否则配额有侧门：{usage}"
        );
        assert!(
            include_str!("transport/group_file.rs").contains("file::admit_inbound("),
            "群续传重建必须过闸"
        );
        assert!(
            include_str!("transport/relay_file.rs").contains("file::admit_inbound("),
            "中继文件 Offer 必须过闸"
        );
    }
    /// 1:1 续传的**内容身份判据**（2026-10-27 审计 P3 子问 2）。
    ///
    /// 旧行为只比长度 ⇒ "同 transfer_id、同长度、不同内容"能进续传 ⇒ 整份白传一遍
    /// 之后末段 SHA 判死并删 `.part`（用户看着"传到 90% 又从头开始"）。
    ///
    /// 这条是**表驱动**的：五格分别覆盖"无历史 / 同一份 / 另一份 / 大小写 / 多份历史"。
    /// 反面对照：把判据改回"只比长度"（恒 `SameContent`）⇒ 第三格必须红。
    #[test]
    fn resume_prefix_identity_distinguishes_same_content_from_another_one() {
        let sha_a = "aa".repeat(32);
        let sha_b = "bb".repeat(32);

        // ① 没有历史 ⇒ 无从判别 ⇒ 放行（第一次收，前缀无从谈起）
        assert_eq!(
            prefix_identity_usable(&[], &sha_a),
            PrefixIdentity::Unknown,
            "没有历史记录时必须放行（不许把『判不出』当成『不一样』）"
        );

        // ② 同一份内容 ⇒ 可以续传（这是**正常**路径，不许被误伤）
        assert_eq!(
            prefix_identity_usable(std::slice::from_ref(&sha_a), &sha_a),
            PrefixIdentity::SameContent,
            "同一份内容必须能续传（否则每次重试都要整份重传）"
        );

        // ③ 另一份内容 ⇒ 判整份重收
        assert_eq!(
            prefix_identity_usable(std::slice::from_ref(&sha_b), &sha_a),
            PrefixIdentity::DifferentContent,
            "同 transfer_id 但内容不同 ⇒ 必须整份重收（续传会白传一轮再判死）"
        );

        // ④ 大小写不敏感（sha256 hex 的两种写法都是合法表示）
        assert_eq!(
            prefix_identity_usable(&[sha_a.to_uppercase()], &sha_a),
            PrefixIdentity::SameContent,
            "sha256 hex 的大小写写法必须等价"
        );

        // ⑤ 集合里有**多份**历史时，只要有一份匹配就算同一份
        assert_eq!(
            prefix_identity_usable(&[sha_b.clone(), sha_a.clone()], &sha_a),
            PrefixIdentity::SameContent,
            "多份历史里命中任意一份即可续传"
        );
    }

    /// 活文件发送快照必须挂到每小时定时清扫：失败/取消终态不走 finalize 即时清理，
    /// 若没有这趟兜底，磁盘 .send-snapshots/*.bin 会永久残留（内存表重启即清但磁盘不清）。
    #[test]
    fn sweep_stale_parts_also_clears_send_snapshots() {
        let receive = include_str!("file/receive.rs");
        let fn_at = receive
            .find("pub fn sweep_stale_parts(")
            .expect("sweep_stale_parts 定义不在了");
        let tail = &receive[fn_at..];
        let body_end = tail.find("\n}").unwrap_or(tail.len());
        assert!(
            tail[..body_end].contains("sweep_stale_send_snapshots("),
            "每小时定时清扫必须连活文件发送快照一起清，否则失败/取消的快照永久留盘"
        );
    }

    /// 活文件判定：mtime 很近（正在写入）⇒ 做快照；老文件 ⇒ 直接用原路径。
    /// 这是 2026-11-19 真机"发活日志导致 size 漂移死循环"的第一道判据。
    #[test]
    fn live_file_snapshot_decision_uses_mtime_age() {
        assert!(needs_send_snapshot(0), "刚刚写过的文件 = 活文件 ⇒ 快照");
        assert!(needs_send_snapshot(5_000), "5 秒前写过 ⇒ 快照");
        assert!(needs_send_snapshot(29_999), "阈值内 ⇒ 快照");
        assert!(
            !needs_send_snapshot(30_000),
            "恰好到阈值 ⇒ 不算活文件（边界）"
        );
        assert!(!needs_send_snapshot(3_600_000), "一小时前的老文件 ⇒ 不快照");
        assert!(needs_send_snapshot(-1), "未来 mtime（时钟异常）⇒ 保守快照");
    }

    /// 续传偏移超界 ⇒ 归零整份重发；正常偏移原样保留。
    /// 真机 `size=998 resume_from=262144` 就是超界，不归零会两头卡死。
    #[test]
    fn clamp_resume_to_size_falls_back_to_full_send_when_out_of_range() {
        assert_eq!(clamp_resume_to_size(0, 1000), 0, "从头发送保持 0");
        assert_eq!(clamp_resume_to_size(500, 1000), 500, "合法偏移原样保留");
        assert_eq!(clamp_resume_to_size(1000, 1000), 1000, "恰好等于 size 合法");
        assert_eq!(
            clamp_resume_to_size(262_144, 998),
            0,
            "真机超界场景 ⇒ 整份重发"
        );
        assert_eq!(clamp_resume_to_size(1001, 1000), 0, "超 1 字节也归零");
        assert_eq!(clamp_resume_to_size(50, 0), 0, "空文件 ⇒ 归零");
    }
}

#[cfg(test)]
mod group_receive_atomicity_tests {
    /// 对端下线的群接收收尾**必须先原子摘取再逐个收尾**。
    ///
    /// 为什么用读源码文本的形状判据而不是行为测试：这段吃 `AppState`（接收表 + db + emit），
    /// 本仓没有能驱动它的夹具（`file_tests.rs` 顶上那句注释就写着"造不出也不需要造 AppState"），
    /// 硬凑一个 mock 只会得到假绿。而它要防的回归非常具体 —— 退回"锁内 collect id、锁外逐个收尾"，
    /// 那个形状被同文件 `take_stalled_receive` 的注释明确判死过（中间挤进来的新 FileOffer 会被误判死）。
    #[test]
    fn peer_offline_group_cleanup_takes_before_finalizing() {
        let src = crate::network::transport_src_for_guards();
        let at = src
            .find("if peer_now_offline {")
            .expect("对端下线那一段改名/搬走了 ⇒ 同步改这条判据");
        // 窗口取"到下一个函数头为止"，不拍固定字符数：固定长度会越界读进邻居函数（这条判据
        // 第一次假红就是这么来的），而新加几行注释又会让它在收尾那行之前悄悄截短。
        // ⚠️ 找不到函数头必须炸，不许回退成"整份文件" —— 那会让下面两条否定断言扫到
        //    邻居函数里的同名形状，判据当场变成摆设。
        let rest = &src[at..];
        let end = [
            "\nfn ",
            "\npub fn ",
            "\nasync fn ",
            "\npub(crate) fn ",
            "\npub(crate) async fn ",
        ]
        .iter()
        .filter_map(|m| rest.find(m))
        .min()
        .expect("这段之后的下一个函数头改名/搬走了 ⇒ 同步改这条判据（不许放宽成整文件）");
        let body = &rest[..end];
        // 反空转闸：窗口必须真的盖到"收尾那一行"，否则下面所有断言都在判空气。
        assert!(
            body.contains("finalize_failed_group_receive"),
            "窗口没覆盖到收尾那一行 ⇒ 这条判据已失去落点，改它而不是放行"
        );
        assert!(
            body.contains("take_group_receives_for_peer("),
            "对端下线没有走原子摘取 ⇒ 摘表与判据又分成了两次持锁"
        );
        // ★ 摘出来的那一份必须被用完（INV-P28 的后半句）：群收件人的**内容台账**
        // `record_failure ⇒ Incomplete` 只有 `fail_taken_group_receive` 这一个写点，
        // 只调 finalize 那一半 ⇒ 台账停在 Active，重取走的是另一条兜底口径。
        // 这是 `5a0cfcc` 自己引入过的漏（`for (tid, _r)` 把那份丢了，四层门禁全绿）。
        // ⚠️ 签名 5.15.66 起是 (state, tid, &r, reason)（B2-F1 群侧要按 reason 判盘满）；
        // 钉的仍是"摘出来的那份必须被吃掉"这件事，不钉参数个数。
        assert!(
            body.contains("fail_taken_group_receive(&state, &tid, &r,"),
            "摘出来的 FileReceiver 没被收尾吃掉 ⇒ 群内容台账这次没人写 Incomplete"
        );
        assert!(
            !body.contains("(tid, _r) in taken"),
            "又把摘出来的那份丢了 ⇒ 正是 5a0cfcc 那半收尾的形状，内容台账会停在 Active"
        );
        assert!(
            !body.contains("let group_ids: Vec<String>"),
            "快照 id 那份旧写法又回来了 ⇒ 两步之间可以挤进一个新 FileOffer"
        );
        assert!(
            !body.contains("fail_group_file_chunk(&state, &tid)"),
            "收尾又改成按 id 逐个走完整函数 ⇒ 会把正在收的那一单判死"
        );
    }

    /// 同一刀必须也落在**单聊**那半边（"同一开关的另一个面"最容易在"已改"那行底下继续漏）。
    /// 判据与群侧那条同形：摘表一次持锁做完，收尾只吃已经摘出来的接收器。
    #[test]
    fn single_peer_offline_cleanup_also_takes_before_finalizing() {
        // 视图读"一个家"`network::file_src_for_guards()`（2026-10-07 file.rs 按角色切成 include! 分册）。
        // 原来这里用 `std::fs::read_to_string("<crate>/src/network/file.rs")` 读单个文件 ——
        // 搬家后那种读法**只看见主册**：函数被搬走时它会红（尚可），但搬进来的坏形状它看不见（假绿，
        // 本仓最忌讳的那种）。视图 = 主册 + 五册，登记对账由 `lib_source_view_tests` 第四个用例钉两侧。
        let src = crate::network::file_src_for_guards();
        let at = src
            .find("pub fn fail_receives_for_peer(")
            .expect("单聊 peer-wide 收尾改名了 ⇒ 同步改这条判据");
        // 窗口取"到下一个函数头为止"。拍固定字符数会越界读进邻居函数 ——
        // 这条判据第一次跑就是这么假红的（`.collect(); for id in ids` 在下一个函数里）。
        let rest = &src[at..];
        let end = rest[10..]
            .find("\npub fn ")
            .map(|i| i + 10)
            .unwrap_or_else(|| rest.len());
        let body = &rest[..end];
        assert!(
            body.contains("take_receives_for_peer("),
            "单聊侧没有走原子摘取 ⇒ 与群侧又不是同一族规则"
        );
        assert!(
            !body.contains("fail_receive(state,"),
            "单聊侧又退回「逐个调完整函数」⇒ 摘表与判据重新分成两次持锁"
        );
    }

    /// `completed` 的终态保护必须**在生产 handler 里真的读收件人状态**。
    ///
    /// 这条是被一条假测试逼出来的：`favorites_tests.rs::complete_ack_failure_cannot_downgrade_completed`
    /// 在测试体里自己重写了一遍 `already_completed` 判断，所以把生产码那段删掉它照样绿。
    /// 配套护栏用例（`verify-guards.py` 里同名 Case）会把那句 `.any(...)` 注入成常量 false，
    /// 届时这条必须红 —— 两条一起才是完整的非空转证明。
    #[test]
    fn completed_guard_reads_recipient_status_in_the_handler() {
        let src = crate::network::transport_src_for_guards();
        // 2026-10-21：这段"completed 终态保护"随**事务化收尾**一起搬进了
        // `apply_group_file_ack_db`（同一次事务里落 recipient 终态 + 聚合并写回气泡），
        // 并新增了持久化 ACK 账本 ⇒ 判据同步搬锚点，**语义一点没放宽**：
        // 仍然要求"真去 DB 读该收件人的 status"，而且要拿它判终态。
        // 2026-11-04（3B 第一笔）：读状态那一步再搬一层 —— 收进 `db/group_files.rs` 的只读投影
        // `group_file_recipient_status`（写侧必须分辨「没有这一格」与「读库失败」）。
        // 判据跟着搬锚点：收尾函数仍须经投影真读、仍须拿它判终态；另加反例自证 ——
        // 投影本身必须真的执行 SELECT，否则"经投影读"就退化成读一个吐 None 的桩。
        let at = src
            .find("fn apply_group_file_ack_db")
            .expect("群文件 ACK 收尾改名/搬家了 ⇒ 同步改这条判据");
        // 不能按固定字节数切：函数会因为日志/注释增长，切在多字节字符中间会直接 panic，
        // 切短了又会把被断言的那段漏掉。取到函数自己的收尾 `}` 为止。
        let rest = &src[at..];
        let end = rest.find("\n}\n").map(|i| i + 3).unwrap_or(rest.len());
        let body = &rest[..end];
        assert!(
            body.contains("db::group_file_recipient_status(&tx, transfer_id, recipient_id)"),
            "failure ACK 不再经只读投影真读该收件人的状态 ⇒ 终态保护只剩测试里那份抄本"
        );
        assert!(
            body.contains(r#"current == "completed""#),
            "读到了状态却不拿它判终态 ⇒ completed 的终态保护没了"
        );
        // 反例自证：把投影实现成桩（直接 `Ok(None)`）⇒ 上面那条"经投影读"就失去意义。
        // 这里直接读投影所在分册，要求 SELECT 仍在投影函数体里。
        let projection = include_str!("../db/group_files.rs");
        let pat = projection
            .find("pub fn group_file_recipient_status(")
            .expect("只读投影改名/搬家了 ⇒ 同步改这条判据");
        let prest = &projection[pat..];
        let pend = prest.find("\n}\n").map(|i| i + 3).unwrap_or(prest.len());
        assert!(
            prest[..pend].contains(
                "SELECT status FROM group_file_recipients WHERE transfer_id = ?1 AND recipient_id = ?2"
            ),
            "只读投影成了桩（不真的查库）⇒ ACK 收尾的终态保护形同虚设"
        );
    }
}

/// 发送侧完成登记的清理语义（P2-02）。
#[cfg(test)]
mod send_complete_guard_tests {
    /// 完成登记必须在**所有**退出路径回收（含 `?`、提前 return、panic 展开）。
    ///
    /// 旧写法只在“接收端否定确认”和“成功拿到 ACK”两条路径手工 `remove`，其余七条早退
    /// 都把 `oneshot::Sender` 留在表里 ⇒ 表单调增长，且残留项会吞掉迟到的 `FileCompleteAck`。
    /// `PendingCompleteGuard` 是唯一清理点；这里直接钉它的 Drop 语义。
    #[test]
    fn pending_complete_guard_clears_the_registration_on_every_exit() {
        let table: std::sync::Mutex<
            std::collections::HashMap<String, tokio::sync::oneshot::Sender<bool>>,
        > = std::sync::Mutex::new(std::collections::HashMap::new());
        let (tx, _rx) = tokio::sync::oneshot::channel::<bool>();
        table.lock().unwrap().insert("t1".to_string(), tx);

        {
            let _guard = crate::network::file::PendingCompleteGuard::install(&table, "t1");
            assert!(
                table.lock().unwrap().contains_key("t1"),
                "登记必须在守卫存活期内可见"
            );
        }
        assert!(
            !table.lock().unwrap().contains_key("t1"),
            "守卫离开作用域后登记必须被摘除（覆盖 ? / 提前 return / panic）"
        );
    }

    // ---------------- 共享目录树条数上限（审计 PERF-02） ----------------

    /// 上限之外的条目**一条都不许多装**，而"被截断"必须显式报告。
    ///
    /// 这条的原始缺陷形状：`walk_share_dir` 没有上限，条目数完全由对端共享根决定，
    /// 结果整体塞进 `ShareTreeResponse` ⇒ 遍历 + 序列化 + 单帧三处各付一次内存峰值。
    #[test]
    fn share_tree_stops_at_the_cap_and_reports_truncation() {
        use super::{walk_share_dir, SHARE_TREE_MAX_ENTRIES};
        let tmp = tempfile::TempDir::new().unwrap();
        for i in 0..=SHARE_TREE_MAX_ENTRIES {
            std::fs::File::create(tmp.path().join(format!("f{i}.txt"))).unwrap();
        }
        let tree = walk_share_dir(tmp.path());
        assert_eq!(
            tree.entries.len(),
            SHARE_TREE_MAX_ENTRIES,
            "多一条都必须被上限挡住（这是内存峰值唯一的闸）"
        );
        assert!(tree.truncated, "还有没装进来的条目 ⇒ 必须报告 truncated");
    }

    /// 边界：**恰好**等于上限的目录不算截断。
    ///
    /// 这正是不让调用方用 `len == MAX` 猜的理由 —— 猜法会把一个装得下的目录标成
    /// `SHARE_TREE_TRUNCATED`，日志从此不可信。
    #[test]
    fn a_share_tree_exactly_at_the_cap_is_not_truncated() {
        use super::{walk_share_dir, SHARE_TREE_MAX_ENTRIES};
        let tmp = tempfile::TempDir::new().unwrap();
        for i in 0..SHARE_TREE_MAX_ENTRIES {
            std::fs::File::create(tmp.path().join(format!("f{i}.txt"))).unwrap();
        }
        let tree = walk_share_dir(tmp.path());
        assert_eq!(tree.entries.len(), SHARE_TREE_MAX_ENTRIES);
        assert!(!tree.truncated, "恰好装得下不是截断");
    }

    /// 目录递归同样受上限约束（不能"顶层装满了还继续往子目录里走"），
    /// 且子目录里的条目同样进树（上限不是"只数顶层"）。
    #[test]
    fn nested_walk_also_obeys_the_cap() {
        use super::{walk_share_dir, SHARE_TREE_MAX_ENTRIES};
        let tmp = tempfile::TempDir::new().unwrap();
        let sub = tmp.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        // 顶层 1 个目录 + 子目录 MAX 条 ⇒ 总数 MAX+1，必须截断
        for i in 0..SHARE_TREE_MAX_ENTRIES {
            std::fs::File::create(sub.join(format!("n{i}.txt"))).unwrap();
        }
        let tree = walk_share_dir(tmp.path());
        assert_eq!(tree.entries.len(), SHARE_TREE_MAX_ENTRIES);
        assert!(tree.truncated, "子目录条目也要计数，装满后必须停");
        assert!(
            tree.entries.iter().any(|e| e.is_dir),
            "子目录本身必须出现在树里（递归没有被上限提前掐掉）"
        );
    }

    /// 新协议按目录懒加载：深层目录只回直接子项，文件不再被全局 2000 条/深度 8 截掉。
    #[test]
    fn share_tree_lists_one_directory_level_without_global_truncation() {
        use super::list_share_dir;
        let tmp = tempfile::TempDir::new().unwrap();
        let deep = tmp.path().join("a/b/c/d/e/f/g/h/i");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("visible.txt"), b"payload").unwrap();
        std::fs::write(deep.join("other.rs"), b"fn main() {}").unwrap();
        std::fs::write(tmp.path().join("root.txt"), b"root").unwrap();

        let root = list_share_dir(tmp.path(), "", 0);
        assert_eq!(root.entries.len(), 2, "根层只返回 root.txt 与 a 目录");
        let level = list_share_dir(tmp.path(), "a/b/c/d/e/f/g/h/i", 0);
        assert_eq!(level.entries.len(), 2);
        assert!(level
            .entries
            .iter()
            .any(|e| e.path.ends_with("visible.txt") && !e.is_dir));
        assert!(!level.truncated, "深层文件没有撞到旧全局上限");
    }

    /// 旧请求没有 path/offset，必须继续回递归整树；不能退化成只回根层。
    #[test]
    fn legacy_share_tree_request_without_path_keeps_descendants() {
        use super::walk_share_dir;
        let old: crate::protocol::Message = serde_json::from_str(
            r#"{"type":"share_tree_request","request_id":"r","from":"a","to":"b"}"#,
        )
        .unwrap();
        assert!(matches!(
            old,
            crate::protocol::Message::ShareTreeRequest { path: None, .. }
        ));

        let tmp = tempfile::TempDir::new().unwrap();
        let deep = tmp.path().join("one/two/three");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("visible.txt"), b"payload").unwrap();
        let tree = walk_share_dir(tmp.path());
        assert!(tree
            .entries
            .iter()
            .any(|e| e.path == "one/two/three/visible.txt"));

        let handler = include_str!("transport/handle_share.rs");
        assert!(handler.contains("let legacy_tree = path.is_none();"));
        assert!(handler.contains("file::walk_share_dir"));
    }

    /// 单层超过 2000 条时，offset 下一页必须取到第 2001 条；归档也不能再撞旧深度/全局上限。
    #[test]
    fn share_tree_pagination_and_archive_keep_large_deep_trees_complete() {
        use super::{list_share_dir, walk_share_archive, SHARE_TREE_MAX_ENTRIES};
        let tmp = tempfile::TempDir::new().unwrap();
        for i in 0..=SHARE_TREE_MAX_ENTRIES {
            std::fs::File::create(tmp.path().join(format!("f{i:04}.txt"))).unwrap();
        }
        let deep = tmp.path().join("a/b/c/d/e/f/g/h/i");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("visible.txt"), b"payload").unwrap();

        let first = list_share_dir(tmp.path(), "", 0);
        assert_eq!(first.entries.len(), SHARE_TREE_MAX_ENTRIES);
        assert!(first.truncated, "第一页满时必须明确还有下一页");
        let second = list_share_dir(tmp.path(), "", SHARE_TREE_MAX_ENTRIES as u64);
        assert_eq!(second.entries.len(), 2, "第二页应包含第 2001 个文件");
        assert!(!second.truncated);
        assert!(second.entries.iter().any(|e| e.path == "f1999.txt"));
        assert!(first.entries.iter().any(|e| e.path == "a"));

        let archive = walk_share_archive(tmp.path());
        assert_eq!(archive.status, super::ShareWalkStatus::Complete);
        assert!(archive.entries.len() > SHARE_TREE_MAX_ENTRIES);
        assert!(archive
            .entries
            .iter()
            .any(|e| e.path == "a/b/c/d/e/f/g/h/i/visible.txt"));
    }

    /// 截断必须留痕，而且只在真的截断时记。
    ///
    /// 请求方只拿到前 N 条，协议里没有截断位 ⇒ 这一行日志是唯一的现场读数；
    /// 若它变成无条件记录或换了码，现场就再也查不到"为什么少了"。
    #[test]
    fn share_tree_truncation_is_logged_behind_the_flag() {
        let src = include_str!("transport/handle_share.rs");
        let at = src
            .find("Ok(tree) => {")
            .expect("handle_share 的遍历结果分支必须存在");
        let arm = &src[at..at + src[at..].find("Err(e) =>").unwrap()];
        assert!(
            arm.contains("if truncated"),
            "日志必须在 truncated 为真时才记 —— 无条件记录会让日志失去判据价值"
        );
        assert!(
            arm.contains("code=SHARE_TREE_TRUNCATED"),
            "截断必须带可检索码，否则用户在界面看到少了一半文件时无从解释"
        );
    }
}

/// 审计 P2 #25：`transfer_id` 来自对端，拼 `.part` 路径前必须消毒。
#[test]
fn retained_part_path_rejects_unsafe_transfer_ids() {
    use crate::network::file::retained_part_path;
    let dl = std::path::Path::new("/tmp/dl");
    let ok = retained_part_path(dl, "5f0c2a7e-1b2c-4d5e-8f90-123456789abc")
        .expect("合法 UUID 应给出路径");
    assert!(ok.ends_with("5f0c2a7e-1b2c-4d5e-8f90-123456789abc.part"));
    for bad in ["../secret", "a/b", "", "..", "x".repeat(65).as_str()] {
        assert!(
            retained_part_path(dl, bad).is_none(),
            "不安全的 transfer_id 必须被拒：{bad:?}"
        );
    }
}

/// 判据⑩（发送端台账假「已取消」）那一条链的**行为**判据。
///
/// 为什么这些格必须存在：这条链此前的全部证据只有"真机/双实例读数"，而它坏的时候
/// 恰好是**七个臂都能 producing 同一个字符串、没有一个打印自己是谁**、且**登记被顶替只在
/// 并发那一瞬间发生** ⇒ 光靠 E2E 红一次说不清修没修。这里把三件可判的事钉住：
/// ① 撞键不许顶替在任者（`install_slot_core`）；② 在途闸门只认一个持有者（`FileSendGate`）；
/// ③ 终态契约仍然有效、并且**会说出来**（`upsert_transfer` 的档位）。
#[cfg(test)]
mod send_inflight_guard_tests {
    use super::{file_cancel_key, install_slot_core, release_slot_core};
    use crate::state::FileSendGate;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    type Slots = Mutex<HashMap<String, (tokio::sync::oneshot::Sender<()>, u64)>>;

    fn key(t: &str, r: &str) -> String {
        file_cancel_key(t, r)
    }

    /// ★ 判据⑩ 的第一层：同键第二次登记必须**明确失败**，而第一次那条 `Receiver` 必须仍然是
    /// `Empty`（既没被取消、也没被关闭）。旧行为是"insert 顶掉旧 Sender ⇒ 对方 `Closed` ⇒ 假取消"。
    #[test]
    fn duplicate_slot_install_leaves_the_first_receiver_untouched() {
        let slots: Slots = Mutex::new(HashMap::new());
        let k = key("t1", "peer-a");
        let (mut rx1, ticket1) = install_slot_core(&slots, k.clone()).expect("首次登记必须成功");
        assert!(
            install_slot_core(&slots, k.clone()).is_none(),
            "同键第二次登记必须失败（AlreadyInFlight），不许静默顶替"
        );
        assert_eq!(
            rx1.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty),
            "★ 在任者的 Receiver 不许因为别人来登记而收到任何东西"
        );
        // 归还也认序号：拿错 ticket 不许摘走在任者那一格。
        assert!(
            !release_slot_core(&slots, &k, ticket1.wrapping_add(7)),
            "序号不对 = 那一格不是你的，release 必须不动它"
        );
        assert!(
            release_slot_core(&slots, &k, ticket1),
            "序号对上才摘得掉（守卫的 Drop 走的就是这条）"
        );
        assert!(
            install_slot_core(&slots, k.clone()).is_some(),
            "摘掉之后同键可以重新登记（真取消之后不留残留）"
        );
    }

    /// 正控：证明"旧实现会把在任者判成取消"不是我说故事 —— 同一份表、`insert` 覆盖，
    /// 第一次那条 `Receiver` 立刻以 `Err(Closed)` 完成，而生产口径把 Closed 当取消。
    #[test]
    fn legacy_overwrite_did_close_the_first_receiver() {
        let mut slots: HashMap<String, (tokio::sync::oneshot::Sender<()>, u64)> = HashMap::new();
        let k = key("t-old", "peer-a");
        let (tx1, mut rx1) = tokio::sync::oneshot::channel::<()>();
        slots.insert(k.clone(), (tx1, 1));
        // 旧写法：无条件 insert（不检查、不返回 AlreadyInFlight）
        let (tx2, _rx2) = tokio::sync::oneshot::channel::<()>();
        slots.insert(k, (tx2, 2));
        assert_eq!(
            rx1.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Closed),
            "旧行为必须读成 Closed（这条是上面那条判据的反面对照，别把它当产品语义）"
        );
    }

    /// 在途闸门：同键只许一个持有者；不同 transfer / 不同 recipient 互不阻塞；
    /// 持有者 Drop 之后必须能再抢到（不许泄漏槽位）。
    #[test]
    fn file_send_gate_admits_one_holder_per_key_and_frees_it_on_drop() {
        let set = Arc::new(Mutex::new(std::collections::HashSet::new()));
        let k = key("t1", "peer-a");
        let first = FileSendGate::try_acquire(&set, k.clone());
        assert!(first.is_some(), "首次必须抢到发送权");
        assert!(
            FileSendGate::try_acquire(&set, k.clone()).is_none(),
            "同一 (transfer, recipient) 只许一个在途任务"
        );
        // 不同 recipient / 不同 transfer 各算一格（群侧那台的同一条规矩，别顺手扩大键去重范围）
        assert!(
            FileSendGate::try_acquire(&set, key("t1", "peer-b")).is_some(),
            "换收件人不算同键"
        );
        assert!(
            FileSendGate::try_acquire(&set, key("t2", "peer-a")).is_some(),
            "换 transfer 不算同键"
        );
        drop(first);
        assert!(
            FileSendGate::try_acquire(&set, k).is_some(),
            "持有者结束（含 panic 展开 / future 被 drop）后必须能把槽位让给下一轮"
        );
    }

    /// 取消这一路本身没有回归：带 stage 的取消仍然判成 `Cancelled`（不落 failed），
    /// 而 stage 必须跟着错误一路走到日志（`RetryVerdict` 不吃 stage，所以这里查错误本体）。
    #[test]
    fn staged_cancel_still_verdicts_cancelled_and_keeps_its_stage() {
        use super::{send_retry_verdict, RetryVerdict, SendFileError};
        let e = SendFileError::cancelled_at("offer-wait", "用户取消发送");
        assert!(e.cancelled, "取消标记不许因为加了 stage 就丢");
        assert_eq!(e.cancel_stage, Some("offer-wait"), "stage 必须带在错误里");
        assert_eq!(
            send_retry_verdict(&e, Some(99)),
            RetryVerdict::Cancelled,
            "取消不许被重试上限改写成失败（INV-P26 原样）"
        );
        assert!(!e.retryable, "取消不进重试队列：否则一条真取消会被反复补发");
    }

    /// 终态契约没有回归 + 挡住时**必须能说出来**（判据⑩ 的锁死层原先是无声的）。
    #[test]
    fn tombstone_blocks_a_late_done_and_reports_why() {
        use crate::db;
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(db::SCHEMA).unwrap();
        db::upsert_transfer(
            &conn, "t1", "peer-a", "t1.bin", 10, "send", "active", None, 0.4,
        )
        .unwrap();
        // 真取消：落 cancelled + 墓碑（这一格同时是"用户取消仍写 cancelled"的判据）
        db::finalize_file_failure(&conn, "t1", db::FileJobEnd::Cancelled).unwrap();
        let (status, tombstone): (String, i64) = conn
            .query_row(
                "SELECT status, cancel_terminal FROM file_transfers WHERE id = 't1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            status, "cancelled",
            "真取消必须落成 cancelled（不是 failed）"
        );
        assert_eq!(tombstone, 1, "取消必须写墓碑");
        // 晚到的成功 attempt：SQL 照旧挡住（不许放宽），但这次**有档位可读**
        let late = db::upsert_transfer(
            &conn, "t1", "peer-a", "t1.bin", 10, "send", "done", None, 1.0,
        )
        .unwrap();
        assert_eq!(
            late,
            db::TransferUpsert::BlockedByTombstone {
                current: "cancelled".to_string()
            },
            "★ 晚到的 done 必须被挡住，且被挡这件事必须是一个可读的档位（旧实现是无声 Ok）"
        );
        let refusal = late.refusal().expect("拒绝必须有原因文本");
        assert!(
            refusal.contains("cancel_terminal=1"),
            "原因里要写清是谁挡的：{refusal}"
        );
        assert!(
            refusal.contains("current=cancelled"),
            "原因里要写当前状态：{refusal}"
        );
        // 幂等重复写不算拒绝（否则每次进度 tick 都会报一条假警告）
        assert_eq!(
            db::upsert_transfer(
                &conn,
                "t1",
                "peer-a",
                "t1.bin",
                10,
                "send",
                "cancelled",
                None,
                1.0
            )
            .unwrap()
            .refusal(),
            None,
            "同一状态重写 = 幂等，不许留 Warn"
        );
    }

    /// 接线判据（本仓教训：逻辑判据全绿不等于它被接上了）：
    /// 钉"两个 1:1 入口都过同一道闸"和"三个登记点都处理了新返回类型"。
    #[test]
    fn both_send_entries_go_through_the_one_gate_and_all_install_sites_handle_collision() {
        let strip = |src: &str| {
            src.lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let read = |rel: &str| {
            strip(
                &std::fs::read_to_string(format!("{}/src/{rel}", env!("CARGO_MANIFEST_DIR")))
                    .unwrap_or_else(|e| {
                        panic!("读不到 {rel}：{e}（搬家了就要同批改这条判据，别让它空转）")
                    }),
            )
        };
        let cmds = read("commands/files.rs");
        let share = read("network/transport/handle_share.rs");
        let send = read("network/file/send.rs");
        let relay = read("network/file/relay_push.rs");
        let group = read("commands/group_file_dispatch.rs");

        for (name, src) in [
            ("flush_pending_files（outbox 补发）", &cmds),
            ("ContentRequest 回发（含借道中继）", &share),
        ] {
            assert_eq!(
                src.matches("FileSendGate::try_acquire").count(),
                1,
                "★ {name} 必须**恰好一次**经过那道闸：0 次 = 没接上（这条链就是判据⑩），\
                 >1 次 = 同一个入口各算一遍，两处口径迟早说反话"
            );
        }
        // 登记点只有三家（单聊直发 / 中继直发 / 群投递），三家都必须处理 AlreadyInFlight
        assert_eq!(
            [send.as_str(), relay.as_str(), group.as_str()]
                .iter()
                .map(|s| s.matches("install_cancel_slot(").count())
                .sum::<usize>(),
            3,
            "生产里的登记点应当只有那三家（多了就是有人绕过闸抄了一份）"
        );
        for (name, src) in [
            ("send.rs", &send),
            ("relay_push.rs", &relay),
            ("群投递", &group),
        ] {
            assert_eq!(
                src.matches("CancelSlotInstall::AlreadyInFlight").count(),
                1,
                "{name} 必须显式处理撞键（不许退回\"顶掉别人\"那一族）"
            );
        }
        // 八个取消臂各自的阶段名：一个不多一个不少，且不留下任何匿名取消
        // （window / window-drain 是 BLE 有界窗口与 EOF 排空等待里新增的两个观测点）
        for stage in [
            "hash",
            "offer-wait",
            "window",
            "chunk",
            "backpressure",
            "window-drain",
            "done-send",
            "ack-wait",
        ] {
            assert_eq!(
                send.matches(&format!("cancelled_at(\"{stage}\"")).count(),
                1,
                "取消臂的阶段名 {stage} 必须恰好出现一次"
            );
        }
        assert_eq!(
            send.matches("cancelled_at(").count(),
            8,
            "取消臂总数必须是 8（分母现数，别手抄）"
        );
        assert_eq!(
            send.matches("SendFileError::cancelled(\"").count(),
            0,
            "不许留下没有阶段名的取消臂"
        );
    }
}

/// Windows 上「句柄还开着就删」到底会不会失败 —— 这一格此前只有一句注释
/// （`file/group_receive.rs`：*Windows 上未关句柄时 `remove_file` 会失败*），而**盘满**那条
/// 路径（`fail_taken_group_receive`）恰恰是拿着 `&FileReceiver`（`file` 字段还是打开的）去删
/// `.part`，两者说法正好相反，谁对没有机器读数。
///
/// Rust std 在 Windows 上默认以 `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`
/// 打开文件（`std::fs::OpenOptions` 的默认 `share_mode`，本机 toolchain 源码里可直接读到）。
/// 按这个语义 `remove_file` 不该报共享冲突，而是把文件标成 delete-pending：**名字立刻消失**
/// （重试可以用同一个名字重建），空间等最后一个句柄关闭才归还。
///
/// 这条只在 windows 腿上跑（CI 每次 push 都有），钉住两件事：删得掉、名字立刻没了。
/// 它红了就等于拿到「那句注释是对的」的实测 —— 那时要改的是盘满那条路径，不是这条用例。
#[cfg(all(test, windows))]
mod windows_remove_open_file_tests {
    #[test]
    fn deleting_an_open_part_file_succeeds_and_frees_the_name() {
        let dir = std::env::temp_dir().join(format!(
            "gosslan-open-delete-{}-{}",
            std::process::id(),
            crate::db::now_ms()
        ));
        std::fs::create_dir_all(&dir).expect("建临时目录");
        let path = dir.join("x.part");
        let mut file = std::fs::File::create(&path).expect("建 .part");
        std::io::Write::write_all(&mut file, b"half").expect("写半截");
        std::fs::remove_file(&path).expect(
            "std 默认共享 delete ⇒ 句柄开着也删得掉；这条红了说明注释是对的、盘满那条路径要改",
        );
        assert!(
            !path.exists(),
            "删完名字必须已经不在 —— 否则下一次重试会用同一个名字再撞上"
        );
        drop(file);
        let _ = std::fs::remove_dir(&dir);
    }
}
