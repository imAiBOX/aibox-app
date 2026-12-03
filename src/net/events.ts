/**
 * 事件统一入口：
 * - 真 Tauri：`@tauri-apps/api/event` listen 四事件 → 转发进 client.ts 的 mock 同构总线；
 *   mock 模式不启动监听（mock 已经 globalThis.__aiboxEmit 推送）。
 * - 通道 toast：3s 自动消失（纯控制器，可注入 timer 单测）。
 * - 日志抽屉：log_line 环形缓冲，4KB 截断语义（截断 4KB/任务）。
 */
import { emitEvent, isMock, onEvent, type AiboxEvent } from "./client";
import i18n from "../i18n";

export { onEvent, emitEvent };

const EVENT_NAMES = [
  "download_progress",
  "task_phase",
  "channel_switched",
  "log_line",
  "download_finished",
  "tray_action",
] as const;

/** 幂等启动真事件桥（App 启动时调一次；mock/非 Tauri 环境为 noop） */
export function startTauriEvents(): () => void {
  if (isMock()) return () => undefined;
  if (typeof globalThis === "undefined" || !("__TAURI_INTERNALS__" in globalThis)) {
    return () => undefined;
  }
  let stopped = false;
  const unlisteners: Array<() => void> = [];
  void (async () => {
    try {
      const { listen } = await import("@tauri-apps/api/event");
      for (const name of EVENT_NAMES) {
        if (stopped) return;
        const un = await listen<Record<string, unknown>>(name, (e) => {
          emitEvent({ event: name, payload: e.payload } as AiboxEvent);
        });
        if (stopped) un();
        else unlisteners.push(un);
      }
    } catch {
      /* 事件桥失败不阻塞 UI（进度/日志降级为空） */
    }
  })();
  return () => {
    stopped = true;
    for (const un of unlisteners) {
      try {
        un();
      } catch {
        /* ignore */
      }
    }
    unlisteners.length = 0;
  };
}

/* ── 通道切换 toast（自动消失 3s） ── */
export const TOAST_MS = 3000;

export interface ToastController {
  /** 展示 toast（重复调用重置计时） */
  show(text: string): void;
  /** 立即隐藏 */
  hide(): void;
  /** 订阅当前文本（null=隐藏）；返回退订 */
  subscribe(fn: (text: string | null) => void): () => void;
}

export function createToastController(
  durationMs: number = TOAST_MS,
  timers: {
    setTimeout: (fn: () => void, ms: number) => unknown;
    clearTimeout: (h: unknown) => void;
  } = { setTimeout: (fn, ms) => setTimeout(fn, ms), clearTimeout: (h) => clearTimeout(h as ReturnType<typeof setTimeout>) },
): ToastController {
  let text: string | null = null;
  let timer: unknown = null;
  const subs = new Set<(t: string | null) => void>();
  const notify = () => {
    for (const fn of [...subs]) fn(text);
  };
  const clear = () => {
    if (timer !== null) {
      timers.clearTimeout(timer);
      timer = null;
    }
  };
  return {
    show(t) {
      text = t;
      clear();
      timer = timers.setTimeout(() => {
        text = null;
        timer = null;
        notify();
      }, durationMs);
      notify();
    },
    hide() {
      clear();
      if (text !== null) {
        text = null;
        notify();
      }
    },
    subscribe(fn) {
      subs.add(fn);
      fn(text);
      return () => subs.delete(fn);
    },
  };
}

/** 全局单例（App 订阅渲染；channel_switched 事件自动喂入） */
export const channelToast = createToastController();

/** 换源事件载荷（Rust 侧 `channel_switched`） */
export interface ChannelSwitchedPayload {
  from: string;
  to: string;
  /** 换源原因码：`slow-channel`（线路太慢）/ `download-fallback`（线路不可用） */
  reason: string;
}

/**
 * 换源提示文案（**走 i18n 字典**，不硬编码中英文）。
 *
 * **为什么按原因分文案**：小白看到 `direct → proxy` 完全不知道发生了什么；
 * 而「线路慢」与「线路坏了」需要用户做的事完全不同（前者继续等，后者换网络/代理）。
 * Rust 侧把真实原因带上来，这里只负责选对应的人话。
 */
export function formatChannelSwitched(p: ChannelSwitchedPayload): string {
  const key: "s4.switchedSlow" | "s4.switchedFallback" =
    p.reason === "slow-channel" ? "s4.switchedSlow" : "s4.switchedFallback";
  return i18n.t(key, { from: p.from, to: p.to });
}

