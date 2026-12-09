/**
 * PLAN 构建测试：路线选择、arch 变体、ScanReport 差集（reuse）、
 * kind 映射（registry 5 种 → Rust ExecKind 3 种）、destName/spec 展开。
 */
import { describe, expect, it } from "vitest";
import {
  buildPlan,
  cacheFileName,
  destNameOf,
  KIND_MAP,
  matchesMachine,
  nodePrereqWarning,
  pythonPrereqWarning,
  versionSatisfies,
  specOf,
  resolveDataPaths,
  resolveUpgradePreservesData,
  resolveResidualPaths,
  resolveUninstallSteps,
  vscodePrereqWarning,
} from "./plan";
import type { AppManifest, RegistryPackage, ScanReport } from "../net/client";

const SHA = "a".repeat(64);

function pkg(over: Partial<RegistryPackage> = {}): RegistryPackage {
  return {
    id: "node-win-x64",
    name: "Node.js",
    version: "v26.13.0",
    platforms: ["windows"],
    arch: "x64",
    sha256: SHA,
    sizeBytes: 36_000_000,
    channels: [{ type: "direct", url: "https://nodejs.org/dist/node-v26.msi" }],
    install: { type: "msi-silent", args: ["/qn"], probe: { cmd: "node --version", expect: "^v26" } },
    ...over,
  };
}

function manifest(packages: RegistryPackage[], extra: Partial<AppManifest> = {}): AppManifest {
  return {
    id: "openclaw",
    name: "OpenClaw",
    packages,
    routes: { global: ["nsis-hub"], cn: ["npm-prefix"] },
    routePlans: {
      "nsis-hub": { steps: ["hub", "openclaw-cli"] },
      "npm-prefix": { steps: ["node-win-x64", "openclaw-cli"] },
    },
    ...extra,
  };
}

const cli = pkg({
  id: "openclaw-cli",
  name: "OpenClaw CLI",
  platforms: ["windows", "macos"],
  arch: "any",
  install: { type: "npm-prefix", args: ["install", "-g", "openclaw@1"], probe: { cmd: "oc -v", expect: "1" } },
});
const hub = pkg({
  id: "hub",
  name: "Hub",
  install: { type: "nsis-silent", args: ["/S"], probe: { cmd: "hub -v", expect: "1" } },
  channels: [{ type: "proxy", url: "https://ghfast.top/https://github.com/x/Hub-Setup.exe" }],
});

describe("destNameOf", () => {
  it("取 URL 末段并去 query/hash", () => {
    expect(destNameOf("https://a.b/c/d.msi?x=1#f")).toBe("d.msi");
    expect(destNameOf("https://ghfast.top/https://github.com/x/Hub.exe")).toBe("Hub.exe");
    expect(destNameOf("https://a.b/")).toBe("download.bin");
  });
});

describe("cacheFileName（内容寻址；与 Rust content_name 同构）", () => {
  it("sha + 扩展名；无扩展名/前导点不拼", () => {
    const sha = "a".repeat(64);
    expect(cacheFileName("Hub-Setup.exe", sha)).toBe(`${sha}.exe`);
    // trim + 小写（registry sha 可能大写/带空白）
    expect(cacheFileName("node-v26.msi", ` ${sha.toUpperCase()} `)).toBe(`${sha}.msi`);
    expect(cacheFileName("noext", sha)).toBe(sha);
    expect(cacheFileName(".hidden", sha)).toBe(sha);
    expect(cacheFileName("tail.", sha)).toBe(sha);
  });
});

describe("matchesMachine", () => {
  it("platform 不匹配 → false；arch any/缺省 → true", () => {
    expect(matchesMachine(pkg({ platforms: ["macos"] }), "windows", "x64")).toBe(false);
    expect(matchesMachine(pkg({ arch: undefined }), "windows", "arm64")).toBe(true);
    expect(matchesMachine(pkg({ arch: "arm64" }), "windows", "x64")).toBe(false);
  });
});

describe("KIND_MAP（registry → Rust ExecKind 白名单）", () => {
  it("5 种 install.type 全部可映射", () => {
    expect(KIND_MAP["nsis-silent"]).toBe("nsis-silent");
    expect(KIND_MAP["npm-prefix"]).toBe("npm-prefix");
    expect(KIND_MAP["msi-silent"]).toBe("script");
    expect(KIND_MAP["pkg"]).toBe("script");
    expect(KIND_MAP["script"]).toBe("script");
  });
});

