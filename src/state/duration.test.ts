/**
 * 时长人话：英文界面绝不能出现「秒 / 分」（旧版硬编 → 「running for 45 秒」）。
 */
import { describe, expect, it } from "vitest";
import { formatDuration } from "./duration";

describe("formatDuration", () => {
  it("< 60 秒 → dur.sec（只有秒，不带 0 分）", () => {
    expect(formatDuration(0)).toEqual({ key: "dur.sec", params: { n: 0 } });
    expect(formatDuration(45)).toEqual({ key: "dur.sec", params: { n: 45 } });
    expect(formatDuration(59.4)).toEqual({ key: "dur.sec", params: { n: 59 } });
  });

  it("整分 → dur.min", () => {
    expect(formatDuration(60)).toEqual({ key: "dur.min", params: { n: 1 } });
    expect(formatDuration(600)).toEqual({ key: "dur.min", params: { n: 10 } });
  });

  it("分+秒 → dur.minSec", () => {
    expect(formatDuration(80)).toEqual({ key: "dur.minSec", params: { m: 1, s: 20 } });
    expect(formatDuration(3599)).toEqual({ key: "dur.minSec", params: { m: 59, s: 59 } });
  });

  it("未知/非法值 → null（界面不渲染，绝不出现 NaN）", () => {
    expect(formatDuration(null)).toBeNull();
    expect(formatDuration(undefined)).toBeNull();
    expect(formatDuration(Number.NaN)).toBeNull();
    expect(formatDuration(Number.POSITIVE_INFINITY)).toBeNull();
    expect(formatDuration(-5)).toBeNull();
  });
});
