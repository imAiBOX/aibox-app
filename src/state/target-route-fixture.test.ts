import { describe, expect, it } from "vitest";
import routeFixture from "./plan-route-fixture.json";
import { buildPlan } from "./plan";
import type { AppManifest, ScanReport } from "../net/client";

// JSON inference widens registry enum strings; the fixture contains the route/package projection used here.
const fixture = routeFixture as unknown as { apps: AppManifest[] };
const scan = (platform: string, arch: string) => ({
  os: { platform, arch }, node: { installed: false }, git: { installed: false }, wsl: { installed: false }, installedApps: [],
}) as unknown as ScanReport;

describe("verified target route fixture", () => {
  it("fixture routes select the correct machine-specific target without external registry", () => {
    const failures: string[] = [];
    for (const manifest of fixture.apps) {
      for (const [region, routes] of Object.entries(manifest.routes ?? {})) for (const route of routes) {
        const plan = manifest.routePlans?.[route];
        if (!plan) { failures.push(`${manifest.id}/${region}/${route}: route plan missing`); continue; }
        for (const [platform, arch] of [["windows", "x64"], ["windows", "arm64"], ["macos", "x64"], ["macos", "arm64"]]) {
          // 平台键路线优先：该平台声明了不同路线时，本 region 的路线在该平台不会被选中
          const platformKey = platform === "darwin" ? "macos" : platform;
          const platformRoute = manifest.routes?.[platformKey]?.[0];
          if (platformRoute && platformRoute !== route) continue;
          // 与 buildPlan 同构的 -x64 → -arm64 步骤/目标替换（arm64 机器 + 存在变体时）
          const resolve = (id: string) =>
            arch === "arm64" && id.endsWith("-x64") && manifest.packages.some((p) => p.id === `${id.slice(0, -4)}-arm64`)
              ? `${id.slice(0, -4)}-arm64`
              : id;
          const built = buildPlan(manifest, { platform, arch, region: region as "global" | "cn", scan: scan(platform, arch) });
          const chosen = plan.steps.map((id) => manifest.packages.find((p) => p.id === resolve(id))).filter((p) => p && (p.platforms.length === 0 || p.platforms.includes(platform)) && (!p.arch || p.arch === "any" || p.arch === arch));
          const target = plan.target ? resolve(plan.target) : chosen[chosen.length - 1]?.id;
          const targetTasks = built.tasks.filter((t) => t.role === "target");
          if (built.route !== route) failures.push(`${manifest.id}/${region}/${route}/${platform}-${arch}: selected route ${built.route}`);
          if (chosen.length && (targetTasks.length !== 1 || targetTasks[0].id !== target)) failures.push(`${manifest.id}/${region}/${route}/${platform}-${arch}: expected target ${target}, got ${targetTasks.map((t) => t.id).join(",")}`);
        }
      }
    }
    expect(failures).toEqual([]);
  });
});
