// Execute the production bridge template against a local VM fixture. No browser,
// network, Tauri runtime or IPC is involved.
import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const template = fs.readFileSync(
  path.join(root, "src-tauri/src/external_link_window/bridge.js"),
  "utf8",
);

function render(origin = "https://app.example.test:8443", basePath = "/gosslan") {
  return template
    .replace("__GOSSLAN_APP_LINK_ORIGIN__", JSON.stringify(origin))
    .replace("__GOSSLAN_APP_LINK_BASE_PATH__", JSON.stringify(basePath))
    .replace("__GOSSLAN_APP_LINK_TOKEN__", JSON.stringify("fixture-token"))
    .replace("__GOSSLAN_SHARE_URL_LIMIT__", "2048")
    .replace("__GOSSLAN_SHARE_TITLE_LIMIT__", "300")
    .replace("__GOSSLAN_SHARE_TEXT_LIMIT__", "2000")
    .replace("__GOSSLAN_SHARE_BRIDGE_MAX_BYTES__", String(16 * 1024));
}

type Harness = {
  window: Record<string, any>;
  location: { origin: string; pathname: string; href: string };
  history: Record<string, (...args: any[]) => void>;
  navigator: { userActivation: { isActive: boolean } };
};

function harness(origin = "https://app.example.test:8443", pathname = "/gosslan/page"): Harness {
  const listeners = new Map<string, () => void>();
  const location = { origin, pathname, href: `${origin}${pathname}` };
  const navigator = { userActivation: { isActive: true } };
  const window: Record<string, any> = {
    location,
    addEventListener(name: string, callback: () => void) {
      listeners.set(name, callback);
    },
  };
  window.top = window;
  const history: Record<string, (...args: any[]) => void> = {};
  for (const method of ["pushState", "replaceState"]) {
    history[method] = (_state: unknown, _unused: string, next: string) => {
      location.pathname = next;
    };
  }
  vm.runInNewContext(render(), {
    window,
    location,
    history,
    URLSearchParams,
    TextEncoder,
    navigator,
    crypto: { randomUUID: () => "fixture-nonce" },
    console,
  });
  return { window, location, history, navigator };
}

test("narrow bridge exists only on the exact configured origin and base path", () => {
  assert.equal(typeof harness().window.gosslanShare?.share, "function");
  assert.equal(harness("https://evil.example.test", "/gosslan/page").window.gosslanShare, undefined);
  assert.equal(harness("https://app.example.test:8443", "/gosslanish/page").window.gosslanShare, undefined);
  assert.equal(harness("https://app.example.test:8443", "/outside").window.gosslanShare, undefined);
});

test("bridge emits the existing custom share scheme with bounded fields and a token", () => {
  const h = harness();
  (h.window as any).gosslanShare.share({
    url: "https://example.test/article",
    title: "标题",
    text: "hello world",
  });
  assert.ok(h.location.href.startsWith("gosslan://share?"));
  const target = new URL(h.location.href);
  assert.equal(target.hostname, "share");
  assert.equal(target.searchParams.get("url"), "https://example.test/article");
  assert.equal(target.searchParams.get("title"), "标题");
  assert.equal(target.searchParams.get("text"), "hello world");
  assert.equal(target.searchParams.get("origin"), "https://app.example.test:8443");
  assert.equal(target.searchParams.get("gosslan_bridge"), "fixture-token");
  assert.equal(target.searchParams.get("gosslan_nonce"), "fixture-nonce");
});

test("bridge rejects calls without transient user activation", () => {
  const h = harness();
  h.navigator.userActivation.isActive = false;
  assert.throws(() => (h.window as any).gosslanShare.share({ title: "hello" }), /user gesture/);
});

test("bridge rejects unknown, non-string, empty, per-field oversized and encoded oversized payloads", () => {
  const h = harness();
  const share = (h.window as any).gosslanShare.share;
  assert.throws(() => share(null), /expects an object/);
  assert.throws(() => share({ title: 1 }), /must be a string/);
  assert.throws(() => share({ secret: "x" }), /Unknown share field/);
  assert.throws(() => share({ title: "   " }), /empty/);
  assert.throws(() => share({ title: "x".repeat(301) }), /too long/);
  assert.throws(() => share({ text: "x".repeat(2001) }), /too long/);
  assert.throws(() => share({ url: `https://a.test/${"界".repeat(2000)}` }), /Encoded share payload/);
});

test("SPA history mutations remove and reinstall the bridge after revalidation", () => {
  const h = harness();
  assert.equal(typeof (h.window as any).gosslanShare?.share, "function");
  h.history.pushState({}, "", "/outside");
  assert.equal((h.window as any).gosslanShare, undefined);
  h.history.replaceState({}, "", "/gosslan/again");
  assert.equal(typeof (h.window as any).gosslanShare?.share, "function");
});

test("bridge template never references Tauri IPC and local HTML fixture covers navigation probes", () => {
  assert.ok(!template.includes("__TAURI"));
  assert.ok(!template.includes("invoke("));
  const fixture = fs.readFileSync(
    path.join(root, "src-tauri/tests/fixtures/external-link-window.html"),
    "utf8",
  );
  for (const id of ["share", "manual-share", "popup", "other-protocol", "spa-outside", "spa-inside"]) {
    assert.ok(fixture.includes(`id="${id}"`), `fixture missing #${id}`);
  }
});
