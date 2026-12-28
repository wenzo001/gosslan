/**
 * 群保护级别徽标的判据：读得到才下结论、只有后端明确回 v2 才显示新版、读失败不沿用
 * 旧 v2；`groups-updated` 只失效当前打开的那一格。
 *
 * 组件运行时挂载成本高（GroupMemberPanel 依赖完整 store / 路由 / 弹窗环境），这里按
 * 本仓对成员面板既有的**源码形状守卫**（见 `groupMemberPanel.test.ts`）钉接线，纯映射与
 * 查询失效用真实 QueryClient 验行为。
 */
import assert from "node:assert/strict";
import test, { afterEach } from "node:test";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { QueryClient } from "@tanstack/vue-query";
import {
  GROUP_PROTECTION_QUERY,
  groupManagementAllowed,
  groupProtectionEventAffects,
  groupProtectionKey,
  groupProtectionView,
  invalidateGroupProtection,
} from "./groupProtection.ts";
import { zhCN, enUS } from "../i18n/locales.ts";

const read = (rel: string) => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), "utf8");
const panelSrc = read("../components/GroupMemberPanel.vue");
const apiSrc = read("../api/index.ts");

// 每个 QueryClient 都挂着 5 分钟的 gc 定时器；不清掉 node:test 会等它自然到期才退出。
const clients: QueryClient[] = [];
const client = () => {
  const qc = new QueryClient();
  clients.push(qc);
  return qc;
};
afterEach(() => {
  while (clients.length) clients.pop()?.clear();
});

test("只有后端明确回 v2 才显示新版；未知值、读取失败（含旧缓存为 v2 时）一律不当成 v2", () => {
  assert.equal(groupProtectionView({ fetching: false, failed: false, data: "v2" }), "v2");
  assert.equal(groupProtectionView({ fetching: false, failed: false, data: "legacy" }), "legacy");
  // 后端新三态之一：有签名治理权威但当前保护能力不完整（如缺当前群钥）⇒ 未知，绝不显示 v2。
  assert.equal(groupProtectionView({ fetching: false, failed: false, data: "unknown" }), "unknown");
  for (const data of ["", "V2", "v2 ", "legacy/v2", null, 1, { level: "v2" }]) {
    assert.equal(
      groupProtectionView({ fetching: false, failed: false, data }),
      "unknown",
      `非预期返回值 ${JSON.stringify(data)} 不得显示为新版保护`,
    );
  }
  // 反例自证：缓存里还留着上次的 "v2"，但这次刷新失败 ⇒ 必须是 unknown（不能沿用旧 v2）。
  assert.equal(groupProtectionView({ fetching: false, failed: true, data: "v2" }), "unknown");
  assert.equal(groupProtectionView({ fetching: false, failed: true, data: "legacy" }), "unknown");
  assert.equal(groupProtectionView({ fetching: false, failed: true, data: undefined }), "unknown");
});

test("读取中不抢跑：首次读取、重开重拉、失效重拉都返回 null（旧缓存的 v2 不许顶替本次结果）", () => {
  assert.equal(groupProtectionView({ fetching: true, failed: false, data: undefined }), null);
  assert.equal(groupProtectionView({ fetching: true, failed: false, data: "v2" }), null);
  assert.equal(groupProtectionView({ fetching: true, failed: false, data: "legacy" }), null);
  assert.equal(groupProtectionView({ fetching: false, failed: false, data: undefined }), null);
});

test("管理入口：读取失败连群主也关闭；刷新中保留已成功档位；成功 unknown 仍保留群主管理权", () => {
  const state = (patch: Record<string, unknown>) => ({
    isOwner: false,
    isAdmin: false,
    failed: false,
    data: "legacy",
    ...patch,
  });
  assert.equal(
    groupManagementAllowed(state({ isOwner: true, failed: true, data: "v2" })),
    false,
    "保护/治理读取失败时后端会拒绝群主，界面不得继续显示可用管理入口",
  );
  for (const data of ["legacy", "v2", "unknown"]) {
    assert.equal(
      groupManagementAllowed(state({ isOwner: true, data })),
      true,
      `群主的可读成功档位 ${data} 必须保留管理入口`,
    );
  }
  assert.equal(
    groupManagementAllowed(state({ isOwner: true, data: undefined })),
    true,
    "首次查询未返回前群主入口不抢先隐藏",
  );
  assert.equal(
    groupManagementAllowed(state({ isAdmin: true, data: "legacy" })),
    true,
    "legacy 管理员在刷新（data 仍为上次成功值）时必须保留管理入口",
  );
  assert.equal(
    groupManagementAllowed(state({ isAdmin: true, failed: true, data: "legacy" })),
    false,
    "读取失败时管理员入口关闭",
  );
  for (const data of ["v2", "unknown", undefined]) {
    assert.equal(
      groupManagementAllowed(state({ isAdmin: true, data })),
      false,
      `管理员在 ${String(data)} 下不得获得管理入口`,
    );
  }
  assert.equal(groupManagementAllowed(state({ data: null })), false);
});

test("groups-updated 事件只影响当前打开的群；空载荷时保守地失效当前群", () => {
  assert.equal(groupProtectionEventAffects("g1", "g1"), true);
  assert.equal(groupProtectionEventAffects("g2", "g1"), false, "别的群变了不该重读本群");
  assert.equal(groupProtectionEventAffects("", "g1"), true, "无载荷旧事件保守失效当前群");
  assert.equal(groupProtectionEventAffects("g1", null), false, "面板没开着时不动作");
});

