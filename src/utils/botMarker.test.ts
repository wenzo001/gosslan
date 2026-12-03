import assert from "node:assert/strict";
import test from "node:test";
import { botNameFromMarker, decodeBotName } from "./botMarker.ts";

/**
 * 机器人昵称在标记里的编码/解码。
 *
 * 与后端 `protocol::encode_bot_name` / `decode_bot_name` 必须一字不差（base64url）。
 * 这里钉的是**前端这一侧**能往返 + 脏输入不炸。
 */

function base64url(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

test("昵称能原样往返（含中文、emoji 与 `#`）", () => {
  for (const name of ["日报机器人", "Bot #1", "推送 ✅", "a"]) {
    const encoded = base64url(name);
    assert.equal(decodeBotName(encoded), name, `「${name}」往返失败`);
  }
});

test("标记第三段是名字；缺第三段（老标记）返回空串", () => {
  const encoded = base64url("日报机器人");
  // 形状：<botId>#<unique>[#<nameB64>]
  assert.equal(botNameFromMarker(`b1#evt#${encoded}`), "日报机器人");
  assert.equal(botNameFromMarker("b1#evt"), "", "老标记（没有名字段）不该编出名字");
  assert.equal(botNameFromMarker("b1"), "", "只有一段也不该有名字");
});

test("脏输入解不开就当没有名字（不许把乱码带进界面）", () => {
  assert.equal(decodeBotName("!!!not-base64!!!"), "");
  assert.equal(botNameFromMarker("b1#evt#!!!"), "");
  assert.equal(decodeBotName(""), "");
});
