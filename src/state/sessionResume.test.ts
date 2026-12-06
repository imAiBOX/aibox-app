/**
 * 断点续装弹层相位：准备失败必须可见（旧版点了「继续」毫无反应）。
 */
import { describe, expect, it } from "vitest";
import {
  createResumePhase,
  resumeBusy,
  resumeFailed,
  resumePhaseReduce,
} from "./sessionResume";

describe("resumePhaseReduce", () => {
  it("初始 = asking（弹层只问「继续还是重新开始」）", () => {
    expect(createResumePhase()).toBe("asking");
    expect(resumeBusy("asking")).toBe(false);
    expect(resumeFailed("asking")).toBe(false);
  });

  it("点「继续」→ preparing：按钮禁用（防连点双开）+ 不显示失败提示", () => {
    const p = resumePhaseReduce("asking", { type: "PREPARE" });
    expect(p).toBe("preparing");
    expect(resumeBusy(p)).toBe(true);
    expect(resumeFailed(p)).toBe(false);
  });

  it("准备中再点 → 仍是 preparing（不发起第二轮重建）", () => {
    expect(resumePhaseReduce("preparing", { type: "PREPARE" })).toBe("preparing");
  });

  it("准备失败 → failed：必须有可见提示，且可以再试", () => {
    const p = resumePhaseReduce("preparing", { type: "FAILED" });
    expect(p).toBe("failed");
    expect(resumeFailed(p)).toBe(true);
    expect(resumeBusy(p)).toBe(false);
    expect(resumePhaseReduce(p, { type: "PREPARE" })).toBe("preparing");
  });

  it("准备成功 / 重新开始 → 回到 asking", () => {
    expect(resumePhaseReduce("preparing", { type: "PREPARED" })).toBe("asking");
    expect(resumePhaseReduce("failed", { type: "RESET" })).toBe("asking");
  });
});
