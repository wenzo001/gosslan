// 职责边界：`handle_message` 的「共享目录与单跳中继」分支组 —— 只处理 `ContentRequest`、`ShareTreeRequest`、`ShareTreeResponse`、`ShareFileRequest`、`RelayFileOffer`、`RelayChunk` 这些变体；不做路由、不起新连接，落库/发送都在各自臂体里（与原函数逐字相同）。
// 为什么单独一册：`handle_message` 原来 1,540 行 / 38 个臂挤在一个函数里。已用 AST 现量过
//   **match 之前没有裸 let 绑定、分支之间不共享局部量** ⇒ 按消息族拆出去是机械搬家而不是改控制流，
//   依据与量法见 docs/large-file-split-plan.md §5.1。
// 恒等判据（每族都跑同一套）：`cargo test --features bluetooth --lib -- --list` 用例名差集 0 行、
//   `verify-guards.py --list` 每条锚点仍恰好命中一次、clippy `-D warnings`、`cargo fmt --check`。
// 为什么并成一族：这 6 个变体都是「替别人取/传」而不是「给我」——ContentRequest 按 cid 拉取、ShareTree/ShareFile 读写共享目录、
//   RelayFileOffer/RelayChunk 是单跳借道。它们共用同一批判据（丢帧必留痕、单跳限制、授权闸）。

/// 「谁能从我这里按 cid 取走这份内容」的判定内核 —— ADR-0019「拥有即授权」的**受众那一半**。
/// （`content::store::find_source` 只判"本机是否真持有完整字节"，它**不看请求方是谁**；
/// 把请求方纳入判据的就是这里。此前这段逻辑长在 `async` + 两道锁中间，所以那五条边界
/// 一条都没法单测 —— 同 `friend_accept_flush_decision` / `diag_event_from_send_result` /
/// `should_keep_peer` 三条先例的做法：把判定抽成纯函数，臂里只负责把事实取出来。）
///
/// 最容易写反的两格，都是**该拒**的那两格：
/// ① 内容行挂着群 id 但**那一行群已经不存在**（退群/删群）⇒ 不能因为"有个群 id"就放行；
/// ② 既不是好友、内容又没挂群 ⇒ 陌生人不能凭一个 cid 把别人的文件拉走。
pub(crate) fn content_serve_allowed(
    is_friend: bool,
    source_group_id: Option<&str>,
    group_members: Option<&[String]>,
    requester: &str,
) -> bool {
    if is_friend {
        return true;
    }
    match (source_group_id, group_members) {
        (Some(_), Some(members)) => members.iter().any(|m| m == requester),
        _ => false,
    }
}

#[cfg(test)]
mod content_serve_gate_tests {
    use super::content_serve_allowed;

    /// 好友那一臂不看群：内容没挂群 id 也照服务（1:1 补拉走的正是这条路）。
    #[test]
    fn friend_is_allowed_without_any_group() {
        assert!(content_serve_allowed(true, None, None, "p-b"));
    }

    /// 「群成员当种子」这一格（ADR-0019 里内容寻址的意义所在）：A→B 送达后，
    /// 没拿到的 C **不是 B 的好友**，但仍能从 B 拉 —— 只要 C 在内容所属群的成员表里。
    #[test]
    fn group_member_is_allowed_without_being_a_friend() {
        let members = ["p-a".to_string(), "p-b".to_string(), "p-c".to_string()];
        assert!(content_serve_allowed(false, Some("g-1"), Some(&members[..]), "p-c"));
    }

    /// 反面对照①：同一条内容、同一张成员表，**不在群里**的请求方必须被拒。
    /// （没有这条，上一条会因为"成员表整个没被读"而假绿。）
    #[test]
    fn stranger_in_another_group_is_denied() {
        let members = ["p-a".to_string(), "p-b".to_string()];
        assert!(!content_serve_allowed(false, Some("g-1"), Some(&members[..]), "p-z"));
    }

    /// 反面对照②：内容行挂着群 id，但**那一行群已经不在了** ⇒ 拒。
    /// 写反成 `unwrap_or(true)` 的话，删群/退群之后陌生人反而能取走内容。
    #[test]
    fn missing_group_row_is_denied() {
        assert!(!content_serve_allowed(false, Some("g-gone"), None, "p-c"));
    }

