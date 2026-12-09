/**
 * PLAN 构建：
 * registry app.json（裸文档）+ ScanReport → Plan（DAG 节点 + 任务队列 + 四阶段 spec）。
 *
 * - 路线：平台键（windows/macos）优先 → routes[region] → routes.global 首条 → routePlans[route].steps 有序 package id；
 *   缺失/解析不到 → 回落「全部匹配 platform+arch 的 packages」。
 * - arch 变体：steps 里 `-x64` 步骤在 arm64 机器上自动换 `-arm64` 包（registry note 语义）。
 * - 差集（与 ScanReport 求差集）：node 已满足 → reuse 不入队；git 已装 → reuse 不入队。
 * - spec：DownloadTask（channels+sha256+destName）/ ExecTask（kind 映射，见 KIND_MAP）/ ProbeSpec。
 *   exe 需绝对路径（Rust exec 只展开 cwd 的 `~`）→ 由调用方传 home；mock 缺省 '~'。
 */
import type {
  AppManifest,
  RegistryPackage,
  ScanReport,
} from "../net/client";
import type { Plan, PlanNode, Task, TaskSpec } from "./types";

/**
 * 数据目录解析（**备份范围 = 还原白名单 = 完成页展示，三处必须同一份**）：
 * 本平台包的 `packages[].dataPaths`（按平台覆盖）→ app 级 `maintenance.dataPaths` → 空。
 *
 * 为什么要包级：同一应用两个平台的数据目录常常不同（Windows `%LOCALAPPDATA%\<app>` vs
 * macOS `~/Library/Application Support/<app>`）。只读 app 级就会在 mac 上备份 Windows 路径 =
 * **用户数据一个都没备份到**。
 *
 * 与 Rust `manage_policy::package_data_paths` 同构（改一处必改另一处）：两边都按
 * 「kind=app + platforms 含本平台的第一条声明」取值 —— 否则 `manage_backup` 的白名单
 * 比对会 MANAGE_POLICY_CHANGED，或者更糟：备份与还原路径不一致。
 */
export function resolveDataPaths(
  manifest: AppManifest | null | undefined,
  platform: string | undefined,
): string[] {
  if (!manifest) return [];
  const packages = Array.isArray(manifest.packages) ? manifest.packages : [];
  const pkgPaths = packages
    .filter((p) => p.kind === "app")
    .filter((p) => !!platform && (p.platforms ?? []).includes(platform))
    .map((p) => p.dataPaths)
    .find((list) => Array.isArray(list) && list.length > 0);
  if (pkgPaths) return [...pkgPaths];
  const appLevel = manifest.maintenance?.dataPaths;
  return Array.isArray(appLevel) ? [...appLevel] : [];
}

/**
 * 升级是否会保留用户数据（registry `maintenance.upgrade.preservesData` / 包级 `install.preservesData`）。
 *
 * 为什么需要：ComfyUI 这类应用的「数据」就是几十 GB 的模型权重，装在安装目录里。
 * 以前升级前会全量备份 → 同盘复制几十 GB（大概率磁盘不够 → 升级永远卡在备份），
 * 而脚本本身还会 `rm -rf ~/ComfyUI` 把模型删掉。
 * 现在这类应用改脚本为「挪走旧目录 → 解包 → 搬回用户资产 → 删旧目录」，
 * 升级期间任一步失败旧目录都还在 → **不需要也不该做全量备份**。
 *
 * 声明了就跳过备份；但 registry CI 会同时校验「声明 preservesData 的脚本里不许有
 * `rm -rf 家目录`」，所以不会出现「不备份还删」的组合。
 *
 * 解析顺序与 `resolveDataPaths` 同构（包级 → app 级）：app 级是保守默认，
 * 单平台可用包级覆盖（例如某平台必须重建）。
 */
export function resolveUpgradePreservesData(
  manifest: AppManifest | null | undefined,
  platform: string | undefined,
): boolean {
  if (!manifest) return false;
  const packages = Array.isArray(manifest.packages) ? manifest.packages : [];
  const pkg = packages
    .filter((p) => p.kind === "app")
    .filter((p) => !!platform && (p.platforms ?? []).includes(platform))
    .find((p) => typeof p.install?.preservesData === "boolean");
  if (pkg) return pkg.install!.preservesData === true;
  return manifest.maintenance?.upgrade?.preservesData === true;
}

