import { dataUrlToBlob } from "./imageBytes.ts";

/**
 * 图片复制到系统剪贴板的共享实现（消息气泡与图片灯箱共用）。
 *
 * PNG 保留原字节；其他格式经 canvas 重绘成静态 PNG。动画 GIF/WebP 解码时由浏览器决定
 * 哪一帧进入 canvas，这里**不承诺复制当前显示帧**，但写进剪贴板的始终是静态 PNG。
 */
export async function copyImageToClipboard(url: string): Promise<void> {
  // 严格 CSP 的 connect-src 不含 data:，旧消息里的 data URL 图片不能走 fetch。
  let blob = dataUrlToBlob(url);
  if (!blob) {
    const response = await fetch(url);
    if (!response.ok) throw new Error(`image fetch failed: ${response.status}`);
    blob = await response.blob();
  }
  const png = blob.type.toLowerCase() === "image/png" ? blob : await rasterizeToPng(blob);
  await navigator.clipboard.write([new ClipboardItem({ "image/png": png })]);
}

/** 非 PNG 转静态 PNG；对象 URL 只用于把刚取到的字节交给 Image，finally 里必须释放。 */
async function rasterizeToPng(blob: Blob): Promise<Blob> {
  const url = URL.createObjectURL(blob);
  try {
    const img = new Image();
    img.src = url;
    await img.decode();
    if (img.naturalWidth <= 0 || img.naturalHeight <= 0) throw new Error("image has no pixels");

    const canvas = document.createElement("canvas");
    canvas.width = img.naturalWidth;
    canvas.height = img.naturalHeight;
    const context = canvas.getContext("2d");
    if (!context) throw new Error("canvas 2d context unavailable");
    context.drawImage(img, 0, 0);

    return await new Promise<Blob>((resolve, reject) => {
      canvas.toBlob((png) => {
        if (png) resolve(png);
        else reject(new Error("canvas PNG encoding failed"));
      }, "image/png");
    });
  } finally {
    URL.revokeObjectURL(url);
  }
}
