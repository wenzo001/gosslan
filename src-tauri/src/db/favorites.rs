// 职责边界：
// - 收藏表 CRUD（insert/get/list/delete_favorite）
// - favorite_from_row 行解析、favorite_content_with_path 路径替换
// ---------------- 收藏 ----------------

/// 收藏表的列清单（读与写共用，避免两处列顺序漂移）。
const FAVORITE_COLS: &str =
    "id, msg_id, conv_id, sender_id, kind, content, ts, favorited_at, media_path, media_size, origin, favorited";

fn favorite_from_row(r: &rusqlite::Row<'_>) -> Result<Favorite> {
    Ok(Favorite {
        id: r.get(0)?,
        msg_id: r.get(1)?,
        conv_id: r.get(2)?,
        sender_id: r.get(3)?,
        kind: r.get(4)?,
        content: r.get(5)?,
        ts: r.get(6)?,
        favorited_at: r.get(7)?,
        media_path: r.get(8)?,
        media_size: r.get(9)?,
        origin: r.get(10)?,
        favorited: r.get::<_, i64>(11)? != 0,
        // 文件系统的事归命令层：db 层只负责"这条记录在不在"，不 stat 磁盘。
        available: false,
    })
}

/// 写入一条收藏。返回 `true` = 这次真的插入了；`false` = **同一条消息早就收藏过**。
///
/// 幂等靠 `UNIQUE(msg_id)` + `INSERT OR IGNORE`：重复收藏不报错也不产生第二行。
/// 调用方据此决定要不要提示"已在收藏中"，以及**要不要删掉刚复制出来的副本文件**
/// （幂等命中时那份复制是多余的，留着就是磁盘垃圾）。
pub fn insert_favorite(conn: &Connection, f: &Favorite) -> Result<bool> {
    insert_favorite_bundle(conn, f, &[])
}

/// 收藏与它的间接附件引用必须在同一个事务里落库。任一步失败时调用方负责清理已复制文件。
pub fn insert_favorite_bundle(
    conn: &Connection,
    f: &Favorite,
    refs: &[(String, String, i64)],
) -> Result<bool> {
    let tx = conn.unchecked_transaction()?;
    let n = tx.execute(
        "INSERT OR IGNORE INTO favorites
           (id, msg_id, conv_id, sender_id, kind, content, ts, favorited_at, media_path, media_size, origin, favorited)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            f.id,
            f.msg_id,
            f.conv_id,
            f.sender_id,
            f.kind,
            f.content,
            f.ts,
            f.favorited_at,
            f.media_path,
            f.media_size,
            f.origin,
            f.favorited as i64
        ],
    )?;
    if n > 0 {
        tx.execute(
            "DELETE FROM personal_records WHERE msg_id=?1 AND removed=1",
            params![f.msg_id],
        )?;
        for (cid, path, size) in refs {
            tx.execute(
                "INSERT OR REPLACE INTO favorite_content_refs(favorite_id,cid,path,size)
                 VALUES(?1,?2,?3,?4)",
                params![f.id, cid, path, size],
            )?;
        }
    }
    tx.commit()?;
    Ok(n > 0)
}

/// 按 cid 找收藏保存的独立副本（可能多个收藏存了同一 cid）。返回存在的候选，供读取层逐个校验。
pub fn favorite_content_paths(conn: &Connection, cid: &str) -> Vec<String> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT r.path FROM favorite_content_refs r
           JOIN favorites f ON f.id=r.favorite_id
          WHERE r.cid=?1 ORDER BY f.favorited_at DESC, f.id DESC",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([cid], |r| r.get::<_, String>(0)) else {
        return Vec::new();
    };
    rows.flatten().collect()
}

/// 给旧收藏补登记独立附件副本（收藏本身已存在；若它刚被删除则返回 false，调用方清理副本）。
pub fn replace_favorite_content_refs(
    conn: &Connection,
    favorite_id: &str,
    refs: &[(String, String, i64)],
) -> Result<bool> {
    let tx = conn.unchecked_transaction()?;
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM favorites WHERE id=?1)",
        [favorite_id],
        |r| r.get(0),
    )?;
    if !exists {
        return Ok(false);
    }
    for (cid, path, size) in refs {
        tx.execute(
            "INSERT OR REPLACE INTO favorite_content_refs(favorite_id,cid,path,size)
             VALUES(?1,?2,?3,?4)",
            params![favorite_id, cid, path, size],
        )?;
    }
    tx.commit()?;
    Ok(true)
}

pub fn get_favorite_by_msg(conn: &Connection, msg_id: &str) -> Result<Option<Favorite>> {
    conn.query_row(
        &format!("SELECT {FAVORITE_COLS} FROM favorites WHERE msg_id = ?1"),
        params![msg_id],
        favorite_from_row,
    )
    .optional()
}

/// 按收藏 id 取一行（预览/删除前的路径解析用）。
pub fn get_favorite(conn: &Connection, id: &str) -> Result<Option<Favorite>> {
    conn.query_row(
        &format!("SELECT {FAVORITE_COLS} FROM favorites WHERE id = ?1"),
        params![id],
        favorite_from_row,
    )
    .optional()
}

/// 全部收藏，**新的在前**（`favorited_at DESC`）。
pub fn list_favorites(conn: &Connection) -> Result<Vec<Favorite>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {FAVORITE_COLS} FROM favorites ORDER BY favorited_at DESC, id DESC"
    ))?;
    let rows = stmt.query_map([], favorite_from_row)?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