/**
 * 卸载残留清单解析（**风险卡 / 手动卸载指引展示的唯一来源**）：
 * 本平台包的 `packages[].residualPaths` → app 级 `maintenance.uninstall.residualPaths` → 空。
 *
 * 与 `resolveDataPaths` 同一条「按平台取包级」规则，但**空数组语义不同**：
 * 残留清单里 `[]` 是合法声明（「本平台卸载后什么都不剩」），因此**声明即覆盖**（含空）；
 * 而 `dataPaths` 不允许空（备份范围为空 = 包写错了），所以那边只认非空列表。
 *
 * 为什么要包级：app 级只有一侧平台的路径（例：moneyprinterturbo 只有 Windows 的
 * `~/AppData/Local/...`）。mac 上按 app 级展示 = 让用户去清一个不存在的目录，
 * 而真正会留下的目录一个字没提。
 *
 * 与 Rust `manage_policy::package_residual_paths` 同构（改一处必改另一处）：
 * `manage_remove` 的 `confirm_remove` 会拿同一份清单比对，不一致 → MANAGE_POLICY_CHANGED。
 */
export function resolveResidualPaths(
  manifest: AppManifest | null | undefined,
  platform: string | undefined,
): string[] {
  if (!manifest) return [];
  const packages = Array.isArray(manifest.packages) ? manifest.packages : [];
  const pkgPaths = packages
    .filter((p) => p.kind === "app")
    .filter((p) => !!platform && (p.platforms ?? []).includes(platform))
    .map((p) => p.residualPaths)
    .find((list): list is string[] => Array.isArray(list));
  if (pkgPaths) return [...pkgPaths];
  const appLevel = manifest.maintenance?.uninstall?.residualPaths;
  return Array.isArray(appLevel) ? [...appLevel] : [];
}

/**
 * 手动卸载步骤解析（**S8 手动卸载指引 / 风险卡步骤清单的唯一来源**）：
 * `maintenance.uninstall.stepsByPlatform[platform]` → app 级 `maintenance.uninstall.steps` → 空。
 *
 * 为什么需要：自动卸载目前暂停，但「手动指引」是活功能。app 级 steps 只有一份字符串，
 * 双平台应用的同一行字常常只对一个系统成立 —— 例：moneyprinterturbo 的步骤写
 * `%LOCALAPPDATA%/MoneyPrinterTurbo`，mac 用户照做会去找一个不存在的目录，
 * 而真正要去掉的 `/Applications/MoneyPrinterTurbo.app` 一个字没提。
 *
 * 空字符串步骤在这里就滤掉（渲染层曾各自过滤，漏一处就出一个空编号项）；
 * 与 Rust 侧同一规则（`manage_policy.rs` 在解析后按平台换入 steps），不一致 → MANAGE_POLICY_CHANGED。
 */
export function resolveUninstallSteps(
  manifest: AppManifest | null | undefined,
  platform: string | undefined,
): string[] {
  if (!manifest) return [];
  const uninstall = manifest.maintenance?.uninstall;
  // 索引安全：注册表只允许 windows/macos 两个键，但调用方传的是运行时字符串（含 linux）。
  const variants = uninstall?.stepsByPlatform as Record<string, string[] | undefined> | undefined;
  const variant = platform ? variants?.[platform] : undefined;
  const list = Array.isArray(variant) ? variant : uninstall?.steps;
  return Array.isArray(list) ? list.filter((s) => typeof s === "string" && s.trim().length > 0) : [];
}

export interface BuildPlanOptions {
  /** ScanReport.os.platform：windows | macos | linux */
  platform: string;
  /** ScanReport.os.arch：x64 | arm64 */
  arch: string;
  region?: "cn" | "global";
  /** 用户主目录（真 Tauri homeDir()）；缺省 '~'（mock/测试） */
  home?: string;
  scan?: ScanReport | null;
  /** 区域判定结果（写进 plan.netRegion → last-plan.json，诊断一眼可见） */
  netRegion?: { source: string; effective: "cn" | "global" };
}

