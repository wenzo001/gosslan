/**
 * 转发前来源校验与发送失败对账（P1-06 / 06 转发）。
 *
 * 两个问题在这一个模块里收敛：
 * 1. 多选/合并转发把消息快照冻结在 `forwardSelection` 里；批次开始到真正发出之间隔着 await，
 *    期间原消息可能被撤回/删除/改动。因此**每条实际发送前**都要拿“当前聊天里的那条”重比一次，
 *    不能只在批次开始时查一遍。
 * 2. 发送链路可能返回 null / 抛错，但后端可能已经把消息写进本地库（invoke 回包丢了）。
 *    此时盲目重试会重复发送。先按发送时生成的 `local_id` 查询本地记录：
 *    查到 = 已发出；查不到 = 明确失败；查询本身失败 / 没有 local_id 且错误无码 = 未知
 *    （保守不重试，等用户去聊天里核对）。
 *
 * 纯函数 + 依赖注入：不 import Tauri/i18n，可被 `node --test` 直接测，也便于组件外复用。
 * 聊天来源只校验聊天里的当前消息；私人收藏的转发（FavoritePanel）按自己的快照走，不经这里。
 */
import type { MessageRecord } from "@/types";

/** 发送通道类型：决定失败时有没有可用于对账的本地身份。 */
export type SendTransport = "text" | "file" | "group-file" | "sticker" | "unknown";

/**
 * 一次发送的对账探针：由 store 的发送封装（media.ts / messaging.ts）在发送时填充。
 * 调用方只读它，不自己拼 localId —— 拼错了就会把“查到/查不到”判反。
 */
export interface SendProbe {
  /** 目标会话：单聊 = 对端设备 id，群聊 = `group:<gid>` */
  convId: string;
  transport: SendTransport;
  /** 发送链路生成的持久本地身份（`sendFileTo` / `send` 会写在这里） */
  localId?: string;
  /** 发送失败时收到的原始错误（media 封装把吞掉的异常放在这里） */
  error?: unknown;
  /** 发送动作在写库前就被明确拒绝（没有任何网络/入库副作用），无需对账即可重试 */
  definite?: boolean;
}

/** `forwardOne` 的返回值：成功与否 + 对账探针。 */
export interface SendAttempt {
  ok: boolean;
  probe: SendProbe;
  /** 发送失败时拿到的原始错误（用于最终 toast 保留具体原因） */
  error?: unknown;
}

/** 源消息与当前聊天不一致的原因。 */
export type SourceConflict = "missing" | "recalled" | "changed";

/**
 * 拿冻结的快照去比“当前会话里的那条”：
 * - 不在了（被删除/被清理）→ `missing`
 * - 变成 recalled → `recalled`
 * - kind 或 content 变了（渲染切换/内容变化）→ `changed`
 *
 * 聊天来源的撤回只影响这里的判定；收藏快照是另一份数据，不走这个函数。
 */
export function forwardSourceConflict(
  snapshot: MessageRecord,
  current: readonly MessageRecord[],
): SourceConflict | null {
  if (snapshot.kind === "recalled") return "recalled";
  const now = current.find((m) => m.msg_id === snapshot.msg_id);
  if (!now) return "missing";
  if (now.kind === "recalled") return "recalled";
  if (now.kind !== snapshot.kind || now.content !== snapshot.content) return "changed";
  return null;
}

/**
 * 后端错误串形状是 `code=<大写蛇形> <人话>`（见 `src-tauri/src/error_codes.rs`）。
 * 只有明确带码的拒绝才算“写库前失败”：send_file / send_group_file 的 Err 分支都在 commit 之前返回，
 * 而 invoke 传输层异常（无码）无法证明后端没写完，只能按未知处理。
 */
export function errorHasCode(error: unknown): boolean {
  const raw =
    error instanceof Error
      ? error.message
      : typeof error === "string"
        ? error
        : error && typeof error === "object" && "message" in error
          ? String((error as { message?: unknown }).message ?? "")
          : "";
  return /(?:^|[\s;:])code=[A-Z0-9_]+/.test(raw);
}

/** 对账结论：已发出 / 明确失败（可重试）/ 未知（不自动重试）。 */
export type ReconcileVerdict = "sent" | "failed" | "unknown";

/** 按 `local_id` 查目标会话的本地记录；查不到返回 null，查询本身失败应抛错。 */
export type LocalMessageLookup = (convId: string, localId: string) => Promise<MessageRecord | null>;

/**
 * 发送失败后先查本地发送记录再决定能不能重试：
 * - `definite`（发送前就被本地闸拦下）→ 明确失败；
 * - 有 `localId`：查到了 → 已发出（即使前端收到了错误回包，也不能再发一次）；
 *   查不到 → 明确失败；查询抛错 → 未知；
 * - 没有 `localId`（群文件 / 表情转发）：只有带后端错误码的拒绝才判明确失败，否则保守按未知。
 */