describe("specOf", () => {
  it("msi-silent → script + msiexec /i <dest>（零提权静默）", () => {
    const r = specOf(pkg(), "/home/u")!;
    expect(r.spec.exec.kind).toBe("script");
    expect(r.spec.exec.exe).toBe("msiexec");
    expect(r.spec.exec.args[0]).toBe("/i");
    expect(r.spec.exec.args[1]).toBe(`/home/u/.aibox/cache/downloads/${SHA}.msi`);
    expect(r.spec.download.destName).toBe("node-v26.msi");
    expect(r.spec.download.sha256).toBe(SHA);
    expect(r.spec.probe?.cmd).toBe("node --version");
  });

  it("nsis-silent → exe=安装包绝对路径；npm-prefix → cmd /c npm（Win 可 CreateProcess）", () => {
    const nsis = specOf(hub, "C:/Users/u")!;
    expect(nsis.spec.exec.kind).toBe("nsis-silent");
    expect(nsis.spec.exec.exe).toBe(`C:/Users/u/.aibox/cache/downloads/${SHA}.exe`);

    const npm = specOf(cli, "~")!;
    expect(npm.spec.exec.kind).toBe("npm-prefix");
    expect(npm.spec.exec.exe).toBe("cmd");
    expect(npm.spec.exec.args).toEqual(["/c", "npm", "install", "-g", "openclaw@1"]);
  });

  it("npm-prefix 非 Windows → sh -lc（无 cmd；登录 shell 拿 PATH，前缀仍由 Rust 注入）", () => {
    const npm = specOf(cli, "~", "macos")!;
    expect(npm.spec.exec.kind).toBe("npm-prefix");
    expect(npm.spec.exec.exe).toBe("sh");
    expect(npm.spec.exec.args).toEqual(["-lc", "npm install -g openclaw@1"]);
    // linux 同非 Windows 分支
    expect(specOf(cli, "~", "linux")!.spec.exec.exe).toBe("sh");
  });

  it("缺 sha256/channels/install → null（不入队）", () => {
    expect(specOf(pkg({ sha256: undefined }), "~")).toBeNull();
    expect(specOf(pkg({ channels: [] }), "~")).toBeNull();
    expect(specOf(pkg({ install: undefined }), "~")).toBeNull();
    expect(specOf(pkg({ install: { type: "dmg" } }), "~")).toBeNull();
  });

  it("包级 configTarget / dataPaths 透传到 spec（按平台覆盖的 CONFIG 目标）", () => {
    const withTarget = specOf(
      pkg({ configTarget: "~/Library/Application Support/MoneyPrinterTurbo/config.toml", dataPaths: ["~/Library/Application Support/MoneyPrinterTurbo"] }),
      "~",
      "macos",
    )!;
    expect(withTarget.spec.configTarget).toBe("~/Library/Application Support/MoneyPrinterTurbo/config.toml");
    expect(withTarget.spec.dataPaths).toEqual(["~/Library/Application Support/MoneyPrinterTurbo"]);
    // 未声明 → 字段缺席（CONFIG 阶段回落到 app 级 provider.configTarget）
    const plain = specOf(pkg(), "~")!;
    expect(plain.spec.configTarget).toBeUndefined();
    expect(plain.spec.dataPaths).toBeUndefined();
    expect("configTarget" in plain.spec).toBe(false);
  });
});

