import { test } from "node:test";
import assert from "node:assert/strict";
import { defaultImageSaveName, saveImageWith, type SaveImageDeps } from "./saveImageCore.ts";

function deps(overrides: Partial<SaveImageDeps> = {}): SaveImageDeps & { calls: string[] } {
  const calls: string[] = [];
  return {
    calls,
    defaultName: () => {
      calls.push("name");
      return "image-1.png";
    },
    pickDestination: async (p) => {
      calls.push(`pick:${p}`);
      return "/tmp/a.png";
    },
    toBase64: async (url) => {
      calls.push(`bytes:${url}`);
      return "YmFzZTY0";
    },
    saveDataFile: async (b, dest) => {
      calls.push(`save:${b}:${dest}`);
    },
    saveMedia: async (src, dest) => {
      calls.push(`media:${src.msgId ?? src.cid}:${dest}`);
    },
    ...overrides,
  };
}

test("成功：选目的地 → 取字节 → 落盘，顺序与入参正确", async () => {
  const d = deps();
  assert.equal(await saveImageWith("blob:x", d), "saved");
  assert.deepEqual(d.calls, [
    "name",
    "pick:image-1.png",
    "bytes:blob:x",
    "save:YmFzZTY0:/tmp/a.png",
  ]);
});

test("有 msg_id / cid：走后端直接拷贝，不取字节、不走 base64", async () => {
  const d = deps();
  assert.equal(await saveImageWith("blob:x", d, { msgId: "m1" }), "saved");
  assert.deepEqual(d.calls, [
    "name",
    "pick:image-1.png",
    "media:m1:/tmp/a.png",
  ]);
});

test("源路径失败（乐观消息 / 已清理）：回退到字节路径，用户仍能保存", async () => {
  const d = deps();
  d.saveMedia = async (_src, dest) => {
    d.calls.push(`media-fail:${dest}`);
    throw new Error("文件不存在");
  };
  assert.equal(await saveImageWith("blob:x", d, { cid: "c1" }), "saved");
  assert.deepEqual(d.calls, [
    "name",
    "pick:image-1.png",
    "media-fail:/tmp/a.png",
    "bytes:blob:x",
    "save:YmFzZTY0:/tmp/a.png",
  ]);
});

test("桌面取消：null ⇒ cancelled，不取字节、不落盘", async () => {
  const d = deps({ pickDestination: async () => null });
  assert.equal(await saveImageWith("blob:x", d), "cancelled");
  assert.deepEqual(d.calls, ["name"]);
});

test("Android 取消：reject cancel ⇒ cancelled，不抛", async () => {
  const d = deps({
    pickDestination: async () => {
      throw new Error("File picker cancelled");
    },
  });
  assert.equal(await saveImageWith("blob:x", d), "cancelled");
  assert.ok(!d.calls.some((c) => c.startsWith("bytes:")));
});

test("图片另存默认名保留原展示名（含扩展名），非法字符与 Windows 保留名先处理", () => {
  assert.equal(defaultImageSaveName("报价.v2.png", "Image", 1), "报价.v2.png");
  assert.equal(defaultImageSaveName("C:\\Users\\me\\照片 1.jpg", "Image", 1), "照片 1.jpg", "路径段不能进默认名");
  assert.equal(defaultImageSaveName("a:b*c?.png", "Image", 1), "a_b_c_.png", "Windows 非法字符替换，扩展名保留");
  assert.equal(defaultImageSaveName("CON.png", "Image", 1), "_CON.png", "保留设备名不能直接作为文件基名");
  assert.equal(defaultImageSaveName("   ", "Image", 123), "Image-123.png", "没有原名才用带时间戳的兜底");
});

test("只有展示名、没有 msgId/cid 时不会误走后端路径拷贝，仍走字节另存", async () => {
  const d = deps();
  assert.equal(await saveImageWith("blob:x", d, { name: "照片.png" }), "saved");
  assert.deepEqual(d.calls, ["name", "pick:image-1.png", "bytes:blob:x", "save:YmFzZTY0:/tmp/a.png"]);
});

test("Android SAF 对象形状 {file} 也能落盘", async () => {
  const d = deps({ pickDestination: async () => ({ file: "content://x" }) });
  assert.equal(await saveImageWith("blob:x", d), "saved");
  assert.ok(d.calls.includes("save:YmFzZTY0:content://x"));
});

test("空字符串/空对象 ⇒ cancelled", async () => {
  for (const picked of ["", {}, { file: "" }]) {
    const d = deps({ pickDestination: async () => picked });
    assert.equal(await saveImageWith("blob:x", d), "cancelled");
  }
});

test("非取消错误原样抛出，且不取字节", async () => {
  const d = deps({
    pickDestination: async () => {
      throw new Error("permission denied");
    },
  });
  await assert.rejects(() => saveImageWith("blob:x", d), /permission denied/);
  assert.ok(!d.calls.some((c) => c.startsWith("bytes:")));
});

test("另存图片：超过上限时在 toBase64 之后立刻拒绝，不再走 IPC", async () => {
  let saved = false;
  const d = deps({
    toBase64: async () => "A".repeat(Math.ceil((8 * 1024 * 1024 + 8) * 4 / 3)),
    saveDataFile: async () => {
      saved = true;
    },
  });
  await assert.rejects(() => saveImageWith("/x.png", d), /IMAGE_TOO_LARGE/);
  assert.equal(saved, false, "超限不许调用 save_data_file");
});
