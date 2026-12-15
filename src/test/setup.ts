// T2 Vitest 环境：happy-dom 没有 Tauri 宿主，给 @tauri-apps/api 的 listen 一个最小桩，
// 让 useChatStore 等 store 创建时的订阅不抛未处理异常（测试只测组件行为，不调真实 IPC）。
const g = globalThis as unknown as Record<string, unknown>;
if (!g.__TAURI_INTERNALS__) {
  g.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    invoke: async () => null,
    transformCallback: (cb: unknown) => cb,
    convertFileSrc: (p: string) => p,
  };
}
if (!g.__TAURI_EVENT_PLUGIN_INTERNALS__) {
  g.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
}
