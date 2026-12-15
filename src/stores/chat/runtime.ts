/**
 * chat store 拆分后的运行时外壳。
 *
 * 为什么需要这一层：拆分前所有状态与动作都活在 `useChatStore` 的同一个闭包里，
 * 动作互相调用靠"同名局部函数"解析。拆成模块后必须保持**同一份状态、同一份闭包**：
 *   - `ChatState` 是唯一一份状态（仍由 `useChatStore` 创建，模块只读/写同一批 ref）；
 *   - `ChatApi` 是**晚绑定**的动作注册表 —— 模块创建时拿到的是转发函数，
 *     真正调用发生在 init 之后，因此模块之间的循环依赖不会被拆成两份实现。
 *
 * ⚠️ 不要在这里加任何状态或业务逻辑：这里只描述形状。
 */
import type { ComputedRef, Ref } from "vue";
import type { StaleGuard } from "@/utils/staleGuard";
import type { MemberNameCache } from "@/utils/memberNameCache";
import type { OperationRow } from "@/utils/taskCenter";
import type { TodoRowsByConv } from "@/utils/todos";
import type {
  ContentTransfer,
  Conversation,
  Friend,
  FriendKeyRotation,
  Group,
  GroupDeliverySummary,
  GroupHistoryProgress,
  MessageRecord,
  OutgoingFriendRequest,
  PendingMessageOp,
  PendingRequest,
  Peer,
  TransferInfo,
  UpdaterStatus,
} from "@/types";
import type { useAppStore } from "@/stores/useAppStore";

/** store 内**唯一一份**状态与只读派生值。模块通过 `ctx.state` 共享它们。 */
export interface ChatState {
  app: ReturnType<typeof useAppStore>;
  refreshGuard: StaleGuard;
  myDeviceId: ComputedRef<string>;
  nicknameOf: (id: string) => string;
  rememberSeenNames: (list: readonly { device_id: string; nickname?: string | null }[]) => void;
  asReadError: (e: unknown) => string;
  /**
   * 某会话对端的在线状态（J2-2/J2-5）：群/机器人/自聊 → null，单聊查好友表。
   * `false` = 明确离线；true/null 都不触发 UI 提示。
   */
  peerOnlineOf: (convId: string) => boolean | null;
  /** J3-1：这个接收是不是续传（后端 ResumeFrom 事件登记过）。 */
  isTransferResumed: (transferId: string) => boolean;
  /**
   * J2-1：发送后对端明确离线时给一次「已保留，上线自动送达」说明（会话级 60s 节流）。
   * 发送路径统一从 sendToBackend 调它，别在调用点各写一遍。
   */
  notifyOfflineQueue: (convId: string, now?: number) => void;

  peers: Ref<Peer[]>;
  friends: Ref<Friend[]>;
  initialized: Ref<boolean>;
  friendsLoaded: Ref<boolean>;
  friendsError: Ref<string | null>;
  conversationsLoaded: Ref<boolean>;
  groupsLoaded: Ref<boolean>;
  memberNames: Ref<MemberNameCache>;
  rawPendingRequests: Ref<PendingRequest[]>;
  keyRotations: Ref<Record<string, FriendKeyRotation>>;
  pendingRequests: ComputedRef<PendingRequest[]>;
  rawOutgoingRequests: Ref<OutgoingFriendRequest[]>;
  outgoingRequests: ComputedRef<OutgoingFriendRequest[]>;

  conversations: Ref<Conversation[]>;
  groups: Ref<Group[]>;
  transfers: Ref<TransferInfo[]>;
  contentTransfers: Ref<ContentTransfer[]>;
  messageOps: Ref<PendingMessageOp[]>;
  transfersError: Ref<string | null>;
  contentTransfersError: Ref<string | null>;
  messageOpsError: Ref<string | null>;
  groupReadsErrors: Ref<Record<string, string>>;
  /** 群投递台账摘要读失败（convId → 原因）：旧角标是「可能过期」，UI 据此画错误档 + 重试。 */
  groupDeliveryErrors: Ref<Record<string, string>>;
  updaterStatus: Ref<UpdaterStatus | null>;

  messages: Ref<Record<string, MessageRecord[]>>;
  /**
   * msg_id → 显式代码语言。缺省 = 自动识别（旧数据/旧客户端都是这个行为）。
   * 单独放一张表而不是塞进 `MessageRecord`：渲染语言属于 `message_render` 的 LWW 域，
   * 不是消息正文的一部分；冷加载后由 `get_message_render_langs` 补齐。
   */
  renderLangs: Ref<Record<string, string>>;
  groupDeliveries: Ref<Record<string, Record<string, GroupDeliverySummary>>>;
  messageLoadErrors: Ref<Record<string, string>>;
  groupReads: Ref<Record<string, Record<string, number>>>;
  groupHistorySync: Ref<Record<string, GroupHistoryProgress>>;
  /** 群历史同步「启动中」（group_id → true）：IPC 在飞、首条进度事件未接管的空窗登记。 */
  groupHistoryStarting: Ref<Record<string, true>>;
  /**
   * 群历史**仍有真实缺口**（group_id → true）：上一次同步以 `failed` / `cancelled` 收口，
   * 或正在补。`done` 收口即清除；聊天头部据此决定是否露出「补齐历史」入口。
   */
  groupHistoryGaps: Ref<Record<string, true>>;
  activeConv: Ref<string | null>;
  mentionedConvs: Ref<Set<string>>;
  activeConversation: ComputedRef<Conversation | null>;
  totalUnread: ComputedRef<number>;

