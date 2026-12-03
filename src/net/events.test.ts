/**
 * events 测试：toast 3s 自动消失（注入 timer）、log_line 4KB 截断、事件桥 noop 分支。
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  createLogBuffer,
  createToastController,
  feedLogFromEvents,
  feedToastFromEvents,
  formatChannelSwitched,
  LOG_CAP_BYTES,
  startTauriEvents,
  TOAST_MS,
  truncateLogLine,
} from "./events";
import { emitEvent } from "./client";
import i18n from "../i18n";

afterEach(() => {
  vi.useRealTimers();
});

describe("通道 toast（3s 自动消失）", () => {
  it("默认 3000ms", () => {
    expect(TOAST_MS).toBe(3000);
  });

  it("show → 订阅者收到文本；3s 后自动置 null", () => {
    vi.useFakeTimers();
    const toast = createToastController();
    const seen: (string | null)[] = [];
    toast.subscribe((t) => seen.push(t));
    toast.show("GitHub 超时 → npmmirror");
    expect(seen).toContain("GitHub 超时 → npmmirror");
    vi.advanceTimersByTime(2999);
    expect(seen[seen.length - 1]).toBe("GitHub 超时 → npmmirror");
    vi.advanceTimersByTime(1);
    expect(seen[seen.length - 1]).toBeNull();
  });

  it("重复 show 重置计时（后一条完整展示 3s）", () => {
    vi.useFakeTimers();
    const toast = createToastController();
    toast.show("one");
    vi.advanceTimersByTime(2000);
    toast.show("two");
    vi.advanceTimersByTime(2999);
    // one 的原始计时被清；two 还在
    let latest: string | null = null;
    toast.subscribe((t) => (latest = t));
    expect(latest).toBe("two");
    vi.advanceTimersByTime(1);
    expect(latest).toBeNull();
  });

  it("hide 立即消失", () => {
    vi.useFakeTimers();
    const toast = createToastController();
    toast.show("x");
    toast.hide();
    let latest: string | null = "init";
    toast.subscribe((t) => (latest = t));
    expect(latest).toBeNull();
    vi.advanceTimersByTime(5000);
    expect(latest).toBeNull();
  });

  it("channel_switched 事件喂入 toast（统一事件总线）", () => {
    const toast = createToastController();
    const off = feedToastFromEvents(toast, (p) => `${p.from}→${p.to}`);
    emitEvent({
      event: "channel_switched",
      payload: { from: "github.com", to: "npmmirror", reason: "timeout" },
    });
    let latest: string | null = null;
    toast.subscribe((t) => (latest = t));
    expect(latest).toBe("github.com→npmmirror");
    off();
  });

  it("默认文案按换源原因区分（线路慢 / 线路不可用）", () => {
    const toast = createToastController();
    const off = feedToastFromEvents(toast);
    let latest: string | null = null;
    toast.subscribe((t) => (latest = t));

    // 过慢换源：告诉用户「线路慢，已自动换到加速线路」
    emitEvent({
      event: "channel_switched",
      payload: { from: "DIRECT", to: "MIRROR", reason: "slow-channel" },
    });
    const slowText = latest ?? "";
    expect(slowText).toBe(i18n.t("s4.switchedSlow", { from: "DIRECT", to: "MIRROR" }));
    expect(slowText).toContain("DIRECT");
    expect(slowText).toContain("MIRROR");

    // 真故障换源：告诉用户「线路不可用，已自动换到备用线路」
    emitEvent({
      event: "channel_switched",
      payload: { from: "DIRECT", to: "MIRROR", reason: "download-fallback" },
    });
    const faultText = latest ?? "";
    expect(faultText).toBe(i18n.t("s4.switchedFallback", { from: "DIRECT", to: "MIRROR" }));
    expect(faultText).not.toBe(slowText);

    // 未知原因 → 回落「线路不可用」文案（不白屏、不漏文案）
    expect(formatChannelSwitched({ from: "A", to: "B", reason: "who-knows" })).toBe(
      i18n.t("s4.switchedFallback", { from: "A", to: "B" }),
    );
    off();
  });
});

describe("日志环形缓冲（4KB 截断）", () => {
  it("默认容量 4096 字节（截断 4KB）", () => {
    expect(LOG_CAP_BYTES).toBe(4096);
  });

  it("超限丢最旧行", () => {
    const buf = createLogBuffer(100); // 10 行 ×11B(10字符+换行)
    for (let i = 0; i < 20; i++) buf.push(`line-${i}`.padEnd(10, "x"));
    expect(buf.bytes()).toBeLessThanOrEqual(100);
    const lines = buf.lines();
    expect(lines.length).toBeLessThan(20);
    expect(lines[0]).toContain("line-"); // 保留的是较新的
    expect(lines[lines.length - 1]).toBe("line-19".padEnd(10, "x"));
  });

  it("单行超限 → 头尾对半截断（不再是 head-only）", () => {
    const buf = createLogBuffer(50);
    buf.push("y".repeat(500));
    expect(buf.bytes()).toBeLessThanOrEqual(50);
    expect(buf.lines()).toHaveLength(1);
    const line = buf.lines()[0];
    expect(line).toContain("[truncated"); // 中间截断标记
    expect(line.endsWith("y")).toBe(true); // 尾部保留
    expect(line.startsWith("yyyy")).toBe(true); // 头部保留
  });

  it("超长单行截断后尾部报错串仍保留（人话兤底靠尾部）", () => {
    const buf = createLogBuffer(300);
    const tail = "ERROR: Package 'nanobot-ai' requires a different Python: 3.9.6";
    buf.push("[install] pip install -r requirements.txt\n" + "x".repeat(2000) + "\n" + tail);
    const line = buf.lines()[0];
    expect(line.startsWith("[install]")).toBe(true); // 头部保留
    expect(line).toContain(tail); // 尾部目标串完整保留
    expect(line).toContain("[truncated");
    expect(buf.bytes()).toBeLessThanOrEqual(300);
  });

  it("UTF-8 字节边界安全：多字节字符不被切碎", () => {
    const buf = createLogBuffer(120);
    buf.push("中".repeat(500)); // 1500 字节
    const line = buf.lines()[0];
    expect(buf.bytes()).toBeLessThanOrEqual(120);
    expect(new TextEncoder().encode(line).length).toBeLessThanOrEqual(119);
    expect(line).not.toContain("\uFFFD"); // 无半截字符（不 panic 不乱码）
  });

  it("log_line 事件喂入", () => {
    const buf = createLogBuffer();
    const off = feedLogFromEvents(buf);
    emitEvent({ event: "log_line", payload: { text: "hello" } });
    expect(buf.lines()).toEqual(["hello"]);
    off();
    emitEvent({ event: "log_line", payload: { text: "after" } });
    expect(buf.lines()).toEqual(["hello"]);
  });

  it("clear 清空", () => {
    const buf = createLogBuffer();
    buf.push("a");
    buf.clear();
    expect(buf.lines()).toEqual([]);
    expect(buf.bytes()).toBe(0);
  });
});

describe("truncateLogLine（纯函数，对齐 Rust truncate_head_tail）", () => {
  const enc = new TextEncoder();

  it("不超限 → 原样返回", () => {
    expect(truncateLogLine("hello", 100)).toBe("hello");
    expect(truncateLogLine("中文行", 9)).toBe("中文行"); // 恰好 9 字节
  });

  it("超限 → 头尾对半 + 标记，总字节 ≤ max", () => {
    const t = truncateLogLine("a".repeat(1000), 100);
    expect(enc.encode(t).length).toBeLessThanOrEqual(100);
    expect(t.startsWith("a")).toBe(true);
    expect(t.endsWith("a")).toBe(true);
    expect(t).toContain("[truncated, 1000 bytes total]");
  });

  it("上限放不下标记 → 纯头部截断（仍 ≤ max、边界安全）", () => {
    const t = truncateLogLine("中".repeat(100), 10);
    expect(enc.encode(t).length).toBeLessThanOrEqual(10);
    expect(t).not.toContain("[truncated");
    expect(t).not.toContain("\uFFFD");
  });
});

describe("startTauriEvents（mock/浏览器 noop）", () => {
  it("返回退订函数且不抛", () => {
    const stop = startTauriEvents();
    expect(typeof stop).toBe("function");
    expect(() => stop()).not.toThrow();
  });
});
