/**
 * 同一 Webview 内的应用级事件总线（mitt）。
 *
 * 为什么绕一层：macOS 原生菜单项、键盘快捷键、通知点击最终要执行**同一批** UI 动作
 * （打开设置 / 添加好友 / 聚焦搜索 / 去通讯录）。若各入口直接去改组件内部状态，
 * 几条路径很容易行为不一致。统一发意图、UI 层订阅执行，菜单/快捷键只认事件名。
 *
 * 边界（与 Tauri Event 分工）：
 * - 这里只传**同一前端运行环境内**的瞬时通知，不保存状态；
 * - Rust ↔ 前端、跨 Webview 仍走 `@tauri-apps/api/event`，`bindMenuEvents`
 *   负责把 Tauri 菜单事件转成这里的动作；
 * - 长期业务状态（当前会话、未读数、连接状态）归 Pinia，不用事件反复维护。
 *
 * ⚠️ 本模块必须**不 import 任何 `@/…`**：`useShortcuts` / `shortcuts` 这类纯逻辑也要用它，
 * 而它们会被 `node:test` 直接 import —— Node 无法解析 `@/` 别名。`mitt` 是裸包名，可以。
 */
import mitt from "mitt";

export const APP_ACTION = {
  openSettings: "gosslan:open-settings",
  addFriend: "gosslan:add-friend",
  focusSearch: "gosslan:focus-search",
  openLogs: "gosslan:open-logs",
} as const;

export type AppAction = (typeof APP_ACTION)[keyof typeof APP_ACTION];

/** 通知点击后切到通讯录（此前用 `new CustomEvent("navigate-to-contacts")`）。 */
export const NAVIGATE_TO_CONTACTS = "navigate-to-contacts";

/**
 * 通知点击后打开**通知机器人**面板（2026-11-16）。
 *
 * 为什么单独一个事件：机器人消息落在**收件箱**里，不是某个会话 ⇒ 没有 conv_id
 * 可路由 ⇒ 点通知时该去哪儿必须显式说清楚（打开设置里的机器人面板），
 * 不能靠「猜一个会话 id」糊过去。
 */
export const NAVIGATE_TO_BOTS = "navigate-to-bots";

export type AppEvent = AppAction | typeof NAVIGATE_TO_CONTACTS | typeof NAVIGATE_TO_BOTS;

/**
 * 事件表即类型：新增事件必须同时加到 `AppEvent` 与总线的值类型里，
 * 拼错名字/漏解绑在编译期或测试里就会现形。
 */
export const appBus = mitt<Record<AppEvent, void>>();

/**
 * 「打开某条会话」——唯一带**载荷**的应用事件（2026-12-01）。
 *
 * 为什么不能塞进上面那条总线：`mitt<Record<AppEvent, void>>` 的事件全都不带参，
 * 要带 `{ convId, msgId }` 就得把每个既有事件的签名一起放宽，等于为一个使用者改全表。
 * 单开一条类型化总线，既有事件的类型与调用点一个都不用动。
 *
 * 为什么需要它：通知点击发生在 **store** 里（`handleNotificationClick`），它只改
 * `activeConv`、够不到路由；而布局里那条 `activeConv → 路由` 的 watcher 有"已经在别的
 * 会话 URL 上就不切"的深链保护 ⇒ URL 仍停在旧会话。之后任何一次数据刷新都会让
 * "路由 → 会话"那条 watcher 按旧 URL 把会话拉回去（用户 2026-12-01 的症状：
 * 点通知先到对方窗口、一秒后又跳回群里）。所以通知点击必须**显式导航**，让 URL 与
 * `activeConv` 一致，两条 watcher 才不会再互相拉扯。
 */
export const OPEN_CONVERSATION = "open-conversation";

export interface OpenConversationPayload {
  convId: string;
  /** 被点击的那条通知对应的消息（空串 = 只进会话不定位）。 */
  msgId: string;
}

/**
 * 通知点击后打开**某条任务的详情**（ADR-0026 S4）。
 *
 * 为什么单独带载荷：任务更新是静默消息，按 `msgId` 在时间线里定位必然找不到；
 * 桌面端走独立群任务窗口的 focus 通道，移动端没有独立窗口 ⇒ 由这里通知 ChatWindow
 * 打开应用内任务面板并落到详情。
 */
export const OPEN_TASK = "gosslan:open-task";

export interface OpenTaskPayload {
  convId: string;
  todoId: string;
}

/** 带载荷的导航总线（只服务「通知点击 → 打开会话」）。 */
export const appNavBus = mitt<{
  [OPEN_CONVERSATION]: OpenConversationPayload;
  [OPEN_TASK]: OpenTaskPayload;
}>();

export function emitOpenConversation(convId: string, msgId = "") {
  appNavBus.emit(OPEN_CONVERSATION, { convId, msgId });
}

export function onOpenConversation(handler: (payload: OpenConversationPayload) => void): () => void {
  appNavBus.on(OPEN_CONVERSATION, handler);
  return () => appNavBus.off(OPEN_CONVERSATION, handler);
}

export function emitOpenTask(payload: OpenTaskPayload) {
  // 记一份待消费目标：Chrome 挂载前/切会话途中 emit 也不会丢（例如移动端从「我的」页
  // 点任务时 ChatWindow 还没挂载）。监听者收到后调用 takePendingOpenTask 清掉。
  pendingOpenTask = payload;
  appNavBus.emit(OPEN_TASK, payload);
}

let pendingOpenTask: OpenTaskPayload | null = null;

/**
 * 取走待打开的任务目标：
 *  - 给了 convId ⇒ 只在该会话匹配时返回并消费（避免切换途中把别的会话目标吃掉）；
 *  - 不给 ⇒ 任意目标都可取走（ChatWindow 挂载时兜底用，再按 activeConv 比对）。
 */
export function takePendingOpenTask(convId?: string): OpenTaskPayload | null {
  if (!pendingOpenTask) return null;
  if (convId !== undefined && pendingOpenTask.convId !== convId) return null;
  const payload = pendingOpenTask;
  pendingOpenTask = null;
  return payload;
}

export function clearPendingOpenTask() {
  pendingOpenTask = null;
}

export function onOpenTask(handler: (payload: OpenTaskPayload) => void): () => void {
  appNavBus.on(OPEN_TASK, handler);
  return () => appNavBus.off(OPEN_TASK, handler);
}

/** 触发一个应用级动作（菜单、快捷键、通知共用）。 */
export function emitAction(action: AppEvent) {
  appBus.emit(action);
}

/**
 * 订阅并返回解绑函数。**调用方必须在卸载时调用它**：
 * mitt 不会自动清理，组件重建后重复 `on` 会让一次动作执行多遍。
 */
export function onAction(action: AppEvent, handler: () => void): () => void {
  appBus.on(action, handler);
  return () => appBus.off(action, handler);
}
