<script setup lang="ts">
import { ref } from "vue";
import { useI18n } from "vue-i18n";
import WhIcon from "./WhIcon.vue";
import type { MemeEntry } from "@/lib/workhub/types";

/**
 * 表情包网格（缩略图墙）。
 *
 * 键盘导航（←→↑↓）的换行位置取决于实际列数，所以列数从计算样式里读，
 * 而不是写死：主窗口固定 900px，但首页 / 悬浮窗 / 浏览器预览宽度各不相同。
 */

const props = defineProps<{
  items: MemeEntry[];
  selectedIndex: number;
}>();

const emit = defineEmits<{
  (e: "select", index: number): void;
  (e: "activate", index: number): void;
  (e: "edit", index: number): void;
  (e: "toggleFavorite", index: number): void;
  (e: "remove", index: number): void;
}>();

const { t } = useI18n();
const gridRef = ref<HTMLElement | null>(null);

/** 读取 CSS grid 实际列数（每次按键时算出，避免 ResizeObserver） */
function columns(): number {
  const el = gridRef.value;
  if (!el) return 1;
  const template = getComputedStyle(el).gridTemplateColumns;
  return Math.max(
    1,
    template.split(" ").filter((part) => part.trim() !== "").length,
  );
}

/**
 * 方向键移动选中项，返回新下标（不越界、不跨行回绕）。
 * 横向到行首/行尾时留在原地，纵向越界时落到同列首/末行。
 */
function moveBy(dx: number, dy: number): number {
  const total = props.items.length;
  if (total === 0) return 0;
  const cols = columns();
  const cur = Math.min(Math.max(0, props.selectedIndex), total - 1);
  const col = cur % cols;

  if (dy !== 0) {
    const target = cur + dy * cols;
    if (target < 0) return Math.min(col, total - 1);
    if (target >= total) {
      const lastRowStart = Math.floor((total - 1) / cols) * cols;
      return Math.min(lastRowStart + col, total - 1);
    }
    return target;
  }

  if (dx < 0) return col === 0 ? cur : cur - 1;
  if (dx > 0) {
    const next = cur + 1;
    if (next >= total || col === cols - 1) return cur;
    return next;
  }
  return cur;
}

function titleOf(meme: MemeEntry): string {
  return meme.title.trim() || t("memes.untitled");
}

defineExpose({ moveBy, rootEl: () => gridRef.value });
</script>

<template>
  <div
    ref="gridRef"
    role="listbox"
    :aria-label="t('memes.gridLabel')"
    class="grid grid-cols-[repeat(auto-fill,minmax(104px,1fr))] gap-3 outline-none"
  >
    <div
      v-for="(meme, index) in items"
      :key="meme.id"
      :data-i="index"
      role="option"
      tabindex="-1"
      :aria-selected="index === selectedIndex"
      :title="
        t('memes.tileMeta', {
          title: titleOf(meme),
          w: meme.width,
          h: meme.height,
        })
      "
      class="group relative flex cursor-pointer select-none flex-col overflow-hidden rounded-[var(--radius-md)] border bg-surface transition-colors"
      :class="
        index === selectedIndex
          ? 'border-primary ring-2 ring-primary/25'
          : 'border-border hover:border-primary/40'
      "
      @mouseenter="emit('select', index)"
      @click="emit('activate', index)"
    >
      <div
        class="flex aspect-square w-full items-center justify-center overflow-hidden bg-surface-hover"
      >
        <img
          v-if="meme.thumb"
          :src="meme.thumb"
          :alt="titleOf(meme)"
          class="h-full w-full object-contain"
          draggable="false"
        />
        <WhIcon v-else name="image" :size="24" class="text-text-secondary" />
      </div>

      <span
        v-if="meme.favorite"
        class="absolute left-1 top-1 flex size-5 items-center justify-center rounded-full bg-surface/85 text-primary"
      >
        <WhIcon name="star" :size="12" filled />
      </span>

      <div
        class="absolute right-1 top-1 flex gap-1 opacity-0 transition-opacity focus-within:opacity-100 group-hover:opacity-100"
      >
        <button
          type="button"
          class="flex size-6 items-center justify-center rounded-[var(--radius-sm)] bg-surface/85 text-text-secondary hover:text-primary"
          :aria-label="
            meme.favorite ? t('memes.unfavorite') : t('memes.favorite')
          "
          :aria-pressed="meme.favorite"
          @click.stop="emit('toggleFavorite', index)"
        >
          <WhIcon name="star" :size="13" :filled="meme.favorite" />
        </button>
        <button
          type="button"
          class="flex size-6 items-center justify-center rounded-[var(--radius-sm)] bg-surface/85 text-text-secondary hover:text-text"
          :aria-label="t('memes.edit')"
          @click.stop="emit('edit', index)"
        >
          <WhIcon name="edit" :size="13" />
        </button>
        <button
          type="button"
          class="flex size-6 items-center justify-center rounded-[var(--radius-sm)] bg-surface/85 text-text-secondary hover:text-danger"
          :aria-label="t('memes.delete')"
          @click.stop="emit('remove', index)"
        >
          <WhIcon name="trash" :size="13" />
        </button>
      </div>

      <div class="flex min-w-0 items-center px-2 py-1.5">
        <span class="truncate text-caption text-text">{{ titleOf(meme) }}</span>
      </div>
    </div>
  </div>
</template>