describe("buildPlan", () => {
  const win = (over: Partial<ScanReport> = {}): ScanReport => ({
    os: { platform: "windows", version: "11", arch: "x64" },
    diskFreeGb: 100,
    memTotalGb: 16,
    node: { installed: false },
    git: { installed: false },
    python: { installed: true, version: "3.11.9" },
    vscode: { installed: true, version: "1.101.2" },
    wsl: { installed: false },
    installedApps: [],
    port18789: { occupied: false },
    checks: [],
    ...over,
  });

  it("global 路线 nsis-hub 步骤序 → 任务序 + DAG 链 + 主应用为 CLI", () => {
    const p = buildPlan(manifest([hub, cli]), {
      platform: "windows",
      arch: "x64",
      region: "global",
      home: "/h",
    });
    expect(p.route).toBe("nsis-hub");
    expect(p.tasks.map((t) => t.id)).toEqual(["hub", "openclaw-cli"]);
    expect(p.tasks[1].role).toBe("target");
    expect(p.tasks[0].role).toBe("required");
    expect(p.nodes[0].children).toEqual(["openclaw-cli"]);
    expect(p.nodes[1].kind).toBe("target");
    expect(p.channel).toBe("ghfast.top"); // 首任务首通道 host
    expect(p.diskMb).toBeGreaterThan(0);
    expect(p.estMinutes).toBeGreaterThanOrEqual(2);
  });

  it("cn 路线 npm-prefix；arm64 机器自动换 -arm64 步骤", () => {
    const armNode = pkg({ id: "node-win-arm64", arch: "arm64" });
    const p = buildPlan(manifest([pkg(), armNode, cli]), {
      platform: "windows",
      arch: "arm64",
      region: "cn",
      home: "/h",
    });
    expect(p.route).toBe("npm-prefix");
    // node-win-x64 步骤在 arm64 上解析为 arm64 包
    expect(p.tasks.map((t) => t.id)).toEqual(["node-win-arm64", "openclaw-cli"]);
  });

  /** 带 macos 平台路线的 manifest（mac-app 单步 + target，与 registry openclaw 同构） */
  const macManifest = () =>
    manifest(
      [
        pkg(), // node-win-x64（npm-prefix 步骤）
        hub,
        cli,
        pkg({
          id: "openclaw-mac-x64",
          platforms: ["macos"],
          arch: "x64",
          install: { type: "script", args: ["bash", "-lc", "echo install"], probe: { cmd: "defaults read x", expect: "\\d+\\.\\d+\\.\\d+" } },
        }),
        pkg({
          id: "openclaw-mac-arm64",
          platforms: ["macos"],
          arch: "arm64",
          install: { type: "script", args: ["bash", "-lc", "echo install"], probe: { cmd: "defaults read x", expect: "\\d+\\.\\d+\\.\\d+" } },
        }),
      ],
      {
        routes: { global: ["nsis-hub"], cn: ["npm-prefix"], macos: ["mac-app"] },
        routePlans: {
          "nsis-hub": { steps: ["hub", "openclaw-cli"] },
          "npm-prefix": { steps: ["node-win-x64", "openclaw-cli"] },
          "mac-app": { steps: ["openclaw-mac-x64"], target: "openclaw-mac-x64" },
        },
      },
    );

  it("macos 平台键优先：routes.macos → mac-app，arm64 自动换包，target=mac 包，exe=bash script", () => {
    const p = buildPlan(macManifest(), { platform: "macos", arch: "arm64", region: "cn", home: "/h" });
    expect(p.route).toBe("mac-app");
    expect(p.tasks.map((t) => t.id)).toEqual(["openclaw-mac-arm64"]);
    expect(p.tasks[0].role).toBe("target");
    expect(p.tasks[0].spec?.exec.exe).toBe("bash");
    expect(p.tasks[0].spec?.exec.kind).toBe("script");
    // x64 机器取 x64 包（区域键不干扰平台键）
    const px = buildPlan(macManifest(), { platform: "macos", arch: "x64", region: "global", home: "/h" });
    expect(px.route).toBe("mac-app");
    expect(px.tasks.map((t) => t.id)).toEqual(["openclaw-mac-x64"]);
    expect(px.tasks[0].role).toBe("target");
  });

  it("darwin 别名（platform=darwin）同样选中 macos 平台路线", () => {
    const p = buildPlan(macManifest(), { platform: "darwin", arch: "arm64", region: "global", home: "/h" });
    expect(p.route).toBe("mac-app");
    expect(p.tasks.map((t) => t.id)).toEqual(["openclaw-mac-arm64"]);
  });

  it("windows 不受 macos 平台键影响：仍按区域选 nsis-hub / npm-prefix", () => {
    const g = buildPlan(macManifest(), { platform: "windows", arch: "x64", region: "global", home: "/h" });
    expect(g.route).toBe("nsis-hub");
    expect(g.tasks.map((t) => t.id)).toEqual(["hub", "openclaw-cli"]);
    const c = buildPlan(macManifest(), { platform: "windows", arch: "x64", region: "cn", home: "/h" });
    expect(c.route).toBe("npm-prefix");
    expect(c.tasks.map((t) => t.id)).toEqual(["node-win-x64", "openclaw-cli"]);
  });

  it("ScanReport 差集：node 已满足 → reuse 入 DAG 不入任务队列", () => {
    const p = buildPlan(manifest([pkg(), cli]), {
      platform: "windows",
      arch: "x64",
      region: "cn",
      home: "/h",
      scan: win({ node: { installed: true, version: "v26.13.0", ok: true } }),
    });
    expect(p.nodes.find((n) => n.id === "node-win-x64")?.kind).toBe("reuse");
    expect(p.tasks.map((t) => t.id)).toEqual(["openclaw-cli"]);
  });

  it("路线步骤全被平台过滤 → 回落全部匹配包", () => {
    const macOnly = pkg({ id: "mac-only", platforms: ["macos"] });
    const p = buildPlan(manifest([macOnly, cli], { routes: { global: ["r"] }, routePlans: { r: { steps: ["mac-only"] } } }), {
      platform: "windows",
      arch: "x64",
      region: "global",
      home: "/h",
    });
    // 步骤 mac-only 不匹配 windows → 回落：windows 可用包 = cli
    expect(p.tasks.map((t) => t.id)).toEqual(["openclaw-cli"]);
  });

  it("mock 同构 manifest（mock-full 4 步）→ 4 任务 + spec 齐全", () => {
    const pkgs = [pkg(), pkg({ id: "git", install: { type: "nsis-silent", args: ["/S"] } }), cli, hub];
    const p = buildPlan(
      manifest(pkgs, { routes: { global: ["mock-full"], cn: ["mock-full"] }, routePlans: { "mock-full": { steps: ["node-win-x64", "git", "openclaw-cli", "hub"], optionalSteps: ["git"] } } }),
      { platform: "windows", arch: "x64", region: "cn", home: "/h" },
    );
    expect(p.tasks.map((t) => t.role)).toEqual(["required", "optional", "target", "required"]);
    expect(p.tasks.every((t) => t.spec?.download && t.spec.exec)).toBe(true);
  });
});

describe("plan 携带诊断与任务扩展字段", () => {
  it("netRegion 传入 → plan.netRegion 原样带出（last-plan.json 可见）", () => {
    const p = buildPlan(manifest([cli]), {
      platform: "windows",
      arch: "x64",
      region: "cn",
      home: "/h",
      netRegion: { source: "auto", effective: "cn" },
    });
    expect(p.netRegion).toEqual({ source: "auto", effective: "cn" });
  });

  it("未传 netRegion → 字段不出现（不写 undefined 键）", () => {
    const p = buildPlan(manifest([cli]), {
      platform: "windows",
      arch: "x64",
      home: "/h",
    });
    expect("netRegion" in p).toBe(false);
  });

  it("任务 spec 注入 appId（日志子目录）与 sizeBytes（截断检测）", () => {
    const nosize = pkg({
      id: "nosize",
      name: "NoSize",
      sizeBytes: undefined,
      install: { type: "nsis-silent", args: ["/S"] },
    });
    const p = buildPlan(
      manifest([hub, cli, nosize], {
        routes: { global: ["all"], cn: ["all"] },
        routePlans: { all: { steps: ["hub", "openclaw-cli", "nosize"] } },
      }),
      {
        platform: "windows",
        arch: "x64",
        region: "global",
        home: "/h",
        netRegion: { source: "auto", effective: "global" },
      },
    );
    const hubTask = p.tasks.find((t) => t.id === "hub");
    expect(hubTask?.spec?.download.appId).toBe("openclaw");
    expect(hubTask?.spec?.download.sizeBytes).toBe(36_000_000); // 包级 sizeBytes
    expect(hubTask?.spec?.exec.appId).toBe("openclaw");
    // 包级无 sizeBytes → 不注入（截断检测退回保守中止）
    const nosizeTask = p.tasks.find((t) => t.id === "nosize");
    expect(nosizeTask?.spec?.download.appId).toBe("openclaw");
    expect("sizeBytes" in (nosizeTask?.spec?.download ?? {})).toBe(false);
  });
});