// ---------------- 个人记录分页 / 全范围搜索（P1-08） ----------------
//
// 为什么不是 `list_favorites` + 前端切片：收藏/自聊/笔记合计没有天然上界（人工收藏 1000，
// 自聊自动收录和笔记不占额度）。一次全表读 + 逐行 stat 在 1000/10000 条时会同时压住
// 首屏与磁盘；前端全量排序/筛选/搜索也只能搜到“已经加载的那几页”。
//
// 这里把排序键、分类、类型、搜索全部收进 SQL，用 keyset 游标 `(sort_ts, id)` 翻页：
//   · 排序键 `sort_ts = COALESCE(p.edited_at, f.favorited_at)` —— 编辑稿的 edited_at 优先，
//     否则 favorited_at；同一时间戳用 `id DESC` 破平局，跨页全序稳定、不重不漏。
//   · 编辑稿只认 `removed=0 AND (title<>'' OR body<>'' OR revision>1)`，与旧
//     `list_record_edits` 的 WHERE 逐字一致（否则“空稿/墓碑”会把排序键抬高）。
//   · 搜索覆盖 favorites.content、personal_records.title/body、文件展示名；
//     分页与搜索共用同一份 WHERE，total 也按同一条件算，绝不出现“第一页有、第二页漏”。

/// 列表排序与游标键。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FavoritePageCursor {
    pub sort_ts: i64,
    pub id: String,
}

/// 分页过滤条件。`origin` / `kind` 与前端分类、类型筛选同一组取值。
#[derive(Clone, Debug)]
pub struct FavoritePageFilter {
    pub origin: String,  // all | favorites | notes | self
    pub kind: String,    // all | text | image | file | card
    pub keyword: String, // 原文；空串 = 不搜索
    pub cursor: Option<FavoritePageCursor>,
    pub limit: i64,
}

/// 一条个人记录的编辑稿（`personal_records`），随分页结果一次带出，避免前端再全表拉
/// `list_record_edits`。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FavoriteRecordEdit {
    pub title: String,
    pub body: String,
    pub revision: i64,
    pub edited_at: i64,
}

#[derive(Clone, Debug)]
pub struct FavoritePageRow {
    pub favorite: Favorite,
    pub edit: Option<FavoriteRecordEdit>,
    /// 本行参与排序/游标的排序键（`COALESCE(edited_at, favorited_at)`）。
    pub sort_ts: i64,
}

#[derive(Clone, Debug)]
pub struct FavoritePageData {
    pub rows: Vec<FavoritePageRow>,
    pub has_more: bool,
    /// 当前过滤/搜索条件下的总条数（用于“个人记录（N）”与“还有多少”）。
    pub total: i64,
    /// 聊天收藏总数（不含自聊自动收录与笔记），用于人工收藏额度。
    pub manual_count: i64,
}

/// 带表别名的列清单：分页查询 join 了 `personal_records`，两表都有 `msg_id`，裸列名会歧义。
const FAVORITE_COLS_QUALIFIED: &str = "f.id, f.msg_id, f.conv_id, f.sender_id, f.kind, f.content, f.ts, f.favorited_at, f.media_path, f.media_size, f.origin, f.favorited";

/// 编辑稿 JOIN：只认未删除且有实际编辑的行（与 `list_record_edits` 同口径）。
const FAVORITE_EDIT_JOIN: &str = "LEFT JOIN personal_records p ON p.msg_id = f.msg_id AND p.removed = 0 AND (p.title <> '' OR p.body <> '' OR p.revision > 1)";

/// 排序键：编辑稿 `edited_at` 优先，否则 `favorited_at`。
const FAVORITE_SORT_TS: &str = "COALESCE(p.edited_at, f.favorited_at)";

/// 分类 / 类型 / 搜索的公共 WHERE（位置参数 ?1=origin, ?2=kind, ?3=keyword）。
const FAVORITE_PAGE_WHERE: &str = r#"WHERE (?1 = 'all'
        OR (?1 = 'favorites' AND (f.origin NOT IN ('self','note') OR f.favorited = 1))
        OR (?1 = 'notes' AND f.origin = 'note')
        OR (?1 = 'self' AND f.origin = 'self'))
    AND (?2 = 'all'
        OR (?2 = 'text' AND f.kind IN ('text','code','merge'))
        OR (?2 = 'image' AND f.kind = 'image')
        OR (?2 = 'file' AND f.kind = 'file')
        OR (?2 = 'card' AND f.kind IN ('announcement','todo','poll')))
    AND (?3 = ''
        OR instr(lower(CASE WHEN f.origin='note' AND json_valid(f.content)
                     THEN CASE WHEN json_extract(f.content, '$.gosslanNote') IN (1,2)
                          THEN replace(COALESCE(json_extract(f.content, '$.text'),''), char(65532), ' ')
                          ELSE f.content END
                     ELSE f.content END), lower(?3)) > 0
        OR instr(lower(COALESCE(p.title,'')), lower(?3)) > 0
        OR instr(lower(CASE WHEN json_valid(p.body)
                     THEN CASE WHEN json_extract(p.body, '$.gosslanNote') IN (1,2)
                          THEN replace(COALESCE(json_extract(p.body, '$.text'),''), char(65532), ' ')
                          ELSE p.body END
                     ELSE COALESCE(p.body,'') END), lower(?3)) > 0
        OR instr(lower(COALESCE(CASE WHEN json_valid(f.content)
                                     THEN json_extract(f.content,'$.name') END,'')), lower(?3)) > 0)"#;

