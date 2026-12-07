/**
 * ESC 关闭弹层的**最小键盘约定**。
 *
 * 为什么只做 ESC、且只在少数弹层上做：
 * - 仓内没有既有的键盘约定（没有全局快捷键层），一次引入太多按键会互相打架；
 * - 只对「关掉它**不会**让用户误以为取消了正在进行的操作」的弹层生效。
 *   执行中（EXECUTE）的日志抽屉、安装确认类界面**故意不接**：
 *   用户按 ESC 会以为「取消安装了」，但实际还在装 —— 这比不能关更糟。
 * - 不引入依赖：只监听 `window` 的 `keydown`。
 */
import { useEffect, useRef } from "react";

/** 只依赖 add/removeEventListener 的最小事件目标（便于无 DOM 环境下单测） */
export interface KeydownTarget {
  addEventListener(type: "keydown", listener: (e: { key: string }) => void): void;
  removeEventListener(type: "keydown", listener: (e: { key: string }) => void): void;
}

/**
 * 绑定 ESC 到 `onEscape`（纯逻辑，可测）：返回退订函数。
 *
 * `enabled=false` 时**不挂任何监听**（执行中/准备中禁用，避免误关）。
 */
export function bindEscapeKey(
  target: KeydownTarget,
  onEscape: () => void,
  enabled = true,
): () => void {
  if (!enabled) return () => undefined;
  const listener = (e: { key: string }) => {
    if (e.key === "Escape") onEscape();
  };
  target.addEventListener("keydown", listener);
  return () => target.removeEventListener("keydown", listener);
}

/**
 * 弹层挂载处调用：ESC → `onEscape`。
 *
 * 回调用 ref 保持最新（弹层重渲染时不会因闭包捕获旧 state 而关错东西），
 * `enabled` 变化时重新绑定。
 */
export function useEscapeKey(enabled: boolean, onEscape: () => void): void {
  const handler = useRef(onEscape);
  handler.current = onEscape;
  useEffect(
    () => bindEscapeKey(window, () => handler.current(), enabled),
    [enabled],
  );
}