describe("python 前提（registry requires.python）", () => {
  const scanWith = (over: Partial<ScanReport["python"]> = {}): ScanReport => ({
    os: { platform: "windows", version: "11", arch: "x64" },
    diskFreeGb: 100,
    memTotalGb: 16,
    node: { installed: false },
    git: { installed: false },
    python: { installed: true, version: "3.9.6", ...over },
    vscode: { installed: true, version: "1.101.2" },
    wsl: { installed: false },
    installedApps: [],
    port18789: { occupied: false },
    checks: [],
  });

  it("versionSatisfies：>= / 逗号多条件 / 未知版本 / 缺段补 0", () => {
    expect(versionSatisfies("3.11.2", ">=3.11")).toBe(true);
    expect(versionSatisfies("3.9.6", ">=3.11")).toBe(false);
    expect(versionSatisfies("3.12.1", ">=3.10,<3.13")).toBe(true);
    expect(versionSatisfies("3.13.0", ">=3.10,<3.13")).toBe(false);
    expect(versionSatisfies("3.9.6", ">=3.10,<3.13")).toBe(false);
    expect(versionSatisfies(undefined, ">=3.10"), "读不出版本 → 不算满足").toBe(false);
    expect(versionSatisfies("3.11", ">=3.11"), "缺段补 0").toBe(true);
    expect(versionSatisfies("3.11.9", "not-a-requirement"), "脏要求不拦用户").toBe(true);
    // 单段要求（node 的 `>=18` 形态）：以前被 versionTuple 的「至少两段」拦掉 → 恒 true（不告警）
    expect(versionSatisfies("16.20.2", ">=18"), "单段要求必须能判").toBe(false);
    expect(versionSatisfies("20.1.0", ">=18")).toBe(true);
    expect(versionSatisfies("v26.1.0", ">=18,<25"), "v 前缀 + 单段上下界").toBe(false);
  });

  it("pythonPrereqWarning：无要求 / 没扫描 / 已满足 → null", () => {
    expect(pythonPrereqWarning(undefined, scanWith())).toBeNull();
    expect(pythonPrereqWarning(">=3.11", null)).toBeNull();
    expect(pythonPrereqWarning(">=3.9", scanWith({ version: "3.11.9" }))).toBeNull();
  });

  it("pythonPrereqWarning：不满足 → 带 detected；未装 → 不带 detected", () => {
    expect(pythonPrereqWarning(">=3.11", scanWith({ version: "3.9.6" }))).toEqual({
      required: ">=3.11",
      detected: "3.9.6",
    });
    expect(
      pythonPrereqWarning(">=3.11", scanWith({ installed: false, version: undefined })),
    ).toEqual({ required: ">=3.11" });
  });

  // ── 候选列表（多版本机器：卡片必须反映「安装实际会用的」版本）──

  /** 本机实锤形态：conda 3.14.10 全局最高、~/bin 3.11.18 满足 aider 约束、系统 3.9.6 */
  const multiVersionScan = (over: Partial<ScanReport["python"]> = {}): ScanReport => ({
    ...scanWith({ version: "3.14.10", ...over }),
    pythonCandidates: [
      { path: "/Users/u/.miniconda3/bin/python3", version: "3.14.10" },
      { path: "/Users/u/bin/python3", version: "3.11.18" },
      { path: "/usr/bin/python3", version: "3.9.6" },
    ],
  });

  it("候选里有满足约束的 → 不出卡（即使全局最高不满足——exec 会用满足者）", () => {
    // 本机全局最高 3.14.10 不满足 >=3.10,<3.13，但 3.11.18 满足 → 不该报「安装可能失败」
    expect(pythonPrereqWarning(">=3.10,<3.13", multiVersionScan())).toBeNull();
    // 同口径进 task 前提供失败兜底：detected = 安装实际会用的 3.11.18
    const p = buildPlan(pyManifest(">=3.10,<3.13"), {
      platform: "macos",
      arch: "arm64",
      home: "/h",
      scan: multiVersionScan(),
    });
    expect(p.pythonPrereq).toBeUndefined();
    expect(p.tasks[0].pythonPrereq).toEqual({
      required: ">=3.10,<3.13",
      detected: "3.11.18",
    });
    // exec/probe wire 带 requires 原文（Rust 按约束挑目录注入）
    expect(p.tasks[0].spec?.exec.requiresPython).toBe(">=3.10,<3.13");
    expect(p.tasks[0].spec?.probe?.requiresPython).toBe(">=3.10,<3.13");
  });

  it("候选里无满足约束的 → 出卡，detected = exec 回退会用的最高候选", () => {
    const scan: ScanReport = {
      ...scanWith({ version: "3.14.10" }),
      pythonCandidates: [
        { path: "/opt/conda/bin/python3", version: "3.14.10" },
        { path: "/usr/bin/python3", version: "3.9.6" },
      ],
    };
    // 没有任何候选满足 >=4 → exec 回退最高 3.14.10 → 卡片诚实报它
    expect(pythonPrereqWarning(">=4", scan)).toEqual({
      required: ">=4",
      detected: "3.14.10",
    });
  });

  it("候选列表缺省（旧 wire/mock）→ 回退 scan.python.version（现状语义）", () => {
    expect(pythonPrereqWarning(">=3.11", scanWith({ version: "3.9.6" }))).toEqual({
      required: ">=3.11",
      detected: "3.9.6",
    });
  });

  /** 单包 manifest（声明 requires.python；路线单步 → target） */
  const pyManifest = (requires?: string) =>
    manifest(
      [
        pkg({
          id: "py-app",
          name: "PyApp",
          platforms: ["windows", "macos"],
          arch: "any",
          install: { type: "script", args: ["sh", "-c", "echo hi"], probe: { cmd: "x --version", expect: "1" } },
          ...(requires ? { requires: { python: requires } } : {}),
        }),
      ],
      { routes: { global: ["one"], cn: ["one"] }, routePlans: { one: { steps: ["py-app"] } } },
    );

  it("buildPlan：声明且本机不满足 → plan.pythonPrereq（计划页出一次）", () => {
    const p = buildPlan(pyManifest(">=3.11"), {
      platform: "windows",
      arch: "x64",
      home: "/h",
      scan: scanWith({ version: "3.9.6" }),
    });
    expect(p.pythonPrereq).toEqual({ required: ">=3.11", detected: "3.9.6" });
    // 失败兜底上下文注入 target 任务（提示本身只在计划页，不逐 task 重复展示）
    expect(p.tasks[0].pythonPrereq).toEqual({ required: ">=3.11", detected: "3.9.6" });
  });

  it("buildPlan：已满足 → 不出提示（task 仍带前提供失败兜底）", () => {
    const p = buildPlan(pyManifest(">=3.11"), {
      platform: "windows",
      arch: "x64",
      home: "/h",
      scan: scanWith({ version: "3.12.0" }),
    });
    expect(p.pythonPrereq).toBeUndefined();
    expect(p.tasks[0].pythonPrereq).toEqual({ required: ">=3.11", detected: "3.12.0" });
  });

  it("buildPlan：无 requires → 不提示；没 scan → 不提示（不臆造）", () => {
    const p = buildPlan(pyManifest(undefined), {
      platform: "windows",
      arch: "x64",
      home: "/h",
      scan: scanWith(),
    });
    expect(p.pythonPrereq).toBeUndefined();
    const p2 = buildPlan(pyManifest(">=3.11"), { platform: "windows", arch: "x64", home: "/h" });
    expect(p2.pythonPrereq).toBeUndefined();
  });
});

