import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";

const read = (path: string) => readFileSync(join(import.meta.dirname, "..", path), "utf8");

test("主窗口先挂外壳再加载更新器，启动分段不等待全量历史", () => {
  const main = read("entries/main.ts");
  const boot = read("boot/boot.ts");
  const app = read("App.vue");
  assert.ok(main.indexOf('import("@/boot/boot")') < main.indexOf('import("@/App.vue")'));
  assert.ok(main.includes("await boot.mountMainWindow(app)"));
  assert.ok(main.indexOf("await boot.mountMainWindow(app)") < main.indexOf('import("@/updater/instance")'));
  assert.ok(boot.includes('startupPhases.mark("routeReady")'));
  assert.ok(boot.includes("dismissBoot();"));
  assert.ok(app.includes('startupPhases.mark("coreReady")'));
  assert.ok(app.includes('startupPhases.mark("fullReady")'));
  assert.ok(app.indexOf('startupPhases.mark("fullReady")') < app.indexOf('new Event("gosslan:app-ready")'));
  const updaterStart = main.indexOf('import("@/updater/instance")');
  const updaterEnd = main.indexOf('reportFrontendError("updater-init"');
  assert.ok(updaterStart > main.indexOf("await boot.mountMainWindow(app)"));
  assert.ok(updaterEnd > updaterStart, "更新器必须有独立的非致命失败处理");
  assert.equal(main.slice(updaterStart, updaterEnd).includes("__gosslan_fail_boot"), false,
    "更新器失败不得把已挂载的主界面误报成启动失败");
});

test("重二级页面懒加载并有稳定加载占位", () => {
  const layout = read("layouts/ResponsiveLayout.vue");
  for (const path of [
    "@/components/SettingsPanel.vue",
    "@/components/search/ChatSearchDialog.vue",
    "@/components/ShareDirectory.vue",
    "@/components/LogViewer.vue",
    "@/components/FavoritePanel.vue",
    "@/components/LinksList.vue",
    "@/components/settings/ProfileSection.vue",
  ]) {
    assert.ok(layout.includes(`lazyPanel(() => import("${path}"))`), `${path} 必须懒加载`);
  }
  assert.ok(layout.includes("loadingComponent: AsyncPanelLoading"));
  assert.ok(layout.includes('kind: "loading"'));
  // 首次打开前不加载共享目录，关闭后仍由组件跟踪归档和重试状态。
  assert.match(layout, /<ShareDirectory v-if="shareMounted" :open="shareOpen"/);
  assert.match(layout, /watch\(shareOpen, .*shareMounted\.value = true.*once: true/);
  assert.doesNotMatch(layout, /shareMounted\.value = false/);
  assert.ok(!/^import SettingsPanel from/m.test(layout));
  assert.ok(!/^import FavoritePanel from/m.test(layout));
});
