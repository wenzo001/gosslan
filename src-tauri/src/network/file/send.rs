// 发送侧：offer → accept → 分片流式发送 → 收尾。
//
// 为什么单独一册：这四段是一条**只有发送方**才有的生命周期（本地文件读、`WireLedger` 记账、
// `FileDone` 后等 `FileCompleteAck`），而接收方那条对端有自己的状态机（`.part` 文件、游标、
// 幂等判定）。两本册各自能顺着读，混在一起时"谁推进度、谁清进度"要跨 600 行找。
//

// 恒等判据（与 transport 那五刀同一套）：`cargo test --features bluetooth --lib -- --list` 用例名差集 0 行、
//   `verify-guards.py --list` 每条锚点恰好命中一次（本模块的锚点由 runner 沿 include! 树自动解析 ⇒ 不动 Case 的 file=）、
//   clippy `-D warnings`、`cargo fmt --check`。
// ⚠️ 搬家同批必须做的两件事：`network/mod.rs::file_src_for_guards()` 登记本册（漏了=形状守卫看不见这段生产码，假绿），
//   以及 `docs/domains.data.mjs` 的 transport/file 领域 paths（漏了=判据 D 报无主文件）。

/// 活文件判定阈值：文件修改时间距今小于这个值（毫秒）就当作"仍在被写入"。
///
/// 为什么用 mtime 而不是"哈希前后比大小"：真机 2026-11-19 那份 `gosslan.log` 每 5 分钟才写
/// 一轮（+935 字节），而一次哈希对 100KB 的文件是毫秒级 —— 哈希前后两次采样必然相同，
/// 检测不到。活文件的 mtime 一定是"刚刚"，这是零成本且可靠的信号（元数据本来就要读）。
pub const LIVE_FILE_MTIME_MS: i64 = 30_000;

/// 快照在多长没被命中后视为陈旧、可清理（毫秒）。进程重启会清空内存表，磁盘副本按此 TTL 兜底。
pub const SEND_SNAPSHOT_TTL_MS: i64 = 24 * 60 * 60 * 1000;

/// 纯判据：这个文件此刻该不该先复制一份稳定快照再发。
/// `mtime_age_ms < 0`（系统时钟异常 / 未来时间）时保守当作"不确定 ⇒ 做快照"。
pub fn needs_send_snapshot(mtime_age_ms: i64) -> bool {
    mtime_age_ms < 0 || mtime_age_ms < LIVE_FILE_MTIME_MS
}

/// 纯判据：把续传偏移夹到声明大小以内。超界（含等于上限的脏值由调用方另行处理）时归零 = 整份重发。
///
/// 为什么要它：真机 2026-11-19 出现 `size=998 resume_from=262144` —— 续传偏移比文件大 260 倍。
/// 发送端据此 seek 超界读出 0 字节、接收端 `resume_receive` 的 `from_bytes > size` 直接拒绝 ⇒
/// 两头卡死。偏移超界只可能是旧台账脏值或文件被截断，此时唯一正确的出路是整份重发。
pub fn clamp_resume_to_size(from_bytes: u64, size: u64) -> u64 {
    if from_bytes > size {
        0
    } else {
        from_bytes
    }
}

/// 准备发送源：活文件先复制成稳定快照，同一 transfer 的后续重试复用同一份。
///
/// 返回 `(实际发送路径, 该路径的大小, 是否新建了快照)`。纯同步 IO，调用方须放 spawn_blocking。
/// - 命中内存缓存（send_snapshots）⇒ 直接返回缓存路径（size 恒定，根治跨重试漂移）；
/// - 未命中且 mtime 判定为活文件 ⇒ 复制到下载目录下的 `.send-snapshots/<safe_tid>.bin`，登记缓存；
/// - 否则原样返回（普通静态文件不做无谓复制）。
fn prepare_send_source_blocking(
    state: &Arc<AppState>,
    transfer_id: &str,
    path: &Path,
    immutable: bool,
) -> Result<(PathBuf, u64, bool), SendFileError> {
    let src_meta = std::fs::metadata(path)
        .map_err(|e| SendFileError::permanent(format!("文件不存在或不可读：{e}")))?;
    if !src_meta.is_file() {
        return Err(SendFileError::permanent("只能发送普通文件"));
    }
    let now = db::now_ms();
    // 归档临时包在发送期间不会被写入：刚建出来也不会变，跳过整份复制快照（大目录省一份全量拷贝）。
    if immutable {
        return Ok((path.to_path_buf(), src_meta.len(), false));
    }
    // 1) 命中缓存且未过期 ⇒ 复用（快照文件的 meta 就是稳定 size）。
    {
        let mut snaps = state
            .send_snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(snap) = snaps.get(transfer_id) {
            if now - snap.created_ms < SEND_SNAPSHOT_TTL_MS && snap.path.exists() {
                // 用登记时的 size，不再读磁盘（size 恒定正是这次修复的核心）。
                return Ok((snap.path.clone(), snap.size, false));
            }
            snaps.remove(transfer_id); // 过期/文件没了 ⇒ 丢弃，下面重建
        }
    }
    // 2) 非活文件 ⇒ 直接用原路径（普通图片/文档，零复制开销）。
    let mtime_age_ms = src_meta
        .modified()
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(-1);
    if !needs_send_snapshot(mtime_age_ms) {
        return Ok((path.to_path_buf(), src_meta.len(), false));
    }
    // 3) 活文件 ⇒ 复制稳定快照（IO 在调用方的 spawn_blocking 里）。
    let Some(safe_tid) = safe_transfer_id(transfer_id) else {
        // id 消毒失败（异常输入）⇒ 不做快照，退回原路径（后续 parity 由 size/sha 兜底）。
        return Ok((path.to_path_buf(), src_meta.len(), false));
    };
    let dl = state
        .downloads_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let snap_dir = PathBuf::from(&dl).join(".send-snapshots");
    std::fs::create_dir_all(&snap_dir)
        .map_err(|e| SendFileError::permanent(format!("创建发送快照目录失败：{e}")))?;
    // 顺手清扫超过 TTL 的陈旧快照（失败/取消终态不会走 finalize；全局定时清扫也有同一份，见
    // sweep_stale_send_snapshots）。这里在"发活文件"时再补一刀，缩短残留窗口。
    sweep_stale_send_snapshots(state);
    let snap_path = snap_dir.join(format!("{safe_tid}.bin"));
    std::fs::copy(path, &snap_path)
        .map_err(|e| SendFileError::permanent(format!("复制活文件快照失败：{e}")))?;
    let snap_size = std::fs::metadata(&snap_path)
        .map(|m| m.len())
        .map_err(|e| SendFileError::permanent(format!("读取快照大小失败：{e}")))?;
    state
        .send_snapshots
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            transfer_id.to_string(),
            crate::state::SendSnapshot {
                path: snap_path.clone(),
                size: snap_size,
                created_ms: now,
            },
        );
    state.logger.warn(
        "file",
        format!(
            "code=LIVE_FILE_SNAPSHOT tid={transfer_id} name={} 源文件仍在写入（mtime {mtime_age_ms}ms 前），已复制到稳定快照 size={snap_size} —— 本单所有重试都读快照，避免 size 漂移导致接收端判分片超限",
            path.file_name().map(|s| s.to_string_lossy()).unwrap_or_default()
        ),
    );
    Ok((snap_path, snap_size, true))
}

/// 清掉一个 transfer 的发送快照（成功收尾时调用）。内存表 + 磁盘副本一起清。
/// 删文件是元数据操作（快），失败只留痕、不影响发送成功的结论。
pub(crate) fn clear_send_snapshot(state: &Arc<AppState>, transfer_id: &str) {
    let snap = state
        .send_snapshots
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(transfer_id);
    if let Some(snap) = snap {
        if let Err(e) = std::fs::remove_file(&snap.path) {
            state.logger.warn(
                "file",
                format!(
                    "code=SEND_SNAPSHOT_CLEANUP_FAILED tid={transfer_id} path={}：{e}",
                    snap.path.display()
                ),
            );
        }
    }
}

