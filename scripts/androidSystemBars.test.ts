import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { injectSystemBars } from "./android/main-activity-inject.mjs";

const ROOT = join(import.meta.dirname, "..");

test("系统栏桥接注入：android:init 重生后可补回，且重复执行不变", () => {
  const template = [
    "package com.gosslan.app",
    "",
    "import android.os.Bundle",
    "import androidx.activity.enableEdgeToEdge",
    "",
    "class MainActivity : TauriActivity() {",
    "  override fun onCreate(savedInstanceState: Bundle?) {",
    "    enableEdgeToEdge()",
    "    super.onCreate(savedInstanceState)",
    "  }",
    "}",
    "",
  ].join("\n");
  const once = injectSystemBars(template);
  assert.match(once, /webView\.addJavascriptInterface\(/, "必须挂上 WebView 的 JS 桥");
  assert.match(once, /fun setDark\(dark: Boolean\)/, "前端调用的 setDark 必须存在");
  assert.match(once, /onWindowFocusChanged\(hasFocus: Boolean\)/, "回到前台必须重新应用图标");
  assert.match(once, /isAppearanceLightStatusBars = !dark/, "状态栏图标必须按应用主题反转");
  assert.match(once, /^import android\.webkit\.WebView$/m);
  assert.match(once, /^import androidx\.core\.view\.WindowCompat$/m);
  assert.equal(injectSystemBars(once), once, "注入必须幂等");
  const crlf = injectSystemBars(template.replaceAll("\n", "\r\n"));
  assert.match(crlf, /GosslanSystemBars/);
  assert.ok(!/(?<!\r)\n/.test(crlf), "CRLF 模板必须保持 CRLF");

  const proguard = readFileSync(join(ROOT, "scripts", "android", "proguard-gosslan.pro"), "utf8");
  assert.match(proguard, /-keep class com\.gosslan\.app\.MainActivity\$\*/, "release 混淆必须保留 JS 接口类");
  assert.match(proguard, /@android\.webkit\.JavascriptInterface <methods>;/, "必须保留 JS 接口方法");

  const store = readFileSync(join(ROOT, "src", "stores", "useAppStore.ts"), "utf8");
  assert.match(store, /GosslanSystemBars\?\.setDark\(/, "前端必须调用 Android 注入的同一个桥名");
});
