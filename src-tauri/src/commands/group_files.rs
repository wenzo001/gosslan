// 职责边界：
// - 群消息发送内核（send_group_payload，文本/代码/合并共用）
// - 群 Todo/投票/公告 命令入口
// - ⚠️ 只放 command entry + 通用 helper，投递/密钥在独立子模块

/// 群命令的**拒绝**要留痕：越权 / 目标没了 / 状态不对这三种，界面只拿到一句中文，
/// 事后问「为什么这次点不动」时日志里得有一行能按码筛的（闭环矩阵「可诊断可追溯」那一列）。
///
/// 一个码 + `reason` 字段：多种原因是同一个动作（拒绝），不是三件事 —— 与
/// `GROUP_KEY_MEMBER_SKIPPED` 同一口径。**输入格式校验（空标题/超长）不在此列**：
/// 那是用户当场看得懂的反馈，不需要进运行日志。
fn reject(s: &AppState, group_id: &str, action: &str, reason: &str, msg: &str) -> String {
    s.logger.warn(
        "group",
        format!("code=GROUP_ACTION_REJECTED group={group_id} action={action} reason={reason}"),
    );
    msg.to_string()
}

// ---------------- 群文件（Offer / session-key 阶段） ----------------

// 发起群文件（本阶段只建立 Offer 与 file session key，不含分片传输）。
//
// 流程：校验发起者是群成员 → 实时读取当前成员快照 → 事务内创建
// group_files + 全部 recipient 行（避免半完成状态）→ 生成随机 file_key
// 存内存 → 对可达成员发送 GroupFileOffer（群密钥封装 file_key）→
// 流式读取文件、逐 256KB 分片 AEAD 加密后向全部可达 recipient 发送
// GroupFileChunk（seq 从 0 严格递增）。不可达成员保持 pending。

/// 发群消息（文本 / 代码）。校验与长度限制留在这一层，内核只管发送。
///
/// `mentions` = 这条**文本** @ 了哪些人（设备 id），随载荷带给全部成员，接收端据此判
/// 「有人@我」。它是三态的：缺省（旧前端 / 非选择器入口）= 不发这个键 = 接收端按昵称兜底；
/// 空数组 = 明确回答"谁都没 @"。名单不写进消息行，未读提醒另存 `mention_receipts`；
/// 见 `state::MessageRecord` 的 `mention_targets` 字段文档；为什么上限 64，见 `protocol::gossip_plaintext`。

#[tauri::command(async)]
pub async fn send_group_message(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    content: String,
    kind: String,
    mentions: Option<Vec<String>>,
    local_id: Option<String>,
    lang: Option<String>,
) -> Result<MessageRecord, String> {
    let wire_kind = match kind.as_str() {
        "text" => "text",
        "code" => "code",
        // 群聊里的合并转发（与单聊同一套载荷与校验）
        "merge" => {
            crate::protocol::parse_merge_payload(&content)?;
            "merge"
        }
        // 群强提醒发起（第 2 阶段）：**只提醒 actors 点名的成员，绝不默认全群**。
        // 「仅提醒指定成员」是载荷层语义：群帧共享群密钥 + gossip 广播，
        // 物理上人人收到同一帧，只有 actors 设备允许触发提醒与回执。
        // 出帧前的受众校验是承重件：目标消息必须是本群真实一行，actors
        // 按现读成员劈分，没有有效受众一律拒发。复用 send_group_message
        // 而不是新增命令（与 1:1 send_message 同形），校验后直接走内核返回。
        "remind" => {
            let p = crate::protocol::parse_remind_payload(&content)?;
            let s = state.inner();
            let members = {
                let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
                let group = db::get_group(&dbc, &group_id).ok_or_else(|| {
                    crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
                })?;
                let exists = db::get_message_record(&dbc, &p.target)
                    .map(|m| m.conv_id == format!("group:{group_id}"))
                    .unwrap_or(false);
                if !exists {
                    return Err(crate::error_codes::coded(
                        crate::error_codes::MSG_NOT_FOUND,
                        reject(s, &group_id, "remind", "target_missing", "要提醒的消息不存在"),
                    ));
                }
                if !group.members.iter().any(|m| m == &s.device_id) {
                    return Err(crate::error_codes::coded(
                        crate::error_codes::GROUP_SELF_NOT_MEMBER,
                        reject(s, &group_id, "remind", "not_member", "你已不在该群中"),
                    ));
                }
                group.members
            };
            let known: std::collections::HashSet<String> =
                members.iter().cloned().collect();
            let (good_refs, _bad) = crate::protocol::partition_remind_actors(&p.actors, &known);
            let good: Vec<String> = good_refs.iter().map(|a| (*a).to_string()).collect();
            if good.is_empty() {
                return Err(if p.actors.is_empty() {
                    crate::error_codes::coded(
                        crate::error_codes::GROUP_REMIND_TARGET_REQUIRED,
                        "请先选择提醒对象",
                    )
                } else {
                    crate::error_codes::coded(
                        crate::error_codes::GROUP_REMIND_TARGETS_GONE,
                        "提醒对象都已不在群中",
                    )
                });
            }
            let out = crate::protocol::RemindPayload {
                target: p.target,
                actors: good,
                // 群侧不发起「抖动」（工具栏抖动只走 1:1 单聊）。
                shake: false,
                nudge: false,
            };
            let content = serde_json::to_string(&out).map_err(|e| e.to_string())?;
            return send_group_payload(
                s,
                &group_id,
                "remind",
                content,
                None,
                local_id.as_deref(),
                None,
            None,
                 )
            .await;
        }
        // 群强提醒回执（第 2 阶段）：stage 已在 parse 里校验
        // （alerted＝接收端已触发提醒处理；confirmed＝用户点「我知道了」）。
        // 出帧前现读成员身份，并要求 target 是本群一行真实的 remind。
        // 传输层 GroupAck 不是确认 —— 那只删 outbox 行（见
        // handle_group.rs 的 GroupAck 臂）。
        "remind_ack" => {
            crate::protocol::parse_remind_ack_payload(&content)?;
            let s = state.inner();
            {
                let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
                let group = db::get_group(&dbc, &group_id).ok_or_else(|| {
                    crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
                })?;
                if !group.members.iter().any(|m| m == &s.device_id) {
                    return Err(crate::error_codes::coded(
                        crate::error_codes::GROUP_SELF_NOT_MEMBER,
                        reject(s, &group_id, "remind_ack", "not_member", "你已不在该群中"),
                    ));
                }
                // content 里 target 的真实性现读后才出帧。
                let target = crate::protocol::parse_remind_ack_payload(&content)?.target;
                let valid = db::get_message_record(&dbc, &target)
                    .map(|m| m.conv_id == format!("group:{group_id}") && m.kind == "remind")
                    .unwrap_or(false);
                if !valid {
                    return Err(crate::error_codes::coded(
                        crate::error_codes::NUDGE_MISSING,
                        reject(s, &group_id, "remind_ack", "target_missing", "对应的强提醒不存在"),
                    ));
                }
            }
            return send_group_payload(
                s,
                &group_id,
                "remind_ack",
                content,
                None,
                local_id.as_deref(),
                None,
            None,
                 )
            .await;
        }
        _ => return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_FILE_KIND_UNSUPPORTED,
            "群聊不支持该消息类型",
        )),
    };
    let content = check_message_content(content)?;
    // 只有文本带 @ 名单：code / merge 里的 `@名字` 不算点名，与前端 `messageMentionsMe`
    // 的 kind 判据同口径 —— 这一层多带一份，接收端也只是丢掉。
    let mentions = if wire_kind == "text" {
        mentions.as_deref()
    } else {
        None
    };
    // 语言只属于代码消息；空串 / 非法归一成 None（未指定 ⇒ 接收端自动识别）。
    let lang = if wire_kind == "code" {
        crate::protocol::normalize_render_lang(lang.as_deref())
    } else {
        None
    };
    send_group_payload(
        state.inner(),
        &group_id,
        wire_kind,
        content,
        mentions,
        local_id.as_deref(),
        lang.as_deref(),
    None,
         )
    .await
}

/// 群任务标题上限：它是卡片上的一行标题，不是长文。
const MAX_TODO_TITLE_LEN: usize = 200;
/// 群任务描述上限：长文本说明，但仍要受控（避免单条任务撑爆事件日志）。
const MAX_TODO_DESC_LEN: usize = 4000;

/// 规范化「自定义类型名」（创建/更新两条命令共用，安全边界只能有一处）。
///
/// - `category == "custom"` ⇒ `custom_category` 必填、去空白后不能为空、不能超长；
/// - 其它三档 ⇒ 一律返回空串（调用方传来的残留文本由服务端清掉，不允许"任务类型但挂着
///   一段自定义名"这种半态）。
fn normalize_custom_category(category: &str, raw: Option<&str>) -> Result<String, String> {
    if category != "custom" {
        return Ok(String::new());
    }
    let name = raw.unwrap_or("").trim().to_string();
    if name.is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_TYPE_NAME_EMPTY,
            "自定义类型名称不能为空",
        ));
    }
    if name.chars().count() > crate::protocol::TODO_CUSTOM_CATEGORY_MAX_LEN {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_TYPE_NAME_TOO_LONG,
            format!(
                "自定义类型名称不能超过 {} 字",
                crate::protocol::TODO_CUSTOM_CATEGORY_MAX_LEN
            ),
        ));
    }
    Ok(name)
}

/// 规范化「自定义类型图标」（创建/更新两条命令共用，与 [`normalize_custom_category`] 同一处口径）。
///
/// - 非 custom 档 ⇒ 一律空串。残留的图标键由服务端清掉，不留「普通任务挂着一枚自定义图标」的半态
///   （与"非自定义类型挂着自定义名"是同一条约束的另一面，见上面那条函数注释）。
/// - custom 档 ⇒ 认白名单内的键；**没给或给空串都落成默认那枚**（"没挑"不等于"挑了一个空图标"，
///   界面需要一个确定的形状）；白名单外的值明确拒绝、不静默回落（同类型/状态/优先级那一族立场：
///   静默回落会把"界面给出一个后端不认的值"变成一条悄悄存成默认图标的任务）。
fn normalize_custom_icon(category: &str, raw: Option<&str>) -> Result<String, String> {
    if category != "custom" {
        return Ok(String::new());
    }
    let key = raw.unwrap_or("").trim().to_string();
    if key.is_empty() {
        return Ok(crate::protocol::TODO_CUSTOM_ICON_DEFAULT.to_string());
    }
    if !crate::protocol::todo_custom_icon_is_valid(&key) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_TYPE_ICON_INVALID,
            "自定义类型图标不合法",
        ));
    }
    Ok(key)
}

/// 归一关联时间：空串 = 清空（`None`）；非空必须是真实存在的 `YYYY-MM-DD` 日历日。
///
/// 「清空」与「没传」刻意分成两种输入：`None` 表示"这一格没改、沿用库里的值"，
/// `Some("")` 表示"用户明确清掉了" —— 若都折成 `None`，编辑时删掉日期就会被当成"没动"。
fn normalize_todo_related_on(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !crate::protocol::todo_related_on_is_valid(trimmed) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_RELATED_ON_INVALID,
            "关联时间不合法（应为 YYYY-MM-DD）",
        ));
    }
    Ok(Some(trimmed.to_string()))
}

/// 归一截止日期：与关联时间同一口径（`Some("")` = 明确清空；`None` = 这次不改）。
///
/// 为什么与 `related_on` 共用同一条校验：两者都是“只到年月日的日历日”，
/// 存时间戳再按 UTC/本地解释会在跨时区时变成前一天/后一天（ADR-0026）。
fn normalize_todo_due_at(raw: &str) -> Result<Option<String>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !crate::protocol::todo_due_at_is_valid(trimmed) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_DUE_INVALID,
            "截止日期不合法（应为 YYYY-MM-DD）",
        ));
    }
    Ok(Some(trimmed.to_string()))
}

/// 归一 + 校验一次请求里的任务标签：先 trim / 丢空串 / 去重，再按上限拒绝。
///
/// 去重放在这里而不是只靠数据库：重复标签如果进了载荷，前端会渲染出两枚同样的胶囊，
/// 而用户只看到"怎么多了一个"。数据库的 `(todo_id, tag)` 唯一约束是最后一道闸（反例自证在
/// `db/migration_tests.rs`），不是唯一一道。
fn normalize_todo_tags_param(raw: &[String]) -> Result<Vec<String>, String> {
    let tags = crate::protocol::normalize_todo_tags(raw);
    if !crate::protocol::todo_tags_are_valid(&tags) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_TAGS_INVALID,
            format!(
                "任务标签最多 {} 个，每个不超过 {} 字",
                crate::protocol::TODO_MAX_TAGS,
                crate::protocol::TODO_TAG_MAX_LEN
            ),
        ));
    }
    Ok(tags)
}