/// 清扫超过 TTL 的陈旧发送快照（磁盘副本）。由 `.part` 每小时定时任务调用，
/// 也在每次发活文件时顺手跑一次。只删本应用自己的 `.send-snapshots/*.bin`，按 mtime 判，
/// 绝不碰用户下载目录里的其它文件。返回清掉的个数。
pub(crate) fn sweep_stale_send_snapshots(state: &AppState) -> usize {
    let dl = state
        .downloads_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let snap_dir = PathBuf::from(&dl).join(".send-snapshots");
    let Ok(entries) = std::fs::read_dir(&snap_dir) else {
        return 0;
    };
    let mut removed = 0;
    for ent in entries.flatten() {
        let p = ent.path();
        if p.extension().and_then(|s| s.to_str()) != Some("bin") {
            continue;
        }
        let stale = p
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|d| d.as_millis() as i64 > SEND_SNAPSHOT_TTL_MS);
        if stale && std::fs::remove_file(&p).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// 主动向 `peer_id` 发送本地文件。
///
/// 这是一个低层投递原语：只负责把文件完整送达并拿到接收方完成确认。
/// 不负责重试与持久化队列；调用方（`commands::flush_pending_files`）根据
/// `SendFileError::retryable` 决定保留重试还是标记失败。
pub async fn send_file_from_path(
    state: &Arc<AppState>,
    peer_id: &str,
    transfer_id: &str,
    path: PathBuf,
) -> Result<(), SendFileError> {
    send_file_from_path_at(state, peer_id, transfer_id, path, 0, 0).await
}

/// 同 send_file_from_path，但支持**断点续传**：从 from_bytes 偏移读文件、
/// 分片序号从 from_seq 起编号（接收端据此接着它已持有的前缀继续）。
pub async fn send_file_from_path_at(
    state: &Arc<AppState>,
    peer_id: &str,
    transfer_id: &str,
    path: PathBuf,
    from_seq: u32,
    from_bytes: u64,
) -> Result<(), SendFileError> {
    send_file_from_path_at_with_sticker(state, peer_id, transfer_id, path, from_seq, from_bytes, false, None).await
}

/// `display_name`：用户可见文件名（线上 `FileOffer.name`）。缺省才回落到 path 的 basename ——
/// 托管副本路径是 `file-<uuid>.<ext>`，不能再拿它当名字（2026-12-18 用户实报名字变 uuid）。
#[allow(clippy::too_many_arguments)]
pub async fn send_file_from_path_at_with_sticker(
    state: &Arc<AppState>,
    peer_id: &str,
    transfer_id: &str,
    path: PathBuf,
    from_seq: u32,
    from_bytes: u64,
    sticker: bool,
    display_name: Option<&str>,
) -> Result<(), SendFileError> {
    send_file_from_path_at_inner(
        state,
        peer_id,
        transfer_id,
        path,
        from_seq,
        from_bytes,
        sticker,
        display_name.map(str::to_string),
        None,
        None,
    )
    .await
}

/// 共享归档复用同一字节流；event_id 让接收方把它与本地提交过的计划绑定。
pub async fn send_file_from_path_for_archive(
    state: &Arc<AppState>,
    peer_id: &str,
    transfer_id: &str,
    path: PathBuf,
    archive_name: String,
    event_id: String,
) -> Result<(), SendFileError> {
    send_file_from_path_at_inner(
        state,
        peer_id,
        transfer_id,
        path,
        0,
        0,
        false,
        None,
        Some(archive_name),
        Some(event_id),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn send_file_from_path_at_inner(
    state: &Arc<AppState>,
    peer_id: &str,
    transfer_id: &str,
    path: PathBuf,
    from_seq: u32,
    from_bytes: u64,
    sticker: bool,
    display_name: Option<String>,
    archive_name: Option<String>,
    share_event_id: Option<String>,
) -> Result<(), SendFileError> {
    // 显示名优先级（与代码一致）：共享归档名 > 显式用户原名 > path basename（兼容旧调用）。
    // 归档路径只传 `archive_name`、普通发送只传 `display_name`，两者不会同时出现。
    let name = archive_name
        .or_else(|| display_name.and_then(|n| normalize_offer_name(&n, &path)))
        .unwrap_or_else(|| derive_file_name(&path.to_string_lossy()));
    // 续传偏移超界（陈旧台账 / 文件被截断）⇒ 归零整份重发，否则 seek 超界 + 接收端
    // resume_receive 的 `from_bytes > size` 拒绝 ⇒ 两头卡死（2026-11-19 真机）。
    // 先用原始 size 夹一次；准备快照后再夹一次（快照 size 才是真正发出去的 size）。
    let pre_size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let from_bytes = clamp_resume_to_size(from_bytes, pre_size);
    // 📄 关键日志：文件发送入口（真实 size 在快照准备后打，见下方 offer-sending）
    state.logger.info("file", format!("[FILE] send-invoked peer={peer_id} tid={transfer_id} name={name} resume_from={from_bytes}"));

    // ---- 用户取消登记（提前到哈希之前）----
    // 整文件 SHA-256 是这条链路上最长的一段静默（600MB 要几十秒到几分钟），槽位若等哈希
    // 结束才登记，这段时间里用户点的"取消"会静默丢掉 —— 界面上的表现就是"按了没反应"，
    // 而哈希跑完照样把整份文件灌上链路。键含收件人：见 `file_cancel_key`。
    //
    // ★ 撞键（同键已有一个在途发送任务）**不许**当成取消：原先这里无条件 `insert`，
    //   会把在任者的 `Sender` 顶掉 ⇒ 对方 `cancel_rx` 以 `Err(Closed)` 完成 ⇒ 被判"用户取消发送"
    //   ⇒ 落 `cancelled` + 墓碑，而真正成功那一份的 `done` 之后被墓碑静默挡死（判据⑩ 的整条链）。
    //   现在明确退回**可重试**：不记取消、不记失败。
    //   ⚠️ 正常走不到这里 —— 两个入口（outbox 补发 / 服务任务）都在调本函数**之前**先按同一个键
    //   抢了 `FileSendGate`，撞键已被那道闸挡在门外。真走到时（例如将来新增了没过闸的入口）
    //   outbox 那条链**已经**记过一次 attempts（`mark_file_outbox_sending` 排在 send 之前），
    //   所以这里不承诺"不消耗重试"；承诺"不消耗"的是入口闸那一道。
    let (mut cancel_rx, _cancel_slot) = match install_cancel_slot(state, transfer_id, peer_id) {
        CancelSlotInstall::Installed { rx, _slot } => (rx, _slot),
        CancelSlotInstall::AlreadyInFlight => {
            state.logger.warn(
                "file",
                format!(
                    "code=SEND_ALREADY_IN_FLIGHT transfer={transfer_id} peer={peer_id} —— 同一单同一收件人已有在途发送任务，本轮不重发（不记取消、不记失败；正常到不了这里，入口闸同键已挡）"
                ),
            );
            return Err(SendFileError::retryable(
                "同一单同一收件人已有在途发送任务，本轮不重发",
            ));
        }
    };

    // ---- E2EE：本 transfer 独立的随机文件会话密钥（CSPRNG），仅存内存 ----
    let file_key = crypto::random_key();
    // 快照准备 + 整文件哈希放同一个阻塞线程池：两者都是同步文件 IO（600MB 整读会占满一个
    // tokio worker），合并成一次调度。活文件先复制成稳定副本，哈希与后续分片都读它 ⇒ size/sha
    // 跨重试恒定，从根上断掉"每次重试 size 都变 → 接收端判分片超限"的死循环。
    let prep_state = state.clone();
    let prep_path = path.clone();
    let prep_tid = transfer_id.to_string();
    let prep_immutable = share_event_id.is_some();
    let (send_path, size, made_snapshot, file_sha256) = tokio::task::spawn_blocking(move || {
        let (p, sz, snapped) =
            prepare_send_source_blocking(&prep_state, &prep_tid, &prep_path, prep_immutable)?;
        let sha = sha256_file_hex(&p).map_err(SendFileError::permanent)?;
        Ok::<_, SendFileError>((p, sz, snapped, sha))
    })
    .await
    .map_err(|e| SendFileError::permanent(format!("快照/哈希任务失败：{e}")))??;
    // 快照 size 才是真正发出去的字节数：再夹一次续传偏移（快照可能与预读的 pre_size 不同）。
    let from_bytes = clamp_resume_to_size(from_bytes, size);
    let _ = made_snapshot; // 建快照时已在 prepare 里打了 LIVE_FILE_SNAPSHOT 日志
                           // 📄 关键日志：文件发送入口（size 为实际发送源大小，活文件时即快照大小）
    state.logger.info(
        "file",
        format!(
            "[FILE] offer-sending peer={peer_id} tid={transfer_id} name={name} size={size} resume_from={from_bytes}"
        ),
    );
    // 哈希期间被取消也要当场停：后面每一段（Offer 等待、分片循环、FileDone、ACK 等待）
    // 都各自盯这个槽位，唯独这一段是同步阻塞、盯不到 —— 所以补这一格检查。
    if cancel_requested(&mut cancel_rx) {
        return Err(SendFileError::cancelled_at("hash", "用户取消发送"));
    }
    // 发送行的 sha256 在建记录时是空的（不能让气泡等一次 O(体积) 扫描），这里用真正用于
    // 校验的那份补上 —— 同一值、幂等，重试的后续尝试进来也是 no-op。
    // 气泡的 size 同理：建行时写的是点击那一刻的磁盘大小；源文件在发送前变小/变大时，
    // 必须按实际发出去的字节回填（2026-10-19 `src-shrunk` 实测差异）。
    let msg_id = format!("file-{transfer_id}");
    let (sha_backfilled, size_backfilled) = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        let sha = match db::fill_message_sha256(&dbc, &msg_id, &file_sha256) {
            Ok(b) => b,
            Err(e) => {
                // 留痕（第九家）：旧写法 `unwrap_or(false)` 把"库报错"和"幂等跳过/缺行"
                // 压成同一个 false ⇒ 现场看不出是故障还是正常，而这一格失败的真实代价是
                // 前端那条 message-received 不再补发、卡片按空 cid 带出去。返回值仍是 false，行为不变。
                state.logger.error(
                    "file",
                    format!("发送行 sha256 回填失败 msg={}：{e}", msg_id),
                );
                false
            }
        };
        let size_changed = match db::fill_message_size(&dbc, &msg_id, size) {
            Ok(b) => b,
            Err(e) => {
                state
                    .logger
                    .error("file", format!("发送行 size 回填失败 msg={}：{e}", msg_id));
                false
            }
        };
        (sha, size_changed)
    };
    if sha_backfilled || size_backfilled {
        // 改了库还必须让前端也看到：只写库时内存里那条记录仍是 cid 空的版本，
        // 用户在同一会话里把刚发出去的文件转成合并卡片时，卡片按 `sha256`(=cid) 带出去，
        // 对端就再也拉不回这份内容（v4.22.16 引入的回归）。
        // 自记录不会触发通知（`maybeNotify` 对 sender_id==自己直接 return）。
        let rec = {
            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
            db::get_message_record(&dbc, &msg_id)
        };
        if let Some(rec) = rec {
            let _ = state.app.emit(
                "message-received",
                &crate::state::DeliveredMessageEvent {
                    record: &rec,
                    delivery: crate::state::MESSAGE_DELIVERY_LIVE,
                    origin_ts: None,
                },
            );
        }
    }
    let receiver_pubkey = match resolve_effective_x25519(state, peer_id) {
        Ok(pubkey) => pubkey,
        Err(e) => {
            state.logger.error(
                "file",
                format!("code=FILE_KEY_READ_FAILED transfer={transfer_id} peer={peer_id} err={e}"),
            );
            return Err(SendFileError::retryable("读取对方身份密钥失败，请稍后重试"));
        }
    };
    let sealed_key_b64 = (|| {
        let pubkey = receiver_pubkey.as_deref()?;
        let shared = state.identity.dh(pubkey)?;
        Some(STANDARD.encode(crypto::seal(&shared, &file_key)?))
    })();
    let Some(sealed_key_b64) = sealed_key_b64 else {
        return Err(SendFileError::permanent(crate::error_codes::coded(
            crate::error_codes::E2EE_PUBKEY_MISSING,
            "无法获取对方公钥，无法加密文件",
        )));
    };

    let path_str = path.to_string_lossy().to_string();
    {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = db::upsert_transfer(
            &dbc,
            transfer_id,
            peer_id,
            &name,
            size,
            "send",
            "pending",
            Some(path_str.as_str()),
            0.0,
        ) {
            crate::logging::log_write_failure(&state.logger, "upsert_transfer", e);
        }
        if let Err(e) = db::set_transfer_sticker(&dbc, transfer_id, sticker) {
            crate::logging::log_write_failure(&state.logger, "set_transfer_sticker", e);
        }
        // 内容索引（ADR-0019 Phase 3）：按 cid 记录"本机持有这份完整字节"，
        // 之后任何人发 ContentRequest 都能直接回发（拥有即授权，无需确认）。
        let now = db::now_ms();
        let rec = crate::content::model::TransferRecord {
            cid: file_sha256.clone(),
            transfer_id: Some(transfer_id.to_string()),
            peer_id: peer_id.to_string(),
            group_id: None,
            name: name.clone(),
            size,
            direction: crate::content::model::Direction::Send,
            status: crate::content::model::TransferStatus::Active,
            received: size,
            attempts: 0,
            next_attempt_at: 0,
            last_error: None,
            path: Some(path_str.clone()),
            created_at: now,
            updated_at: now,
        };
        let _ = crate::content::store::upsert(&dbc, &rec);
    }

    let _ = from_seq;
    // 取消槽位在哈希之前登记（见上面 `install_cancel_slot`），回收由守卫负责。

    // ---- 整体 deadline（L3 fix: 从 Offer 循环入口开始计时，覆盖 E2E） ----
    // 之前 FILE_SEND_DEADLINE 只包住 stream_file（Offer 接受后），
    // 但如果 BLE 断链在 Offer 阶段反复续发（FileReject.received = N → continue），
    // 总耗时会超过 10min 但 deadline 不会触发 —— 因为每次都是新的 accept 周期。
    //
    // 现在 timeout 包住 Offer 循环全部（3 次 attempt + 每次 accept 后的 stream_file），
    // 从第一次发 Offer 开始计时，确保 E2E 有硬上限。
    let send_deadline = send_deadline_for(size);
    // 整轮（含 Offer 循环里的 3 次重投）共用同一个 attempt 号：Offer 只在**未被接受**时才会重来，
    // 那时链路上还没有任何分片，所以不需要区分；真正需要区分的是"这一整轮 vs 上一整轮"。
    let attempt = send_attempt(state, peer_id, transfer_id);
    let result = tokio::time::timeout(send_deadline, async {
        // 发送 Offer → 等接受。接收端若回 FileReject.received = N（它已有 N 字节），
        // 就从该偏移续发 —— 发送端永远以接收端的真实进度为准，绝不重头覆盖。
        let mut resume_from = from_bytes;
        for _attempt in 0..3 {
            let (tx, mut rx) = tokio::sync::oneshot::channel::<Result<(), u64>>();
            state
                .pending_file_accept
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(transfer_id.to_string(), tx);
            let offer = Message::FileOffer {
                transfer_id: transfer_id.to_string(),
                from: state.device_id.clone(),
                name: name.clone(),
                size,
                sealed_file_key: sealed_key_b64.clone(),
                file_sha256: file_sha256.clone(),
                from_seq: 0,
                from_bytes: resume_from,
                attempt,
                sticker,
                share_event_id: share_event_id.clone(),
            };
            if let Err(e) = try_send(state, peer_id, &offer).await {
                state
                    .pending_file_accept
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(transfer_id);
                state.logger.error(
                    "file",
                    format!(
                        "[FILE] offer SEND FAILED peer={peer_id} tid={transfer_id} err={e}"
                    ),
                );
                return Err(SendFileError::retryable(format!("建立文件传输失败：{e}")));
            }
            state.logger.info(
                "file",
                format!(
                    "[FILE] offer SENT peer={peer_id} tid={transfer_id} waiting FileAccept (15s)"
                ),
            );
            // Offer 等待也要盯取消（B1）：这一段原来是整条链上唯一"取消进不去"的等待 ——
            // 15s × 3 次重投最坏 45s 里，用户点了取消界面不动，因为这里只在等 `rx`。
            let accept = tokio::select! {
                biased;
                _ = &mut cancel_rx => {
                    return Err(SendFileError::cancelled_at("offer-wait", "用户取消发送"));
                }
                res = tokio::time::timeout(Duration::from_secs(15), &mut rx) => res,
            };
            match accept {
                Ok(Ok(Ok(()))) => {
                    state.logger.info(
                        "file",
                        format!(
                            "[FILE] accept RECEIVED peer={peer_id} tid={transfer_id} → start streaming"
                        ),
                    );
                    // H1 fix: stream_file 现在直接返回 SendFileError，外层不再需要
                    // 字符串 contains 手动判定 retryable/permanent。
                    return stream_file(
                        state,
                        peer_id,
                        transfer_id,
                        send_path.clone(), // 读稳定快照（活文件），不是仍在写入的原始 path
                        name,
                        size,
                        file_key,
                        0,
                        resume_from,
                        attempt,
                        &mut cancel_rx,
                    )
                    .await;
                }
                Ok(Ok(Err(n))) if n == size && size > 0 => {
                    // 接收端已完整持有这份文件（2026-09-23 审计 A6）：它的
                    // decide_offer 判定 AlreadyHave 后回 received = size ⇒ 一发分片
                    // 都不必再发。旧实现会继续重发 Offer（n > resume_from 不再成立 →
                    // 落入超时分支），接收端则整份重推一遍落"名字(1)"副本。
                    state.logger.info(
                        "file",
                        format!("接收端已完整收下该文件，直接完成 transfer={transfer_id}"),
                    );
                    // 收尾与 stream_file 拿到成功回执时**共用同一份**：少了它，对方明明
                    // 已经有了，本机气泡却永久转圈、transfer 行停在 pending。
                    finalize_send_accepted(state, transfer_id, peer_id, &name, size, &path);
                    return Ok(());
                }
                Ok(Ok(Err(n))) if n > size && size > 0 => {
                    // 接收端报的已收字节超过了本次实际声明大小（快照 size）⇒ 是旧/脏台账，
                    // 不是真的"已收这么多"。照单续发会让接收端 resume_receive 的 from_bytes>size
                    // 拒绝（两头卡死），或把它误当 AlreadyHave（用户拿到旧字节）。整份重发。
                    state.logger.warn(
                        "file",
                        format!(
                            "code=RESUME_OFFSET_STALE tid={transfer_id} 接收端报已收 {n} > 声明 {size} ⇒ 忽略该偏移，本轮从 0 整份重发"
                        ),
                    );
                    resume_from = 0;
                    continue;
                }
                Ok(Ok(Err(n))) if n > resume_from => {
                    state.logger.info(
                        "file",
                        format!("接收端已有 {n} 字节，从断点续发 transfer={transfer_id}"),
                    );
                    resume_from = n;
                    continue;
                }
                _ => {
                    state
                        .pending_file_accept
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(transfer_id);
                    state.logger.warn(
                        "file",
                        format!(
                            "[FILE] offer TIMEOUT/REJECTED peer={peer_id} tid={transfer_id} → abort"
                        ),
                    );
                    return Err(SendFileError::retryable("对方未接受文件"));
                }
            }
        }
        Err(SendFileError::retryable("对方始终未接受文件"))
    })
    .await;

    // 取消槽位的回收由 `_cancel_slot` 守卫在函数退出时做 —— 包括上面那个整轮 deadline
    // 丢掉内层 future 的情况（旧写法是手写 `cancel_cleanup()` 在这里调一次，
    // 那种写法只在"走到函数末尾"时生效）。
    // 同一件事对 accept 等待者：外层 timeout 丢掉内层 future 时，Offer 循环自己的
    // remove 分支根本走不到 ⇒ 这里无条件再摘一次（键是 transfer_id，下一次重投会重建）。
    state
        .pending_file_accept
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(transfer_id);

    match result {
        Ok(inner) => {
            state.logger.info(
                "file",
                format!(
                    "[FILE] COMPLETED peer={peer_id} tid={transfer_id} ok={}",
                    inner.is_ok()
                ),
            );
            inner
        }
        Err(_elapsed) => {
            state.logger.warn(
                "file",
                format!(
                    "[FILE] DEADLINE peer={peer_id} tid={transfer_id} elapsed > {}s → abort",
                    send_deadline.as_secs()
                ),
            );
            Err(SendFileError::retryable(format!(
                "文件发送超时（本次尝试超过 {}s 链路未恢复，将从断点自动续传）",
                send_deadline.as_secs()
            )))
        }
    }
}

/// 一次发送尝试的"写出记账"，离开作用域就回收（v4.22.38）。
///
/// 为什么用 `Drop` 而不是在函数末尾调一次清理：`stream_file` 有十来处提前
/// `return Err(...)`（用户取消 / 链路已关闭 / 加密失败 / 没建上连接 / `?`），
/// 手写清理注定漏掉几个。漏掉的后果不是内存问题那么大，而是**口径**问题：
/// 重试时读到上一次尝试残留的 `chunks`，进度会悄悄退回"按入队算"（v4.22.37 那条
/// 修复等于白做，而且现场只在"发失败又重试"时才出现）。`Drop` 覆盖 `?`、提前
/// return 与 panic 展开，只此一处，所以也不会有第二份"什么时候删"。
///
/// 键是 `file_peer_key(transfer_id, recipient)` 而不是 `transfer_id`：群发是 N 个任务共用
/// 一个 id，按 id 回收会互相删（甲先收尾就把还在写的乙的记账清了）。
pub(crate) struct WireLedger<'a> {
    table: &'a std::sync::Mutex<std::collections::HashMap<String, crate::state::FileWireProgress>>,
    wire_key: String,
}

impl Drop for WireLedger<'_> {
    fn drop(&mut self) {
        clear_file_wire_progress_in(self.table, &self.wire_key);
    }
}

