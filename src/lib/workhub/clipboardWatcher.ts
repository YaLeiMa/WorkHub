import { t } from "@/i18n";
import { inTauri } from "./db";
import { recordClipboard } from "./clipboardStore";
import { settingsStore } from "./settingsStore";
import {
  blobDigest,
  readClipboardImageBlob,
  takeClipboardImageSelfWrite,
} from "./memeImage";
import { ingestMemeBlob } from "./memesStore";
import { toast } from "./toast";

let lastRead = "";
/** 上次尝试收录的剪贴板图片指纹，避免同一张图反复解码 */
let lastImageDigest = "";
let skipNext = false;
let ticks = 0;
let timer: ReturnType<typeof setInterval> | null = null;

/** 轮询间隔：文本很轻，图片要读整张位图，隔几次再读 */
const POLL_INTERVAL_MS = 700;
const IMAGE_POLL_EVERY = 3;

/** 应用自身写入剪贴板时调用，避免记入历史 */
export function markClipboardSelfWrite(text: string) {
  skipNext = true;
  lastRead = text;
}

export function startClipboardWatcher() {
  if (!inTauri() || timer) return;

  timer = setInterval(() => {
    void pollClipboard();
  }, POLL_INTERVAL_MS);
}

export function stopClipboardWatcher() {
  if (timer) {
    clearInterval(timer);
    timer = null;
  }
}

async function pollClipboard() {
  const wantText = settingsStore.clipboardHistoryEnabled;
  const wantImage = settingsStore.memeAutoCapture;
  if (!wantText && !wantImage) return;

  ticks += 1;
  if (wantText) await pollText();
  if (wantImage && ticks % IMAGE_POLL_EVERY === 0) await pollImage();
}

async function pollText() {
  try {
    const { readText } = await import("@tauri-apps/plugin-clipboard-manager");
    const text = await readText();
    if (text == null || text === "") return;

    if (skipNext) {
      skipNext = false;
      lastRead = text;
      return;
    }
    if (text === lastRead) return;

    lastRead = text;
    await recordClipboard(text);
  } catch {
    /* 剪贴板无文本或不可读 */
  }
}

/**
 * 剪贴板图片自动收录（默认关闭，需在设置里显式开启）。
 * 去重交给 memesStore 的内容指纹：重复图片只会返回 duplicate，不会新增条目。
 */
async function pollImage() {
  try {
    const blob = await readClipboardImageBlob();
    if (!blob) return;

    const digest = await blobDigest(blob);
    if (digest === lastImageDigest) return;
    lastImageDigest = digest;

    // 本应用自己刚把表情包写进剪贴板，不要再收一遍
    if (takeClipboardImageSelfWrite()) return;

    const result = await ingestMemeBlob(blob);
    if (result.status === "added") toast.success(t("memes.autoCaptured"));
  } catch {
    /* 剪贴板里没有图片 */
  }
}