/// 创建一条群任务（任意成员）。
///
/// `todo_id` 用随机 id（`todo-<uuid>`）而不是"创建事件的 msg_id"：后续每一次改状态/改标题
/// 都是**重新发一份定义**，它们必须引用同一个键，而 msg_id 每次都会变。
#[allow(clippy::too_many_arguments)]
#[tauri::command(async)]
pub async fn send_group_todo(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    title: String,
    assignees: Vec<String>,
    description: Option<String>,
    images: Option<Vec<crate::protocol::TodoImage>>,
    category: Option<String>,
    custom_category: Option<String>,
    custom_icon: Option<String>,
    related_on: Option<String>,
    tags: Option<Vec<String>>,
    linked_from: Option<String>,
    owner_id: Option<String>,
    reviewer_ids: Option<Vec<String>>,
    due_at: Option<String>,
) -> Result<MessageRecord, String> {
    let s = state.inner();
    // 类型只在**给了值**时校验；没给就是缺省那一档（旧前端不传这一格也要能建任务）。
    // 非法值明确拒绝、不静默回落：静默回落会让"界面给出一个后端不认的值"变成一条悄悄存成
    // 普通任务的需求，而用户看不出自己选错了。
    let category = match category {
        Some(c) => {
            if !crate::protocol::todo_category_is_valid(&c) {
                return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_TYPE_INVALID,
            "任务类型不合法",
        ));
            }
            c
        }
        None => crate::protocol::default_todo_category(),
    };
    // 自定义名只在 category="custom" 时保留，非自定义类型由服务端清空（见函数注释）。
    let custom_category = normalize_custom_category(&category, custom_category.as_deref())?;
    // 图标同一条规矩的另一个面：只在 custom 档保留，非 custom 档清空（见 `normalize_custom_icon`）。
    let custom_icon = normalize_custom_icon(&category, custom_icon.as_deref())?;
    // 关联时间可选：没传 / 空串 → 没填；给了值必须是真实的 YYYY-MM-DD。
    let related_on = match related_on.as_deref() {
        Some(raw) => normalize_todo_related_on(raw)?,
        None => None,
    };
    // 标签可选：没传 = 不挂；传了就先归一/去重，再按上限校验。
    let tags = normalize_todo_tags_param(tags.as_deref().unwrap_or(&[]))?;
    // 责任模型字段（ADR-0026）：主负责人 / 验收人必须是本群真实成员；截止日同 related_on 口径。
    let owner_was_explicitly_empty = owner_id
        .as_deref()
        .map(|s| s.trim().is_empty())
        .unwrap_or(false);
    let (owner_id, reviewer_ids) = check_todo_responsibility(
        s,
        &group_id,
        owner_id.as_deref(),
        reviewer_ids.as_deref().unwrap_or(&[]),
    )?;
    let bot_owned = is_bot_owned_todo(&assignees);
    // 机器人任务的指派人只能是机器人本身（历史约定 + LOCKED 校验前提）。
    // 不拦的话「bot + 真人」会被当成 bot 任务锁死，真人指派人却永远改不了任务。
    if bot_owned && assignees.len() != 1 {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_BOT_ASSIGNEE_LOCKED,
            "机器人任务只能指派一个机器人，不能混入真人",
        ));
    }
    // 机器人任务保持旧规则：不接受人工责任字段（否则会造出「bot 任务 + 真人 owner」）。
    if bot_owned && (owner_id.is_some() || !reviewer_ids.is_empty() || due_at.is_some()) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_BOT_ASSIGNEE_LOCKED,
            "机器人任务不支持主负责人/验收人/截止日期",
        ));
    }
    // 过渡默认（S3 之前 UI 还没有“选负责人”这一格）：新建普通任务没指定负责人时，
    // 取**第一个指派人**当主负责人 —— 否则升级后每条新任务都会变成全群「待我接手」。
    // 新 UI 明确传空串 = 故意不设负责人（真正进入待接手）。
    let owner_id = resolve_created_todo_owner(
        &assignees,
        owner_id,
        owner_was_explicitly_empty,
        bot_owned,
    );
    // 阶段语义（ADR-0026 §4）：已有人负责 ⇒ 任务从「进行中」开始；无负责人 ⇒ 待接手。
    let status = if owner_id.is_some() {
        "doing".to_string()
    } else {
        crate::protocol::default_todo_status()
    };
    let due_at = match due_at.as_deref() {
        Some(raw) => normalize_todo_due_at(raw)?,
        None => None,
    };
    // 机器人任务保持旧规则：不进入人工责任模型（避免“真人接手机器人任务”这种越权形状）。
    let model = if bot_owned {
        String::new()
    } else {
        crate::protocol::TODO_MODEL_V2.to_string()
    };
    let title = title.trim().to_string();
    if title.is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_TITLE_EMPTY,
            "任务标题不能为空",
        ));
    }
    if title.chars().count() > MAX_TODO_TITLE_LEN {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_TITLE_TOO_LONG,
            format!("任务标题不能超过 {MAX_TODO_TITLE_LEN} 字"),
        ));
    }
    let description = description.unwrap_or_default().trim().to_string();
    if description.chars().count() > MAX_TODO_DESC_LEN {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_DESC_TOO_LONG,
            format!("任务描述不能超过 {MAX_TODO_DESC_LEN} 字"),
        ));
    }
    let images = images.unwrap_or_default();
    check_todo_assignees(s, &group_id, &assignees, true)?; // 创建：bot 必须存在且属于本群
    // 取号前先把能提前拒掉的都拒掉：编号一旦分配就消耗了，失败创建不能把号烧掉。
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let members = db::get_group(&dbc, &group_id)
            .map(|g| g.members)
            .ok_or_else(|| {
                crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
            })?;
        if !members.iter().any(|m| m == &s.device_id) {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_SELF_NOT_MEMBER,
                "你已不在该群中",
            ));
        }
    }
    // 关联来源（可选，用户 2026-11-13）：给了就必须是本群已存在的任务，防止指向不存在/群外任务。
    // 空串按"没关联"处理；两条任务各自独立管理，这一格只是溯源指针。
    let linked_from = match linked_from {
        Some(src) => {
            let src = src.trim().to_string();
            if src.is_empty() {
                None
            } else {
                let exists = {
                    let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
                    latest_todo_def(&dbc, &format!("group:{group_id}"), &src).is_some()
                };
                if !exists {
                    return Err(crate::error_codes::coded(
                        crate::error_codes::GROUP_TODO_LINKED_FROM_NOT_FOUND,
                        "关联的来源任务不存在",
                    ));
                }
                Some(src)
            }
        }
        None => None,
    };
    // 编号在**建这一条**时分配一次（锁只在取号期间持有：发出去的那条路径还要再锁一次 db）。
    let number = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::next_todo_number(&dbc, &group_id).map_err(|e| e.to_string())?
    };
    let payload = crate::protocol::TodoPayload {
        todo_id: format!("todo-{}", Uuid::new_v4()),
        number,
        title,
        assignees,
        status,
        creator: s.device_id.clone(),
        priority: crate::protocol::default_todo_priority(),
        category,
        custom_category,
        custom_icon,
        deleted: false,
        description,
        images,
        archived: false,
        done_at: None,
        related_on,
        tags,
        linked_from,
        owner_id,
        reviewer_ids,
        due_at,
        model,
        // 创建时还没有动作事件；第一次动作（接手/改派/提交验收…）才写。
        event: None,
    };
    let content = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    let todo_id = payload.todo_id.clone();
    let rec = send_group_payload(s, &group_id, "todo", content, None, None, None, None).await?;
    // §29 可观测性：任务这条链以前**一行日志都不打**（`commands` 目录 29 处 logger 无一与任务有关），
    // 于是"任务没同步过去"只能靠比对两侧的库来定位。这里补上起点：只记 id 与 kind，
    // **不记标题/描述**（那是用户内容，与"token 值不得入日志"同一族约束）。
    s.logger.info(
        "group",
        format!("群任务已建 task={todo_id} group={group_id} msg={}", rec.msg_id),
    );
    Ok(rec)
}

/// 任务详情回复（用户 2026-11-13）：任意群成员可回，独立事件消息（kind=todo_reply，Silent）。
///
/// 与 `send_group_reaction` 同构：不改进程任何任务定义，只追加一条回复事件；接收端按 todo_id
/// 折叠成平铺列表。对关联人（创建人 + 被指派人）的通知由前端 maybeNotify 单独放行。
/// `parent_reply_id` 给了就必须是本任务的一条真实回复（防悬空引用，界面"谁回复谁"才准）。
#[tauri::command(async)]
pub async fn send_group_todo_reply(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    todo_id: String,
    text: String,
    parent_reply_id: Option<String>,
) -> Result<MessageRecord, String> {
    let s = state.inner();
    let conv_id = format!("group:{group_id}");
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_REPLY_EMPTY,
            "回复内容不能为空",
        ));
    }
    if text.chars().count() > crate::protocol::MAX_TODO_REPLY_LEN {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_REPLY_TOO_LONG,
            format!("回复不能超过 {} 字", crate::protocol::MAX_TODO_REPLY_LEN),
        ));
    }
    // 目标任务必须存在；父回复（若给）必须是本任务的一条真实回复。两者都在锁内一次查清。
    // DB 校验丢进 spawn_blocking：SQLite 可能等锁数秒，不许占着 tokio worker（INV-P34）。
    let s_db = s.clone();
    let conv_db = conv_id.clone();
    let todo_db = todo_id.clone();
    let parent_db = parent_reply_id
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string);
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let dbc = s_db.db.lock().unwrap_or_else(|e| e.into_inner());
        if latest_todo_def(&dbc, &conv_db, &todo_db).is_none() {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_TODO_REPLY_TARGET_MISSING,
                "回复的任务不存在",
            ));
        }
        if let Some(parent) = parent_db {
            if !todo_reply_exists(&dbc, &conv_db, &todo_db, &parent) {
                return Err(crate::error_codes::coded(
                    crate::error_codes::GROUP_TODO_REPLY_PARENT_MISSING,
                    "被回复的那条回复不存在",
                ));
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("回复校验被线程池中断: {e}"))??;
    let payload = crate::protocol::TodoReplyPayload {
        todo_id,
        reply_id: format!("reply-{}", Uuid::new_v4()),
        parent_reply_id: parent_reply_id
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_string),
        text,
        deleted: false,
    };
    let content = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    send_group_payload(s, &group_id, "todo_reply", content, None, None, None, None).await
}

/// 删除自己发的一条任务回复（2026-12-17 用户：发错了但没处撤回/删除）。
///
/// 复用 `todo_reply` 事件通道发一条墓碑事件（同 reply_id、`deleted=true`、空正文）：
/// 不新增线上 kind ⇒ 不需要兼容位与老端协商；接收端折叠时按作者匹配隐藏原回复。
/// 只有原回复作者本人能删（命令层按库里的 sender_id 判，不信任参数自报）。
#[tauri::command(async)]
pub async fn delete_group_todo_reply(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    todo_id: String,
    reply_id: String,
) -> Result<MessageRecord, String> {
    let s = state.inner();
    let conv_id = format!("group:{group_id}");
    let reply_id = reply_id.trim().to_string();
    if reply_id.is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_REPLY_DELETE_MISSING,
            "要删除的回复不存在",
        ));
    }
    let s_db = s.clone();
    let conv_db = conv_id.clone();
    let todo_db = todo_id.clone();
    let reply_db = reply_id.clone();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let dbc = s_db.db.lock().unwrap_or_else(|e| e.into_inner());
        let Some(author) = todo_reply_author_of(&dbc, &conv_db, &todo_db, &reply_db) else {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_TODO_REPLY_DELETE_MISSING,
                "要删除的回复不存在",
            ));
        };
        if author.as_str() != s_db.device_id.as_str() {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_TODO_REPLY_DELETE_FORBIDDEN,
                "只能删除自己的回复",
            ));
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("删除回复校验被线程池中断: {e}"))??;
    let payload = crate::protocol::TodoReplyPayload {
        todo_id,
        reply_id,
        parent_reply_id: None,
        text: String::new(),
        deleted: true,
    };
    let content = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    send_group_payload(s, &group_id, "todo_reply", content, None, None, None, None).await
}

/// 一条未删除回复的作者（本任务下按 reply_id 命中）；找不到返回 None。
fn todo_reply_author_of(
    conn: &rusqlite::Connection,
    conv_id: &str,
    todo_id: &str,
    reply_id: &str,
) -> Option<String> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT sender_id, content FROM messages WHERE conv_id = ?1 AND kind = 'todo_reply' ORDER BY seq ASC, id ASC",
    ) else {
        return None;
    };
    let rows = stmt.query_map(rusqlite::params![conv_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    });
    let Ok(rows) = rows else { return None };
    for (sender, content) in rows.flatten() {
        if let Ok(p) = serde_json::from_str::<crate::protocol::TodoReplyPayload>(&content) {
            if !p.deleted && p.todo_id == todo_id && p.reply_id == reply_id {
                return Some(sender);
            }
        }
    }
    None
}

/// 某条回复是否真实存在（本任务下）：扫 `todo_reply` 事件按 reply_id 匹配。
/// 回复是低频轻量讨论，全量扫这一群的回复可接受；与前端 foldTodoReplies 同一口径。
/// ⚠️ 删除墓碑（`deleted=true`）不算存在：已删回复不能再被回复成父子关系。
fn todo_reply_exists(conn: &rusqlite::Connection, conv_id: &str, todo_id: &str, reply_id: &str) -> bool {
    let Ok(mut stmt) = conn.prepare(
        "SELECT content FROM messages WHERE conv_id = ?1 AND kind = 'todo_reply'",
    ) else {
        return false;
    };
    let rows = stmt.query_map(rusqlite::params![conv_id], |r| r.get::<_, String>(0));
    let Ok(rows) = rows else { return false };
    for content in rows.flatten() {
        if let Ok(p) = serde_json::from_str::<crate::protocol::TodoReplyPayload>(&content) {
            if !p.deleted && p.todo_id == todo_id && p.reply_id == reply_id {
                return true;
            }
        }
    }
    false
}

/// 机器人指派人的 id 前缀（2026-11-19）。机器人没有真实 device 身份，用 `bot:<botId>` 假 id
/// 当指派人 —— 这样不动协议/schema（Frozen Core），同时天然标记"这是机器人发的任务"。
const BOT_ASSIGNEE_PREFIX: &str = "bot:";