    /// 反面对照③：不是好友且内容没挂群（纯 1:1 的内容被陌生人按 cid 请求）⇒ 拒。
    #[test]
    fn non_friend_without_group_binding_is_denied() {
        assert!(!content_serve_allowed(false, None, None, "p-z"));
    }
}

/// 共享目录里"请求的这个相对路径"解析成真实文件；任何一步不可信就返回 `None`。
///
/// 审计 P2 #26：`canonicalize` 失败时**不许**退回词法路径再比 `starts_with` ——
/// 词法比较挡不住 `..` 与符号链接（那条兜底此前只靠下游 `is_file()` 拦住）。
/// 拿不到真实路径就当作越权（保守方向：最坏是共享目录暂不可用）。
fn resolve_shared_file(root: &std::path::Path, rel: &str) -> Option<std::path::PathBuf> {
    let canon_root = root.canonicalize().ok()?;
    let canon_full = root.join(rel).canonicalize().ok()?;
    if !canon_full.starts_with(&canon_root) || !canon_full.is_file() {
        return None;
    }
    Some(canon_full)
}

/// 「共享目录按路径发」在同一个服务队列里的 cid 前缀。
///
/// `ContentRequest` 与 `ShareFileRequest` 都是"替对端发文件"，共用同一条**每对端有界
/// 串行**队列：并发上限、去重、关停都只有一份实现。裸 `tokio::spawn` 那条旧写法没有任何
/// 闸门 —— 一个好友连发 N 个 `ShareFileRequest` 就能让本机并发做 N 次整文件哈希 + N 份发送。
const SHARE_CID_PREFIX: &str = "share:";

