// 中继文件传输（offer / chunk 落盘 / 收尾改名）
// 从 transport.rs 搬出：`include!` 回同一模块 ⇒ 模块路径、可见性、测试全名一字不变。
// 大文件拆分第二批，判据与顺序见 docs/large-file-split-plan.md。

/// 给**原始发送方**回一帧收尾回执（成功 / 具名失败都走这里）。
///
/// 门控与旧的可观测版一致：只有对方声明过 `CONTENT_FEATURE_FILE_RECEIPT` 才发 ——
/// 老端的 `GossipKind` 里没有这个变体，发了只会被整帧降级丢弃（`Message::Unknown`）。
///
/// 为什么成功、失败都发：成功是发送侧 `sent → done` 的唯一证据；失败让发送侧能撤回
/// 并说**具体原因**（`fail_code` 必须是 `logging::FAIL_CODE_*` 里的具名码，不许散文兜底）。
/// 回执本身丢了不算失败判据 —— 发送侧保持 `sent`，与老对端的行为一致。
pub(crate) async fn send_relay_file_receipt(
    state: &AppState,
    to: &str,
    payload: crate::protocol::FileRelayReceiptPayload,
) {
    let receipt_supported = state
        .peer_content_features
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(to)
        .is_some_and(|f| f & crate::protocol::CONTENT_FEATURE_FILE_RECEIPT != 0);
    if !receipt_supported {
        return;
    }
    let payload = match serde_json::to_string(&payload) {
        Ok(p) => p,
        Err(e) => {
            state.logger.error(
                "relay",
                format!("中继收尾回执序列化失败 to={to}：{e}"),
            );
            return;
        }
    };
    let payload_b64 = STANDARD.encode(payload.as_bytes());
    let mut env = {
        let gossip = state.gossip.lock().unwrap_or_else(|e| e.into_inner());
        gossip.build_envelope(
            &state.identity,
            &state.device_id,
            GossipKind::FileRelayReceipt,
            None,
            None,
            &payload_b64,
            db::now_ms(),
            0,
        )
    };
    env.encrypted = false;
    env.target = Some(to.to_string());
    env.sender_sig = state.identity.sign_b64(&env.signing_bytes());
    if state.has_link(to).await {
        let _ = try_send(state, to, &Message::Gossip { envelope: env }).await;
    } else {
        broadcast_gossip(state, env).await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_relay_file_offer(
    state: &Arc<AppState>,
    _peer_id: &str,
    transfer_id: String,
    from: String,
    to: String,
    name: String,
    size: u64,
    total_chunks: u32,
    chunk_size: u32,
    sealed_file_key: String,
    file_sha256: String,
    sticker: bool,
    share_event_id: Option<String>,
) {
    if to != state.device_id {
        return; // 中继节点无需重组，只转发切片
    }
    // 中继场景下 from 是**原始发送方**，peer_id 是上一跳邻居 —— 不再要求二者相等；
    // 由 relay_send_to_neighbors + 顶部定向中继保证帧只被转投给 to，且文件会话密钥
    // 只能用 from 的私钥解开（伪造 from 无法解封），因此这里是安全的。
    if from == state.device_id || total_chunks == 0 || size > i64::MAX as u64 {
        return;
    }
    // 接收名来自对端：直接换成 safe_file_name 的清洗结果（去控制/双向/零宽、折叠空白、
    // 按 UTF-8 字节截断并保住扩展名），后续落盘/台账/气泡都只用这份名字。
    let Some(name) = file::safe_file_name(&name) else {
        return;
    };
    let is_friend = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_friend(&dbc, &from).is_some()
    };
    if !is_friend {
        return;
    }
    // SHA-256 元数据格式校验（中继不解密不校验内容，仅最终接收方校验）
    if !file::valid_sha256_hex(&file_sha256) {
        return;
    }
    if let Some(event_id) = share_event_id.as_deref() {
        let valid = {
            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
            db::share_archive::event_by_id(&dbc, event_id).ok().flatten().is_some_and(|e|
                e.role == "downloader" && e.peer_id == from && e.transfer_id == transfer_id && e.status == "received")
        };
        if !valid { return; }
    }
    // E2EE：解封文件会话密钥（发送方用我方公钥封装）。中继节点不持有密钥；
    // 解封失败直接放弃——密文分片绝不落盘。
    let file_key = (|| {
        let sender_pub = resolve_effective_x25519(state, &from).ok().flatten()?;
        let shared = state.identity.dh(&sender_pub)?;
        let sealed = STANDARD.decode(&sealed_file_key).ok()?;
        crypto::open(&shared, &sealed).and_then(|k| k.try_into().ok())
    })();
    let Some(file_key) = file_key else {
        return;
    };
    // 幂等：重复的 RelayFileOffer（多邻居泛洪）不得覆盖已有会话状态
    //（file_key/expected_sha256/重组表都要保留），否则后续分片全部无处安放。
    //
    // 审计 SEC-05：中继接收也是入站资源，必须先过配额闸。`replacing` 走幂等分支
    //（同一个 transfer 重复 Offer 不重复占位）。
    let replacing = state
        .relay_file_keys
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&transfer_id);
    // 配额闸的判定先落成一个值、**再 await**：`InboundAdmission` 持有入站计数守卫
    // （!Send），把它带进 await 会让整个 reader_loop 不再是 Send（tokio::spawn 编译失败）。
    // `.err()` 在这里还会立刻丢掉 Ok 臂的守卫，正是我们要的。
    let quota_breach =
        file::admit_inbound(state, replacing, &transfer_id, &from, size).err();
    if let Some(breach) = quota_breach {
        // `admit_inbound` 已按 `code=RECV_QUOTA_EXCEEDED` 留痕；这里补一条**给界面的**
        // 失败（旧写法只 return：请求方界面停在"对方正在发送"，永远等不到结果）。
        // 载荷给**码**：以前这里是 `format!("{breach:?}")` —— 枚举的 Debug 是英文标识符
        // （`TooManyTransfers` 之类），既不是给用户的话，也会因为改个变体名而静默漂走。
        // `breach` 的本事（哪个上限、当时几个在收）留在日志里，与 `admit_inbound` 自己那句
        // `code=RECV_QUOTA_EXCEEDED kind=…` 用**同一个 token**。
        state.logger.warn(
            "file",
            format!(
                "code={} kind={breach:?} transfer={transfer_id} peer={from} size={size} —— 入站配额拒收",
                crate::logging::FAIL_CODE_RECV_QUOTA_EXCEEDED
            ),
        );
        let _ = state.app.emit(
            "file-failed",
            &FileFailedInfo {
                transfer_id: transfer_id.clone(),
                reason: crate::logging::FAIL_CODE_RECV_QUOTA_EXCEEDED.to_string(),
                peer_id: from.clone(),
            },
        );
        send_relay_file_receipt(
            state,
            &from,
            crate::protocol::FileRelayReceiptPayload {
                transfer_id: transfer_id.clone(),
                sha256: file_sha256.clone(),
                success: false,
                size,
                fail_code: Some(crate::logging::FAIL_CODE_RECV_QUOTA_EXCEEDED.to_string()),
            },
        )
        .await;
        return;
    }
    // 开好 `.part`（预分配、按 seq 落盘）。失败的两条出路都是**当场拒收**：
    // `chunk_size == 0` = 对端没声明分片尺寸（老版本），不声明就没法流式接收，
    // 而宁可可报错也不退回"整份进内存"—— 那条路就是 600MB 文件把手机撑死的入口。
    let dl = state
        .downloads_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    // `begin_reassemble` 要在**出锁之后**再判错误：Edition 2021 的 `if let` 会把 scrutinee
    // 的临时量（这里是 MutexGuard）留到整个块结束 ⇒ 直接写成 `if let Err(..) = 锁().方法()`
    // 就等于"在 relay 锁里 emit"，而这个文件上面的自订规则是"锁只圈住写库，emit 一律出锁再做"
    // （前端收到 file-failed 后的下一次 IPC 要抢同一把锁）。

    let began = {
        let mut relay = state.relay.lock().unwrap_or_else(|e| e.into_inner());
        relay.begin_reassemble(&transfer_id, &name, total_chunks, size, chunk_size, &dl)
    };
    if let Err(reject) = began {
        // 5.15.40：以前这里把 `Err(String)` 原样 emit —— 散文（"传输标识非法"/"版本过旧"）
        // 与 OS 原文都会上屏。现在码上屏、人话进日志（`RelayReject` 两个出口）。
        let _ = state.app.emit(
            "file-failed",
            &FileFailedInfo {
                transfer_id: transfer_id.clone(),
                reason: reject.code.to_string(),
                peer_id: String::new(),
            },
        );
        state.logger.warn(
            "file",
            format!(
                "code={} transfer={transfer_id} —— 拒收中继文件 offer：{}",
                reject.code, reject.detail
            ),
        );
        send_relay_file_receipt(
            state,
            &from,
            crate::protocol::FileRelayReceiptPayload {
                transfer_id: transfer_id.clone(),
                sha256: file_sha256.clone(),
                success: false,
                size,
                fail_code: Some(reject.code.to_string()),
            },
        )
        .await;
        return;
    }

    // 登记必须排在开单**成功之后**：失败路径（`chunk_size == 0` 的老端、非法 tid）若已经
    // 占了一条 `relay_file_keys`，那条记录不会有人释放，直到 1h 清扫 —— 而
    // `inbound_usage` 把这张表的**条数与字节**都算进全局入站配额 ⇒ 两条 8 GiB 的失败
    // Offer 就能让此后一小时所有入站文件被拒。重复 Offer 的幂等仍由 `or_insert_with` 保证。
    state
        .relay_file_keys
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(transfer_id.clone())
        .or_insert_with(|| crate::state::RelayFileReceive {
            file_key,
            expected_sha256: file_sha256,
            created_at: db::now_ms(),
            last_progress_at: 0,
            size,
        });
    {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = db::upsert_transfer(
            &dbc,
            &transfer_id,
            &from,
            &name,
            size,
            "receive",
            "active",
            None,
            0.0,
        ) {
            crate::logging::log_write_failure(&state.logger, "upsert_transfer", e);
        }
        if let Err(e) = db::set_transfer_sticker(&dbc, &transfer_id, sticker) {
            crate::logging::log_write_failure(&state.logger, "set_transfer_sticker", e);
        }
    }
    let _ = state.app.emit(
        "file-progress",
        &FileProgress {
            transfer_id,
            received: 0,
            total: size,
        },
    );
}

