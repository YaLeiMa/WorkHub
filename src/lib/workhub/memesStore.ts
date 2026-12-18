import { reactive } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { getDb, inTauri } from "./db";
import type { MemeEntry } from "./types";
import {
  blobDigest,
  blobToDataUrl,
  blobToRgbaPayload,
  buildThumbDataUrl,
  decodeImageBlob,
  detectImageFormat,
  writeImageBlobToClipboard,
  writeMemeRgbaToClipboard,
  type MemeClipboardPayload,
} from "./memeImage";

/**
 * 表情包仓库。
 *
 * 存储策略：原图落在应用数据目录的 memes/ 下（见 Rust commands::meme_*），
 * SQLite 只留元数据 + 一张小缩略图（data URL）。这样库文件永远很小，
 * 网格渲染也不必每次走 IPC 或额外开 assetProtocol。
 */

export const memesStore = reactive<{ list: MemeEntry[]; loaded: boolean }>({
  list: [],
  loaded: false,
});

type MemeRow = {
  id: string;
  title: string;
  tags: string | null;
  kind: string;
  width: number;
  height: number;
  bytes: number;
  sha256: string | null;
  original_path: string;
  thumb: string | null;
  source_url: string | null;
  use_count: number;
  last_used_at: number;
  is_favorite: number;
  created_at: number;
  updated_at: number;
};

/** 非桌面端（浏览器预览）没有磁盘落盘，把原图 Blob 暂存内存，保证复制仍是原图画质 */
const runtimeBlobs = new Map<string, Blob>();

/**
 * 已经解好的 RGBA 像素（按表情 id 缓存）。复制一次要经 IPC 传 1.33× 像素大小的 base64，
 * 连敲回车时没必要重复「读文件 → 解码 → 重传」；只留最近几条，避免内存无限涨。
 */
const rgbaPayloads = new Map<string, MemeClipboardPayload>();
const RGBA_CACHE_MAX = 6;

function rememberRgbaPayload(id: string, payload: MemeClipboardPayload) {
  if (!rgbaPayloads.has(id) && rgbaPayloads.size >= RGBA_CACHE_MAX) {
    const oldest = rgbaPayloads.keys().next().value;
    if (oldest !== undefined) rgbaPayloads.delete(oldest);
  }
  rgbaPayloads.set(id, payload);
}

/**
 * 正在复制中的表情：连敲回车时复用同一次任务，避免并发写剪贴板互相抢 OpenClipboard
 * （之前五连回车里那一条「复制失败」就是并发写入打起来的）。
 */
const copyInFlight = new Map<string, Promise<void>>();

function parseTags(raw: string | null): string[] {
  if (!raw) return [];
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter(
      (item): item is string => typeof item === "string" && !!item.trim(),
    );
  } catch {
    return [];
  }
}

function rowToEntry(row: MemeRow): MemeEntry {
  return {
    id: row.id,
    title: row.title ?? "",
    tags: parseTags(row.tags),
    format: row.kind ?? "png",
    width: row.width ?? 0,
    height: row.height ?? 0,
    bytes: row.bytes ?? 0,
    sha256: row.sha256 ?? "",
    path: row.original_path ?? "",
    thumb: row.thumb ?? "",
    sourceUrl: row.source_url ?? undefined,
    useCount: row.use_count ?? 0,
    lastUsedAt: row.last_used_at ?? 0,
    favorite: (row.is_favorite ?? 0) === 1,
    createdAt: row.created_at ?? 0,
    updatedAt: row.updated_at ?? 0,
  };
}

