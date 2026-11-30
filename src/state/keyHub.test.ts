/**
 * 「一个 key 通吃」聚合与共用 key 判定。
 */
import { describe, expect, it } from "vitest";
import { keyProviderCoverage, sharedKeyProvider } from "./keyHub";

const APPS = [
  { id: "a", name: "A", keyProviders: ["openrouter", "anthropic"] },
  { id: "b", name: "B", keyProviders: ["openrouter"] },
  { id: "c", name: "C", keyProviders: ["anthropic", "openai"] },
  { id: "d", name: "D" },
];

describe("keyProviderCoverage", () => {
  it("按覆盖数降序聚合", () => {
    const cov = keyProviderCoverage(APPS);
    expect(cov[0].provider).toBe("anthropic");
    expect(cov[0].count).toBe(2);
    expect(cov.find((c) => c.provider === "openrouter")?.count).toBe(2);
  });

  it("没有 keyProviders 的应用不贡献覆盖", () => {
    const cov = keyProviderCoverage(APPS);
    expect(cov.every((c) => !c.appIds.includes("d"))).toBe(true);
  });

  it("TokensHubs 即使覆盖数更小也排第一", () => {
    const cov = keyProviderCoverage([
      ...APPS,
      { id: "t", name: "T", keyProviders: ["TokensHubs"] },
    ]);
    expect(cov[0].provider).toBe("TokensHubs");
    expect(cov[0].count).toBe(1); // 明显小于 anthropic/openrouter 的 2
    expect(cov[1].count).toBeGreaterThanOrEqual(cov[0].count); // 其余仍按覆盖数降序
  });

  it("没有 TokensHubs 时排序规则不变（回归）", () => {
    const cov = keyProviderCoverage(APPS);
    expect(cov.map((c) => c.provider)).toEqual([
      "anthropic",
      "openrouter",
      "openai",
    ]);
  });
});

describe("sharedKeyProvider", () => {
  it("已装应用与候选共用同一 key → 返回该 provider", () => {
    expect(sharedKeyProvider({ id: "x", name: "X", keyProviders: ["openrouter"] }, APPS)).toBe(
      "openrouter",
    );
  });
  it("没有共用 → null", () => {
    expect(sharedKeyProvider({ id: "x", name: "X", keyProviders: ["deepseek"] }, APPS)).toBeNull();
    expect(sharedKeyProvider({ id: "x", name: "X" }, APPS)).toBeNull();
  });
});