fn favorite_page_row(r: &rusqlite::Row<'_>) -> Result<FavoritePageRow> {
    let favorite = Favorite {
        id: r.get(0)?,
        msg_id: r.get(1)?,
        conv_id: r.get(2)?,
        sender_id: r.get(3)?,
        kind: r.get(4)?,
        content: r.get(5)?,
        ts: r.get(6)?,
        favorited_at: r.get(7)?,
        media_path: r.get(8)?,
        media_size: r.get(9)?,
        origin: r.get(10)?,
        favorited: r.get::<_, i64>(11)? != 0,
        // 磁盘 stat 归命令层：db 层只负责数据，且只对调用方拿到的这一页填。
        available: false,
    };
    // LEFT JOIN 未命中时 p.title 为 NULL；命中但标题为空（只编辑正文）时是 Some("")。
    let title: Option<String> = r.get(12)?;
    let edit = match title {
        Some(title) => Some(FavoriteRecordEdit {
            title,
            body: r.get::<_, Option<String>>(13)?.unwrap_or_default(),
            revision: r.get::<_, Option<i64>>(14)?.unwrap_or(1),
            edited_at: r.get::<_, Option<i64>>(15)?.unwrap_or(0),
        }),
        None => None,
    };
    Ok(FavoritePageRow {
        favorite,
        edit,
        sort_ts: r.get::<_, i64>(16)?,
    })
}

/// 关键词归一：去首尾空白、折叠连续空白为单空格。
///
/// **不在这里转小写**：SQLite 的 `lower()` 只折叠 ASCII 大小写；若在 Rust 侧先把非 ASCII
/// 大写转成小写（`ÄPFEL` → `äpfel`），SQL 的 `lower(content)` 又保留 `ÄPFEL`，连精确大小写
/// 都会搜不到。交给 SQL 两边同一个 `lower()` 后：ASCII 大小写不敏感，非 ASCII 至少精确匹配。
fn normalize_search_keyword(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 按 `(sort_ts DESC, id DESC)` 的 keyset 游标取一页个人记录。
///
/// 返回 `rows.len() <= limit`；`has_more=true` 时最后一行的 `(sort_ts, id)` 即下一页游标。
/// 内部多取 1 行判断是否还有下一页（不在事务里做第二条 COUNT 游标，避免翻页边界漏行）。
pub fn list_favorites_page(
    conn: &Connection,
    filter: &FavoritePageFilter,
) -> Result<FavoritePageData> {
    let origin = match filter.origin.as_str() {
        "favorites" | "notes" | "self" => filter.origin.as_str(),
        _ => "all",
    };
    let kind = match filter.kind.as_str() {
        "text" | "image" | "file" | "card" => filter.kind.as_str(),
        _ => "all",
    };
    let keyword = normalize_search_keyword(&filter.keyword);
    let limit = filter.limit.max(1);
    let (cursor_ts, cursor_id) = match filter.cursor.as_ref() {
        Some(c) => (Some(c.sort_ts), Some(c.id.clone())),
        None => (None, None),
    };

    let total: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM favorites f {FAVORITE_EDIT_JOIN} {FAVORITE_PAGE_WHERE}"),
        params![origin, kind, keyword],
        |r| r.get(0),
    )?;
    let manual_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM favorites WHERE origin NOT IN ('self','note')",
        [],
        |r| r.get(0),
    )?;

    let rows_sql = format!(
        "SELECT {FAVORITE_COLS_QUALIFIED}, p.title, p.body, p.revision, p.edited_at, {FAVORITE_SORT_TS}
           FROM favorites f {FAVORITE_EDIT_JOIN}
           {FAVORITE_PAGE_WHERE}
             AND (?4 IS NULL OR {FAVORITE_SORT_TS} < ?4
                  OR ({FAVORITE_SORT_TS} = ?4 AND f.id < ?5))
           ORDER BY {FAVORITE_SORT_TS} DESC, f.id DESC
           LIMIT ?6"
    );
    let mut stmt = conn.prepare(&rows_sql)?;
    let mut rows: Vec<FavoritePageRow> = stmt
        .query_map(
            params![origin, kind, keyword, cursor_ts, cursor_id, limit + 1],
            favorite_page_row,
        )?
        .collect::<Result<Vec<_>>>()?;
    let has_more = rows.len() as i64 > limit;
    if has_more {
        rows.truncate(limit as usize);
    }
    Ok(FavoritePageData {
        rows,
        has_more,
        total,
        manual_count,
    })
}

/// 按记录 id 取一条（含编辑稿）。深链 `/favorites/:favId` 的目标可能不在已加载的页里，
/// 必须能单条按需取回，不能因为没翻到就判“记录不存在”。
pub fn get_favorite_with_edit(conn: &Connection, id: &str) -> Result<Option<FavoritePageRow>> {
    conn.query_row(
        &format!(
            "SELECT {FAVORITE_COLS_QUALIFIED}, p.title, p.body, p.revision, p.edited_at, {FAVORITE_SORT_TS}
               FROM favorites f {FAVORITE_EDIT_JOIN}
              WHERE f.id = ?1"
        ),
        params![id],
        favorite_page_row,
    )
    .optional()
}