/// `pending_file_complete` 的登记守卫：离开作用域（含 `?`、提前 return、panic 展开）即摘除。
///
/// 旧写法只在“接收端否定确认”和“成功拿到 ACK”两条路径手工 `remove`；其余七条早退
/// （取消 / 打开失败 / 建链失败 / 读错 / 加密失败 / 投递失败 / 期限）都把 `oneshot::Sender`
/// 留在表里：表单调增长，且残留项会让迟到的 `FileCompleteAck` 命中一个没人等的 channel。
/// 与 `WireLedger` 同一模式 —— 只留一个“什么时候删”的家。
pub(crate) struct PendingCompleteGuard<'a> {
    table:
        &'a std::sync::Mutex<std::collections::HashMap<String, tokio::sync::oneshot::Sender<bool>>>,
    transfer_id: String,
}

impl<'a> PendingCompleteGuard<'a> {
    fn install(
        table: &'a std::sync::Mutex<
            std::collections::HashMap<String, tokio::sync::oneshot::Sender<bool>>,
        >,
        transfer_id: &str,
    ) -> Self {
        Self {
            table,
            transfer_id: transfer_id.to_string(),
        }
    }
}

impl Drop for PendingCompleteGuard<'_> {
    fn drop(&mut self) {
        self.table
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.transfer_id);
    }
}

