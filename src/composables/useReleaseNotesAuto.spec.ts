import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { defineComponent, nextTick, reactive, ref } from "vue";
import { mount, type VueWrapper } from "@vue/test-utils";

const deviceState = reactive<{ pending: unknown }>({ pending: null });
const shareState = reactive<{ pending: unknown }>({ pending: null });
const loadReleaseNotesData = vi.fn<() => Promise<{ CHANGELOG_RAW: string }>>();

vi.mock("@/stores/useDeviceAuthStore", () => ({
  useDeviceAuthStore: () => deviceState,
}));
vi.mock("@/stores/useShareStore", () => ({
  useShareStore: () => shareState,
}));
vi.mock("@/data/releaseNotesLoader", () => ({
  loadReleaseNotesData: () => loadReleaseNotesData(),
}));

import { useReleaseNotesAuto } from "./useReleaseNotesAuto";
import { RELEASE_NOTES_SEEN_KEY } from "@/utils/releaseNotesStorage";
import { storageGet, storageRemove, storageSet } from "@/utils/safeStorage";

const CHANGELOG = `# Changelog
## [7.19.0] - 2026-12-15
body 7.19
## [7.18.0] - 2026-12-11
body 7.18
`;

function deferred<T>() {
  let resolve!: (v: T) => void;
  const promise = new Promise<T>((r) => {
    resolve = r;
  });
  return { promise, resolve };
}

async function flush() {
  await nextTick();
  await Promise.resolve();
  await nextTick();
}

