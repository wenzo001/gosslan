import { mount, flushPromises } from "@vue/test-utils";
import { describe, it, expect, vi, beforeEach } from "vitest";
import { nextTick } from "vue";
import NoteEditor from "./NoteEditor.vue";
import HighlightText from "./ui/HighlightText.vue";
import { decodeNote, encodeNote, noteSearchText, noteText } from "@/utils/noteImages";
import { t } from "@/i18n";

const src = "data:image/png;base64,QUJD";
const previewState = { openGallery: vi.fn() };
vi.mock("@/stores/useImagePreview", () => ({ useImagePreviewStore: () => previewState }));

beforeEach(() => {
  previewState.openGallery.mockClear();
});

describe("personal notes", () => {
  it("图片缩略图走全局预览入口，不自己弹放大层", async () => {
    const value = encodeNote(["a", "b", ""], [src, src]);
    const w = mount(NoteEditor, { props: { modelValue: value, disabled: false, allowImages: true, previewSource: "fav:x" } });
    await w.findAll("[data-note-preview]")[1].trigger("click");
    expect(previewState.openGallery).toHaveBeenCalledWith(
      [
        { name: t("records.imageAlt", { i: 1, n: 2 }), dataSrc: src },
        { name: t("records.imageAlt", { i: 2, n: 2 }), dataSrc: src },
      ],
      1,
      "fav:x",
    );
    expect(w.find('[role="dialog"]').exists()).toBe(false);
  });

  it("preserves text and image order without exposing encoded bytes", () => {
    const body = encodeNote(["first", "second", ""], [src, src]);
    expect(decodeNote(body)).toEqual({ texts: ["first", "second", ""], images: [src, src] });
    expect(noteText(body, "#")).toBe("first#second#");
    expect(noteSearchText(body)).toBe("first second ");
    const broken = decodeNote(body.replace(src, "https://example.org/image"));
    expect(broken.images).toEqual([]);
    expect(broken.texts.join("")).not.toContain("base64");
    expect(broken.texts.join("")).not.toContain("gosslanNote");
    expect(encodeNote(["plain"], [])).toBe("plain");
  });

  it("keeps literal U+FFFC and envelope-shaped plain notes lossless", () => {
    const marked = encodeNote(["A\uFFFCB", ""], [src]);
    expect(decodeNote(marked)).toEqual({ texts: ["A\uFFFCB", ""], images: [src] });
    const plainEnvelope = JSON.stringify({ gosslanNote: 1, text: "hello\uFFFCworld", images: [src] });
    const wrapped = encodeNote([plainEnvelope], []);
    expect(decodeNote(wrapped)).toEqual({ texts: [plainEnvelope], images: [] });
    expect(encodeNote(["plain"], [])).toBe("plain");
  });

  it("reads v2 envelopes even with JSON whitespace and never leaks corrupt payloads", () => {
    const v1 = JSON.stringify({ gosslanNote: 1, text: "a\uFFFCb", images: [src] });
    expect(decodeNote(v1)).toEqual({ texts: ["a", "b"], images: [src] });
    const spaced = JSON.stringify({ gosslanNote: 2, text: "hi\uFFFCthere", texts: ["hi", "there"], images: [src] }, null, 2);
    expect(decodeNote(spaced)).toEqual({ texts: ["hi", "there"], images: [src] });
    const tooMany = JSON.stringify({ gosslanNote: 1, text: "x", images: Array(33).fill(src) });
    const decoded = decodeNote(tooMany);
    expect(decoded.images).toEqual([]);
    expect(decoded.texts.join("")).toBe("x");
    expect(decodeNote("plain note")).toEqual({ texts: ["plain note"], images: [] });
  });

  it("inserts at the caret and merges text on removal", async () => {
    const w = mount(NoteEditor, { props: { modelValue: "beforeafter", disabled: false, allowImages: true } });
    const field = w.get("textarea");
    field.element.setSelectionRange(6, 6);
    const file = new File(["ABC"], "image.png", { type: "image/png" });
    vi.stubGlobal("Image", class { decode() { return Promise.resolve(); } });
    try {
      await field.trigger("paste", { clipboardData: { files: [file] } });
      await vi.waitFor(() => expect(w.emitted("update:modelValue")).toBeTruthy());
      const value = w.emitted("update:modelValue")![0][0] as string;
      await w.setProps({ modelValue: value });
      expect(w.findAll("textarea").map(f => f.element.value)).toEqual(["before", "after"]);
      expect(w.get("img").attributes("src")).toBe(src);
      await w.get("[data-remove-image]").trigger("click");
      await flushPromises();
      expect(w.emitted("update:modelValue")![1]).toEqual(["beforeafter"]);
    } finally {
      vi.unstubAllGlobals();
      w.unmount();
    }
  });

  it("inserts over a selection and keeps working after the body is replaced", async () => {
    vi.stubGlobal("Image", class { decode() { return Promise.resolve(); } });
    try {
      const w = mount(NoteEditor, { props: { modelValue: "abcdef", disabled: false, allowImages: true } });
      const field = w.get("textarea");
      field.element.setSelectionRange(2, 4);
      const file = new File(["ABC"], "image.png", { type: "image/png" });
      await field.trigger("paste", { clipboardData: { files: [file] } });
      await vi.waitFor(() => expect(w.emitted("update:modelValue")).toBeTruthy());
      const value = w.emitted("update:modelValue")![0][0] as string;
      expect(decodeNote(value).texts).toEqual(["ab", "ef"]);
      await w.setProps({ modelValue: encodeNote(["left", "right"], [src, src]) });
      w.get("textarea").element.setSelectionRange(4, 4);
      await w.get("textarea").trigger("focus");
      await w.setProps({ modelValue: "plain" });
      await nextTick();
      const again = w.get("textarea");
      again.element.setSelectionRange(5, 5);
      await again.trigger("paste", { clipboardData: { files: [file] } });
      await vi.waitFor(() => expect(w.emitted("update:modelValue")!.length).toBe(2));
      expect(decodeNote(w.emitted("update:modelValue")![1][0] as string).images).toEqual([src]);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("appends all images pasted outside the textarea and leaves ordinary text paste alone", async () => {
    const value = encodeNote(["a", "b"], [src]);
    const w = mount(NoteEditor, { props: { modelValue: value, disabled: false, allowImages: true } });
    vi.stubGlobal("Image", class { decode() { return Promise.resolve(); } });
    try {
      const file = new File(["ABC"], "image.png", { type: "image/png" });
      await w.get("[data-note-picker]").trigger("paste", { clipboardData: { files: [] } });
      expect(w.emitted("update:modelValue")).toBeFalsy();
      await w.get("[data-note-picker]").trigger("paste", { clipboardData: { files: [file, file] } });
      await vi.waitFor(() => expect(w.emitted("update:modelValue")).toHaveLength(1));
      const next = decodeNote(w.emitted("update:modelValue")![0][0] as string);
      expect(next.texts).toEqual(["a", "b", "", ""]);
      expect(next.images).toEqual([src, src, src]);
    } finally {
      vi.unstubAllGlobals();
      w.unmount();
    }
  });

  it("aborts an in-flight image insert when the editor closes", async () => {
    let release!: () => void;
    vi.stubGlobal("Image", class {
      decode() {
        return new Promise<void>((resolve) => { release = resolve; });
      }
    });
    try {
      const w = mount(NoteEditor, { props: { modelValue: "draft", disabled: false, allowImages: true } });
      const file = new File(["ABC"], "image.png", { type: "image/png" });
      await w.get("textarea").trigger("paste", { clipboardData: { files: [file] } });
      await vi.waitFor(() => expect(release).toBeTypeOf("function"));
      expect(w.emitted("busy")?.[0]).toEqual([true]);
      w.unmount();
      release();
      await flushPromises();
      expect(w.emitted("update:modelValue")).toBeFalsy();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("renders known emoji atomically and keeps unknown tokens and HTML literal", async () => {
    const w = mount(HighlightText, { props: { text: "<b>[发呆][unknown]abc", keyword: "呆", emoji: true } });
    expect(w.get("img").attributes("alt")).toBe("[发呆]");
    expect(w.get("img").attributes("src")).toBeTruthy();
    expect(w.text()).toBe("<b>[unknown]abc");
    expect(w.find("b").exists()).toBe(false);
    await w.setProps({ keyword: "abc" });
    await nextTick();
    expect(w.get("mark").text()).toBe("abc");
  });

  it("highlights keywords that cross a text/emoji boundary; literal mode leaves tokens alone", async () => {
    const literal = mount(HighlightText, { props: { text: "abc[微笑]def", keyword: "c[微" } });
    expect(literal.find("img").exists()).toBe(false);
    expect(literal.find("mark").text()).toBe("c[微");
    const w = mount(HighlightText, { props: { text: "abc[微笑]你好", keyword: "[微笑]你好", emoji: true } });
    expect(w.get("img").classes().join(" ")).toContain("bg-[var(--gosslan-primary-light)]");
    expect(w.find("mark").text()).toBe("你好");
  });
});
