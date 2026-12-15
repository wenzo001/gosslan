#!/usr/bin/env node
/**
 * U9：Android WebView 根节点 zoom 原型的**运行器**。
 *
 * 做什么（一条命令跑完，产物就是可复现证据）：
 *   1) 找 adb（ANDROID_HOME / ANDROID_SDK_ROOT / ~/Library/Android/sdk）；
 *   2) 没有在线设备时，若本机有 AVD（默认 gosslan-zoom）就起一台 headless 模拟器并等它启动完；
 *   3) 用 SDK 的 aapt2/d8/apksigner 现编一个**极小的 WebView 宿主 APK**（约 8 KB），
 *      装到设备上 —— 它用的就是系统 WebView provider（com.google.android.webview），
 *      不是 Chrome：结论记的是 WebView 引擎的读数；
 *   4) 把 `platform/android-zoom-prototype/` 用本地 http 起一份，`adb reverse` 让设备访问；
 *   5) 打开原型页，等它把测量结果 POST 回 /report，打印 JSON 结论。
 *
 * 退出码：0 = 原型跑完且各档判据全绿；1 = 跑了但有档位没过；2 = 环境缺口。
 *
 * ⚠️ 这是**原型**证据：量的是原型页里的 `<html>` CSS zoom 行为。
 *    是否把根节点 zoom 接入本应用，仍按方案 §9 U9 的上线门槛（原型过 + 真机各档 + 桌面 setZoom 回归）。
 */
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const PROTO_DIR = path.join(ROOT, "platform", "android-zoom-prototype");
const AVD = process.env.GOSSLAN_ZOOM_AVD || "gosslan-zoom";
const PORT = Number(process.env.GOSSLAN_ZOOM_PORT || 8099);
const PAGE = process.env.GOSSLAN_ZOOM_PAGE || "index.html";
const BOOT_TIMEOUT_MS = Number(process.env.GOSSLAN_ZOOM_BOOT_TIMEOUT_MS || 240000);
const APK_ID = "dev.gosslan.zoomproto";

function sdkRoot() {
  const cand = [
    process.env.ANDROID_HOME,
    process.env.ANDROID_SDK_ROOT,
    path.join(os.homedir(), "Library", "Android", "sdk"),
    path.join(os.homedir(), "Android", "Sdk"),
  ].filter(Boolean);
  return cand.find((p) => fs.existsSync(path.join(p, "platform-tools", "adb"))) || null;
}
function fail(msg, code = 2) {
  console.error(`✗ U9 原型：${msg}`);
  process.exit(code);
}

const SDK = sdkRoot();
if (!SDK) fail("找不到 adb（装 Android SDK platform-tools，或设 ANDROID_HOME）");
const ADB = path.join(SDK, "platform-tools", "adb");
const EMULATOR = path.join(SDK, "emulator", "emulator");
const PLATFORM = "android-34";

function adb(args, opts = {}) {
  return spawnSync(ADB, args, { encoding: "utf8", ...opts });
}
function devices() {
  const r = adb(["devices"]);
  return (r.stdout || "")
    .split("\n")
    .slice(1)
    .map((l) => l.trim())
    .filter((l) => l && l.endsWith("device"))
    .map((l) => l.split(/\s+/)[0]);
}
function listAvds() {
  if (!fs.existsSync(EMULATOR)) return [];
  const r = spawnSync(EMULATOR, ["-list-avds"], { encoding: "utf8" });
  return (r.stdout || "").split("\n").map((l) => l.trim()).filter(Boolean);
}

// ---------------- 1) 设备 ----------------
let emulatorProc = null;
if (devices().length === 0) {
  const avds = listAvds();
  if (!avds.includes(AVD)) {
    fail(`没有在线设备，也没有 AVD「${AVD}」（现有：${avds.join(", ") || "无"}）`);
  }
  console.log(`· 起 headless 模拟器：${AVD}`);
  emulatorProc = spawn(
    EMULATOR,
    ["-avd", AVD, "-no-window", "-no-audio", "-no-boot-anim", "-no-snapshot", "-gpu", "swiftshader_indirect"],
    { stdio: "ignore" },
  );
  const deadline = Date.now() + BOOT_TIMEOUT_MS;
  let booted = false;
  while (Date.now() < deadline) {
    const r = adb(["shell", "getprop", "sys.boot_completed"]);
    if ((r.stdout || "").trim() === "1") {
      booted = true;
      break;
    }
    await new Promise((res) => setTimeout(res, 3000));
  }
  if (!booted) {
    if (emulatorProc) emulatorProc.kill();
    fail("模拟器在超时内没启动完");
  }
  console.log("· 模拟器已启动");
}
const dev = devices()[0];
if (!dev) {
  if (emulatorProc) emulatorProc.kill();
  fail("adb 设备列表为空");
}
console.log(`· 设备：${dev}`);