/** install.type → ExecTask.kind 映射（registry 5 种 vs Rust ExecKind 白名单 3 种） */
export const KIND_MAP: Record<string, "nsis-silent" | "npm-prefix" | "script"> = {
  "nsis-silent": "nsis-silent",
  "npm-prefix": "npm-prefix",
  // msi-silent → script + msiexec（零提权静默：/i + registry args）
  "msi-silent": "script",
  // pkg（macOS）→ script + installer
  pkg: "script",
  script: "script",
};

/** 从 URL 取落盘文件名（destName；query/hash 去掉） */
export function destNameOf(url: string): string {
  const path = url.split("?")[0].split("#")[0];
  const seg = path.substring(path.lastIndexOf("/") + 1);
  return seg || "download.bin";
}

/**
 * 内容寻址缓存文件名：`<sha256><扩展名>`（扩展名取自 destName，保留安装器语义）。
 * 与 Rust `aibox_core::download::content_name` 同构（改一处必改另一处）：
 * 跨应用/重装/断点天然去重；安装 exe 路径与 verify 路径都指向它。
 */
export function cacheFileName(destName: string, sha256: string): string {
  const sha = sha256.trim().toLowerCase();
  const i = destName.lastIndexOf(".");
  const ext = i > 0 && i + 1 < destName.length ? destName.slice(i) : "";
  return `${sha}${ext}`;
}

function downloadsPath(home: string, destName: string): string {
  const h = home.replace(/\/+$/, "");
  return `${h}/.aibox/cache/downloads/${destName}`;
}

/** 单包 → 四阶段 spec（kind 映射 + exe 绝对路径）。
 *  platform：ScanReport.os.platform（windows|macos|linux）；缺省 "windows"（registry npm-prefix 路线历史语义）。 */
export function specOf(
  pkg: RegistryPackage,
  home: string,
  platform = "windows",
): { spec: TaskSpec; exeArgs: string[] } | null {
  const url = pkg.channels?.[0]?.url;
  // 源码归档（hashMode=content）：字节 sha 会漂移 → 用 gzip 内层内容摘要
  const hashMode = pkg.hashMode ?? "bytes";
  const sha256 = hashMode === "content" ? pkg.contentSha256 ?? pkg.sha256 : pkg.sha256;
  const install = pkg.install;
  if (!url || !sha256 || !install) return null;
  const destName = destNameOf(url);
  const destPath = downloadsPath(home, cacheFileName(destName, sha256));
  const args = install.args ?? [];
  const kind = KIND_MAP[install.type];
  if (!kind) return null;

  let exe: string;
  let execArgs: string[];
  switch (install.type) {
    case "nsis-silent":
      exe = destPath;
      execArgs = args;
      break;
    case "msi-silent":
      exe = "msiexec";
      execArgs = ["/i", destPath, ...args];
      break;
    case "npm-prefix":
      if (platform === "windows") {
        // Windows 上裸 "npm" 无法 CreateProcess → cmd /c npm（cwd 默认 ~/.aibox/prefix，Rust 注入）
        exe = "cmd";
        execArgs = ["/c", "npm", ...args];
      } else {
        // 非 Windows 没有 cmd：sh -lc 走登录 shell（Finder 启动的 GUI 进程 PATH 极简，
        // 登录 shell 才拿得到 Homebrew/nvm 的 PATH）；前缀仍由 Rust npm_config_prefix 注入
        exe = "sh";
        execArgs = ["-lc", ["npm", ...args].join(" ")];
      }
      break;
    case "pkg":
      exe = "installer";
      execArgs = ["-pkg", destPath, ...args];
      break;
    default:
      // script：args[0] 即程序（如 hdiutil），其余为参数
      exe = args[0] ?? "sh";
      execArgs = args.slice(1);
      break;
  }

  const download = {
    id: pkg.id,
    channels: pkg.channels.map((c) => ({ type: c.type, url: c.url })),
    sha256,
    destName,
    ...(hashMode === "content" ? { hashMode: "content" as const } : {}),
  };
  // registry requires 原文透传到 exec/probe 层：Rust 按约束挑 python/node 目录注入 PATH
  // （无/脏 → 取最高可跑 = 现状）。装前提卡的 role 门控在 buildPlan，这里不重复判。
  const requiresPython = pkg.requires?.python;
  const requiresNode = pkg.requires?.node;
  const probe = install.probe
    ? {
        ...install.probe,
        ...(requiresPython ? { requiresPython } : {}),
        ...(requiresNode ? { requiresNode } : {}),
      }
    : undefined;
  const exec = {
    id: pkg.id,
    kind,
    exe,
    args: execArgs,
    ...(requiresPython ? { requiresPython } : {}),
    ...(requiresNode ? { requiresNode } : {}),
    ...(probe ? { probe } : {}),
  };
  return {
    spec: {
      download,
      exec,
      probe,
      // 包级 CONFIG 目标透传：CONFIG 阶段优先用它（按平台），无则回落 app 级 provider.configTarget
      ...(pkg.configTarget ? { configTarget: pkg.configTarget } : {}),
      ...(pkg.dataPaths?.length ? { dataPaths: pkg.dataPaths } : {}),
    },
    exeArgs: execArgs,
  };
}