/// 启动（或复用）该对端的文件服务 worker。两条入口都先调它再 `submit`。
///
/// 为什么必须串行而不是并发：`pending_file_accept` 只按 `transfer_id` 单键登记，同一对端
/// 并发多单会互相挤掉登记（2026-10-13 真机第 7 条）。
pub(crate) fn ensure_serve_worker(state: &Arc<AppState>, peer_id: &str) {
    let fs = state.file_service.clone();
    if fs.has_worker(peer_id) {
        return;
    }
    let exec_state = state.clone();
    fs.start_worker(peer_id, move |job| {
        let st = exec_state.clone();
        async move {
            // ★ 1:1 在途闸门（判据⑩ 主修的另一半）：这条服务队列自己只按 peer 串行，
            // 而 outbox 补发（`commands::flush_pending_files`）是另一套按 peer 的闸 —— 两道闸
            // 彼此看不见 ⇒ 同一个 `(transfer_id, peer)` 可以同时有两个发送任务，
            // 第二个的取消槽位登记会顶掉第一个的 `Sender` ⇒ 假"用户取消" ⇒ 墓碑挡死真 `done`。
            // 这一格排在**两个分支之前**：`share:`（直发或借道中继）与 ContentRequest 回发
            // 共用同一个键 ⇒ 无论走哪条，同一单同一收件人只许一个在途任务。
            //
            // 抢不到 = **本轮跳过**，不写台账、不发 `file-failed`、不算取消：
            // 那一单此刻真的有人在发（不是"发不出去"）。对端那边由它自己的
            // `ContentRequest` 重试节奏（`content/policy.rs` 的 attempts / `next_attempt_at`）
            // 再来一次，不会因此永远拿不到内容。
            let Some(_inflight) = crate::state::FileSendGate::try_acquire(
                &st.file_send_inflight,
                crate::network::file::file_peer_key(&job.transfer_id, &job.peer_id),
            ) else {
                st.logger.info(
                    "share",
                    format!(
                        "code=SEND_ALREADY_IN_FLIGHT transfer={} peer={} —— 该单已有在途发送任务（outbox 补发那一侧），本轮跳过",
                        job.transfer_id, job.peer_id
                    ),
                );
                return;
            };
            if job.cid.starts_with("archive:") {
                let event_id = job.cid.trim_start_matches("archive:");
                let archive_name = job
                    .display_name
                    .clone()
                    .unwrap_or_else(|| job.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "shared.zip".into()));
                let result = if st.has_link(&job.peer_id).await {
                    crate::network::file::send_file_from_path_for_archive(
                        &st, &job.peer_id, &job.transfer_id, job.path.clone(),
                        archive_name.clone(),
                        event_id.to_string(),
                    ).await.map_err(|e| {
                        if e.cancelled {
                            return crate::logging::FAIL_CODE_FILE_SEND_CANCELLED.to_string();
                        }
                        st.logger.error(
                            "share",
                            format!(
                                "code={} transfer={} peer={} —— 归档直发失败: {}",
                                crate::logging::FAIL_CODE_FILE_SEND_SHARE_FAILED, job.transfer_id, job.peer_id, e.message
                            ),
                        );
                        crate::logging::FAIL_CODE_FILE_SEND_SHARE_FAILED.to_string()
                    })
                } else {
                    crate::network::file::send_archive_via_relay(
                        &st, &job.peer_id, &job.transfer_id, job.path.clone(), archive_name.clone(), event_id.to_string(),
                    ).await
                };
                if let Err(reason) = result {
                    let cancelled = reason == crate::logging::FAIL_CODE_FILE_SEND_CANCELLED;
                    let in_flight = reason == crate::logging::FAIL_CODE_FILE_SEND_ALREADY_IN_FLIGHT;
                    st.logger.warn("share", format!("code=SHARE_ARCHIVE_SEND_FAILED event={event_id} reason={reason}"));
                    if !in_flight {
                        let status = if cancelled { "cancelled" } else { "failed" };
                        let archive_size = std::fs::metadata(&job.path).map(|m| m.len()).unwrap_or(0);
                        {
                            let dbc = st.db.lock().unwrap_or_else(|e| e.into_inner());
                            if let Err(e) = db::upsert_transfer(
                                &dbc, &job.transfer_id, &job.peer_id, &archive_name, archive_size,
                                "send", status, None, 0.0,
                            ) {
                                crate::logging::log_write_failure(&st.logger, "upsert_transfer", e);
                            }
                            if let Err(e) = db::share_archive::fail_owner_event(
                                &dbc, event_id, status, db::now_ms(),
                            ) {
                                crate::logging::log_write_failure(&st.logger, "fail_owner_event", e);
                            }
                        }
                        if cancelled {
                            let _ = st.app.emit("file-cancelled", &job.transfer_id);
                        } else {
                            let _ = st.app.emit(
                                "file-failed",
                                &FileFailedInfo {
                                    transfer_id: job.transfer_id.clone(),
                                    reason,
                                    peer_id: job.peer_id.clone(),
                                },
                            );
                        }
                    }
                }
                let _ = std::fs::remove_file(&job.path);
                st.active_share_archives
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&job.path);
            } else if job.cid.starts_with(SHARE_CID_PREFIX) {
                // 共享目录：有直连走直传，没有则借一跳中继（与旧臂逐字同一条判据）。
                let result: Result<(), String> = if st.has_link(&job.peer_id).await {
                    crate::network::file::send_file_from_path(
                        &st,
                        &job.peer_id,
                        &job.transfer_id,
                        job.path.clone(),
                    )
                    .await
                    .map_err(|e| {
                        // 5.15.40：直连这一支以前 `.map_err(|e| e.message)` —— `SendFileError`
                        // 自己的**取消标记**（`cancelled`）被丢掉了，于是"用户取消"走到同一个
                        // 失败分支里发 `file-failed`（界面把"我取消的"显示成"失败了"）。
                        // 现在按标记分流：取消发码、其余发码 + 原文进日志（`message` 是散文，
                        // 直连发送链自己的文案表是另一件事，不在这条共享 worker 里改）。
                        if e.cancelled {
                            return crate::logging::FAIL_CODE_FILE_SEND_CANCELLED.to_string();
                        }
                        st.logger.error(
                            "share",
                            format!(
                                "code={} transfer={} peer={} —— 直发失败: {}",
                                crate::logging::FAIL_CODE_FILE_SEND_SHARE_FAILED, job.transfer_id, job.peer_id, e.message
                            ),
                        );
                        crate::logging::FAIL_CODE_FILE_SEND_SHARE_FAILED.to_string()
                    })
                } else {
                    crate::network::file::send_file_via_relay(
                        &st,
                        &job.peer_id,
                        &job.transfer_id,
                        job.path.clone(),
                    )
                    .await
                };
                match result {
                    Ok(()) => st.logger.info(
                        "share",
                        format!(
                            "共享文件已发出 transfer={} peer={}",
                            job.transfer_id, job.peer_id
                        ),
                    ),
                    Err(reason) => {
                        // ★ 5.15.38：**取消不是失败**。取消自己已经有终态与气泡（`cancel_terminal`
                        // 那条链），再发一条 `file-failed` 会把用户刚取消的那条翻成"失败"，
                        // 正是既有守卫 `guards:用户取消不得记成失败` 在防的形状。
                        // 判据看**码**不看文案（`relay_push.rs` 那一族已经全部发码）。
                        let cancelled = reason == crate::logging::FAIL_CODE_FILE_SEND_CANCELLED;
                        // 「已在途」是第三种、也不是失败：这一趟一个字节都没发出去，而同一单的另一个
                        // 任务正在发（判据⑩ 的跳过出口，走的是 `FileSendGate` 抢不到那条路）。
                        // 这里要是发 `file-failed`，界面就会把"正在传"翻成"失败"——同一条链上第二次
                        // 把别人的进展写成结局，正是这次要修的那类毛病。
                        let in_flight =
                            reason == crate::logging::FAIL_CODE_FILE_SEND_ALREADY_IN_FLIGHT;
                        st.logger.warn(
                            "share",
                            format!(
                                "共享文件发送{} transfer={} peer={}: {reason}",
                                if cancelled {
                                    "已取消"
                                } else if in_flight {
                                    "跳过（已在途）"
                                } else {
                                    "失败"
                                },
                                job.transfer_id,
                                job.peer_id
                            ),
                        );
                        if !cancelled && !in_flight {
                            let _ = st.app.emit(
                                "file-failed",
                                &FileFailedInfo {
                                    transfer_id: job.transfer_id.clone(),
                                    reason,
                                    peer_id: job.peer_id.clone(),
                                },
                            );
                        }
                    }
                }
            } else if let Some(group_id) = job.group_id.clone() {
                // 群维度内容：只走 GroupFileOffer(scope=todo)，绝不落到下面的 1:1 分支。
                match crate::network::file::send_group_file_pull_at(
                    &st,
                    &job.peer_id,
                    &group_id,
                    &job.transfer_id,
                    job.path.clone(),
                    &job.cid,
                )
                .await
                {
                    Ok(()) => st.logger.info(
                        "content",
                        format!(
                            "code=GROUP_PULL_SERVED cid={} -> {} group={}",
                            job.cid, job.peer_id, group_id
                        ),
                    ),
                    Err(e) => st.logger.warn(
                        "content",
                        format!(
                            "code=GROUP_PULL_FAILED cid={} from={} group={}: {e}",
                            job.cid, job.peer_id, group_id
                        ),
                    ),
                }
            } else {
                // ⚠️ legacy 路径：普通 1:1 内容（单聊图片/文件）仍走这里。
                // 群维度已在上面分流；这道判断是"群 cid 不得进单聊"的结构性保证，
                // 不要把它合并回一个无条件分支。
                match crate::network::file::send_file_from_path_at(
                    &st,
                    &job.peer_id,
                    &job.transfer_id,
                    job.path.clone(),
                    job.from_seq,
                    job.from_bytes,
                )
                .await
                {
                    Ok(()) => st.logger.info(
                        "content",
                        format!(
                            "已按 ContentRequest 回发内容 cid={} -> {}",
                            job.cid, job.peer_id
                        ),
                    ),
                    Err(e) => st.logger.warn(
                        "content",
                        format!(
                            "ContentRequest 服务失败 cid={} from={}: {e:?}",
                            job.cid, job.peer_id
                        ),
                    ),
                }
            }
        }
    });
}