describe("vscode 前提（registry requires.vscode）", () => {
  const scanWith = (over: Partial<ScanReport["vscode"]> = {}): ScanReport => ({
    os: { platform: "macos", version: "15", arch: "arm64" },
    diskFreeGb: 100,
    memTotalGb: 16,
    node: { installed: false },
    git: { installed: false },
    python: { installed: false },
    vscode: { installed: true, version: "1.101.2", ...over },
    wsl: { installed: false },
    installedApps: [],
    port18789: { occupied: false },
    checks: [],
  });

  it("vscodePrereqWarning：无要求 / 没扫描 / 已满足 → null", () => {
    expect(vscodePrereqWarning(undefined, scanWith())).toBeNull();
    expect(vscodePrereqWarning(">=1.70", null)).toBeNull();
    expect(vscodePrereqWarning(">=1.70", scanWith({ version: "1.101.2" }))).toBeNull();
  });

  it("vscodePrereqWarning：旧版 → 带 detected；没装 → 不带 detected", () => {
    expect(vscodePrereqWarning(">=1.101.0", scanWith({ version: "1.70.0" }))).toEqual({
      required: ">=1.101.0",
      detected: "1.70.0",
    });
    expect(
      vscodePrereqWarning(">=1.101.0", scanWith({ installed: false, version: undefined })),
    ).toEqual({ required: ">=1.101.0" });
  });

  /** 单包 manifest（声明 requires.vscode；路线单步 → target） */
  const vsManifest = (requires?: string) =>
    manifest(
      [
        pkg({
          id: "ext-app",
          name: "ExtApp",
          platforms: ["windows", "macos"],
          arch: "any",
          install: { type: "script", args: ["sh", "-c", "echo hi"], probe: { cmd: "x --version", expect: "1" } },
          ...(requires ? { requires: { vscode: requires } } : {}),
        }),
      ],
      { routes: { global: ["one"], cn: ["one"] }, routePlans: { one: { steps: ["ext-app"] } } },
    );

  it("buildPlan：声明且本机不满足 → plan.vscodePrereq（计划页出一次）", () => {
    const p = buildPlan(vsManifest(">=1.101.0"), {
      platform: "macos",
      arch: "arm64",
      home: "/h",
      scan: scanWith({ version: "1.70.0" }),
    });
    expect(p.vscodePrereq).toEqual({ required: ">=1.101.0", detected: "1.70.0" });
    // 失败兜底上下文注入 target 任务（提示本身只在计划页，不逐 task 重复展示）
    expect(p.tasks[0].vscodePrereq).toEqual({ required: ">=1.101.0", detected: "1.70.0" });
    expect(p.pythonPrereq).toBeUndefined();
  });

  it("buildPlan：已满足 → 不出提示（task 仍带前提供失败兜底）", () => {
    const p = buildPlan(vsManifest(">=1.70.0"), {
      platform: "macos",
      arch: "arm64",
      home: "/h",
      scan: scanWith({ version: "1.101.2" }),
    });
    expect(p.vscodePrereq).toBeUndefined();
    expect(p.tasks[0].vscodePrereq).toEqual({ required: ">=1.70.0", detected: "1.101.2" });
  });

  it("buildPlan：无 requires → 不提示；没 scan → 不提示（不臆造）", () => {
    const p = buildPlan(vsManifest(undefined), {
      platform: "macos",
      arch: "arm64",
      home: "/h",
      scan: scanWith(),
    });
    expect(p.vscodePrereq).toBeUndefined();
    const p2 = buildPlan(vsManifest(">=1.70.0"), { platform: "macos", arch: "arm64", home: "/h" });
    expect(p2.vscodePrereq).toBeUndefined();
  });
});

