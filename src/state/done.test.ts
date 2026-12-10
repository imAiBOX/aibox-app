/**
 * 完成页标题文案（S7）：不能无条件报喜。
 *
 * 真机（macOS 0.1.57/0.1.58）踩到：走「推荐 TokensHubs（聚合 key）」这条路，
 * key 从来没写进应用、模型也没接上，完成页却照旧喊「安裝完成。真的可以用。」。
 */
import { describe, expect, it } from "vitest";
import { doneTitleKey } from "./done";

const base = { unverified: false, probePresent: false, modelMissing: false, skippedCount: 0, notTested: false };

describe("doneTitleKey：报喜口径", () => {
  it("全部就绪 → 才允许说「真的可以用」", () => {
    expect(doneTitleKey(base)).toBe("s7.title");
  });

  it("模型没配置（引导式手动 / 跳过配置）→ 如实说模型还没设定", () => {
    expect(doneTitleKey({ ...base, modelMissing: true })).toBe("s7.titleNoModel");
  });

  it("两件事同时发生 → 先说没装上的（更严重、更具体）", () => {
    expect(doneTitleKey({ ...base, modelMissing: true, skippedCount: 2 })).toBe("s7.titlePartial");
  });

  it("版本没确认 → 两句「待确认」标题按 probe 结果分开说", () => {
    expect(doneTitleKey({ ...base, unverified: true })).toBe("s7.installUnverified");
    expect(doneTitleKey({ ...base, unverified: true, probePresent: true })).toBe("s7.presentUnverified");
  });

  it("有组件没装上（模型正常）→ titlePartial", () => {
    expect(doneTitleKey({ ...base, skippedCount: 1 })).toBe("s7.titlePartial");
  });

  it("配置写了但没测成（跳过验证 / 网络不通后跳过）→ 不说「真的可以用」", () => {
    expect(doneTitleKey({ ...base, notTested: true })).toBe("s7.titleNotTested");
  });

  it("真测通了 → 才回到 normal 标题", () => {
    expect(doneTitleKey({ ...base, notTested: false })).toBe("s7.title");
  });
});