async fn handle_share_and_relay_messages(state: &Arc<AppState>, peer_id: &str, msg: Message) {    // 这层 match 与原函数里的同一层（臂仍是 8 格缩进 ⇒ 逐字未改）。
    // `_ => {}` 不是吞消息：调用方只在命中本族变体时才把 msg 交进来。
    match msg {
        Message::ContentRequest {
            from,
            cid,
            transfer_id,
            from_seq,
            from_bytes,
            ..
        } => {
            if from != peer_id {
                return;
            }
            let source = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                crate::content::store::find_source(&dbc, &cid)
                    .ok()
                    .flatten()
            };
            let Some((_owner, group_id, path)) = source else {
                state.logger.info(
                    "content",
                    format!("ContentRequest：本机没有该内容 cid={cid}"),
                );
                return;
            };
            // 授权：是好友，**或** 是该内容所属群的成员 —— 群聊里 A→B 成功后，
            // 没拿到的 C 可以从已收完的 B 拉（B 是种子，内容寻址的意义所在）。
            // 判据本体在 `content_serve_allowed`（纯函数 ⇒ 五条边界都有单测）；这里只把事实取出来。
            let (allowed, requester_in_group) = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                let is_friend = db::get_friend(&dbc, &from).is_some();
                let members = group_id
                    .as_deref()
                    .and_then(|g| db::get_group(&dbc, g).map(|grp| grp.members));
                let requester_in_group = members
                    .as_deref()
                    .is_some_and(|m| m.iter().any(|x| x == &from));
                let allowed = content_serve_allowed(
                    is_friend, group_id.as_deref(), members.as_deref(), &from,
                );
                (allowed, requester_in_group)
            };
            if !allowed {
                state.logger.warn(
                    "content",
                    format!("ContentRequest：请求方无权限，拒绝服务 cid={cid} from={from}"),
                );
                return;
            }
            // 群维度内容**绝不**走 1:1 回程：1:1 的 FileDone 会在请求方落一条
            // `conv_id = 服务成员` 的消息，群任务图片冒到单聊的根就在这里。
            // 路由只由这个纯函数决定，worker 不存在"群 cid 还能走单聊"的分支。
            let route = content_pull_route(group_id.as_deref(), requester_in_group);
            if route == ContentPullRoute::Refuse {
                state.logger.warn(
                    "content",
                    format!(
                        "ContentRequest：群维度内容但请求方不在群名册，拒绝服务 cid={cid} from={from}"
                    ),
                );
                return;
            }
            let transfer_id = match route {
                // 群维度：新 transfer_id ⇒ 对端从 0 字节起收，避免把残留 .part 当续传前缀。
                ContentPullRoute::GroupFile => format!("pull-{}", uuid::Uuid::new_v4()),
                // 单聊：沿用原 transfer_id（接收端才找得到 <tid>.part），并从已收字节起发。
                ContentPullRoute::SingleChatFile if transfer_id.is_empty() => {
                    format!("refetch-{}", uuid::Uuid::new_v4())
                }
                ContentPullRoute::SingleChatFile => transfer_id,
                ContentPullRoute::Refuse => unreachable!(),
            };
            // ⚠️ 不在这个臂里 await 整条握手（2026-10-13 真机第 7 条的自死锁）：
            // `send_file_from_path_at` 发完 FileOffer 要等对端的 FileAccept/FileReject，
            // 而那一帧正是由**这条被本函数堵住的 reader 循环**读回来的 ⇒ 每次必走满 15 秒，
            // 期间同链路群聊/单聊/心跳全部进不来。改成投给"每对端一个有界串行队列"：
            // 同一对端仍一次一单 ⇒ `pending_file_accept` 那个只按 transfer_id 登记的单键
            // 不会被并发踩到，但应答读得到 ⇒ 这条路径第一次能真正成功。
            ensure_serve_worker(state, &from);
            let fs = state.file_service.clone();
            match fs.submit(FileServeJob {
                cid: cid.clone(),
                peer_id: from.clone(),
                transfer_id: transfer_id.clone(),
                path: std::path::PathBuf::from(&path),
                from_seq,
                from_bytes,
                // 只有 GroupFile 路由才会带群维度；其余一律 None（1:1 走既有 legacy 路径）。
                group_id: match route {
                    ContentPullRoute::GroupFile => group_id.clone(),
                    _ => None,
                },
                display_name: None,
            }) {
                // Merged（同 cid 已在队里）也走这一支：不重复服务是设计，静默即可
                ServeTicket::Accepted | ServeTicket::Merged => {}
                // 队列满：**必须留痕**，因为"这条请求这一轮没被服务"只能靠这行看见；
                // 重投路径是既有的（请求方退避 + 心跳机会，见 `handle_identity.rs` 心跳臂）。
                ServeTicket::RejectedFull => {
                    if log_throttled("content_serve_full", 5_000) {
                        // 带上当前深度：这条日志就是"队列确实有界"的现场读数（否则只能靠读代码相信它）
                        let depth = fs.queued_len(&from);
                        state.logger.warn(
                            "content",
                            format!(
                                "ContentRequest 服务队列已满（每对端上限 {FILE_SERVICE_QUEUE_CAP}，当前深度 {depth}），本轮不服务、留给重投 cid={cid} from={from}"
                            ),
                        );
                    }
                }
            }
        }
        Message::ShareTreeRequest {
            request_id,
            from,
            to: _to,
            path,
            offset,
        } => {
            // 定向中继已在 handle_message 顶部处理（不是给我的帧不会走到这里）。
            if from == state.device_id {
                return;
            }
            // 双好友判定（2026-09-19 自审 P1#4）：`from` 是**自报字段** —— 单查它，
            // 一个好友可以冒用另一个好友的 id 浏览别人的共享目录。也不能简单收紧成
            // from==peer_id：借一跳中继的合法帧到达时 peer 是转投邻居而非原 requester。
            // 残余风险（接受并记录）：中继好友 M 可以转发 from=他人 的请求，
            // 但 M 本身已通过 4.22.9 的中继授权闸，且处于 LAN 信任模型内。
            let allowed = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                db::get_friend(&dbc, &from).is_some() && db::get_friend(&dbc, peer_id).is_some()
            };
            if !allowed {
                return;
            }
            let legacy_tree = path.is_none();
            let requested_path = path.unwrap_or_default();
            let requested_offset = if legacy_tree { 0 } else { offset.unwrap_or_default() };
            let (entries, truncated, response_path) = {
                let share = state
                    .share_dir
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                match share {
                    Some(dir) => {
                        // 递归遍历是同步文件系统调用，必须离开 tokio worker（10-22 审计 R-21）：
                        // 这段跑在 reader_loop 所在的那个 worker 上，共享目录里项数一多就是**秒级**
                        // 占住它，而同一个 worker 上还挂着别的链路的入站帧读取 —— 表现是"有人来浏览
                        // 我的共享目录时，整个 App 的消息一起顿一下"。
                        // `share_dir` 的守卫在 clone 之后就已经释放，这里不跨 await 持任何锁。
                        let walk_path = requested_path.clone();
                        let walk_offset = requested_offset;
                        let legacy = legacy_tree;
                        match tokio::task::spawn_blocking(move || {
                            if legacy {
                                let tree = file::walk_share_dir(Path::new(&dir));
                                (tree.entries, tree.truncated, String::new())
                            } else {
                                let tree = file::list_share_dir(Path::new(&dir), &walk_path, walk_offset);
                                (tree.entries, tree.truncated, walk_path)
                            }
                        })
                            .await
                        {
                            Ok(tree) => {
                                let (entries, truncated, response_path) = tree;
                                if truncated {
                                    // 本页仍有下一页；前端按 offset 继续取，不能把“还有”误读成“总共只有这些”。
                                    state.logger.warn(
                                        "share",
                                        format!(
                                            "code=SHARE_TREE_TRUNCATED entries={} limit={} offset={} from={from} —— 共享目录本层还有下一页",
                                            entries.len(),
                                            file::SHARE_TREE_MAX_ENTRIES,
                                            requested_offset
                                        ),
                                    );
                                }
                                (entries, truncated, response_path)
                            }
                            Err(e) => {
                                state.logger.warn(
                                    "share",
                                    format!("code=SHARE_TREE_WALK_FAILED err={e} —— 本次共享目录树按空处理"),
                                );
                                (Vec::new(), false, requested_path)
                            }
                        }
                    }
                    None => (Vec::new(), false, requested_path),
                }
            };
            let resp = Message::ShareTreeResponse {
                request_id,
                from: state.device_id.clone(),
                to: Some(from.clone()),
                entries,
                truncated,
                path: response_path,
                offset: if legacy_tree { None } else { Some(requested_offset) },
            };
            // 有直连直接回；没有则借一跳中继送回（与请求路径对称）。
            if state.has_link(&from).await {
                let _ = try_send(state, &from, &resp).await;
            } else {
                // 邻居接住数不用：请求方自己有 10s 超时兜底，那边才是它的失败证据。
                let _ = relay_send_to_neighbors(state, &from, &resp).await;
            }
        }
        Message::ShareTreeResponse {
            request_id,
            entries,
            truncated,
            path,
            offset,
            ..
        } => {
            if let Some(tx) = state
                .pending_share_tree
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&request_id)
            {
                // 连“还有下一页”与页偏移一起交出去：命令层原样回给前端。
                let _ = tx.send((entries, truncated, path, offset));
            }
        }
        Message::ShareFileRequest {
            transfer_id,
            from,
            path,
            to: _to,
        } => {
            // 定向中继已在 handle_message 顶部处理。
            if from == state.device_id {
                return;
            }
            // 双好友判定，同 ShareTreeRequest（自审 P1#4）：`from` 自报可伪造，
            // 下载别人共享目录的文件必须「声称的 requester 是我的好友」**且**
            // 「提出这条链路的对端也是我的好友」（中继链两跳都在信任圈内）。
            let allowed = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                db::get_friend(&dbc, &from).is_some() && db::get_friend(&dbc, peer_id).is_some()
            };
            if !allowed {
                return;
            }
            let share = state
                .share_dir
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let Some(root) = share else { return };
            let root = PathBuf::from(root);
            let Some(canon_full) = resolve_shared_file(&root, &path) else {
                return;
            };
            // 本地提示：对端请求下载你的共享文件（聊天信息内简约系统消息）。
            // ⚠️ 措辞必须是「请求下载」而不是「下载了」：这条插入发生在**推第一个分片之前**，
            // 而中继发送此刻起还没任何成功证据（审计 A1）。写成完成时态就是一句可能被证伪的
            // 陈述句，用户会据此以为文件已经给出去了。
            let file_name = path
                .rsplit('/')
                .next()
                .map(|s| s.to_string())
                .unwrap_or_else(|| path.clone());
            let from_name = resolve_nickname(state, &from);
            // 入队（每对端有界串行）：同一 transfer_id 重复投递会被合并，队列满则留痕不服务。
            // 系统提示只在**受理之后**插一条 —— 否则连发 N 帧被拒的请求也能把聊天刷满。
            ensure_serve_worker(state, &from);
            match state.file_service.clone().submit(FileServeJob {
                cid: format!("{SHARE_CID_PREFIX}{transfer_id}"),
                peer_id: from.clone(),
                transfer_id: transfer_id.clone(),
                path: canon_full,
                from_seq: 0,
                from_bytes: 0,
                // 共享目录文件不是群维度内容，走既有 1:1 路径。
                group_id: None,
                display_name: None,
            }) {
                ServeTicket::Accepted | ServeTicket::Merged => {
                    crate::commands::insert_system_message(
                        state,
                        &from,
                        &format!("「{from_name}」请求下载你的文件「{file_name}」"),
                    );
                }
                ServeTicket::RejectedFull => {
                    if log_throttled("share_serve_full", 5_000) {
                        state.logger.warn(
                            "share",
                            format!(
                                "ShareFileRequest 服务队列已满（当前深度 {}），本轮不服务 transfer={transfer_id} from={from}",
                                state.file_service.queued_len(&from)
                            ),
                        );
                    }
                }
            }
        }
        Message::ShareArchivePlanRequest { request_id, from, to, path, format_version } => {
            if to != state.device_id || from == state.device_id || format_version != crate::protocol::SHARE_ARCHIVE_FORMAT { return; }
            let allowed = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                db::get_friend(&dbc, &from).is_some() && db::get_friend(&dbc, peer_id).is_some()
            };
            if !allowed { return; }
            let st = state.clone();
            let plan_from = from.clone();
            let peer = peer_id.to_string();
            let path = path.clone();
            let Ok(plan) = tokio::task::spawn_blocking(move || {
                crate::network::file::make_plan(&st, &plan_from, &peer, &path)
            }).await else { return };
            if plan.status == crate::protocol::ShareArchivePlanStatus::Complete {
                if let Some(root) = state.share_dir.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                    if let Some(full) = crate::network::file::share_archive::resolve_dir_pub(std::path::Path::new(&root), &plan.root_path) {
                        crate::network::file::retain_plan(state, plan.clone(), full.to_path_buf());
                    }
                }
            }
            let resp = Message::ShareArchivePlanResponse { request_id, from: state.device_id.clone(), to: from.clone(), plan };
            if state.has_link(&from).await { let _ = try_send(state, &from, &resp).await; }
            else { let _ = relay_send_to_neighbors(state, &from, &resp).await; }
        }
        Message::ShareArchivePlanResponse { request_id, from, to, plan } => {
            if to != state.device_id || from == state.device_id || plan.owner_id != from { return; }
            if let Some(tx) = state.pending_share_archive_plans.lock().unwrap_or_else(|e| e.into_inner()).remove(&request_id) {
                let _ = tx.send(plan);
            }
        }
        Message::ShareArchiveCommitRequest { plan_id, event_id, transfer_id, from, to, format_version } => {
            if to != state.device_id || from == state.device_id || format_version != crate::protocol::SHARE_ARCHIVE_FORMAT { return; }
            let allowed = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                db::get_friend(&dbc, &from).is_some() && db::get_friend(&dbc, peer_id).is_some()
            };
            if !allowed { return; }
            let st = state.clone();
            let relay_peer = peer_id.to_string();
            tokio::spawn(async move {
                crate::network::file::commit_archive(st, relay_peer, crate::protocol::ShareArchiveCommitRequest { plan_id, event_id, transfer_id, from, to, format_version }).await;
            });
        }
        Message::ShareArchiveCommitResponse { plan_id, transfer_id, from, to, accepted, error } => {
            if to != state.device_id { return; }
            if !accepted {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                if let Err(e) = db::share_archive::reject_downloader_event(
                    &dbc, &transfer_id, &from, db::now_ms(),
                ) {
                    crate::logging::log_write_failure(&state.logger, "reject_downloader_event", e);
                }
            }
            let _ = state.app.emit("share-archive-commit", &serde_json::json!({
                "planId": plan_id, "transferId": transfer_id, "from": from, "accepted": accepted, "error": error
            }));
        }
        Message::ShareDownloadReceipt { from, to, receipt } => {
            crate::network::file::handle_receipt(state, peer_id, &from, &to, &receipt).await;
        }
        Message::ShareReceiptAck { from, to, ack } => {
            crate::network::file::handle_ack(state, peer_id, &from, &to, &ack).await;
        }
        // ---- Gossip 广播 ----
        Message::RelayFileOffer {
            transfer_id,
            from,
            to,
            name,
            size,
            total_chunks,
            chunk_size,
            sealed_file_key,
            file_sha256,
            sticker,
            share_event_id,
        } => {
            handle_relay_file_offer(
                state,
                peer_id,
                transfer_id,
                from,
                to,
                name,
                size,
                total_chunks,
                chunk_size,
                sealed_file_key,
                file_sha256,
                sticker,
                share_event_id,
            )
            .await;
        }
        Message::RelayChunk {
            transfer_id,
            seq,
            data,
            from,
            to,
            ttl,
        } => {
            handle_relay_chunk(state, peer_id, transfer_id, seq, data, from, to, ttl).await;
        }
        // ---- 群密钥分发 ----
        _ => {}
    }
}


