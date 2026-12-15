import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { join } from "node:path";
import test, { beforeEach } from "node:test";
import { pathToFileURL } from "node:url";

const SRC = join(import.meta.dirname, "..");
const apiMock = "data:text/javascript,export const api = globalThis.__filePreviewApi;";
const thumbMock = "data:text/javascript,export async function bubbleImageBytes(bytes, name) { return globalThis.__filePreviewThumbEncoder(bytes, name); }";
registerHooks({
  resolve(specifier, context, nextResolve) {
    if (specifier === "@/api") return nextResolve(apiMock, context);
    if (specifier === "@/utils/imageThumbnail") return nextResolve(thumbMock, context);
    if (!specifier.startsWith("@/")) return nextResolve(specifier, context);
    const base = join(SRC, specifier.slice(2));
    const file = [base, `${base}.ts`, join(base, "index.ts")].find((candidate) => existsSync(candidate))!;
    return nextResolve(pathToFileURL(file).href, context);
  },
});

const globals = globalThis as typeof globalThis & {
  __filePreviewApi: Record<string, (...args: any[]) => Promise<any>>;
  __filePreviewThumbEncoder: (bytes: Uint8Array, name: string) => Promise<{ bytes: Uint8Array; mime: string; thumbnailed: boolean }>;
};
globals.__filePreviewApi = {};
globals.__filePreviewThumbEncoder = async (bytes, name) => ({ bytes, mime: name.endsWith(".png") ? "image/png" : "image/jpeg", thumbnailed: false });
const fp = await import("./filePreview.ts");

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}
const bytes = () => new Uint8Array([1, 2, 3]).buffer;
let revoked: string[];
const nativeRevoke = URL.revokeObjectURL.bind(URL);
beforeEach(() => {
  fp.clearFilePreviews();
  revoked = [];
  URL.revokeObjectURL = (url: string) => { revoked.push(url); nativeRevoke(url); };
  for (const key of Object.keys(globals.__filePreviewApi)) delete globals.__filePreviewApi[key];
  globals.__filePreviewThumbEncoder = async (value, name) => ({ bytes: value, mime: name.endsWith(".png") ? "image/png" : "image/jpeg", thumbnailed: false });
});

test("full 在途去重；invalidate 后旧结果不得回填，新 Promise 不被旧 finally 摘掉", async () => {
  const oldRead = deferred<ArrayBuffer>();
  const newRead = deferred<ArrayBuffer>();
  let calls = 0;
  globals.__filePreviewApi.readFilePreview = () => (++calls === 1 ? oldRead.promise : newRead.promise);
  const oldResult = fp.loadFilePreview("m1", "image", "a.png");
  assert.equal(fp.loadFilePreview("m1", "image", "a.png"), oldResult);
  fp.invalidateFilePreview("m1");
  const newResult = fp.loadFilePreview("m1", "image", "a.png");
  assert.notEqual(newResult, oldResult);
  oldRead.resolve(bytes());
  assert.deepEqual(await oldResult, {}, "旧字节必须丢弃，不能写进新缓存");
  assert.equal(fp.loadFilePreview("m1", "image", "a.png"), newResult, "旧 Promise finally 误删了新在途");
  newRead.resolve(bytes());
  const fresh = await newResult;
  assert.ok(fresh.url);
  assert.equal(await fp.loadFilePreview("m1", "image", "a.png"), fresh);
  assert.equal(calls, 2);
});

test("旧失败不得写新世代 negative；invalidate 清 full/thumb/inflight/negative", async () => {
  const oldRead = deferred<ArrayBuffer>();
  let calls = 0;
  globals.__filePreviewApi.readFilePreview = () => {
    calls += 1;
    if (calls === 1) return oldRead.promise;
    return Promise.reject(new Error("EIO: temporary"));
  };
  const oldResult = fp.loadFilePreview("m2", "image", "a.png");
  fp.invalidateFilePreview("m2");
  oldRead.reject(new Error("EIO: old generation"));
  assert.deepEqual(await oldResult, {});
  assert.deepEqual(await fp.loadFilePreview("m2", "image", "a.png"), {});
  assert.equal(calls, 2, "旧失败若写 negative，会挡住新世代的第一次读取");
  assert.deepEqual(await fp.loadFilePreview("m2", "image", "a.png"), {});
  assert.equal(calls, 2, "当前世代的暂时失败进入 10s negative");
  fp.invalidateFilePreview("m2");
  globals.__filePreviewApi.readFilePreview = async () => { calls += 1; return bytes(); };
  assert.ok((await fp.loadFilePreview("m2", "image", "a.png")).url);
  assert.equal(calls, 3, "invalidate 必须清 negative，允许字节落盘后重读");
});