export async function reconcileForwardSend(
  probe: SendProbe,
  lookup: LocalMessageLookup,
): Promise<ReconcileVerdict> {
  if (probe.definite) return "failed";
  if (probe.localId) {
    try {
      const found = await lookup(probe.convId, probe.localId);
      return found ? "sent" : "failed";
    } catch {
      // 查不到 ≠ 没发出去：查询失败时不能把不确定性当失败去重试。
      return "unknown";
    }
  }
  return errorHasCode(probe.error) ? "failed" : "unknown";
}

export interface PerMessageForwardDeps {
  convId: string;
  /** 用户确认时冻结下来的待转发快照（顺序即发送顺序） */
  items: readonly MessageRecord[];
  /** 读取**当前**聊天消息（每次发送前现读，不能用批次开始时的数组） */
  getCurrentMessages: () => readonly MessageRecord[];
  /** 真正发送一条；返回发送结果与对账探针 */
  sendOne: (snapshot: MessageRecord) => Promise<SendAttempt>;
  /** 失败后的对账入口（真实实现查本地库） */
  reconcile: (probe: SendProbe) => Promise<ReconcileVerdict>;
}

export interface PerMessageForwardResult {
  /** 已发出（含对账确认已入账）的条目 */
  sent: MessageRecord[];
  /** 明确失败、可再次确认重试的条目 */
  failed: MessageRecord[];
  /** 发送前发现来源已撤回/删除/变化，已跳过（不发送、不重试）的条目 */
  skipped: MessageRecord[];
  /** 结果未知、保守不重试的条目 */
  unknown: MessageRecord[];
  /** 第一处失败原因（用于 toast 保留具体原因） */
  firstError: unknown;
}

/**
 * 逐条转发：每条实际发送前重新校验来源；中途失败不回滚已成功的条目，也绝不整批重发。
 * 成功项不进 `failed`；未知项既不算成功也不算失败，由调用方从重试选择里移除并明确提示。
 */
export async function runPerMessageForward(
  deps: PerMessageForwardDeps,
): Promise<PerMessageForwardResult> {
  const sent: MessageRecord[] = [];
  const failed: MessageRecord[] = [];
  const skipped: MessageRecord[] = [];
  const unknown: MessageRecord[] = [];
  let firstError: unknown = null;

  for (const snapshot of deps.items) {
    // 逐条现读当前列表：第一条 await 期间第二条可能被撤回/删除/改内容。
    if (forwardSourceConflict(snapshot, deps.getCurrentMessages())) {
      skipped.push(snapshot);
      continue;
    }
    let attempt: SendAttempt;
    try {
      attempt = await deps.sendOne(snapshot);
    } catch (e) {
      // sendOne 自己应返回 attempt；万一抛出，按未知处理，不拿它去重试。
      attempt = { ok: false, probe: { convId: deps.convId, transport: "unknown", error: e }, error: e };
    }
    if (attempt.ok) {
      sent.push(snapshot);
      continue;
    }
    let verdict: ReconcileVerdict;
    try {
      verdict = await deps.reconcile(attempt.probe);
    } catch {
      verdict = "unknown";
    }
    if (verdict === "sent") sent.push(snapshot);
    else if (verdict === "failed") {
      failed.push(snapshot);
      // 只用“明确失败项”的错误做 toast 原因：对账后其实已入账的项不算失败。
      if (firstError === null) firstError = attempt.error ?? attempt.probe.error ?? null;
    } else unknown.push(snapshot);
  }

  return { sent, failed, skipped, unknown, firstError };
}

export interface MergedForwardDeps {
  convId: string;
  items: readonly MessageRecord[];
  getCurrentMessages: () => readonly MessageRecord[];
  /** 合并卡片只发一次：发送前先逐条校验来源（内部完成），再调用这里 */
  send: () => Promise<SendAttempt>;
  reconcile: (probe: SendProbe) => Promise<ReconcileVerdict>;
}

export interface MergedForwardResult {
  status: "sent" | "failed" | "unknown" | "skipped";
  error?: unknown;
}

/**
 * 合并转发：整批只发一张卡片、只调用一次 `send`；发送前逐条校验来源。
 * 失败后同样先对账：已入账算成功；明确失败才把选择还给用户重试；未知绝不重发。
 */
export async function runMergedForward(deps: MergedForwardDeps): Promise<MergedForwardResult> {
  if (deps.items.some((item) => forwardSourceConflict(item, deps.getCurrentMessages()))) {
    return { status: "skipped" };
  }
  let attempt: SendAttempt;
  try {
    attempt = await deps.send();
  } catch (e) {
    attempt = { ok: false, probe: { convId: deps.convId, transport: "text", error: e }, error: e };
  }
  if (attempt.ok) return { status: "sent" };
  let status: ReconcileVerdict;
  try {
    status = await deps.reconcile(attempt.probe);
  } catch {
    status = "unknown";
  }
  return { status, error: attempt.error ?? attempt.probe.error };
}