/// 这条 assignee 是不是机器人假身份；是则返回 botId 部分。
fn bot_id_of_assignee(a: &str) -> Option<&str> {
    a.strip_prefix(BOT_ASSIGNEE_PREFIX).filter(|id| !id.is_empty())
}

/// 这条任务是不是机器人发起的（指派人里含 bot: 即视为机器人任务 —— 建任务时机器人就是唯一指派人）。
fn is_bot_owned_todo(assignees: &[String]) -> bool {
    assignees.iter().any(|a| bot_id_of_assignee(a).is_some())
}

/// 纯判据：机器人任务的指派人是否被篡改（2026-11-19）。机器人任务的新指派人必须**逐字等于**
/// 库里那份（bot: 标识不可增删/替换）。拆成纯函数是为了单测能直接判，命令体只负责调用。
fn bot_assignee_locked_violation(old: &[String], new: &[String]) -> bool {
    is_bot_owned_todo(old) && old != new
}

/// 纯判据：给一条**真人任务**注入 bot 指派人（2026-11-19 review 发现）。
/// 一旦注入，任务就变成 bot-owned，其他成员随即失去"全员可编辑"——成员可主动触发的权限收缩。
/// 真人任务永远不许新增 bot: 指派人（机器人任务本身由创建走，不经过这里）。
fn bot_assignee_injection_violation(old: &[String], new: &[String]) -> bool {
    !is_bot_owned_todo(old) && is_bot_owned_todo(new)
}

/// 校验一个 bot: 指派人是否合法：bot 存在、scope=group、target.group_id 正好是当前群。
/// 三条缺一不可 —— 尤其跨群校验，防止真人在别的群里伪造一个 bot 指派混进来。
fn check_bot_assignee(s: &AppState, group_id: &str, bot_id: &str) -> Result<(), String> {
    let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
    let rec = crate::db::load_bot(&dbc, bot_id).map_err(|e| {
        crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_BOT_ASSIGNEE_INVALID,
            format!("读取机器人失败：{e}"),
        )
    })?;
    let rec = rec.ok_or_else(|| {
        crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_BOT_ASSIGNEE_INVALID,
            format!("机器人 {bot_id} 不存在"),
        )
    })?;
    let target_ok = rec.scope == "group"
        && rec.target.group_id.as_deref() == Some(group_id);
    if !target_ok {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_BOT_ASSIGNEE_INVALID,
            format!("机器人 {bot_id} 不属于本群"),
        ));
    }
    // 暂停/撤销的机器人不能当新任务指派人，否则造出"谁都改不了的僵尸任务"。
    if rec.status != "active" {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_BOT_ASSIGNEE_INVALID,
            format!("机器人 {bot_id} 不在可用状态"),
        ));
    }
    Ok(())
}

/// 被指派人必须**至少一个且都是群成员**（用户 2026-09-16：「每个任务可以给一个或多个人」）。
///
/// 为什么在命令层拦：指派人同时是**改状态的鉴权依据**（见 `may_update_todo`）——
/// 放进一个非成员会让这条任务对谁都"改不了状态"（谁都不是被指派人），而群里也没人认识它。
///
/// 2026-11-19：`bot:<botId>` 假身份也放行，但必须过 [`check_bot_assignee`]（存在 + 群机器人 +
/// 目标群匹配）。其余非 bot 指派人仍须是真实群成员。
/// `verify_bot_exists`：创建时 true（bot 必须存在且属于本群）；编辑时 false —— 机器人任务
/// 的指派人被 LOCKED 锁死、真人任务被 injection 校验挡住新增 bot，所以编辑时 bot 指派人一定是
/// 原样保留的存量；此时若 bot 已被删/移出群还强制校验，就会让这条任务永远无法编辑（只能删），
/// 而普通成员又无权删机器人任务 ⇒ 僵尸任务（2026-11-19 review 发现）。
fn check_todo_assignees(
    s: &AppState,
    group_id: &str,
    assignees: &[String],
    verify_bot_exists: bool,
) -> Result<(), String> {
    if assignees.is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_ASSIGNEE_REQUIRED,
            "请至少指派一名成员",
        ));
    }
    let members = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_group(&dbc, group_id)
            .map(|g| g.members)
            .ok_or_else(|| {
                crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
            })?
    };
    // ⚠️ `resolve_nickname` 内部会再锁一次 db，必须在放锁之后调用（见文件里那条同名注释）
    for a in assignees {
        if let Some(bot_id) = bot_id_of_assignee(a) {
            // 机器人假身份：创建时必须存在 + 是本群机器人（跨群/伪造一律拒）；
            // 编辑时跳过存在性校验（存量指派人可能因 bot 被删而失配，但 LOCKED 保证没被改）。
            if verify_bot_exists {
                check_bot_assignee(s, group_id, bot_id)?;
            }
            continue;
        }
        if !members.contains(a) {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_TODO_ASSIGNEE_NOT_MEMBER,
                reject(
                    s,
                    group_id,
                    "todo",
                    "not_member",
                    &format!("{} 不是群成员", resolve_nickname(s, a)),
                ),
            ));
        }
    }
    Ok(())
}

/// 归一 + 校验「主负责人 / 验收人」（ADR-0026 §1.5）。
///
/// 规则与指派人同源：必须是本群真实成员；`bot:` 假身份不能当主负责人/验收人
/// （机器人任务仍按旧规则把机器人放在 `assignees` 里，不进入人工责任模型）。
/// 验收人去重、去空、按 [`crate::protocol::TODO_MAX_REVIEWERS`] 封顶。
fn check_todo_responsibility_with_members(
    s: &AppState,
    members: &[String],
    owner_id: Option<&str>,
    reviewer_ids: &[String],
) -> Result<(Option<String>, Vec<String>), String> {
    let owner = match owner_id.map(str::trim).filter(|x| !x.is_empty()) {
        Some(raw) => {
            if bot_id_of_assignee(raw).is_some() {
                return Err(crate::error_codes::coded(
                    crate::error_codes::GROUP_TODO_BOT_ASSIGNEE_INVALID,
                    "主负责人不能是机器人",
                ));
            }
            if !members.iter().any(|m| m == raw) {
                return Err(crate::error_codes::coded(
                    crate::error_codes::GROUP_TODO_ASSIGNEE_NOT_MEMBER,
                    format!("主负责人 {} 不是群成员", resolve_nickname(s, raw)),
                ));
            }
            Some(raw.to_string())
        }
        None => None,
    };
    let mut reviewers: Vec<String> = Vec::new();
    for raw in reviewer_ids {
        let id = raw.trim();
        if id.is_empty() {
            continue;
        }
        if bot_id_of_assignee(id).is_some() {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_TODO_BOT_ASSIGNEE_INVALID,
                "验收人不能是机器人",
            ));
        }
        if !members.iter().any(|m| m == id) {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_TODO_ASSIGNEE_NOT_MEMBER,
                format!("验收人 {} 不是群成员", resolve_nickname(s, id)),
            ));
        }
        if !reviewers.iter().any(|x| x == id) {
            reviewers.push(id.to_string());
        }
        if reviewers.len() > crate::protocol::TODO_MAX_REVIEWERS {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_TODO_REVIEWERS_INVALID,
                format!(
                    "验收人最多 {} 位",
                    crate::protocol::TODO_MAX_REVIEWERS
                ),
            ));
        }
    }
    Ok((owner, reviewers))
}

/// 从库里读群成员后再校验责任字段（创建路径用；更新路径已有成员表，走 `_with_members`）。
fn check_todo_responsibility(
    s: &AppState,
    group_id: &str,
    owner_id: Option<&str>,
    reviewer_ids: &[String],
) -> Result<(Option<String>, Vec<String>), String> {
    let members = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        crate::db::get_group(&dbc, group_id)
            .map(|g| g.members)
            .ok_or_else(|| {
                crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
            })?
    };
    check_todo_responsibility_with_members(s, &members, owner_id, reviewer_ids)
}

/// 新建任务时**主负责人**的过渡默认（ADR-0026，S3 之前 UI 还没有“选负责人”那一格）。
///
/// - 未传负责人（`None`）= 取第一个指派人（否则升级后每条新任务都会变成全群「待我接手」）；
/// - 明确传空串（`explicit_empty`）= 故意不设负责人（真正进入待接手）；
/// - 机器人任务保持旧规则（`model` 为空，不进入人工责任模型）。
fn resolve_created_todo_owner(
    assignees: &[String],
    owner: Option<String>,
    explicit_empty: bool,
    bot_owned: bool,
) -> Option<String> {
    if owner.is_none() && !explicit_empty && !bot_owned {
        assignees.first().cloned()
    } else {
        owner
    }
}

