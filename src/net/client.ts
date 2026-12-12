/**
 * TS↔Rust invoke 单一入口（签名冻结）。
 * `VITE_AIBOX_MOCK=1` 时全部走内存 mock（UI 开发与单测不依赖 Rust）。
 * 事件订阅：Rust 侧 emit（download_progress / task_phase / channel_switched / log_line），
 * mock 模式下由 mockEvents 模拟推送。
 *
 * 本文件类型以 src-tauri/commands.rs 实际签名为准。

 */
import {
  mockDownloadProgress,
  mockEvents,
  mockExecInstall,
  mockLocalesLoad,
  mockNetProbe,
  mockNetRegion,
  mockNetRegionSet,
  mockNetdoctorRun,
  mockProbeRun,
  mockRegistryApp,
  mockRegistryIndex,
  mockScanSystem,
  mockUpdateCheck,
  mockCheckAppUpdates,
  mockAutostartGet,
  mockAutostartSet,
  mockUiLangGet,
  mockUiLangSet,
  mockPrefetchGet,
  mockPrefetchSet,
  mockPrefetchStart,
  mockVerifySend,
  mockVerifySha256,
  mockTaskLogRead,
  mockSelfUpdateStatus,
  mockSelfUpdateAutoSet,
  mockSelfUpdateCheck,
  mockSelfUpdateStage,
  mockSelfUpdateSourceSet,
  mockSelfUpdateApply,
  mockSelfUpdateRollback,
  mockSelfUpdateNotice,
  mockLicenseState,
  mockLicenseActivate,
  mockLicenseRestore,
  mockLicensePurchaseConfig,
  mockLicensePurchaseStart,
  mockLicenseOrderStatus,
  mockLicenseAdoptToken,
  mockDiagExport,
  mockConfigWrite,
  mockDownloadStart,
  mockDownloadCancel,
  mockManageBackup,
  mockManageBackupList,
  mockManageRemove,
  mockManageRestore,
  mockManageRestorePreview,
  mockManageManifestList,
  getMockScenario,
} from "./mock";
import type { ProviderId, ProviderMeta } from "../config/types";
import type { MaintenanceInfo } from "../state/manage";
import type { LicenseView } from "../state/license";
import type { OrderStatusView, PurchaseConfigView, PurchaseOrderView } from "../state/purchase";

export type { ProviderId, ProviderMeta };
/** 邀请码 / 激活码状态（`license_state` 等命令的返回体；契约在 `state/license.ts`） */
export type { LicenseView };
/** mock 场景开关读取（App 的 EXECUTE 失败注入用；真分支不读） */
export { getMockScenario };

/** `net_region()` 返回的三锚点实测摘要（auto 判定时给出） */
export interface RegionAnchors {
  github: { ok: boolean; ttfbMs: number };
  releaseAsset: { ok: boolean; ttfbMs: number };
  npmmirror: { ok: boolean; ttfbMs: number };
}
/** `net_region()` 返回（source + 生效区域 + 可选三锚点实测） */
export interface NetRegionResult {
  source: string;
  effective: "cn" | "global";
  anchors?: RegionAnchors;
}

export const isMock = (): boolean => {
  const metaEnv =
    typeof import.meta !== "undefined"
      ? (import.meta as { env?: Record<string, string> }).env
      : undefined;
  if (metaEnv?.VITE_AIBOX_MOCK === "1") return true;
  // 测试环境（vitest vi.stubEnv 只写 process.env）与 node 侧兑底
  const proc = (globalThis as { process?: { env?: Record<string, string> } }).process;
  return proc?.env?.VITE_AIBOX_MOCK === "1";
};

/* ── 类型（= Rust 实际返回/payload；扫描报告形状） ── */

/** 单条体检结论（Rust `Check`；`human` 即 i18n key `scan.<id>`） */
export interface ScanCheck {
  id: string;
  level: "ok" | "warn" | "fail";
  /** i18n key（`scan.<id>`，渲染前必须过 t()；不是已翻译文案） */
  human: string;
}
/** `scan_system` 返回（Rust aibox_core::scan::ScanReport，camelCase） */
export interface ScanReport {
  os: { platform: string; version: string; arch: string };
  diskFreeGb: number;
  memTotalGb: number;
  node: { installed: boolean; version?: string; ok?: boolean; note?: string };
  git: { installed: boolean; version?: string };
  /** 主机 Python（unix: python3→python；windows: python→py -3）。只报有没有/什么版本，不判 ok */
  python: { installed: boolean; version?: string; ok?: boolean; note?: string };
  /**
   * 用户级 python 可跑候选（版本降序、前 5；Rust 单轮发现与 `python` 同源）。
   * PLAN 按目标应用 `requires.python` 挑「安装实际会用的」：满足 → 不出前提卡；
   * 无满足 → exec 回退最高，卡片同口径报「检测到 X」。缺省（旧 wire/mock）→ 用 `python.version`。
   */
  pythonCandidates?: { path: string; version: string }[];
  /** 主机 VS Code CLI（`code --version`；windows 走 cmd /C）。只报有没有/什么版本，不判 ok */
  vscode: { installed: boolean; version?: string; ok?: boolean; note?: string };
  /** 用户级 node 可跑候选（同 `pythonCandidates`，按 `requires.node`） */
  nodeCandidates?: { path: string; version: string }[];
  wsl: { installed: boolean; distros?: string[] };
  installedApps: { id: string; version?: string; path?: string }[];
  port18789: { occupied: boolean; process?: string };
  checks: ScanCheck[];
}

