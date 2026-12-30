/**
 * 系统通知 / 未读外显 / 强提醒 / 窗口抖动。
 *
 * 职责边界：只决定「要不要打扰用户、怎么打扰」，不改消息与会话数据；发送回执仍走
 * `messaging.send`，打开会话/定位仍走 `conversations`。
 */
import { ref, watch } from "vue";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api, emitAction, NAVIGATE_TO_BOTS, NAVIGATE_TO_CONTACTS } from "@/api";
import { emitOpenConversation } from "@/utils/appActions";
import { trimOldest } from "@/utils/bounded";
import { isStaleNudge } from "@/utils/nudge";
import { prefersReducedMotion } from "@/utils/platform";
import { shouldRunThrottled } from "@/utils/defer";
import { notifyTitle } from "@/utils/notifyTitle";
import { previewText } from "@/utils/messages";
import { messageDirectlyMentionsMe } from "@/utils/messages";
import { mergeNoticesInto, noticePassesGroupDnd, notificationBody, type QueuedNotice } from "@/utils/notifications";
import { isUrgentNotice } from "@/utils/notifyUrgency";
import { buildRemindAckPayload, parseRemind } from "@/utils/reminders";
import { countsTowardUnread } from "@/utils/messageKinds";
import {
  foldTodos,
  isTodoReplyDeleteEvent,
  parseTodo,
  parseTodoReply,
  todoCardConcernsMe,
  todoMentionsMe,
  todoReplyConcernsMe,
  todoTerminalForCreator,
} from "@/utils/todos";
import { isNewTodoActionEvent, todoEventActionKey, todoEventConcernsMe, todoEventText } from "@/utils/todoNotify";
import { isStaleTodoEvent } from "@/utils/todoStale";
import { launchAuxWindow } from "@/composables/useWindowLauncher";
import { emitOpenTask } from "@/utils/appActions";
import { storageGet, storageSet } from "@/utils/safeStorage";
import { localToday, type PersonalTodoItem } from "@/utils/todoStage";
import {
  collectTodoDueReminders,
  groupTodoDueReminders,
  pruneTodoReminderState,
  todoReminderGroupText,
  type TodoReminderState,
} from "@/utils/todoReminder";

/**
 * 只有主窗口负责全局通知/托盘/机器人/截止提醒；辅助窗口（群任务窗/设置窗/预览窗）也会
 * 创建同一份 store，若不限制会重复订阅、重复弹机器人通知与提醒。
 * 非 Tauri 环境（纯 vite/测试）拿不到窗口 label ⇒ 视为 true（保持单窗口行为）。
 */
export function isMainWindow(): boolean {
  try {
    return getCurrentWindow().label === "main";
  } catch {
    return true;
  }
}
import { t } from "@/i18n";
import {
  createChannel,
  Importance,
  removeChannel,
  sendNotification,
  Visibility,
} from "@tauri-apps/plugin-notification";
import type { MessageRecord } from "@/types";
import type { ChatContext } from "./runtime";

