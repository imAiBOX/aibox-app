/**
 * 「一个 key 通吃」聚合与共用 key 判定。
 */
import { describe, expect, it } from "vitest";
import { AGGREGATOR_PROVIDERS, keyCoverage, keyProviderCoverage, sharedKeyProvider } from "./keyHub";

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

/**
 * 覆盖明细：「直接声明」与「换个地址也能用」必须分开算。
 *
 * 背景（2026-12-10 用户提问）：首页写着 TokensHubs 可用于 22 个应用，而 OpenRouter 是 30——
 * 数字都是真的，但用户看到「主推的那个覆盖更差」。真实原因是口径不同：
 * OpenRouter 的关键路被算进了 openai 兼容那一档。这里把两种口径分开，
 * 且**只对聚合型服务商**算兼容覆盖（官方直连 key 换地址也不能乱用）。
 */
describe("keyCoverage", () => {
  const APPS2 = [
    { id: "a", name: "A", keyProviders: ["TokensHubs", "openai"] },
    { id: "b", name: "B", keyProviders: ["openai"] },
    { id: "c", name: "C", keyProviders: ["openai-compatible"] },
    { id: "d", name: "D", keyProviders: ["custom"] },
    { id: "e", name: "E" },
    { id: "f", name: "F", keyProviders: ["anthropic"] },
  ];

  it("聚合 key：直接声明 + 支持自定义地址的分开返回", () => {
    const cov = keyCoverage(APPS2, "TokensHubs");
    expect(cov.direct.map((a) => a.id)).toEqual(["a"]);
    // b/c/d 都能填自定义 OpenAI 兼容地址；e 任何 key 都不支持；f 是 anthropic 专用
    expect(cov.compatible.map((a) => a.id)).toEqual(["b", "c", "d"]);
  });

  it("兼容组不与直接组重叠（double counting 会让数字虚高）", () => {
    const cov = keyCoverage(APPS2, "TokensHubs");
    const ids = new Set(cov.direct.map((a) => a.id));
    for (const a of cov.compatible) expect(ids.has(a.id)).toBe(false);
  });

  it("官方直连 key 不算兼容覆盖（换地址也不能乱用）", () => {
    for (const id of ["openai", "anthropic", "google"]) {
      expect(keyCoverage(APPS2, id).compatible).toEqual([]);
    }
  });

  it("聚合商名单与协议事实一致：TokensHubs + openrouter", () => {
    expect([...AGGREGATOR_PROVIDERS]).toEqual(["TokensHubs", "openrouter"]);
  });

  it("openrouter 也按同一规则算兼容覆盖（同样 OpenAI 兼容）", () => {
    const cov = keyCoverage(
      [
        { id: "x", name: "X", keyProviders: ["openrouter"] },
        { id: "y", name: "Y", keyProviders: ["openai"] },
      ],
      "openrouter",
    );
    expect(cov.direct.map((a) => a.id)).toEqual(["x"]);
    expect(cov.compatible.map((a) => a.id)).toEqual(["y"]);
  });

  it("空目录/无视 keyProviders 字段都不炸", () => {
    expect(keyCoverage([], "TokensHubs")).toEqual({ direct: [], compatible: [] });
    expect(keyCoverage([{ id: "z", name: "Z" }], "TokensHubs").direct).toEqual([]);
  });
});
