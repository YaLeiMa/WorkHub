import { invoke } from "@tauri-apps/api/core";
import { inTauri } from "./db";

/**
 * 表情包图片处理（纯前端能力：canvas / crypto / 剪贴板插件）。
 *
 * 为什么不在 Rust 里做解码：src-tauri/Cargo.toml 目前没有 image crate，
 * 为了「缩略图 + 尺寸」引一个完整的图片解码依赖不划算；而图片本来就来自
 * 网页或剪贴板，前端已经能拿到字节，用 canvas 处理链路最短。
 */

/** 缩略图最长边（px）：网格里约 120px 宽，留点余量给高分屏 */
export const MEME_THUMB_MAX = 160;

/** 像素上限：超过就拒绝，避免 canvas / ImageData 把内存打爆 */
export const MEME_MAX_PIXELS = 40_000_000;

/** 支持的原图格式（与 Rust 侧 meme_ext_matches 的魔数校验保持一致） */
export type MemeFormat = "png" | "jpg" | "gif" | "webp" | "bmp";

export interface DecodedImage {
  source: CanvasImageSource;
  width: number;
  height: number;
}

/**
 * 本应用刚往剪贴板写过图片的标记：由剪贴板轮询器消费，
 * 避免「复制出去的表情包」被自动收录回来变成一条重复的 PNG。
 */
let clipboardImageSelfWrite = false;

export function takeClipboardImageSelfWrite(): boolean {
  const pending = clipboardImageSelfWrite;
  clipboardImageSelfWrite = false;
  return pending;
}

function makeCanvas(width: number, height: number): HTMLCanvasElement {
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, width);
  canvas.height = Math.max(1, height);
  return canvas;
}

function canvasToBlob(
  canvas: HTMLCanvasElement,
  type: string,
  quality?: number,
): Promise<Blob | null> {
  return new Promise((resolve) => {
    canvas.toBlob((blob) => resolve(blob), type, quality);
  });
}

/** 按魔数识别图片格式（svg 不在支持范围，canvas 缩略图对它也不可靠） */
export function detectImageFormat(bytes: Uint8Array): MemeFormat | null {
  const at = (i: number) => bytes[i] ?? 0;
  if (bytes.length < 12) return null;
  if (at(0) === 0x89 && at(1) === 0x50 && at(2) === 0x4e && at(3) === 0x47) {
    return "png";
  }
  if (at(0) === 0xff && at(1) === 0xd8 && at(2) === 0xff) return "jpg";
  if (at(0) === 0x47 && at(1) === 0x49 && at(2) === 0x46) return "gif";
  if (at(0) === 0x42 && at(1) === 0x4d) return "bmp";
  const riff =
    at(0) === 0x52 && at(1) === 0x49 && at(2) === 0x46 && at(3) === 0x46;
  const webp =
    at(8) === 0x57 && at(9) === 0x45 && at(10) === 0x42 && at(11) === 0x50;
  if (riff && webp) return "webp";
  return null;
}

export async function decodeImageBlob(blob: Blob): Promise<DecodedImage> {
  const bitmap = await createImageBitmap(blob);
  if (bitmap.width * bitmap.height > MEME_MAX_PIXELS) {
    bitmap.close();
    throw new Error("too-large");
  }
  return { source: bitmap, width: bitmap.width, height: bitmap.height };
}

/** 生成缩略图 data URL（webp 支持透明通道；环境不支持时自动退回 png） */
export function buildThumbDataUrl(image: DecodedImage): string {
  const scale = Math.min(1, MEME_THUMB_MAX / Math.max(image.width, image.height));
  const width = Math.max(1, Math.round(image.width * scale));
  const height = Math.max(1, Math.round(image.height * scale));
  const canvas = makeCanvas(width, height);
  const ctx = canvas.getContext("2d");
  if (!ctx) return "";
  ctx.imageSmoothingQuality = "high";
  ctx.drawImage(image.source, 0, 0, width, height);
  return canvas.toDataURL("image/webp", 0.82);
}

export function blobToDataUrl(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result ?? ""));
    reader.onerror = () => reject(new Error("read-blob-failed"));
    reader.readAsDataURL(blob);
  });
}

/**
 * 内容指纹（去重用）。优先 WebCrypto；环境没有 subtle 时退化为
 * 「长度 + 均匀采样字节」的轻量摘要，只影响极端碰撞下的去重精度。
 */
export async function blobDigest(blob: Blob): Promise<string> {
  const buffer = await blob.arrayBuffer();
  const subtle = globalThis.crypto?.subtle;
  if (subtle) {
    const digest = await subtle.digest("SHA-256", buffer);
    return Array.from(new Uint8Array(digest))
      .map((b) => b.toString(16).padStart(2, "0"))
      .join("");
  }
  const bytes = new Uint8Array(buffer);
  const step = Math.max(1, Math.floor(bytes.length / 4096));
  let hash = 0x811c9dc5;
  let acc = bytes.length;
  for (let i = 0; i < bytes.length; i += step) {
    hash ^= bytes[i];
    hash = Math.imul(hash, 0x01000193) >>> 0;
    acc = (acc + bytes[i] * (i + 1)) % 0xffffffff;
  }
  return `fallback-${bytes.length}-${hash.toString(16)}-${acc.toString(16)}`;
}

/**
 * 读取剪贴板中的图片位图，转成 PNG Blob。
 * Tauri 走 clipboard-manager 插件（读的是 RGBA 位图）；浏览器兜底走 Clipboard API。
 */
