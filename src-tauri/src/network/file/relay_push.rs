// 中继推文件：`RelayFileOffer` / `RelayChunk` 那条**借道**路径。
//
// 为什么单独一册：它复用同一套分片与加密，但**收件人不是链路对端**（对端是中继节点），
// 所以授权闸、节流、失败归因都走 `transport::relay_*` 而不是 `file::send_*` 那一条。
//

// 恒等判据（与 transport 那五刀同一套）：`cargo test --features bluetooth --lib -- --list` 用例名差集 0 行、
//   `verify-guards.py --list` 每条锚点恰好命中一次（本模块的锚点由 runner 沿 include! 树自动解析 ⇒ 不动 Case 的 file=）、
//   clippy `-D warnings`、`cargo fmt --check`。
// ⚠️ 搬家同批必须做的两件事：`network/mod.rs::file_src_for_guards()` 登记本册（漏了=形状守卫看不见这段生产码，假绿），
//   以及 `docs/domains.data.mjs` 的 transport/file 领域 paths（漏了=判据 D 报无主文件）。

/// 无直连时，借**一跳中继**把文件发给 peer_id（接收方是请求下载的共享目录主人）。
///
/// 与 send_file_from_path 的区别：
/// - 不做 FileAccept 握手（对方已显式请求下载），也不等 FileCompleteAck（中继无回执）；
/// - 走 RelayFileOffer + RelayChunk：中继只透传密文，E2EE 与直传一致；
/// - 单跳：中继必须与目标有直连（与既有 RelayChunk 的限制一致）。
///
/// **失败必须落 DB 终态**（2026-09-23 审计 A1）：推流建的行写的是 `active`，而**发送方向
/// 没有任何清扫器**（`sweep_stale_relay` 清的是接收侧那两张内存表）⇒ 旧实现里取消 / 读盘
/// 失败 / 整体超时 / 分片失败**每一条 Err 路径**都留一行 active 在库里 —— 界面当场收到
/// `file-failed`，重启后那条传输又变回"进行中 X%"并永久挂着。本包装是这条链唯一出口，
/// 失败时统一把仍 active 的行标 failed（已 done 的行不动，绝不改写既有终态）。
pub async fn send_file_via_relay(
    state: &Arc<AppState>,
    peer_id: &str,
    transfer_id: &str,
    path: PathBuf,
) -> Result<(), String> {
    let outcome = relay_push_file(state, peer_id, transfer_id, path, None, None).await;
    // ★ 「已在途」不是这一单的结局（判据⑩）：这一次一个字节都没发出去、也没人拒绝它，
    // 而同一单真正在途的那个任务会继续跑完并写它自己的终态。把它写成 `failed` 就是
    // "上一秒还在传、下一秒显示失败"——正是这条链上要修掉的那类自相矛盾。
    let skipped_in_flight = outcome
        .as_ref()
        .err()
        .map(|r| r.as_str() == crate::logging::FAIL_CODE_FILE_SEND_ALREADY_IN_FLIGHT)
        .unwrap_or(false);
    if let Err(reason) = &outcome {
        if !skipped_in_flight {
            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(e) = db::mark_transfer_failed_if_active(&dbc, transfer_id) {
                state.logger.warn(
                    "file",
                    format!(
                        "中继发送失败后落终态也失败 transfer={transfer_id}: {e}（发送失败原因：{reason}）"
                    ),
                );
            }
        }
    }
    outcome
}

/// 归档中继推文件：额外绑定 event_id，接收方据此创建签名完成回执。
pub async fn send_archive_via_relay(
    state: &Arc<AppState>, peer_id: &str, transfer_id: &str, path: PathBuf, archive_name: String, event_id: String,
) -> Result<(), String> {
    relay_push_file(state, peer_id, transfer_id, path, Some(event_id), Some(archive_name)).await
}