describe("node 前提（registry requires.node）", () => {
  const scanWith = (over: Partial<ScanReport["node"]> = {}): ScanReport => ({
    os: { platform: "macos", version: "26", arch: "arm64" },
    diskFreeGb: 100,
    memTotalGb: 16,
    node: { installed: true, version: "v22.19.0", ok: true, ...over },
    git: { installed: false },
    python: { installed: false },
    vscode: { installed: false },
    wsl: { installed: false },
    installedApps: [],
    port18789: { occupied: false },
    checks: [],
  });

  it("versionSatisfies 认 node 的 v 前缀（scan.node.version 形如 v22.19.0）", () => {
    expect(versionSatisfies("v22.19.0", ">=18,<25")).toBe(true);
    expect(versionSatisfies("v16.20.2", ">=18,<25"), "低于下界").toBe(false);
    expect(versionSatisfies("v26.1.0", ">=18,<25"), "高于上界").toBe(false);
    expect(versionSatisfies("v18.0.0", ">=18")).toBe(true);
  });

  it("nodePrereqWarning：无要求 / 没扫描 / 已满足 → null", () => {
    expect(nodePrereqWarning(undefined, scanWith())).toBeNull();
    expect(nodePrereqWarning(">=18", null)).toBeNull();
    expect(nodePrereqWarning(">=18,<25", scanWith({ version: "v22.19.0" }))).toBeNull();
  });

  it("nodePrereqWarning：不满足 → 带 detected；未装 → 不带 detected", () => {
    expect(nodePrereqWarning(">=18,<25", scanWith({ version: "v16.20.2" }))).toEqual({
      required: ">=18,<25",
      detected: "v16.20.2",
    });
    expect(
      nodePrereqWarning(">=18,<25", scanWith({ installed: false, version: undefined, ok: false })),
    ).toEqual({ required: ">=18,<25" });
  });

  /** 单包 manifest（声明 requires.node；路线单步 → target） */
  const nodeManifest = (requires?: string) =>
    manifest(
      [
        pkg({
          id: "st-app",
          name: "StApp",
          platforms: ["macos"],
          arch: "any",
          install: { type: "script", args: ["sh", "-c", "echo hi"], probe: { cmd: "x --version", expect: "1" } },
          ...(requires ? { requires: { node: requires } } : {}),
        }),
      ],
      { routes: { global: ["one"], cn: ["one"] }, routePlans: { one: { steps: ["st-app"] } } },
    );

  it("buildPlan：声明且本机不满足 → plan.nodePrereq（计划页出一次）", () => {
    const p = buildPlan(nodeManifest(">=18,<25"), {
      platform: "macos",
      arch: "arm64",
      home: "/h",
      scan: scanWith({ version: "v16.20.2" }),
    });
    expect(p.nodePrereq).toEqual({ required: ">=18,<25", detected: "v16.20.2" });
    // 失败兜底上下文注入 target 任务（提示本身只在计划页，不逐 task 重复展示）
    expect(p.tasks[0].nodePrereq).toEqual({ required: ">=18,<25", detected: "v16.20.2" });
  });

  it("buildPlan：已满足 → 不出提示（task 仍带前提供失败兜底）", () => {
    const p = buildPlan(nodeManifest(">=18,<25"), {
      platform: "macos",
      arch: "arm64",
      home: "/h",
      scan: scanWith({ version: "v22.19.0" }),
    });
    expect(p.nodePrereq).toBeUndefined();
    expect(p.tasks[0].nodePrereq).toEqual({ required: ">=18,<25", detected: "v22.19.0" });
  });

  it("buildPlan：无 requires → 不提示；没 scan → 不提示（不臆造）", () => {
    const p = buildPlan(nodeManifest(undefined), {
      platform: "macos",
      arch: "arm64",
      home: "/h",
      scan: scanWith(),
    });
    expect(p.nodePrereq).toBeUndefined();
    const p2 = buildPlan(nodeManifest(">=18"), { platform: "macos", arch: "arm64", home: "/h" });
    expect(p2.nodePrereq).toBeUndefined();
  });
});

// ── 2026-12-07 回归：安装入口消失（用户反馈「点应用没有安装字样」）──
describe("machine selection never silently yields an uninstallable plan", () => {
  it("arch: universal matches both x64 and arm64 (llamafile-mac style)", () => {
    const p = pkg({ platforms: ["macos"], arch: "universal" as unknown as string, id: "llamafile-mac" });
    expect(matchesMachine(p, "macos", "arm64")).toBe(true);
    expect(matchesMachine(p, "macos", "x64")).toBe(true);
  });

  it("falls back to the same platform's other arch and records archFallback", () => {
    const armOnly = pkg({ id: "x-arm", platforms: ["macos"], arch: "arm64" });
    const x64Only = pkg({ id: "x-x64", platforms: ["macos"], arch: "x64" });
    const m = manifest([x64Only], {
      id: "demo",
      routes: { global: ["r"] },
      routePlans: { r: { label: "r", steps: ["x-x64"] } },
    } as Partial<AppManifest>);
    const plan = buildPlan(m, { platform: "macos", arch: "arm64", region: "global", home: "/h", scan: null });
    expect(plan.tasks.length).toBeGreaterThan(0);
    expect(plan.archFallback).toEqual({ requested: "arm64", available: ["x64"] });
    void armOnly;
  });

  it("keeps the plan empty (and flagged) when the platform has no package at all", () => {
    const winOnly = pkg({ id: "x-win", platforms: ["windows"], arch: "x64" });
    const m = manifest([winOnly], {
      id: "demo2",
      routes: { global: ["r"] },
      routePlans: { r: { label: "r", steps: ["x-win"] } },
    } as Partial<AppManifest>);
    const plan = buildPlan(m, { platform: "macos", arch: "arm64", region: "global", home: "/h", scan: null });
    expect(plan.tasks).toHaveLength(0);
    expect(plan.archFallback).toBeUndefined();
  });
});