#[allow(clippy::too_many_arguments)] // 入队即转发上下文全量传递，打包结构体反而更难读
async fn handle_relay_chunk(
    state: &Arc<AppState>,
    requester: &str,
    transfer_id: String,
    seq: u32,
    data: String,
    from: String,
    to: String,
    ttl: u8,
) {
    // 三种结果的处理完全不同（忽略 / 判死 / 等下一片），见 `file_relay::ChunkOutcome`。
    use crate::file_relay::ChunkOutcome;
    if to == state.device_id {
        // 最终接收方：先解密（E2EE，密文不落盘），再交重组表去重/按 seq 落盘。
        // ⚠️ 不在这里做任何增量哈希：分片按到达顺序解密，可能重复（多邻居泛洪
        // 每条路径都送一份）、可能乱序（多中继路径时延不同）—— 按到达顺序喂哈希
        // 在去重/排序之前必然算错。完整性校验在重组完成后对组装出的明文一次性
        // 计算（2026-09-23 审计 1.8）。
        let bytes = {
            let keys = state
                .relay_file_keys
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let Some(rs) = keys.get(&transfer_id) else {
                return;
            };
            let Ok(sealed) = STANDARD.decode(&data) else {
                return;
            };
            let Some(bytes) = crypto::open_symmetric(&rs.file_key, &sealed) else {
                return;
            };
            bytes
        };
        // ⚠️ 整次重组调用交给**阻塞线程池**（INV-P34）。这一格比其它家更糟：完成那一片时
        // `add_chunk` 对整份 `.part` 做 `sync_all()`（见 `file_relay.rs` 里"改名之前必须 flush 到盘"
        // 那条注释），数百 MB 就是秒级，而它同时**攥着 relay 全局锁** —— 留在 async 路径上等于
        // 一边钉住一个 tokio worker（窗口命令与它同池），一边让别的传输的分片排队。
        // 状态机、错误出口、返回类型一字不改，只换执行线程。
        let completed = {
            let st = state.clone();
            let tid = transfer_id.clone();
            tokio::task::spawn_blocking(move || {
                let mut relay = st.relay.lock().unwrap_or_else(|e| e.into_inner());
                relay.add_chunk(&tid, seq, &bytes)
            })
            .await
            .unwrap_or_else(|e| {
                // 只可能在阻塞任务自己 panic 或线程池关停时走到这里。这份文件已经不可能
                // 补齐，所以落"判死"那一支（终态与形状不合法同一条出路：换源重取）。
                // 上面那句「分片形状不合法」的前缀因此会跟着一条内部错误 —— 措辞不准但结局真实，
                // 拆成第四支要动 `ChunkOutcome` 的枚举，这一轮不动它。
                ChunkOutcome::Rejected(format!("内部错误（非形状问题）：重组任务被线程池中断: {e}"))
            })
        };
        // 三种非完成结果各自的处理完全不同，所以按枚举分派（见 `file_relay::ChunkOutcome`）。
        let (name, expected_size, part_path) = match completed {
            ChunkOutcome::Complete { name, size, path } => (name, size, path),
            ChunkOutcome::Duplicate | ChunkOutcome::Unknown => return,
            ChunkOutcome::Partial {
                received_bytes,
                total_bytes,
            } => {
                // 进度必须报（否则整单停在 0%），但**每秒最多一条**：BLE 上 4KiB 一片，
                // 几百 KB 的文件就是上万片，逐片 emit 会把"正在收文件"变成"界面卡顿"。
                // 判据与更新都在锁内，emit 出锁再做（INV-P25：状态锁内不 emit）。
                let now = db::now_ms();
                let announce = {
                    let mut keys = state
                        .relay_file_keys
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    match keys.get_mut(&transfer_id) {
                        Some(rs) if now - rs.last_progress_at >= 1_000 => {
                            rs.last_progress_at = now;
                            true
                        }
                        _ => false,
                    }
                };
                if announce {
                    let _ = state.app.emit(
                        "file-progress",
                        &FileProgress {
                            transfer_id,
                            received: received_bytes,
                            total: total_bytes,
                        },
                    );
                }
                return;
            }
            ChunkOutcome::Rejected(reason) => {
                // 对端声明的形状自相矛盾 ⇒ 这一单当场判死。`.part` 已由 Reassembly 删掉，
                // 这里只负责落库 + 说给人听（静默消失 = 前端永久卡 X%，审计 A2 那条老账）。
                // 不重写 `upsert_transfer`：offer 到达时那行已经带着 name/size 落过库了，
                // 这里要的是"把仍 active 的行推进到 failed"，正是 `mark_transfer_failed_if_active`。
                let session = {
                    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                    if let Err(e) = db::mark_transfer_failed_if_active(&dbc, &transfer_id) {
                        crate::logging::log_write_failure(&state.logger, "mark_transfer_failed_if_active", e);
                    }
                    // 回执要带 offer 里那个期望摘要/尺寸 —— 必须在摘掉会话之前读出来。
                    state
                        .relay_file_keys
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&transfer_id)
                        .map(|rs| (rs.expected_sha256, rs.size))
                };
                state.logger.warn(
                    "file",
                    format!(
                        "code={} transfer={transfer_id} peer={from} —— 中继分片形状不合法：{reason}",
                        crate::logging::FAIL_CODE_FILE_RELAY_BAD_CHUNK
                    ),
                );
                let _ = state.app.emit(
                    "file-failed",
                    &FileFailedInfo {
                        transfer_id: transfer_id.clone(),
                        reason: crate::logging::FAIL_CODE_FILE_RELAY_BAD_CHUNK.to_string(),
                        peer_id: from.clone(),
                    },
                );
                let (sha256, size) = session.unwrap_or_default();
                send_relay_file_receipt(
                    state,
                    &from,
                    crate::protocol::FileRelayReceiptPayload {
                        transfer_id: transfer_id.clone(),
                        sha256,
                        success: false,
                        size,
                        fail_code: Some(crate::logging::FAIL_CODE_FILE_RELAY_BAD_CHUNK.to_string()),
                    },
                )
                .await;
                return;
            }
        };
        {
            // 重组结束（无论成败）：会话状态一次性收走，不留"半拆"的中间态。
            let rs = state
                .relay_file_keys
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&transfer_id);
            // `rs` 为空只可能是回收器抢先摘走了（TTL 到点），此时没有任何依据可以
            // 宣称这份文件可信 ⇒ 判失败。**不许**沿用旧的"跳过校验照样落盘"。
            let Some(rs) = rs else {
                let _ = std::fs::remove_file(&part_path);
                {
                    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                    if let Err(e) = db::upsert_transfer(
                        &dbc,
                        &transfer_id,
                        &from,
                        &name,
                        expected_size,
                        "receive",
                        "failed",
                        None,
                        0.0,
                    ) {
                        crate::logging::log_write_failure(&state.logger, "upsert_transfer", e);
                    }
                }
                let _ = state.app.emit(
                    "file-failed",
                    &FileFailedInfo {
                        transfer_id: transfer_id.clone(),
                        reason: crate::logging::FAIL_CODE_FILE_RELAY_STATE_EXPIRED.to_string(),
                        peer_id: String::new(),
                    },
                );
                // 会话已被回收 ⇒ 拿不到期望摘要；失败码本身仍是具名的。
                send_relay_file_receipt(
                    state,
                    &from,
                    crate::protocol::FileRelayReceiptPayload {
                        transfer_id: transfer_id.clone(),
                        sha256: String::new(),
                        success: false,
                        size: expected_size,
                        fail_code: Some(
                            crate::logging::FAIL_CODE_FILE_RELAY_STATE_EXPIRED.to_string(),
                        ),
                    },
                )
                .await;
                return;
            };
            // 尺寸：声明与实际落盘必须一致（分片形状已在 add_chunk 判过，这里是最后一道）
            let on_disk = std::fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
            if on_disk != expected_size {
                let _ = std::fs::remove_file(&part_path);
                {
                    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                    if let Err(e) = db::upsert_transfer(
                        &dbc,
                        &transfer_id,
                        &from,
                        &name,
                        expected_size,
                        "receive",
                        "failed",
                        None,
                        0.0,
                    ) {
                        crate::logging::log_write_failure(&state.logger, "upsert_transfer", e);
                    }
                }
                let _ = state.app.emit(
                    "file-failed",
                    &FileFailedInfo {
                        transfer_id: transfer_id.clone(),
                        reason: crate::logging::FAIL_CODE_FILE_RELAY_SIZE_MISMATCH.to_string(),
                        peer_id: String::new(),
                    },
                );
                send_relay_file_receipt(
                    state,
                    &from,
                    crate::protocol::FileRelayReceiptPayload {
                        transfer_id: transfer_id.clone(),
                        sha256: rs.expected_sha256.clone(),
                        success: false,
                        size: expected_size,
                        fail_code: Some(
                            crate::logging::FAIL_CODE_FILE_RELAY_SIZE_MISMATCH.to_string(),
                        ),
                    },
                )
                .await;
                return;
            }
            // 文件级完整性：**流式**算 SHA-256（边读边算，峰值只有一个读缓冲）。
            // 分片按到达顺序解密时可能重复（多邻居泛洪）也可能乱序（多路径时延不同），
            // 所以哈希只能在字节归位后整体算一次（2026-09-23 审计 1.8）。
            // ⚠️ 这次整份哈希交给阻塞线程池（INV-P34）：实测流式 SHA-256 ≈ 1 GB/s，
            // 3 GB 就是约 3 秒钉住一个 tokio worker，而所有 async 开窗命令排在同一个池里。
            let hashed = {
                let p = part_path.clone();
                tokio::task::spawn_blocking(move || file::sha256_file_hex(&p))
                    .await
                    .map_err(|e| relay_hash_task_abort(state, &transfer_id, &from, &e))
                    .and_then(|r| r.map_err(|e| relay_hash_read_failed(state, &transfer_id, &from, &e)))
            };
            let actual_hex = match hashed {
                Ok(hex) => hex,
                Err(reason) => {
                    let _ = std::fs::remove_file(&part_path);
                    {
                        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                        if let Err(e) = db::upsert_transfer(
                            &dbc,
                            &transfer_id,
                            &from,
                            &name,
                            expected_size,
                            "receive",
                            "failed",
                            None,
                            0.0,
                        ) {
                            crate::logging::log_write_failure(&state.logger, "upsert_transfer", e);
                        }
                    }
                    let _ = state.app.emit(
                        "file-failed",
                        &FileFailedInfo {
                            transfer_id: transfer_id.clone(),
                            reason: reason.clone(),
                            peer_id: String::new(),
                        },
                    );
                    send_relay_file_receipt(
                        state,
                        &from,
                        crate::protocol::FileRelayReceiptPayload {
                            transfer_id: transfer_id.clone(),
                            sha256: rs.expected_sha256.clone(),
                            success: false,
                            size: expected_size,
                            fail_code: Some(reason),
                        },
                    )
                    .await;
                    return;
                }
            };
            if !actual_hex.eq_ignore_ascii_case(&rs.expected_sha256) {
                let _ = std::fs::remove_file(&part_path);
                {
                    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                    if let Err(e) = db::upsert_transfer(
                        &dbc,
                        &transfer_id,
                        &from,
                        &name,
                        expected_size,
                        "receive",
                        "failed",
                        None,
                        0.0,
                    ) {
                        crate::logging::log_write_failure(&state.logger, "upsert_transfer", e);
                    }
                    // 统一状态：校验失败 ⇒ Rejected（换源重取是唯一出路）。
                    let _ = crate::content::store::record_failure(
                        &dbc,
                        &rs.expected_sha256,
                        &from,
                        crate::content::model::Direction::Receive,
                        crate::content::model::FailReason::HashMismatch,
                        db::now_ms(),
                    );
                }
                let _ = state.app.emit(
                    "file-failed",
                    &FileFailedInfo {
                        transfer_id: transfer_id.clone(),
                        reason: crate::error_codes::FILE_INTEGRITY_FAILED.to_string(),
                        peer_id: String::new(),
                    },
                );
                send_relay_file_receipt(
                    state,
                    &from,
                    crate::protocol::FileRelayReceiptPayload {
                        transfer_id: transfer_id.clone(),
                        sha256: rs.expected_sha256.clone(),
                        success: false,
                        size: expected_size,
                        fail_code: Some(crate::error_codes::FILE_INTEGRITY_FAILED.to_string()),
                    },
                )
                .await;
                return;
            }
            // 校验已过 ⇒ 内容指纹就是这个已确证的 sha256，不再重算一遍整份文件。
            let cid = rs.expected_sha256;
            // ⚠️ 落盘（rename，跨卷时退化为整份 copy + remove）交给阻塞线程池（INV-P34）：
            // 与上面那格同一条根因，跨卷时它比哈希更慢（GB 级复制）。
            let moved = {
                let st = state.clone();
                let nm = name.clone();
                let pp = part_path.clone();
                tokio::task::spawn_blocking(move || move_received_file(&st, &nm, &pp))
                    .await
                    .unwrap_or_else(|e| {
                        state.logger.error(
                            "file",
                            format!(
                                "code={} transfer={transfer_id} peer={from} —— 中继落盘任务被线程池中断: {e}",
                                crate::logging::FAIL_CODE_FILE_RELAY_TASK_ABORTED
                            ),
                        );
                        Err(crate::logging::FAIL_CODE_FILE_RELAY_TASK_ABORTED.to_string())
                    })
            };
            let path = match moved {
                Ok(path) => path,
                Err(reason) => {
                    {
                        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                        if let Err(e) = db::upsert_transfer(
                            &dbc,
                            &transfer_id,
                            &from,
                            &name,
                            expected_size,
                            "receive",
                            "failed",
                            None,
                            0.0,
                        ) {
                            crate::logging::log_write_failure(&state.logger, "upsert_transfer", e);
                        }
                    }
                    let _ = state.app.emit(
                        "file-failed",
                        &FileFailedInfo {
                            transfer_id: transfer_id.clone(),
                            reason: reason.clone(),
                            peer_id: from.clone(),
                        },
                    );
                    send_relay_file_receipt(
                        state,
                        &from,
                        crate::protocol::FileRelayReceiptPayload {
                            transfer_id: transfer_id.clone(),
                            sha256: cid.clone(),
                            success: false,
                            size: expected_size,
                            fail_code: Some(reason),
                        },
                    )
                    .await;
                    return;
                }
            };
            let path_str = path.to_string_lossy().to_string();
            let archive_event = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                db::share_archive::event_by_transfer(&dbc, &transfer_id, "downloader").ok().flatten()
                    .filter(|e| e.peer_id == from)
            };
            if archive_event.is_some() {
                {
                    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                    if let Err(e) = db::upsert_transfer(
                        &dbc,
                        &transfer_id,
                        &from,
                        &name,
                        expected_size,
                        "receive",
                        "done",
                        Some(path_str.as_str()),
                        1.0,
                    ) {
                        crate::logging::log_write_failure(&state.logger, "upsert_transfer", e);
                    }
                    if let Err(e) = crate::content::store::record_local(
                        &dbc,
                        &cid,
                        &from,
                        None,
                        &name,
                        expected_size,
                        crate::content::model::Direction::Receive,
                        &path_str,
                        db::now_ms(),
                    ) {
                        crate::logging::log_write_failure(&state.logger, "record_local", e);
                    }
                }
                let _ = crate::network::file::share_archive::complete_archive_receive(
                    state, &transfer_id, &from, name, expected_size, std::path::Path::new(&path_str),
                ).await;
                return;
            }
            // 昵称在**取 db 锁之前**解析（计划里的"昵称在取锁前解析"）：
            // `resolve_nickname` 内部自己会取一次 db 锁（查好友表），而 `Mutex` 不可重入 ——
            // 在持有 db 锁时调它会死锁。这就是原来"落库 → drop(dbc) → 解析昵称 → 再取锁 →
            // 投影"这条链路的由来，也正是它让落库与投影**没法落在同一个事务里**的原因。
            // 提前到锁外解析，两件事就能一起原子完成。
            let nm = resolve_nickname(state, &from);
            let rec = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                if let Err(e) = db::upsert_transfer(
                    &dbc,
                    &transfer_id,
                    &from,
                    &name,
                    expected_size,
                    "receive",
                    "done",
                    Some(path_str.as_str()),
                    1.0,
                ) {
                    crate::logging::log_write_failure(&state.logger, "upsert_transfer", e);
                }
                if let Err(e) = crate::content::store::record_local(
                    &dbc,
                    &cid,
                    &from,
                    None,
                    &name,
                    expected_size,
                    crate::content::model::Direction::Receive,
                    &path_str,
                    db::now_ms(),
                ) {
                    crate::logging::log_write_failure(&state.logger, "record_local", e);
                }
                // 类型只看实际落盘的成品路径（`path_str`），不看显示名。
                let subtype = file::classify_file_subtype_of_path(std::path::Path::new(&path_str));
                let sticker = db::transfer_is_sticker(&dbc, &transfer_id).unwrap_or(false);
                let mut content = serde_json::json!({
                    "name": name.clone(),
                    "path": path_str.clone(),
                    "size": expected_size,
                    "sha256": cid.clone(),
                    "subtype": subtype,
                    "sticker": sticker,
                });
                if subtype == "image" {
                    file::attach_image_size(&mut content, std::path::Path::new(&path_str));
                }
                let content = content.to_string();
                let seq = db::next_clock(&dbc, &from).unwrap_or(1);
                let rec = MessageRecord {
                    fail_code: None,
                    id: 0,
                    msg_id: format!("file-{transfer_id}"),
                    conv_id: from.clone(),
                    sender_id: from.clone(),
                    receiver_id: state.device_id.clone(),
                    kind: if subtype == "image" || sticker { "image" } else { "file" }.to_string(),
                    content,
                    ts: db::now_ms(),
                    seq,
                    status: "delivered".to_string(),
                    mention_targets: None,
                    local_id: None,
                };
                // 落库 + 会话投影 **同一事务**（F4）。
                // 落库失败必须留痕（审计 2026-10-16，与群文件卡片同一格）：吞掉后界面没这张卡、日志无痕。
                //
                // ⚠️ 未读只在**本次真的插入新行**时 +1：重复的中继帧（同一 transfer_id
                // 再来一次）今天会**无条件** touch ⇒ 未读 +2（原来那条链路的隐藏副作用）。
                // 现在由 db 层入口按"本次是否真插入"裁决，顺带把这个偏差一起收掉。
                let projection = db::ConversationProjection::Touch {
                    kind: "single",
                    name: nm.clone(),
                    avatar: None,
                    // 与发送侧/前端搜索同一份摘要口径：图片与文件都带显示名。
                    preview: crate::protocol::preview_text(&rec.kind, &rec.content),
                    unread_inc: 1,
                };
                if let Err(e) = db::persist_message_and_project(&dbc, &rec, &projection) {
                    state.logger.error(
                        "relay",
                        format!("中继收齐后的文件卡片落库失败 msg={}：{e}", rec.msg_id),
                    );
                }
                rec
            };
            let _ = state.app.emit("message-received", &rec);
            let _ = state.app.emit(
                "file-done",
                &FileDoneInfo {
                    transfer_id: transfer_id.clone(),
                    name: name.clone(),
                    size: expected_size,
                    path: path_str,
                },
            );
            // 收尾回执（成功）：**落盘 + 校验通过**之后才发，这是发送侧把台账从 `sent`
            // 升到 `done` 的唯一证据。对端声明过能力位才发；老端/没声明 ⇒ 一条都不发，
            // 发送侧维持今天的 `sent`（"没有回执"不是失败判据）。
            send_relay_file_receipt(
                state,
                &from,
                crate::protocol::FileRelayReceiptPayload {
                    transfer_id: transfer_id.clone(),
                    sha256: cid.clone(),
                    success: true,
                    size: expected_size,
                    fail_code: None,
                },
            )
            .await;
        }
    } else if ttl > 1 {
        // 中继转发给最终接收方 —— 授权闸同「定向借道」（2026-09-19 P0#5）：
        // 策略 Off/Friends/Allowlist 必须真正拦得下文件分片，而不是只拦 gossip。
        // 2026-10-07：闸收进 transport.rs 的 relay_denied 一个家（这里与定向借道、
        // 外部帧转投那两处原来是同一段判断抄三遍）。
        // 注意 `why` 前面那个空格：合家前原文是「… 的 RelayChunk 转投…」，另外两处的 why 以中文开头
        // 所以本来就没空格 —— 空格是这条日志的一部分，别当排版清理掉。
        if relay_denied(state, requester, || format!(" RelayChunk 转投 tid={transfer_id}")) {
            return;
        }
        let fwd = Message::RelayChunk {
            transfer_id,
            seq,
            data,
            from,
            to: to.clone(),
            ttl: ttl - 1,
        };
        if let Err(e) = try_send(state, &to, &fwd).await {
            // 分片丢弃必须留痕：上一跳的发送队列满/半开时，整文件会因缺片校验失败重来，
            // 以前这里 `let _ =` 连一行日志都没有（INV-005）。
            if log_throttled("relay_drop", 10_000) {
                state.logger.warn(
                    "mesh",
                    format!("RelayChunk 转投失败 to={to} seq={seq}：{e}（缺片将由整体重试收敛）"),
                );
            }
        }
    }
}