/** 包是否匹配本机 platform/arch（arch 缺省/'any'/'universal' 视为匹配）
 * `universal` 是通用的安装包标记（macOS universal dmg / 源码归档等），
 * 两端都该能装 —— 旧实现只认 `any`，导致标 universal 的包在任何机器上都选不中。 */
export function matchesMachine(pkg: RegistryPackage, platform: string, arch: string): boolean {
  if (pkg.platforms.length > 0 && !pkg.platforms.includes(platform)) return false;
  const want = (pkg.arch ?? "any").trim().toLowerCase();
  if (!want || want === "any" || want === "universal") return true;
  return want === arch.trim().toLowerCase();
}

/** arm64 机器上把 steps 中的 -x64 步骤换成 -arm64 变体 */
function resolveStepId(id: string, arch: string, byId: Map<string, RegistryPackage>): string {
  if (arch === "arm64" && id.endsWith("-x64")) {
    const alt = `${id.slice(0, -4)}-arm64`;
    if (byId.has(alt)) return alt;
  }
  return id;
}

/** 版本号 → 数字组（每段纯数字；单段如 `>=18` 也要能比，缺段补 0 交给 cmpVersion；否则 null）。
 * node 的 `v22.19.0` 先去 v 前缀。 */
function versionTuple(v: string): number[] | null {
  const parts = v.trim().replace(/^v/i, "").split(".");
  if (parts.length < 1) return null;
  const nums: number[] = [];
  for (const p of parts) {
    if (!/^\d+$/.test(p)) return null;
    nums.push(Number(p));
  }
  return nums;
}

/** 两版本逐段比较（缺段补 0）：a<b → -1 / a==b → 0 / a>b → 1 */
function cmpVersion(a: number[], b: number[]): number {
  const n = Math.max(a.length, b.length);
  for (let i = 0; i < n; i++) {
    const x = a[i] ?? 0;
    const y = b[i] ?? 0;
    if (x !== y) return x < y ? -1 : 1;
  }
  return 0;
}

/**
 * registry `requires.python` / `requires.vscode` / `requires.node` 是否被本机版本满足
 * （三者同为「比较符+版本号」形态，共用这一套比较；node 的 `v22.19.0` 自动去 v 前缀）。
 * 要求格式 `>=3.10` / `>=3.10,<3.13` / `>=18,<25`（逗号分隔多条件，**全部**满足才算满足；
 * 单段如 `18` 同样可比）；
 * 版本未知（未装/读不出）→ false —— 调用方据此出「未检测到」提示，而不是静默放行。
 * 无法识别的子句跳过（脏数据不该反过来拦住用户）。
 */
export function versionSatisfies(version: string | null | undefined, requirement: string): boolean {
  const have = version ? versionTuple(version) : null;
  if (!have) return false;
  for (const clause of requirement.split(",")) {
    const m = clause.trim().match(/^(>=|<=|>|<|=)\s*(\d+(?:\.\d+)*)$/);
    if (!m) continue;
    const want = versionTuple(m[2]);
    if (!want) continue;
    const c = cmpVersion(have, want);
    const ok =
      m[1] === ">=" ? c >= 0 : m[1] === ">" ? c > 0 : m[1] === "<=" ? c <= 0 : m[1] === "<" ? c < 0 : c === 0;
    if (!ok) return false;
  }
  return true;
}