export async function readClipboardImageBlob(): Promise<Blob | null> {
  if (inTauri()) {
    const { readImage } = await import("@tauri-apps/plugin-clipboard-manager");
    const image = await readImage();
    const size = await image.size();
    if (!size.width || !size.height) return null;
    if (size.width * size.height > MEME_MAX_PIXELS) throw new Error("too-large");
    const rgba = await image.rgba();
    const canvas = makeCanvas(size.width, size.height);
    const ctx = canvas.getContext("2d");
    if (!ctx) return null;
    const pixels = new Uint8ClampedArray(
      rgba.buffer,
      rgba.byteOffset,
      rgba.byteLength,
    );
    ctx.putImageData(new ImageData(pixels, size.width, size.height), 0, 0);
    return await canvasToBlob(canvas, "image/png");
  }

  const clipboard = navigator.clipboard;
  if (clipboard && "read" in clipboard) {
    const items = await clipboard.read();
    for (const item of items) {
      const type = item.types.find((t) => t.startsWith("image/"));
      if (type) return await item.getType(type);
    }
  }
  return null;
}

/** 桌面端写剪贴板用的像素载荷（width×height 个 RGBA 像素的 base64） */
export interface MemeClipboardPayload {
  width: number;
  height: number;
  rgbaBase64: string;
  /**
   * 原图不是 PNG 时，把位图重新编码成 PNG 给剪贴板的注册格式 `PNG` 用（网页粘贴读这一份）。
   * 原图本身就是 PNG 时留 null：Rust 直接读原文件字节，省一次 IPC 与一次重编码。
   */
  pngBase64: string | null;
}

/**
 * 字节 → base64。要分块拼：一次 `String.fromCharCode(...bytes)` 会撑爆调用栈
 * （几十万像素就是几 MB）。
 */
function bytesToBase64(bytes: Uint8Array): string {
  const CHUNK = 0x8000;
  let binary = "";
  for (let i = 0; i < bytes.length; i += CHUNK) {
    binary += String.fromCharCode(...bytes.subarray(i, i + CHUNK));
  }
  return btoa(binary);
}

/**
 * 把图片解成 RGBA 像素（桌面端写 CF_DIBV5 位图用）。
 *
 * 为什么像素走 base64 而不是数字数组：Tauri 的命令参数经过 JSON 序列化，
 * Uint8Array 会被展开成 `[1,2,3,…]` —— 500×500 就是一百万个数字，
 * 敲一次回车要卡上好几秒（之前 Image.new 走的正是这条慢路）。
 */
export async function blobToRgbaPayload(blob: Blob): Promise<MemeClipboardPayload> {
  const image = await decodeImageBlob(blob);
  const canvas = makeCanvas(image.width, image.height);
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("canvas-unavailable");
  ctx.drawImage(image.source, 0, 0, image.width, image.height);
  const data = ctx.getImageData(0, 0, image.width, image.height);
  const bytes = new Uint8Array(
    data.data.buffer,
    data.data.byteOffset,
    data.data.length,
  );

  // 非 PNG 原图（jpg / webp / gif…）要另外给剪贴板一份 PNG：网页按图片类型校验，
  // 手里只有位图的话还得靠浏览器从 DIBV5 转，不如直接给一份干净的 PNG。
  let pngBase64: string | null = null;
  const head = new Uint8Array(await blob.slice(0, 4).arrayBuffer());
  const isPng =
    head[0] === 0x89 && head[1] === 0x50 && head[2] === 0x4e && head[3] === 0x47;
  if (!isPng) {
    const png = await canvasToBlob(canvas, "image/png");
    if (png) pngBase64 = bytesToBase64(new Uint8Array(await png.arrayBuffer()));
  }

  return {
    width: image.width,
    height: image.height,
    rgbaBase64: bytesToBase64(bytes),
    pngBase64,
  };
}

/**
 * 桌面端把表情写进系统剪贴板：位图（CF_DIBV5）+ 注册格式 PNG + `CF_HDROP` 文件（原图是
 * jpg/png/gif 就指原文件，否则指 Rust 侧落盘的 `.clip.png` 副本），
 * 由 Rust 侧在**一次** OpenClipboard 里写完（见 commands::meme_copy_image_to_clipboard）。
 *
 * 三种接收方各取所需：微信 / Word 读位图；网页上传控件认文件（且只看扩展名，webp 会被
 * 贴吧之类判成「不支持文件格式」，所以 webp 会转成 `.clip.png`）；浏览器粘贴读注册格式 PNG。
 */
export async function writeMemeRgbaToClipboard(
  payload: MemeClipboardPayload,
  filePath?: string | null,
): Promise<void> {
  await invoke("meme_copy_image_to_clipboard", {
    width: payload.width,
    height: payload.height,
    rgba: payload.rgbaBase64,
    png: payload.pngBase64,
    path: filePath ?? null,
  });
  clipboardImageSelfWrite = true;
}

/**
 * 浏览器兜底：只能写一张 PNG 位图（没有文件名，也没有文件列表）。
 * 桌面端不要走这里，见 writeMemeRgbaToClipboard。
 */
export async function writeImageBlobToClipboard(blob: Blob): Promise<void> {
  const image = await decodeImageBlob(blob);
  const canvas = makeCanvas(image.width, image.height);
  const ctx = canvas.getContext("2d");
  if (!ctx) throw new Error("canvas-unavailable");
  ctx.drawImage(image.source, 0, 0, image.width, image.height);

  if (!navigator.clipboard?.write) throw new Error("clipboard-unavailable");
  const png = await canvasToBlob(canvas, "image/png");
  if (!png) throw new Error("canvas-export-failed");
  await navigator.clipboard.write([new ClipboardItem({ [png.type]: png })]);
  clipboardImageSelfWrite = true;
}
