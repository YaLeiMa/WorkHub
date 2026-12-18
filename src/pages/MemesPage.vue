<script setup lang="ts">
import { computed, onMounted, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import Button from "@/components/workhub/Button.vue";
import ConfirmDialog from "@/components/workhub/ConfirmDialog.vue";
import EmptyState from "@/components/workhub/EmptyState.vue";
import Field from "@/components/workhub/Field.vue";
import MemeGrid from "@/components/workhub/MemeGrid.vue";
import Modal from "@/components/workhub/Modal.vue";
import SearchBox from "@/components/workhub/SearchBox.vue";
import TagInput from "@/components/workhub/TagInput.vue";
import WhInput from "@/components/workhub/WhInput.vue";
import { inTauri } from "@/lib/workhub/db";
import { shouldBlockListDelete, triggerListCopy } from "@/lib/workhub/listKeys";
import { scrollListSelection } from "@/lib/workhub/listScroll";
import { readClipboardImageBlob } from "@/lib/workhub/memeImage";
import {
  copyMemeToClipboard,
  deleteMeme,
  ingestMemeBlob,
  ingestMemeFile,
  loadMemes,
  memeSearchText,
  memeTagCloud,
  memesStore,
  openMemeDir,
  sortMemes,
  toggleMemeFavorite,
  updateMemeMeta,
  type MemeIngestResult,
} from "@/lib/workhub/memesStore";
import { setStatusHint } from "@/lib/workhub/status";
import { toast } from "@/lib/workhub/toast";
import type { MemeEntry } from "@/lib/workhub/types";
import { isImagePath, useFileDropZone } from "@/lib/workhub/useFileDropZone";
import { matchesSearch } from "@/lib/workhub/utils";

const { t } = useI18n();

const IMAGE_EXTENSIONS = ["png", "jpg", "jpeg", "gif", "webp", "bmp"];

const rootRef = ref<HTMLElement | null>(null);
const gridRef = ref<InstanceType<typeof MemeGrid> | null>(null);
const fileInputRef = ref<HTMLInputElement | null>(null);

const query = ref("");
const sel = ref(0);
const onlyFavorite = ref(false);
const activeTag = ref("");
const busy = ref(false);
const dropHover = ref(false);

const editing = ref<MemeEntry | null>(null);
const draftTitle = ref("");
const draftTags = ref<string[]>([]);
const draftSource = ref("");
const deleting = ref<MemeEntry | null>(null);

const tagCloud = computed(() => memeTagCloud());

/** 关键词（名称 / 标签 / 来源链接）+ 标签 + 收藏筛选 */
const filtered = computed(() => {
  const kw = query.value.trim();
  return sortMemes(
    memesStore.list.filter((meme) => {
      if (onlyFavorite.value && !meme.favorite) return false;
      if (activeTag.value && !meme.tags.includes(activeTag.value)) return false;
      return !kw || matchesSearch(memeSearchText(meme), kw);
    }),
  );
});

// 标签被删空或列表变短时收敛选中项
watch(filtered, (list) => {
  if (sel.value >= list.length) sel.value = Math.max(0, list.length - 1);
});
watch(tagCloud, (tags) => {
  if (activeTag.value && !tags.includes(activeTag.value)) activeTag.value = "";
});

// 选中项滚动到可见区域（与列表页共用滚动逻辑）
watch(sel, (index) => {
  void scrollListSelection(
    gridRef.value?.rootEl?.() ?? null,
    index,
    undefined,
    filtered.value.length,
  );
});

function isEditableTarget(target: EventTarget | null): boolean {
  const el = target as HTMLElement | null;
  return !!el && (el.tagName === "INPUT" || el.tagName === "TEXTAREA");
}

function handleIngest(result: MemeIngestResult) {
  if (result.status === "added") {
    toast.success(t("memes.added"));
  } else if (result.status === "duplicate") {
    toast.info(t("memes.duplicate"));
  } else if (result.status === "unsupported") {
    toast.error(t("memes.unsupported"));
    return;
  } else if (result.status === "too-large") {
    toast.error(t("memes.tooLarge"));
    return;
  } else {
    toast.error(t("memes.saveFailed"));
    return;
  }
  const id = result.entry?.id;
  if (!id) return;
  const index = filtered.value.findIndex((meme) => meme.id === id);
  if (index >= 0) sel.value = index;
}

/** 剪贴板里的图片直接存成表情（网页右键复制图片 → 打开本页 → 点这个） */
async function saveFromClipboard() {
  if (busy.value) return;
  busy.value = true;
  try {
    const blob = await readClipboardImageBlob();
    if (!blob) {
      toast.error(t("memes.clipboardEmpty"));
      return;
    }
    handleIngest(await ingestMemeBlob(blob));
  } catch {
    toast.error(t("memes.saveFailed"));
  } finally {
    busy.value = false;
  }
}

/** 拖入 / 粘贴进来的 File 列表 */
async function ingestFiles(files: File[]) {
  const images = files.filter((file) => file.type.startsWith("image/"));
  if (images.length === 0) {
    toast.error(t("memes.dropNotImage"));
    return;
  }
  busy.value = true;
  try {
    for (const file of images) {
      handleIngest(await ingestMemeBlob(file));
    }
  } finally {
    busy.value = false;
  }
}

/** 拖入的本地路径（Tauri 桌面端：直接复制文件，不做 base64 往返） */
async function ingestPaths(paths: string[]) {
  const images = paths.filter(isImagePath);
  if (images.length === 0) {
    toast.error(t("memes.dropNotImage"));
    return;
  }
  busy.value = true;
  try {
    for (const path of images) {
      handleIngest(await ingestMemeFile(path));
    }
  } finally {
    busy.value = false;
  }
}

/** 从本地文件选图：桌面端走系统对话框，浏览器预览退化为 input[type=file] */
async function importImages() {
  if (busy.value) return;
  if (!inTauri()) {
    fileInputRef.value?.click();
    return;
  }
  const { open } = await import("@tauri-apps/plugin-dialog");
  const picked = await open({
    multiple: true,
    filters: [{ name: t("memes.imageFiles"), extensions: IMAGE_EXTENSIONS }],
  });
  const paths = Array.isArray(picked) ? picked : picked ? [picked] : [];
  if (paths.length > 0) await ingestPaths(paths);
}

async function onFilePick(event: Event) {
  const input = event.target as HTMLInputElement;
  const files = Array.from(input.files ?? []);
  input.value = "";
  if (files.length > 0) await ingestFiles(files);
}

async function onOpenDir() {
  try {
    await openMemeDir();
  } catch {
    toast.error(t("memes.openDirFailed"));
  }
}

async function activate(index: number) {
  const meme = filtered.value[index];
  if (!meme || busy.value) return;
  try {
    await copyMemeToClipboard(meme);
    setStatusHint("memes.statusCopied");
    toast.success(t("memes.copied"));
  } catch {
    toast.error(t("memes.copyFailed"));
  }
}

async function onToggleFavorite(meme: MemeEntry) {
  try {
    await toggleMemeFavorite(meme.id);
  } catch {
    toast.error(t("memes.saveFailed"));
  }
}

function onToggleFavoriteAt(index: number) {
  const meme = filtered.value[index];
  if (meme) void onToggleFavorite(meme);
}

function removeAt(index: number) {
  const meme = filtered.value[index];
  if (meme) deleting.value = meme;
}

function openEdit(index: number) {
  const meme = filtered.value[index];
  if (!meme) return;
  editing.value = meme;
  draftTitle.value = meme.title;
  draftTags.value = [...meme.tags];
  draftSource.value = meme.sourceUrl ?? "";
}

async function submitEdit() {
  const meme = editing.value;
  if (!meme) return;
  try {
    await updateMemeMeta(meme.id, {
      title: draftTitle.value,
      tags: draftTags.value,
      sourceUrl: draftSource.value,
    });
    toast.success(t("memes.updated"));
  } catch {
    toast.error(t("memes.updateFailed"));
  }
  editing.value = null;
}

async function onConfirmDelete() {
  const meme = deleting.value;
  deleting.value = null;
  if (!meme) return;
  try {
    await deleteMeme(meme.id);
    toast.success(t("toast.deleted"));
  } catch {
    toast.error(t("memes.deleteFailed"));
  }
}

function moveSelection(dx: number, dy: number) {
  const next = gridRef.value?.moveBy(dx, dy);
  if (next !== undefined) sel.value = next;
}

function onKey(e: KeyboardEvent) {
  if (editing.value || deleting.value) return;
  if (e.key === "ArrowRight") {
    e.preventDefault();
    moveSelection(1, 0);
    return;
  }
  if (e.key === "ArrowLeft") {
    e.preventDefault();
    moveSelection(-1, 0);
    return;
  }
  if (e.key === "ArrowDown") {
    e.preventDefault();
    moveSelection(0, 1);
    return;
  }
  if (e.key === "ArrowUp") {
    e.preventDefault();
    moveSelection(0, -1);
    return;
  }
  if (filtered.value.length === 0) return;
  const mod = e.ctrlKey || e.metaKey;
  if (e.key === "Enter") {
    e.preventDefault();
    void activate(sel.value);
  } else if (triggerListCopy(e, () => activate(sel.value))) {
    return;
  } else if (mod && e.key.toLowerCase() === "d" && !isEditableTarget(e.target)) {
    e.preventDefault();
    const meme = filtered.value[sel.value];
    if (meme) void onToggleFavorite(meme);
  } else if (e.key === "Delete" && !shouldBlockListDelete(e.target)) {
    e.preventDefault();
    const meme = filtered.value[sel.value];
    if (meme) deleting.value = meme;
  }
}

/** Ctrl+V：从网页复制的图片常常只在 paste 事件里，这里兜住一步 */
function onPaste(e: ClipboardEvent) {
  const files = Array.from(e.clipboardData?.files ?? []);
  if (files.length === 0) return;
  e.preventDefault();
  void ingestFiles(files);
}

useFileDropZone(rootRef, {
  enabled: () => !busy.value,
  onHoverChange: (over) => {
    dropHover.value = over;
  },
  onPaths: (paths) => void ingestPaths(paths),
  onFiles: (files) => void ingestFiles(files),
});

onMounted(async () => {
  setStatusHint("memes.statusHint");
  if (!memesStore.loaded) await loadMemes();
  rootRef.value?.focus();
});
</script>

<template>
  <div
    ref="rootRef"
    tabindex="-1"
    class="outline-none transition-shadow"
    :class="dropHover ? 'rounded-[var(--radius-lg)] ring-2 ring-primary/40' : ''"
    @keydown="onKey"
    @paste="onPaste"
  >
    <div class="mb-4 flex items-start justify-between gap-4">
      <div class="min-w-0">
        <h1 class="text-page-title">{{ t("memes.title") }}</h1>
        <p class="mt-1 text-caption text-text-secondary">
          {{ t("memes.desc", { n: memesStore.list.length }) }}
        </p>
      </div>
      <div class="flex shrink-0 items-center gap-2">
        <Button variant="secondary" :disabled="busy" @click="saveFromClipboard">
          {{ t("memes.fromClipboard") }}
        </Button>
        <Button variant="secondary" :disabled="busy" @click="importImages">
          {{ t("memes.import") }}
        </Button>
        <Button variant="text" :disabled="!inTauri()" @click="onOpenDir">
          {{ t("memes.openDir") }}
        </Button>
      </div>
    </div>

    <div class="mb-3 flex items-center gap-2">
      <div class="min-w-0 flex-1">
        <SearchBox v-model="query" :placeholder="t('memes.searchPlaceholder')" />
      </div>
      <button
        type="button"
        class="h-9 shrink-0 rounded-[var(--radius-md)] border px-3 text-caption transition-colors"
        :class="
          onlyFavorite
            ? 'border-primary bg-primary/10 text-primary'
            : 'border-border bg-surface text-text-secondary hover:bg-surface-hover'
        "
        :aria-pressed="onlyFavorite"
        @click="onlyFavorite = !onlyFavorite"
      >
        {{ t("memes.onlyFavorite") }}
      </button>
    </div>

    <div v-if="tagCloud.length > 0" class="mb-4 flex flex-wrap gap-2">
      <button
        type="button"
        class="h-7 rounded-full border px-3 text-caption transition-colors"
        :class="
          activeTag === ''
            ? 'border-primary bg-primary/10 text-primary'
            : 'border-border bg-surface text-text-secondary hover:bg-surface-hover'
        "
        @click="activeTag = ''"
      >
        {{ t("memes.allTags") }}
      </button>
      <button
        v-for="tag in tagCloud"
        :key="tag"
        type="button"
        class="h-7 rounded-full border px-3 text-caption transition-colors"
        :class="
          activeTag === tag
            ? 'border-primary bg-primary/10 text-primary'
            : 'border-border bg-surface text-text-secondary hover:bg-surface-hover'
        "
        @click="activeTag = activeTag === tag ? '' : tag"
      >
        #{{ tag }}
      </button>
    </div>

    <EmptyState
      v-if="memesStore.list.length === 0"
      :title="t('memes.emptyTitle')"
      :description="t('memes.emptyDesc')"
    >
      <template #action>
        <div class="flex flex-wrap items-center justify-center gap-2">
          <Button variant="primary" :disabled="busy" @click="saveFromClipboard">
            {{ t("memes.fromClipboard") }}
          </Button>
          <Button variant="secondary" :disabled="busy" @click="importImages">
            {{ t("memes.import") }}
          </Button>
        </div>
      </template>
    </EmptyState>

    <EmptyState
      v-else-if="filtered.length === 0"
      :title="t('memes.noResults')"
      :description="t('memes.noResultsDesc')"
    />

    <div v-else>
      <MemeGrid
        ref="gridRef"
        :items="filtered"
        :selected-index="sel"
        @select="sel = $event"
        @activate="activate($event)"
        @edit="openEdit($event)"
        @toggle-favorite="onToggleFavoriteAt($event)"
        @remove="removeAt($event)"
      />
      <p class="mt-4 text-caption text-text-secondary">
        {{ t("memes.hint") }}
      </p>
    </div>

    <input
      ref="fileInputRef"
      type="file"
      accept="image/png,image/jpeg,image/gif,image/webp,image/bmp"
      multiple
      class="hidden"
      @change="onFilePick"
    />

    <Modal
      :open="!!editing"
      :title="t('memes.editTitle')"
      :width="460"
      @close="editing = null"
      @submit="submitEdit"
    >
      <Field :label="t('memes.fieldTitle')">
        <WhInput v-model="draftTitle" :placeholder="t('memes.fieldTitlePlaceholder')" />
      </Field>
      <Field :label="t('memes.fieldTags')" :hint="t('memes.fieldTagsHint')">
        <TagInput v-model="draftTags" :placeholder="t('memes.fieldTagsPlaceholder')" />
      </Field>
      <Field :label="t('memes.fieldSource')">
        <WhInput v-model="draftSource" :placeholder="t('memes.fieldSourcePlaceholder')" />
      </Field>
    </Modal>

    <ConfirmDialog
      :open="!!deleting"
      :title="t('memes.deleteTitle')"
      :description="t('memes.deleteDesc')"
      :confirm-text="t('common.delete')"
      @confirm="onConfirmDelete"
      @cancel="deleting = null"
    />
  </div>
</template>