/** registry index.json 单个应用（+ Rust enrich 的 installedVersion） */
export interface AppIndexEntry {
  /** 该应用支持的模型服务商 id（registry index 提供） */
  providers?: string[];
  /** 该应用支持且需要 API key 的服务商 id（→ 「一个 key 通吃」） */
  keyProviders?: string[];
  id: string;
  name: string;
  category?: string;
  /** 双语一句话简介（registry 数据，非 i18n key） */
  tagline?: Record<string, string>;
  icon?: string;
  difficulty?: number;
  popularity?: number;
  platforms: string[];
  /** registry 状态原值（如 "stable"）；徽章由 appBadge() 派生 */
  status: string;
  installedVersion?: string;
}
/** `registry_index` 返回（裸 index.json 文档 + installedVersion 注入） */
export interface AppIndex {
  registryVersion?: string;
  generatedAt?: string;
  note?: string;
  /** 网络+缓存全挂 → 构建时嵌入快照兜底（S1 渲染「离线目录（快照）」徽章） */
  offlineSnapshot?: boolean;
  /**
   * 分类 chips 的显示顺序（registry index 顶层 `categoriesOrder`，后台可改）。
   * 缺省 → chips 按 apps[] 中首次出现顺序（旧行为）。
   */
  categoriesOrder?: string[];
  /**
   * 「为你推荐」的运营干预（后台 `推荐位` 页改，写回 registry index.json）。
   *
   * - `pin`：置顶顺序（仍然是**过滤后**的推荐，不会把无关应用硬塞给新手）
   * - `hide`：永不推荐（应用本身不下架，完整列表里还能装）
   *
   * 缺省 = 纯算法排序（旧版行为）。
   */
  recommend?: { pin?: string[]; hide?: string[] };
  apps: AppIndexEntry[];
}

/** registry 下载通道（type 大小写不敏感：direct/mirror/proxy/custom） */
export interface RegistryChannel {
  type: string;
  url: string;
  region?: string;
  operator?: string;
  note?: string;
}
/** registry 安装描述 */
export interface RegistryInstall {
  type: string;
  args?: string[];
  probe?: { cmd: string; expect: string };
  notes?: string;
  /** 本包脚本升级时会自行保留用户数据（覆盖 app 级 `maintenance.upgrade.preservesData`） */
  preservesData?: boolean;
}
/** registry 单个安装包 */
export interface RegistryPackage {
  id: string;
  name: string;
  version: string;
  platforms: string[];
  kind?: string;
  arch?: string; // 'x64' | 'arm64' | 'any' | 缺省
  sha256?: string;
  sizeBytes?: number;
  /** 完整性校验方式：bytes=字节 sha256（默认）；content=gzip 内层内容摘要（源码归档专用） */
  hashMode?: "bytes" | "content";
  /** hashMode=content 时的期望摘要 */
  contentSha256?: string;
  channels: RegistryChannel[];
  install?: RegistryInstall;
  /**
   * 包级 CONFIG 写入目标（registry `packages[].configTarget`）：该平台的实际配置文件位置。
   * 未声明 → 用 app 级 `modelProviders.*.configTarget`（同一应用两个平台的配置位置不同时才有值）。
   */
  configTarget?: string;
  /**
   * 包级数据目录（registry `packages[].dataPaths`）；未声明 → 用 `maintenance.dataPaths`。
   * **消费方一律走 `state/plan.ts::resolveDataPaths`**（按平台取包级 → app 级 → 空），
   * 不要直接读 `maintenance.dataPaths`：mac 上会拿到 Windows 路径 → 用户数据没备份到。
   */
  dataPaths?: string[];
  /**
   * 包级卸载残留清单（registry `packages[].residualPaths`）；未声明 → 用
   * `maintenance.uninstall.residualPaths`。**消费方一律走 `state/plan.ts::resolveResidualPaths`**
   * （按平台：包级 → app 级 → 空）：直接读 app 级会把另一系统的路径当成「会清掉的残留」。
   * 注意空数组是**合法覆盖**（本平台没有残留），与 dataPaths 的「空 = 未声明」不同。
   */
  residualPaths?: string[];
  /** 机器前置要求（registry `package.requires`；PLAN 据此在下载前给人话提示，**不阻断**） */
  requires?: { python?: string; vscode?: string; node?: string };
}
export interface RoutePlan {
  label?: string;
  /** 明确主应用包，避免将依赖链末尾误判为用户目标。 */
  target?: string;
  optionalSteps?: string[];
  steps: string[];
  note?: string;
}
/** `registry_app` 返回（裸 app.json 文档） */
export interface AppManifest {
  id: string;
  name: string;
  version?: string;
  packages: RegistryPackage[];
  routes?: Record<string, string[]>;
  routePlans?: Record<string, RoutePlan>;
  /** registry modelProviders（C3 keyFormat / C4 recommendedModels 真源；可缺省→本地回落） */
  modelProviders?: Record<string, ProviderMeta>;
  /** registry maintenance（MANAGE 维护模式数据源：升级/卸载清单/数据路径/风险提示） */
  maintenance?: MaintenanceInfo;
}

/** MANAGE：备份结果（Rust manage_backup 返回） */
export interface ManageBackupResult {
  backupDir: string;
  files: string[];
  skipped?: string[];
  refused?: string[];
  failed?: string[];
}

/** MANAGE：卸载结果（Rust manage_remove 返回） */
export interface ManageRemoveResult {
  backupDir?: string;
  removed: string[];
  skipped: { path: string; reason: string }[];
}

/**
 * MANAGE：还原计划单条（Rust `PlannedEntry`，camelCase 序列化）。
 *
 * `target` = **绝对路径**（还原到的位置）；`rel` = 相对 home 的路径。
 * `exists` = 目标已存在 → 覆盖前会先挪到保全目录；`payloadPresent` = 备份载荷在不在。
 */