test("thumb 压缩竞态：失效后独占 URL 回收，旧缩略图不回填", async () => {
  globals.__filePreviewApi.readFilePreview = async () => bytes();
  const encode = deferred<{ bytes: Uint8Array; mime: string; thumbnailed: boolean }>();
  const started = deferred<void>();
  globals.__filePreviewThumbEncoder = () => { started.resolve(); return encode.promise; };
  const old = fp.loadThumbPreview("m3", "a.png");
  await started.promise;
  const ownUrl = `blob:stale-${Math.random()}`;
  const nativeCreate = URL.createObjectURL.bind(URL);
  URL.createObjectURL = () => { fp.dropThumbPreview("m3"); return ownUrl; };
  encode.resolve({ bytes: new Uint8Array([9]), mime: "image/jpeg", thumbnailed: true });
  assert.deepEqual(await old, {});
  assert.ok(revoked.includes(ownUrl), "失效后尚未入缓存的缩略图 URL 必须由本次回收");
  URL.createObjectURL = nativeCreate;
});

test("thumb 陈旧回退绝不 revoke 共享原图 URL；dropThumb 只清 thumb", async () => {
  globals.__filePreviewApi.readFilePreview = async () => bytes();
  const original = await fp.loadFilePreview("m4", "image", "a.png");
  const raw = deferred<{ arrayBuffer: () => Promise<ArrayBuffer> }>();
  const nativeFetch = globalThis.fetch;
  globalThis.fetch = (() => raw.promise) as unknown as typeof fetch;
  const old = fp.loadThumbPreview("m4", "a.png");
  await Promise.resolve();
  fp.dropThumbPreview("m4");
  raw.resolve({ arrayBuffer: async () => bytes() });
  assert.deepEqual(await old, {});
  assert.equal(revoked.includes(original.url!), false, "共享原图 URL 只能由 full LRU 回收");
  globalThis.fetch = nativeFetch;
  const fallback = await fp.loadThumbPreview("m4", "a.png");
  assert.equal(fallback.url, original.url, "thumb 失效不应逼迫原图重读");
});

test("clearFilePreviews 同时清 full/thumb 并只 revoke 缓存拥有的 URL", async () => {
  let creates = 0;
  globals.__filePreviewApi.readFilePreview = async () => bytes();
  globals.__filePreviewThumbEncoder = async () => ({ bytes: new Uint8Array([7]), mime: "image/jpeg", thumbnailed: true });
  const nativeCreate = URL.createObjectURL.bind(URL);
  URL.createObjectURL = () => `blob:owned-${++creates}`;
  const nativeFetch = globalThis.fetch;
  globalThis.fetch = (async () => ({ arrayBuffer: async () => bytes() })) as unknown as typeof fetch;
  const full = await fp.loadFilePreview("m5", "image", "a.png");
  const thumb = await fp.loadThumbPreview("m5", "a.png");
  assert.notEqual(full.url, thumb.url);
  fp.clearFilePreviews();
  assert.deepEqual(new Set(revoked), new Set([full.url, thumb.url]));
  URL.createObjectURL = nativeCreate;
  globalThis.fetch = nativeFetch;
});

test("清空后旧请求不得污染新缓存，新结果也不得被旧结果覆盖", async () => {
  const oldRead = deferred<ArrayBuffer>();
  const newRead = deferred<ArrayBuffer>();
  let calls = 0;
  globals.__filePreviewApi.readFilePreview = () => (++calls === 1 ? oldRead.promise : newRead.promise);
  const oldResult = fp.loadFilePreview("clear-race", "image", "old.png");
  fp.clearFilePreviews();
  const newResult = fp.loadFilePreview("clear-race", "image", "new.png");
  newRead.resolve(new Uint8Array([2]).buffer);
  const fresh = await newResult;
  oldRead.resolve(new Uint8Array([1]).buffer);
  assert.deepEqual(await oldResult, {}, "清空前的旧字节不得写回新缓存");
  const cached = await fp.loadFilePreview("clear-race", "image", "new.png");
  assert.equal(cached.url, fresh.url, "第三次读取必须命中新结果，而不是旧请求覆盖后的 URL");
  assert.equal(calls, 2);
});