// ---------------- 2) WebView 宿主 APK ----------------
function newestBuildTools() {
  const dir = path.join(SDK, "build-tools");
  if (!fs.existsSync(dir)) return null;
  const versions = fs.readdirSync(dir).sort((a, b) => {
    const pa = a.split(".").map(Number);
    const pb = b.split(".").map(Number);
    for (let i = 0; i < 3; i += 1) {
      if ((pa[i] || 0) !== (pb[i] || 0)) return (pa[i] || 0) - (pb[i] || 0);
    }
    return 0;
  });
  return versions.length ? versions[versions.length - 1] : null;
}
function buildHostApk() {
  const bt = newestBuildTools();
  const jar = path.join(SDK, "platforms", PLATFORM, "android.jar");
  if (!bt || !fs.existsSync(jar)) return null;
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "gosslan-zoom-apk-"));
  const srcDir = path.join(work, "src", "dev", "gosslan", "zoomproto");
  fs.mkdirSync(srcDir, { recursive: true });
  fs.mkdirSync(path.join(work, "res", "values"), { recursive: true });
  fs.mkdirSync(path.join(work, "classes"), { recursive: true });
  fs.mkdirSync(path.join(work, "dex"), { recursive: true });
  fs.writeFileSync(
    path.join(srcDir, "WebViewActivity.java"),
    `package dev.gosslan.zoomproto;

import android.app.Activity;
import android.os.Bundle;
import android.webkit.WebView;
import android.webkit.WebViewClient;

/** U9 原型宿主：把原型页装进**系统 WebView**（com.google.android.webview）里量。 */
public class WebViewActivity extends Activity {
  @Override
  protected void onCreate(Bundle savedInstanceState) {
    super.onCreate(savedInstanceState);
    WebView w = new WebView(this);
    w.getSettings().setJavaScriptEnabled(true);
    w.setWebViewClient(new WebViewClient());
    setContentView(w);
    String url = getIntent().getStringExtra("url");
    if (url == null) url = getIntent().getDataString();
    if (url == null) url = "about:blank";
    w.loadUrl(url);
  }
}
`,
  );
  fs.writeFileSync(
    path.join(work, "AndroidManifest.xml"),
    `<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="${APK_ID}">
  <uses-permission android:name="android.permission.INTERNET" />
  <application android:label="Gosslan U9 Proto" android:usesCleartextTraffic="true">
    <activity android:name=".WebViewActivity" android:exported="true">
      <intent-filter>
        <action android:name="android.intent.action.MAIN" />
        <category android:name="android.intent.category.LAUNCHER" />
      </intent-filter>
    </activity>
  </application>
</manifest>
`,
  );
  fs.writeFileSync(
    path.join(work, "res", "values", "strings.xml"),
    `<?xml version="1.0" encoding="utf-8"?>
<resources><string name="app_name">Gosslan U9 Proto</string></resources>
`,
  );
  const btDir = path.join(SDK, "build-tools", bt);
  const run = (cmd, args, cwd) => {
    const r = spawnSync(cmd, args, { cwd, encoding: "utf8" });
    if (r.status !== 0) {
      console.error((r.stderr || r.stdout || "").slice(-500));
      return false;
    }
    return true;
  };
  if (!run("javac", ["-source", "8", "-target", "8", "-nowarn", "-bootclasspath", jar, "-d", path.join(work, "classes"), path.join(srcDir, "WebViewActivity.java")], work)) return null;
  const classDir = path.join(work, "classes", "dev", "gosslan", "zoomproto");
  const classFiles = fs.readdirSync(classDir).map((f) => path.join(classDir, f));
  if (!run(path.join(btDir, "d8"), ["--lib", jar, "--output", path.join(work, "dex"), ...classFiles], work)) return null;
  if (!run(path.join(btDir, "aapt2"), ["compile", "--dir", path.join(work, "res"), "-o", path.join(work, "res.zip")], work)) return null;
  if (!run(path.join(btDir, "aapt2"), ["link", "-o", path.join(work, "app-unsigned.apk"), "-I", jar, "--manifest", path.join(work, "AndroidManifest.xml"), path.join(work, "res.zip"), "--min-sdk-version", "24", "--target-sdk-version", "34"], work)) return null;
  fs.copyFileSync(path.join(work, "app-unsigned.apk"), path.join(work, "app.apk"));
  if (!run("jar", ["uf", path.join(work, "app.apk"), "-C", path.join(work, "dex"), "classes.dex"], work)) return null;
  if (!run(path.join(btDir, "zipalign"), ["-f", "4", path.join(work, "app.apk"), path.join(work, "app-aligned.apk")], work)) return null;
  const ks = path.join(work, "debug.keystore");
  spawnSync(
    "keytool",
    ["-genkeypair", "-keystore", ks, "-storepass", "android", "-keypass", "android", "-alias", "androiddebugkey", "-dname", "CN=Android Debug,O=Android,C=US", "-keyalg", "RSA", "-keysize", "2048", "-validity", "10000", "-noprompt"],
    { stdio: "ignore" },
  );
  if (!run(path.join(btDir, "apksigner"), ["sign", "--ks", ks, "--ks-pass", "pass:android", "--key-pass", "pass:android", "--out", path.join(work, "app-signed.apk"), path.join(work, "app-aligned.apk")], work)) return null;
  return path.join(work, "app-signed.apk");
}