export interface PlannedEntry {
  target: string;
  rel: string;
  /** 备份载荷内的相对路径（决定读备份里的哪个文件；进计划摘要） */
  payloadRel: string;
  size: number;
  isDir: boolean;
  exists: boolean;
  payloadPresent: boolean;
  sha256: string;
}
/** 别名（规格 §2.1 里这类型叫 RestorePlanEntry；同一份结构，两名等价） */
export type RestorePlanEntry = PlannedEntry;

/**
 * MANAGE：还原计划（Rust `RestorePlan`）。
 *
 * **预览 = 执行前的同一份判定结果**（Rust 内核共用一份判定代码）→ 用户看到什么就还原什么。
 * `digest` = 计划摘要：执行前 Rust 会重算并比对，不一致 → `RESTORE_PLAN_CHANGED`（不写任何东西）。
 */
export interface RestorePlan {
  appId: string;
  backupDir: string;
  createdAt: string;
  createdAtMs: number;
  entries: PlannedEntry[];
  fileCount: number;
  dirCount: number;
  totalBytes: number;
  /** 会被挪到保全目录的条数（覆盖前的旧文件） */
  wouldPreserve: number;
  digest: string;
  maxAgeHours: number;
}

/** MANAGE：还原预览（Rust `RestorePreview`；**不写任何东西**） */
export interface RestorePreview {
  appId: string;
  plan: RestorePlan;
  /** registry 来源（网络来源名：github-api / raw / jsdelivr / aibox-im） */
  registrySource: string;
  /** registry 声明的白名单（人话展示） */
  dataPaths: string[];
  maxAgeHours: number;
}

/** MANAGE：备份库条目（Rust `BackupRecord`） */
export interface BackupRecord {
  appId: string;
  dir: string;
  createdAt: string;
  createdAtMs: number;
  fileCount: number;
  totalBytes: number;
  /** "v1" = 新格式（可还原）；"legacy" = 旧格式（只能手动恢复）；"unknown" = 没有清单 */
  format: "v1" | "legacy" | "unknown";
  /** v1 + home 指纹一致 + 未超龄 */
  restorable: boolean;
  ageHours: number;
}

/** MANAGE：逐条还原问题（Rust `RestoreIssue`；`code` 是固定枚举，`detail` 只进技术详情） */
export interface RestoreIssue {
  target: string;
  code: string;
  detail: string;
}

/**
 * MANAGE：还原结果（Rust `manage_restore` 返回）。
 *
 * `skipped` / `failed` 是**结构化逐条问题**（`RestoreIssue[]`）→ UI 才能给「人话原因」；
 * `detail`（技术细节）只进折叠区。
 *
 * `preservedDir` = 被覆盖的旧数据保全目录（`<backup_root>/pre-restore-<ts>/<appId>`）——
 * **需要人工清理**（AiBOX 不自动删旧凭据）。
 */
export interface ManageRestoreResult {
  restored: number;
  restoredPaths?: string[];
  skipped?: RestoreIssue[];
  failed?: RestoreIssue[];
  preservedDir?: string;
}

/** MANAGE：已装清单条目（Rust manage_manifest_list 返回） */
export interface ManifestEntry {
  appId: string;
  version?: string;
  installedAt?: number;
  /** 本机安装/升级完成次数（旧条目无此字段 → 省略；不假装 0） */
  installs?: number;
}

/** DownloadTask（download_start payload；appId/sizeBytes/skipChannels 为可选扩展字段） */
export interface DownloadTask {
  id: string;
  channels: { type: string; url: string }[];
  sha256: string;
  /** 校验方式（bytes=字节 sha256；content=gzip 内层内容摘要——源码归档用） */
  hashMode?: "bytes" | "content";
  destName: string;
  /** 所属应用 id（任务日志子目录 ~/.aibox/logs/<app>/） */
  appId?: string;
  /** registry 包级期望字节数（通道无关；截断检测用） */
  sizeBytes?: number;
  /** 换源重发：跳过的通道类型（如 ["PROXY"]） */
  skipChannels?: string[];
}
/** ExecTask.kind（Rust ExecKind::parse 白名单） */
export type ExecKind = "nsis-silent" | "npm-prefix" | "script";
/** 任务日志读取结果（`task_log_read`；`path` 为空 = 无日志 → 面板空态，不报错） */
export interface TaskLogRead {
  path: string;
  lines: string[];
}

/** ExecTask（exec_install payload；appId 为可选扩展字段，任务日志用） */
/** 应用签名 / 公证状态（Rust `appsig::SignatureInfo`；`unknown` 不会返回给前端） */
/** `path_exists` 的单条结果（原始路径 + 是否存在）。 */
export interface PathStatus {
  path: string;
  exists: boolean;
}

export interface SignatureInfo {
  /** `.app` 包路径（探测命令里解析不到时为 null） */
  bundle: string | null;
  state: "notarized" | "developerid" | "adhoc" | "unsigned" | "unknown";
  /** 签名主体（如 `Developer ID Application: Foo Inc. (TEAMID)`） */
  authority?: string | null;
  /** spctl/codesign 原文（只进技术细节） */
  detail: string;
}

