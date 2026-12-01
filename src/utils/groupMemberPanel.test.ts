import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

/**
 * 群成员面板的两处用户反馈（2026-12-01）：
 * ① 「群列表应该把在线的优先放在上面，不在线的在下面」；
 * ② 「点击添加成员的时候，群列表面板整个样式就有点崩溃了、也滚不了」——
 *    要求改成另一个弹窗，加完立刻关，然后在列表上就地更新。
 *
 * 这一份是**源码形状**守卫；"真的排在前面 / 弹窗真的在视口内"由运行时探针
 * （`check-ui-runtime.mjs` 的 groupadmin 段）兜底。
 */

const read = (rel: string) => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), "utf8");
const panelSrc = read("../components/GroupMemberPanel.vue");

test("成员行按在线优先排序（稳定排序，同档不重排）", () => {
  assert.match(
    panelSrc,
    /rows\.sort\(\(a, b\) => Number\(b\.online\) - Number\(a\.online\)\)/,
    "memberRows 必须按 online 降序排",
  );
  // 排在机器人 push 之后、return 之前：机器人恒 online，排序要包含它们。
  const pushBots = panelSrc.indexOf("for (const b of groupBots.value)");
  const sortAt = panelSrc.indexOf("rows.sort((a, b) => Number(b.online) - Number(a.online))");
  const ret = panelSrc.indexOf("return rows;", sortAt);
  assert.ok(pushBots > 0 && sortAt > pushBots && ret > sortAt, "排序必须发生在机器人并入之后、返回之前");
});

test("添加成员是独立弹窗，不再在 footer 里原地展开候选列", () => {
  // 独立弹窗的载体：一份带 data-add-member-list 的 BaseModal 模板。
  assert.match(panelSrc, /data-add-member-list/, "必须有一个独立的候选列表容器");
  assert.match(
    panelSrc,
    /<BaseModal[\s\S]{0,200}:open="showAdd && !!group"[\s\S]{0,400}data-add-member-list/,
    "候选列表必须挂在独立的 BaseModal 里（不是 footer 的 div）",
  );
  // 反例：旧的 inline 分支（v-if="!showAdd" … v-else 展开列）不许回来。
  assert.ok(
    !/v-if="!showAdd"/.test(panelSrc),
    "footer 里不许再有「收起/展开候选列」的 v-if=!showAdd 分支",
  );
});

test("加完立刻关弹窗（成功后才关，失败保持打开可重试）", () => {
  const body = panelSrc.slice(panelSrc.indexOf("async function addMember"));
  const fn = body.slice(0, body.indexOf("\n}"));
  const awaitAdd = fn.indexOf("await chat.addGroupMember");
  const closeAt = fn.indexOf("showAdd.value = false");
  const catchAt = fn.indexOf("catch (e)");
  assert.ok(awaitAdd > 0, "addMember 必须先真的调一次 addGroupMember");
  assert.ok(closeAt > awaitAdd && closeAt < catchAt, "关弹窗要在添加成功之后、catch 之前");
});

test("面板开/关两个方向都复位添加弹窗", () => {
  // 第一次出现 `showAdd.value = false` 就是面板 open 的 watcher（模板里的点击在它后面）。
  const at = panelSrc.indexOf("showAdd.value = false");
  assert.ok(at > 0, "没有任何一处复位 showAdd，判据锚点已漂");
  const around = panelSrc.slice(Math.max(0, at - 400), at + 80);
  assert.match(around, /\(\) => props\.open/, "复位必须挂在 `() => props.open` 的 watcher 上");
  assert.match(around, /watch\(/, "复位必须发生在 watch 回调里（不是模块顶层一次性执行）");
});