/// 取某个任务在**本机消息库**里的最新定义（LWW：`(seq desc, msg_id desc)`）。
///
/// 为什么后端也要做这一步：命令层要判权就得知道这条任务的 `creator` 与 `assignees`，
/// 而它们只存在于事件日志里（这些特性没有专表，见 ADR-0018）。这里只取"最新一条定义"
/// 这一件事、不做完整折叠；**LWW 规则必须与前端 `src/utils/todos.ts` 的 `newer()` 一致**
/// （`(seq, msg_id)` 元组比较，同 seq 时按 msg_id 字符串比）。
///
/// ★ 还有一条必须与前端 `carryAbsentTodoFields` 一致的规矩（两份实现、改动要同批改两边）：
/// `priority` / `category` / `number` 这三格，**最新那一份载荷没说**（键不存在，或值本端
/// 读不出合法档位）时，往更旧的几份里找最近说过的值**沿用**；`number` 再优先认创建那一条
/// （`kind = 'todo'`）—— 它是创建那一刻定死的绝对坐标。
/// 不这么做的真实后果：`4.31.14` 之前的对端结构体里根本没有这三格，它改一次状态就把
/// 类型抹回「普通任务」、优先级抹回「常规」、编号抹成 0；而这里返回的 def 还是**判权的输入**
/// （三条窄道逐字比对类型与优先级）⇒ 抹平之后连"谁能改这条任务"都跟着错。
///
/// 已删除（墓碑）的定义照样返回：改/删的鉴权同样需要它的 creator。
fn latest_todo_def(
    conn: &rusqlite::Connection,
    conv_id: &str,
    todo_id: &str,
) -> Option<crate::protocol::TodoPayload> {
    let mut stmt = conn
        .prepare(
            // 两种 kind 都要看：创建是 `todo`、后续每次改动是 `todo_update`，
            // 它们同属一条 LWW 序列（载荷同构）。
            "SELECT kind, content FROM messages WHERE conv_id = ?1 AND kind IN ('todo', 'todo_update') \
             ORDER BY seq DESC, msg_id DESC",
        )
        .ok()?;
    let rows = stmt
        .query_map(rusqlite::params![conv_id], |r| {
            Ok::<_, rusqlite::Error>((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .ok()?;
    let mut latest: Option<crate::protocol::TodoPayload> = None;
    // 这三格的"最近说过的值"：从新到旧扫，第一个说到的（可能就是最新那一份）胜出。
    let mut carry_priority: Option<String> = None;
    let mut carry_category: Option<String> = None;
    let mut carry_number: Option<i64> = None;
    // 自定义类型名同理：旧版本对端不认识 custom 档，它重建的载荷不会带这一格，
    // 不沿用就会把已经输入过的自定义名抹成空串（自定义类型没有名字 = 下次保存被服务端拒）。
    let mut carry_custom_category: Option<String> = None;
    // 图标是同一条沿用规矩的另一个面：老对端重建的载荷不带这一格，不沿用就会把用户挑过的
    // 图标抹回默认那枚（名字那一格已经为这个坑写过注释 —— 两个面必须一起想）。
    let mut carry_custom_icon: Option<String> = None;
    // 关联时间：外层 `Some` = 这一份载荷**明确说过**这一格；内层 `None` = 明确清空。
    // 键不存在 = 没说（继续往旧载荷找），空串/null = 说了没有。
    let mut carry_related_on: Option<Option<String>> = None;
    // 标签同理（2026-11-05）：`Some(vec![])` = 明确清空；键不存在 = 没说（老对端重建的载荷不认识这一格）。
    let mut carry_tags: Option<Vec<String>> = None;
    // 关联来源（2026-11-13）：创建时定死、更新沿用。老对端不认识这一格 ⇒ 重建的载荷不带键，
    // 不沿用就会把"它是从哪条任务来的"抹成无关联。三态同 related_on：没带=沿用，null/空=无关联。
    let mut carry_linked_from: Option<Option<String>> = None;
    // 责任模型字段（ADR-0026）：与上面同一条“没带=沿用”规矩。
    // 这是老客户端兼容的关键：旧结构体没有这些键，它改一次标题就会把主负责人/验收人/截止日
    // 抹成空；不沿用等于让一次无关编辑悄悄清掉责任。
    let mut carry_owner: Option<Option<String>> = None;
    let mut carry_reviewers: Option<Vec<String>> = None;
    let mut carry_due: Option<Option<String>> = None;
    let mut carry_model: Option<String> = None;
    let mut carry_event: Option<crate::protocol::TodoEventCtx> = None;
    // 创建那一条说过的号：绝对坐标，压过任何一份更新里的号。DESC 扫到最后一刻 = 最旧那条创建。
    let mut created_number: Option<i64> = None;
    for row in rows.flatten() {
        let (kind, content) = row;
        // 先按 Value 读**键在不在**：`TodoPayload` 的 `serde(default)` 会把"没带"抹成默认值，
        // 而那正是这条规矩要区分的两种情况。
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&content) else {
            continue;
        };
        let stated_priority = v
            .get("priority")
            .and_then(|x| x.as_str())
            .filter(|s| crate::protocol::todo_priority_is_valid(s))
            .map(str::to_string);
        let stated_category = v
            .get("category")
            .and_then(|x| x.as_str())
            .filter(|s| crate::protocol::todo_category_is_valid(s))
            .map(str::to_string);
        let stated_number = v.get("number").and_then(|x| x.as_i64()).filter(|n| *n > 0);
        let stated_custom = v
            .get("custom_category")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| {
                !s.is_empty() && s.chars().count() <= crate::protocol::TODO_CUSTOM_CATEGORY_MAX_LEN
            })
            .map(str::to_string);
        // "没带键"= 没说（可以沿用），"带了但值不在白名单"= 脏数据（不沿用）。
        let stated_icon = v
            .get("custom_icon")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| s.is_empty() || crate::protocol::todo_custom_icon_is_valid(s))
            .map(str::to_string);
        let stated_related_on: Option<Option<String>> = match v.get("related_on") {
            None => None,
            Some(serde_json::Value::Null) => Some(None),
            Some(serde_json::Value::String(s)) => {
                let s = s.trim();
                if s.is_empty() {
                    Some(None)
                } else if crate::protocol::todo_related_on_is_valid(s) {
                    Some(Some(s.to_string()))
                } else {
                    None // 脏值 = 没说（与 priority/category 同口径，继续往旧载荷找）
                }
            }
            _ => None,
        };
        // 键在不在 → 三态：没带 = 沿用；数组（含空数组）= 说过，归一后采用；非数组 = 脏值当没说。
        let stated_tags: Option<Vec<String>> = match v.get("tags") {
            None => None,
            Some(serde_json::Value::Array(a)) => {
                let raw: Vec<String> = a
                    .iter()
                    .filter_map(|x| x.as_str())
                    .map(str::to_string)
                    .collect();
                Some(crate::protocol::normalize_todo_tags(&raw))
            }
            _ => None,
        };
        // 关联来源三态同 related_on：没带键=沿用；null/空串=无关联；非空串=说过来源。
        let stated_linked_from: Option<Option<String>> = match v.get("linked_from") {
            None => None,
            Some(serde_json::Value::Null) => Some(None),
            Some(serde_json::Value::String(s)) => {
                let s = s.trim();
                if s.is_empty() { Some(None) } else { Some(Some(s.to_string())) }
            }
            _ => None,
        };
        // 主负责人/截止日：三态同 related_on（键缺失=沿用；null/空串=明确清空；合法值=覆盖）。
        let stated_owner: Option<Option<String>> = match v.get("owner_id") {
            None => None,
            Some(serde_json::Value::Null) => Some(None),
            Some(serde_json::Value::String(s)) => {
                let s = s.trim();
                if s.is_empty() {
                    Some(None)
                } else {
                    Some(Some(s.to_string()))
                }
            }
            _ => None,
        };
        // 验收人：键缺失 = 沿用；数组（含空数组）= 说过，归一后采用；非数组 = 脏值当没说。
        let stated_reviewers: Option<Vec<String>> = match v.get("reviewer_ids") {
            None => None,
            Some(serde_json::Value::Array(a)) => {
                // 与前端 `readTodoReviewers` 同一口径：去空、按首次出现去重、封顶。
                // 两处不一致会让 Rust 的 def（判权输入）与前端折叠结果不同。
                let mut out: Vec<String> = Vec::new();
                for x in a {
                    let Some(id) = x.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    if out.iter().any(|y| y == id) {
                        continue;
                    }
                    out.push(id.to_string());
                    if out.len() >= crate::protocol::TODO_MAX_REVIEWERS {
                        break;
                    }
                }
                Some(out)
            }
            _ => None,
        };
        let stated_due: Option<Option<String>> = match v.get("due_at") {
            None => None,
            Some(serde_json::Value::Null) => Some(None),
            Some(serde_json::Value::String(s)) => {
                let s = s.trim();
                if s.is_empty() {
                    Some(None)
                } else if crate::protocol::todo_due_at_is_valid(s) {
                    Some(Some(s.to_string()))
                } else {
                    None // 脏值 = 没说（与 priority/category 同口径）
                }
            }
            _ => None,
        };
        // 责任模型版本只认空串/`v2`；未知值当没说（不把未来版本猜成 v2）。
        let stated_model: Option<String> = v
            .get("model")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| crate::protocol::todo_model_is_valid(s))
            .map(str::to_string);
        // 事件上下文：键缺失 = 沿用；对象 = 覆盖（只认白名单事件类型）。
        let stated_event: Option<crate::protocol::TodoEventCtx> = v
            .get("event")
            .and_then(|x| serde_json::from_value::<crate::protocol::TodoEventCtx>(x.clone()).ok())
            .filter(|e| crate::protocol::todo_event_type_is_valid(&e.event_type));
        let Ok(p) = serde_json::from_value::<crate::protocol::TodoPayload>(v) else {
            continue;
        };
        if p.todo_id != todo_id {
            continue;
        }
        if latest.is_none() {
            latest = Some(p);
        }
        if carry_priority.is_none() {
            carry_priority = stated_priority;
        }
        if carry_category.is_none() {
            carry_category = stated_category;
        }
        if carry_number.is_none() {
            carry_number = stated_number;
        }
        if carry_custom_category.is_none() {
            carry_custom_category = stated_custom;
        }
        if carry_custom_icon.is_none() {
            carry_custom_icon = stated_icon;
        }
        if carry_related_on.is_none() {
            carry_related_on = stated_related_on;
        }
        if carry_tags.is_none() {
            carry_tags = stated_tags;
        }
        if carry_linked_from.is_none() {
            carry_linked_from = stated_linked_from;
        }
        if carry_owner.is_none() {
            carry_owner = stated_owner;
        }
        if carry_reviewers.is_none() {
            carry_reviewers = stated_reviewers;
        }
        if carry_due.is_none() {
            carry_due = stated_due;
        }
        if carry_model.is_none() {
            carry_model = stated_model;
        }
        if carry_event.is_none() {
            carry_event = stated_event;
        }
        if kind == "todo" && stated_number.is_some() {
            created_number = stated_number;
        }
    }
    let mut p = latest?;
    // "没说"沿用已知的；说了的已经在最新那份里了，这里赋回同一个值是恒等。
    if let Some(x) = carry_priority {
        p.priority = x;
    }
    if let Some(x) = carry_category {
        p.category = x;
    }
    if let Some(n) = created_number.or(carry_number) {
        p.number = n;
    }
    // 关联时间：最新一份"说了"就用它（null/空串 = 明确清空）；"没说"则沿用最近说过的那一天。
    p.related_on = carry_related_on.flatten();
    // 标签：最新一份说了（含空数组）就用它；"没说"则沿用更早那份说过的；都没说过 = 空。
    p.tags = carry_tags.unwrap_or_default();
    // 关联来源：创建时定死、更新沿用；老对端不带这一格时沿用更早那份说过的来源。
    p.linked_from = carry_linked_from.flatten();
    // 主负责人：最新一份“说了”就用它（null = 明确清空）；“没说”沿用更早那份说过的。
    if let Some(owner) = carry_owner {
        p.owner_id = owner;
    }
    // 验收人：最新一份说了（含空数组）就用它；“没说”沿用更早那份说过的；都没说过 = 空。
    p.reviewer_ids = carry_reviewers.unwrap_or_default();
    // 截止日与关联时间同口径。
    p.due_at = carry_due.flatten();
    // 最新那份没带/带了未来版本（未知值）时沿用已知模型；都不认识就按旧版（""）处理。
    // 与前端 `readTodoModel` 同口径：未知版本不能被原样写回，也不能猜成 v2。
    if !crate::protocol::todo_model_is_valid(&p.model) || p.model.is_empty() {
        p.model = carry_model
            .filter(|m| crate::protocol::todo_model_is_valid(m) && !m.is_empty())
            .unwrap_or_default();
    }
    // 事件：最新一份没带时沿用更早那份说过的（旧对端重建载荷会丢这一格）。
    if p.event.is_none() {
        p.event = carry_event;
    }
    // 只有最新那份的类型仍是 custom 时才补名字：非 custom 档的载荷里带不带文本都无意义
    //（保存时服务端会清空），这里也不该把旧名字复活。
    if p.custom_category.is_empty() && p.category == "custom" {
        if let Some(name) = carry_custom_category {
            p.custom_category = name;
        }
    }
    // 图标同一档处理；补一步"还是空就落成默认那枚"：我们保存的 custom 行永远带一个白名单内的键，
    // 所以到这里仍为空 ⇒ 这份载荷来自不认识图标的那一端，界面需要的是一个确定的形状而不是空白。
    if p.category == "custom" {
        if p.custom_icon.is_empty() {
            if let Some(icon) = carry_custom_icon {
                p.custom_icon = icon;
            }
        }
        if p.custom_icon.is_empty() {
            p.custom_icon = crate::protocol::TODO_CUSTOM_ICON_DEFAULT.to_string();
        }
    }
    Some(p)
}

/// 谁能改一条任务 —— **纯函数**，便于单测。
///
/// 档位只有两档，判据是"这次改动**是不是**结构改动"（结构 = 改标题 / 删除，
/// 见调用点的 `edits_structure`）：
///
/// | 改动 | 允许谁 |
/// |---|---|
/// | 改标题 / 删除（结构） | 创建者 **或** 群主 |
/// | 其余（描述 / 图片 / 指派人 / 状态） | 创建者 **或** 群主 **或** 当前被指派人 |
///
/// ⚠️ 「归档」与「还原」不在这两档里 —— 它们各有一条只对**群成员**开放的窄档
/// （[`may_change_todo`]），因为"把干完的活收起来 / 再拎回来"是每个成员都在做的整理动作。
///
/// 只需这一个输入 ⇒ 参数里没有 `edits_assignees`（v4.23.1 删的）：放宽群主权限之后，
/// "改指派人"与"只改状态"落在同一档，那个入参一次都没被读过，而表上还在单独讲它
/// ⇒ 说明与实现各说一份。
///
/// 为什么被指派人能改指派人（用户 2026-09-17）：被 @ 的人也该能把自己手上的活转派 / 加人 /
/// 补描述与截图，否则「创建者请假了、指派的人干不了」就成了死结。但标题与删除是
/// **任务归属**，仍只归创建者或群主 —— 所以判定必须**先问是不是结构改动**，否则
/// 「同时改指派人 + 标题」会被被指派人那一档一并放行。
///
/// 为什么群主「什么都能改」（用户 2026-09-20：「群主不能编辑群任务」）：此前群主只被允许
/// 改标题 / 删除 / 改指派人，而**描述 / 图片 / 状态**落进了「被指派人」那一档 ——
/// 群主在编辑表单里改了描述或状态、点保存，就会收到
/// 「只有创建者或被指派人可以修改任务状态」。群主是群的管理者，成员创建的任务它也该能编辑。
fn may_update_todo(
    def: &crate::protocol::TodoPayload,
    actor: &str,
    group_creator: &str,
    group_admins: &[String],
    edits_structure: bool,
) -> bool {
    if def.creator == actor || group_creator == actor || group_admins.iter().any(|a| a == actor) {
        return true;
    }
    // 被指派人：能改指派人 / 状态（两者判定相同），但不能改结构（标题 / 描述 / 图片 / 删除）。
    if edits_structure {
        return false;
    }
    def.assignees.iter().any(|a| a == actor)
}

/// 两条图片元数据列表是否**逐字段相同**（`TodoImage` 没有 `PartialEq`，在此就地比）。
fn same_images(
    a: &[crate::protocol::TodoImage],
    b: &[crate::protocol::TodoImage],
) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.id == y.id
                && x.name == y.name
                && x.size == y.size
                && x.sha256 == y.sha256
                && x.subtype == y.subtype
        })
}

/// 一次改动请求里需要**与库里最新定义逐字段比对**的那些字段。
///
/// 为什么打包成一个入参：这两条窄档的判据都是"除了一位别的都不许动"，
/// 比对的字段一共八个；按位置参数摊开就是十个入参（读调用点时看不出谁是谁），
/// 抽成结构体之后"窄"这件事本身就是类型说的。
struct TodoEdit<'a> {
    deleted: bool,
    title: &'a str,
    status: &'a str,
    assignees: &'a [String],
    description: &'a str,
    images: &'a [crate::protocol::TodoImage],
    archived: Option<bool>,
    priority: &'a str,
    category: &'a str,
    custom_category: &'a str,
    custom_icon: &'a str,
    /// 归一后的关联时间（`""` = 没有）。窄档要逐字比这一格：成员不能借归档/还原/认领顺手改日期。
    related_on: &'a str,
    /// 归一后的标签。窄档同样逐字比：成员不能借归档/还原/认领/删除顺手改标签。
    tags: &'a [String],
    /// 主负责人（`None` = 无主）。成员窄档逐字比：不能借归档/还原/认领顺手换负责人。
    owner_id: Option<&'a str>,
    /// 验收人。窄档逐字比。
    reviewer_ids: &'a [String],
    /// 归一后的截止日期（`""` = 没有）。窄档逐字比。
    due_at: &'a str,
}

