import { execFileSync } from "node:child_process";
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { resizePng } from "./resize-app-icon.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const brand = join(root, "designs/gosslan-redesign/brand");
const outDir = join(root, "src-tauri/icons");
const androidResDir = join(root, "src-tauri/gen/android/app/src/main/res");
const tauriCli = join(root, "node_modules/@tauri-apps/cli/tauri.js");

function absoluteManifest() {
  const src = JSON.parse(readFileSync(join(brand, "icon-manifest.json"), "utf8"));
  const dir = mkdtempSync(join(tmpdir(), "gosslan-icons-"));
  const manifest = { ...src };
  for (const key of ["default", "android_bg", "android_fg", "android_monochrome"]) {
    if (typeof manifest[key] === "string") manifest[key] = resolve(brand, manifest[key]);
  }
  const path = join(dir, "manifest.json");
  writeFileSync(path, JSON.stringify(manifest, null, 2));
  return { path, dir };
}

function runIcon(input, output) {
  execFileSync(process.execPath, [tauriCli, "icon", input, "-o", output], { cwd: root, stdio: "inherit" });
}

const { path: manifestPath, dir: manifestDir } = absoluteManifest();
const staging = mkdtempSync(join(tmpdir(), "gosslan-icons-out-"));
try {
  runIcon(manifestPath, staging);
  cpSync(staging, outDir, { recursive: true, force: true });
} finally {
  rmSync(manifestDir, { recursive: true, force: true });
  rmSync(staging, { recursive: true, force: true });
}

const androidDir = join(outDir, "android");
// Tauri 2.11.4 的 hdpi 旧图标会输出成 49px；从 xhdpi 归一化到 72px。
for (const name of ["ic_launcher.png", "ic_launcher_round.png"]) {
  resizePng(join(androidDir, "mipmap-xhdpi", name), join(androidDir, "mipmap-hdpi", name), 72, 72);
}
cpSync(androidDir, androidResDir, { recursive: true, force: true });
rmSync(join(androidResDir, "drawable", "ic_launcher_background.xml"), { force: true });
rmSync(join(androidResDir, "drawable-v24", "ic_launcher_foreground.xml"), { force: true });

const lightDir = mkdtempSync(join(tmpdir(), "gosslan-light-icon-"));
try {
  runIcon(join(brand, "app-icon-light.svg"), lightDir);
  for (const size of [16, 32, 64, 128, 256, 512, 1024]) {
    resizePng(join(lightDir, "ios", "AppIcon-512@2x.png"), join(brand, "png", `app-icon-${size}.png`), size, size);
  }
  // 前端空态的品牌标记也必须有同一真源；否则会再次出现应用图标已更新、空态仍是旧图。
  cpSync(join(brand, "png", "app-icon-256.png"), join(root, "src", "assets", "app-mark.png"));
} finally {
  rmSync(lightDir, { recursive: true, force: true });
}

const iosDir = mkdtempSync(join(tmpdir(), "gosslan-ios-icon-"));
try {
  runIcon(join(brand, "app-icon-ios.svg"), iosDir);
  rmSync(join(outDir, "ios"), { recursive: true, force: true });
  cpSync(join(iosDir, "ios"), join(outDir, "ios"), { recursive: true, force: true });
} finally {
  rmSync(iosDir, { recursive: true, force: true });
}
execFileSync(process.execPath, [join(root, "scripts", "archive", "flatten-ios-icons.mjs")], { cwd: root, stdio: "inherit" });

const macDir = mkdtempSync(join(tmpdir(), "gosslan-mac-icon-"));
try {
  runIcon(join(brand, "app-icon-macos.svg"), macDir);
  cpSync(join(macDir, "icon.icns"), join(outDir, "icon.icns"));
} finally {
  rmSync(macDir, { recursive: true, force: true });
}

const windowsDir = mkdtempSync(join(tmpdir(), "gosslan-windows-icon-"));
try {
  runIcon(join(brand, "app-icon-rounded.svg"), windowsDir);
  cpSync(join(windowsDir, "icon.ico"), join(outDir, "icon.ico"));
} finally {
  rmSync(windowsDir, { recursive: true, force: true });
}

console.log("[icons] done →", outDir);