// ── 2026-12-10：preservesData（升级不再全量备份，ComfyUI 几十 GB 模型）──
describe("resolveUpgradePreservesData（升级是否需要全量备份）", () => {
  const comfy = (extra: Partial<AppManifest> = {}): AppManifest => ({
    id: "comfyui",
    name: "ComfyUI",
    packages: [
      pkg({ id: "comfyui-win", kind: "app", platforms: ["windows"] }),
      pkg({ id: "comfyui-mac", kind: "app", platforms: ["macos"] }),
    ],
    maintenance: { dataPaths: ["~/ComfyUI"], upgrade: { preservesData: true } },
    ...extra,
  });

  it("app 级声明 → 两个平台都跳过备份（默认保守可用，单平台可覆盖）", () => {
    expect(resolveUpgradePreservesData(comfy(), "macos")).toBe(true);
    expect(resolveUpgradePreservesData(comfy(), "windows")).toBe(true);
  });

  it("包级显式 false 覆盖 app 级 true（某平台必须重建时）", () => {
    const m = comfy({
      packages: [
        pkg({ id: "w", kind: "app", platforms: ["windows"] }),
        pkg({ id: "mac", kind: "app", platforms: ["macos"], install: { type: "script", args: [], preservesData: false } }),
      ],
    });
    expect(resolveUpgradePreservesData(m, "macos")).toBe(false);
    expect(resolveUpgradePreservesData(m, "windows")).toBe(true); // 没声明的包回落 app 级
  });

  it("没声明 / manifest 缺省 → false（默认仍做全量备份，不静默少一层保护）", () => {
    expect(resolveUpgradePreservesData({ ...comfy(), maintenance: undefined }, "macos")).toBe(false);
    expect(resolveUpgradePreservesData(null, "macos")).toBe(false);
    expect(resolveUpgradePreservesData(undefined, undefined)).toBe(false);
  });
});

// ── 2026-12-07：包级 dataPaths 接通（备份范围按平台）──
describe("resolveDataPaths（备份范围 / 还原白名单 / 完成页展示的唯一来源）", () => {
  const mpt = (extra: Partial<AppManifest> = {}): AppManifest => ({
    id: "moneyprinterturbo",
    name: "MoneyPrinterTurbo",
    packages: [
      pkg({
        id: "mpt-win-portable",
        kind: "app",
        platforms: ["windows"],
        arch: "x64",
        dataPaths: ["~/AppData/Local/MoneyPrinterTurbo"],
      }),
      pkg({
        id: "mpt-mac-arm64",
        kind: "app",
        platforms: ["macos"],
        arch: "arm64",
        dataPaths: ["~/Library/Application Support/MoneyPrinterTurbo"],
      }),
    ],
    maintenance: { dataPaths: ["~/AppData/Local/MoneyPrinterTurbo"] },
    ...extra,
  });

  it("包级 dataPaths 按平台覆盖 app 级（macOS 不会再用 Windows 路径备份）", () => {
    expect(resolveDataPaths(mpt(), "macos")).toEqual(["~/Library/Application Support/MoneyPrinterTurbo"]);
    expect(resolveDataPaths(mpt(), "windows")).toEqual(["~/AppData/Local/MoneyPrinterTurbo"]);
  });

  it("包未声明 → 回落 app 级 maintenance.dataPaths", () => {
    const m = mpt({
      packages: [
        pkg({ id: "a", kind: "app", platforms: ["macos"] }),
        pkg({ id: "b", kind: "app", platforms: ["windows"] }),
      ],
    });
    expect(resolveDataPaths(m, "macos")).toEqual(["~/AppData/Local/MoneyPrinterTurbo"]);
  });

  it("都无 / manifest 缺省 → 空数组（不崩）", () => {
    expect(resolveDataPaths({ ...mpt(), maintenance: undefined, packages: [] }, "macos")).toEqual([]);
    expect(resolveDataPaths(null, "macos")).toEqual([]);
    expect(resolveDataPaths(undefined, undefined)).toEqual([]);
    // 别的平台的包级声明不算（platform 不匹配 → 不能用）
    expect(resolveDataPaths({ ...mpt(), maintenance: undefined }, "linux")).toEqual([]);
  });

  it("buildPlan 把同一份解析结果写进 plan.dataPaths", () => {
    const plan = buildPlan(mpt(), { platform: "macos", arch: "arm64", region: "global", home: "/h", scan: null });
    expect(plan.dataPaths).toEqual(["~/Library/Application Support/MoneyPrinterTurbo"]);
  });

  it("返回副本：调用方改数组不影响 manifest（备份/展示各拿一份）", () => {
    const m = mpt();
    const got = resolveDataPaths(m, "macos");
    got.push("/evil/path");
    expect(resolveDataPaths(m, "macos")).toEqual(["~/Library/Application Support/MoneyPrinterTurbo"]);
  });
});