test("生产接线：full/thumb/content/sticker 都用世代守卫，清理入口统一", () => {
  const src = readFileSync(join(import.meta.dirname, "filePreview.ts"), "utf8");
  for (const key of ["msgId", "key", "cid"]) {
    assert.ok(src.includes(`generationOf(${key}) === generation`), `${key} 缺世代守卫`);
  }
  assert.match(src, /dropFilePreview\(msgId\);[\s\S]{0,80}clearNegative\(`thumb:\$\{msgId\}`\)/);
  assert.match(src, /cache\.clear\(\);\s*thumbCache\.clear\(\);\s*inflight\.reset\(\);\s*thumbInflight\.reset\(\);\s*negativeUntil\.clear\(\)/);
});

test("气泡缩略图尺寸按 DPR 换算并夹到 [96,416]（1x 屏不按 2x 解码）", () => {
  assert.equal(fp.bubbleThumbMaxEdge(1), 288, "1x 屏只要 288（气泡最大显示 288 CSS px）");
  assert.equal(fp.bubbleThumbMaxEdge(1.25), 360, "1.25x 屏要 360");
  assert.equal(fp.bubbleThumbMaxEdge(2), 416, "2x 屏理论要 576，但后端封顶 416");
  assert.equal(fp.bubbleThumbMaxEdge(0.5), 144);
  assert.equal(fp.bubbleThumbMaxEdge(0), 288, "非法 DPR 回落 1x，不许变成 0 边长");
  assert.equal(fp.bubbleThumbMaxEdge(Number.NaN), 288);
});

test("thumb 主路径走后端缩略图：不读原图、结果入缓存、二次不重复 IPC", async () => {
  let fullReads = 0;
  let thumbCalls = 0;
  let seenEdge: number | null = null;
  globals.__filePreviewApi.readFilePreview = async () => {
    fullReads += 1;
    return bytes();
  };
  globals.__filePreviewApi.readImageThumb = async (_msgId: string, edge: number) => {
    thumbCalls += 1;
    seenEdge = edge;
    return new Uint8Array([1, 2, 3, 4]).buffer;
  };
  const first = await fp.loadThumbPreview("m9", "a.png");
  assert.ok(first.url, "必须拿到缩略图 URL");
  assert.equal(fullReads, 0, "主路径不许再读原图（这正是内存修复的全部意义）");
  assert.equal(thumbCalls, 1);
  assert.equal(seenEdge, 288, "Node 里没有 window ⇒ 按 1x 传 288，不许写死 416");
  assert.equal(await fp.loadThumbPreview("m9", "a.png"), first, "缩略图必须走缓存");
  assert.equal(thumbCalls, 1, "二次挂载不许再发 IPC");
});

test("thumb 回退：后端缩略图失败时必须照常显示图（旧路径）", async () => {
  let fullReads = 0;
  globals.__filePreviewApi.readFilePreview = async () => {
    fullReads += 1;
    return bytes();
  };
  globals.__filePreviewApi.readImageThumb = async () => {
    throw new Error("THUMB_UNSUPPORTED");
  };
  globals.__filePreviewThumbEncoder = async () => ({ bytes: new Uint8Array([7]), mime: "image/jpeg", thumbnailed: true });
  const nativeFetch = globalThis.fetch;
  globalThis.fetch = (async () => ({ arrayBuffer: async () => bytes() })) as unknown as typeof fetch;
  const r = await fp.loadThumbPreview("m10", "a.gif");
  assert.ok(r.url, "后端缩略图失败 ⇒ 必须回退并返回可渲染 URL");
  assert.equal(fullReads, 1, "回退路径才读原图");
  globalThis.fetch = nativeFetch;
});
