import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import {
  buildQuoteHeader,
  localizeQuoteHeader,
  parseQuote,
  quoteBody,
  stripQuoteMsgId,
} from "./quote.ts";
import { applyPreference } from "../i18n/index.ts";

/** 与 `MessageComposer.send` 走**同一个构造器**：首行 `「引用 发送者：片段[|msg_id]」\n正文`。 */
const build = (sender: string, snippet: string, body: string, msgId?: string) =>
  `${buildQuoteHeader(sender, snippet, msgId)}\n${body}`;

test("parseQuote: 非引用消息原样当正文", () => {
  assert.deepEqual(parseQuote("普通消息"), { header: "", body: "普通消息", msgId: "" });
  assert.deepEqual(parseQuote(""), { header: "", body: "", msgId: "" });
});

test("parseQuote: 拆出引用头 / 正文 / msg_id", () => {
  assert.deepEqual(parseQuote(build("张三", "晚上开会", "好的", "m_1")), {
    header: "「引用 张三：晚上开会」",
    body: "好的",
    msgId: "m_1",
  });
  // 老数据没有 msg_id
  assert.deepEqual(parseQuote(build("张三", "晚上开会", "好的")), {
    header: "「引用 张三：晚上开会」",
    body: "好的",
    msgId: "",
  });
});

test("parseQuote: 正文里的换行与「引用」字样不会被误当引用头", () => {
  const content = build("张三", "片段", "第一行\n「引用 李四：别的」\n第三行", "m_2");
  const parsed = parseQuote(content);
  assert.equal(parsed.header, "「引用 张三：片段」");
  assert.equal(parsed.body, "第一行\n「引用 李四：别的」\n第三行", "只有首行参与解析");
});

test("parseQuote: 首行不以 」收尾 / 没有换行 ⇒ 不算引用", () => {
  // 光有前缀但首行没闭合（用户手打的半截文本）
  assert.equal(parseQuote("「引用 张三：片段\n正文").header, "");
  // 只有一行、没有正文：当成普通消息（引用必须带正文）
  assert.equal(parseQuote("「引用 张三：片段」").header, "");
  assert.equal(parseQuote("「引用 张三：片段」").body, "「引用 张三：片段」");
});

test("quoteBody: 只返回正文 —— 截断判定与高度估算都必须只算它", () => {
  // 用户 2026-09-16：正文正好 5 行 + 引用头 1 行时，旧实现把引用头也算进行数，
  // 于是一条并不长的引用消息凭空多出「展开」操作条，点开和气泡里一模一样。
  const body = Array.from({ length: 5 }, (_, i) => `第 ${i + 1} 行`).join("\n");
  const content = build("张三", "片段", body, "m_3");
  assert.equal(quoteBody(content), body);
  assert.equal(quoteBody(content).split("\n").length, 5, "正文行数不含引用头");
  assert.equal(quoteBody("普通消息"), "普通消息");
});

test("stripQuoteMsgId: 复制时剥掉内部 msg_id，其余原样", () => {
  // 用户看到的是「引用 张三：片段」，复制出来却是 `…片段|m_9」`。
  assert.equal(
    stripQuoteMsgId(build("张三", "片段", "回复", "m_9")),
    build("张三", "片段", "回复"),
  );
  // 没有 msg_id / 不是引用消息 ⇒ 一个字符都不动
  const noId = build("张三", "片段", "回复");
  assert.equal(stripQuoteMsgId(noId), noId);
  assert.equal(stripQuoteMsgId("普通消息"), "普通消息");
  assert.equal(stripQuoteMsgId(""), "");
});

test("stripQuoteMsgId: 不碰正文里长得像 id 的内容", () => {
  const content = build("张三", "片段", "正文里也有|竖线", "m_10");
  assert.equal(stripQuoteMsgId(content), build("张三", "片段", "正文里也有|竖线"));
});

/** 群任务引用要走任务标题与任务面板，不能把 JSON 截进引用块。 */
test("群任务引用：标题回显、冷加载定位、highlight 模式透传", () => {
  const root = join(import.meta.dirname, "..");
  const item = readFileSync(join(root, "components", "MessageItem.vue"), "utf8");
  const chat = readFileSync(join(root, "components", "ChatWindow.vue"), "utf8");
  assert.match(item, /if \(kind === "todo" \|\| kind === "todo_update"\) return shortenQuoteText\(todoTitle\)/);
  assert.match(item, /const todo = parseTodo\(orig\);\s*if \(todo\) \{\s*emit\("open-tasks", todo\.todoId, "highlight"\)/);
  assert.match(item, /emit\("resolve-quote", id\)/);
  assert.match(chat, /async function resolveQuotedMessage\(id: string\)/);
  assert.match(chat, /await chat\.ensureGroupTodoRows\(convId\);\s*if \(chat\.activeConv !== convId\) return;/);
  assert.match(chat, /async function locateMessage\(id: string \| number\) \{\s*const convId = chat\.activeConv;/);
  assert.match(chat, /await chat\.loadMoreMessages\(convId\);\s*if \(chat\.activeConv !== convId\) return;/);
  assert.match(chat, /openTasks\(todo\.todoId, "highlight"\)/);
  assert.match(chat, /@open-tasks="openTasks"/, "第二个 mode 参数不能被 $event 吃掉");
  const broken = chat.replace('@open-tasks="openTasks"', '@open-tasks="openTasks($event)"');
  assert.notEqual(broken, chat, "反例 fixture 没替换成功");
  assert.equal(broken.includes('@open-tasks="openTasks"'), false);
});

/**
 * 引用头是**线上格式**（永远是 `「引用 …」`），显示才按当前语言换词、并剥掉内部 msg_id。
 * 这条同时钉住两件事：中文下只换显示形态；英文下只换首行的词，正文一个字节不动。
 */
test("localizeQuoteHeader：显示换词、协议字节不变", () => {
  const content = build("Alice", "晚上开会", "好的", "m_1");

  applyPreference("zh-CN");
  assert.equal(localizeQuoteHeader(content), `「引用 Alice：晚上开会」\n好的`, "中文只剥内部 id");

  applyPreference("en-US");
  assert.equal(localizeQuoteHeader(content), `「Quote Alice：晚上开会」\n好的`);

  // 线上格式本身没被改：解析仍能拿到 msg_id（换词只发生在显示层）
  assert.equal(parseQuote(content).msgId, "m_1");

  // 正文里的「引用 …」不是引用头，不许被动
  const body = "第一行\n「引用 李四：别的」";
  assert.equal(localizeQuoteHeader(build("Alice", "片段", body)), `「Quote Alice：片段」\n${body}`);

  // 非引用 / 半截文本（首行没闭合、没有正文）⇒ 原样，交回原渲染路径
  assert.equal(localizeQuoteHeader("普通消息"), "普通消息");
  assert.equal(localizeQuoteHeader("「引用 半截\n正文"), "「引用 半截\n正文");
});
