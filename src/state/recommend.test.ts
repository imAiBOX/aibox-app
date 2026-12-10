/**
 * 推荐排序测试（纯函数）。
 */
import { describe, expect, it } from "vitest";
import { recommendApps, type CatalogApp } from "./recommend";

const CATALOG: CatalogApp[] = [
  { id: "a", name: "A", category: "chat", difficulty: 1, popularity: 3, status: "stable", platforms: ["windows", "macos"] },
  { id: "b", name: "B", category: "chat", difficulty: 2, popularity: 5, status: "stable", platforms: ["windows", "macos"] },
  { id: "c", name: "C", category: "coding", difficulty: 3, popularity: 5, status: "stable", platforms: ["windows"] },
  { id: "d", name: "D", category: "coding", difficulty: 1, popularity: 1, status: "stable", platforms: ["windows", "macos"] },
  { id: "e", name: "E", category: "media", difficulty: 2, popularity: 4, status: "beta", platforms: ["windows", "macos"] },
];

describe("recommendApps", () => {
  it("已装的推荐同分类优先", () => {
    const r = recommendApps(CATALOG, { installedIds: ["x-chat"], limit: 2 });
    // 已装 a（chat）→ 同分类的 b 应该排前面
    expect(r[0].id).toBe("b");
  });

  it("已装的不再推荐", () => {
    const r = recommendApps(CATALOG, { installedIds: ["a"], limit: 5 });
    expect(r.map((x) => x.id)).not.toContain("a");
  });

  it("没装任何东西 → 纯按热度+难度（第一次打开给最值得装的）", () => {
    const r = recommendApps(CATALOG, { installedIds: [], limit: 3 });
    expect(r[0].id).toBe("b"); // 热度 5、难度 2
  });

  it("非 stable 的不推（还没就绪的别骚扰）", () => {
    const r = recommendApps(CATALOG, { installedIds: [], limit: 5 });
    expect(r.map((x) => x.id)).not.toContain("e");
  });

  it("平台不符的不推", () => {
    const r = recommendApps(CATALOG, { installedIds: [], limit: 5, platform: "macos" });
    expect(r.map((x) => x.id)).not.toContain("c");
  });

  it("全装完 → 空（不硬凑）", () => {
    const r = recommendApps(CATALOG, { installedIds: ["a", "b", "c", "d", "e"], limit: 3 });
    expect(r).toEqual([]);
  });

  it("limit 生效", () => {
    expect(recommendApps(CATALOG, { installedIds: [], limit: 2 })).toHaveLength(2);
  });
});

describe("共用 key 的推荐权重更高", () => {
  const apps: CatalogApp[] = [
    { id: "inst", name: "Inst", category: "chat", difficulty: 1, popularity: 5, status: "stable" },
    { id: "sameKey", name: "SameKey", category: "coding", difficulty: 3, popularity: 1, status: "stable", keyProviders: ["openrouter"] },
    { id: "sameCat", name: "SameCat", category: "chat", difficulty: 2, popularity: 2, status: "stable" },
  ];
  it("共用 key 的排到同分类之前", () => {
    const r = recommendApps(apps, {
      installedIds: ["inst"],
      limit: 2,
      installedKeyProviders: ["openrouter"],
    });
    expect(r[0].id).toBe("sameKey");
  });
});

/**
 * 运营干预（registry `recommend.pin` / `recommend.hide`）。
 *
 * 边界很重要：置顶**不许**把不相关/装不了的应用塞给新手，隐藏也**不是**下架。
 */
describe("运营置顶与隐藏", () => {
  const apps: CatalogApp[] = [
    { id: "hot", name: "Hot", category: "media", difficulty: 1, popularity: 5, status: "stable", platforms: ["windows", "macos"] },
    { id: "cold", name: "Cold", category: "media", difficulty: 3, popularity: 1, status: "stable", platforms: ["windows", "macos"] },
    { id: "maconly", name: "MacOnly", category: "media", difficulty: 1, popularity: 1, status: "stable", platforms: ["macos"] },
    { id: "hidden", name: "Hidden", category: "media", difficulty: 1, popularity: 5, status: "stable", platforms: ["windows", "macos"] },
  ];

  it("pin 按配置顺序排最前", () => {
    const r = recommendApps(apps, { installedIds: [], limit: 4, pin: ["cold", "hot"] });
    expect(r.map((a) => a.id)).toEqual(["cold", "hot", "hidden", "maconly"]);
  });

  it("pin 里有已装应用 → 跳过，不占位", () => {
    const r = recommendApps(apps, { installedIds: ["cold"], limit: 2, pin: ["cold", "hot"] });
    expect(r.map((a) => a.id)).toEqual(["hot", "hidden"]);
  });

  it("pin 里有平台不符的应用 → 跳过（不给装不上的应用置顶）", () => {
    const r = recommendApps(apps, { installedIds: [], limit: 2, platform: "windows", pin: ["maconly", "cold"] });
    expect(r.map((a) => a.id)).toEqual(["cold", "hidden"]);
  });

  it("hide 永久排除，且 hide 优先于 pin（同一 id 两边都写 → 以隐藏为准）", () => {
    const r = recommendApps(apps, { installedIds: [], limit: 4, pin: ["hidden", "hot"], hide: ["hidden"] });
    expect(r.map((a) => a.id)).toEqual(["hot", "maconly", "cold"]);
  });

  it("pin 里的未知 id 直接忽略（后台删过应用也不会崩）", () => {
    const r = recommendApps(apps, { installedIds: [], limit: 2, pin: ["ghost", "cold"] });
    expect(r.map((a) => a.id)).toEqual(["cold", "hidden"]);
  });

  it("没有任何干预时行为不变（回归）", () => {
    // 同分同难度 → 名称稳定排序（Hidden 在 Hot 前）
    expect(recommendApps(apps, { installedIds: [], limit: 1 }).map((a) => a.id)).toEqual(["hidden"]);
    expect(recommendApps(apps, { installedIds: [], limit: 2, pin: [], hide: [] }).map((a) => a.id)).toEqual(["hidden", "hot"]);
  });
});