/// 本次请求是否**只动归档位**：其余字段与库里最新定义逐字相同，且归档值确实翻转了。
///
/// 这条判据是成员窄档的入口之一，所以宁可写得死板：「改标题顺带归档」「改状态顺带归档」
/// 都不算 —— 否则任何人拿一条归档请求就能顺着这条口子改到不该改的字段。
/// `Some(!def.archived)` 同时钉住了"确实是一次改动"（传了相同值 = 没改，不进这一档）。
fn archive_only_change(def: &crate::protocol::TodoPayload, e: &TodoEdit<'_>) -> bool {
    !e.deleted
        && e.archived == Some(!def.archived)
        && e.title == def.title
        && e.status == def.status
        && e.assignees == def.assignees
        && e.description == def.description
        && same_images(e.images, &def.images)
        // 只改优先级不算"只动归档位"：那条窄档对整个群都放行，优先级不该顺着它进去
        && e.priority == def.priority
        // 类型同理：需求改成缺陷、缺陷改成普通任务，都是**内容改动**不是归档
        && e.category == def.category
        // 自定义类型名同理：它是类型的一部分，成员归档时不许顺手改掉
        && e.custom_category == def.custom_category
        && e.custom_icon == def.custom_icon
        && e.related_on == def.related_on.as_deref().unwrap_or("")
        && e.tags == def.tags.as_slice()
        // 责任模型三格同理：归档是对全群放行的窄档，不能顺着它换负责人/验收人/截止日。
        && e.owner_id == def.owner_id.as_deref()
        && e.reviewer_ids == def.reviewer_ids.as_slice()
        && e.due_at == def.due_at.as_deref().unwrap_or("")
}

/// 本次请求是否**只是"还原"**：库里状态是终态（完成/做不了），请求把它退回「待办」，
/// 其余字段逐字相同。
///
/// 为什么"还原"要看状态而不是看归档位：`resolve_done_archive` 对**非终态**一律写回
/// `archived=false, done_at=None` ⇒ 客户端只要把状态退回待办，归档位与完成时间自动就被清了。
/// 所以"还原"这件事在后端只有**一个**入参可变，正好能像归档那样判得死板。
/// ⚠️ 方向是单向的（只允许「终态 → todo」）：反方向「把待办直接改成完成」是真正的
/// 完成动作，仍归创建者 / 群主 / 被指派人 —— 否则任何人都能替别人宣布干完了。
fn reopen_only_change(def: &crate::protocol::TodoPayload, e: &TodoEdit<'_>) -> bool {
    !e.deleted
        && crate::protocol::todo_status_is_terminal(&def.status)
        && e.status == "todo"
        && e.title == def.title
        && e.assignees == def.assignees
        && e.description == def.description
        && same_images(e.images, &def.images)
        // ⚠️ 这两格以前**没比**：那条写归档窄档的理由（"对整个群放行的口子不该让人顺着改内容"）
        // 对还原这一档同样成立 —— 漏比的后果是任何成员都能拿一次终态 → 待办顺带把优先级
        // 或类型改掉，而界面上只看得到"有人把它还原了"。补成与归档那一档同一口径。
        && e.priority == def.priority
        && e.category == def.category
        && e.custom_category == def.custom_category
        && e.custom_icon == def.custom_icon
        && e.related_on == def.related_on.as_deref().unwrap_or("")
        && e.tags == def.tags.as_slice()
        && e.owner_id == def.owner_id.as_deref()
        && e.reviewer_ids == def.reviewer_ids.as_slice()
        && e.due_at == def.due_at.as_deref().unwrap_or("")
}

/// 请求的指派人名单是否正好等于「原名单 + 末尾追加 actor」这一个改动。
///
/// 写成形状判定而不是"包含 actor 就行"：这条窄档对整个群放行，任何多出来的位
/// （踢掉别人、加进别人、换顺序）都必须落回创建者/群主那一档。
fn assignees_are_def_plus_actor(def: &[String], req: &[String], actor: &str) -> bool {
    req.len() == def.len() + 1
        && req.last().map(|x| x == actor).unwrap_or(false)
        && !def.iter().any(|a| a == actor)
        && req[..req.len() - 1] == *def
}

/// 本次请求是否**只是"认领一条需求"**：库里类型是 `requirement`、actor 原本不在名单里，
/// 请求恰好把他自己追加到末尾，其余字段逐字相同。
///
/// 为什么不新增 `claimed` 字段、也不新增权限位（用户那句「认领后他要有关联人的全部权限」）：
/// `assignees` **本来就是**改状态的判权依据 —— 把自己加进去，那些权限自动跟着来。
/// 多一个字段只会多一个可以和 `assignees` 吵架的状态。
/// ⚠️ 只开给「需求」：普通任务与缺陷仍要"被指派才有权限"，否则任何人都能把自己塞进
/// 别人的缺陷里再宣布它完成。
fn claim_only_change(def: &crate::protocol::TodoPayload, actor: &str, e: &TodoEdit<'_>) -> bool {
    !e.deleted
        && !def.archived
        && def.category == "requirement"
        && e.category == def.category
        && e.title == def.title
        && e.status == def.status
        && e.description == def.description
        && e.priority == def.priority
        // 认领不许顺带归档（那是归档那一档的事）
        && e.archived.is_none()
        && same_images(e.images, &def.images)
        // 类型名也是"内容"，成员窄档不许顺着认领改掉
        && e.custom_category == def.custom_category
        && e.custom_icon == def.custom_icon
        && e.related_on == def.related_on.as_deref().unwrap_or("")
        && e.tags == def.tags.as_slice()
        && e.owner_id == def.owner_id.as_deref()
        && e.reviewer_ids == def.reviewer_ids.as_slice()
        && e.due_at == def.due_at.as_deref().unwrap_or("")
        && assignees_are_def_plus_actor(&def.assignees, e.assignees, actor)
}

/// 本次请求是否**只动了"属性"**：关联时间 / 任务类型 / 任务标签（用户 2026-11-05）。
///
/// 这三件在详情页与状态下拉是同一交互（任何群成员随时可改），所以单独开一条成员窄档；
/// 标题 / 指派人 / 状态 / 描述 / 图片 / 归档 / 删除仍逐字相同 —— 不能借着"改标签"
/// 顺手改掉任何一项。优先级也**不在**这一档：它仍是创建者/群主/指派人的权限。
fn attributes_only_change(def: &crate::protocol::TodoPayload, e: &TodoEdit<'_>) -> bool {
    !e.deleted
        && e.title == def.title
        && e.status == def.status
        && e.assignees == def.assignees
        && e.description == def.description
        && same_images(e.images, &def.images)
        && e.archived.is_none()
        && e.priority == def.priority
        // 负责人/验收人/截止日**不是**“属性”：它们改的是责任与时间承诺，不能走这条全群窄档。
        && e.owner_id == def.owner_id.as_deref()
        && e.reviewer_ids == def.reviewer_ids.as_slice()
        && e.due_at == def.due_at.as_deref().unwrap_or("")
        && (e.category != def.category
            || e.custom_category != def.custom_category
            || e.custom_icon != def.custom_icon
            || e.related_on != def.related_on.as_deref().unwrap_or("")
            || e.tags != def.tags.as_slice())
}

/// 这条任务**实际上**是否处于归档态：显式归档，或终态（完成/做不了）满
/// [`crate::protocol::TODO_AUTO_ARCHIVE_DAYS`] 天。
///
/// 为什么后端也要这份判定：前端 `isEffectivelyArchived` 是**同一条口径**
/// （自动归档纯前端计算、不落库），而"已归档任务全体成员可删"的判权在后端。
/// 只认 `def.archived` 的话，一条"完成满 7 天"的任务在界面上躺在「已归档」里、
/// 删除按钮也在，点下去却会被后端拒 —— 那正是本仓最忌的"界面给了一个点了没用的按钮"。
fn effectively_archived(def: &crate::protocol::TodoPayload, now: i64) -> bool {
    if def.archived {
        return true;
    }
    crate::protocol::todo_status_is_terminal(&def.status)
        && def.done_at.is_some_and(|done| {
            now - done >= crate::protocol::TODO_AUTO_ARCHIVE_DAYS * 24 * 60 * 60 * 1000
        })
}

/// 本次请求是否**只是"删除一条已归档任务"**：库里已归档（含自动归档）、请求把它落成墓碑，其余字段逐字相同。
///
/// 为什么单独开一档（用户 2026-10-27：「已归档的可以加一个删除功能，全体群成员都能删」）：
/// 归档区是"已经没人要的活"的收容所，清理由全群共同维护才成立；而**未归档任务**的删除仍是
/// 结构改动（创建者/群主），否则任何人都能删掉别人正在做的事。
/// 与归档那两档同一形状：宁可写得死板 —— 删的同时夹带改标题/状态/指派人/图片都不算这一档。
fn delete_archived_change(
    def: &crate::protocol::TodoPayload,
    e: &TodoEdit<'_>,
    now: i64,
) -> bool {
    e.deleted
        && !def.deleted
        && effectively_archived(def, now)
        && e.title == def.title
        && e.status == def.status
        && e.assignees == def.assignees
        && e.description == def.description
        && same_images(e.images, &def.images)
        // `Some(..)` = 这次请求还想顺手改归档位 ⇒ 不是"只删除"
        && e.archived.is_none()
        && e.priority == def.priority
        && e.category == def.category
        && e.custom_category == def.custom_category
        && e.custom_icon == def.custom_icon
        && e.related_on == def.related_on.as_deref().unwrap_or("")
        && e.tags == def.tags.as_slice()
        && e.owner_id == def.owner_id.as_deref()
        && e.reviewer_ids == def.reviewer_ids.as_slice()
        && e.due_at == def.due_at.as_deref().unwrap_or("")
}

/// 「成员窄档」：只服务**本群成员**的五条窄动作
/// （归档 / 还原 / 认领一条需求 / 删除已归档 / 只改任务属性）。
#[derive(Clone, Copy, Default)]
struct MemberLane {
    archive_only: bool,
    reopen_only: bool,
    claim_only: bool,
    delete_archived: bool,
    /// 只改关联时间 / 任务类型 / 任务标签（用户 2026-11-05：全体成员随时可改）。
    attributes_only: bool,
    is_member: bool,
}

impl MemberLane {
    fn allows(self) -> bool {
        self.is_member
            && (self.archive_only
                || self.reopen_only
                || self.claim_only
                || self.delete_archived
                || self.attributes_only)
    }
}

/// 命令层的总判权：[`may_update_todo`] 的两档，外加 [`MemberLane`] 那五条放宽档。
///
/// 归档、还原与"删除已归档"放宽给**全体群成员**（用户 2026-09-24：「群里所有人都可以归档」，
/// 同日追加：「归档和被归档的数据还原，任何人都可以操作，其他权限不变」；
/// 2026-10-27 又追加：「已归档的可以加一个删除功能」，同样全体成员可删）。
/// 三条前提：① 改动必须真的只落在那一位上（[`archive_only_change`] / [`reopen_only_change`]）；
/// ② 必须是本群成员（归档/还原是群内协作动作，不给外人）；③ 归档只在「完成」态成立，
/// 由调用点显式拒绝"归档一条未完成的任务"（见 `update_group_todo`）。
///
/// **其余一切**（改标题 / 描述 / 图片 / 指派人 / 状态 / 删除）仍然只走前两档 ——
/// 尤其"完成"这个动作没有放宽：成员能把干完的活收进归档、也能把它拎回来，
/// 但不能替别人宣布干完了。
fn may_change_todo(
    def: &crate::protocol::TodoPayload,
    actor: &str,
    group_creator: &str,
    group_admins: &[String],
    edits_structure: bool,
    lane: MemberLane,
) -> bool {
    // 2026-11-19 产品决策：真人发的任务，**全体群成员都能编辑**（等同创建者 —— 改标题、
    // 指派人、状态、描述、删除都可）。机器人发的任务（assignees 含 bot:）例外：真人不放行
    // 全改，仍走原来的两档 + 成员窄档（指派人已被上面的 LOCKED 校验锁死，真人改不了）。
    if lane.is_member && !is_bot_owned_todo(&def.assignees) {
        return true;
    }
    may_update_todo(def, actor, group_creator, group_admins, edits_structure) || lane.allows()
}

/// 终态（完成 / 做不了）与归档字段的**权威推导**（纯函数，便于单测）。
///
/// 口径（用户 2026-09-17：「完成以后手动归档」；2026-10-12「做不了与完成同族，可归档」）：
/// - **非终态** ⇒ 一律 `(archived=false, done_at=None)` —— "重新打开"就等于把它从归档里拿回来；
/// - **终态** ⇒ `done_at` **沿用原值**（只在首次进入终态时记 `now`），否则用户改个标题就把
///   7 天自动归档的计时重置了；`archived` 只由**显式请求**决定（`None` = 保留原值）。
///
/// 两处都刻意**不接受客户端自报 `done_at`** ⇒ 无法伪造"完成时间"骗过自动归档；
/// 也刻意不允许"非终态却归档" ⇒ 否则一条进行中的任务会从活动列表里消失。
fn resolve_done_archive(
    is_terminal: bool,
    requested_archived: Option<bool>,
    prev_archived: bool,
    prev_done_at: Option<i64>,
    now: i64,
) -> (bool, Option<i64>) {
    if !is_terminal {
        return (false, None);
    }
    (
        requested_archived.unwrap_or(prev_archived),
        prev_done_at.or(Some(now)),
    )
}

/// 任务阶段（ADR-0026 §4）—— **只服务动作合法性判定**，展示用的完整投影在前端
/// `src/utils/todoStage.ts`。两边口径由跨语言契约测试对账，改动要同批。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TodoStage {
    Unclaimed,
    Doing,
    Blocked,
    Review,
    Done,
    Closed,
    LegacyOverdue,
}