/// 把已校验通过的 `.part` **改名**放进下载目录（重名自动加 `(N)`）。
///
/// 与旧的 `save_received_bytes` 的区别是要害：旧的那份收 `&[u8]`，等于"先把整份文件
/// 读回内存再写一遍"—— 那正是 P4 的内存峰值来源。这里只做一次 `rename`，
/// 峰值与文件大小无关。
/// 哈希那一格的两种失败要分开，而且都不许把内部串/OS 原文当载荷（5.15.37）：
/// **阻塞池把任务丢了**（`JoinError`）与**本机读不出 `.part`**（`io::Error`）。
/// 以前两者拼成同一句 `format!("中继哈希任务被线程池中断: {e}")` 直接 emit 给界面。
///
/// 抽成两个函数而不是就地写闭包：那段代码同时是护栏 Case「中继收文件的哈希必须对组装后的明文算」
/// 的**注入窗口** —— 窗口里一旦多出注释，锚点就跟着漂（10-30 实测：门禁第 13 步当场报红）。
fn relay_hash_task_abort(
    state: &AppState,
    transfer_id: &str,
    from: &str,
    e: &tokio::task::JoinError,
) -> String {
    state.logger.error(
        "file",
        format!(
            "code={} transfer={transfer_id} peer={from} —— 中继哈希任务被线程池中断: {e}",
            crate::logging::FAIL_CODE_FILE_RELAY_TASK_ABORTED
        ),
    );
    crate::logging::FAIL_CODE_FILE_RELAY_TASK_ABORTED.to_string()
}