// ── 2026-12-07：包级 residualPaths 接通（卸载残留清单按平台）──
describe("resolveResidualPaths（风险卡 / 手动卸载指引的唯一来源）", () => {
  const mpt = (extra: Partial<AppManifest> = {}): AppManifest => ({
    id: "moneyprinterturbo",
    name: "MoneyPrinterTurbo",
    packages: [
      pkg({
        id: "mpt-win-portable",
        kind: "app",
        platforms: ["windows"],
        arch: "x64",
        residualPaths: ["~/AppData/Local/MoneyPrinterTurbo"],
      }),
      pkg({ id: "mpt-mac-arm64", kind: "app", platforms: ["macos"], arch: "arm64", residualPaths: [] }),
    ],
    maintenance: { uninstall: { residualPaths: ["~/AppData/Local/MoneyPrinterTurbo"], steps: ["x"] } },
    ...extra,
  });

  it("包级 residualPaths 按平台覆盖 app 级（macOS 不再报 Windows 目录）", () => {
    expect(resolveResidualPaths(mpt(), "macos")).toEqual([]);
    expect(resolveResidualPaths(mpt(), "windows")).toEqual(["~/AppData/Local/MoneyPrinterTurbo"]);
  });

  it("包未声明 → 回落 app 级 maintenance.uninstall.residualPaths", () => {
    const m = mpt({
      packages: [pkg({ id: "a", kind: "app", platforms: ["macos"] })],
    });
    expect(resolveResidualPaths(m, "macos")).toEqual(["~/AppData/Local/MoneyPrinterTurbo"]);
  });

  it("都无 / manifest 缺省 → 空数组（不崩）", () => {
    expect(resolveResidualPaths({ ...mpt(), maintenance: undefined, packages: [] }, "macos")).toEqual([]);
    expect(resolveResidualPaths(null, "macos")).toEqual([]);
    expect(resolveResidualPaths(undefined, undefined)).toEqual([]);
    // 别的平台的包级声明不算
    expect(resolveResidualPaths({ ...mpt(), maintenance: undefined }, "linux")).toEqual([]);
  });

  it("非 app 包（runtime/dependency）不参与解析", () => {
    const m = mpt({
      packages: [pkg({ id: "dep", kind: "dependency", platforms: ["macos"], residualPaths: ["~/nope"] })],
    });
    expect(resolveResidualPaths(m, "macos")).toEqual(["~/AppData/Local/MoneyPrinterTurbo"]);
  });

  it("返回副本：调用方改数组不影响 manifest", () => {
    const m = mpt();
    const got = resolveResidualPaths(m, "windows");
    got.push("/evil/path");
    expect(resolveResidualPaths(m, "windows")).toEqual(["~/AppData/Local/MoneyPrinterTurbo"]);
  });
});

describe("resolveUninstallSteps（S8 手动卸载指引按平台取值）", () => {
  const withSteps = (uninstall: NonNullable<AppManifest["maintenance"]>["uninstall"]): AppManifest => ({
    id: "moneyprinterturbo",
    name: "MoneyPrinterTurbo",
    packages: [pkg({ id: "mpt-win", kind: "app", platforms: ["windows"] })],
    maintenance: { uninstall },
  });

  it("有 stepsByPlatform[本平台] → 用它（不混入 app 级步骤）", () => {
    const m = withSteps({
      steps: ["Delete the extracted folder %LOCALAPPDATA%/MoneyPrinterTurbo"],
      stepsByPlatform: {
        windows: ["delete %LOCALAPPDATA%\\MoneyPrinterTurbo"],
        macos: ["drag /Applications/MoneyPrinterTurbo.app to the Trash"],
      },
      residualPaths: [],
      notes: "n",
    });
    expect(resolveUninstallSteps(m, "macos")).toEqual([
      "drag /Applications/MoneyPrinterTurbo.app to the Trash",
    ]);
    expect(resolveUninstallSteps(m, "windows")).toEqual(["delete %LOCALAPPDATA%\\MoneyPrinterTurbo"]);
  });

  it("本平台没条目（含 linux / 未给平台）→ 回落 app 级 steps", () => {
    const m = withSteps({
      steps: ["generic step"],
      stepsByPlatform: { macos: ["drag to the Trash"] },
      residualPaths: [],
      notes: "n",
    });
    expect(resolveUninstallSteps(m, "windows")).toEqual(["generic step"]);
    expect(resolveUninstallSteps(m, "linux")).toEqual(["generic step"]);
    expect(resolveUninstallSteps(m, undefined)).toEqual(["generic step"]);
    // 只有 app 级 steps 的老 manifest 行为不变
    expect(resolveUninstallSteps(withSteps({ steps: ["a", "b"], residualPaths: [], notes: "n" }), "macos"))
      .toEqual(["a", "b"]);
  });

  it("两者都没有 / manifest 缺省 → 空数组（不崩）", () => {
    expect(resolveUninstallSteps(withSteps({ residualPaths: [], notes: "n" }), "macos")).toEqual([]);
    expect(resolveUninstallSteps({ ...withSteps(undefined), maintenance: undefined }, "macos")).toEqual([]);
    expect(resolveUninstallSteps(null, "macos")).toEqual([]);
    expect(resolveUninstallSteps(undefined, undefined)).toEqual([]);
  });

  it("空白步骤被滤掉（不给渲染层留空编号项）+ 返回副本", () => {
    const m = withSteps({
      stepsByPlatform: { macos: ["   ", "real step", ""] },
      residualPaths: [],
      notes: "n",
    });
    const got = resolveUninstallSteps(m, "macos");
    expect(got).toEqual(["real step"]);
    got.push("/evil/step");
    expect(resolveUninstallSteps(m, "macos")).toEqual(["real step"]);
  });
});
