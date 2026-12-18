import { reactive } from "vue";

export type ToastKind = "success" | "info" | "error";

export interface ToastItem {
  id: number;
  kind: ToastKind;
  text: string;
}

// 全局 Toast 队列（底部状态栏上方居中，2.5s 自动消失）
export const toastState = reactive<{ items: ToastItem[] }>({ items: [] });

let seq = 1;
type TimerId = ReturnType<typeof setTimeout>;
const timers = new Map<number, TimerId>();
const TOAST_MS = 2500;

function dismiss(id: number) {
  const idx = toastState.items.findIndex((i) => i.id === id);
  if (idx >= 0) toastState.items.splice(idx, 1);
  timers.delete(id);
}

function push(kind: ToastKind, text: string) {
  // 同一条提示还在屏幕上就不再叠一条（连敲回车会同时冒出三四条一模一样的）：原地续时
  const existing = toastState.items.find(
    (i) => i.kind === kind && i.text === text,
  );
  const id = existing?.id ?? seq++;
  if (!existing) toastState.items.push({ id, kind, text });
  const timer = timers.get(id);
  if (timer !== undefined) clearTimeout(timer);
  timers.set(
    id,
    setTimeout(() => dismiss(id), TOAST_MS),
  );
}

export const toast = {
  success: (text: string) => push("success", text),
  info: (text: string) => push("info", text),
  error: (text: string) => push("error", text),
};