/**
 * 约束视角下「安装实际会用的」工具版本（多版本机器：发现取最高，但任务带 requires 时
 * exec/probe 按约束挑目录注入 → 卡片/失败引导必须同口径，否则误导）：
 * - 候选里有满足 `req` 的 → 取满足者中最高（exec 会用它 → 不出前提卡）；
 * - 无满足 → 取最高候选（exec 回退语义：无满足者用最高可跑，卡片诚实报它）；
 * - 无候选（旧 wire / mock / 发现为空）→ 兜底 `fallback`（scan 顶层 version，现状语义）。
 */
function effectiveToolVersion(
  requirement: string | null | undefined,
  candidates: { path: string; version: string }[] | undefined,
  fallback: string | undefined,
): string | undefined {
  if (!requirement || !candidates || candidates.length === 0) return fallback;
  const satisfying = candidates.filter((c) => versionSatisfies(c.version, requirement));
  if (satisfying.length > 0) return highestVersion(satisfying);
  return highestVersion(candidates) ?? fallback;
}

/** 列表里版本最高的（逐段数值比较；解析不出的跳过） */
function highestVersion(list: { version: string }[]): string | undefined {
  let best: string | undefined;
  for (const c of list) {
    const t = versionTuple(c.version);
    if (!t) continue;
    if (!best) {
      best = c.version;
      continue;
    }
    const b = versionTuple(best);
    if (b && cmpVersion(t, b) > 0) best = c.version;
  }
  return best;
}

/** 装前提示结论（无要求 / 已满足 → null）；`detected` 缺省 = 本机读不出版本 */
function prereqWarning(
  requirement: string | null | undefined,
  detected: string | undefined,
): { required: string; detected?: string } | null {
  if (!requirement) return null;
  if (detected && versionSatisfies(detected, requirement)) return null;
  return { required: requirement, ...(detected ? { detected } : {}) };
}

/** 装前 Python 提示结论（无要求 / 没扫描 / 已满足 → null）。
 *  `detected` 按候选+requires 取「安装实际会用的」版本（见 `effectiveToolVersion`）。 */
export function pythonPrereqWarning(
  requirement: string | null | undefined,
  scan?: ScanReport | null,
): { required: string; detected?: string } | null {
  if (!scan) return null;
  const detected = effectiveToolVersion(requirement, scan.pythonCandidates, scan.python?.version);
  return prereqWarning(requirement, detected);
}

/** 装前 VS Code 提示结论（无要求 / 没扫描 / 已满足 → null） */
export function vscodePrereqWarning(
  requirement: string | null | undefined,
  scan?: ScanReport | null,
): { required: string; detected?: string } | null {
  if (!scan) return null;
  return prereqWarning(requirement, scan.vscode?.version);
}

/** 装前提示结论（无要求 / 没扫描 / 已满足 → null）——node 与 python/vscode 同一套比较，
 *  `detected` 同样按候选+requires 取「安装实际会用的」版本。 */
export function nodePrereqWarning(
  requirement: string | null | undefined,
  scan?: ScanReport | null,
): { required: string; detected?: string } | null {
  if (!scan) return null;
  const detected = effectiveToolVersion(requirement, scan.nodeCandidates, scan.node?.version);
  return prereqWarning(requirement, detected);
}

/** 单包的 Python 前提（只 target/required 计；**已满足也带上**，失败时要用）。
 *  `detected` = 安装实际会用的版本（候选+requires 同口径，见 `effectiveToolVersion`）。 */
function taskPythonPrereq(
  pkg: RegistryPackage,
  role: "target" | "required" | "optional",
  scan?: ScanReport | null,
): { required: string; detected?: string } | undefined {
  const required = pkg.requires?.python;
  if (!required || (role !== "target" && role !== "required")) return undefined;
  const detected = effectiveToolVersion(required, scan?.pythonCandidates, scan?.python?.version);
  return { required, ...(detected ? { detected } : {}) };
}