export interface ExecTask {
  id: string;
  kind: ExecKind;
  exe: string;
  args: string[];
  cwd?: string;
  probe?: ProbeSpec;
  appId?: string;
  /** 本包 registry `requires.python` 原文 → Rust 按约束挑 python 目录注入 PATH（无/脏 → 取最高可跑） */
  requiresPython?: string;
  /** 本包 registry `requires.node` 原文（同上，挑 node 目录） */
  requiresNode?: string;
}
/** ProbeSpec（probe_run payload；requires 同 ExecTask，探测子进程 PATH 同口径注入） */
export interface ProbeSpec {
  cmd: string;
  expect: string;
  requiresPython?: string;
  requiresNode?: string;
}
/** net_probe 行（Rust NetProbeRow，camelCase） */
export interface NetProbeRow {
  resource: string;
  channel: string;
  name: string;
  url: string;
  ok: boolean;
  ttfbMs: number;
  status?: number;
  error?: string;
  rank: number;
}
export interface DiagReportItem {
  /** 'D0'..'D4'（冻结） */
  item: string;
  status: "ok" | "warn" | "fail";
  summary: { en: string; "zh-CN": string };
  detail?: string;
  timestampMs: number;
  fixes?: string[]; // 'R1'|'R2'|'R3'
}
export interface DiagReport {
  schema?: string;
  generatedAtMs?: number;
  items: DiagReportItem[];
}
export interface VerifyInput {
  /** 冻结：provider 联合 + 可选字段 */
  provider: ProviderId;
  apiKey?: string;
  model?: string;
  baseUrl?: string;
}
export interface ConfigWriteInput {
  /** appId 必填，其余可选（缺省用 registry configTarget 展开） */
  appId: string;
  provider: ProviderId;
  apiKey?: string;
  baseUrl?: string;
  model?: string;
}
export interface ConfigWriteResult {
  backupPath: string;
  ok: boolean;
  mergedKeys?: string[];
}
export interface UpdateInfo {
  hasUpdate: boolean;
  version?: string;
  url?: string;
}
/** `check_app_updates` 行（Rust AppUpdateRow，camelCase） */
export interface AppUpdateRow {
  appId: string;
  installed?: string;
  latest?: string;
  hasUpdate: boolean;
}
/** 开机自启状态（autostart_get / autostart_set 返回） */
export interface AutostartState {
  enabled: boolean;
  /** 最近一次注册失败原因（人话提示由 i18n 提供，这里仅详情） */
  error?: string;
}
/** 后台预下载开关（prefetch_get / prefetch_set 返回；settings.json prefetch.enabled） */
export interface PrefetchState {
  enabled: boolean;
}
/** 后台预下载结果（prefetch_start 返回；前端零 UI，只作日志/调试） */
export interface PrefetchOutcome {
  appId: string;
  /** downloaded | cached | busy | disabled | no-package | failed | cancelled */
  status: string;
  detail?: string;
}
/** 自动更新档位（settings.json `update.auto`；默认 install） */
export type SelfUpdateAuto = "install" | "download" | "off";

/**
 * 下载源顺序（settings.json `update.source`；默认 auto）。
 * GitHub 在部分网络不可达 → `mirror`（镜像优先，仍以 GitHub 摘要校验）；
 * 镜像出问题时用 `github`（只走直连）。
 */
export type SelfUpdateSource = "auto" | "mirror" | "github";

/** Release 安装包（GitHub `assets[]`；sha256 来自 `digest` 字段） */
export interface SelfUpdateAsset {
  name: string;
  url: string;
  size: number;
  sha256?: string;
}

/** 已暂存（下好 + 校验通过）的新版本（`~/.aibox/updates/<version>/ready.json`） */
export interface StagedRelease {
  version: string;
  fileName: string;
  path: string;
  sha256: string;
  size: number;
  stagedAtMs: number;
}

/**
 * 上次更新留下的提示（回滚 / 替换失败）。
 * **后端读完即删** —— 这个对象只能被取到一次，前端存下来给设置页用。
 */
export interface SelfUpdateNotice {
  /**
   * `rollback`（新版本启动失败已回退）
   * | `apply-failed`（替换失败）
   * | `downgraded`（一键退回上一版成功）
   * | `downgrade-failed`（退回失败，已换回原版本）
   */
  kind: string;
  version: string;
  /** 人话原因（Rust 侧给，可能含路径） */
  reason: string;
  atMs: number;
}

/**
 * 本机保留的「上一版」（D1 版本回退的数据来源）。
 *
 * 只在**升级成功那一刻**写入（把本该删掉的旧安装搬进 `~/.aibox/updates/versions/`），
 * 本机只留 1 份；回退成功后即被消耗掉。
 */
export interface RollbackSnapshot {
  /** 可回退到的版本（已去 `v` 前缀） */
  version: string;
  /** 快照本体绝对路径（`.app` 目录 / `.exe` 文件） */
  path: string;
  adapter: "exe" | "app-bundle";
  /** 字节数（目录 = 递归总和） */
  size: number;
  /** 从哪个版本退下来的（= 快照创建时刚装上的新版本） */
  fromVersion: string;
  createdAtMs: number;
}

/** 「刚退掉的那一版」：自动更新不许再装回来，手动重试照旧。 */
export interface RollbackPin {
  version: string;
  atMs: number;
}

/** 自动更新状态（selfupdate_status；纯本地读，无网络） */
export interface SelfUpdateState {
  currentVersion: string;
  auto: SelfUpdateAuto;
  staged?: StagedRelease;
  stagingDir: string;
  /** 下载源顺序（auto = GitHub 优先 → 镜像） */
  source: SelfUpdateSource;
  /** 当前暂存版本被「替换/启动失败」自动封禁的原因（有值 → 这版自动安装已暂停） */
  stagedBlocked?: string;
  /** 上次更新留下的提示（读完即删；与 `selfupdate_notice` 同一个槽） */
  notice?: SelfUpdateNotice;
  /** 本机保留的上一版（没有 → 从没在本机升级过，或快照已消耗） */
  rollback?: RollbackSnapshot;
  /** 刚被用户退掉的那一版（只挡自动安装；手动「重启并更新」仍可重试） */
  pinned?: RollbackPin;
}

/** 一次「重启并更新」的结果（selfupdate_apply） */
export interface ApplyOutcome {
  /** handed-off（已交给帮助进程，App 会退出）| no-staged | failed */
  status: string;
  version?: string;
  /** 失败的人话原因（status=failed/no-staged 时给） */
  detail?: string;
}