/** 把 channel_switched 事件接入 toast（返回退订）；由 App 调用一次 */
export function feedToastFromEvents(
  toast: ToastController = channelToast,
  format: (p: ChannelSwitchedPayload) => string = formatChannelSwitched,
): () => void {
  return onEvent((e) => {
    if (e.event !== "channel_switched") return;
    toast.show(format(e.payload));
  });
}

/* ── 日志环形缓冲（只读抽屉数据源；4KB 截断） ── */
export const LOG_CAP_BYTES = 4096;

const utf8Encoder = new TextEncoder();
const utf8Decoder = new TextDecoder("utf-8");
/** UTF-8 多字节序列的后续字节（10xxxxxx） */
const isUtf8Continuation = (b: number) => (b & 0xc0) === 0x80;

/**
 * 单行超限截断：**头尾对半 + 中间截断标记**，UTF-8 字节边界安全。
 *
 * 对齐 Rust 侧同一核心（`aibox_core::exec::truncate_head_tail`，
 * `truncate_utf8` / `tasklog::truncate_line` 都走它）——报错常在行尾
 * （pip/编译器的结论在最后一行），旧版 head-only 会把尾部结论切没。
 * 标记用行级变体 `...[truncated, N bytes total]`（不内嵌换行，保持
 * `lines()` 的行原子性）；上限放不下「头+标记+尾」时退化为纯头部截断。
 */
export function truncateLogLine(text: string, maxBytes: number): string {
  const max = Math.max(0, Math.floor(maxBytes));
  const bytes = utf8Encoder.encode(text);
  if (bytes.length <= max) return text;
  const marker = `...[truncated, ${bytes.length} bytes total]`;
  const markerBytes = utf8Encoder.encode(marker);
  const budget = max - markerBytes.length;
  if (budget < 2) {
    // 上限放不下「头 + 标记 + 尾」→ 退化为纯头部截断（仍 ≤ max、边界安全）
    let end = Math.min(max, bytes.length);
    while (end > 0 && isUtf8Continuation(bytes[end])) end--;
    return utf8Decoder.decode(bytes.subarray(0, end));
  }
  const headLen = Math.floor(budget / 2);
  const tailLen = budget - headLen;
  let headEnd = Math.min(headLen, bytes.length);
  while (headEnd > 0 && isUtf8Continuation(bytes[headEnd])) headEnd--;
  let tailStart = bytes.length - tailLen;
  while (tailStart < bytes.length && isUtf8Continuation(bytes[tailStart])) tailStart++;
  const head = bytes.subarray(0, headEnd);
  const tail = bytes.subarray(tailStart);
  const out = new Uint8Array(headEnd + markerBytes.length + (bytes.length - tailStart));
  out.set(head, 0);
  out.set(markerBytes, headEnd);
  out.set(tail, headEnd + markerBytes.length);
  return utf8Decoder.decode(out);
}

export interface LogBuffer {
  push(text: string): void;
  lines(): string[];
  clear(): void;
  /** 当前占用字节（UTF-8 近似：按 code unit 计，够截断语义用） */
  bytes(): number;
}

export function createLogBuffer(capBytes: number = LOG_CAP_BYTES): LogBuffer {
  let lines: string[] = [];
  let size = 0;
  const lineBytes = (s: string) => s.length + 1;
  const trim = () => {
    while (size > capBytes && lines.length > 0) {
      size -= lineBytes(lines[0]);
      lines.shift();
    }
  };
  return {
    push(text) {
      // 单行超限：头尾对半截断（保尾；对齐 Rust truncate_utf8 语义）。
      // 预留 1 字节给行尾换行的计数，保证 bytes() ≤ cap。
      let line = text;
      if (lineBytes(line) > capBytes) line = truncateLogLine(line, Math.max(0, capBytes - 1));
      lines.push(line);
      size += lineBytes(line);
      trim();
    },
    lines: () => [...lines],
    clear() {
      lines = [];
      size = 0;
    },
    bytes: () => size,
  };
}

/** 全局日志缓冲 + log_line 接线（返回退订） */
export const appLog = createLogBuffer();

export function feedLogFromEvents(buffer: LogBuffer = appLog): () => void {
  return onEvent((e) => {
    if (e.event === "log_line") buffer.push(e.payload.text);
  });
}
