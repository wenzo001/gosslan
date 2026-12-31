import { afterEach, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { useAppStore } from "./useAppStore";

vi.mock("@/utils/platform", async (original) => ({
  ...await original<typeof import("@/utils/platform")>(),
  isAndroid: true,
  isMobilePlatform: true,
}));

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  document.documentElement.classList.remove("dark", "theme-switching");
});

it("sends the resolved app appearance to Android even when the OS stays dark", () => {
  const setDark = vi.fn();
  vi.stubGlobal("GosslanSystemBars", { setDark });
  const match = window.matchMedia.bind(window);
  vi.spyOn(window, "matchMedia").mockImplementation(query => {
    const media = match(query);
    if (query.includes("prefers-color-scheme")) Object.defineProperty(media, "matches", { value: true });
    return media;
  });
  setActivePinia(createPinia());
  const app = useAppStore();
  app.setAppearance("light");
  expect(document.documentElement.classList.contains("dark")).toBe(false);
  expect(setDark).toHaveBeenLastCalledWith(false);
  app.setAppearance("dark");
  expect(setDark).toHaveBeenLastCalledWith(true);
  app.setAppearance("light");
  expect(setDark).toHaveBeenLastCalledWith(false);
});