test("按群分键；事件失效只打当前群，不误伤别的群", async () => {
  const qc = client();
  await qc.fetchQuery({ queryKey: groupProtectionKey("g1"), queryFn: async () => "v2" });
  await qc.fetchQuery({ queryKey: groupProtectionKey("g2"), queryFn: async () => "legacy" });

  assert.deepEqual([...groupProtectionKey("g1")], [GROUP_PROTECTION_QUERY, "g1"]);
  assert.equal(qc.getQueryData<string>(groupProtectionKey("g1")), "v2");
  assert.equal(qc.getQueryData<string>(groupProtectionKey("g2")), "legacy");

  await invalidateGroupProtection(qc, "g1");
  assert.equal(qc.getQueryCache().find({ queryKey: groupProtectionKey("g1") })?.state.isInvalidated, true);
  assert.equal(qc.getQueryCache().find({ queryKey: groupProtectionKey("g2") })?.state.isInvalidated, false);

  await invalidateGroupProtection(qc);
  assert.equal(qc.getQueryCache().find({ queryKey: groupProtectionKey("g2") })?.state.isInvalidated, true);
});

test("保护级别文案中英对称、三档互不相同，并由 t() 字面量取用", () => {
  const keys = [
    "group.protection.v2",
    "group.protection.v2Hint",
    "group.protection.legacy",
    "group.protection.legacyHint",
    "group.protection.unknown",
    "group.protection.unknownHint",
  ];
  for (const k of keys) {
    assert.ok(zhCN[k]?.trim(), `zh-CN 缺少 ${k}`);
    assert.ok(enUS[k]?.trim(), `en-US 缺少 ${k}`);
    assert.ok(panelSrc.includes(`t("${k}")`), `GroupMemberPanel 没有用 t("${k}") 取文案`);
  }
  const zhLabels = [zhCN["group.protection.v2"], zhCN["group.protection.legacy"], zhCN["group.protection.unknown"]];
  const enLabels = [enUS["group.protection.v2"], enUS["group.protection.legacy"], enUS["group.protection.unknown"]];
  assert.equal(new Set(zhLabels).size, 3, "中文三档徽标文案必须互不相同");
  assert.equal(new Set(enLabels).size, 3, "英文三档徽标文案必须互不相同");
});

test("成员面板接线：打开/切群按群分键查询，groups-updated 只失效当前群，卸载时解绑", () => {
  // 查询按群分键 + enabled 跟 open/groupId；失败态优先于 data（不把旧 v2 顶上去）。
  assert.match(panelSrc, /queryKey: groupProtectionKey\(gid \?\? ""\)/);
  assert.match(panelSrc, /queryFn: \(\) => api\.getGroupProtectionLevel\(gid as string\)/);
  assert.match(panelSrc, /enabled: props\.open && !!gid/);
  assert.match(panelSrc, /fetching: protectionQuery\.isFetching\.value/);
  assert.match(panelSrc, /failed: protectionQuery\.isError\.value/);
  assert.match(panelSrc, /data: protectionQuery\.data\.value/);
  assert.match(panelSrc, /groupManagementAllowed\(\{/);
  assert.match(panelSrc, /failed: protectionQuery\.isError\.value/);
  assert.match(panelSrc, /data: protectionQuery\.data\.value/);
  assert.doesNotMatch(panelSrc, /canManage\s*=\s*computed\([^)]*isOwner\.value\s*\|\|\s*isAdmin\.value/);
  assert.match(panelSrc, /groupProtectionView\(\{/);
  // 关面板 / 换群时清掉上一群缓存，重开不会先闪旧 v2。
  assert.match(panelSrc, /queryClient\.removeQueries\(\{ queryKey: groupProtectionKey\(prevGid\) \}\)/);
  // 事件失效：面板开着时订阅 groups-updated，命中当前群才失效；卸载/关闭都释放监听。
  assert.match(panelSrc, /\.onGroupsUpdated\(\(changed\) => \{/);
  assert.match(panelSrc, /groupProtectionEventAffects\(changed, props\.groupId\)/);
  assert.match(panelSrc, /invalidateGroupProtection\(queryClient, props\.groupId\)/);
  assert.match(panelSrc, /onUnmounted\(\(\) => protectionScope\?\.dispose\(\)\)/);
  // 只读徽标：三态可见、带数据属性供探针/样式区分，且不绑定任何点击/禁用行为。
  assert.match(panelSrc, /data-group-protection/);
  assert.match(panelSrc, /:data-protection-level="protectionView"/);
  assert.match(panelSrc, /:title="protectionHint"/);
  assert.ok(
    !/<(button|input|select)[^>]*data-group-protection/.test(panelSrc),
    "保护级别只做提示，不得变成可操作/阻塞控件",
  );
});

test("API 接线：命令名与参数和后端一致；事件封装消费 groups-updated", () => {
  assert.match(
    apiSrc,
    /getGroupProtectionLevel:\s*\(groupId: string\)\s*=>\s*invoke<string>\("get_group_protection_level",\s*\{ groupId \}\)/,
    "api.getGroupProtectionLevel 必须调用 get_group_protection_level 并传 groupId（后端 snake_case）",
  );
  assert.match(
    apiSrc,
    /onGroupsUpdated:\s*\(cb: \(groupId: string\) => void\)\s*=>\s*listen<string>\("groups-updated"/,
    "api.onGroupsUpdated 必须监听 groups-updated 事件",
  );
});