/** 一次检查结果（selfupdate_check；5min 缓存） */
export interface SelfUpdateCheck {
  currentVersion: string;
  latestVersion: string;
  hasUpdate: boolean;
  asset?: SelfUpdateAsset;
  releaseUrl?: string;
}

/** 一次暂存结果（selfupdate_stage） */
export interface StageOutcome {
  /** staged | cached | disabled | busy | no-update | no-asset | failed */
  status: string;
  version?: string;
  path?: string;
  detail?: string;
}

/** 托盘文案同步（前端 i18n 后下发；Rust 只展示） */
export interface TraySync {
  tooltip: string;
  firstLabel: string;
  firstAction: "open" | "download";
  checkLabel: string;
  quitLabel: string;
  /** 角标数字（Windows 托盘图标旁；空 = 不显示） */
  badge?: string;
  /** 待办项：已装应用可升级（count=0 → 不显示） */
  pendingUpdatesLabel?: string;
  pendingUpdatesCount?: number;
  /** 待办项：目录新上 */
  pendingNewLabel?: string;
  pendingNewCount?: number;
  /** 待办项：本体有新版 */
  pendingCoreLabel?: string;
  pendingCoreCount?: number;
  /** 最近安装的应用（托盘右键直接装，不用进主界面） */
  recent?: { id: string; label: string }[];
}

/** 旧版 IPC 计数条目，仅保留类型兼容。 */
export interface AppStat {
  views: number;
  installs: number;
}
/** 旧版 `stats_fetch` 返回类型。统计停用后固定返回 `{ apps: {} }`。 */
export interface StatsPayload {
  apps: Record<string, AppStat>;
  updatedAt?: string;
}

/* ── 事件总线 ── */
export type AiboxEvent =
  | { event: "download_progress"; payload: { jobId: string; done: number; total: number; channel: string } }
  | { event: "task_phase"; payload: { taskId: string; phase: string } }
  | { event: "channel_switched"; payload: { from: string; to: string; reason: string } }
  | { event: "log_line"; payload: { text: string } }
  | { event: "selfupdate_progress"; payload: { downloaded: number; total?: number } }
  | {
      event: "download_finished";
      payload: {
        ok: boolean;
        jobId?: string;
        code?: string;
        /** 人话原因（Rust 侧 CoreError.human；界面直接展示，用户才知道到底为什么） */
        human?: string;
        bytes?: number;
        channel?: string;
        sha256?: string;
      };
    }
  | {
      event: "tray_action";
      payload: {
        /** open=显示窗口；check=检查更新；quit=退出；download=下载新版；
         *  updates/newapps/core = 托盘待办项（已装可升级 / 目录上新 / 本体新版） */
        action: "open" | "check" | "quit" | "download" | "updates" | "newapps" | "core";
      };
    };

type Handler = (e: AiboxEvent) => void;
const handlers = new Set<Handler>();

/** 订阅事件（返回退订函数） */
export function onEvent(h: Handler): () => void {
  handlers.add(h);
  return () => handlers.delete(h);
}

/** mock/测试推入事件 */
export function emitEvent(e: AiboxEvent): void {
  for (const h of [...handlers]) h(e);
}

// mock 定时器/测试辅助经此推事件（避免 mock.ts ↔ client.ts 循环导入）
globalThis.__aiboxEmit = emitEvent;

declare global {
  var __aiboxEmit: ((e: AiboxEvent) => void) | undefined;
}

async function invoke<T>(cmd: string, args?: unknown): Promise<T> {
  if (isMock()) return mockDispatch<T>(cmd, args);
  const { invoke: tauriInvoke } = await import("@tauri-apps/api/core");
  return tauriInvoke<T>(cmd, args as Record<string, unknown> | undefined);
}