fn todo_stage_of(def: &crate::protocol::TodoPayload) -> TodoStage {
    match def.status.as_str() {
        "done" => return TodoStage::Done,
        "impossible" => return TodoStage::Closed,
        _ => {}
    }
    // 「延期」只有**旧版任务**才当阶段；v2 任务即使被旧客户端写成 overdue，
    // 阶段仍按 owner/event 派生（否则旧端一次状态编辑就把验收/阻塞动作全锁死）。
    if def.status == "overdue" && def.model != crate::protocol::TODO_MODEL_V2 {
        return TodoStage::LegacyOverdue;
    }
    // 旧版任务不参与责任模型（不进入待接手/验收/阻塞/决策）——这是“旧任务不迁移”的判据。
    if def.model != crate::protocol::TODO_MODEL_V2 {
        return TodoStage::Doing;
    }
    match def.event.as_ref().map(|e| e.event_type.as_str()) {
        Some("blocked") => return TodoStage::Blocked,
        Some("review_requested") if !def.reviewer_ids.is_empty() => return TodoStage::Review,
        _ => {}
    }
    if def.owner_id.is_none() {
        TodoStage::Unclaimed
    } else {
        TodoStage::Doing
    }
}

/// 一次动作最终要写进新定义的值（`apply_todo_action` 的产出）。
struct TodoActionOutcome {
    event_type: &'static str,
    note: String,
    owner_id: Option<String>,
    reviewer_ids: Vec<String>,
    due_at: Option<String>,
    status: String,
    /// `Some(false)` = 重新打开时明确清归档位；`None` = 沿用 `resolve_done_archive` 的推导。
    archived: Option<bool>,
    /// 只改责任字段、**保留当前阶段事件**（待验收/待决策期间改派/改期，不让阶段被清掉）。
    preserve_event: bool,
}

/// B4：`assign` 当负责人/验收人/截止日/协作人全都没变时视为空改动（幂等保存），
/// 不生成新 action_id、不产生新通知；判断放在此处纯函数以便单测。
fn assign_outcome_is_noop(
    def: &crate::protocol::TodoPayload,
    outcome: &TodoActionOutcome,
    assignees_changed: bool,
) -> bool {
    outcome.owner_id == def.owner_id
        && outcome.reviewer_ids == def.reviewer_ids
        && outcome.due_at == def.due_at
        && !assignees_changed
}

/// 校验并应用一次责任模型动作（**纯函数**，便于单测；ADR-0026 §5）。
///
/// 输入是“库里最新定义 + 这次请求要写入的字段值”，输出是“动作完成后的字段值”。
/// 动作不允许改身份/编号/模型版本（那些由 update 命令沿用 def）。
///
/// 权限口径：`is_member` 来自群成员表；`is_creator` / `is_admin` 与 `may_change_todo`
/// 同源。编辑权仍维持“真人任务全员可编辑”，这里只拦**角色专属的动作**。
#[allow(clippy::too_many_arguments)]
fn apply_todo_action(
    def: &crate::protocol::TodoPayload,
    action: &str,
    actor: &str,
    is_member: bool,
    is_creator: bool,
    is_admin: bool,
    note: &str,
    owner_id: Option<String>,
    reviewer_ids: Vec<String>,
    due_at: Option<String>,
) -> Result<TodoActionOutcome, String> {
    let denied = |why: &str| {
        crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_TRANSITION_INVALID,
            why.to_string(),
        )
    };
    if !crate::protocol::todo_action_is_valid(action) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_ACTION_INVALID,
            "未知的任务动作",
        ));
    }
    if def.model != crate::protocol::TODO_MODEL_V2 {
        return Err(denied("旧版任务不支持责任模型动作"));
    }
    // 机器人任务保持旧规则（指派人锁定为 `bot:`，不进入人工责任模型）。
    if is_bot_owned_todo(&def.assignees) {
        return Err(denied("机器人任务不支持责任模型动作"));
    }
    let stage = todo_stage_of(def);
    let terminal = matches!(stage, TodoStage::Done | TodoStage::Closed);
    let is_owner = def.owner_id.as_deref() == Some(actor);
    let is_assignee = def.assignees.iter().any(|a| a == actor);
    let is_reviewer = def.reviewer_ids.iter().any(|r| r == actor);

    let note = note.trim().to_string();
    if !crate::protocol::todo_note_is_valid(&note) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_NOTE_INVALID,
            format!(
                "原因不能超过 {} 字",
                crate::protocol::MAX_TODO_NOTE_LEN
            ),
        ));
    }
    let requires_note = matches!(action, "change_due" | "block" | "reject" | "close");
    if requires_note && note.is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_NOTE_INVALID,
            "这个操作需要填写原因",
        ));
    }

    // 默认沿用库里的值：只有明确允许改角色的动作才消费请求里的 owner/reviewer/due。
    let mut out = TodoActionOutcome {
        event_type: "",
        note: note.clone(),
        owner_id: def.owner_id.clone(),
        reviewer_ids: def.reviewer_ids.clone(),
        due_at: def.due_at.clone(),
        status: def.status.clone(),
        archived: None,
        preserve_event: false,
    };
    match action {
        "take" => {
            if stage != TodoStage::Unclaimed {
                return Err(denied("只有还没有主负责人的任务可以接手"));
            }
            if !is_member {
                return Err(denied("只有群成员可以接手任务"));
            }
            out.owner_id = Some(actor.to_string());
            out.status = "doing".to_string();
            out.event_type = "taken";
        }
        "assign" => {
            if terminal {
                return Err(denied("已结束的任务不能再改责任"));
            }
            if !is_member {
                return Err(denied("只有群成员可以改任务责任"));
            }
            let owner_changed = def.owner_id != owner_id;
            let reviewer_changed = def.reviewer_ids != reviewer_ids;
            let due_changed = def.due_at != due_at;
            out.owner_id = owner_id;
            out.reviewer_ids = reviewer_ids.clone();
            out.due_at = due_at;
            // 待验收/待决策是一段“等某个人动作”的活跃阶段：改派/改验收人不能像以前那样
            // 把事件一律换成 reassigned/assigned 而静默清掉阶段；但验收人全部退群、负责人
            // 退群时又必须能改派，所以这里按“是否改变当前阶段”分流：
            //   · Review：换/加验收人（非空）⇒ 仍待验收，生成新的 review_requested（通知新验收人）；
            //             清空验收人 ⇒ 退出验收，按普通改派/改期落事件；
            //             只改负责人（验收人集合不变）⇒ 保留原事件，阶段不动、不重放通知。
            //   · Blocked：只改负责人/验收人（截止日不允许在这里改）⇒ 保留原 blocked 事件。
            // 待验收/待决策期间改截止日会丢掉当前阶段，必须等阶段处理完或走 decide。
            if matches!(stage, TodoStage::Review | TodoStage::Blocked) && due_changed {
                return Err(denied("待验收/待决策的任务请先处理当前阶段再改截止日期"));
            }
            if matches!(stage, TodoStage::Review | TodoStage::Blocked) {
                if stage == TodoStage::Review && reviewer_changed && !reviewer_ids.is_empty() {
                    out.event_type = "review_requested";
                } else if stage == TodoStage::Review && reviewer_ids.is_empty() {
                    out.event_type = if owner_changed {
                        if def.owner_id.is_some() { "reassigned" } else { "assigned" }
                    } else {
                        "assigned"
                    };
                } else {
                    // 阶段不变：保留事件类型/原因；update 会清 action_id，避免把旧事件重放成新通知。
                    out.preserve_event = true;
                }
                return Ok(normalize_action_outcome(out));
            }
            // 负责人存在 ⇒ 至少进入「进行中」；被清空 ⇒ 回到「待办/待接手」。
            if owner_changed {
                if out.owner_id.is_some() && out.status == "todo" {
                    out.status = "doing".to_string();
                } else if out.owner_id.is_none() && out.status == "doing" {
                    out.status = "todo".to_string();
                }
            }
            out.event_type = if owner_changed {
                if def.owner_id.is_some() {
                    "reassigned"
                } else {
                    "assigned"
                }
            } else if due_changed {
                "due_changed"
            } else {
                "assigned"
            };
        }
        "change_due" => {
            if terminal {
                return Err(denied("已结束的任务不能再改截止日期"));
            }
            // 待验收/待决策阶段改期会把阶段事件换成 due_changed ⇒ 阶段被清掉；
            // blocked 请走 decide（可带原因改期），review 请先退回/通过再改。
            if matches!(stage, TodoStage::Review | TodoStage::Blocked) {
                return Err(denied("待验收/待决策的任务请先处理当前阶段再改截止日期"));
            }
            if !(is_owner || is_creator || is_admin) {
                return Err(denied("只有发起人、主负责人或群主可以改截止日期"));
            }
            if due_at == def.due_at {
                return Err(crate::error_codes::coded(
                    crate::error_codes::GROUP_TODO_DUE_INVALID,
                    "请选择一个新的截止日期",
                ));
            }
            // 显式清空（due_at=None）且原值有日期 ⇒ 允许清掉；未改日期一律被上面拦下。
            out.due_at = due_at;
            out.event_type = "due_changed";
        }
        "block" => {
            if !matches!(stage, TodoStage::Doing | TodoStage::Unclaimed) {
                return Err(denied("只有进行中的任务可以报告阻塞"));
            }
            if !(is_owner || is_assignee || is_creator || is_admin) {
                return Err(denied("只有执行人、主负责人或发起人可以报告阻塞"));
            }
            out.event_type = "blocked";
        }
        "decide" => {
            if stage != TodoStage::Blocked {
                return Err(denied("这条任务当前没有待处理的决定"));
            }
            if !(is_creator || is_admin) {
                return Err(denied("只有发起人或群主可以处理阻塞决定"));
            }
            // 决策可以同时改派/改期；负责人存在则任务回到进行中。
            if def.owner_id != owner_id {
                out.owner_id = owner_id;
            }
            // 处理决定时截止日是“提交后的有效值”：显式清空也要落库（此前只在 Some 时覆盖，
            // 决定框里清掉日期会被静默保留旧值）。
            out.due_at = due_at;
            if out.owner_id.is_some() && out.status == "todo" {
                out.status = "doing".to_string();
            }
            out.event_type = "decided";
        }
        "submit_review" => {
            if stage != TodoStage::Doing {
                return Err(denied("只有进行中的任务可以提交验收"));
            }
            if !(is_owner || is_assignee) {
                return Err(denied("只有执行人或主负责人可以提交验收"));
            }
            if def.reviewer_ids.is_empty() {
                return Err(denied("请先指定验收人"));
            }
            out.event_type = "review_requested";
        }
        "approve" => {
            if stage != TodoStage::Review || !is_reviewer {
                return Err(denied("只有待验收任务才能通过验收"));
            }
            out.status = "done".to_string();
            out.event_type = "review_approved";
        }
        "reject" => {
            if stage != TodoStage::Review || !is_reviewer {
                return Err(denied("只有待验收任务才能退回"));
            }
            out.status = "doing".to_string();
            out.event_type = "review_rejected";
        }
        "complete" => {
            // 只能从「进行中/待接手」完成；blocked 必须先走 decide（否则发起人的决策门被绕过）。
            if !matches!(stage, TodoStage::Doing | TodoStage::Unclaimed) {
                return Err(denied("只有进行中的任务可以直接完成"));
            }
            if !def.reviewer_ids.is_empty() {
                return Err(denied("需要验收的任务请走验收流程"));
            }
            if !is_member {
                return Err(denied("只有群成员可以完成任务"));
            }
            out.status = "done".to_string();
            out.event_type = "completed";
        }
        "close" => {
            if terminal {
                return Err(denied("任务已经结束"));
            }
            if !(is_creator || is_owner || is_admin) {
                return Err(denied("只有发起人、主负责人或群主可以关闭任务"));
            }
            out.status = "impossible".to_string();
            out.event_type = "closed";
        }
        "reopen" => {
            if !matches!(stage, TodoStage::Done | TodoStage::Closed) {
                return Err(denied("只有已完成或已关闭的任务可以重新打开"));
            }
            if !is_member {
                return Err(denied("只有群成员可以重新打开任务"));
            }
            out.status = if out.owner_id.is_some() {
                "doing".to_string()
            } else {
                "todo".to_string()
            };
            out.archived = Some(false);
            out.event_type = "reopened";
        }
        _ => unreachable!("动作白名单已校验"),
    }
    Ok(normalize_action_outcome(out))
}

/// 动作后的统一收口：非终态且没有主负责人时，`status` 不能留在 `doing/overdue`
///（否则阶段投影是「待接手」、看板却按五态分到「进行中」，两处互相打架）。
fn normalize_action_outcome(mut out: TodoActionOutcome) -> TodoActionOutcome {
    if out.owner_id.is_none()
        && matches!(out.status.as_str(), "doing" | "overdue")
        && !crate::protocol::todo_status_is_terminal(&out.status)
    {
        out.status = "todo".to_string();
    }
    out
}