/// 删除一条收藏，返回被删的那一行（调用方要据此删掉副本文件）。
pub fn delete_favorite(conn: &Connection, id: &str) -> Result<Option<Favorite>> {
    let row = conn
        .query_row(
            &format!("SELECT {FAVORITE_COLS} FROM favorites WHERE id = ?1"),
            params![id],
            favorite_from_row,
        )
        .optional()?;
    if row.is_some() {
        let tx = conn.unchecked_transaction()?;
        let ref_paths: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT path FROM favorite_content_refs WHERE favorite_id=?1",
            )?;
            let rows = stmt.query_map([id], |r| r.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>>>()?
        };
        for path in ref_paths {
            tx.execute(
                "UPDATE managed_copies SET retired=1 WHERE path=?1",
                params![path],
            )?;
        }
        tx.execute(
            "DELETE FROM favorite_content_refs WHERE favorite_id=?1",
            params![id],
        )?;
        tx.execute("INSERT INTO personal_records(msg_id,edited_at,removed)
            SELECT msg_id,?2,1 FROM favorites WHERE id=?1
            ON CONFLICT(msg_id) DO UPDATE SET removed=1,title='',body='',revision=revision+1",
            params![id, now_ms()])?;
        tx.execute("DELETE FROM favorites WHERE id = ?1", params![id])?;
        tx.commit()?;
    }
    Ok(row)
}

/// 把消息 content 里的本地路径换成收藏副本路径（其余字段原样保留）。
///
/// 为什么要改写而不是另存一个字段：前端的渲染与打开/另存全都只认 `content.path`
/// （见 `utils/localFile.ts` 的路径入参），改写这一处就让收藏**零改动复用**整套渲染。
///
/// 解析失败时**原样返回**：宁可让这条收藏指向旧路径（打不开，界面上显示「已清理」），
/// 也不能因为一段畸形 JSON 让"收藏"这个动作整个失败。
pub fn favorite_content_with_path(content: &str, new_path: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(content) {
        Ok(mut v) => {
            if let Some(obj) = v.as_object_mut() {
                obj.insert(
                    "path".to_string(),
                    serde_json::Value::String(new_path.to_string()),
                );
                return v.to_string();
            }
            content.to_string()
        }
        Err(_) => content.to_string(),
    }
}

// ---------------- 测试 ----------------
include!("favorites_tests.rs");

