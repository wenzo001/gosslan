/**
 * 表单与 IPC 边界的运行时校验（Zod）。
 *
 * 为什么需要（5.x 指令）：前端类型是**手写**的 `src/types.ts`，Rust 侧改字段时 TS 不会编译失败；
 * 只靠 `invoke<T>` 断言等于把跨进程数据当成可信。这里用成熟 schema 库在边界上真校验，
 * 表单侧也复用同一套长度口径，避免"输入框 maxlength / 前端 trim / 后端 chars() 三份规则"。
 *
 * 字符数口径：后端用 `chars().count()`（Unicode 码点），JS 的 `.length` 数的是 UTF-16 单元，
 * 所以长度判据统一走 `text.ts` 的 `charCount`（`[...s].length`），emoji 不会被算成两个字符。
 */
// `zod/mini` 是同一套 schema 的摇树版：API 用 `.check(...)` 组合，打包体积只有完整版的一小部分。
import * as z from "zod/mini";
// 码点计数的唯一家在 `text.ts`（无业务依赖的叶子）；本模块的 schema 判长与外链校验共用它。
import { charCount } from "./text.ts";

export const MAX_GROUP_NAME_CHARS = 40;
/** 机器人名字（Rust `commands/bots.rs::MAX_BOT_NAME_CHARS`）。 */
export const MAX_BOT_NAME_CHARS = 60;
export const MAX_NICKNAME_CHARS = 40;

/**
 * 其余几格的长度上限。每一个都对应 Rust 侧的一个 `const`，数值由
 * `textLimits.test.ts` 现读两边对账（改任何一侧而没改另一侧 ⇒ 测试红）。
 *
 * ⚠️ 口径不同源这件事是真的，但方向安全：`maxlength` 数 UTF-16 单元、后端数码点，
 * 含 emoji 时前端**更严**（同一串里前端先卡住），不会出现"前端放过、后端偷偷截"。
 */
/** 群公告（Rust `group_announcements.rs::MAX_ANNOUNCEMENT_LEN`）。 */
export const MAX_ANNOUNCEMENT_CHARS = 500;
/** 搜索关键词（Rust `commands.rs::MAX_SEARCH_LEN`；超了后端 `chars().take()` 静默截）。 */
export const MAX_SEARCH_KEYWORD_CHARS = 100;
/** 列表内本地过滤的关键词（转发弹窗 / 收藏面板；后端无对应规则，纯输入护栏）。 */
export const RECORD_TITLE_LIMIT = 200;
export const MAX_LIST_FILTER_KEYWORD_CHARS = 50;

// 长度口径（Unicode 码点，与 Rust `chars().count()` 同尺）的唯一实现住在 `text.ts`，
// 本模块顶部已 import；计数器 / schema 判长 / 外链校验都走那一把尺，不许在这里再写一遍。

/**
 * 长度规则的唯一家：`max` 是判据，两个 `*Key` 是**词典键**（不是文案）。
 *
 * ⚠️ 为什么不在这里写人话：schema 是模块级常量，在 import 那一刻就求值完毕。
 * 若把 `t()` 或中文塞进 message，换语言时它不会跟着换（dayjs 全局 locale 那个坑的同形），
 * 而且中文 message 看起来像 UI 文案、实则没人显示它 —— 两处调用点本来就自己 t()。
 * ⇒ 这里只出**键**，上屏的地方 `t(issue.message, { max })`；`max` 由调用方用同一个常量传，
 * 所以输入框的 `:maxlength`、schema 的判据、提示里的数字是同一个数（本仓最怕的"三份规则"）。
 *
 * ## 文案分组（B4）
 * - **上屏组**（本节的表单 schema：群名 / 昵称）：message 是**词典键**，调用点 `t()` 翻译。
 * - **开发组**（文件下半段的 IPC 边界：返回值 schema、入参 schema、`assertIpcInput` 包装）：
 *   这些都是"调用方写错了"的信号（schema 不匹配、路径里带 NUL、超长），正常用户操作到不了，
 *   所以文案**保持英文**、不写词典、也不翻译 —— 它出现在日志和开发面板里，不进界面。
 */
const trimmedNonEmpty = (max: number, emptyKey: string, tooLongKey: string) =>
  z.string().check(
    z.trim(),
    z.minLength(1, emptyKey),
    z.refine((s) => charCount(s) <= max, tooLongKey),
  );

export const groupNameSchema = trimmedNonEmpty(
  MAX_GROUP_NAME_CHARS,
  "group.toast.nameEmpty",
  "group.toast.nameTooLong",
);
export const nicknameSchema = trimmedNonEmpty(
  MAX_NICKNAME_CHARS,
  "settings.profile.toast.nicknameEmpty",
  "settings.profile.toast.nicknameTooLong",
);

/** 群文件列表行（`list_group_files`）。字段与 `GroupFileEntry` 对齐。 */
export const groupFileEntrySchema = z.object({
  transfer_id: z.string(),
  name: z.string(),
  size: z.int().check(z.nonnegative()),
  sender_id: z.string(),
  created_at: z.number(),
  local_state: z.enum(["local", "receiving", "remote", "failed"]),
  local_path: z.nullable(z.string()),
  delivered: z.int().check(z.nonnegative()),
  total: z.int().check(z.nonnegative()),
});