function newMemeId(): string {
  const uuid = globalThis.crypto?.randomUUID?.();
  if (uuid) return uuid;
  return `m-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

function fileStem(name: string): string {
  const base = name.replace(/\\/g, "/").split("/").pop() ?? name;
  const dot = base.lastIndexOf(".");
  return (dot > 0 ? base.slice(0, dot) : base).trim();
}

/** 收藏优先 → 用得多 → 最近用过 → 新收录 */
export function sortMemes(list: MemeEntry[]): MemeEntry[] {
  return [...list].sort((a, b) => {
    if (a.favorite !== b.favorite) return a.favorite ? -1 : 1;
    if (a.useCount !== b.useCount) return b.useCount - a.useCount;
    if (a.lastUsedAt !== b.lastUsedAt) return b.lastUsedAt - a.lastUsedAt;
    return b.createdAt - a.createdAt;
  });
}

/** 搜索文本：名称 + 标签 + 来源链接 */
export function memeSearchText(meme: MemeEntry): string {
  return [meme.title, meme.tags.join(" "), meme.sourceUrl ?? ""].join(" ");
}

export function findMemeBySha(sha256: string): MemeEntry | undefined {
  if (!sha256) return undefined;
  return memesStore.list.find((m) => m.sha256 === sha256);
}

export async function loadMemes(): Promise<void> {
  const db = await getDb();
  if (!db) {
    memesStore.loaded = true;
    return;
  }
  try {
    const rows = await db.select<MemeRow[]>(
      `SELECT * FROM memes
       ORDER BY is_favorite DESC, use_count DESC, last_used_at DESC, created_at DESC`,
    );
    memesStore.list = rows.map(rowToEntry);
  } catch {
    /* 表还不存在等场景：保留内存列表，不阻塞启动 */
  }
  memesStore.loaded = true;
}

export interface MemeIngestOptions {
  title?: string;
  sourceUrl?: string;
  tags?: string[];
}

export interface MemeIngestResult {
  status: "added" | "duplicate" | "unsupported" | "too-large" | "failed";
  entry?: MemeEntry;
}

async function persistMeme(entry: MemeEntry): Promise<void> {
  const db = await getDb();
  if (!db) return;
  await db.execute(
    `INSERT INTO memes
       (id, title, tags, kind, width, height, bytes, sha256, original_path,
        thumb, source_url, use_count, last_used_at, is_favorite, created_at, updated_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)`,
    [
      entry.id,
      entry.title,
      JSON.stringify(entry.tags),
      entry.format,
      entry.width,
      entry.height,
      entry.bytes,
      entry.sha256,
      entry.path,
      entry.thumb,
      entry.sourceUrl ?? null,
      entry.useCount,
      entry.lastUsedAt,
      entry.favorite ? 1 : 0,
      entry.createdAt,
      entry.updatedAt,
    ],
  );
}

function pushEntry(entry: MemeEntry) {
  memesStore.list = sortMemes([entry, ...memesStore.list]);
}

/**
 * 从 Blob 收录一张表情（粘贴 / 网页图片 / 拖入文件都走这里）。
 * 同内容重复收录时直接返回已有条目，不再写第二份文件。
 */
export async function ingestMemeBlob(
  blob: Blob,
  options: MemeIngestOptions = {},
): Promise<MemeIngestResult> {
  try {
    const bytes = new Uint8Array(await blob.arrayBuffer());
    const format = detectImageFormat(bytes);
    if (!format) return { status: "unsupported" };

    const sha256 = await blobDigest(blob);
    const existing = findMemeBySha(sha256);
    if (existing) return { status: "duplicate", entry: existing };

    const image = await decodeImageBlob(blob);
    const thumb = buildThumbDataUrl(image);
    const id = newMemeId();
    const now = Date.now();

    let path = "";
    if (inTauri()) {
      const dataUrl = await blobToDataUrl(blob);
      const saved = await invoke<{ path: string; bytes: number }>("meme_save", {
        id,
        ext: format,
        data: dataUrl,
      });
      path = saved.path;
    } else {
      runtimeBlobs.set(id, blob);
    }

    const entry: MemeEntry = {
      id,
      title: (options.title ?? "").trim(),
      tags: options.tags ?? [],
      format,
      width: image.width,
      height: image.height,
      bytes: bytes.length,
      sha256,
      path,
      thumb,
      sourceUrl: options.sourceUrl,
      useCount: 0,
      lastUsedAt: 0,
      favorite: false,
      createdAt: now,
      updatedAt: now,
    };
    await persistMeme(entry);
    pushEntry(entry);
    return { status: "added", entry };
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    if (message.includes("too-large")) return { status: "too-large" };
    if (message.includes("不匹配") || message.includes("非法")) {
      return { status: "unsupported" };
    }
    return { status: "failed" };
  }
}

/** 从本地图片文件收录（拖入 / 文件选择器）：Rust 侧直接复制，不做 base64 往返 */
export async function ingestMemeFile(
  sourcePath: string,
): Promise<MemeIngestResult> {
  if (!inTauri()) return { status: "failed" };
  try {
    const payload = await invoke<{ dataUrl: string; name: string }>(
      "read_image_file",
      { path: sourcePath },
    );
    const blob = await (await fetch(payload.dataUrl)).blob();
    const bytes = new Uint8Array(await blob.arrayBuffer());
    const format = detectImageFormat(bytes);
    if (!format) return { status: "unsupported" };

    const sha256 = await blobDigest(blob);
    const existing = findMemeBySha(sha256);
    if (existing) return { status: "duplicate", entry: existing };

    const image = await decodeImageBlob(blob);
    const thumb = buildThumbDataUrl(image);
    const id = newMemeId();
    const now = Date.now();
    const saved = await invoke<{ path: string; bytes: number }>(
      "meme_import_file",
      { id, ext: format, srcPath: sourcePath },
    );

    const entry: MemeEntry = {
      id,
      title: fileStem(payload.name ?? sourcePath),
      tags: [],
      format,
      width: image.width,
      height: image.height,
      bytes: saved.bytes || bytes.length,
      sha256,
      path: saved.path,
      thumb,
      useCount: 0,
      lastUsedAt: 0,
      favorite: false,
      createdAt: now,
      updatedAt: now,
    };
    await persistMeme(entry);
    pushEntry(entry);
    return { status: "added", entry };
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    if (message.includes("too-large")) return { status: "too-large" };
    if (message.includes("不匹配") || message.includes("不合法")) {
      return { status: "unsupported" };
    }
    return { status: "failed" };
  }
}

/** 把原图字节取回前端（剪贴板写入 / 预览都需要像素） */
export async function memeOriginalBlob(entry: MemeEntry): Promise<Blob | null> {
  const cached = runtimeBlobs.get(entry.id);
  if (cached) return cached;
  if (!inTauri()) return null;
  if (!entry.path) return null;
  const payload = await invoke<{ dataUrl: string }>("read_image_file", {
    path: entry.path,
  });
  return await (await fetch(payload.dataUrl)).blob();
}

/** 复制表情到系统剪贴板（位图 + 原图文件），并累加使用次数 */
export async function copyMemeToClipboard(entry: MemeEntry): Promise<void> {
  const running = copyInFlight.get(entry.id);
  if (running) return running;
  const task = performMemeCopy(entry).finally(() => {
    if (copyInFlight.get(entry.id) === task) copyInFlight.delete(entry.id);
  });
  copyInFlight.set(entry.id, task);
  return task;
}

async function performMemeCopy(entry: MemeEntry): Promise<void> {
  if (inTauri()) {
    // 桌面端：位图 + CF_HDROP 原图文件由 Rust 一次写完；像素缓存住，第二次起只发 base64
    let payload = rgbaPayloads.get(entry.id);
    if (!payload) {
      const blob = await memeOriginalBlob(entry);
      if (!blob) throw new Error("image-unavailable");
      payload = await blobToRgbaPayload(blob);
      rememberRgbaPayload(entry.id, payload);
    }
    await writeMemeRgbaToClipboard(payload, entry.path);
    await markMemeUsed(entry.id);
    return;
  }

  // 浏览器预览兜底：只有位图
  const blob = await memeOriginalBlob(entry);
  if (!blob) throw new Error("image-unavailable");
  await writeImageBlobToClipboard(blob);
  await markMemeUsed(entry.id);
}

export async function markMemeUsed(id: string): Promise<void> {
  const entry = memesStore.list.find((m) => m.id === id);
  if (!entry) return;
  entry.useCount += 1;
  entry.lastUsedAt = Date.now();
  const db = await getDb();
  if (db) {
    await db.execute(
      "UPDATE memes SET use_count = use_count + 1, last_used_at = $1 WHERE id = $2",
      [entry.lastUsedAt, id],
    );
  }
}

export async function toggleMemeFavorite(id: string): Promise<void> {
  const entry = memesStore.list.find((m) => m.id === id);
  if (!entry) return;
  entry.favorite = !entry.favorite;
  entry.updatedAt = Date.now();
  const db = await getDb();
  if (db) {
    await db.execute(
      "UPDATE memes SET is_favorite = $1, updated_at = $2 WHERE id = $3",
      [entry.favorite ? 1 : 0, entry.updatedAt, id],
    );
  }
  memesStore.list = sortMemes(memesStore.list);
}

export async function updateMemeMeta(
  id: string,
  patch: { title?: string; tags?: string[]; sourceUrl?: string },
): Promise<void> {
  const entry = memesStore.list.find((m) => m.id === id);
  if (!entry) return;
  if (patch.title !== undefined) entry.title = patch.title.trim();
  if (patch.tags !== undefined) entry.tags = patch.tags;
  if (patch.sourceUrl !== undefined) {
    entry.sourceUrl = patch.sourceUrl.trim() || undefined;
  }
  entry.updatedAt = Date.now();
  const db = await getDb();
  if (db) {
    await db.execute(
      `UPDATE memes
          SET title = $1, tags = $2, source_url = $3, updated_at = $4
        WHERE id = $5`,
      [
        entry.title,
        JSON.stringify(entry.tags),
        entry.sourceUrl ?? null,
        entry.updatedAt,
        id,
      ],
    );
  }
  memesStore.list = sortMemes(memesStore.list);
}

/** 删除表情：原图文件与库记录一起清掉 */
export async function deleteMeme(id: string): Promise<void> {
  const entry = memesStore.list.find((m) => m.id === id);
  if (!entry) return;
  if (inTauri() && entry.path) {
    try {
      await invoke("meme_delete", { path: entry.path });
    } catch {
      /* 文件已不存在时继续删库记录 */
    }
  }
  runtimeBlobs.delete(id);
  rgbaPayloads.delete(id);
  copyInFlight.delete(id);
  const db = await getDb();
  if (db) await db.execute("DELETE FROM memes WHERE id = $1", [id]);
  memesStore.list = memesStore.list.filter((m) => m.id !== id);
}

/** 打开表情目录（文件管理器） */
export async function openMemeDir(): Promise<void> {
  if (!inTauri()) return;
  await invoke("meme_open_dir");
}

/** 库里出现过的全部标签（去重，按使用量倒序） */
export function memeTagCloud(): string[] {
  const counts = new Map<string, number>();
  for (const meme of memesStore.list) {
    for (const tag of meme.tags) {
      counts.set(tag, (counts.get(tag) ?? 0) + 1);
    }
  }
  return [...counts.entries()]
    .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
    .map(([tag]) => tag);
}