/// 发送进度换算：**已真的写出链路的分块**折算成明文字节，而不是"已入队"的字节。
///
/// 为什么要单独一个函数（v4.22.37）：`send_on_link` 返回成功只代表这一帧进了那条链路的
/// mpsc 队列（容量 1024，见 `transport.rs::writer_loop`）。LAN 一片 256KB ⇒ 最多
/// **262MB** 可以"界面已经 100%、实际还在排队"，用户据此以为传完了。真实写出量由 writer
/// 在 `write_frame` 成功后记账（`mark_file_wire_progress`），TCP 与 BLE 同一个证据点。
///
/// 两处钳制各有各的原因，都不是防御性装饰：
///   · `min(enqueued)`：计数器按 transfer_id 记，万一残留着上一次尝试的更大值，
///     进度也绝不能超过本机已经读出来的字节；
///   · `min(size)`：最后一片是短片，按整片折算会越过文件总大小（进度 >100%）。
pub(crate) fn wire_progress_bytes(
    from_bytes: u64,
    chunk_size: usize,
    enqueued: u64,
    flushed_chunks: u64,
    size: u64,
) -> u64 {
    let on_wire = from_bytes.saturating_add(flushed_chunks.saturating_mul(chunk_size as u64));
    enqueued.min(on_wire).min(size)
}

