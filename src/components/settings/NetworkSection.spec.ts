import { flushPromises, shallowMount } from "@vue/test-utils";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import NetworkSection from "./NetworkSection.vue";
import { t } from "@/i18n";

const mocks = vi.hoisted(() => ({
  refreshInterfaces: vi.fn(),
  getRelayConfig: vi.fn(),
  getRelayStatuses: vi.fn(),
  checkRelayServer: vi.fn(),
  saveRelayConfig: vi.fn(),
}));
vi.mock("@/api", () => ({ api: { ...mocks, listRoutedEndpoints: async () => [] } }));
vi.mock("@/stores/useAppStore", () => ({
  useAppStore: () => ({
    relayPolicy: "all", interfaces: [], refreshInterfaces: mocks.refreshInterfaces,
    ensureBluetoothOn: vi.fn(), isChannelPending: () => false, toast: vi.fn(), toastError: vi.fn(),
  }),
}));
vi.mock("@/stores/useChatStore", () => ({ useChatStore: () => ({ friends: [] }) }));

function mountSection(active = true) {
  return shallowMount(NetworkSection, { props: { active }, global: { renderStubDefaultSlot: true } });
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval"] });
  mocks.getRelayConfig.mockResolvedValue({ enabled: true, server: "127.0.0.1:59993", token: "test" });
  mocks.getRelayStatuses.mockResolvedValue([]);
});
afterEach(() => {
  vi.useRealTimers();
  vi.resetAllMocks();
});

it("mounting an inactive network panel does not start polling", async () => {
  const w = mountSection(false);
  await flushPromises();
  expect(mocks.getRelayStatuses).not.toHaveBeenCalled();
  w.unmount();
});

it("does not start a timer after leaving during interface enumeration", async () => {
  let finish!: () => void;
  mocks.refreshInterfaces.mockReturnValue(new Promise<void>(resolve => { finish = resolve; }));
  const w = mountSection();
  w.unmount();
  finish();
  await flushPromises();
  await vi.advanceTimersByTimeAsync(6500);
  expect(mocks.getRelayStatuses).not.toHaveBeenCalled();
});

it("does not overlap slow status reads or poll disabled relay", async () => {
  mocks.getRelayStatuses.mockReturnValue(new Promise(() => {}));
  const w = mountSection();
  await flushPromises();
  await vi.advanceTimersByTimeAsync(6500);
  expect(mocks.getRelayStatuses).toHaveBeenCalledTimes(1);
  w.unmount();
  mocks.getRelayConfig.mockResolvedValue({ enabled: false, server: "", token: "" });
  const disabled = mountSection();
  await flushPromises();
  await vi.advanceTimersByTimeAsync(6500);
  expect(mocks.getRelayStatuses).toHaveBeenCalledTimes(1);
  disabled.unmount();
});

it.each(["rejected", "held"])("does not save a %s probe over an unsaved draft", async kind => {
  const w = mountSection();
  await flushPromises();
  const field = w.get('input[inputmode="url"]');
  await field.setValue("127.0.0.2");
  mocks.checkRelayServer.mockResolvedValue({ kind, server: "127.0.0.2:443" });
  const button = w.findAll("secondary-btn-stub").find(b => b.text() === t("settings.network.relayServer.check"));
  expect(button).toBeDefined();
  await button!.trigger("click");
  await flushPromises();
  expect(mocks.checkRelayServer).toHaveBeenCalledOnce();
  expect(mocks.saveRelayConfig).not.toHaveBeenCalled();
  w.unmount();
});

it.each([true, false])("only saves a discovered port if the saved address is still current (edited=%s)", async edited => {
  const w = mountSection();
  await flushPromises();
  const field = w.get('input[inputmode="url"]');
  await field.setValue("127.0.0.2");
  let finish!: () => void;
  mocks.saveRelayConfig.mockImplementation(async (enabled, server, token) => ({
    enabled, server: server.includes(":") ? server : server + ":59993", token,
  }));
  mocks.checkRelayServer.mockReturnValue(new Promise(resolve => {
    finish = () => resolve({ kind: "held", server: "127.0.0.2:443" });
  }));
  const save = w.findAll("primary-btn-stub").find(b => b.text() === t("settings.network.relayServer.save"));
  await save!.trigger("click");
  await flushPromises();
  expect(mocks.checkRelayServer).toHaveBeenCalledWith("127.0.0.2", "test");
  if (edited) await field.setValue("127.0.0.3");
  finish();
  await flushPromises();
  expect(mocks.saveRelayConfig).toHaveBeenCalledTimes(edited ? 1 : 2);
  expect((field.element as HTMLInputElement).value).toBe(edited ? "127.0.0.3" : "127.0.0.2:443");
  w.unmount();
});