/// B4：把一次保存/动作结果解析成要落进 `todo_update` 载荷的事件上下文。
///
/// 抽出来是为了让「重复 assign 不产生新动作事件」的回归能走真实保存链
/// （DB 折叠出最新定义 → 动作结果 → 解析事件 → 序列化落库 → 再折叠），
/// 而不是只测 `assign_outcome_is_noop` 一个布尔判定。
/// 规则：
/// - 新动作：生成新 action_id；
/// - `preserve_event`（活跃阶段只改责任字段）或 `noop_assign`：沿用旧事件，但清空 action_id
///   （接收端据此不发新通知；空改动保存不重放旧通知）；
/// - 普通编辑（无 action）：沿用旧事件且清空 action_id；
/// - `implicit_reopen`（v2 终态被裸 status 改回非终态）：生成新的 reopened 事件。
fn resolve_todo_update_event(
    def: &crate::protocol::TodoPayload,
    action_present: bool,
    outcome: Option<&TodoActionOutcome>,
    noop_assign: bool,
    implicit_reopen: bool,
) -> Option<crate::protocol::TodoEventCtx> {
    if implicit_reopen {
        return Some(crate::protocol::TodoEventCtx {
            action_id: Uuid::new_v4().to_string(),
            event_type: "reopened".into(),
            note: String::new(),
            prev_owner_id: def.owner_id.clone(),
            prev_assignees: def.assignees.clone(),
            prev_reviewer_ids: def.reviewer_ids.clone(),
        });
    }
    let event = match outcome {
        Some(out) => {
            if out.preserve_event || noop_assign {
                def.event.clone().map(|mut e| {
                    e.action_id.clear();
                    e
                })
            } else {
                Some(crate::protocol::TodoEventCtx {
                    action_id: Uuid::new_v4().to_string(),
                    event_type: out.event_type.to_string(),
                    note: out.note.clone(),
                    prev_owner_id: def.owner_id.clone(),
                    prev_assignees: def.assignees.clone(),
                    prev_reviewer_ids: def.reviewer_ids.clone(),
                })
            }
        }
        None => def.event.clone(),
    };
    if !action_present {
        event.map(|mut e| {
            e.action_id.clear();
            e
        })
    } else {
        event
    }
}

/// 更新一条群任务：改状态 / 改标题与指派人 / 改描述与图片 / 归档 / 删除。
///
/// 为什么多件事合成一个命令：它们都是"重新发一份定义"（LWW per `todo_id`），
/// 构造与校验几乎相同，只有鉴权口径不同（见 [`may_update_todo`]）——
/// 拆成多个命令就是多份重复的构造/校验代码。
///
/// ⚠️ `creator` **不从参数来**：由服务端从库里最新定义回填。否则任何人传一个别人的
/// creator 就能改别人的任务（而 creator 正是鉴权依据）。
/// ⚠️ `done_at` **不从参数来**：`status=="done"` 时由服务端在**首次**完成时记权威时间戳
/// （重复保存沿用原值，免得改个标题就把 7 天计时重置）；否则客户端伪造「完成时间」就能骗过自动归档。
/// `archived` 是**显式意图**（`Some(true)` = 手动归档）：完成不再自动归档（用户 2026-09-17）。
#[allow(clippy::too_many_arguments)]
#[tauri::command(async)]
pub async fn update_group_todo(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    todo_id: String,
    title: Option<String>,
    assignees: Option<Vec<String>>,
    status: Option<String>,
    deleted: Option<bool>,
    description: Option<String>,
    images: Option<Vec<crate::protocol::TodoImage>>,
    archived: Option<bool>,
    priority: Option<String>,
    category: Option<String>,
    custom_category: Option<String>,
    custom_icon: Option<String>,
    related_on: Option<String>,
    tags: Option<Vec<String>>,
    action: Option<String>,
    owner_id: Option<String>,
    reviewer_ids: Option<Vec<String>>,
    due_at: Option<String>,
    event_note: Option<String>,
) -> Result<MessageRecord, String> {
    let s = state.inner();
    // patch 语义（ADR-0026 §2）：先取最新定义，**没传的字段一律从它沿用**。
    // 这修的是“A 改标题、B 同时改验收人”互相整份覆盖的旧形状：以前 title/assignees/status
    // 是必填整值，任何一次编辑都会把别端刚写的值覆盖掉。
    let (def, group_creator, group_admins, members) = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let def = latest_todo_def(&dbc, &format!("group:{group_id}"), &todo_id)
            .ok_or_else(|| "任务不存在".to_string())?;
        let g = db::get_group(&dbc, &group_id).ok_or_else(|| "群不存在".to_string())?;
        (def, g.creator, g.admins, g.members)
    };
    let deleted_requested = deleted;
    let deleted = deleted.unwrap_or(def.deleted);
    // 墓碑是终态：删除不可撤销（删除确认文案也这么写）。旧端/脚本传 `deleted:false`
    // 不能把任务复活，动作也不能在墓碑上执行。
    if def.deleted && (action.is_some() || deleted_requested == Some(false)) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_TRANSITION_INVALID,
            "已删除的任务不能恢复或执行动作",
        ));
    }
    let title = title.unwrap_or_else(|| def.title.clone()).trim().to_string();
    let assignees = assignees.unwrap_or_else(|| def.assignees.clone());
    let status_explicit = status.clone();
    let mut status = status.unwrap_or_else(|| def.status.clone());
    if !deleted {
        if title.is_empty() {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_TODO_TITLE_EMPTY,
                "任务标题不能为空",
            ));
        }
        if title.chars().count() > MAX_TODO_TITLE_LEN {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_TODO_TITLE_TOO_LONG,
                format!("任务标题不能超过 {MAX_TODO_TITLE_LEN} 字"),
            ));
        }
        if !crate::protocol::todo_status_is_valid(&status) {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_TODO_STATUS_INVALID,
                "任务状态不合法",
            ));
        }
        // 编辑/动作只校验**本次新加的**指派人：历史指派里有人退群/被移出时，
        // 不能因为一个没被这次请求触碰的旧 id 就把通过验收、决定、归档等全部动作拦死
        //（与 owner/reviewer 的“只校验这次要改的那一格”同一条规矩）。
        if assignees.is_empty() {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_TODO_ASSIGNEE_REQUIRED,
                "请至少指派一名成员",
            ));
        }
        let added_assignees: Vec<String> = assignees
            .iter()
            .filter(|a| !def.assignees.iter().any(|old| old == *a))
            .cloned()
            .collect();
        if !added_assignees.is_empty() {
            check_todo_assignees(s, &group_id, &added_assignees, false)?;
        }
    }
    // 优先级只在**给了值**时校验并覆盖；没给就沿用库里那份（编辑描述不该顺手把号改掉，
    // 同理编辑状态也不该把优先级重置成"常规"）。非法值明确拒绝，不静默吞。
    if let Some(p) = priority.as_deref() {
        if !crate::protocol::todo_priority_is_valid(p) {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_TODO_PRIORITY_INVALID,
                "任务优先级不合法",
            ));
        }
    }
    // 类型与优先级同口径：只在给值时校验并覆盖，没给就沿用库里那份（改状态不该顺手改类型）。
    if let Some(c) = category.as_deref() {
        if !crate::protocol::todo_category_is_valid(c) {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_TODO_TYPE_INVALID,
                "任务类型不合法",
            ));
        }
    }
    // 责任字段：三态 patch —— 没传 = 沿用；`Some("")` / `Some([])` = 明确清空。
    // ⚠️ 只校验**这次要改的那一格**：沿用的旧值可能是已退群成员，不能被一次无关编辑误拒
    //（退群后的“责任待确认”由读取端派生，不在这里强行改写历史）。
    let mut owner_eff = match owner_id.as_deref() {
        Some(raw) => {
            let raw = raw.trim();
            if raw.is_empty() {
                None
            } else if Some(raw) == def.owner_id.as_deref() {
                // 未改动的历史负责人（可能已退群）：保留，不因无关编辑/决定被拒。
                Some(raw.to_string())
            } else {
                let (owner, _) = check_todo_responsibility_with_members(
                    s,
                    &members,
                    Some(raw),
                    &[],
                )?;
                owner
            }
        }
        None => def.owner_id.clone(),
    };
    let mut reviewers_eff = match reviewer_ids.as_deref() {
        Some(raw) => {
            // 与 owner 同口径：本次**新加**的验收人才校验成员/机器人资格；
            // 历史验收人即使已退群，只要本次没被改动就不阻塞其他保存。
            let mut out: Vec<String> = Vec::new();
            let mut added: Vec<String> = Vec::new();
            for item in raw {
                let id = item.trim();
                if id.is_empty() || out.iter().any(|x| x == id) {
                    continue;
                }
                out.push(id.to_string());
                if !def.reviewer_ids.iter().any(|x| x == id) && !added.iter().any(|x| x == id) {
                    added.push(id.to_string());
                }
            }
            if !added.is_empty() {
                check_todo_responsibility_with_members(s, &members, None, &added)?;
            }
            if out.len() > crate::protocol::TODO_MAX_REVIEWERS {
                return Err(crate::error_codes::coded(
                    crate::error_codes::GROUP_TODO_REVIEWERS_INVALID,
                    format!(
                        "验收人最多 {} 位",
                        crate::protocol::TODO_MAX_REVIEWERS
                    ),
                ));
            }
            out
        }
        None => def.reviewer_ids.clone(),
    };
    let mut due_eff = match due_at.as_deref() {
        Some(raw) => normalize_todo_due_at(raw)?,
        None => def.due_at.clone(),
    };
    // 动作：由后端按“阶段 × 角色 × 动作”校验并生成事件上下文（ADR-0026 §5）。
    let action = action.map(|a| a.trim().to_string()).filter(|a| !a.is_empty());
    if action.is_some() && deleted {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_TRANSITION_INVALID,
            "已删除的任务不能执行动作",
        ));
    }
    // 责任字段只能通过动作写入：否则 `assign/change_due` 的判权与“原因必填”会被绕过，
    // 事件也不会生成（通知/历史都看不到这次责任变化）。
    if action.is_none() && (owner_id.is_some() || reviewer_ids.is_some() || due_at.is_some()) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_TRANSITION_INVALID,
            "负责人/验收人/截止日期请通过对应动作修改",
        ));
    }
    // 验收闭环：不能靠「编辑时把仍在群里的验收人删掉」再直接完成来绕过审批
    //（旧验收人退群/被移出的清理不受限，否则会卡死；发起人/群主保留最终调整权）。
    if action.as_deref() == Some("assign") {
        let removed_active = def.reviewer_ids.iter().any(|r| {
            !reviewers_eff.iter().any(|x| x == r) && members.iter().any(|m| m == r)
        });
        let is_creator_or_admin = def.creator == s.device_id
            || group_creator == s.device_id
            || group_admins.iter().any(|a| a == &s.device_id);
        if removed_active && !is_creator_or_admin {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_TODO_EDIT_FORBIDDEN,
                "只有发起人或群主可以移除仍在群里的验收人",
            ));
        }
    }
    let is_member = members.iter().any(|m| m == &s.device_id);
    let mut archived_override: Option<bool> = None;
    // v2 的终态 → 非终态：旧端/脚本仍可能用裸 `status` 表示「恢复」（不走 action=reopen）。
    // 不能只改状态而跳过重开语义（退群责任人清理、reopened 事件、清归档位）。
    let implicit_reopen = action.is_none()
        && !deleted
        && def.model == crate::protocol::TODO_MODEL_V2
        && crate::protocol::todo_status_is_terminal(&def.status)
        && !crate::protocol::todo_status_is_terminal(&status);
    let assignees_changed_for_action = assignees != def.assignees;
    let event = match action.as_deref() {
        Some(act) => {
            let outcome = apply_todo_action(
                &def,
                act,
                &s.device_id,
                is_member,
                def.creator == s.device_id,
                group_creator == s.device_id
                    || group_admins.iter().any(|a| a == &s.device_id),
                event_note.as_deref().unwrap_or(""),
                owner_eff.clone(),
                reviewers_eff.clone(),
                due_eff.clone(),
            )?;
            let noop_assign =
                act == "assign" && assign_outcome_is_noop(&def, &outcome, assignees_changed_for_action);
            let resolved = resolve_todo_update_event(
                &def,
                true,
                Some(&outcome),
                noop_assign,
                implicit_reopen,
            );
            status = outcome.status;
            owner_eff = outcome.owner_id;
            reviewers_eff = outcome.reviewer_ids;
            due_eff = outcome.due_at;
            archived_override = outcome.archived;
            resolved
        }
        None => resolve_todo_update_event(&def, false, None, false, implicit_reopen),
    };
    if implicit_reopen {
        archived_override = Some(false);
    }
    // 状态与动作同时出现且结果不一致：**明确拒绝**而不是静默丢掉 status（界面会弹“已更新”
    // 但库里没变）。新 UI 在 v2 任务上不再把 status 与 action 放同一条请求。
    if let Some(req) = status_explicit.as_deref() {
        if req != status {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_TODO_TRANSITION_INVALID,
                "状态与当前动作冲突：请分开保存",
            ));
        }
    }
    // patch 路径（不带 action）在 v2 任务上不许直接写终态：完成/关闭必须走动作，
    // 否则验收门、关闭原因、事件通知全部被绕过（ADR-0026 §6 的“旧端已知限制”不适用于新端）。
    if action.is_none() && !deleted && def.model == crate::protocol::TODO_MODEL_V2 {
        if let Some(req) = status_explicit.as_deref() {
            if req != def.status && (req == "done" || req == "impossible") {
                return Err(crate::error_codes::coded(
                    crate::error_codes::GROUP_TODO_TRANSITION_INVALID,
                    "完成/关闭请使用对应动作",
                ));
            }
        }
    }
    // 「重新打开」= 用户明确要重新确认责任人：已退群的主负责人/验收人不再挂在这条任务上
    //（读取端的“责任待确认”只服务历史数据；重新打开是一次新的责任分配）。
    if action.as_deref() == Some("reopen") || implicit_reopen {
        if let Some(owner) = owner_eff.as_deref() {
            if !members.iter().any(|m| m == owner) {
                owner_eff = None;
            }
        }
        reviewers_eff.retain(|r| members.iter().any(|m| m == r));
        if implicit_reopen {
            // 与 reopen 动作一致：有负责人 → 进行中；无负责人 → 待接手（待办）。
            if owner_eff.is_some() && status == "todo" {
                status = "doing".to_string();
            } else if owner_eff.is_none() && status == "doing" {
                status = "todo".to_string();
            }
        } else if owner_eff.is_none() && status == "doing" {
            status = "todo".to_string();
        }
    }
    // 动作可覆盖归档位（目前 reopen 会清）；其余沿用 `resolve_done_archive` 的推导。
    let archived = archived_override.or(archived);
    // 机器人任务的指派人**恒锁定**为创建时的 bot: 标识（2026-11-19）：任何人（含群主）都不许
    // 把机器人移除或加进真人 —— 否则"机器人发的任务只能指派机器人"就被绕过。这条校验与
    // 权限无关，必须独立于 may_change_todo 之前执行。删除任务不动 assignee，跳过。
    if !deleted && bot_assignee_locked_violation(&def.assignees, &assignees) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_BOT_ASSIGNEE_LOCKED,
            "机器人发布的任务，负责人固定为该机器人，不能修改",
        ));
    }
    // 真人任务不许注入 bot 指派人：否则成员可把任务变成 bot-owned，收缩其他人的编辑权。
    if !deleted && bot_assignee_injection_violation(&def.assignees, &assignees) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_BOT_ASSIGNEE_INVALID,
            "不能把机器人设为人工任务的负责人",
        ));
    }
    // `None` ⇒ 保留库里原值（不让"只改状态"的请求把描述/图片清空）；
    // `Some(x)` ⇒ 用传来的（显式传空串即表示清空）。
    let description = match description {
        Some(d) => d.trim().to_string(),
        None => def.description.clone(),
    };
    let images = match images {
        Some(imgs) => imgs,
        None => def.images.clone(),
    };
    if !deleted && description.chars().count() > MAX_TODO_DESC_LEN {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_DESC_TOO_LONG,
            format!("任务描述不能超过 {MAX_TODO_DESC_LEN} 字"),
        ));
    }
    // 判权：`may_update_todo` 的两档，外加"只动归档位 / 只还原"这两条**成员窄档**
    // （用户 2026-09-24 与同日追加）。见 [`may_change_todo`]。
    // `edits_assignees` 在这里**只用来挑错误文案**（同一档里三种角色各自的提示不同），
    // 不参与判权 —— 判权只需要"是不是结构改动"与"这次改动落在哪条窄档"这两个输入。
    let priority = match priority {
        Some(p) => p,
        None => def.priority.clone(),
    };
    let category = match category {
        Some(c) => c,
        None => def.category.clone(),
    };
    // `None` ⇒ 沿用库里的自定义名；`Some` 经统一规范化（非 custom 档清空、custom 档校验非空/长度）。
    let custom_category = match custom_category {
        Some(cc) => normalize_custom_category(&category, Some(cc.as_str()))?,
        None => {
            // 只改状态/优先级那类请求没传这一格：类型档本身也没变，连名字一起沿用。
            if category == def.category && category == "custom" {
                def.custom_category.clone()
            } else {
                normalize_custom_category(&category, Some(def.custom_category.as_str()))?
            }
        }
    };
    // 图标与名字是**同一条沿用规矩的两个面**（漏掉任何一个面，就会出现"改了名字，图标被抹掉"
    // 或反过来 —— 本仓那条"同一开关的另一个面在'已改'那行底下继续漏"说的就是这个形状）。
    // `None` ⇒ 沿用库里的图标；`Some` 经统一规范化（非 custom 档清空、custom 档认白名单）。
    let custom_icon = match custom_icon {
        Some(ci) => normalize_custom_icon(&category, Some(ci.as_str()))?,
        None => {
            if category == def.category && category == "custom" {
                def.custom_icon.clone()
            } else {
                normalize_custom_icon(&category, Some(def.custom_icon.as_str()))?
            }
        }
    };
    // 关联时间与优先级同口径：`None` ⇒ 沿用库里原值；`Some("")` ⇒ 明确清空；
    // `Some(YYYY-MM-DD)` ⇒ 覆盖。
    let related_on = match related_on.as_deref() {
        Some(raw) => normalize_todo_related_on(raw)?,
        None => def.related_on.clone(),
    };
    // 标签与关联时间同口径：`None`（旧前端没传这一格）⇒ 沿用库里那份；`Some([])` = 明确清空。
    let tags = match tags.as_deref() {
        Some(raw) => normalize_todo_tags_param(raw)?,
        None => def.tags.clone(),
    };
    let edits_assignees = assignees != def.assignees;
    let edits_structure = deleted || title != def.title;
    let edit = TodoEdit {
        deleted,
        title: &title,
        status: &status,
        assignees: &assignees,
        description: &description,
        images: &images,
        archived,
        priority: &priority,
        category: &category,
        custom_category: &custom_category,
        custom_icon: &custom_icon,
        related_on: related_on.as_deref().unwrap_or(""),
        tags: &tags,
        owner_id: owner_eff.as_deref(),
        reviewer_ids: &reviewers_eff,
        due_at: due_eff.as_deref().unwrap_or(""),
    };
    let lane = MemberLane {
        archive_only: archive_only_change(&def, &edit),
        reopen_only: reopen_only_change(&def, &edit),
        claim_only: claim_only_change(&def, &s.device_id, &edit),
        delete_archived: delete_archived_change(&def, &edit, crate::db::now_ms()),
        attributes_only: attributes_only_change(&def, &edit),
        is_member: members.iter().any(|m| m == &s.device_id),
    };
    if !may_change_todo(
        &def,
        &s.device_id,
        &group_creator,
        &group_admins,
        edits_structure,
        lane,
    ) {
        let why = if edits_assignees {
            "只有任务创建者、群主或被指派人可以修改指派人".to_string()
        } else if edits_structure {
            "只有任务创建者或群主可以修改任务".to_string()
        } else if lane.archive_only
            || lane.reopen_only
            || lane.claim_only
            || lane.delete_archived
        {
            "只有群成员可以归档、还原、认领或删除已归档任务".to_string()
        } else if lane.attributes_only {
            "只有群成员可以修改任务属性".to_string()
        } else {
            "只有创建者或被指派人可以修改任务状态".to_string()
        };
        return Err(crate::error_codes::coded_if_uncoded(
            crate::error_codes::GROUP_TODO_EDIT_FORBIDDEN,
            reject(s, &group_id, "todo_edit", "not_authorized", &why),
        ));
    }
    // 「归档」只在终态（完成 / 做不了）成立（`resolve_done_archive` 对非终态一律写回
    // archived=false）。原来这里是**静默丢弃**：调用方拿到一条成功的记录、任务却没进归档，
    // 正是"显示成功但没真成功"。放宽到全体成员之后更容易撞上（成员没资格改状态、
    // 却可能挑一条没干完的任务点归档），所以改成明确拒绝。
    if archived == Some(true) && !crate::protocol::todo_status_is_terminal(&status) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TODO_ARCHIVE_STATE_INVALID,
            reject(
                s,
                &group_id,
                "todo_edit",
                "state_refused",
                "只有完成或标记为做不了的任务可以归档",
            ),
        ));
    }
    let (archived, done_at) = resolve_done_archive(
        crate::protocol::todo_status_is_terminal(&status),
        archived,
        def.archived,
        def.done_at,
        crate::db::now_ms(),
    );
    let event_type = event
        .as_ref()
        .map(|e| e.event_type.clone())
        .unwrap_or_default();
    let payload = crate::protocol::TodoPayload {
        todo_id,
        title,
        assignees,
        status,
        creator: def.creator,
        deleted,
        description,
        images,
        archived,
        done_at,
        // 编号是创建那一刻定死的**绝对坐标**：编辑 / 归档 / 还原 / 删除都从原定义带过来，
        // 不接受客户端自报（与 `creator` 同一口径），否则"改一次换个号"就回来了。
        number: def.number,
        priority,
        category,
        custom_category,
        custom_icon,
        related_on,
        tags,
        // 关联来源创建时定死、编辑不改：从原定义带过来（与 creator/number 同一口径）。
        linked_from: def.linked_from,
        // 责任模型字段：主负责人 / 验收人 / 截止日由本次动作或 patch 决定；
        // 模型版本与事件沿用/由动作生成（客户端不能自报）。
        owner_id: owner_eff,
        reviewer_ids: reviewers_eff,
        due_at: due_eff,
        model: def.model.clone(),
        event,
    };
    let content = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    let (todo_id, status) = (payload.todo_id.clone(), payload.status.clone());
    let (deleted, archived) = (payload.deleted, payload.archived);
    // ⚠️ 发 `todo_update`（Silent）而不是 `todo`（Card）：改状态/改标题/删除是**状态微调**，
    // 不该给全群记未读、弹通知（创建才该）。两者载荷同构、折叠也是同一条 LWW 规则，
    // 区别只在通知口径 —— 详见 `protocol.rs` 的 `WIRE_KINDS` 注释。
    let rec = send_group_payload(s, &group_id, "todo_update", content, None, None, None, None).await?;
    // §29：状态迁移是本端与对端最容易各说一套的一段（徽标数字就靠它减），
    // 所以这里记的是**状态本身**而不是标题。
    s.logger.info(
        "group",
        format!(
            "群任务已改 task={todo_id} group={group_id} msg={} status={status} deleted={deleted} archived={archived:?} action={} event={event_type}",
            rec.msg_id,
            action.as_deref().unwrap_or("-"),
        ),
    );
    Ok(rec)
}