  operations: ComputedRef<OperationRow[]>;
  liveOperationCount: ComputedRef<number>;
  resendingIds: Ref<Set<string>>;
  /** J3-1：确认发生过续传的 transfer_id 集合（后端 ResumeFrom 事件登记）。 */
  resumedTransferIds: Ref<Set<string>>;
  groupTodoRows: Ref<TodoRowsByConv>;
  eventBridgeOk: Ref<boolean>;
}

/** 上次打开的会话（重启后恢复；只作 UI 状态）。 */
export const LAST_CONV_KEY = "gosslan.lastConv";

/**
 * 群历史仍有缺口的群（group_id → true）本地持久化键。
 *
 * ⚠️ 入口的**主判据现在是后端 `Conversation/Group.history_status`**（以盘上的
 * `ghsync:group:<id>` 为准）。这份本地表只作**离线补充**：后端字段缺失（老后端）
 * 或这一趟刚以 failed/cancelled 收口、列表还没刷到时兜底，不再是唯一依据。
 */
export const GROUP_HISTORY_GAPS_KEY = "gosslan.groupHistoryGaps";

/**
 * 动作注册表。
 *
 * 刻意用下标签名：这里的键是**跨模块动作名**，每个模块只声明自己导出的具体函数，
 * 由 `useChatStore` 统一登记。跨模块调用在模块创建时拿到的是转发器，因此 `undefined`
 * 只会在真的漏登记时出现（单测 `storeContract` 会拦公开 API，漏登记会在运行期报错）。
 */
/**
 * P3：跨模块动作的**显式名字面**。旧形状 `Record<string, any>` 让漏登记/改名只在
 * 运行期以 `chat api "x" is not registered yet` 出现；现在每个跨模块调用的动作名
 * 必须在这里登记，改名/漏登记会先在类型检查阶段红。
 * 签名保持宽松（跨模块参数各异，模块返回类型由各自具名函数约束），名字面是这里要守的契约。
 */
type ChatApiMethod = (...args: any[]) => any;
export interface ChatApi {
  applyIncoming: ChatApiMethod;
  captureSummary: ChatApiMethod;
  chatViewerLooking: ChatApiMethod;
  clearNotifMap: ChatApiMethod;
  clearPendingBatch: ChatApiMethod;
  clearPendingReplaceAndAcks: ChatApiMethod;
  clearUnreadJump: ChatApiMethod;
  dropOptimistic: ChatApiMethod;
  dropOptimisticOp: ChatApiMethod;
  enforceMessageCacheBound: ChatApiMethod;
  enqueueMessage: ChatApiMethod;
  hydrateRenderLangs: ChatApiMethod;
  loadMessages: ChatApiMethod;
  locateInLoaded: ChatApiMethod;
  openConversation: ChatApiMethod;
  optimisticOpRow: ChatApiMethod;
  refreshConversations: ChatApiMethod;
  refreshFriends: ChatApiMethod;
  refreshGroups: ChatApiMethod;
  refreshOpenTodos: ChatApiMethod;
  refreshOutgoingRequests: ChatApiMethod;
  refreshPeers: ChatApiMethod;
  refreshPending: ChatApiMethod;
  refreshTransfers: ChatApiMethod;
  refreshUpdaterStatus: ChatApiMethod;
  restoreSummaryIfOurs: ChatApiMethod;
  scheduleTransfersRepair: ChatApiMethod;
  send: ChatApiMethod;
  showNudgeNotice: ChatApiMethod;
  showOptimisticOp: ChatApiMethod;
  touchCacheOrder: ChatApiMethod;
}

export interface ChatContext {
  state: ChatState;
  api: ChatApi;
}

/** 建立一个转发到 `registry` 的 API 视图；函数按名晚绑定，非函数原样返回。 */
export function createChatApi(registry: Record<string, unknown>): ChatApi {
  return new Proxy(registry, {
    get(target, prop, receiver) {
      if (typeof prop === "symbol") return Reflect.get(target, prop, receiver);
      const key = prop;
      return (...args: unknown[]) => {
        const fn = target[key];
        if (typeof fn !== "function") {
          throw new Error(`chat api "${key}" is not registered yet`);
        }
        return fn(...args);
      };
    },
  }) as unknown as ChatApi;
}