describe("useReleaseNotesAuto：加载期间阻塞竞态", () => {
  let wrapper: VueWrapper | null = null;

  async function mountAuto() {
    let auto!: ReturnType<typeof useReleaseNotesAuto>;
    const C = defineComponent({
      setup() {
        auto = useReleaseNotesAuto({
          crash: () => false,
          mismatch: () => false,
          stall: () => false,
          currentVersion: "7.19.0",
        });
        return () => null;
      },
    });
    wrapper = mount(C);
    return auto;
  }

  async function startLoad(auto: ReturnType<typeof useReleaseNotesAuto>) {
    const d = deferred<{ CHANGELOG_RAW: string }>();
    loadReleaseNotesData.mockReturnValueOnce(d.promise);
    const p = auto.maybeShow(false);
    await vi.advanceTimersByTimeAsync(650);
    return { d, p };
  }

  beforeEach(() => {
    vi.useFakeTimers();
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" });
    storageRemove(RELEASE_NOTES_SEEN_KEY);
    storageSet(RELEASE_NOTES_SEEN_KEY, "7.18.0");
    deviceState.pending = null;
    shareState.pending = null;
    loadReleaseNotesData.mockReset();
  });

  afterEach(() => {
    wrapper?.unmount();
    wrapper = null;
    vi.useRealTimers();
  });

  it("普通启动弹窗关闭后无需再次切换窗口即可显示升级内容", async () => {
    const auto = await mountAuto();
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    document.body.appendChild(dialog);
    try {
      const { d, p } = await startLoad(auto);
      await p;
      expect(loadReleaseNotesData).not.toHaveBeenCalled();
      d.resolve({ CHANGELOG_RAW: CHANGELOG });
      dialog.remove();
      await vi.waitFor(() => expect(auto.open.value).toBe(true));
      expect(loadReleaseNotesData).toHaveBeenCalledTimes(1);
      auto.close();
      expect(storageGet(RELEASE_NOTES_SEEN_KEY)).toBe("7.19.0");
    } finally {
      dialog.remove();
    }
  });

  it("启动已有弹窗，关闭时仍有认证阻塞，全部解除后自动显示且只加载一次", async () => {
    const auto = await mountAuto();
    const dialog = document.createElement("div");
    dialog.setAttribute("role", "dialog");
    document.body.appendChild(dialog);
    try {
      const { d, p } = await startLoad(auto);
      await p;
      expect(loadReleaseNotesData).not.toHaveBeenCalled();
      window.dispatchEvent(new Event("focus"));
      deviceState.pending = { id: "auth" };
      dialog.remove();
      await vi.advanceTimersByTimeAsync(10);
      await flush();
      expect(auto.open.value).toBe(false);
      deviceState.pending = null;
      d.resolve({ CHANGELOG_RAW: CHANGELOG });
      await vi.waitFor(() => expect(auto.open.value).toBe(true));
      expect(loadReleaseNotesData).toHaveBeenCalledTimes(1);
      expect(storageGet(RELEASE_NOTES_SEEN_KEY)).toBe("7.18.0");
    } finally {
      dialog.remove();
    }
  });

  it("设备认证权限框在加载期间出现：不打开、不写 seen；解除后重试打开，主动关闭才写 seen", async () => {
    const auto = await mountAuto();
    const { d, p } = await startLoad(auto);
    deviceState.pending = { id: "auth-1" };
    d.resolve({ CHANGELOG_RAW: CHANGELOG });
    await p;
    await flush();
    expect(auto.open.value).toBe(false);
    expect(storageGet(RELEASE_NOTES_SEEN_KEY)).toBe("7.18.0");

    deviceState.pending = null;
    await flush();
    expect(auto.open.value).toBe(true);
    expect(auto.versions.value).toEqual(["7.19.0"]);
    expect(storageGet(RELEASE_NOTES_SEEN_KEY)).toBe("7.18.0");

    auto.close();
    expect(storageGet(RELEASE_NOTES_SEEN_KEY)).toBe("7.19.0");
  });

  it("分享框在加载期间出现：不打开、不写 seen；解除后打开", async () => {
    const auto = await mountAuto();
    const { d, p } = await startLoad(auto);
    shareState.pending = { shareId: "s-1" };
    d.resolve({ CHANGELOG_RAW: CHANGELOG });
    await p;
    await flush();
    expect(auto.open.value).toBe(false);
    expect(storageGet(RELEASE_NOTES_SEEN_KEY)).toBe("7.18.0");

    shareState.pending = null;
    await flush();
    expect(auto.open.value).toBe(true);
  });

  it("加载期间窗口失焦：不打开；重新获得焦点后按重试打开", async () => {
    const auto = await mountAuto();
    const { d, p } = await startLoad(auto);
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    d.resolve({ CHANGELOG_RAW: CHANGELOG });
    await p;
    await flush();
    expect(auto.open.value).toBe(false);
    expect(storageGet(RELEASE_NOTES_SEEN_KEY)).toBe("7.18.0");

    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    window.dispatchEvent(new Event("focus"));
    await flush();
    expect(auto.open.value).toBe(true);
  });

  it("已看过当前版本：不加载正文、不打开弹窗（本启动周期不再打扰）", async () => {
    storageSet(RELEASE_NOTES_SEEN_KEY, "7.19.0");
    const auto = await mountAuto();
    const p = auto.maybeShow(false);
    await vi.advanceTimersByTimeAsync(700);
    await p;
    await flush();
    expect(loadReleaseNotesData).not.toHaveBeenCalled();
    expect(auto.open.value).toBe(false);
  });

  it("自动弹窗展示后被崩溃/版本异常抢占：收起且不写 seen；解除后最多重试一次", async () => {
    const crashed = ref(false);
    let auto!: ReturnType<typeof useReleaseNotesAuto>;
    const C = defineComponent({
      setup() {
        auto = useReleaseNotesAuto({
          crash: () => crashed.value,
          mismatch: () => false,
          stall: () => false,
          currentVersion: "7.19.0",
        });
        return () => null;
      },
    });
    wrapper = mount(C);
    const d = deferred<{ CHANGELOG_RAW: string }>();
    loadReleaseNotesData.mockReturnValueOnce(d.promise);
    const p = auto.maybeShow(false);
    await vi.advanceTimersByTimeAsync(650);
    d.resolve({ CHANGELOG_RAW: CHANGELOG });
    await p;
    await flush();
    expect(auto.open.value).toBe(true);

    crashed.value = true;
    await flush();
    expect(auto.open.value).toBe(false);
    expect(storageGet(RELEASE_NOTES_SEEN_KEY)).toBe("7.18.0");

    crashed.value = false;
    window.dispatchEvent(new Event("focus"));
    await flush();
    expect(auto.open.value).toBe(true);
    auto.close();
    expect(storageGet(RELEASE_NOTES_SEEN_KEY)).toBe("7.19.0");
  });

  it("加载期间窗口隐藏：不打开；恢复可见且聚焦后按重试打开", async () => {
    const auto = await mountAuto();
    const { d, p } = await startLoad(auto);
    Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
    d.resolve({ CHANGELOG_RAW: CHANGELOG });
    await p;
    await flush();
    expect(auto.open.value).toBe(false);

    Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" });
    document.dispatchEvent(new Event("visibilitychange"));
    await flush();
    expect(auto.open.value).toBe(true);
  });
});