/// 读某群的标签候选（历史下拉用）：按使用次数 → 最近使用 → 字典序排。
///
/// 这一读同时负责候选池的自动清理（超过保留期的行在读取时被删掉，见
/// `db::TODO_TAG_POOL_RETENTION_DAYS`）；前端只在下拉打开/保存标签后各拉一次。
#[tauri::command(async)]
pub async fn list_group_todo_tags(
    state: State<'_, Arc<AppState>>,
    group_id: String,
) -> Result<Vec<db::TodoTagCandidate>, String> {
    // 整段读库进阻塞池（INV-P34 / `worker_bound_heavy_commands_do_not_grow`）：
    // `#[tauri::command(async)]` 只是把同步 fn 丢进 tokio worker，等 DB 锁仍会占住 worker。
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::list_todo_tag_candidates(&dbc, &group_id, crate::db::now_ms()).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("读取任务标签候选被线程池中断: {e}"))?
}

/// 发布群公告（**仅群主**）。
///
/// 权限口径与 `handle_group_rename` 逐字同构（`group.creator == 我`）：
/// 公告是发给全群的**权威信息**，人人可发就失去了"公告"的意义。
/// 群主离线时发不了 —— 无中心即无中心授权，不做"降级为任何人可发"。
#[tauri::command(async)]
pub async fn send_group_announcement(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    text: String,
) -> Result<MessageRecord, String> {
    let s = state.inner();
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_ANNOUNCEMENT_EMPTY,
            "公告内容不能为空",
        ));
    }
    if text.chars().count() > MAX_ANNOUNCEMENT_LEN {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_ANNOUNCEMENT_TOO_LONG,
            format!("公告不能超过 {MAX_ANNOUNCEMENT_LEN} 字"),
        ));
    }
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let g = db::get_group(&dbc, &group_id).ok_or_else(|| {
                    crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
                })?;
        if !g.is_manager(&s.device_id) {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_ANNOUNCEMENT_OWNER_ONLY,
                reject(s, &group_id, "announcement", "not_owner", "只有群主或管理员可以发布公告"),
            ));
        }
    }
    let content = serde_json::to_string(&crate::protocol::AnnouncementPayload { text })
        .map_err(|e| e.to_string())?;
    send_group_payload(s, &group_id, "announcement", content, None, None, None, None).await
}

/// 删除一条群公告（仅群主）：发 `announcement_delete` **墓碑**（Silent），全端据此把横幅折掉。
///
/// 为什么是墓碑而不是删行：公告与其它群消息同走一条 LWW/折叠管线 —— 接收端
/// （`transport.rs` 对该 kind 强制 owner-only）按 `ann_id == 公告的 msg_id` 折叠，
/// 与 `ChatWindow.vue` 的折叠规则一致；本端由前端自己的折叠逻辑收敛。
#[tauri::command(async)]
pub async fn delete_group_announcement(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    ann_id: String,
) -> Result<MessageRecord, String> {
    let s = state.inner();
    let ann_id = ann_id.trim().to_string();
    if ann_id.is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_ANNOUNCEMENT_ID_MISSING,
            "公告标识缺失",
        ));
    }
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let g = db::get_group(&dbc, &group_id).ok_or_else(|| {
                    crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
                })?;
        if !g.is_manager(&s.device_id) {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_ANNOUNCEMENT_OWNER_ONLY,
                reject(
                    s,
                    &group_id,
                    "announcement_delete",
                    "not_owner",
                    "只有群主或管理员可以删除公告",
                ),
            ));
        }
    }
    let content = serde_json::to_string(&crate::protocol::AnnouncementDeletePayload { ann_id })
        .map_err(|e| e.to_string())?;
    send_group_payload(s, &group_id, "announcement_delete", content, None, None, None, None).await
}

// ---------------- 群公告 ----------------
include!("group_announcements.rs");

// ---------------- Todo 图片 & 进度 ----------------
include!("group_todo_media.rs");

// ---------------- 群文件投递核心 ----------------
include!("group_file_dispatch.rs");

// ---------------- 密钥恢复 ----------------
include!("group_file_keys.rs");