/// 这个对端是否声明了分片级确认能力（`CONTENT_FEATURE_FILE_CHUNK_PROGRESS`）。
pub(crate) fn peer_supports_file_chunk_progress(state: &AppState, peer_id: &str) -> bool {
    state
        .peer_content_features
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(peer_id)
        .copied()
        .unwrap_or(0)
        & crate::protocol::CONTENT_FEATURE_FILE_CHUNK_PROGRESS
        != 0
}

/// 这条链路是否启用 BLE 有界在飞窗口：**只有 BLE + 对端支持分片确认**时才启用。
///
/// 非 BLE 链路保留原有的整队列流水（TCP 吸收背压、吞吐优先）；老对端没有
/// `FileChunkAck`，无法知道远端进度，只能退回原语义（BLE-only 大文件已由
/// `BLE_FILE_SIZE_LIMIT` 挡住，小文件仍能走旧路）。
pub(crate) fn ble_file_flow_window_chunks(
    path_kind: crate::mesh::PathKind,
    peer_supports_progress: bool,
) -> Option<usize> {
    (peer_supports_progress && path_kind == crate::mesh::PathKind::Bluetooth)
        .then_some(BLE_FILE_FLOW_WINDOW_CHUNKS)
}

/// BLE 文件发送的**有界在飞窗口**：按"已发送分片"与"接收端已确认字节"推进。
///
/// 不变量：
///   · `in_flight() <= window_chunks`（收到确认前绝不再放下一片）；
///   · `confirmed_bytes` 单调不减，且永远不超过真正发出去的字节；
///   · 一片只有在 `end_offset <= confirmed_bytes` 后才从在飞队列退休 ——
///     接收端确认的是**累计已写入 `.part` 的连续前缀字节数**。
///
/// 键之外不持锁：窗口只由发送任务自己推进（确认值来自共享表），所以纯结构可直接
/// 用模拟慢链路/断链驱动，不依赖 `AppState` 或真实 BLE。
#[derive(Debug, Clone)]
pub(crate) struct FileAckWindow {
    window_chunks: usize,
    from_bytes: u64,
    sent: std::collections::VecDeque<u64>,
    sent_bytes: u64,
    confirmed_bytes: u64,
}

impl FileAckWindow {
    pub(crate) fn new(from_bytes: u64, window_chunks: usize) -> Self {
        let window_chunks = window_chunks.max(1);
        Self {
            window_chunks,
            from_bytes,
            sent: std::collections::VecDeque::new(),
            sent_bytes: from_bytes,
            confirmed_bytes: from_bytes,
        }
    }

    pub(crate) fn in_flight(&self) -> usize {
        self.sent.len()
    }

    pub(crate) fn can_send(&self) -> bool {
        self.in_flight() < self.window_chunks
    }

    /// 记录一片已交给链路队列（`plain_len` = 明文长度，用于把累计字节对到确认水位）。
    pub(crate) fn note_sent(&mut self, plain_len: usize) {
        debug_assert!(self.can_send(), "在飞窗口已满时不得再发分片");
        self.sent_bytes = self.sent_bytes.saturating_add(plain_len as u64);
        self.sent.push_back(self.sent_bytes);
    }

    /// 接收端确认了绝对前缀字节数 `received_bytes`；返回是否有新进展。
    /// 低于/等于当前水位（迟到、重复、乱序的旧确认）一律忽略，绝不回退窗口。
    pub(crate) fn note_confirm(&mut self, received_bytes: u64) -> bool {
        let bounded = received_bytes.min(self.sent_bytes).max(self.from_bytes);
        if bounded <= self.confirmed_bytes {
            return false;
        }
        self.confirmed_bytes = bounded;
        while let Some(end) = self.sent.front().copied() {
            if end <= self.confirmed_bytes {
                self.sent.pop_front();
            } else {
                break;
            }
        }
        true
    }

    #[cfg(test)]
    pub(crate) fn confirmed_bytes(&self) -> u64 {
        self.confirmed_bytes
    }

    #[cfg(test)]
    pub(crate) fn in_flight_bytes(&self) -> u64 {
        self.sent_bytes.saturating_sub(self.confirmed_bytes)
    }
}

/// 开始一轮 1:1 发送流：重建本 (transfer × recipient) 的进度记录，写入本轮 attempt
/// 与接收端已持有的初始前缀（续传起点）。`WireLedger` 的 Drop 负责统一回收。
///
/// 为什么必须先建记录再发第一片：writer 的陈旧分片过滤与 `FileChunkAck` 的轮次校验
/// 都以"表里存在活记录 + attempt 相等"为判据；缺记录 = 没有活跃流 ⇒ 旧片被丢弃。
pub(crate) fn begin_file_flow(
    state: &AppState,
    transfer_id: &str,
    recipient: &str,
    attempt: Option<u32>,
    from_bytes: u64,
) {
    let key = file_peer_key(transfer_id, recipient);
    state
        .file_wire_progress
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            key,
            crate::state::FileWireProgress {
                at_ms: 0,
                chunks: 0,
                confirmed_bytes: from_bytes,
                confirmed_at_ms: 0,
                attempt,
            },
        );
}

/// 收到接收端的 `FileChunkAck`：只接受**当前活跃流且 attempt 相同**的确认。
/// 返回是否被接受（用于调用点留痕；重复/迟到确认不推进水位但仍算一次对端存活证据）。
pub(crate) fn note_file_chunk_confirm(
    state: &AppState,
    transfer_id: &str,
    recipient: &str,
    attempt: Option<u32>,
    received: u64,
) -> bool {
    let key = file_peer_key(transfer_id, recipient);
    let mut table = state
        .file_wire_progress
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let Some(p) = table.get_mut(&key) else {
        return false;
    };
    if p.attempt != attempt {
        return false;
    }
    if received > p.confirmed_bytes {
        p.confirmed_bytes = received;
    }
    p.confirmed_at_ms = db::now_ms();
    true
}

pub(crate) fn file_confirmed_bytes_at(state: &AppState, wire_key: &str) -> u64 {
    state
        .file_wire_progress
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(wire_key)
        .map(|p| p.confirmed_bytes)
        .unwrap_or(0)
}

pub(crate) fn file_confirmed_at(state: &AppState, wire_key: &str) -> i64 {
    state
        .file_wire_progress
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(wire_key)
        .map(|p| p.confirmed_at_ms)
        .unwrap_or(0)
}

/// writer 的陈旧分片过滤判据（纯函数，可直接用表项驱动）：
///   · 没有活跃记录 ⇒ 没有对应的在途 1:1 发送流（已收尾 / 已换轮） ⇒ 丢弃；
///   · attempt 与当前记录不同 ⇒ 上一轮残留 ⇒ 丢弃；
///   · 记录 attempt 与帧都为 `None` ⇒ legacy 同轮，照常发送。
pub(crate) fn data_frame_stale_for_entry(
    entry: Option<&crate::state::FileWireProgress>,
    attempt: Option<u32>,
) -> bool {
    match entry {
        Some(p) => p.attempt != attempt,
        None => true,
    }
}

/// writer 写前判据：1:1 的 `FileChunk` / `FileDone` 若属于已结束或已被取代的发送流，
/// 必须在**进入链路之前**丢弃，不能顺着旧队列漏进新链路/新 attempt。
/// 群文件（`GroupFileChunk`）与中继帧不走这里，语义不变。
pub(crate) fn file_data_frame_is_stale(state: &AppState, msg: &Message, recipient: &str) -> bool {
    let (transfer_id, attempt) = match msg {
        Message::FileChunk {
            transfer_id,
            attempt,
            ..
        } => (transfer_id.as_str(), *attempt),
        Message::FileDone {
            transfer_id,
            attempt,
        } => (transfer_id.as_str(), *attempt),
        _ => return false,
    };
    let key = file_peer_key(transfer_id, recipient);
    let table = state
        .file_wire_progress
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    data_frame_stale_for_entry(table.get(&key), attempt)
}