/** 共享目录行（`request_share_tree` 的 entries 元素）。 */
export const shareEntrySchema = z.object({
  name: z.string(),
  path: z.string(),
  is_dir: z.boolean(),
  size: z.int().check(z.nonnegative()),
});

/** 共享目录树的读取结果（`request_share_tree`）：条目 + 是否还有下一页 + 相对目录 + 页偏移。 */
export const shareTreeSchema = z.object({
  entries: z.array(shareEntrySchema),
  truncated: z.boolean(),
  path: z.optional(z.string()),
  offset: z.optional(z.int().check(z.nonnegative())),
});

/**
 * 「搜索聊天记录」的一条命中（`search_chat_history` 的嵌套行）。
 * `kind` 刻意收任意字符串：对端可能比本机新，未知 kind 由 `UnsupportedKindBubble`
 * 渲染成占位 —— 校验若把"不认识的 kind"判成坏行，前向兼容会先碎在校验层。
 */
export const chatSearchMessageSchema = z.object({
  msg_id: z.string(),
  sender_id: z.string(),
  sender_name: z.string(),
  kind: z.string(),
  content: z.string(),
  ts: z.number(),
});

/** 按会话分组的搜索结果（左栏一行 = 一个会话 + 它的命中消息）。 */
export const chatSearchGroupSchema = z.object({
  conv_id: z.string(),
  name: z.string(),
  kind: z.string(),
  avatar: z.nullable(z.string()),
  total: z.int().check(z.nonnegative()),
  latest_ts: z.number(),
  messages: z.array(chatSearchMessageSchema),
});

/**
 * 校验一条 IPC 返回值；形状不符就抛错（让查询进入 error 态并显示可读原因）。
 * 与 [`parseIpcList`] 同一条口径，只是返回值本身不是数组（例如共享目录树）。
 */
export function parseIpcValue<T>(
  schema: z.ZodMiniType<T>,
  value: unknown,
  label: string,
): T {
  const parsed = schema.safeParse(value);
  if (!parsed.success) {
    const issue = parsed.error.issues[0];
    const where = issue && issue.path.length ? ` @ ${issue.path.join(".")}` : "";
    // 开发组：文案保持英文（见文件头「文案分组」）。
    throw new Error(`${label}: returned invalid data${where} (${issue?.message ?? "schema mismatch"})`);
  }
  return parsed.data;
}

/**
 * 校验一条 IPC 返回的数组；形状不符就抛错（让查询进入 error 态并显示可读原因），
 * 不把坏数据塞进界面后等某个字段 `.map` 时才炸。
 */
export function parseIpcList<T>(
  schema: z.ZodMiniType<T>,
  value: unknown,
  label: string,
): T[] {
  const parsed = z.array(schema).safeParse(value);
  if (!parsed.success) {
    const issue = parsed.error.issues[0];
    const where = issue && issue.path.length ? ` @ ${issue.path.join(".")}` : "";
    // 开发组：文案保持英文（见文件头「文案分组」）。
    throw new Error(`${label}: returned invalid data${where} (${issue?.message ?? "schema mismatch"})`);
  }
  return parsed.data;
}

/**
 * IPC **入参**校验（审计 P1 #10）。
 *
 * 为什么单独补这一层：`parseIpcValue` 只校验**返回值**；入参侧此前 0 处校验，
 * 于是"对端可控的值经前端一路传给后端"只能靠后端各自记得判。这里先覆盖
 * **携带文件路径**与**消息正文**的命令（文档建议的分批起点），其余命令按同一形状追加。
 */
export const MAX_IPC_PATH_CHARS = 4096;

/** 文件路径入参：非空、有上界、不含 NUL（后端 `CString`/`File::open` 都会被 NUL 截断）。 */
export const ipcPathSchema = z.string().check(
  z.minLength(1, "path must not be empty"),
  z.refine((s) => !s.includes("\0"), "path must not contain NUL"),
  z.refine((s) => s.length <= MAX_IPC_PATH_CHARS, `path too long (max ${MAX_IPC_PATH_CHARS} chars)`),
);

/** 消息正文上限：**必须等于** Rust `commands::MAX_MESSAGE_LEN`（有跨语言判据）。 */
export const MAX_MESSAGE_CHARS = 50_000;

export const ipcMessageTextSchema = z.string().check(
  z.refine(
    (s) => charCount(s) <= MAX_MESSAGE_CHARS,
    `message too long (max ${MAX_MESSAGE_CHARS} chars)`,
  ),
);

/** 校验一条 IPC 入参；不合法就在**发出前**抛错，不让非法值进后端。 */
export function assertIpcInput<T>(
  schema: z.ZodMiniType<T>,
  value: unknown,
  label: string,
): T {
  const parsed = schema.safeParse(value);
  if (!parsed.success) {
    const issue = parsed.error.issues[0];
    throw new Error(`${label}: invalid argument (${issue?.message ?? "schema mismatch"})`);
  }
  return parsed.data;
}
