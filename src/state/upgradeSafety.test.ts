import { describe, expect, it } from "vitest";
import { coveredByDataPaths, homeDeletes, homeRelativeDataPaths, upgradeSafety } from "./upgradeSafety";

const silly = {
  packages: [
    {
      id: "sillytavern-mac",
      platforms: ["macos"],
      install: { args: ["bash", "-lc", 'set -e; rm -rf "$HOME/SillyTavern"; mkdir -p "$HOME/SillyTavern"'] },
    },
  ],
  maintenance: { dataPaths: ["~/Library/Application Support/SillyTavern"] },
};

const sillyFixed = {
  ...silly,
  maintenance: { dataPaths: ["~/SillyTavern", "~/Library/Application Support/SillyTavern"] },
};

describe("升级安全闸门", () => {
  it("脚本删 ~/SillyTavern 但 dataPaths 只有 Library 那个 → 拦下（真机事故原样）", () => {
    const r = upgradeSafety(silly, "macos");
    expect(r.safe).toBe(false);
    expect(r.unsafePaths).toEqual(["SillyTavern"]);
    expect(r.rebuildPaths).toEqual([]);
  });

  it("dataPaths 补上 ~/SillyTavern 后 → 放行", () => {
    // 已覆盖 → 可升级，但要告诉用户「这个目录会被重建」（G1 确认卡用）
    expect(upgradeSafety(sillyFixed, "macos")).toEqual({ safe: true, unsafePaths: [], rebuildPaths: ["SillyTavern"] });
  });

  it("只看本机平台的包（Windows 包不该拦住 mac 升级）", () => {
    const doc = {
      packages: [
        { id: "a-mac", platforms: ["macos"], install: { args: ["sh", "-c", 'rm -rf "$HOME/Data"'] } },
        { id: "a-win", platforms: ["windows"], install: { args: ["powershell", "-Command", 'Remove-Item $env:USERPROFILE\\Other'] } },
      ],
      maintenance: { dataPaths: ["~/Data"] },
    };
    expect(upgradeSafety(doc, "macos").safe).toBe(true);
    expect(upgradeSafety(doc, "windows").safe).toBe(false);
  });

  it("平台未知 → 检查全部包（宁严不宽）", () => {
    const doc = {
      packages: [{ id: "a-win", platforms: ["windows"], install: { args: ["powershell", "-Command", 'Remove-Item $env:USERPROFILE\\Other'] } }],
      maintenance: { dataPaths: ["~/Data"] },
    };
    expect(upgradeSafety(doc, undefined).safe).toBe(false);
  });

  it("自家缓存与临时目录不算用户资产", () => {
    expect(homeDeletes({ install: { args: ["sh", "-c", 'rm -rf "$HOME/.aibox/x"; rm -rf "$HOME/tmp/y"'] } })).toEqual([]);
  });

  it("dataPaths 归一化支持 ~ / $HOME / %USERPROFILE%", () => {
    const doc = { maintenance: { dataPaths: ["~/A", "$HOME/B", "%USERPROFILE%\\C\\D"] } };
    expect(homeRelativeDataPaths(doc)).toEqual(["A", "B", "C/D"]);
  });

  it("脏数据（非数组字段）不抛异常，也不让闸门 fail-open", () => {
    // 2026-12-10 真机：sillytavern/app.json 顶层写成 `dataPaths: {}`（不是 null、不是数组）。
    // 旧实现用 `?? []` 展开 → TypeError → S8Manage 的逐应用 try/catch 吞掉 →
    // G1 说明卡静默不弹、直接进重装流程（而该脚本会 rm -rf ~/SillyTavern）。
    const dirty = {
      packages: [{ id: "mac", platforms: ["macos"], install: { args: ["bash", "-lc", 'rm -rf "$HOME/SillyTavern"'] } }],
      maintenance: { dataPaths: ["~/SillyTavern"] },
      dataPaths: {},
    } as unknown as Parameters<typeof upgradeSafety>[0];
    const r = upgradeSafety(dirty, "macOS");
    expect(r.rebuildPaths).toEqual(["SillyTavern"]);
    expect(r.safe).toBe(true);
    expect(homeRelativeDataPaths({ dataPaths: {} } as never)).toEqual([]);
    expect(homeRelativeDataPaths({ dataPaths: "~/X" } as never)).toEqual([]);
    expect(homeDeletes({ install: { args: "rm -rf $HOME/X" } } as never)).toEqual([]);
    expect(upgradeSafety({ packages: {} } as never).rebuildPaths).toEqual([]);
  });

  it("覆盖判定按路径段，不做前缀误判", () => {
    expect(coveredByDataPaths("SillyTavern", ["SillyTavern"])).toBe(true);
    expect(coveredByDataPaths("SillyTavern/data", ["SillyTavern"])).toBe(true);
    expect(coveredByDataPaths("SillyTavern", ["SillyTavern/data"])).toBe(true);
    expect(coveredByDataPaths("SillyTavern2", ["SillyTavern"])).toBe(false);
  });
});