/// 保存个人记录编辑稿。
///
/// 每个（来源）记录只有一条 `personal_records` 行；`revision` 是乐观锁。0 表示“尚无编辑稿”
/// （老收藏/自聊首次编辑），非 0 必须与库中一致。只有独立笔记的 `favorites.content`
/// 会跟随编辑稿；收藏与自聊消息的原文快照永远不被编辑回写。
pub fn save_personal_record(
    conn: &Connection,
    owner: &str,
    id: Option<&str>,
    title: &str,
    body: &str,
    revision: i64,
) -> Result<String, String> {
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let now = now_ms();
    let (key, source, origin) = match id {
        Some(id) => {
            let found = tx
                .query_row(
                    "SELECT msg_id, origin FROM favorites WHERE id=?1",
                    [id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some((source, origin)) = found else {
                return Err("RECORD_NOT_FOUND".to_string());
            };
            (id.to_owned(), source, origin)
        }
        None => {
            let key = format!("note-{}", uuid::Uuid::new_v4());
            tx.execute(
                "INSERT INTO favorites(id,msg_id,conv_id,sender_id,kind,content,ts,favorited_at,origin,favorited)
                 VALUES(?1,?1,'',?2,'text',?3,?4,?4,'note',0)",
                params![key, owner, body, now],
            )
            .map_err(|e| e.to_string())?;
            (key.clone(), key, "note".to_string())
        }
    };
    let changed = if revision == 0 {
        tx.execute(
            "INSERT OR IGNORE INTO personal_records(msg_id,title,body,edited_at,revision)
             VALUES(?1,?2,?3,?4,1)",
            params![source, title, body, now],
        )
        .map_err(|e| e.to_string())?
    } else {
        tx.execute(
            "UPDATE personal_records SET title=?2,body=?3,edited_at=?4,revision=revision+1
             WHERE msg_id=?1 AND revision=?5 AND removed=0",
            params![source, title, body, now, revision],
        )
        .map_err(|e| e.to_string())?
    };
    if changed != 1 {
        return Err("RECORD_EDIT_CONFLICT".to_string());
    }
    if origin == "note" {
        tx.execute(
            "UPDATE favorites SET content=?2 WHERE id=?1 AND origin='note'",
            params![key, body],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(key)
}

#[cfg(test)]
#[test]
fn record_edit_keeps_original_and_rejects_stale_writers() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    let note = save_personal_record(&conn,"me",None,"Title","first",0).unwrap();
    assert_eq!(get_favorite(&conn, &note).unwrap().unwrap().origin, "note");
    assert!(!get_favorite(&conn, &note).unwrap().unwrap().favorited);
    save_personal_record(&conn,"me",Some(&note),"Title","second",1).unwrap();
    assert!(save_personal_record(&conn,"me",Some(&note),"Title","stale",1).is_err());
    assert_eq!(get_favorite(&conn,&note).unwrap().unwrap().content,"second");
    conn.execute("UPDATE favorites SET conv_id='group:x', origin='favorite' WHERE id=?1",[&note]).unwrap();
    save_personal_record(&conn,"me",Some(&note),"Changed","third",2).unwrap();
    assert_eq!(get_favorite(&conn,&note).unwrap().unwrap().content,"second");
    delete_favorite(&conn,&note).unwrap();
    assert!(save_personal_record(&conn,"me",Some(&note),"","stale",3).is_err());
}

// ---------------- 分页 / 全范围搜索测试（P1-08） ----------------
#[cfg(test)]
mod favorites_page_tests {
    use super::*;
    use std::collections::HashSet;

    fn mem() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_raw(
        conn: &Connection,
        id: &str,
        msg_id: &str,
        kind: &str,
        content: &str,
        favorited_at: i64,
        origin: &str,
        favorited: bool,
    ) {
        let f = Favorite {
            id: id.into(),
            msg_id: msg_id.into(),
            conv_id: "c1".into(),
            sender_id: "peer".into(),
            kind: kind.into(),
            content: content.into(),
            ts: 1,
            favorited_at,
            media_path: None,
            media_size: 0,
            origin: origin.into(),
            favorited,
            available: false,
        };
        assert!(insert_favorite(conn, &f).unwrap(), "{id} 应首次插入");
    }

    fn edit_row(conn: &Connection, msg_id: &str, title: &str, body: &str, edited_at: i64, revision: i64) {
        conn.execute(
            "INSERT INTO personal_records(msg_id,title,body,edited_at,revision,removed)
             VALUES(?1,?2,?3,?4,?5,0)
             ON CONFLICT(msg_id) DO UPDATE SET
               title=excluded.title, body=excluded.body, edited_at=excluded.edited_at,
               revision=excluded.revision, removed=0",
            params![msg_id, title, body, edited_at, revision],
        )
        .unwrap();
    }

    fn filter(
        origin: &str,
        kind: &str,
        keyword: &str,
        cursor: Option<FavoritePageCursor>,
        limit: i64,
    ) -> FavoritePageFilter {
        FavoritePageFilter {
            origin: origin.into(),
            kind: kind.into(),
            keyword: keyword.into(),
            cursor,
            limit,
        }
    }

    /// 沿 keyset 游标翻完全部结果；每页都校验 `total` 恒定、`has_more` 与满页一致。
    fn walk_all(
        conn: &Connection,
        origin: &str,
        kind: &str,
        keyword: &str,
        limit: i64,
    ) -> (Vec<String>, i64) {
        let mut cursor: Option<FavoritePageCursor> = None;
        let mut ids = Vec::new();
        let mut total: i64 = -1;
        let mut pages = 0usize;
        loop {
            let page = list_favorites_page(conn, &filter(origin, kind, keyword, cursor.clone(), limit))
                .unwrap();
            if total < 0 {
                total = page.total;
            } else {
                assert_eq!(page.total, total, "翻页过程中 total 变了（过滤条件不稳定？）");
            }
            pages += 1;
            assert!(
                page.rows.len() as i64 <= limit,
                "单页超过 limit：{} > {limit}",
                page.rows.len()
            );
            if page.has_more {
                assert_eq!(
                    page.rows.len() as i64,
                    limit,
                    "has_more=true 时必须是满页，否则游标会跳过中间行"
                );
            }
            for row in &page.rows {
                assert!(!row.favorite.available, "db 层不得 stat 磁盘");
                ids.push(row.favorite.id.clone());
            }
            if !page.has_more {
                break;
            }
            let last = page.rows.last().expect("has_more 页不为空");
            cursor = Some(FavoritePageCursor {
                sort_ts: last.sort_ts,
                id: last.favorite.id.clone(),
            });
            assert!(pages < 20_000, "游标没有前进，疑似死循环");
        }
        (ids, total)
    }

    /// 1000 条：排序键（编辑稿 edited_at 优先、否则 favorited_at）、同值平局按 id DESC，
    /// 逐页翻完不重不漏；一页取全与分页序列逐行一致。
    #[test]
    fn page_through_1000_records_is_stable_and_lossless() {
        let conn = mem();
        let base = 1_700_000_000_000i64;
        let mut expected: Vec<(i64, String)> = Vec::new();
        for i in 0..1000i64 {
            let id = format!("f{i:05}");
            let msg = format!("m{i:05}");
            let favorited_at = base + i * 10;
            insert_raw(
                &conn,
                &id,
                &msg,
                "text",
                &format!("正文 {i}"),
                favorited_at,
                "favorite",
                true,
            );
            // 每 10 条里有一条编辑稿；edited_at 两两撞值，专门逼平局走 id DESC。
            let sort_ts = if i % 10 == 0 {
                let edited = base + 50_000 + ((i / 10) / 2) * 5;
                edit_row(&conn, &msg, &format!("标题 {i}"), &format!("编辑正文 {i}"), edited, 1);
                edited
            } else {
                favorited_at
            };
            expected.push((sort_ts, id));
        }
        expected.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        let oracle: Vec<String> = expected.iter().map(|(_, id)| id.clone()).collect();

        let (ids, total) = walk_all(&conn, "all", "all", "", 97);
        assert_eq!(total, 1000);
        assert_eq!(ids.len(), 1000, "1000 条必须全部翻到");
        assert_eq!(ids, oracle, "分页序列必须等于 (sort_ts DESC, id DESC) 的稳定全序");
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 1000, "跨页不得重复");

        // 一页取全（limit>=总条数）的结果必须与分页序列逐行一致：keyset 没有漏行。
        let one = list_favorites_page(&conn, &filter("all", "all", "", None, 1000)).unwrap();
        let one_ids: Vec<String> = one.rows.iter().map(|r| r.favorite.id.clone()).collect();
        assert_eq!(one_ids, ids, "整页直取与多页等价");
        assert!(!one.has_more);
        assert_eq!(one.manual_count, 1000);

        // 编辑稿随行带出；未编辑的行 edit=None（前端不需要再全表拉 list_record_edits）。
        let edited_row = one.rows.iter().find(|r| r.favorite.id == "f00000").unwrap();
        assert_eq!(edited_row.edit.as_ref().unwrap().title, "标题 0");
        assert_eq!(edited_row.sort_ts, base + 50_000);
        let plain_row = one.rows.iter().find(|r| r.favorite.id == "f00001").unwrap();
        assert!(plain_row.edit.is_none());
        assert_eq!(plain_row.sort_ts, base + 10);
    }

    /// 10000 条：全量翻页 + 只在最旧/最新记录里的编辑稿关键字、文件展示名能跨页命中。
    #[test]
    fn page_through_10000_records_and_search_across_pages() {
        let conn = mem();
        let base = 1_700_000_000_000i64;
        {
            let tx = conn.unchecked_transaction().unwrap();
            for i in 0..10_000i64 {
                let id = format!("g{i:05}");
                let msg = format!("gm{i:05}");
                let (kind, content) = if i % 97 == 0 {
                    (
                        "file",
                        format!(
                            "{{\"name\":\"归档-{i}.pdf\",\"path\":\"/tmp/{i}.pdf\",\"size\":1,\"subtype\":\"file\"}}"
                        ),
                    )
                } else {
                    ("text", format!("批量正文 {i}"))
                };
                tx.execute(
                    "INSERT INTO favorites(id,msg_id,conv_id,sender_id,kind,content,ts,favorited_at,media_path,media_size,origin,favorited)
                     VALUES(?1,?2,'c','p',?3,?4,1,?5,NULL,0,'favorite',1)",
                    params![id, msg, kind, content, base + i],
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }
        // 最旧的一条被编辑到最前；最末一条只有编辑稿正文关键字。
        edit_row(&conn, "gm00000", "最旧记录的标题", "跨万条搜索关键字", base + 9_999_999, 1);
        edit_row(&conn, "gm09999", "", "结尾编辑关键字", base + 9_999_998, 1);

        let (ids, total) = walk_all(&conn, "all", "all", "跨万条搜索关键字", 1);
        assert_eq!(total, 1, "关键字在 SQL 全范围命中，不受分页窗口限制");
        assert_eq!(ids, vec!["g00000".to_string()]);
        let (ids, total) = walk_all(&conn, "all", "all", "结尾编辑关键字", 1);
        assert_eq!(total, 1);
        assert_eq!(ids, vec!["g09999".to_string()]);

        // 文件展示名（content JSON 的 name）跨页命中。
        let (ids, total) = walk_all(&conn, "all", "all", "归档-9700.pdf", 5);
        assert_eq!(total, 1);
        assert_eq!(ids, vec!["g09700".to_string()]);

        // 全部 10000 条：按 200 条一页翻完，不重不漏，且顺序正确。
        let (ids, total) = walk_all(&conn, "all", "all", "", 200);
        assert_eq!(total, 10_000);
        assert_eq!(ids.len(), 10_000);
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 10_000, "10000 条跨页无重复");
        assert_eq!(ids[0], "g00000", "编辑稿排最前");
        assert_eq!(ids[1], "g09999", "另一条编辑稿次之");
        assert_eq!(ids[2], "g09998", "其余按 favorited_at DESC, id DESC");
        assert_eq!(ids[ids.len() - 1], "g00001", "未编辑的最旧记录在最后");

        // 文件类型过滤：104 条（i=0,97,...,9991），翻页无漏。
        let (file_ids, file_total) = walk_all(&conn, "all", "file", "", 33);
        assert_eq!(file_total, 104);
        assert_eq!(file_ids.len(), 104);
        assert_eq!(file_ids.iter().collect::<HashSet<_>>().len(), 104);
        assert!(file_ids.iter().all(|id| {
            let n: i64 = id[1..].parse().unwrap();
            n % 97 == 0
        }));
    }

    #[test]
    fn mixed_note_search_excludes_encoded_image_bytes() {
        let conn = mem();
        let images = r#"["data:image/png;base64,QUJD"]"#;
        let v1 = format!(r#"{{"gosslanNote":1,"text":"before￼after","images":{images}}}"#);
        let v2 = format!(
            r#"{{"gosslanNote":2,"text":"second￼part","texts":["second","part"],"images":{images}}}"#
        );
        insert_raw(&conn, "annotated", "msg-ann", "text", "original", 1234, "favorite", true);
        edit_row(&conn, "msg-ann", "", &v2, 1235, 1);
        assert_eq!(walk_all(&conn, "favorites", "all", "second part", 2).0, vec!["annotated"]);
        assert!(walk_all(&conn, "favorites", "all", "QUJD", 2).0.is_empty());
        for (body, phrase, word) in [(&v1, "before after", "after"), (&v2, "second part", "part")] {
            let key = save_personal_record(&conn, "me", None, "", body, 0).unwrap();
            // 图片分隔符按前端 `noteSearchText` 折叠成空格，不能把相邻文字粘成一个词。
            assert_eq!(walk_all(&conn, "notes", "all", phrase, 2).0, vec![key.clone()]);
            assert_eq!(walk_all(&conn, "notes", "all", word, 2).0, vec![key.clone()]);
            // 占位符/编码字节都不属于正文；搜索「图片」不能只因为带图就命中。
            assert!(walk_all(&conn, "notes", "all", "QUJD", 2).0.is_empty());
            assert!(walk_all(&conn, "notes", "all", "图片", 2).0.is_empty());
            assert!(walk_all(&conn, "notes", "all", "gosslanNote", 2).0.is_empty());
        }
    }

    /// 分类（全部/收藏/笔记/发给自己）、类型（文本/图片/文件/卡片）与搜索字段
    /// （原文、编辑稿标题/正文、文件名）逐项对齐前端个人记录判据。
    #[test]
    fn categories_kinds_and_search_fields_follow_personal_record_semantics() {
        let conn = mem();
        let base = 1000;
        insert_raw(&conn, "fav1", "m1", "text", "聊天收藏原文-苹果 Hello WORLD", base + 10, "favorite", true);
        insert_raw(&conn, "self1", "m2", "text", "自聊已收藏-香蕉", base + 20, "self", true);
        insert_raw(&conn, "self2", "m3", "text", "自聊未收藏-橘子", base + 30, "self", false);
        insert_raw(&conn, "note1", "note-1", "text", "笔记正文-葡萄", base + 40, "note", false);
        // 历史未知 origin：recordOrigin 缺省按聊天收藏处理，即使 favorited=0 也进「收藏」。
        insert_raw(&conn, "legacy", "m4", "text", "旧数据-西瓜", base + 50, "weird", false);
        insert_raw(&conn, "code1", "m5", "code", "let x = 1;", base + 60, "favorite", true);
        insert_raw(&conn, "merge1", "m6", "merge", "{\"title\":\"合并标题-芒果\",\"items\":[]}", base + 70, "favorite", true);
        insert_raw(&conn, "todo1", "m7", "todo", "{\"title\":\"待办-梨\",\"description\":\"\"}", base + 80, "favorite", true);
        insert_raw(&conn, "poll1", "m8", "poll", "{\"question\":\"投票-桃\"}", base + 90, "favorite", true);
        insert_raw(&conn, "image1", "m9", "image", "{\"name\":\"图片-菠萝.png\",\"path\":\"/tmp/x.png\",\"size\":1,\"subtype\":\"image\"}", base + 100, "favorite", true);
        insert_raw(&conn, "file1", "m10", "file", "{\"name\":\"年度报告-关键字D.pdf\",\"path\":\"/tmp/uuid.pdf\",\"size\":1,\"subtype\":\"file\"}", base + 110, "favorite", true);
        insert_raw(&conn, "fav2", "m11", "text", "原始正文-无关键词", base + 120, "favorite", true);
        edit_row(&conn, "m11", "编辑标题-火龙果", "编辑正文-蓝莓", base + 500, 2);

        // 墓碑 / 空稿不算编辑稿：不得抬高排序键、不得带出 edit。
        conn.execute(
            "INSERT INTO personal_records(msg_id,title,body,edited_at,revision,removed)
             VALUES('m1','墓碑标题','墓碑正文',?1,5,1)",
            params![base + 999_999],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO personal_records(msg_id,title,body,edited_at,revision,removed)
             VALUES('m4','','',?1,1,0)",
            params![base + 999_999],
        )
        .unwrap();

        let ids = |origin: &str, kind: &str, keyword: &str| -> Vec<String> {
            walk_all(&conn, origin, kind, keyword, 2).0
        };
        let as_set = |v: Vec<String>| -> HashSet<String> { v.into_iter().collect() };

        let all = ids("all", "all", "");
        assert_eq!(all.len(), 12);
        assert_eq!(as_set(all).len(), 12);
        assert_eq!(
            as_set(ids("favorites", "all", "")),
            ["fav1", "self1", "legacy", "code1", "merge1", "todo1", "poll1", "image1", "file1", "fav2"]
                .iter()
                .map(|s| s.to_string())
                .collect::<HashSet<_>>()
        );
        assert_eq!(ids("notes", "all", ""), vec!["note1"]);
        assert_eq!(
            as_set(ids("self", "all", "")),
            ["self1", "self2"].iter().map(|s| s.to_string()).collect::<HashSet<_>>()
        );

        // 类型筛选
        assert_eq!(
            as_set(ids("all", "text", "")),
            ["fav1", "self1", "self2", "note1", "legacy", "code1", "merge1", "fav2"]
                .iter()
                .map(|s| s.to_string())
                .collect::<HashSet<_>>()
        );
        assert_eq!(
            as_set(ids("all", "card", "")),
            ["todo1", "poll1"].iter().map(|s| s.to_string()).collect::<HashSet<_>>()
        );
        assert_eq!(ids("all", "image", ""), vec!["image1"]);
        assert_eq!(ids("all", "file", ""), vec!["file1"]);

        // 搜索字段：原文（含大小写/空白归一）、编辑稿标题、编辑稿正文、文件名、卡片 JSON 内容。
        assert_eq!(ids("all", "all", "苹果"), vec!["fav1"]);
        assert_eq!(ids("all", "all", "  hello   world "), vec!["fav1"], "关键字大小写/空白归一同前端");
        assert_eq!(ids("all", "all", "火龙果"), vec!["fav2"], "编辑稿标题可搜");
        assert_eq!(ids("all", "all", "蓝莓"), vec!["fav2"], "编辑稿正文可搜");
        assert_eq!(ids("all", "all", "无关键词"), vec!["fav2"], "有编辑稿时原文仍可搜");
        assert_eq!(ids("all", "all", "关键字D"), vec!["file1"], "文件名可搜");
        assert_eq!(ids("all", "all", "芒果"), vec!["merge1"], "合并转发内容可搜");
        assert_eq!(ids("all", "all", "梨"), vec!["todo1"], "卡片内容可搜");
        assert_eq!(ids("all", "all", "菠萝"), vec!["image1"], "图片展示名可搜");
        // 搜索 + 分类/类型组合：total 按组合条件算。
        assert_eq!(ids("notes", "all", "葡萄"), vec!["note1"]);
        assert_eq!(ids("favorites", "all", "蓝莓"), vec!["fav2"]);
        assert!(ids("self", "all", "梨").is_empty());
        assert_eq!(ids("all", "image", "苹果"), Vec::<String>::new());

        // 人工额度只算聊天收藏（origin 非 self/note）：fav1, legacy, code1, merge1, todo1,
        // poll1, image1, file1, fav2 = 9；自聊与笔记不占额度。
        let page = list_favorites_page(&conn, &filter("all", "all", "", None, 50)).unwrap();
        assert_eq!(page.manual_count, 9);
        assert_eq!(page.total, 12);

        // 墓碑 / 空稿不参与排序键，也不带出 edit。
        let fav1_row = get_favorite_with_edit(&conn, "fav1").unwrap().unwrap();
        assert!(fav1_row.edit.is_none(), "removed=1 的编辑稿不得被读成有效编辑稿");
        assert_eq!(fav1_row.sort_ts, base + 10, "墓碑 edited_at 不得抬高排序键");
        let legacy_row = get_favorite_with_edit(&conn, "legacy").unwrap().unwrap();
        assert!(legacy_row.edit.is_none(), "空标题/空正文/rev=1 不算编辑稿");
        assert_eq!(legacy_row.sort_ts, base + 50);
        let fav2_row = get_favorite_with_edit(&conn, "fav2").unwrap().unwrap();
        assert_eq!(fav2_row.edit.as_ref().unwrap().edited_at, base + 500);
        assert_eq!(fav2_row.sort_ts, base + 500);
        assert!(get_favorite_with_edit(&conn, "missing").unwrap().is_none());
    }

    /// 编辑排序：edited_at 优先于 favorited_at；同 edited_at 按 id DESC；再次编辑会再次前移。
    #[test]
    fn edit_sort_prefers_edited_at_and_breaks_ties_by_id() {
        let conn = mem();
        let base = 5000;
        insert_raw(&conn, "a", "ma", "text", "A", base + 100, "favorite", true);
        insert_raw(&conn, "b", "mb", "text", "B", base + 100, "favorite", true);
        insert_raw(&conn, "c", "mc", "text", "C", base + 50, "favorite", true);
        let order = |limit: i64| walk_all(&conn, "all", "all", "", limit).0;
        assert_eq!(order(2), vec!["b", "a", "c"], "同 favorited_at 按 id DESC");

        edit_row(&conn, "ma", "标题A", "正文A", base + 200, 1);
        assert_eq!(order(2), vec!["a", "b", "c"], "编辑稿 editedAt 优先，旧收藏也能排到最前");

        edit_row(&conn, "mb", "标题B", "正文B", base + 200, 1);
        assert_eq!(order(1), vec!["b", "a", "c"], "同 edited_at 平局按 id DESC");

        edit_row(&conn, "ma", "标题A2", "正文A2", base + 300, 2);
        assert_eq!(order(1), vec!["a", "b", "c"], "再次编辑后排序键再次前移");
        assert_eq!(order(1).iter().collect::<HashSet<_>>().len(), 3);
    }

    /// 搜索大小写：ASCII 仍大小写不敏感；非 ASCII 不因 Rust 侧强制转小写而丢失精确匹配。
    #[test]
    fn search_keeps_ascii_case_folding_and_non_ascii_exact_case() {
        let conn = mem();
        insert_raw(&conn, "ascii", "ma", "text", "Hello WORLD async", 10, "favorite", true);
        insert_raw(&conn, "german", "mg", "text", "ÄPFEL 德语", 20, "favorite", true);

        let (ids, total) = walk_all(&conn, "all", "all", "hello world", 10);
        assert_eq!(total, 1, "ASCII 大小写不敏感仍然成立");
        assert_eq!(ids, vec!["ascii"]);

        let (ids, total) = walk_all(&conn, "all", "all", "ÄPFEL", 10);
        assert_eq!(total, 1, "非 ASCII 大写精确匹配不得被关键字转小写弄丢");
        assert_eq!(ids, vec!["german"]);
    }
}
