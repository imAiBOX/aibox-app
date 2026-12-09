import { describe, expect, it } from "vitest";
import {
  IDLE_HIDDEN_MS,
  IDLE_VISIBLE_MS,
  STAGED_GRACE_MS,
  shouldIdleApply,
  type IdleApplyInput,
} from "./idleApply";

const base = (over: Partial<IdleApplyInput> = {}): IdleApplyInput => ({
  auto: "install",
  stagedVersion: "0.1.50",
  stagedAtMs: 0,
  status: "IDLE",
  windowVisible: false,
  idleMs: IDLE_HIDDEN_MS,
  nowMs: 10 * 60 * 1000,
  triedVersions: [],
  ...over,
});

describe("空闲静默升级判定", () => {
  it("托盘里放着 5 分钟 + 有暂存 + 默认档 → 动手", () => {
    expect(shouldIdleApply(base())).toEqual({ apply: true, version: "0.1.50" });
  });

  it("档位不是 install（download/off）绝不自动换文件", () => {
    for (const auto of ["download", "off", null, undefined, "bogus"]) {
      expect(shouldIdleApply(base({ auto }))).toEqual({ apply: false, reason: "mode" });
    }
  });

  it("没有暂存版本 → 不动", () => {
    expect(shouldIdleApply(base({ stagedVersion: null }))).toEqual({ apply: false, reason: "no-staged" });
    expect(shouldIdleApply(base({ stagedVersion: "  " }))).toEqual({ apply: false, reason: "no-staged" });
  });

  it("正在装应用/配置/验证（非 IDLE）→ 不动（换了等于白装）", () => {
    for (const status of ["SCAN", "PLAN", "CONFIRM", "EXECUTE", "CONFIG", "VERIFY", "DONE", "ERROR"] as const) {
      expect(shouldIdleApply(base({ status }))).toEqual({ apply: false, reason: "busy" });
    }
  });

  it("窗口可见时必须闲够 30 分钟，托盘里只要 5 分钟", () => {
    expect(shouldIdleApply(base({ windowVisible: true, idleMs: IDLE_HIDDEN_MS }))).toEqual({
      apply: false,
      reason: "active",
    });
    expect(shouldIdleApply(base({ windowVisible: true, idleMs: IDLE_VISIBLE_MS })).apply).toBe(true);
  });

  it("刚下完不到宽限期 → 先等一下（别和下载收尾抢磁盘）", () => {
    expect(shouldIdleApply(base({ stagedAtMs: 9 * 60 * 1000 }))).toEqual({ apply: false, reason: "grace" });
    expect(shouldIdleApply(base({ stagedAtMs: 0 })).apply).toBe(true);
  });

  it("同一版本本进程内试过就不再反复试（失败也不循环重启）", () => {
    expect(shouldIdleApply(base({ triedVersions: ["0.1.50"] }))).toEqual({ apply: false, reason: "tried" });
    expect(shouldIdleApply(base({ triedVersions: ["0.1.49"], stagedAtMs: 0 })).apply).toBe(true);
  });

  it("宽限期常量是 10 分钟（防止被改成 0 后一装完就重启）", () => {
    expect(STAGED_GRACE_MS).toBe(10 * 60 * 1000);
  });
});
