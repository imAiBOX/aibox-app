import { describe, expect, it } from "vitest";
import { pathRow, versionRow } from "./selfCheck";

describe("升级后自检 · 数据目录行", () => {
  it("未声明数据目录 → 说清楚「没有声明」，不装作检查过", () => {
    expect(pathRow(0, undefined)).toEqual({ tone: "muted", key: "s8.selfCheckNoPaths", params: {} });
  });

  it("还在查 → 「检查中」（不能先说「都在」）", () => {
    expect(pathRow(3, undefined)).toMatchObject({ tone: "muted", key: "s8.selfCheckChecking" });
  });

  it("查不出来 → 警告 + 让用户自己看（不假装 0 缺失）", () => {
    expect(pathRow(3, null)).toEqual({ tone: "warn", key: "s8.selfCheckUnknown", params: {} });
  });

  it("全在 → ok 并带上目录数", () => {
    expect(pathRow(3, [])).toEqual({ tone: "ok", key: "s8.selfCheckPathsOk", params: { n: 3 } });
  });

  it("有缺失 → 警告 + 列出缺失路径（用户才知道该去哪找）", () => {
    expect(pathRow(3, ["~/A", "~/B"])).toEqual({
      tone: "warn",
      key: "s8.selfCheckPathsMissing",
      params: { n: 2, paths: "~/A, ~/B" },
    });
  });
});

describe("升级后自检 · 版本行", () => {
  it("probe 给确定版本 → ok", () => {
    expect(versionRow(true)).toEqual({ tone: "ok", key: "s8.selfCheckVersionOk" });
  });

  it("probe 没确认（present/unconfirmed）→ 警告 + 让用户打开一次", () => {
    expect(versionRow(false)).toEqual({ tone: "warn", key: "s8.selfCheckVersionUnverified" });
  });
});