#[allow(clippy::too_many_arguments)]
async fn stream_file(
    state: &Arc<AppState>,
    peer_id: &str,
    transfer_id: &str,
    path: PathBuf,
    name: String,
    size: u64,
    file_key: [u8; 32],
    from_seq: u32,
    from_bytes: u64,
    // 本轮发送的轮次号（`None` = 对端不支持 ⇒ 帧里不带，行为与旧版完全一致）。
    attempt: Option<u32>,
    cancel_rx: &mut tokio::sync::oneshot::Receiver<()>,
) -> Result<(), SendFileError> {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};

    // 本次尝试的写出记账，离开作用域（含所有提前 return）自动回收。见 `WireLedger`。
    // 按 (transfer, 收件人) 成键：单聊这里只有一个收件人，与旧口径等价。
    let _wire_ledger = WireLedger::install(state, transfer_id, peer_id);
    let wire_key = file_peer_key(transfer_id, peer_id);
    // 先把本 (transfer × recipient) 的进度记录立起来（attempt + 初始前缀）。
    // writer 的陈旧分片过滤、FileChunkAck 的轮次校验都以它为准；Drop 仍由 WireLedger 统一回收。
    begin_file_flow(state, transfer_id, peer_id, attempt, from_bytes);

    let mut f = tokio::fs::File::open(&path)
        .await
        .map_err(|e| SendFileError::permanent(format!("打开文件失败：{e}")))?;
    // 整条分片流**钉死在一条链路**上（保序），分块大小也按这条链路决定
    // （BLE 上必须小，见 `chunk_size_for_path`）。为什么不能逐片 `try_send`：
    // 见 `transport::resolve_stream_link`。
    let link = crate::network::transport::resolve_stream_link(state, peer_id)
        .await
        .ok_or_else(|| SendFileError::retryable("未建立连接"))?;
    let chunk_size = chunk_size_for_path(link.path_kind.as_str());
    // 接收端分片确认能力：有它才启用 BLE 有界窗口，也才让完成等待以"远端确认"为准。
    let receiver_progress = peer_supports_file_chunk_progress(state, peer_id);
    let flow_window = ble_file_flow_window_chunks(link.path_kind, receiver_progress);
    let mut flow = flow_window.map(|w| FileAckWindow::new(from_bytes, w));
    let mut buf = vec![0u8; chunk_size];
    // 断点续传：从接收端已持有的前缀之后开始读（分片序号也从 from_seq 接着数）。
    if from_bytes > 0 {
        f.seek(std::io::SeekFrom::Start(from_bytes))
            .await
            .map_err(|e| SendFileError::permanent(format!("定位文件失败：{e}")))?;
    }
    let mut seq = from_seq;
    let mut sent = from_bytes;
    // 本次尝试的起点（停滞判定的下界，见 `stall_tick`）+ 「停滞」提示的当前状态。
    let stream_started_ms = db::now_ms();
    let mut stalled_shown = false;
    let mut last_stall_tick = std::time::Instant::now();
    // 进度节流：避免每片一次 SQLite 写 + IPC 事件（大文件会形成事件风暴卡死界面）
    let mut last_report = std::time::Instant::now() - Duration::from_secs(1);

    // 完成/否定确认的登记**提前到分片循环之前**：接收端一旦对某一片判死就能立刻把
    // `FileCompleteAck{success:false}` 送回来。放在循环之后注册的话，这条否定确认会因为
    // 找不到 rx 而被丢掉，发送端只能把剩下的字节全部灌完、再干等 `FILE_ACK_IDLE` 才发现失败。
    let (tx, mut ack_rx) = tokio::sync::oneshot::channel::<bool>();
    state
        .pending_file_complete
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(transfer_id.to_string(), tx);
    // 登记即武装：此后每一条退出路径都由守卫摘除（见 `PendingCompleteGuard`）。
    let _complete_guard = PendingCompleteGuard::install(&state.pending_file_complete, transfer_id);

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
            0.0,
        ) {
            crate::logging::log_write_failure(&state.logger, "upsert_transfer", e);
        }
    }

    loop {
        // BLE 有界在飞窗口：只允许 `window` 片尚未被接收端确认。窗口满时**不读下一片、不发下一片**，
        // 等接收端确认推进水位；等待期间照常响应取消/否定确认，并按 `FILE_STALL_TICK` 做停滞检查。
        // 这一步是整条修复的核心：旧实现一次把整份文件（数百片）塞进 Low 队列，本机写成功
        // 被当成进展；现在本地写出最多领先接收端 `BLE_FILE_FLOW_WINDOW_CHUNKS` 片。
        if let Some(w) = flow.as_mut() {
            while !w.can_send() {
                tokio::select! {
                    biased;
                    _ = &mut *cancel_rx => return Err(SendFileError::cancelled_at("window", "用户取消发送")),
                    _ = &mut ack_rx => return Err(SendFileError::retryable(
                        "接收端提前终止该传输（分片校验失败/超出声明大小），下次按对端已收字节续传",
                    )),
                    _ = tokio::time::sleep(Duration::from_millis(20)) => {}
                }
                w.note_confirm(file_confirmed_bytes_at(state, &wire_key));
                if last_stall_tick.elapsed() >= FILE_STALL_TICK {
                    last_stall_tick = std::time::Instant::now();
                    if stall_tick(
                        state,
                        transfer_id,
                        peer_id,
                        stream_started_ms,
                        &mut stalled_shown,
                    ) == crate::network::transport::Tick::Abort
                    {
                        return Err(SendFileError::retryable(
                            "发送停滞（接收端长时间未确认分片），下次按对端已确认字节续传",
                        ));
                    }
                }
            }
            w.note_confirm(file_confirmed_bytes_at(state, &wire_key));
        }
        // 每片开始前先检查 cancel —— 用户点了"取消发送"就立刻停，不浪费那片 I/O。
        // biased: cancel 优先，避免与文件读公平竞争导致取消延迟。
        let n = tokio::select! {
            biased;
            _ = &mut *cancel_rx => return Err(SendFileError::cancelled_at("chunk", "用户取消发送")),
            _ = &mut ack_rx => {
                // 接收端已对某一片判死并回了否定确认 ⇒ 立刻停手，别再把剩余字节灌进一条
                // 已经死掉的传输。旧行为：整份发完 → FileDone 无人应答 → 干等一个
                // FILE_ACK_IDLE → 判"可重试" → 再整发 5 次（真机：两边都显示失败）。
                return Err(SendFileError::retryable(
                    "接收端提前终止该传输（分片校验失败/超出声明大小），下次按对端已收字节续传",
                ));
            }
            n = f.read(&mut buf) => n.map_err(|e| SendFileError::permanent(format!("读取文件失败：{e}")))?,
        };
        if n == 0 {
            break;
        }
        // E2EE：每片独立随机 nonce 的 AEAD 密文（crypto::seal = nonce || ct），
        // 同一密钥不同片 nonce 必不相同，无 nonce 重用。
        let sealed = crypto::seal_symmetric(&file_key, &buf[..n])
            .ok_or_else(|| SendFileError::permanent("文件分片加密失败"))?;
        let data = STANDARD.encode(&sealed);
        let chunk = Message::FileChunk {
            transfer_id: transfer_id.to_string(),
            seq,
            data,
            attempt,
        };
        // 投递到**这条**链路：队列满时原地等背压，绝不换链路（换路 = 分片失序 = 整条传输判死）。
        // 等待期间每 `FILE_STALL_TICK` 醒一次做停滞检查 —— 对端不收时这里就是唯一的观测点。
        tokio::select! {
            biased;
            _ = &mut *cancel_rx => return Err(SendFileError::cancelled_at("backpressure", "用户取消发送")),
            r = crate::network::transport::send_on_link_with_tick(
                &link,
                &chunk,
                FILE_STALL_TICK,
                || stall_tick(
                    state,
                    transfer_id,
                    peer_id,
                    stream_started_ms,
                    &mut stalled_shown,
                ),
            ) => {
                r.map_err(SendFileError::retryable)?;
            }
        }
        if let Some(w) = flow.as_mut() {
            w.note_confirm(file_confirmed_bytes_at(state, &wire_key));
            w.note_sent(n);
        }
        seq += 1;
        sent += n as u64;

        if last_report.elapsed() >= Duration::from_millis(250) {
            last_report = std::time::Instant::now();
            // 进度按**已写出链路**的分块算，不按入队算：入队最多能领先一整条队列
            // （1024 片 ≈ 262MB），旧口径下用户看到 100% 时其实还有大半文件没上链路。
            let wire_bytes = wire_progress_bytes(
                from_bytes,
                chunk_size,
                sent,
                file_wire_chunks_at(state, &wire_key),
                size,
            );
            // 新能力对端：进度也钉在**接收端确认**上（有界窗口下最多只落后几片）。
            // 老对端没有确认帧，保留"已写出链路"的旧口径。两处都不再使用"已入队"。
            let on_wire = if receiver_progress {
                wire_bytes.min(file_confirmed_bytes_at(state, &wire_key))
            } else {
                wire_bytes
            };
            let progress = if size == 0 {
                1.0
            } else {
                on_wire as f64 / size as f64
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
                    received: on_wire,
                    total: size,
                },
            );
        }
    }

    // EOF 后先把最后一片也等到接收端确认，再发 FileDone。窗口保证此时在飞最多几片；
    // 这样 FileDone 到达时接收端已持久化全部字节，"等完成确认"不会再把接收端处理尾巴
    // 误当成静默。接收端不确认时仍由同一个停滞判据在有限时间内中止并交 outbox 续传。
    if let Some(w) = flow.as_mut() {
        while w.in_flight() > 0 {
            tokio::select! {
                biased;
                _ = &mut *cancel_rx => return Err(SendFileError::cancelled_at("window-drain", "用户取消发送")),
                _ = &mut ack_rx => return Err(SendFileError::retryable(
                    "接收端提前终止该传输（分片校验失败/超出声明大小），下次按对端已收字节续传",
                )),
                _ = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
            w.note_confirm(file_confirmed_bytes_at(state, &wire_key));
            if last_stall_tick.elapsed() >= FILE_STALL_TICK {
                last_stall_tick = std::time::Instant::now();
                if stall_tick(
                    state,
                    transfer_id,
                    peer_id,
                    stream_started_ms,
                    &mut stalled_shown,
                ) == crate::network::transport::Tick::Abort
                {
                    return Err(SendFileError::retryable(
                        "发送停滞（接收端长时间未确认最后分片），下次按对端已确认字节续传",
                    ));
                }
            }
        }
    }

    // 分片全部投完 ⇒ 收回停滞提示（接下来是 FileDone + ack 等待，那是另一段语义）。
    if stalled_shown {
        let _ = state.app.emit(
            "file-stalled",
            &crate::state::FileStalledInfo {
                transfer_id: transfer_id.to_string(),
                stalled: false,
                idle_ms: 0,
                reason: None,
            },
        );
    }

    // 发送方在 FileDone 之后必须等待接收方 FileCompleteAck：
    // TCP write 成功不代表文件已成功持久化，只有接收方 size/SHA-256 校验通过并落盘，
    // 才允许把本地消息推进到 delivered。（登记在分片循环之前，见上面 `ack_rx` 的注释。）
    // FileDone 必须排在**自己那串分片之后**：它和分片同为 Low 优先级，若走 `try_send`
    // 逐条选路，队列满时会 failover 到另一条空闲连接 —— 于是完成帧超过仍在路上的分片
    // （最多 1024 片 ≈ 262MB）先到，接收端判 "文件传输未完成" 直接把传输打死。
    // 真机症状：多文件并发时 600MB 的大文件跑到 100% 报分片/接收失败，单发同一文件必成功。
    let done = Message::FileDone {
        transfer_id: transfer_id.to_string(),
        attempt,
    };
    tokio::select! {
        biased;
        _ = &mut *cancel_rx => return Err(SendFileError::cancelled_at("done-send", "用户取消发送")),
        r = send_on_link(&link, &done) => {
            r.map_err(SendFileError::retryable)?;
        }
    }
    // wait_complete_ack 也支持 cancel —— ack 窗口最长 ~90s，用户不想等就该立刻释放。
    let completed = tokio::select! {
        biased;
        _ = &mut *cancel_rx => return Err(SendFileError::cancelled_at("ack-wait", "用户取消发送")),
        done = wait_complete_ack(state, transfer_id, peer_id, receiver_progress, ack_rx) => done,
    };
    // 进展记录与完成登记都由各自的守卫在离开作用域时回收（成功与所有失败路径同一处）。
    if !completed {
        return Err(SendFileError::retryable("接收方未确认文件完成"));
    }
    finalize_send_accepted(state, transfer_id, peer_id, &name, size, &path);
    Ok(())
}