/** 单包的 VS Code 前提（只 target/required 计；**已满足也带上**，失败时要用） */
function taskVscodePrereq(
  pkg: RegistryPackage,
  role: "target" | "required" | "optional",
  scan?: ScanReport | null,
): { required: string; detected?: string } | undefined {
  const required = pkg.requires?.vscode;
  if (!required || (role !== "target" && role !== "required")) return undefined;
  const detected = scan?.vscode?.version;
  return { required, ...(detected ? { detected } : {}) };
}

/** 单包的 Node 前提（只 target/required 计；**已满足也带上**，失败时要用）。`detected` 同口径。 */
function taskNodePrereq(
  pkg: RegistryPackage,
  role: "target" | "required" | "optional",
  scan?: ScanReport | null,
): { required: string; detected?: string } | undefined {
  const required = pkg.requires?.node;
  if (!required || (role !== "target" && role !== "required")) return undefined;
  const detected = effectiveToolVersion(required, scan?.nodeCandidates, scan?.node?.version);
  return { required, ...(detected ? { detected } : {}) };
}

/** 差集：已满足的组件标记 reuse（node 满足 runtime / git 已装） */
function reuseKind(pkg: RegistryPackage, scan?: ScanReport | null): "reuse" | "install" {
  if (scan && pkg.id.startsWith("node-") && scan.node?.ok) return "reuse";
  if (scan && pkg.id.startsWith("git-") && scan.git?.installed) return "reuse";
  return "install";
}

/**
 * 构建安装计划。纯函数（home 仅拼路径字符串），可单测。
 * 任务顺序 = 路线 steps 顺序（依赖先行）；reuse 包只入 DAG 不入任务队列。
 */