function mockDispatch<T>(cmd: string, a?: unknown): T {
  const args = (a ?? {}) as Record<string, unknown>;
  switch (cmd) {
    case "scan_system":
      return mockScanSystem() as T;
    case "registry_index":
      return mockRegistryIndex() as T;
    case "registry_app":
      return mockRegistryApp(String(args.id ?? "openclaw")) as T;
    case "net_region":
      return mockNetRegion() as T;
    case "net_region_set":
      return mockNetRegionSet(String(args?.v ?? "auto")) as T;
    case "net_probe":
      return mockNetProbe() as T;
    case "netdoctor_run":
      return mockNetdoctorRun() as T;
    case "download_start":
      return mockDownloadStart(a as DownloadTask) as T;
    case "download_cancel":
      return mockDownloadCancel(String(args.jobId ?? "")) as T;
    case "verify_sha256":
      return mockVerifySha256(String(args.path ?? "")) as T;
    case "exec_install":
      return mockExecInstall(a as ExecTask) as T;
    case "probe_run":
      return mockProbeRun(a as ProbeSpec) as T;
    case "config_write":
      return mockConfigWrite(a as ConfigWriteInput) as T;
    case "verify_send":
      return mockVerifySend(a as VerifyInput) as T;
    case "diag_export":
      return mockDiagExport() as T;
    case "app_signature":
      // mock（浏览器预览）不跑真实 spctl：一律 null = 不提示，避免假数据带进截图
      return null as T;
    case "save_plan":
      return "~/.aibox/cache/last-plan.json" as T;
    case "update_check":
      return mockUpdateCheck() as T;
    case "check_app_updates":
      return mockCheckAppUpdates() as T;
    case "stats_fetch":
      return { apps: {} } satisfies StatsPayload as T;
    case "track_install":
      return undefined as T;
    case "install_record":
      return "~/.aibox/install-manifest.json" as T;
    case "manage_backup":
      // mock：调用方传的就是解析后的清单（resolveDataPaths），这里不再二次解析
      return mockManageBackup(
        String((a as { appId?: string })?.appId ?? ""),
        ((a as { dataPaths?: string[] })?.dataPaths ?? []) as string[],
      ) as T;
    case "manage_remove":
      return mockManageRemove();
    case "manage_backup_list":
      return mockManageBackupList() as T;
    case "manage_preserved_list":
      return [] as T;
    case "manage_preserved_reveal":
      throw { code: "PRESERVED_REVEAL_FAILED", human: "The browser cannot open the system file manager" };
    case "manage_restore_preview":
      return mockManageRestorePreview(
        String((a as { backupDir?: string })?.backupDir ?? ""),
        String((a as { appId?: string })?.appId ?? ""),
      ) as T;
    case "manage_restore":
      return mockManageRestore(
        String((a as { backupDir?: string })?.backupDir ?? ""),
        String((a as { appId?: string })?.appId ?? ""),
        String((a as { planDigest?: string })?.planDigest ?? ""),
      ) as T;
    case "manage_manifest_list":
      return mockManageManifestList() as T;
    case "tray_sync":
      return undefined as T;
    case "app_quit":
      return undefined as T;
    case "board_cache_get":
      return null as T;
    case "board_cache_set":
      return undefined as T;
    case "ui_lang_get":
      return mockUiLangGet() as T;
    case "ui_lang_set":
      return mockUiLangSet(String(args.lang ?? "")) as T;
    case "autostart_get":
      return mockAutostartGet() as T;
    case "autostart_set":
      return mockAutostartSet(Boolean(args.enabled)) as T;
    case "prefetch_get":
      return mockPrefetchGet() as T;
    case "prefetch_set":
      return mockPrefetchSet(Boolean(args.enabled)) as T;
    case "prefetch_start":
      return mockPrefetchStart(String(args.appId ?? "")) as T;
    case "reveal_dir":
      return undefined as T;
    case "path_exists":
      // 浏览器预览：没有真实文件系统 → 全部当作存在（自检卡显示「都在」）
      return ((args.paths as string[] | undefined) ?? []).map((p) => ({ path: p, exists: true })) as T;
    case "selfupdate_status":
      return mockSelfUpdateStatus() as T;
    case "selfupdate_auto_set":
      return mockSelfUpdateAutoSet(String(args.mode ?? "install") as SelfUpdateAuto) as T;
    case "selfupdate_check":
      return mockSelfUpdateCheck() as T;
    case "selfupdate_stage":
      return mockSelfUpdateStage() as T;
    case "selfupdate_apply":
    case "selfupdate_idle_apply":
      return mockSelfUpdateApply() as T;
    case "selfupdate_rollback":
      return mockSelfUpdateRollback() as T;
    case "selfupdate_notice":
      return mockSelfUpdateNotice() as T;
    case "selfupdate_source_set":
      return mockSelfUpdateSourceSet(String(args.source ?? "auto") as SelfUpdateSource) as T;
    case "license_state":
    case "license_refresh":
    case "license_gate_refresh":
      return mockLicenseState() as T;
    case "license_activate":
      return mockLicenseActivate(String(args.code ?? "")) as T;
    case "license_restore":
      return mockLicenseRestore() as T;
    case "license_purchase_config":
      return mockLicensePurchaseConfig() as T;
    case "license_purchase_start":
      return mockLicensePurchaseStart(String(args.os ?? ""), String(args.appVersion ?? "")) as T;
    case "license_order_status":
      return mockLicenseOrderStatus(String(args.reference ?? "")) as T;
    case "license_adopt_token":
      return mockLicenseAdoptToken(String(args.code ?? ""), String(args.token ?? "")) as T;
    case "locales_load":
      return mockLocalesLoad(String(args?.lang ?? "en")) as T;
    case "task_log_read":
      return mockTaskLogRead(
        args.appId == null ? undefined : String(args.appId),
        args.task == null ? undefined : String(args.task),
      ) as T;
    default:
      throw new Error(`unknown command: ${cmd}`);
  }
}