/// 发送侧收口的三个 stage（与接收侧那套同一口径：只有 stage / `transfer_id` / 有界的 SQLite 文本，
/// 不带文件名、路径、内容、密钥）。取值各自唯一，判据按"三个 stage 互不混淆"钉。
pub(crate) const LEDGER_STAGE_SEND_TRANSFER_DONE: &str = "send-transfer-done";
pub(crate) const LEDGER_STAGE_SEND_MESSAGE_DELIVERED: &str = "send-message-delivered";
pub(crate) const LEDGER_STAGE_SEND_OUTBOX_DROP: &str = "send-outbox-dropped";

/// 发送侧收口的那两笔库写（纯 db，不要 `AppHandle` ⇒ 单测能驱动**生产码本身**，
/// 形状与 #25 拆 `finish_receiver_into` 的理由一样）。
///
/// 返回要留痕的失败；日志由调用方在**出锁之后**写。这两笔写此前各是一个 `.ok()`：
/// 写坏了屏幕上什么都没有，于是"发送端台账停在 active"这一族只能靠猜。
/// 本函数**不改**发送成功/失败的判定（那要动 `SendFileError` 与重试状态机，不在本轮授权范围）。
pub(crate) fn send_finalize_rows(
    db_lock: &crate::db_hold::DbLock<rusqlite::Connection>,
    transfer_id: &str,
    peer_id: &str,
    name: &str,
    size: u64,
    msg_id: &str,
) -> Vec<String> {
    let dbc = db_lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut notes: Vec<String> = Vec::new();
    // ★ 这里的 match 是判据⑩ 的"可见性"那一半：`upsert_transfer` 原先把 0 行更新也返 `Ok`，
    // 而调用侧只对 `Err` 留痕 ⇒ 真成功那一份的 `done` 撞在墓碑上时**一个字都没说**，
    // 现场只剩"文件能打开、台账说已取消"这对自相矛盾。现在拒绝必须点名（Warn，不是 Error：
    // 契约本身是对的，问题在**不该出现的取消**，那由在途闸与撞键修复负责）。
    match db::upsert_transfer(
        &dbc,
        transfer_id,
        peer_id,
        name,
        size,
        "send",
        "done",
        None,
        1.0,
    ) {
        Ok(up) => {
            if let Some(reason) = up.refusal() {
                notes.push(format!(
                    "code=TERMINAL_WRITE_REFUSED stage={LEDGER_STAGE_SEND_TRANSFER_DONE} transfer={transfer_id} want=done {reason}"
                ));
            }
        }
        Err(e) => {
            notes.push(terminal_ledger_failure_note(
                LEDGER_STAGE_SEND_TRANSFER_DONE,
                transfer_id,
                &e,
                None,
            ));
        }
    }
    // 接收方已确认完成，此时推进 delivered 才是真实的。
    if let Err(e) = db::set_message_status(&dbc, msg_id, "delivered") {
        notes.push(terminal_ledger_failure_note(
            LEDGER_STAGE_SEND_MESSAGE_DELIVERED,
            transfer_id,
            &e,
            None,
        ));
    }
    notes
}

