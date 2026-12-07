/**
 * ESC 关闭约定的纯逻辑单测（vitest 环境为 node，故用最小假事件目标，
 * 不依赖 jsdom）。
 */
import { describe, expect, it } from "vitest";
import { bindEscapeKey, type KeydownTarget } from "./useEscapeKey";

function fakeTarget() {
  const listeners = new Set<(e: { key: string }) => void>();
  const target: KeydownTarget = {
    addEventListener: (_t, fn) => void listeners.add(fn),
    removeEventListener: (_t, fn) => void listeners.delete(fn),
  };
  const press = (key: string) => {
    for (const fn of [...listeners]) fn({ key });
  };
  return { target, press, listeners };
}

describe("bindEscapeKey", () => {
  it("enabled=true → ESC 触发一次", () => {
    const { target, press, listeners } = fakeTarget();
    let n = 0;
    bindEscapeKey(target, () => n++);
    expect(listeners.size).toBe(1);
    press("Escape");
    expect(n).toBe(1);
  });

  it("enabled=false → 完全不挂监听，ESC 不触发", () => {
    const { target, press, listeners } = fakeTarget();
    let n = 0;
    bindEscapeKey(target, () => n++, false);
    expect(listeners.size).toBe(0);
    press("Escape");
    expect(n).toBe(0);
  });

  it("其他键不触发", () => {
    const { target, press } = fakeTarget();
    let n = 0;
    bindEscapeKey(target, () => n++);
    press("Enter");
    press("a");
    press("Esc"); // 只认 "Escape"
    expect(n).toBe(0);
  });

  it("退订函数移除监听（弹层关闭后不再响应）", () => {
    const { target, press, listeners } = fakeTarget();
    let n = 0;
    const off = bindEscapeKey(target, () => n++);
    off();
    expect(listeners.size).toBe(0);
    press("Escape");
    expect(n).toBe(0);
  });
});