export function createNotificationsModule(ctx: ChatContext) {
  const { app, activeConv, totalUnread, groups, myDeviceId, nicknameOf, groupTodoRows, conversations } = ctx.state;
  const { send, openConversation, locateInLoaded } = ctx.api;

  /**
   * 「用户此刻真的在这个会话里阅读」的唯一判定（通知 / 提醒 / 任务提示共用）。
   *
   * 必须同时满足：聊天页在屏上 + DOM 可见且聚焦 + 当前会话匹配；桌面端还要再问一次
   * **原生窗口**是否可见、聚焦、未最小化 —— 关闭到托盘后 WebView 可能残留 DOM 焦点，
   * 只信 `document.hasFocus()` 会把后台消息误判成"正在看"而漏掉通知/托盘提醒。
   * 原生状态查不到时按「不在阅读」处理（宁可多提醒一次，也不能漏提醒）。
   */
  async function isViewingConversation(convId: string): Promise<boolean> {
    if (!app.chatPageActive) return false;
    if (document.hidden || !document.hasFocus() || activeConv.value !== convId) return false;
    if (app.isMobile) return true;
    try {
      const win = getCurrentWindow();
      const visible = await win.isVisible();
      const focused = await win.isFocused();
      const minimized = typeof win.isMinimized === "function" ? await win.isMinimized() : false;
      return visible && focused && !minimized;
    } catch {
      return false;
    }
  }

  /**
   * 静默事件（任务事件/终态/回复）的提示去向：真在看 → 应用内 toast；否则入通知队列。
   * 与 `maybeNotify` 的普通消息不同，这类消息不进时间线，正在看时也必须给一条 toast，
   * 否则用户什么都看不到。原生可见性判定与 `flushNotifications` 同一份口径。
   */
  async function toastOrQueue(rec: MessageRecord, text: string) {
    if (await isViewingConversation(rec.conv_id)) {
      app.toast(text, "info");
      return;
    }
    if (!app.notifyEnabled) return;
    queueNotification(rec);
  }

  let notifSeq = 1;
  // ⚠️ 只加不删（审计阶段 4 · 4.2 顺带发现）：删除点只有"通知被点击"和"动作按钮命中"两处，
  // 用户直接把通知划掉时条目永久留着，而 `notifSeq` 单调递增 ⇒ 每条通知必进一份。
  // 比 pendingAcks 更确定性地增长，所以同样上闸；上限 128 远大于一屏可见的通知数。
  const notifMap = new Map<number, string>();
  const NOTIF_MAP_MAX = 128;

  // ---------------- 通知：抑制 + 短窗口合并 ----------------
  // 抑制矩阵：前台且正查看该会话 → 不通知；其他会话 / 后台 → 进入合并队列。
  // 合并：首条消息开 1.5s 窗口，窗口内同会话只累积；窗口结束按会话各发一条
  // （count > 1 显示「…等 N 条新消息」）。窗口结束前用户已切到该会话 → 跳过。
  const NOTIFY_DEBOUNCE_MS = 1500;
  /**
   * 任务事件通知的“过期不打扰”窗口（ADR-0026 S4）。
   *
   * 离线重连/补发时会把一批旧 `todo_update` 一次性 emit 进来；逐条弹通知就是
   * “按原通知轰炸”。超过这个窗口只更新列表/待办，不弹系统通知（强提醒不在此列）。
   */
  const TODO_NOTIFY_MAX_AGE_MS = 10 * 60 * 1000;
  /**
   * S6 灰度观测读数（本轮进程内累计，重启清零；诊断面板可见）。
   * 只记“通知/提醒链路”的计数，不记任务内容，不落库。
   */
  const taskDiag = ref({
    eventsNotified: 0,
    eventsDeduped: 0,
    eventsStaleSkipped: 0,
    remindersSent: 0,
    remindersGrouped: 0,
    remindersSkippedDnd: 0,
    remindersSkippedViewing: 0,
  });
  function bumpTaskDiag(key: keyof typeof taskDiag.value, by = 1) {
    taskDiag.value[key] += by;
  }
  const notifyQueue = new Map<string, QueuedNotice>();
  let notifyTimer: number | null = null;

  function queueNotification(rec: MessageRecord) {
    const me = { id: myDeviceId.value, name: app.device?.nickname ?? "" };
    const directlyMentionsMe = messageDirectlyMentionsMe(rec, me)
      || todoMentionsMe(rec, me.id)
      // ⚠️ 只对 todo_reply 调这一条：todoReplyConcernsMe 对非回复 kind 恒真（它给 maybeNotify
      // 做“非回复放行”用），直接放在这里会让**所有**通知的 directlyMentionsMe 为真，
      // 群免打扰从此形同虚设（2026-12-15 流程审计实测）。
      || (rec.kind === "todo_reply"
        && todoReplyConcernsMe(rec, me.id, (id) =>
          foldTodos(groupTodoRows.value[rec.conv_id] ?? []).find((x) => x.todoId === id),
        ));
    const urgent = isUrgentNotice(rec);
    const q = notifyQueue.get(rec.conv_id);
    if (q) {
      q.count += 1;
      q.last = rec;
      q.directlyMentionsMe ||= directlyMentionsMe;
      q.urgent ||= urgent;
    } else {
      notifyQueue.set(rec.conv_id, { count: 1, first: rec, last: rec, directlyMentionsMe, urgent });
    }
    // 窗口已隐藏/正在关闭时不能等 1.5s 去抖：WebView 会在关窗后约 150ms 被销毁，
    // 定时器一死这批通知就丢了。立即冲刷；正常可见状态仍走下面的合并窗口。
    if (document.hidden) {
      if (notifyTimer !== null) {
        window.clearTimeout(notifyTimer);
        notifyTimer = null;
      }
      flushNotifications();
      return;
    }
    if (notifyTimer !== null) return;
    notifyTimer = window.setTimeout(() => {
      notifyTimer = null;
      flushNotifications();
    }, NOTIFY_DEBOUNCE_MS);
  }

  function flushNotifications() {
    const entries = [...notifyQueue.values()];
    notifyQueue.clear();
    // 用户关了通知 → 一条都不发；权限在这条之后才去查（关着就不该弹权限）
    if (!app.notifyEnabled || entries.length === 0) return;
    const sendable = entries.filter((entry) =>
      noticePassesGroupDnd(entry.last.conv_id, app.groupDnd, entry.directlyMentionsMe, entry.urgent),
    );
    if (sendable.length === 0) return;
    void app.ensureNotifyPermission().then(async (granted) => {
      // Hidden WebViews may retain DOM focus. Check the native window once per batch.
      let reading = app.chatPageActive && !document.hidden && document.hasFocus();
      if (reading && !app.isMobile) {
        try {
          const win = getCurrentWindow();
          reading = await win.isVisible() && await win.isFocused();
          if (reading && typeof win.isMinimized === "function" && await win.isMinimized()) reading = false;
        } catch {
          // 原生状态不可得 ⇒ 不能确认"真的在看"，按未阅读处理（宁可多提醒，不能漏提醒）。
          reading = false;
        }
      }
      // 托盘/任务栏提醒（Windows 闪任务栏 / macOS 弹跳 Dock）与系统通知是两条独立通道：
      // 通知权限被拒或提交失败时，只要这批里还有「用户没在阅读」的会话，仍应触发提醒
      // （单路失败不阻塞另一路）；正在阅读该会话时两路都不触发。去抖合并只发一次；
      // 同一批多个会话在循环后统一触发一次（逐条调用是同一次视觉事件的重复请求）。
      let anyReminded = false;
      for (const { count, last } of sendable) {
        // 窗口期间用户已切到该会话且**可见**前台 → 该会话跳过通知
        if (reading && app.chatPageActive && activeConv.value === last.conv_id) continue;
        // 权限被拒/通知被系统拦截：只跳过实际通知提交，托盘/任务栏提醒仍按同一批触发
        // （两路提醒各自失败不得互相阻塞；正在阅读时上面已 continue，两路都不触发）。
        anyReminded = true;
        if (!granted) continue;
        // 群消息标题 = 「群名 · 发送者昵称」（审计 2026-11-03 第 2 项；唯一口径在 utils/notifyTitle）。
        const title = notifyTitle(
          last.conv_id,
          nicknameOf(last.sender_id),
          last.conv_id.startsWith("group:")
            ? (groups.value.find((g) => g.id === last.conv_id.slice("group:".length))?.name ?? null)
            : null,
        );
        const body = notifyBody(count, last);
        const convId = last.conv_id;
        // 任务通知点击要落到**任务**（`todo_update` 是静默消息，按 msg_id 定位必然找不到）。
        const taskItem =
          last.kind === "todo" || last.kind === "todo_update" ? parseTodo(last) : null;
        const taskReply = last.kind === "todo_reply" ? parseTodoReply(last) : null;
        const todoId = taskItem?.todoId ?? taskReply?.todoId;
        if (app.isMobile) {
          // 移动端：plugin 通知（Android 有 actionPerformed 点击事件桥）。
          // 注意 `sendNotification` 是 fire-and-forget（返回 void，不是 Promise）⇒ 这里
          // 没有可 catch 的失败信号，清单 4.2 说的"无 catch 丢批"其实不成立；真正会 reject
          // 的是上面那次权限查询，它的 catch 在本函数末尾。
          const id = notifSeq++;
          notifMap.set(id, convId);
          trimOldest(notifMap, NOTIF_MAP_MAX);
          void sendNotification({
            id,
            title,
            body,
            autoCancel: true,
            // 「标记已读」动作按钮：见 init 里 registerActionTypes；桌面端 Web Notification 不支持按钮
            // 任务事件/提醒不走聊天动作：否则点任务通知上的「标记已读」会把整群未读清空
            //（用户还没看到那些消息，也没处理任务）。
            ...(todoId ? {} : { actionTypeId: "chat" }),
            extra: {
              type: "chat",
              conv_id: convId,
              // 用批次最后一条作为定位目标：最后一条是任务事件时 todo_id 会接管；
              // 否则它是一条真正可见的消息（first 可能是静默任务事件，按它定位必失败）。
              msg_id: last.msg_id ?? String(last.id),
              ...(todoId ? { todo_id: todoId } : {}),
            },
          });
        } else {
          // 桌面端：统一走 notify_desktop 命令（Rust → notify-rust）。
          //
          // 为什么不再用 WebView 原生 Notification：Tauri 的 notification 插件会把
          // window.Notification 换成“转发到 plugin:notification|notify”的实现，所以
          // 这里的 onclick 永远不会触发（点击无法定位会话）；而且那条链路把真正的
          // toast 错误 spawn 掉丢了 —— Windows 上“收不到通知”完全没有线索。
          // 现在由后端发送：失败会返回并记日志，设置页还能“发送测试通知”自检。
          // `convId` 是**点击定位**的依据：点击发生在后端，前端补不了这个信息。
          try {
            void api.notifyDesktop(title, body, convId, {
              msgId: last.msg_id ?? String(last.id),
              ...(todoId ? { todoId } : {}),
            }).catch(() => {
              /* 通知失败不影响聊天本身；后端已记日志 */
            });
          } catch {
            /* 通知调用同步抛错也不能挡住本批其他会话与下面的托盘/任务栏提醒 */
          }
        }
      }
      if (anyReminded && !app.isMobile) {
        // 紧急程度按**这批真正发出去的通知**判（`entries` 就是去抖合并后的那批，
        // 每个会话取其最后一条），不是按整个未读列表 —— 否则一条三天前的紧急任务
        // 会让每次新消息都弹跳 Dock。
        const urgent = sendable.some((entry) => entry.urgent);
        requestAttentionOnce(urgent);
      }
    }).catch((e) => {
      // ⚠️ 本批修的正是这里：`flushNotifications` **先 `clear()` 再 await 权限**，
      // 而这条链原先没有 catch ⇒ `isPermissionGranted()` / `requestPermission()` 任一 IPC
      // reject，这批通知就彻底消失（用户少收一条，毫无线索，还附赠一条 unhandled rejection）。
      // 放回队列是安全的：失败点在**任何一条通知发出之前**，不会重复提醒。
      console.warn("[notify] 权限查询失败，这批通知退回队列", e);
      mergeNoticesInto(notifyQueue, entries);
      // 回队后必须自己再排一次：只等“下一条消息到来”时顺带 flush，会让这批通知
      // 在安静会话里一直躺着（2026-12-15 流程审计）。
      if (notifyTimer === null && notifyQueue.size > 0) {
        notifyTimer = window.setTimeout(() => {
          notifyTimer = null;
          flushNotifications();
        }, 3000);
      }
    });
  }

  /**
   * 提请注意（Windows 闪任务栏 / macOS 弹跳 Dock）的**唯一字面调用点** ——
   * 守卫钉"只此一处"：打断必须与"通知确实已发出"同进同出。普通消息批在
   * `flushNotifications`（去抖合并后）调；强提醒在 `handleIncomingRemind`
   * （通知命令返回 sent=true 后）调。两处都不许直接写 api.requestAttention。
   */
  /**
   * 托盘图标被点 ⇒ 跳到**第一条未读**的会话（用户 2026-11-16）。
   *
   * 为什么要有：任务栏图标多的时候，用户是**看着闪的那个**点进去的 ⇒
   * 期望是「直接看到那条新消息」，而不是「窗口开了，还要自己找哪条没读」。
   */
  function openFirstUnreadConversation() {
    const first = conversations.value.find((c) => (c.unread ?? 0) > 0);
    if (!first) return;
    void openConversation(first.id);
    activeConv.value = first.id;
  }

  /** 订阅托盘事件（由 store 的初始化调用一次）。 */
  function subscribeTrayEvents(): Promise<() => void> {
    if (!isMainWindow()) return Promise.resolve(() => {});
    return api.onTrayOpenUnread(() => openFirstUnreadConversation());
  }

  /**
   * 订阅**后台轮询取到了机器人消息** ⇒ 发一条系统通知（**只给摘要，不放正文**）。
   *
   * 为什么不放正文（计划 §1.4）：机器人正文是**外部系统送来的不可信内容**
   * （已按 Markdown 渲染 + 消毒，但通知气泡里的预览无法保证渲染口径）⇒
   * 系统通知只说「收到 N 条机器人通知」，正文一律去收件箱里看。
   *
   * 为什么点击跳「设置 › 关于」而不是某个会话：机器人消息落在**收件箱**，
   * 没有会话 id ⇒ 没有可路由的会话，必须显式说清去处。
   */
  function subscribeBotEvents(): Promise<() => void> {
    if (!isMainWindow()) return Promise.resolve(() => {});
    return api.onBotInboxUpdated((botId, count, doNotDisturb) => {
      if (!app.notifyEnabled || count <= 0) return;
      // Rust 在投递统计的同一把 DB 锁里读出权威 DND；已知 false 直接发，零列表 IPC。
      if (doNotDisturb === true) return;
      if (doNotDisturb === false) {
        void emitBotSystemNotice(count);
        return;
      }
      // 只有旧后端缺字段时才保留 botList 兜底；列表不含密钥。
      void api.botList().then((bots) => {
        const self = bots.find((b) => b.botId === botId);
        if (self?.doNotDisturb) return;
        void emitBotSystemNotice(count);
      }).catch(() => {
        // 查不到 bot（刚被删）⇒ 仍发摘要（消息确实到了，不该静默）。
        void emitBotSystemNotice(count);
      });
    });
  }

  function emitBotSystemNotice(count: number) {
      void app.ensureNotifyPermission().then((granted) => {
        if (!granted) return;
        void sendNotification({
          id: notifSeq++,
          title: t("bot.notifyTitle"),
          body: t("bot.notifyBody", { n: count }),
          autoCancel: true,
          extra: { type: "bot" },
        });
      });
  }

  function requestAttentionOnce(urgent: boolean) {
    if (app.isMobile) return; // 移动端没有任务栏/Dock 可闪（命令本身也是空实现）
    try {
      void api.requestAttention(urgent).catch(() => {
        /* 个别 Linux 桌面环境不支持闪烁，忽略即可（通知本身已经发出） */
      });
    } catch {
      /* 托盘/任务栏提醒失败不得反向影响已经发出的系统通知 */
    }
  }

  // ---------------- 未读外显（托盘红点 / 任务栏角标 / Dock 数字） ----------------
  // 为什么不跟通知一起做：通知回答"刚来了一条新消息"，角标回答"还有多少条没读"。
  // 标记已读、切会话、删会话都会改未读数，却不该弹任何通知 —— 所以这条链路跟着
  // `totalUnread` 走，而不跟着消息走。
  //
  // 去抖 300ms：消息洪水、或"一键已读"会让 totalUnread 连续跳好几次，而 Windows 上换
  // 托盘图标是**肉眼可见的一下**（图标被重建）；只推最后一次就够了。
  const BADGE_DEBOUNCE_MS = 300;
  let badgeTimer: number | null = null;
  let lastBadgeCount = -1;

  function pushUnreadBadge() {
    if (app.isMobile) return; // 移动端没有托盘可改（命令本身也是空实现，省一次 IPC）
    const n = totalUnread.value;
    if (n === lastBadgeCount) return; // 值没变就不去动系统图标
    lastBadgeCount = n;
    void api.setUnreadBadge(n).catch(() => {
      /* 角标失败不影响聊天（个别 Linux 桌面环境不支持） */
    });
  }

  watch(totalUnread, () => {
    if (badgeTimer !== null) window.clearTimeout(badgeTimer);
    badgeTimer = window.setTimeout(() => {
      badgeTimer = null;
      pushUnreadBadge();
    }, BADGE_DEBOUNCE_MS);
  });

  /**
   * 通知正文：按「显示消息内容」隐私开关决定是否带正文。
   * 关掉时只提示"收到新消息"（锁屏 / 通知中心不泄内容），标题仍保留发送者昵称。
   * 拼装逻辑在 utils/notifications.ts（纯函数、有单测），这里只喂入实时数据。
   */
  function notifyBody(count: number, last: MessageRecord): string {
    let preview = previewText(last);
    const terminal = todoTerminalForCreator(last, myDeviceId.value);
    const eventItem = last.kind === "todo_update" ? parseTodo(last) : null;
    if (eventItem?.event) {
      // 责任事件：正文直接说“谁把这条任务怎么样了”，而不是笼统的「[任务] 标题」。
      preview = todoEventText(eventItem, t);
    } else if (terminal !== null) {
      // 我创建的任务进入终态：通知里明确说「已完成 / 标记为做不了」，而不是笼统的「[任务] 标题」。
      preview = terminal.status === "impossible"
        ? (terminal.title
          ? t("todo.impossibleNotice", { title: terminal.title })
          : t("todo.impossibleNoticeNoTitle"))
        : (terminal.title
          ? t("todo.completedNotice", { title: terminal.title })
          : t("todo.completedNoticeNoTitle"));
    } else if ((last.kind === "todo" || last.kind === "todo_update") && todoMentionsMe(last, myDeviceId.value)) {
      // 任务 @ 我：预览前缀「@你」，让锁屏/通知中心一眼看出是点名我
      // （与「有人@我」徽标同口径：被指派人 = 被 @）。
      preview = `${t("todo.mentionYou")} ${preview}`;
    } else if (messageDirectlyMentionsMe(last, { id: myDeviceId.value, name: app.device?.nickname ?? "" })) {
      preview = `${t("notify.mentionsYou")} ${preview}`;
    }
    return notificationBody(
      {
        showContent: app.notifyShowContent,
        count,
        sender: nicknameOf(last.sender_id),
        preview,
      },
      t,
    );
  }

  /** 已提示过的「任务完成」msg_id：同一事件经多条投递路径反复 emit 时不重复提示创建人。 */
  const notifiedTodoDone = new Set<string>();
  const NOTIFIED_TODO_DONE_MAX = 500;

  /** 已提示过的「任务回复」msg_id：同一事件经多条投递路径反复 emit 时不重复提示关联人。 */
  const notifiedTodoReply = new Set<string>();
  const NOTIFIED_TODO_REPLY_MAX = 500;
  /** 已提示过的「任务责任事件」msg_id（ADR-0026 S4）：同一 update 多路径到达只弹一次。 */
  const notifiedTodoEvent = new Set<string>();
  const NOTIFIED_TODO_EVENT_MAX = 500;

  function maybeNotify(rec: MessageRecord) {
    // 只有主窗口负责全局系统通知；辅助窗口（设置窗重绑事件等）也会建 store/订阅，
    // 不拦住会让每条消息/任务事件重复弹一遍系统通知。
    if (!isMainWindow()) return;
    const myId = app.device?.device_id;
    if (!myId || rec.sender_id === myId) return;
    // 群任务**建卡**只打扰相关人（创建人 + 被指派人，用户 2026-11-02 拍板）。
    // 判据本体在 `utils/todos::todoCardConcernsMe`（纯函数，边界由 todos.test.ts 逐条钉）；
    // 这里只拦通知，**不动**未读与时间线 —— 卡片照旧进列表、照旧计未读，
    // 别人建的、没派给我的活不该弹一条系统通知把我从别的事里拽出来。
    if (!todoCardConcernsMe(rec, myId)) return;
    // 离线补发/重连会一次 emit 一批旧任务事件：只更新列表/待办，不按原通知逐条轰炸。
    // 强提醒不在此列（`maybeNotify` 不处理 remind，它们走专用通道）。放在相关人闸门之后，
    // 诊断计数才只统计“本来会打扰我”的陈旧事件。
    if (
      (rec.kind === "todo" || rec.kind === "todo_update" || rec.kind === "todo_reply") &&
      isStaleTodoEvent({
        recvTs: rec.ts,
        originTs: rec.origin_ts,
        localNow: Date.now(),
        delivery: rec.delivery,
        maxAgeMs: TODO_NOTIFY_MAX_AGE_MS,
      })
    ) {
      bumpTaskDiag("eventsStaleSkipped");
      return;
    }

    // 任务详情回复只打扰**任务关联人**（创建人 + 被指派人，用户 2026-11-13）。
    // todo_reply 是 Silent（不计未读、不进时间线），但"我派/我建的任务有人回复"是该知道的变化，
    // 与 todo_update 终态给创建人那条例外同族。**fail-closed**（用户 2026-11-14 拍板，bug #7）：
    // 任务行未加载/迟到 ⇒ 查不到定义 ⇒ 抑制，宁可不发也不误发全群；判据本体在 utils/todos::todoReplyConcernsMe。
    if (
      !todoReplyConcernsMe(rec, myId, (id) =>
        foldTodos(groupTodoRows.value[rec.conv_id] ?? []).find((x) => x.todoId === id),
      )
    )
      return;

    // 任务责任事件（ADR-0026 S4）：接手/改派/延期/阻塞/决策/提交验收/通过/退回/完成/
    // 关闭/重新打开。收件人由事件 + 新定义 + 前值确定性算出（`utils/todoNotify`）；
    // 旧客户端不带 `event` 的更新仍走下面“终态给创建人”的旧兜底。
    if (rec.kind === "todo_update") {
      const item = parseTodo(rec);
      // 只有**新动作**才通知：普通编辑沿用的 event 没有 actionId（后端会清掉），
      // 否则改一次标题就会把上一条“等你验收/待决策”重放给相关人。
      if (item && isNewTodoActionEvent(item) && todoEventConcernsMe(rec, myId)) {
        // 去重键 = 动作标识（普通编辑沿用旧事件时不重复弹；旧事件无 id 时用稳定快照键）。
        const dedupeKey = todoEventActionKey(item) || rec.msg_id;
        if (notifiedTodoEvent.has(dedupeKey)) {
          bumpTaskDiag("eventsDeduped");
          return;
        }
        notifiedTodoEvent.add(dedupeKey);
        trimOldest(notifiedTodoEvent, NOTIFIED_TODO_EVENT_MAX);
        const text = todoEventText(item, t);
        void toastOrQueue(rec, text);
        bumpTaskDiag("eventsNotified");
        return;
      }
    }

    // 任务进入终态（完成 / 做不了）→ 给**创建人**提示。`todo_update` 本是静默事件
    //（不打扰全群），但"我派的活有了结论"对创建人是个该知道的变化，单独放行；
    // 其余静默事件照旧不弹。按 msg_id 去重：同一事件经多条投递路径反复 emit 时不重复提示。
    const terminal = todoTerminalForCreator(rec, myId);
    const terminalItem = rec.kind === "todo_update" ? parseTodo(rec) : null;
    // 去重键优先用「任务 + 完成时间」：老端完成/关闭不带事件，之后任何普通编辑都带同一
    // done_at；按 msg_id 去重会让每次编辑都再提示一次「已完成」。
    const terminalKey = terminalItem
      ? `${terminalItem.todoId}:${terminalItem.doneAt ?? rec.msg_id}`
      : rec.msg_id;
    if (terminal !== null && !notifiedTodoDone.has(terminalKey)) {
      notifiedTodoDone.add(terminalKey);
      trimOldest(notifiedTodoDone, NOTIFIED_TODO_DONE_MAX);
      const terminalText = terminal.status === "impossible"
        ? (terminal.title
          ? t("todo.impossibleNotice", { title: terminal.title })
          : t("todo.impossibleNoticeNoTitle"))
        : (terminal.title
          ? t("todo.completedNotice", { title: terminal.title })
          : t("todo.completedNoticeNoTitle"));
      // 正看着该会话（且原生窗口确实可见聚焦）：系统通知会被抑制，改用应用内 toast。
      void toastOrQueue(rec, terminalText);
      return;
    }

    // 任务详情回复 → 给任务关联人提示（上面 todoReplyConcernsMe 已过滤掉不相关的）。
    // todo_reply 是静默事件（不计未读、不进时间线），与「终态给创建人」那条例外同族：
    // 单独放行通知，按 msg_id 去重；正看着该会话时用 toast，否则进系统通知队列。
    if (rec.kind === "todo_reply" && !isTodoReplyDeleteEvent(rec) && !notifiedTodoReply.has(rec.msg_id)) {
      notifiedTodoReply.add(rec.msg_id);
      trimOldest(notifiedTodoReply, NOTIFIED_TODO_REPLY_MAX);
      void toastOrQueue(rec, previewText(rec));
      return;
    }

    // 「不打扰」一族（表情回应/撤回 = 静默事件，`system` = 经广播来的成员变更与下载请求）
    // 一律不弹通知：它们不是"内容"。判据与后端 `is_non_notifying_kind` 同一份
    // （`utils/messageKinds::countsTowardUnread`），与未读记账那处（`utils/messages.ts`）也同一份。
    // 系统消息漏这一条的真实后果："X 加入了群聊"给群里每个人推一条系统通知，
    // 而后端明写它不打扰（`protocol.rs::is_non_notifying_kind` 就是这个理由）。
    if (!app.notifyEnabled) return;
    if (!countsTowardUnread(rec.kind)) return;
    // 应用在前台且正查看该会话 → 不通知（不进队列）。
    // 必须同时判 !document.hidden：窗口被隐藏/最小化到托盘时，WebView 的
    // document.hasFocus() 仍可能是 true，只看它会漏掉真正该提醒的消息。
    if (app.isMobile && app.chatPageActive && !document.hidden && document.hasFocus() && activeConv.value === rec.conv_id) return;
    queueNotification(rec);
  }

  // ---------------- 强提醒：接收处理（与普通消息通知分开） ----------------
  // 已在本机处理过的 remind msg_id：多投递路径 / 重复帧只生效一次（不再回执、不再响）。
  const remindedIds = new Set<string>();
  const REMINDED_IDS_MAX = 512;
  /** 独立抖动的去重集合（与强提醒分开：抖动不产生任何回执/折叠状态）。 */
  const nudgedIds = new Set<string>();
  /**
   * 会话内临时抖动提示（不落库、不导出、不进虚拟列表）：
   * `from` = 发起方 device_id；发送方自己也会收到一条「已向对方发送」。
   */
  const nudgeNotice = ref<{ convId: string; from: string; at: number } | null>(null);
  let nudgeNoticeTimer: number | null = null;
  function showNudgeNotice(convId: string, from: string) {
    nudgeNotice.value = { convId, from, at: Date.now() };
    if (nudgeNoticeTimer !== null) window.clearTimeout(nudgeNoticeTimer);
    nudgeNoticeTimer = window.setTimeout(() => {
      nudgeNotice.value = null;
      nudgeNoticeTimer = null;
    }, 5000);
  }

  /**
   * Android 强提醒通知通道：High 重要级 = 横幅弹出 + 锁屏可见，声音/振动跟随通道设置。
   * 插件约定「通道不存在时带 channelId 的通知不会发出」⇒ init 必须先建；
   * 声音/振动开关变化时 remove+create 重建（Android 不允许直接改已建通道的声/振）。
   * 用户在系统设置里对通道的手动修改不被覆盖（只有我们自己的开关变化才重建）。
   */
  const REMIND_CHANNEL_ID = "gosslan_remind";
  let remindChannelReady = false;
  async function ensureRemindChannel(recreate: boolean) {
    if (!app.isMobile) return;
    try {
      if (recreate) await removeChannel(REMIND_CHANNEL_ID).catch(() => {});
      await createChannel({
        id: REMIND_CHANNEL_ID,
        name: t("msg.remind"),
        description: t("remind.channelDesc"),
        importance: Importance.High,
        visibility: Visibility.Public,
        lights: true,
        vibration: app.remindVibrate,
        // 声音不传：tauri-plugin-notification 2.x 只支持「自定义 raw 资源」，
        // 不支持 setSound(null) 静音 —— 空串等于跳过 setSound，通道仍是系统默认声。
        // Android 的通道声音只能由用户在系统通道设置里关（文案已如实说明）。
      });
      remindChannelReady = true;
    } catch {
      // 建不上就不带 channelId 发（走系统默认通道），不能让通知整条丢掉。
      remindChannelReady = false;
    }
  }

  // ---------------- 强提醒的窗口抖动（收到时的视觉表达） ----------------
  /**
   * 抖动信号（自增计数）：触发聊天窗口抖动动画的**唯一入口**。
   * 用计数而非布尔 —— 连续收到强提醒时只有值变化才能让 `watch` 每次都重放动画。
   */
  const shakeSignal = ref(0);
  /** 抖动节流（ms）：防连发强提醒把窗口抖个不停。 */
  const SHAKE_ANIM_MIN_INTERVAL_MS = 1200;
  let lastShakeAt = 0;
  /**
   * 抢占这一次抖动额度。**移动端的 CSS 抖与桌面搬 OS 窗口的抖共用同一份预算** ——
   * 所以判据只有一处（`shouldRunThrottled`，间隔规则与边界都在那个家里），
   * 两条分支各写一遍时间差比较是这一族的旧写法：常量虽然同源，比较方向与
   * 「什么时候把 last 推到 now」却各自定义，改一处就悄悄分成两种预算。
   */
  function claimShakeSlot(): boolean {
    const now = Date.now();
    if (!shouldRunThrottled(now, lastShakeAt, SHAKE_ANIM_MIN_INTERVAL_MS)) return false;
    lastShakeAt = now;
    return true;
  }
  function triggerRemindShake() {
    if (!claimShakeSlot()) return;
    shakeSignal.value += 1;
  }

  /**
   * 收到点名的强提醒（含工具栏「抖动」按钮）时：**把窗口直接拉到前台 + 切到该会话，再抖动**。
   *
   * 用户 2026-10-12：抖动可以不提醒，但窗口要直接给他打开 —— 所以先把窗口/会话带出来再抖，
   * 而不是只在"此刻正看着"时才抖（那样在两个窗口间点一下发送就必然不抖）。
   * 抽成独立函数还有一个原因：`handleIncomingRemind` 的体被 `remindFlow` 守卫按固定长度切片，
   * 调用点只留一行才不会把后面那段通知逻辑挤出切片（切片是守卫判"回执先于通知"的锚）。
   */
  function raiseAndShakeOnRemind(convId: string) {
    void api.focusWindow();
    if (activeConv.value !== convId) void openConversation(convId);
    // 抖动 = **整个 OS 窗口**抖动（Rust 移动窗口，仿 QQ）；移动端没有可移动的独立窗口
    // ⇒ 退回聊天区 CSS 动画（`shakeSignal` → ChatWindow 的 `gosslan-shake`）。
    if (app.isMobile) {
      triggerRemindShake();
      return;
    }
    // 桌面抖的是**整扇 OS 窗口**（Rust 连发 7 次 `set_position`，实测约 315ms），CSS 那条
    // 全局降级管不着它 —— 动效族里只有这一个出口是"JS 不调，系统开关就没人接"。
    // 系统开了「减弱动态效果」时不再搬窗口；提醒本身没丢：上面两行已经把窗口拉到前台、
    // 会话切过去，声音/通知/Dock·任务栏仍在原来的分支上。
    if (prefersReducedMotion()) return;
    if (!claimShakeSlot()) return;
    void api.shakeWindow().catch(() => {});
  }

  /**
   * 接收一条 kind=remind：
   * 1. 判「是不是发给我」：群聊看 actors 名单（受众是名单层语义），私聊恒为对端→我；
   * 2. 按 remind msg_id 去重（R8：同帧重复到达不能反复响 / 反复回执）；
   * 3. 立刻回 stage=alerted 自动回执 —— 只在「帧已确认归属本机」时发，
   *    不挂在本地通知 API 成功上（R1：通知调用成功 ≠ 对方收到 ≠ 用户确认）；
   * 4. 振动（支持的平台）+ 高优先级通知：绕过 1.5s 去抖合并（R2），
   *    但仍尊重总开关 / 权限 / 「前台正查看该会话」的抑制；
   * 5. 声音由后端的系统通知通道处理（系统静音 / 勿扰时由系统决定）。
   */
  /**
   * 接收独立窗口抖动：**不 ack、不建强提醒、不弹普通通知**。
   * 只做「按总开关聚焦/抖窗 + 一条会话内灰字」，60 秒以上的迟到帧直接丢。
   */
  function handleIncomingNudge(rec: MessageRecord) {
    if (!isMainWindow()) return;
    const myId = app.device?.device_id;
    if (!myId || rec.sender_id === myId) return;
    if (isStaleNudge(rec.ts)) return;
    if (nudgedIds.has(rec.msg_id)) return;
    nudgedIds.add(rec.msg_id);
    trimOldest(nudgedIds, REMINDED_IDS_MAX); // Set 迭代保序 ⇒ FIFO
    if (app.notifyEnabled) raiseAndShakeOnRemind(rec.conv_id);
    showNudgeNotice(rec.conv_id, rec.sender_id);
  }

  async function handleIncomingRemind(rec: MessageRecord) {
    if (!isMainWindow()) return;
    const myId = app.device?.device_id;
    if (!myId || rec.sender_id === myId) return;
    const payload = parseRemind(rec);
    if (!payload) return;
    if (rec.conv_id.startsWith("group:")) {
      if (!payload.actors.includes(myId)) return;
      // actors 是发起时刻拍的名单；帧到达时本机可能已被移出群（密钥轮换后本解不开
      // 新帧，但轮换前加密的帧仍可能送达）⇒ 以**当前**成员表再校验一次（风险 R6）。
      const gid = rec.conv_id.slice(6);
      const stillMember = groups.value.some(
        (g) => g.id === gid && g.members.includes(myId),
      );
      if (!stillMember) return;
    }
    if (remindedIds.has(rec.msg_id)) return;
    remindedIds.add(rec.msg_id);
    trimOldest(remindedIds, REMINDED_IDS_MAX); // Set 迭代保序 ⇒ FIFO

    // S3 自动回执：此刻帧已通过签名/解密/归属校验（后端落库前已做），与本地通知是否弹出无关。
    void send(rec.conv_id, buildRemindAckPayload(rec.msg_id, "alerted"), "remind_ack").catch(
      () => {
        /* 回执发送失败不影响提醒本身；重连后 outbox 会补发同类帧 */
      },
    );

    // 收到点名的强提醒（含「抖动」按钮）：把窗口拉到前台 + 切到该会话，再抖动窗口。
    let viewing =
      !document.hidden && document.hasFocus() && activeConv.value === rec.conv_id;
    if (app.notifyEnabled) raiseAndShakeOnRemind(rec.conv_id);
    // 桌面端必须再确认原生窗口可见且聚焦：托盘/隐藏后 DOM 焦点可能残留，误判会吞掉通知。
    if (app.notifyEnabled && viewing && !app.isMobile) {
      viewing = await isViewingConversation(rec.conv_id);
    }
    // 总开关关着：不响不振不弹（声音/振动是通知的子集，用户预期一致）。
    // `payload.shake`：工具栏「抖动」发起的帧**只抖不弹**系统通知
    //（用户 2026-10-15「抖动就可以了，不要接强提醒的弹窗通知」）—— 抖动本身已在上一行完成。
    if (!app.notifyEnabled || viewing || payload.shake) return;

    const title = `${t("remind.notifyTitle")} · ${nicknameOf(rec.sender_id)}`;
    const body = app.notifyShowContent
      ? t("remind.notifyBody")
      : t("remind.notifyBodyHidden");

    if (app.isMobile) {
      // Android 13+ 的 POST_NOTIFICATIONS 是运行时权限：被拒就不弹
      //（S3 回执不依赖权限，已在上面发出）。首次收到强提醒时这也是一次合理的申请时机。
      // 振动由通知**通道**承载（按 remindVibrate 建的 High 通道），不再额外调
      // navigator.vibrate —— 两者叠加会震两遍；通道没建成时退回系统默认通道。
      void app.ensureNotifyPermission().then((granted) => {
        if (!granted) return;
        const id = notifSeq++;
        notifMap.set(id, rec.conv_id);
        trimOldest(notifMap, NOTIF_MAP_MAX);
        void sendNotification({
          id,
          title,
          body,
          autoCancel: true,
          actionTypeId: "chat",
          // 通道就绪才挂 channelId（插件约定通道不存在时通知不发出）：
          // 高重要级通道给强提醒横幅 + 系统声/振动；没建上就退回系统默认通道。
          ...(remindChannelReady ? { channelId: REMIND_CHANNEL_ID } : {}),
          extra: { type: "chat", conv_id: rec.conv_id, msg_id: payload.target },
        });
      });
    } else {
      // 桌面：系统通知声音由后端按 remindSound 加；振动无可用 API
      //（WKWebView / WebView2 的 navigator.vibrate 恒为 undefined）；
      // 打断感由 requestAttention（Dock 弹跳 / 任务栏闪烁）承担。
      void api
        .notifyDesktop(title, body, rec.conv_id, {
          msgId: payload.target,
          sound: app.remindSound,
          actionLabel: t("notification.view"),
        })
        .then((sent) => {
          // 强提醒恒按紧急处理（Windows 闪任务栏 / macOS 弹跳 Dock）。
          // ⚠️ 这一路径不经过通知中心、不受勿扰开关影响 —— 设置页需如实说明。
          if (sent) requestAttentionOnce(true);
        })
        .catch(() => {
          /* 后端已记日志 */
        });
    }
  }

  async function handleNotificationClick(convId: string, msgId?: string, todoId?: string) {
    if (app.isMobile) app.setMobileView("chat");
    // 先切会话，并把**导航意图立刻**发出去 —— 不等消息加载完。
    //
    // `openConversation` 第一行就同步写下 `activeConv`，而消息加载要等几百毫秒；
    // 那段「会话已切、URL 还停在旧会话」的窗口里，任何一次数据刷新都会让布局那条
    // 「路由 → 会话」的 watcher 按**旧 URL** 把会话拉回去 ⇒ 列表里的选中项
    // 先跳到通知那条、又跳回原来那条、再跳回来（用户 2026-12-02 实测
    // 「点通知进应用，聊天窗口列表选中的复跳一下」）。先把 URL 跟上，就没有那个窗口。
    const opening = openConversation(convId);
    // 通知点击必须**显式导航**（用户 2026-12-01：Windows 上先跳到对方窗口、一秒后又跳回
    // 原来的群）。只改 activeConv 不够：URL 仍停在旧会话，而上层那条 `activeConv → 路由`
    // 的 watcher 有"已在别的会话 URL 上就不切"的深链保护 ⇒ 之后任何一次数据刷新都会让
    // `路由 → 会话` 的 watcher 按旧 URL 把会话拉回去。这里把意图交给布局层去 push。
    emitOpenConversation(convId, msgId ?? "");
    // 窗口浮出排在最后：浮出瞬间界面已经是目标会话，不会看到「先旧后新」的一跳。
    // （原先 `focusWindow` 排在最前：窗口先浮出显示旧会话，切会话发生在可见期间。）
    try {
      await api.focusWindow();
    } catch {
      // 聚焦失败不应阻止打开会话；窗口不可见时定位仍会照常执行。
    }
    await opening;
    // 任务通知：`todo_update` 是静默消息，按 msgId 定位必然找不到；改落到任务本身。
    if (todoId && convId.startsWith("group:")) {
      const groupId = convId.slice("group:".length);
      if (app.isMobile) {
        // 移动端没有独立任务窗口：打开会话后让 ChatWindow 打开应用内任务面板并落到详情。
        emitOpenTask({ convId, todoId });
        return;
      }
      void api.requestGroupTodoFocus(groupId, todoId, "detail").catch(() => {});
      try {
        await launchAuxWindow("tasks", () =>
          api.openGroupTodosWindow(groupId, todoId, "detail"),
        );
      } catch {
        app.toast(t("todo.myTasks.openFail"), "error");
      }
      return;
    }
    // 强提醒：打开会话后继续翻页定位到**被提醒的原消息**；失败提示而不是静默。
    if (msgId) {
      const r = await locateInLoaded(convId, msgId);
      if (r === "not-found" || r === "error") {
        app.toast(t("remind.locateFail"), "info");
      }
    }
  }

  /**
   * 通知点击的**统一路由**：桌面端（后端 `notification-clicked` 事件）与移动端
   * （插件的 `actionPerformed`）共用一份 —— 两条路径的载荷同形（`type` / `conv_id` /
   * `msg_id`），各写一份就一定会漂移（"桌面点得动、手机点不动"这类只在某一个平台现形的缺陷）。
   */
  function routeNotificationClick(
    type: string | undefined,
    convId: string | undefined,
    msgId?: string,
    todoId?: string,
  ) {
    if (type === "bot") {
      // 机器人消息在收件箱里（没有会话）⇒ 点通知直接去设置里的「通知机器人」。
      void api.focusWindow().then(() => {
        emitAction(NAVIGATE_TO_BOTS);
      });
      return;
    }
    if (type === "friend_request") {
      // 唤起窗口后再切视图：窗口还在托盘里时切，用户会在浮出瞬间看到一次跳变。
      void api.focusWindow().then(() => {
        emitAction(NAVIGATE_TO_CONTACTS);
      });
      return;
    }
    if (convId) void handleNotificationClick(convId, msgId, todoId);
  }

  // ---------------- 截止提醒（ADR-0026 S5） ----------------
  /**
   * 提醒去重状态落本机（`todoId -> 本机日期`）。
   *
   * 为什么是 localStorage 而不是设置表：提醒是**本机行为**（通知也在本机弹），
   * 跨设备共享一份“已提醒”会让另一台设备再也不提醒；与通知的跨设备口径一致。
   */
  const TODO_REMINDER_KEY = "gosslan.todoReminders.v1";
  function readTodoReminderState(): TodoReminderState {
    const raw = storageGet(TODO_REMINDER_KEY);
    if (!raw) return {};
    try {
      const parsed = JSON.parse(raw) as unknown;
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
      const out: TodoReminderState = {};
      for (const [id, date] of Object.entries(parsed as Record<string, unknown>)) {
        if (typeof id === "string" && typeof date === "string" && /^\d{4}-\d{2}-\d{2}$/.test(date)) {
          out[id] = date;
        }
      }
      return out;
    } catch {
      return {};
    }
  }

  /**
   * 启停截止提醒调度。返回的清理函数必须挂到 `init` 的 scope 上（HMR/重连会重入）。
   *
   * 触发时机：启动一次（补偿应用没开着的那个 09:00）+ 每 60 秒一次 + 回到前台一次。
   * 边界（已与产品确认）：应用进程存活期间才提醒；进程被杀后只能靠下次启动补偿，
   * 不写 Android WorkManager/AlarmManager。桌面/移动都按这个边界。
   */
  function startTodoReminders(
    getItems: () => readonly PersonalTodoItem[],
    groupNameOf: (groupId: string) => string,
  ): () => void {
    // 全局提醒只由主窗口负责（辅助窗口各自也创建 store，不限制会每窗各弹一遍）。
    if (!isMainWindow()) return () => {};
    let timer: number | null = null;
    let kick: number | null = null;
    let checkInFlight = false;
    const check = () => {
      // 权限弹窗可能挂起、多处触发（启动/5s/60s/前台）：同一时刻只允许一轮，
      // 否则两轮读到同一份未落盘的 lastFired 会重复弹同一提醒。
      if (checkInFlight) return;
      if (!app.notifyEnabled || !app.todoReminderEnabled || !app.taskRedesignEnabled) return;
      const myId = myDeviceId.value;
      if (!myId) return;
      const items = getItems();
      if (!items.length) return;
      const stored = readTodoReminderState();
      // 只有所有群的任务行都已经读到过才允许清理旧去重记录：部分加载时
      // 不能把尚未加载群的任务当成“已不存在”删掉，否则当天会重复提醒。
      const allGroupRowsLoaded = conversations.value.every(
        (c) => c.kind !== "group" || groupTodoRows.value[c.id] !== undefined,
      );
      const state = allGroupRowsLoaded ? pruneTodoReminderState(stored, items) : { ...stored };
      if (
        allGroupRowsLoaded &&
        Object.keys(state).length !== Object.keys(stored).length
      ) {
        storageSet(TODO_REMINDER_KEY, JSON.stringify(state));
      }
      const due = collectTodoDueReminders(
        items,
        myId,
        state,
        Date.now(),
        new Set(groups.value.map((g) => g.id)),
      );
      if (due.length === 0) return;
      checkInFlight = true;
      void app
        .ensureNotifyPermission()
        .then(async (granted) => {
          if (!granted) return;
          const today = localToday();
          let changed = false;
          // 按群聚合：同群多条到期只弹一条（点击落到组内最该先处理的那条）。
          for (const group of groupTodoDueReminders(due)) {
            const first = group.reminders[0];
            // 群免打扰：跳过但**不记已提醒** —— 用户取消免打扰后当天仍能收到。
            if (!noticePassesGroupDnd(first.convId, app.groupDnd, false, false)) {
              bumpTaskDiag("remindersSkippedDnd");
              continue;
            }
            // 正看着该会话：不弹系统通知（用户已经在群里），也不记已提醒。
            // 必须同时满足「聊天页真的在屏上」——人切到通讯录/我的页时 activeConv 仍是该群，
            // 只看 activeConv 会把提醒静默吞掉一整天。桌面端再确认原生窗口可见且聚焦
            // （关闭到托盘后 WebView 可能残留 DOM 焦点；误判会吞掉当天提醒）。
            let viewingReminder =
              !document.hidden &&
              document.hasFocus() &&
              app.chatVisible &&
              app.chatPageActive &&
              activeConv.value === first.convId;
            if (viewingReminder && !app.isMobile) {
              viewingReminder = await isViewingConversation(first.convId);
            }
            if (viewingReminder) {
              bumpTaskDiag("remindersSkippedViewing");
              continue;
            }
            const title = t("todo.reminder.title");
            const body = todoReminderGroupText(
              group,
              groupNameOf(group.groupId),
              app.notifyShowContent,
              t,
            );
            let sent = false;
            if (app.isMobile) {
              const id = notifSeq++;
              notifMap.set(id, first.convId);
              trimOldest(notifMap, NOTIF_MAP_MAX);
              void sendNotification({
                id,
                title,
                body,
                autoCancel: true,
                // 截止提醒不挂聊天「标记已读」动作（否则会清空整群未读）。
                extra: {
                  type: "chat",
                  conv_id: first.convId,
                  msg_id: "",
                  todo_id: first.todoId,
                },
              });
              // 移动端 sendNotification 是 fire-and-forget（拿不到结果）；按已投递处理。
              sent = true;
            } else {
              try {
                sent = await api.notifyDesktop(title, body, first.convId, {
                  msgId: "",
                  todoId: first.todoId,
                });
              } catch {
                // 通知失败不影响任务本身；后端已记日志。不记已提醒，下一轮可重试。
                sent = false;
              }
            }
            if (!sent) continue;
            // 一条聚合通知代表整组都提醒过了：组内每条都标记今天已提醒，避免拆开再弹。
            for (const r of group.reminders) state[r.todoId] = today;
            bumpTaskDiag("remindersSent");
            if (group.reminders.length > 1) bumpTaskDiag("remindersGrouped");
            changed = true;
          }
          if (changed) storageSet(TODO_REMINDER_KEY, JSON.stringify(state));
        })
        .catch(() => {
          /* 权限查询失败：下一轮再试，不记已提醒 */
        })
        .finally(() => {
          checkInFlight = false;
        });
    };
    check(); // 启动补偿（应用没运行的那次 09:00）
    kick = window.setTimeout(check, 5000); // 等首轮任务行读回来后再补一次
    timer = window.setInterval(check, 60_000);
    const onVisible = () => {
      if (!document.hidden) check();
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      if (timer !== null) window.clearInterval(timer);
      if (kick !== null) window.clearTimeout(kick);
      timer = null;
      kick = null;
      document.removeEventListener("visibilitychange", onVisible);
    };
  }

  /** 通知/角标/抖动提示的挂起定时器：换实例（HMR / 重新 init）时必须整批拆掉。 */
  function cancelNotificationTimers() {
    if (notifyTimer !== null) {
      window.clearTimeout(notifyTimer);
      notifyTimer = null;
    }
    if (badgeTimer !== null) {
      window.clearTimeout(badgeTimer);
      badgeTimer = null;
    }
    if (nudgeNoticeTimer !== null) {
      window.clearTimeout(nudgeNoticeTimer);
      nudgeNoticeTimer = null;
    }
  }

  /** 通知点击/动作按钮命中后取出对应会话（取走即删，上限由 `NOTIF_MAP_MAX` 管）。 */
  function takeNotifConv(id: number): string | undefined {
    const convId = notifMap.get(id);
    notifMap.delete(id);
    return convId;
  }

  /** 清空数据/重置时把通知 id → 会话的映射一并清掉。 */
  function clearNotifMap() {
    notifMap.clear();
  }

  return {
    queueNotification,
    flushNotifications,
    requestAttentionOnce,
    pushUnreadBadge,
    subscribeTrayEvents,
    subscribeBotEvents,
    openFirstUnreadConversation,
    notifyBody,
    maybeNotify,
    showNudgeNotice,
    ensureRemindChannel,
    claimShakeSlot,
    triggerRemindShake,
    raiseAndShakeOnRemind,
    handleIncomingNudge,
    handleIncomingRemind,
    handleNotificationClick,
    routeNotificationClick,
    startTodoReminders,
    taskDiag,
    shakeSignal,
    nudgeNotice,
    notifMap,
    takeNotifConv,
    clearNotifMap,
    cancelNotificationTimers,
  };
}
