import { describe, expect, it } from "vitest";
import {
  SELFUPDATE_PERIOD_MS,
  SELFUPDATE_START_DELAY_MS,
  createSelfUpdateMemoryStore,
  isBusyStatus,
  progressPercent,
  shouldAutoDownload,
  stageStatusKey,
} from "./selfUpdate";

describe("shouldAutoDownload", () => {
  it("off 档永不自动下载（连有更新也不下）", () => {
    expect(shouldAutoDownload("off", true, false)).toBe(false);
    expect(shouldAutoDownload("off", false, false)).toBe(false);
  });
  it("install / download 档：有更新且空闲才下", () => {
    for (const mode of ["install", "download"] as const) {
      expect(shouldAutoDownload(mode, true, false)).toBe(true);
      expect(shouldAutoDownload(mode, true, true)).toBe(false);
      expect(shouldAutoDownload(mode, false, false)).toBe(false);
    }
  });
});

describe("progressPercent", () => {
  it("按字节算百分比并夹在 0-100", () => {
    expect(progressPercent(0, 100)).toBe(0);
    expect(progressPercent(50, 100)).toBe(50);
    expect(progressPercent(99, 100)).toBe(99);
    expect(progressPercent(200, 100)).toBe(100);
  });
  it("total 未知或不合法 → null（不显示数字，避免假精度）", () => {
    expect(progressPercent(10, undefined)).toBeNull();
    expect(progressPercent(10, 0)).toBeNull();
    expect(progressPercent(10, -5)).toBeNull();
  });
});

describe("isBusyStatus", () => {
  it("只有空闲/完成/出错才算不忙", () => {
    expect(isBusyStatus("IDLE")).toBe(false);
    expect(isBusyStatus("DONE")).toBe(false);
    expect(isBusyStatus("ERROR")).toBe(false);
    expect(isBusyStatus("EXECUTE")).toBe(true);
    expect(isBusyStatus("PLAN")).toBe(true);
  });
});

describe("stageStatusKey", () => {
  it("把 Rust 状态映射成人话文案 key，未知值不泄漏内部字符串", () => {
    expect(stageStatusKey("staged")).toBe("update.statusReady");
    expect(stageStatusKey("cached")).toBe("update.statusReady");
    expect(stageStatusKey("off")).toBe("update.statusFailed");
    expect(stageStatusKey("disabled")).toBe("update.statusOff");
    expect(stageStatusKey("WEIRD_INTERNAL_CODE")).toBe("update.statusFailed");
  });
});

describe("createSelfUpdateMemoryStore", () => {
  it("内存后端可存可读（无 localStorage 环境）", async () => {
    const store = createSelfUpdateMemoryStore(null);
    expect(await store.load()).toEqual({});
    await store.save({ lastCheckMs: 123, latestVersion: "v0.1.43" });
    expect(await store.load()).toEqual({ lastCheckMs: 123, latestVersion: "v0.1.43" });
  });
  it("kv 后端透传（真分支用 SQLite）", async () => {
    const map = new Map<string, unknown>();
    const kv = {
      async get<T>(k: string) {
        return (map.get(k) ?? null) as T | null;
      },
      async set(k: string, v: unknown) {
        map.set(k, v);
      },
    };
    const store = createSelfUpdateMemoryStore(kv);
    await store.save({ lastCheckMs: 7 });
    expect(map.get("selfupdate.memory")).toEqual({ lastCheckMs: 7 });
    expect(await store.load()).toEqual({ lastCheckMs: 7 });
  });
});

describe("节奏常量", () => {
  it("启动 60s 后首查、之后 6 小时一次", () => {
    expect(SELFUPDATE_START_DELAY_MS).toBe(60_000);
    expect(SELFUPDATE_PERIOD_MS).toBe(6 * 60 * 60 * 1000);
  });
});