/// 投递成功后删掉 `file_outbox` 那一行；写坏了同样必须说出来。
///
/// 为什么这一笔不能 silently：这一行还在 = 清扫器会把**同一单**再投一次，而界面上已经
/// 显示"已送达"——那是"看起来成功了两次"，比停在发送中更难解释。
pub(crate) fn drop_sent_outbox_row(
    db_lock: &crate::db_hold::DbLock<rusqlite::Connection>,
    transfer_id: &str,
) -> Option<String> {
    let dbc = db_lock.lock().unwrap_or_else(|e| e.into_inner());
    db::delete_file_outbox(&dbc, transfer_id)
        .err()
        .map(|e| terminal_ledger_failure_note(LEDGER_STAGE_SEND_OUTBOX_DROP, transfer_id, &e, None))
}

/// 发送端拿到"对方已完整收下"的证据后统一的收尾：落 `done` + 推进 `delivered` + 三个事件。
///
/// 必须只有一份，两个调用点共用：`stream_file` 收到成功 `FileCompleteAck` 之后，以及
/// Offer 阶段对方直接回 `received = size`（2026-09-23 审计 A6 的 `AlreadyHave`）。
/// 少一份的表现很具体：对方明明已经有了，本机气泡永久转圈、`file_transfers` 停在 pending。
fn finalize_send_accepted(
    state: &Arc<AppState>,
    transfer_id: &str,
    peer_id: &str,
    name: &str,
    size: u64,
    path: &std::path::Path,
) {
    let notes = send_finalize_rows(
        &state.db,
        transfer_id,
        peer_id,
        name,
        size,
        &format!("file-{transfer_id}"),
    );
    // 上面那个函数已经在返回时释放 db 锁 ⇒ 落盘不加长持锁区间。
    for note in notes {
        // ★ 级别不混：`TERMINAL_WRITE_REFUSED` 是"终态契约按设计挡住了一次晚到写"，
        // 说它是 Error 会把契约写成故障（下一次就有人来放宽它）；说别的故障是 Warn 会把
        // 真问题降成噪音。两类都必须出声 —— 判据⑩ 那次红就是因为这一族**一个字都没说**。
        if note.contains("code=TERMINAL_WRITE_REFUSED") {
            state.logger.warn("file", note);
        } else {
            state.logger.error("file", note);
        }
    }
    // 任何成功收尾都必须清掉队列行：AlreadyHave 快路、重启后续传、内容拉取等路径
    // 都可能绕过 `flush_pending_files` 的 Ok 分支（2026-10-19 sender-kill E2E 实测：
    // 两侧 done、文件 sha 正确，但 A 的 file_outbox 仍 pending ⇒ 清扫器会再投一次）。
    // 删除按 transfer_id 幂等；直接发送没有队列行时是 no-op。
    if let Some(note) = drop_sent_outbox_row(&state.db, transfer_id) {
        state.logger.error("file", note);
    }
    // 通知前端发送方文件消息已完成（前端 onMessageAcked 会把 spinner 切为空圆框）
    let _ = state
        .app
        .emit("message-acked", &format!("file-{transfer_id}"));
    // 发送方也需要 file-done 事件来更新 transfer 状态（进度条消失 + transfer.status → done）
    let _ = state.app.emit(
        "file-done",
        &FileDoneInfo {
            transfer_id: transfer_id.to_string(),
            name: name.to_string(),
            size,
            path: path.to_string_lossy().to_string(),
        },
    );
    let _ = state.app.emit(
        "file-progress",
        &crate::state::FileProgress {
            transfer_id: transfer_id.to_string(),
            received: size,
            total: size,
        },
    );
    // 发送成功 ⇒ 这份活文件快照已无用，立即清掉（不留盘）。
    clear_send_snapshot(state, transfer_id);
    // P0-02：清空历史可能删掉了这条文件消息、但保留了在途传输；现在传输已终态，
    // 重新按引用检查并回收（若消息/收藏仍引用则什么也不删）。
    let reclaim_state = state.clone();
    drop(tauri::async_runtime::spawn_blocking(move || {
        crate::commands::collect_retired_files(&reclaim_state);
    }));
}

/// 等 `FileCompleteAck`：按**接收端确认是否还在推进**判定，而不是固定墙钟或本地写出。
///
/// ## 为什么不能再拿本地写出当进展（2026-12-25 1.85MB BLE 真机）
///
/// 旧判据只问"最近有没有分块真的离开本机链路"（`file_wire_progress` 的 `at_ms`）。
/// 接收端只要比发送端慢一点，发送端仍可把最后一片写完 ⇒ 本地 `at_ms` 停止更新，
/// 而接收端还在处理前面的分片/落最后一片 ⇒ `FILE_ACK_IDLE` 30s 一到就判失败、
/// 重试 5 次仍失败。**本地 write_frame 成功只证明字节离开本机，不是对端收到的证据。**
///
/// ## 现在的判据
///
/// - 对端声明了 `CONTENT_FEATURE_FILE_CHUNK_PROGRESS`：以 `FileChunkAck.received` →
///   `file_wire_progress.confirmed_bytes/confirmed_at_ms` 为准；窗口内每片确认都会刷新。
///   30s 内确认水位/确认时刻都没动 ⇒ 才判失败。
/// - 老对端没有确认帧：保留按本地写出刷新窗口的兼容语义（不把老端发死）。
///
/// 真断链 / 真丢包仍会在 30s 无确认之后失败，可靠性判据没有放松。
async fn wait_complete_ack(
    state: &Arc<AppState>,
    transfer_id: &str,
    recipient: &str,
    use_receiver_progress: bool,
    mut rx: tokio::sync::oneshot::Receiver<bool>,
) -> bool {
    // 与 writer 记账同键（见 `mark_file_wire_progress`）：读错键等于永远"没有进展"，
    // 30s 安静窗口会提前把还在正常传输的链路判死。
    let wire_key = file_peer_key(transfer_id, recipient);
    let mut last_wire = file_wire_progress_at(state, &wire_key);
    let mut last_confirmed = file_confirmed_bytes_at(state, &wire_key);
    let mut last_confirmed_at = file_confirmed_at(state, &wire_key);
    loop {
        match tokio::time::timeout(FILE_ACK_IDLE, &mut rx).await {
            // 明确收到确认（true）/ 明确的否定或发送端被 drop（false）
            Ok(Ok(true)) => return true,
            Ok(_) => return false,
            Err(_) => {
                let now_confirmed = file_confirmed_bytes_at(state, &wire_key);
                let now_confirmed_at = file_confirmed_at(state, &wire_key);
                if now_confirmed > last_confirmed || now_confirmed_at > last_confirmed_at {
                    last_confirmed = now_confirmed;
                    last_confirmed_at = now_confirmed_at;
                    continue; // 接收端已确认更多字节（或仍有新确认）⇒ 继续等，不算失败
                }
                if !use_receiver_progress {
                    // 老对端没有分片级确认：沿用兼容判据（本地写出）。
                    let now_wire = file_wire_progress_at(state, &wire_key);
                    if now_wire > last_wire {
                        last_wire = now_wire;
                        continue;
                    }
                }
                return false; // 整整一个窗口没有任何接收端确认 ⇒ 真的没进展
            }
        }
    }
}

/// 本轮发送的 attempt 号（返回 `None` = 对端没声明能力 ⇒ 一个字段都不带，退回旧语义）。
///
/// 值**必须取自持久化的 `file_outbox.attempts`**，不能用进程内计数器：重启后 outbox 会重投，
/// 而计数器从 1 重新开始 ⇒ 比接收端已存的轮次还小，配上"`==` 才算当前"的判据，
/// 这份文件的每一轮都会被自己判成陈旧（就是上面第 3 条要避开的那个坑）。
fn send_attempt(state: &Arc<AppState>, peer_id: &str, transfer_id: &str) -> Option<u32> {
    let caps = {
        state
            .peer_content_features
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(peer_id)
            .copied()
            .unwrap_or(0)
    };
    if caps & crate::protocol::CONTENT_FEATURE_FILE_EPOCH == 0 {
        return None;
    }
    let attempts = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_file_outbox_attempts(&dbc, transfer_id)
    };
    // 没有 outbox 行（直发路径）按第 1 轮算：此刻链路上不可能有上一轮的残留。
    Some(attempts.and_then(|a| u32::try_from(a).ok()).unwrap_or(1))
}