export function buildPlan(manifest: AppManifest, opts: BuildPlanOptions): Plan {
  const { arch, region = "global", home = "~", scan, netRegion } = opts;
  // 平台名归一：darwin → macos（ScanReport 实际给 "macos"；darwin 仅作别名兜底，
  // 归一后 routes 键与 matchesMachine 的 platforms 比较用同一取值）
  const platform = opts.platform === "darwin" ? "macos" : opts.platform;
  const byId = new Map(manifest.packages.map((p) => [p.id, p]));

  // 路线选择：平台键优先（registry 可为 macos 单独开路线）→ 区域键 → global。
  const routeList =
    manifest.routes?.[platform] ?? manifest.routes?.[region] ?? manifest.routes?.global ?? [];
  const routeName = routeList[0];
  const steps = routeName ? manifest.routePlans?.[routeName]?.steps : undefined;

  let selected: RegistryPackage[] = [];
  /** 无本机架构的包 → 回落到「同平台其它架构」时记录，计划页据此出提示 */
  let archFallback: Plan["archFallback"];
  if (steps && steps.length > 0) {
    selected = steps
      .map((id) => byId.get(resolveStepId(id, arch, byId)))
      .filter((p): p is RegistryPackage => !!p && matchesMachine(p, platform, arch))
      .filter((p, i, all) => all.findIndex((candidate) => candidate.id === p.id) === i);
  }
  if (selected.length === 0) {
    // 回落（一）：同平台、任意架构 —— 只有 x64 包的 ARM 机器也能装（Windows ARM 走
    // Prism 模拟、Apple Silicon 走 Rosetta），但要在计划页明确告知（`archFallback`）。
    selected = manifest.packages.filter(
      (p) => p.platforms.length === 0 || p.platforms.includes(platform),
    );
    if (selected.length > 0) {
      archFallback = {
        requested: arch,
        available: [...new Set(selected.map((p) => (p.arch ?? "any").toLowerCase()))],
      };
    }
  }

  const tasks: Task[] = [];
  /** 应用级装前提示：target/required 包里第一个声明的 requires.python / requires.vscode / requires.node */
  let declaredPython: string | undefined;
  let declaredVscode: string | undefined;
  let declaredNode: string | undefined;
  const routePlan = routeName ? manifest.routePlans?.[routeName] : undefined;
  // Both legacy OpenClaw routes deliver the CLI. The Hub/Node steps are prerequisites.
  const declared = routePlan?.target ?? (manifest.id === "openclaw" ? "openclaw-cli" : undefined);
  // Registry route steps commonly list mutually exclusive platform/arch installers.
  // After machine filtering, the final selected step is the delivered application;
  // OpenClaw explicitly declares its target because its final step already is the CLI.
  const targetId = declared
    ? resolveStepId(declared, arch, byId)
    : selected[selected.length - 1]?.id ?? (manifest.id === "openclaw" ? "openclaw-cli" : undefined);
  const optionalIds = new Set((routePlan?.optionalSteps ?? []).map((id) => resolveStepId(id, arch, byId)));
  const nodes: PlanNode[] = [];
  let sizeSum = 0;
  for (const pkg of selected) {
    const role = pkg.id === targetId ? "target" : optionalIds.has(pkg.id) ? "optional" : "required";
    const prereq = taskPythonPrereq(pkg, role, scan);
    const vscodePrereq = taskVscodePrereq(pkg, role, scan);
    const nodePrereq = taskNodePrereq(pkg, role, scan);
    if (prereq && !declaredPython) declaredPython = prereq.required;
    if (vscodePrereq && !declaredVscode) declaredVscode = vscodePrereq.required;
    if (nodePrereq && !declaredNode) declaredNode = nodePrereq.required;
    const kind = role === "target" ? "install" : reuseKind(pkg, scan);
    nodes.push({
      id: pkg.id,
      name: pkg.name,
      versionRange: pkg.version,
      kind: role === "target" ? "target" : kind,
      children: [],
    });
    for (let i = 0; i < nodes.length - 1; i++) {
      nodes[i].children = [nodes[i + 1].id];
    }
    if (kind === "reuse") continue;
    const built = specOf(pkg, home, platform);
    // Keep an unsupported required/target step visible and block execution at it.
    const spec: TaskSpec | undefined = built ? {
      ...built.spec,
      download: {
        ...built.spec.download,
        appId: manifest.id,
        ...(pkg.sizeBytes != null ? { sizeBytes: pkg.sizeBytes } : {}),
      },
      exec: { ...built.spec.exec, appId: manifest.id },
    } : undefined;
    tasks.push({
      id: pkg.id,
      name: pkg.name,
      version: pkg.version,
      role,
      ...(role === "target" && manifest.version ? { catalogVersion: manifest.version } : {}),
      phase: "download",
      status: "pending",
      spec,
      ...(prereq ? { pythonPrereq: prereq } : {}),
      ...(vscodePrereq ? { vscodePrereq } : {}),
      ...(nodePrereq ? { nodePrereq } : {}),
    });
    sizeSum += pkg.sizeBytes ?? 0;
  }
  // 末位节点无 children
  if (nodes.length > 0) nodes[nodes.length - 1].children = [];

  const firstChannel = tasks[0]?.spec?.download.channels[0]?.url ?? "";
  let channel = "";
  try {
    channel = firstChannel ? new URL(firstChannel).hostname : "";
  } catch {
    channel = firstChannel;
  }

  // 保留小数：极小包（0.37MB）四舍五入成 0 会让界面显示「占磁盘 0 MB」，
  // 看着像没装东西。展示层 `formatDiskMb()` 负责把 <1 写成「<1 MB」。
  const diskMb = sizeSum > 0 ? sizeSum / 1e6 : 760;
  // 装前前提提示（已满足/没扫描 → null → 不带字段；只在计划页出一次，不逐 task 重复）
  const pythonPrereq = pythonPrereqWarning(declaredPython, scan);
  const vscodeWarning = vscodePrereqWarning(declaredVscode, scan);
  const nodeWarning = nodePrereqWarning(declaredNode, scan);
  return {
    appId: manifest.id,
    nodes,
    tasks,
    // 备份/还原/展示共用的同一份数据目录（Plan 里带一份，避免各消费点各算一遍）
    dataPaths: resolveDataPaths(manifest, platform),
    route: routeName ?? "direct",
    channel: channel || "direct",
    diskMb,
    estMinutes: Math.max(2, Math.round(diskMb / 120)),
    ...(netRegion ? { netRegion } : {}),
    ...(pythonPrereq ? { pythonPrereq } : {}),
    ...(vscodeWarning ? { vscodePrereq: vscodeWarning } : {}),
    ...(nodeWarning ? { nodePrereq: nodeWarning } : {}),
    ...(archFallback ? { archFallback } : {}),
  };
}
