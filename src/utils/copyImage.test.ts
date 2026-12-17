import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test, type TestContext } from "node:test";
import { copyImageToClipboard } from "./copyImage.ts";

function installGlobal(t: TestContext, name: string, value: unknown): void {
  const previous = Object.getOwnPropertyDescriptor(globalThis, name);
  Object.defineProperty(globalThis, name, { value, configurable: true, writable: true });
  t.after(() => {
    if (previous) Object.defineProperty(globalThis, name, previous);
    else delete (globalThis as Record<string, unknown>)[name];
  });
}

class FakeClipboardItem {
  data: Record<string, Blob>;
  constructor(data: Record<string, Blob>) {
    this.data = data;
  }
}

function installClipboard(t: TestContext, write: (items: FakeClipboardItem[]) => Promise<void>) {
  const written: FakeClipboardItem[] = [];
  installGlobal(t, "ClipboardItem", FakeClipboardItem);
  installGlobal(t, "navigator", {
    clipboard: {
      write: async (items: FakeClipboardItem[]) => {
        written.push(...items);
        await write(written);
      },
    },
  });
  return written;
}

test("copyImageToClipboard：data URL 直接解码，不调用会被 CSP 拦截的 fetch", async (t) => {
  const written = installClipboard(t, async () => {});
  installGlobal(t, "fetch", (() => {
    throw new Error("fetch must not be called for data URLs");
  }) as unknown as typeof fetch);
  await copyImageToClipboard("data:image/png;base64,cG5n");
  assert.equal(written.length, 1);
  const blob = written[0].data["image/png"];
  assert.equal(blob.type, "image/png");
  assert.equal(await blob.text(), "png");
});

test("copyImageToClipboard：PNG 保留原字节，不经过 canvas", async (t) => {
  const png = new Blob(["original png bytes"], { type: "image/png" });
  const written = installClipboard(t, async () => {});
  t.mock.method(globalThis, "fetch", (async () => ({
    ok: true,
    status: 200,
    blob: async () => png,
  })) as unknown as typeof fetch);

  await copyImageToClipboard("blob:image");

  assert.equal(written.length, 1);
  assert.deepEqual(Object.keys(written[0].data), ["image/png"]);
  assert.equal(written[0].data["image/png"], png, "PNG 必须逐字节保留，不能重编码");
});

test("copyImageToClipboard：非 PNG 重绘为静态 PNG，并释放对象 URL", async (t) => {
  const source = new Blob(["animated bytes"], { type: "image/gif" });
  const converted = new Blob(["static png"], { type: "image/png" });
  const written = installClipboard(t, async () => {});
  const drawCalls: unknown[][] = [];
  let revoked = "";
  const canvas = {
    width: 0,
    height: 0,
    getContext: () => ({ drawImage: (...args: unknown[]) => { drawCalls.push(args); } }),
    toBlob: (done: (blob: Blob | null) => void) => { done(converted); },
  };
  class FakeImage {
    naturalWidth = 4;
    naturalHeight = 3;
    src = "";
    async decode() {}
  }
  installGlobal(t, "Image", FakeImage);
  installGlobal(t, "document", { createElement: () => canvas });
  t.mock.method(globalThis, "fetch", (async () => ({
    ok: true,
    status: 200,
    blob: async () => source,
  })) as unknown as typeof fetch);
  t.mock.method(URL, "createObjectURL", (() => "blob:copy-source") as typeof URL.createObjectURL);
  t.mock.method(URL, "revokeObjectURL", ((url: string) => { revoked = url; }) as typeof URL.revokeObjectURL);

  await copyImageToClipboard("blob:image");

  assert.equal(canvas.width, 4);
  assert.equal(canvas.height, 3);
  assert.equal(drawCalls.length, 1, "非 PNG 必须真的重绘，不能把 GIF/WebP 字节冒充 PNG");
  assert.equal(written[0].data["image/png"], converted);
  assert.equal(revoked, "blob:copy-source", "对象 URL 必须释放");
});

test("copyImageToClipboard：剪贴板拒绝写入时把错误抛给共用反馈层", async (t) => {
  const png = new Blob(["png"], { type: "image/png" });
  installClipboard(t, async () => { throw new Error("clipboard denied"); });
  t.mock.method(globalThis, "fetch", (async () => ({
    ok: true,
    status: 200,
    blob: async () => png,
  })) as unknown as typeof fetch);

  await assert.rejects(copyImageToClipboard("blob:image"), /clipboard denied/);
});

test("接线：消息气泡与灯箱共用复制工具和失败文案，右键保留保存并新增复制", () => {
  const item = readFileSync(new URL("../components/MessageItem.vue", import.meta.url), "utf8");
  const lightbox = readFileSync(new URL("../components/message/ImageLightbox.vue", import.meta.url), "utf8");
  for (const [name, src] of [["MessageItem", item], ["ImageLightbox", lightbox]] as const) {
    assert.match(src, /import \{ copyImageToClipboard \} from "@\/utils\/copyImage"/, `${name} 没走共享复制工具`);
    assert.doesNotMatch(src, /new ClipboardItem|async function toPngBlob/, `${name} 又抄了一份字节/转换/ClipboardItem 实现`);
    assert.match(src, /app\.toast\(t\("msg\.copyImageFail"\), "error"\)/, `${name} 没共用失败文案`);
  }
  const menu = lightbox.slice(lightbox.indexOf("<!-- 右键菜单"));
  const copyAt = menu.indexOf('@select="copyImage"');
  const saveAt = menu.indexOf('@select="saveImage"');
  assert.ok(copyAt >= 0 && saveAt > copyAt, "右键菜单必须新增复制且保留保存");
});