/* ── 对外 API ── */
export const api = {
  scanSystem: () => invoke<ScanReport>("scan_system"),
  registryIndex: (force?: boolean) => invoke<AppIndex>("registry_index", { force }),
  registryApp: (id: string) => invoke<AppManifest>("registry_app", { id }),
  netRegion: () => invoke<NetRegionResult>("net_region"),
  netRegionSet: (v: "auto" | "cn" | "global") => invoke<void>("net_region_set", { v }),
  /** 「使用系统代理」开关（默认开；Windows 读 WinINET 注册表，免提权只读） */
  netUseSystemProxyGet: () => invoke<boolean>("net_use_system_proxy_get"),
  netUseSystemProxySet: (enabled: boolean) =>
    invoke<boolean>("net_use_system_proxy_set", { enabled }),
  /**
   * UI 语言（`~/.aibox/settings.json` → `ui.lang`）：进备份/诊断，换机后语言跟着走。
   * 未设置 → `null`（前端回落到 localStorage / navigator）。
   */
  uiLangGet: () => invoke<string | null>("ui_lang_get"),
  uiLangSet: (lang: string) => invoke<void>("ui_lang_set", { lang }),
  /**
   * 系统首选 UI 语言（原始串，如 `zh-CN`；读不到 → `""`）。
   * 用户没显式选过语言时用它：WebView 的 `navigator.languages` 是浏览器进程的语言，
   * 中文 Windows 上实测恒 `en-US` → 不能当系统语言用。
   */
  uiLangSystem: () => invoke<string>("ui_lang_system"),
  netProbe: () => invoke<NetProbeRow[]>("net_probe"),
  netdoctorRun: (items?: string[]) => invoke<DiagReport>("netdoctor_run", { items }),
  downloadStart: (task: DownloadTask) => invoke<string>("download_start", task),
  downloadCancel: (jobId: string) => invoke<void>("download_cancel", { jobId }),
  verifySha256: (path: string, expected: string) =>
    invoke<boolean>("verify_sha256", { path, expected }),
  /** gzip 内层内容摘要校验（源码归档：外层 gzip 会漂移，内层稳定） */
  verifyGzInnerSha256: (path: string, expected: string) =>
    invoke<boolean>("verify_gz_inner_sha256", { path, expected }),
  /** 取消正在运行的安装进程（后端杀掉子进程并回报 cancelled） */
  execCancel: (taskId: string) => invoke<void>("exec_cancel", { taskId }),
  execInstall: (task: ExecTask) =>
    invoke<{ code: number; out: string; cancelled?: boolean }>("exec_install", task),
  probeRun: (spec: ProbeSpec) => invoke<{ version: string | null }>("probe_run", spec),
  configWrite: (input: ConfigWriteInput) =>
    invoke<ConfigWriteResult>("config_write", input),
  verifySend: (input: VerifyInput) =>
    invoke<{ ok: boolean; text?: string; error?: string; errorCode?: string }>("verify_send", input),
  diagExport: () => invoke<string>("diag_export"),
  /**
   * 应用签名 / 公证状态（macOS）。入参是 registry `install.probe.cmd`——
   * Rust 从命令里取出 `.app` 路径再问 spctl/codesign；非 macOS / 查不出 → null。
   */
  appSignature: (cmd?: string | null) =>
    invoke<SignatureInfo | null>("app_signature", { cmd: cmd ?? null }),
  /** 写入最后计划到 ~/.aibox/cache/last-plan.json（诊断包收录） */
  savePlan: (plan: unknown) => invoke<string>("save_plan", { plan }),
  /** 打开目录（让用户看见「装到哪了」）——路径里的 ~ 由 Rust 侧展开 */
  revealDir: (path: string) => invoke<void>("reveal_dir", { path }),
  /** 路径存在性（升级后自检；只回是/否，不读内容） */
  pathExists: (paths: string[]) => invoke<PathStatus[]>("path_exists", { paths }),
  updateCheck: () => invoke<UpdateInfo>("update_check"),
  /** 已装应用更新检查（Rust 读 install-manifest + 拉 registry 比对；4h 缓存门控在 TS） */
  checkAppUpdates: () => invoke<AppUpdateRow[]>("check_app_updates"),
  /** @deprecated 旧版统计 IPC 兼容，返回空表。 */
  statsFetch: () => invoke<StatsPayload>("stats_fetch"),
  /** @deprecated 旧版统计 IPC 兼容，无操作。 */
  trackInstall: (appId: string) => invoke<void>("track_install", { appId }),
  /** 安装完成登记 install-manifest（任务全部完成后调用） */
  installRecord: (appId: string, version?: string) =>
    invoke<string>("install_record", { appId, version }),
  /** MANAGE：备份 dataPaths → ~/.aibox/backup/<ts>/<appId>/（只碰声明路径） */
  manageBackup: (appId: string, dataPaths: string[]) =>
    invoke<ManageBackupResult>("manage_backup", { appId, dataPaths }),
  /** MANAGE：卸载（backupFirst 自动备份 → 白名单删除；backup=false 仅风险卡二次确认后传） */
  /**
   * 从备份还原（破坏性：会覆盖升级后的新文件；界面需显式确认）。
   *
   * **白名单不再由前端传入**：`manage_restore` 由 Rust 自己联网复校 registry 取得
   * （本地缓存可被投毒 → 白名单可能被换成 `~/.ssh`）。旧签名带 `dataPaths` 会参数校验失败。
   *
   * `planDigest` = 预览拿到的计划摘要；Rust 执行前会重算并比对，
   * 不一致 → `RESTORE_PLAN_CHANGED`（**不写任何东西**）。
   */
  manageRestore: (backupDir: string, appId: string, planDigest: string) =>
    invoke<ManageRestoreResult>("manage_restore", { backupDir, appId, planDigest }),
  /** MANAGE：本机备份库列表（Rust manage_backup_list；含旧格式标记） */
  manageBackupList: () => invoke<BackupRecord[]>("manage_backup_list"),
  managePreservedList: () => invoke<string[]>("manage_preserved_list"),
  managePreservedReveal: (dirName: string) => invoke<void>("manage_preserved_reveal", { dirName }),
  /** MANAGE：还原预览（**不写任何东西**；Rust manage_restore_preview） */
  manageRestorePreview: (backupDir: string, appId: string) =>
    invoke<RestorePreview>("manage_restore_preview", { backupDir, appId }),
  manageRemove: (input: {
    appId: string;
    residualPaths: string[];
    dataPaths: string[];
    steps: string[];
    backup?: boolean;
  }) => invoke<ManageRemoveResult>("manage_remove", input),
  /** MANAGE：已装清单 [{appId, version?, installedAt?}] */
  manageManifestList: () => invoke<ManifestEntry[]>("manage_manifest_list"),
  /** 托盘文案同步（tooltip + 菜单项 + 首项动作） */
  traySync: (ui: TraySync) => invoke<void>("tray_sync", { ui }),
  /** 退出（真正结束进程） */
  appQuit: (busy = false) => invoke<void>("app_quit", { busy }),
  /** 公告/广告本地缓存（`~/.aibox/board.json` 原始 JSON 文本；无 → null） */
  boardCacheGet: () => invoke<string | null>("board_cache_get"),
  boardCacheSet: (text: string) => invoke<void>("board_cache_set", { text }),
  autostartGet: () => invoke<AutostartState>("autostart_get"),
  /** 即时生效；失败返回 error（设置页人话提示） */
  autostartSet: (enabled: boolean) => invoke<AutostartState>("autostart_set", { enabled }),
  /** 后台预下载开关（settings.json prefetch.enabled；缺省开） */
  prefetchGet: () => invoke<PrefetchState>("prefetch_get"),
  prefetchSet: (enabled: boolean) => invoke<PrefetchState>("prefetch_set", { enabled }),
  /** 空闲预下载主安装包（常驻 IDLE + 有新版时顺序调；静默，无 UI 事件） */
  prefetchStart: (appId: string) => invoke<PrefetchOutcome>("prefetch_start", { appId }),
  /** 自动更新状态（设置页「更新」区块首屏） */
  selfUpdateStatus: () => invoke<SelfUpdateState>("selfupdate_status"),
  /** 写自动更新档位（install | download | off；未知值 Rust 侧拒绝） */
  selfUpdateAutoSet: (mode: SelfUpdateAuto) =>
    invoke<SelfUpdateState>("selfupdate_auto_set", { mode }),
  /** 检查是否有新版（双源：aibox.im 代理优先 → GitHub 直连；5min 缓存） */
  selfUpdateCheck: (force?: boolean) =>
    invoke<SelfUpdateCheck>("selfupdate_check", { force }),
  /** 下载 + 校验 + 暂存（不自我替换；校验不过即丢弃） */
  selfUpdateStage: () => invoke<StageOutcome>("selfupdate_stage"),
  /** 写下载源顺序（auto | mirror | github；未知值 Rust 侧拒绝） */
  selfUpdateSourceSet: (source: SelfUpdateSource) =>
    invoke<SelfUpdateState>("selfupdate_source_set", { source }),
  /**
   * 重启并更新（阶段 2）：把已校验的暂存版本交给帮助进程 → **App 约 400ms 后自己退出**，
   * 帮助进程换完文件再重新拉起（启动校验不过会自动回滚）。
   * 用户主动点不受「该版本被自动封禁」限制（Rust 侧会先清封禁记录）。
   */
  selfUpdateApply: () => invoke<ApplyOutcome>("selfupdate_apply"),
  /**
   * 一键退回上一版：把本机保留的旧版交给帮助进程 → **App 约 400ms 后自己退出**，
   * 帮助进程换完文件重启旧版（旧版起不来会自动换回当前版本并留提示）。
   * 不联网：来源只有 `~/.aibox/updates/versions/` 里那一份快照。
   */
  selfUpdateRollback: () => invoke<ApplyOutcome>("selfupdate_rollback"),
  /** 空闲静默升级（不弹窗口、失败静默）：只有前端判定「用户很久没动了」才调 */
  selfUpdateIdleApply: () => invoke<ApplyOutcome>("selfupdate_idle_apply"),
  /** 取走「上次更新留下的提示」（回滚/替换失败）；读完即删 → 只能取一次 */
  selfUpdateNotice: () => invoke<SelfUpdateNotice | null>("selfupdate_notice"),
  /**
   * 邀请码激活状态（只读）。**Rust 只回码末 4 位 + 指紋前 8 位**，
   * 不回完整码、也不回完整设备指紋 —— 屏幕上没必要展示，也就不该传过来。
   */
  licenseState: () => invoke<LicenseView>("license_state"),
  /** 用邀请码激活（必须联网成功一次；失败 → `LICENSE_*` 机器码） */
  licenseActivate: (code: string, os: string, appVersion: string) =>
    invoke<LicenseView>("license_activate", { code, os, appVersion }),
  /** 「這台機器以前啟用過」：按设备指紋找回已绑定的码（重装免码） */
  licenseRestore: () => invoke<LicenseView>("license_restore"),
  /** 只读回读状态（**不发校验请求**：连点不该把服务端限速打满） */
  licenseRefresh: () => invoke<LicenseView>("license_refresh"),
  /**
   * 拉一次服务端总闸（「没有激活码就不能用」）并回读最新状态。
   *
   * 为什么单独一个命令：`license_state` 只读本地文件（不联网），总闸是**远程**开关，
   * 必须由 Rust 侧拉一次 `/api/license/config-status` 再落盘。失败 → 用上次已知值
   * （离线全新安装不该被锁死）。启动一次 + 每 6 小时一次，不用更密。
   */
  licenseGateRefresh: () => invoke<LicenseView>("license_gate_refresh"),
  /** 「线上购买开不开卖」（公开只读；未激活页据此决定按钮能不能点） */
  licensePurchaseConfig: () => invoke<PurchaseConfigView>("license_purchase_config"),
  /** 建一张支付单（返回**付款页面**链接，客户端渲染成二维码） */
  licensePurchaseStart: (os: string, appVersion: string) =>
    invoke<PurchaseOrderView>("license_purchase_start", { os, appVersion }),
  /** 查单（界面每 3 秒轮一次；`paid` 时带回邀请码） */
  licenseOrderStatus: (reference: string) =>
    invoke<OrderStatusView>("license_order_status", { reference }),
  /** 用服务端发的令牌完成本机启用（付完款后的最后一步；验签不过就报错） */
  licenseAdoptToken: (code: string, token: string, payload?: string) =>
    invoke<LicenseView>("license_adopt_token", { code, token, payload }),
  localesLoad: (lang: string) => invoke<Record<string, string>>("locales_load", { lang }),
  /**
   * 读任务日志尾部（「查看日志」面板的数据源 = 磁盘 `~/.aibox/logs/<app>/…log`）。
   * 无匹配日志 → `{path: "", lines: []}`（空态，不报错）；4KB 展示窗口在 Rust 侧截好。
   */
  taskLogRead: (appId?: string, task?: string) =>
    invoke<TaskLogRead>("task_log_read", { appId, task }),
};

/** mock 模式下让测试/开发手动推进下载进度 */
export const testHooks = { mockDownloadProgress, mockEvents };
