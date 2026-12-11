/**
 * 外观只跟随系统（2026-12-11 Apple 标准批次）。
 *
 * HIG `dark-mode.md › Best practices` 明确不要应用内外观开关 ⇒ 三态设置、侧栏快捷切换、
 * 首帧对 `gosslan.appearance` / `gosslan.dark` 的读取全部移除。
 * 本文件钉住三件事：① 首帧脚本只问 prefers-color-scheme；② 旧存储不再影响外观；
 * ③ UI/文案/状态层不再有"用户意图"入口。删除任何一条修复都必须让这里红。
 */
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import {
  APPEARANCE_STORAGE_KEY,
  LEGACY_DARK_STORAGE_KEY,
  systemPrefersDark,
} from "./appearance.ts";

const root = join(import.meta.dirname, "..");
const bootScript = readFileSync(join(root, "boot/theme-boot.js"), "utf8");
const storeSrc = readFileSync(join(root, "stores/useAppStore.ts"), "utf8");
const navSrc = readFileSync(join(root, "components/NavRail.vue"), "utf8");
const appearanceSrc = readFileSync(join(root, "components/settings/AppearanceSection.vue"), "utf8");
const zh = readFileSync(join(root, "i18n/locales/zh-cn.ts"), "utf8");
const en = readFileSync(join(root, "i18n/locales/en-us.ts"), "utf8");

/** 在最小替身里真跑首帧脚本（与旧 appearance.test.ts 同口径，但只关心系统外观这一件事）。 */
function runBoot(env: {
  systemDark: boolean;
  stored?: Record<string, string>;
  matchMedia?: "ok" | "missing";
  throws?: boolean;
}) {
  const classes = new Set<string>();
  const style: Record<string, string> = {};
  const el = {
    classList: { add: (c: string) => classes.add(c) },
    style: { setProperty: (k: string, v: string) => { style[k] = v; } },
    getAttribute: () => null,
    setAttribute: () => {},
  };
  const documentStub = { documentElement: el, title: "", querySelector: () => null };
  const windowStub = {
    matchMedia:
      env.matchMedia === "missing"
        ? undefined
        : () => {
            if (env.throws) throw new Error("matchMedia blocked");
            return { matches: env.systemDark, addEventListener: () => {}, removeEventListener: () => {} };
          },
  };
  const localStorageStub = { getItem: (k: string) => env.stored?.[k] ?? null };
  const navigatorStub = { language: "en-US", languages: ["en-US"], userAgent: "Windows NT 10.0" };
  // eslint-disable-next-line no-new-func
  const fn = new Function("window", "document", "localStorage", "navigator", bootScript);
  fn(windowStub, documentStub, localStorageStub, navigatorStub);
  return { dark: classes.has("dark"), style };
}

test("systemPrefersDark：没有 window/matchMedia 时按浅色，不抛", () => {
  assert.equal(systemPrefersDark(), false);
});

test("首帧只跟随 prefers-color-scheme（真跑脚本）", () => {
  assert.equal(runBoot({ systemDark: true }).dark, true, "系统深色 ⇒ 首帧深色");
  assert.equal(runBoot({ systemDark: false }).dark, false, "系统浅色 ⇒ 首帧浅色");
});

test("旧的三态存储不再影响首帧（Apple：外观跟随系统）", () => {
  assert.equal(
    runBoot({ systemDark: false, stored: { [APPEARANCE_STORAGE_KEY]: "dark" } }).dark,
    false,
    "旧存了 dark 也必须跟随系统浅色",
  );
  assert.equal(
    runBoot({ systemDark: false, stored: { [LEGACY_DARK_STORAGE_KEY]: "1" } }).dark,
    false,
    "更旧的 gosslan.dark=1 也必须被忽略",
  );
  assert.equal(
    runBoot({ systemDark: true, stored: { [APPEARANCE_STORAGE_KEY]: "light" } }).dark,
    true,
    "旧存了 light 也必须跟随系统深色",
  );
});

test("matchMedia 缺失/抛错时退化浅色，且不带走其它首帧工作", () => {
  assert.equal(runBoot({ systemDark: true, matchMedia: "missing" }).dark, false);
  assert.equal(runBoot({ systemDark: true, throws: true }).dark, false);
  // 其它首帧工作仍要发生：主色算法会写 seed 变量（不因外观失败而整段中断）。
  const { style } = runBoot({ systemDark: true, throws: true });
  assert.ok(Object.keys(style).some((k) => k.startsWith("--gosslan-")), "外观失败不许带走主色首帧");
});

test("脚本里不再读取旧外观键（删掉这条修复就红）", () => {
  assert.ok(bootScript.includes("prefers-color-scheme"), "首帧必须问系统偏好");
  assert.ok(!bootScript.includes('readBootLS("gosslan.appearance")'), "首帧不许再读 gosslan.appearance");
  assert.ok(!bootScript.includes('readBootLS("gosslan.dark")'), "首帧不许再读 gosslan.dark");
  const gutted = bootScript.replace("prefers-color-scheme: dark", "gosslan.appearance");
  assert.notEqual(gutted, bootScript);
});

test("状态层/UI 不再有应用内外观入口与文案", () => {
  assert.ok(!storeSrc.includes("setAppearance"), "store 不许再有 setAppearance");
  assert.ok(!storeSrc.includes("toggleDark"), "store 不许再有 toggleDark");
  assert.ok(!storeSrc.includes("readStoredAppearance"), "store 不许再读旧外观模式");
  assert.ok(storeSrc.includes('appearanceMode: "system"'), "后端字段固定为 system（跟随系统）");
  assert.ok(!navSrc.includes("toggleDark"), "侧栏不许再放外观快捷开关");
  assert.ok(!appearanceSrc.includes("appearanceOptions"), "设置页不许再有三态外观开关");
  for (const [name, src] of [["zh", zh], ["en", en]] as const) {
    for (const key of [
      "nav.lightMode",
      "nav.darkMode",
      "settings.appearance.mode",
      "settings.appearance.system",
      "settings.appearance.light",
      "settings.appearance.dark",
    ]) {
      assert.ok(!src.includes(`"${key}"`), `${name} 仍在引用已删除的外观文案 ${key}`);
    }
  }
});