#[cfg(test)]
mod share_path_tests {
    use super::resolve_shared_file;

    /// 审计 P2 #26：共享目录 → 真实文件，越界/不存在/符号链接一律拒绝（不回退词法比较）。
    #[test]
    fn shared_path_resolution_refuses_escapes_and_falls_back_to_nothing() {
        let base = std::env::temp_dir().join(format!(
            "gosslan-share-path-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let root = base.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let inside = root.join("a.txt");
        std::fs::write(&inside, b"x").unwrap();
        let outside = base.join("outside.txt");
        std::fs::write(&outside, b"y").unwrap();

        assert!(resolve_shared_file(&root, "a.txt").is_some(), "目录内文件必须放行");
        assert!(
            resolve_shared_file(&root, "../outside.txt").is_none(),
            "`..` 越界必须拒绝"
        );
        assert!(
            resolve_shared_file(&root, "missing.txt").is_none(),
            "不存在的文件必须拒绝（canonicalize 失败 ⇒ 不回退词法）"
        );

        // 符号链接指向目录外：真实路径越界 ⇒ 拒绝。
        #[cfg(unix)]
        {
            let link = root.join("link.txt");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert!(
                resolve_shared_file(&root, "link.txt").is_none(),
                "指向目录外的符号链接必须拒绝"
            );
        }

        let _ = std::fs::remove_dir_all(&base);
    }
}