fn relay_hash_read_failed(state: &AppState, transfer_id: &str, from: &str, e: &str) -> String {
    state.logger.error(
        "file",
        format!(
            "code={} transfer={transfer_id} peer={from} —— 读 .part 算指纹失败: {e}",
            crate::logging::FAIL_CODE_FILE_RELAY_HASH_FAILED
        ),
    );
    crate::logging::FAIL_CODE_FILE_RELAY_HASH_FAILED.to_string()
}

fn move_received_file(state: &AppState, name: &str, part: &Path) -> Result<PathBuf, String> {
    let dir = state
        .downloads_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    // 载荷给码、原文进日志（5.15.37）：这个函数的三处 Err 以前都是 `io::Error` 原文或一句中文，
    // 而调用方会把返回值**原样 emit** 给界面。
    std::fs::create_dir_all(&dir).map_err(|e| {
        let code = crate::logging::classify_write_failure(&e)
            .unwrap_or(crate::error_codes::FILE_RECEIVE_WRITE_FAILED);
        state.logger.error(
            "file",
            format!("code={code} dir={} —— 建下载目录失败: {e}", dir.display()),
        );
        code.to_string()
    })?;
    let safe_name = file::safe_file_name(name).ok_or_else(|| {
        state.logger.error(
            "file",
            format!(
                "code={} name={name:?} —— 文件名消毒后为空（上游应当已经拦过）",
                crate::error_codes::FILE_RECEIVE_PLACE_FAILED
            ),
        );
        crate::error_codes::FILE_RECEIVE_PLACE_FAILED.to_string()
    })?;
    // 去重口径只有一份：`file::unique_path`（含 32 次随机后缀 + 完整随机串兜底）。
    // 这里原先手写了一份 1..1000 的循环，到 999 就报「下载目录重名文件过多」，
    // 与单聊路径行为不同且必然继续漂移（审计 P1 #14）。
    let dest = file::unique_path(&dir, &safe_name);
    // ⚠️ 改名失败就退回复制（跨卷 EXDEV / Windows 上目标正被占着）。
    // 复制**不是原子**的：中途失败会在下载目录留下**半截文件** ⇒ 失败时必须删掉它，
    // 否则用户看到「一个打不开的残缺文件 + 一条接收失败」（2026-11-19 修）。
    // 源 `.part` 删不掉不算失败：它由 24h 清扫收走，而文件**已经**落到 dest 了。
    let placed = std::fs::rename(part, &dest).or_else(|_| match std::fs::copy(part, &dest) {
        Ok(_) => {
            let _ = std::fs::remove_file(part);
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::remove_file(&dest);
            Err(e)
        }
    });
    placed.map_err(|e| {
            let code = crate::logging::classify_write_failure(&e)
                .unwrap_or(crate::error_codes::FILE_RECEIVE_PLACE_FAILED);
            state.logger.error(
                "file",
                format!(
                    "code={code} part={} dest={} —— 中继落盘失败: {e}",
                    part.display(),
                    dest.display()
                ),
            );
            code.to_string()
        })?;
    Ok(dest)
}