const installed = adb(["shell", "pm", "list", "packages"]).stdout || "";
if (!installed.includes(APK_ID)) {
  const apk = buildHostApk();
  if (!apk) fail("编不出 WebView 宿主 APK（缺 build-tools/platforms？），无法在系统 WebView 里跑原型");
  const r = adb(["-s", dev, "install", "-r", "-t", apk]);
  if (r.status !== 0) fail(`WebView 宿主 APK 安装失败：${(r.stderr || r.stdout || "").slice(-300)}`);
  console.log("· WebView 宿主 APK 已安装");
} else {
  console.log("· WebView 宿主 APK 已存在");
}

// ---------------- 3) 原型页服务 + /report 回收 ----------------
let report = null;
const server = http.createServer((req, res) => {
  if (req.method === "POST" && req.url && req.url.startsWith("/report")) {
    const chunks = [];
    req.on("data", (c) => chunks.push(c));
    req.on("end", () => {
      try {
        report = JSON.parse(Buffer.concat(chunks).toString("utf8"));
      } catch {
        /* 忽略坏包 */
      }
      res.writeHead(204).end();
    });
    return;
  }
  const file = req.url && req.url !== "/" ? req.url.split("?")[0] : "/index.html";
  const target = path.join(PROTO_DIR, path.normalize(file).replace(/^(\.\.[/\\])+/, ""));
  if (!target.startsWith(PROTO_DIR) || !fs.existsSync(target)) {
    res.writeHead(404).end("not found");
    return;
  }
  res.writeHead(200, { "content-type": "text/html; charset=utf-8" });
  res.end(fs.readFileSync(target));
});
await new Promise((res) => server.listen(PORT, "127.0.0.1", res));
console.log(`· 原型页：http://127.0.0.1:${PORT}/${PAGE}（adb reverse 到设备）`);
adb(["-s", dev, "reverse", `tcp:${PORT}`, `tcp:${PORT}`]);

// ---------------- 4) 在系统 WebView 里打开原型页 ----------------
const url = `http://127.0.0.1:${PORT}/${PAGE}`;
adb(["-s", dev, "logcat", "-c"]);
// 先强停：Activity 已在前台时再 start 只会走 onRestart（页面不重载 ⇒ 没有 /report）。
adb(["-s", dev, "shell", "am", "force-stop", APK_ID]);
await new Promise((res) => setTimeout(res, 1500));
const started = adb(["-s", dev, "shell", "am", "start", "-n", `${APK_ID}/.WebViewActivity`, "--es", "url", url]);
if ((started.stdout || "").indexOf("Starting: Intent") < 0) {
  server.close();
  if (emulatorProc) emulatorProc.kill();
  fail(`拉起 WebView 宿主失败：${(started.stderr || started.stdout || "").slice(-300)}`);
}
console.log("· 已在系统 WebView 中打开原型页");

const deadline = Date.now() + 120000;
while (Date.now() < deadline && !report) {
  await new Promise((res) => setTimeout(res, 2000));
}
server.close();
if (!report) {
  const log = adb(["-s", dev, "logcat", "-d"]).stdout || "";
  const m = /GOSSLAN_ZOOM_PROTO (\{[\s\S]*?\})\s*(?:\r?\n|$)/m.exec(log);
  if (m) {
    try {
      report = JSON.parse(m[1]);
    } catch {
      /* 截断 */
    }
  }
}
if (emulatorProc) emulatorProc.kill();
if (!report) {
  fail("没收到原型页的 /report（logcat 兜底也没解析出来）");
}
console.log(JSON.stringify(report, null, 2));
const pass = report.pass === true;
console.log(pass ? "✓ U9 原型：各缩放档判据全绿" : "✗ U9 原型：有档位没过（见上）");
process.exit(pass ? 0 : 1);
