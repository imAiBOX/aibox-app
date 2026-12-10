import { describe, expect, it } from "vitest";
import { residualLeftCount, residualRows } from "./residual";

describe("residualRows", () => {
  it("undefined = 还在查，null = 查不出来（两种「不知道」必须分开）", () => {
    expect(residualRows(["~/a"], undefined)).toEqual([{ path: "~/a", state: "checking" }]);
    expect(residualRows(["~/a"], null)).toEqual([{ path: "~/a", state: "unknown" }]);
  });

  it("按路径对上就给出结论：还在 / 已不在", () => {
    expect(
      residualRows(["~/a", "~/b"], [
        { path: "~/a", exists: true },
        { path: "~/b", exists: false },
      ]),
    ).toEqual([
      { path: "~/a", state: "exists" },
      { path: "~/b", state: "gone" },
    ]);
  });

  it("后端漏回某条 → 该条 unknown，绝不猜「已清理干净」", () => {
    const rows = residualRows(["~/a", "~/b"], [{ path: "~/a", exists: false }]);
    expect(rows).toEqual([
      { path: "~/a", state: "gone" },
      { path: "~/b", state: "unknown" },
    ]);
  });

  it("保持声明顺序，不因后端返回顺序变化而跳动", () => {
    const rows = residualRows(["~/b", "~/a"], [
      { path: "~/a", exists: true },
      { path: "~/b", exists: true },
    ]);
    expect(rows.map((r) => r.path)).toEqual(["~/b", "~/a"]);
  });

  it("空清单不产生行", () => {
    expect(residualRows([], [])).toEqual([]);
    expect(residualRows([], null)).toEqual([]);
  });
});

describe("residualLeftCount", () => {
  it("只数确认还在的，unknown 不计入", () => {
    expect(
      residualLeftCount([
        { path: "~/a", state: "exists" },
        { path: "~/b", state: "unknown" },
        { path: "~/c", state: "gone" },
      ]),
    ).toBe(1);
  });
});
