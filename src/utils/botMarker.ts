/**
 * 机器人代发标记的**名字段**解析。
 *
 * ## 标记形状（与后端 `protocol::bot_marker` 一字不差）
 * `bot[-md]:<botId>#<unique>[#<base64url(name)>]`
 * - `bot:` = 纯文本正文，`bot-md:` = markdown 正文；
 * - 第二段是 `unique`（消息 id / event id），**只保证本机库内唯一**，前端不用它；
 * - 第三段是机器人昵称的 **base64url** 快照（可缺）。
 *
 * ## 为什么名字要编码进标记
 * 机器人是**主人的私产**：不在群成员表里，别人的本机也没有它的资料。
 * 不带名字的话，群里其他人只能看见一个泛泛的「机器人」，两端显示的名字就不一样
 * （用户 2026-12-03：「应该是我和所有的群友看到的应该是一样的」）。
 * base64url 是因为昵称可以含任意字符（含 `#`、换行、中文），直接拼会把分段判据弄坏。
 */

/**
 * base64url → 昵称。解不开就当"没有名字"（不许把脏串带进界面）。
 *
 * 用 `TextDecoder` 而不是 `decodeURIComponent(escape(...))`：后者对非 Latin-1
 * 的多字节序列在部分环境里会抛 URIError（中文昵称直接踩）。
 */
export function decodeBotName(encoded: string): string {
  if (!encoded) return "";
  try {
    const base64 = encoded.replace(/-/g, "+").replace(/_/g, "/");
    const padded = base64 + "=".repeat((4 - (base64.length % 4)) % 4);
    const binary = atob(padded);
    const bytes = Uint8Array.from(binary, (ch) => ch.charCodeAt(0));
    return new TextDecoder().decode(bytes);
  } catch {
    return "";
  }
}

/**
 * 从标记的**主体**（`bot:` / `bot-md:` 前缀已剥掉的部分）取出机器人昵称。
 *
 * 入参是 `markerRaw`（剥掉前缀后的整串，形如 `<botId>#<unique>[#<name>]`）。
 * 缺第三段（老标记）⇒ 空串 ⇒ 调用方按自己的顺序回落。
 */
export function botNameFromMarker(markerRaw: string): string {
  const parts = markerRaw.split("#");
  if (parts.length < 3) return "";
  return decodeBotName(parts[2] ?? "");
}
