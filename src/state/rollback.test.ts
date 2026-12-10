import { describe, expect, it } from "vitest";
import {
  ROLLBACK_BLOCK_TEXT,
  ROLLBACK_CAVEATS,
  compareVersions,
  rollbackBlocker,
} from "./rollback";

describe("compareVersions", () => {
  it("数字段按数值比（0.1.9 < 0.1.10，v 前缀不影响）", () => {
    expect(compareVersions("0.1.9", "0.1.10")).toBe(-1);
    expect(compareVersions("v0.1.58", "0.1.57")).toBe(1);
    expect(compareVersions("0.1.58", "0.1.58")).toBe(0);
    expect(compareVersions("v0.1.58", "0.1.58")).toBe(0);
  });
});

describe("rollbackBlocker", () => {
  it("没有快照 → no-snapshot（不说「已是最新」那种含糊话）", () => {
    expect(rollbackBlocker(undefined, "0.1.58")).toBe("no-snapshot");
    expect(rollbackBlocker(null, "0.1.58")).toBe("no-snapshot");
  });
  it("只在快照确实更旧时放行", () => {
    expect(rollbackBlocker({ version: "0.1.57" }, "0.1.58")).toBeNull();
  });
  it("同版本 / 更新版本都拒绝（回退不是「任意切版本」通道）", () => {
    expect(rollbackBlocker({ version: "0.1.58" }, "0.1.58")).toBe("same-version");
    expect(rollbackBlocker({ version: "0.1.59" }, "0.1.58")).toBe("newer-than-current");
  });
});

describe("文案表", () => {
  it("每种阻断都有各自的解释（不许三种情况说同一句话）", () => {
    const text = new Set(Object.values(ROLLBACK_BLOCK_TEXT));
    expect(text.size).toBe(3);
    expect(Object.keys(ROLLBACK_BLOCK_TEXT).sort()).toEqual([
      "newer-than-current",
      "no-snapshot",
      "same-version",
    ]);
  });
  it("确认页五条代价齐全且不重复（重启 / 功能 / 数据 / 改设置 / 回头路）", () => {
    expect(ROLLBACK_CAVEATS).toHaveLength(5);
    expect(new Set(ROLLBACK_CAVEATS).size).toBe(5);
    // 「会自动把自动安装降级」必须说出口 —— 悄悄改用户设置是不允许的
    expect(ROLLBACK_CAVEATS).toContain("update.rollbackCaveatAutoOff");
  });
});