/// 真正推分片出去：见 [`send_file_via_relay`] —— 终态落库在外层，保证所有 Err 路径同一条出口。
async fn relay_push_file(
    state: &Arc<AppState>,
    peer_id: &str,
    transfer_id: &str,
    path: PathBuf,
    share_event_id: Option<String>,
    archive_name: Option<String>,
) -> Result<(), String> {
    // 这一族的返回值会被 `handle_share` **原样当 `file-failed` 的 reason 上屏**
    // ⇒ 只许发码；OS 原文只进日志（5.15.38）。
    let meta = std::fs::metadata(&path).map_err(|e| {
        state.logger.error(
            "file",
            format!(
                "code={} transfer={transfer_id} path={} —— 文件不存在或不可读: {e}",
                crate::logging::FAIL_CODE_FILE_SEND_UNREADABLE,
                path.display()
            ),
        );
        crate::logging::FAIL_CODE_FILE_SEND_UNREADABLE.to_string()
    })?;
    if !meta.is_file() {
        state.logger.error(
            "file",
            format!(
                "code={} transfer={transfer_id} path={} —— 不是普通文件",
                crate::logging::FAIL_CODE_FILE_SEND_NOT_REGULAR,
                path.display()
            ),
        );
        return Err(crate::logging::FAIL_CODE_FILE_SEND_NOT_REGULAR.to_string());
    }
    let size = meta.len();
    // 与接收侧同一条上限：中继路径以前只在下游检查，超限时对端 `admit_inbound` 直接
    // return（不 emit），而发送端把分片全推完之后写 'sent' + 100% ⇒ 双方界面都"成功"、
    // 文件永远不存在。出口先拦一次，失败原因能落到界面上。
    if size > crate::network::file::MAX_INCOMING_FILE_BYTES {
        state.logger.error(
            "file",
            format!(
                "code={} transfer={transfer_id} size={size} limit={} MiB —— 超过中继接收上限",
                crate::logging::FAIL_CODE_FILE_SEND_TOO_LARGE,
                crate::network::file::MAX_INCOMING_FILE_BYTES / (1024 * 1024)
            ),
        );
        return Err(crate::logging::FAIL_CODE_FILE_SEND_TOO_LARGE.to_string());
    }
    let name = archive_name.unwrap_or_else(|| {
        path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "unnamed".to_string())
    });
    // ---- cancel 登记（哈希之前）----
    // 与直发同一条规矩：整份哈希是这条链上最长的一段静默，槽位必须在那之前登记，
    // 否则哈希期间的取消点击静默丢掉、跑完照样把整份文件推上链路。
    // 回收由守卫负责（旧写法手写 `cancel_cleanup()` 在整轮 timeout 之后调一次，
    // 那条路只在"走到函数末尾"时生效）。
    // ★ 撞键**不许**当取消（判据⑩ 的第二道防线）：原先这里无条件 `insert`，同键的下一次登记
    //   会把在任者的 `Sender` 顶掉 ⇒ 对方 `cancel_rx` 以 `Err(Closed)` 完成 ⇒ 被判"用户取消发送"。
    //   现在发一个自己的码出去，外层 `send_file_via_relay` 认这个码 ⇒ **不落任何终态**。
    let (mut cancel_rx, _cancel_slot) = match install_cancel_slot(state, transfer_id, peer_id) {
        CancelSlotInstall::Installed { rx, _slot } => (rx, _slot),
        CancelSlotInstall::AlreadyInFlight => {
            state.logger.warn(
                "file",
                format!(
                    "code={} transfer={transfer_id} peer={peer_id} —— 同一单已有在途发送任务，本轮不推（不记取消、不记失败）",
                    crate::logging::FAIL_CODE_FILE_SEND_ALREADY_IN_FLIGHT
                ),
            );
            return Err(crate::logging::FAIL_CODE_FILE_SEND_ALREADY_IN_FLIGHT.to_string());
        }
    };
    let file_key = crypto::random_key();
    // ⚠️ 整份文件的哈希交给阻塞线程池（INV-P34；与 `file/send.rs` 直发那一格同一条规矩）。
    // 留在 async 路径上就是钉住一个 tokio worker —— 中继推送的正是共享目录里的文件，
    // 而同一个 runtime 上还排着所有开窗命令。顺序与错误出口一字未改（`?` 的落点还是外层那个）。
    let hash_path = path.clone();
    let file_sha256 = tokio::task::spawn_blocking(move || sha256_file_hex(&hash_path))
        .await
        .map_err(|e| {
            state.logger.error(
                "file",
                format!(
                    "code={} transfer={transfer_id} —— 中继哈希任务被线程池中断: {e}",
                    crate::logging::FAIL_CODE_FILE_SEND_HASH_TASK_ABORTED
                ),
            );
            crate::logging::FAIL_CODE_FILE_SEND_HASH_TASK_ABORTED.to_string()
        })?
        .map_err(|e| {
            state.logger.error(
                "file",
                format!(
                    "code={} transfer={transfer_id} —— 算整份指纹失败: {e}",
                    crate::logging::FAIL_CODE_FILE_SEND_UNREADABLE
                ),
            );
            crate::logging::FAIL_CODE_FILE_SEND_UNREADABLE.to_string()
        })?;
    if cancel_requested(&mut cancel_rx) {
        return Err(crate::logging::FAIL_CODE_FILE_SEND_CANCELLED.to_string());
    }
    let receiver_pubkey = match resolve_effective_x25519(state, peer_id) {
        Ok(Some(pubkey)) => pubkey,
        Ok(None) => {
            return Err(crate::logging::FAIL_CODE_FILE_SEND_NO_PUBKEY.to_string());
        }
        Err(e) => {
            state.logger.error(
                "file",
                format!("code=FILE_KEY_READ_FAILED transfer={transfer_id} peer={peer_id} err={e}"),
            );
            return Err(crate::logging::FAIL_CODE_FILE_SEND_NO_PUBKEY.to_string());
        }
    };
    let shared = state.identity.dh(&receiver_pubkey).ok_or_else(|| {
        state.logger.error(
            "file",
            format!(
                "code={} transfer={transfer_id} peer={peer_id} —— DH 算不出共享密钥",
                crate::logging::FAIL_CODE_FILE_SEND_KEY_EXCHANGE_FAILED
            ),
        );
        crate::logging::FAIL_CODE_FILE_SEND_KEY_EXCHANGE_FAILED.to_string()
    })?;
    let sealed_key_b64 = STANDARD.encode(crypto::seal(&shared, &file_key).ok_or_else(|| {
        state.logger.error(
            "file",
            format!(
                "code={} transfer={transfer_id} —— 封文件密钥失败",
                crate::logging::FAIL_CODE_FILE_SEND_SEAL_FAILED
            ),
        );
        crate::logging::FAIL_CODE_FILE_SEND_SEAL_FAILED.to_string()
    })?);
    // ⚠️ **逐片读盘，不整读进内存**。这里原先 `std::fs::read(&path)` 把整个文件读进来再切片：
    // 中继发送的是共享目录里的文件（可能很大），整读后逐片 base64（×1.33）会让内存峰值
    // 超过文件大小本身。改成按需 seek + read_exact，峰值只剩一个分片。
    //
    // 分片大小必须迁就链路中最受限的邻居（2026-09-23 审计 B1）：中继帧会发给
    // **所有**有直连的邻居，任一邻居是 BLE 时，64KiB 分片（base64 后 ~87KB）会反复
    // 撑爆 BLE 写超时（整帧一个 deadline，重试数次即拆链）—— 纯蓝牙链路必现停摆
    // 与丢片。直传早有 `chunk_size_for_path` 门控，中继路径在此补齐：有 BLE 邻居就
    // 整单用 BLE 尺寸（迁就最慢路径；协议无感知，total_chunks 相应变化，跨版本兼容）。
    //
    // 判据刻意用「邻居名下**存在** BLE 链路」而不是「邻居的最佳链路是 BLE」：
    // `send_over_order` 在首选链路队列满（Full）时会顺延到 order 里的下一条，
    // 因此同一邻居同时有 LAN+BLE 时，拥塞的那一帧照样会落到 BLE 上并把链路拆掉。
    // 按最佳链路判会把罕见但致命的拆链换成"LAN 邻居多吃些小帧"，不划算。
    let chunk_size = {
        let links = state.links.lock().await;
        let any_ble = links
            .iter()
            .filter(|(p, _)| p.as_str() != peer_id)
            .flat_map(|(_, ls)| ls.iter())
            .any(|l| l.path_kind == crate::mesh::PathKind::Bluetooth);
        if any_ble {
            BLE_FILE_CHUNK
        } else {
            crate::file_relay::MIN_CHUNK_SIZE
        }
    };
    let total = size as usize;
    let chunk_count = total.div_ceil(chunk_size).max(1) as u32;
    let mut src = std::fs::File::open(&path).map_err(|e| {
        // 5.15.40：这一族以前发 `format!("读取文件失败：{e}")` —— 散文 + OS 原文原样上屏。
        state.logger.error(
            "file",
            format!(
                "code={} transfer={transfer_id} path={} —— 打开源文件失败: {e}",
                crate::logging::FAIL_CODE_FILE_SEND_READ_FAILED,
                path.display()
            ),
        );
        crate::logging::FAIL_CODE_FILE_SEND_READ_FAILED.to_string()
    })?;

    let sticker = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = db::upsert_transfer(
            &dbc,
            transfer_id,
            peer_id,
            &name,
            size,
            "send",
            "active",
            None,
            0.0,
        ) {
            crate::logging::log_write_failure(&state.logger, "upsert_transfer", e);
        }
        db::transfer_is_sticker(&dbc, transfer_id).unwrap_or(false)
    };

    let offer = Message::RelayFileOffer {
        transfer_id: transfer_id.to_string(),
        from: state.device_id.clone(),
        to: peer_id.to_string(),
        name: name.clone(),
        size,
        total_chunks: chunk_count,
        // 接收方按 `seq × chunk_size` 直接落盘，所以这个数必须随 offer 一起过去
        chunk_size: chunk_size as u32,
        sealed_file_key: sealed_key_b64,
        file_sha256,
        sticker,
        share_event_id,
    };

    let result = tokio::time::timeout(RELAY_FILE_SEND_DEADLINE, async {
        // Offer 一个邻居都没接住 ⇒ 这一帧从未离开本机：直接判失败，既不读盘也不推分片。
        // 方向要说清：这里只用「0 必然没送出」这一侧的下限判据；`≥1` **不等于**送达
        // （邻居未必与对方有直连），真送达要等接收端的**收尾回执**
        // （`GossipKind::FileRelayReceipt`，落到 `gossip.rs::apply_relay_file_receipt`）。
        if crate::network::transport::relay_send_to_neighbors(state, peer_id, &offer).await == 0 {
            state.logger.error(
                "file",
                format!(
                    "code={} transfer={transfer_id} peer={peer_id} —— 没有可达的中继邻居：文件未发出",
                    crate::logging::FAIL_CODE_FILE_SEND_NO_RELAY_NEIGHBOR
                ),
            );
            return Err(crate::logging::FAIL_CODE_FILE_SEND_NO_RELAY_NEIGHBOR.to_string());
        }

        let mut last_report = std::time::Instant::now() - Duration::from_secs(1);
        for seq in 0..chunk_count {
            // 每片开始前先查 cancel —— 用户点了就立刻停，不浪费下一片 I/O
            if cancel_requested(&mut cancel_rx) {
                return Err(crate::logging::FAIL_CODE_FILE_SEND_CANCELLED.to_string());
            }
            let start = (seq as usize * chunk_size).min(total);
            let end = (start + chunk_size).min(total);
            let mut plain = vec![0u8; end - start];
            src.seek(std::io::SeekFrom::Start(start as u64))
                .map_err(|e| {
                    state.logger.error(
                        "file",
                        format!(
                            "code={} transfer={transfer_id} seq={seq} offset={start} —— 定位源文件失败: {e}",
                            crate::logging::FAIL_CODE_FILE_SEND_READ_FAILED
                        ),
                    );
                    crate::logging::FAIL_CODE_FILE_SEND_READ_FAILED.to_string()
                })?;
            src.read_exact(&mut plain).map_err(|e| {
                state.logger.error(
                    "file",
                    format!(
                        "code={} transfer={transfer_id} seq={seq} —— 读取分片失败: {e}",
                        crate::logging::FAIL_CODE_FILE_SEND_READ_FAILED
                    ),
                );
                crate::logging::FAIL_CODE_FILE_SEND_READ_FAILED.to_string()
            })?;
            let sealed = crypto::seal_symmetric(&file_key, &plain)
                .ok_or_else(|| {
                    state.logger.error(
                        "file",
                        format!(
                            "code={} transfer={transfer_id} seq={seq} —— 分片加密失败",
                            crate::logging::FAIL_CODE_FILE_SEND_SEAL_FAILED
                        ),
                    );
                    crate::logging::FAIL_CODE_FILE_SEND_SEAL_FAILED.to_string()
                })?;
            let data = STANDARD.encode(&sealed);
            let msg = Message::RelayChunk {
                transfer_id: transfer_id.to_string(),
                seq,
                data,
                from: state.device_id.clone(),
                to: peer_id.to_string(),
                ttl: 3,
            };
            // 同一判据用在每一片上：某片开始没有任何邻居接住，说明链路在这中间断了，
            // 继续推剩余分片只是把日志刷满并让界面停在最后一个报过的百分比上。
            if crate::network::transport::relay_send_to_neighbors(state, peer_id, &msg).await == 0 {
                state.logger.error(
                    "file",
                    format!(
                        "code={} transfer={transfer_id} seq={seq} —— 没有任何邻居接住这一片",
                        crate::logging::FAIL_CODE_FILE_SEND_RELAY_LINK_BROKEN
                    ),
                );
                return Err(crate::logging::FAIL_CODE_FILE_SEND_RELAY_LINK_BROKEN.to_string());
            }
            let sent = end as u64;
            if last_report.elapsed() >= Duration::from_millis(250) {
                last_report = std::time::Instant::now();
                let progress = if size == 0 {
                    1.0
                } else {
                    sent as f64 / size as f64
                };
                {
                    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                    if let Err(e) = db::upsert_transfer(
                        &dbc,
                        transfer_id,
                        peer_id,
                        &name,
                        size,
                        "send",
                        "active",
                        None,
                        progress,
                    ) {
                        crate::logging::log_write_failure(&state.logger, "upsert_transfer", e);
                    }
                }
                let _ = state.app.emit(
                    "file-progress",
                    &crate::state::FileProgress {
                        transfer_id: transfer_id.to_string(),
                        received: sent,
                        total: size,
                    },
                );
            }
        }
        {
            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(e) = db::upsert_transfer(
                &dbc,
                transfer_id,
                peer_id,
                &name,
                size,
                "send",
                "sent",
                Some(path.to_string_lossy().as_ref()),
                1.0,
            ) {
                crate::logging::log_write_failure(&state.logger, "upsert_transfer", e);
            }
        }
        // 最后一片可能因节流(250ms)跳过了 emit，收尾必须补一次完整进度，
        // 否则前端可能卡在"发送中 63%"（DB 已终态但前端没收到事件推进）。
        let _ = state.app.emit(
            "file-progress",
            &crate::state::FileProgress {
                transfer_id: transfer_id.to_string(),
                received: size,
                total: size,
            },
        );
        // ⚠️ **刻意不发 `file-done`**（2026-09-23 审计 A1 的 L2 那一半）：走到这里只代表
        // "每一片都被至少一个邻居接住"，**不代表**对端收全、SHA 校验通过、落了盘。而 `file-done`
        // 的语义是"本机这条传输已完成"，前端 `onFileDone` 会把内存里那行写成 done ——
        // 发它就是"库里 sent、界面上 ✓"，正撞验收红线「界面显示成功与对端实际收到不一致」。
        // 现在这条升级由接收端的**收尾回执**驱动（`GossipKind::FileRelayReceipt`，见
        // `gossip.rs::apply_relay_file_receipt`）：只有它确认"落盘 + 校验通过"才发 `file-done`。
        // 老接收端不发回执 ⇒ 本机终态停在 `sent`，与旧行为一致（不是失败）。
        Ok(())
    })
    .await;

    match result {
        Ok(inner) => inner,
        Err(_) => Err({
            state.logger.error(
                "file",
                format!(
                    "code={} transfer={transfer_id} deadline={}s —— 中继推送超时",
                    crate::logging::FAIL_CODE_FILE_SEND_RELAY_TIMEOUT,
                    RELAY_FILE_SEND_DEADLINE.as_secs()
                ),
            );
            crate::logging::FAIL_CODE_FILE_SEND_RELAY_TIMEOUT.to_string()
        }),
    }
}
