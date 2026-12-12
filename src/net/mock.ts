/**
 * 内存 mock（VITE_AIBOX_MOCK=1）：返回可信假数据，覆盖各状态分支。
 * 场景开关：setMockScenario() 让 UI 单测/开发可切错误路径。
 * 形状 = Rust 实际返回（契约核对后统一）。
 */
import type {
  AppIndex,
  AppManifest,
  AppUpdateRow,
  AutostartState,
  ConfigWriteInput,
  ConfigWriteResult,
  DiagReport,
  DiagReportItem,
  DownloadTask,
  ExecTask,
  NetProbeRow,
  ProbeSpec,
  ScanReport,
  UpdateInfo,
  VerifyInput,
  ManageBackupResult,
  ManageRestoreResult,
  ManifestEntry,
  BackupRecord,
  PlannedEntry,
  RestorePreview,
  PrefetchOutcome,
  PrefetchState,
  TaskLogRead,
  SelfUpdateAuto,
  SelfUpdateSource,
  SelfUpdateState,
  SelfUpdateCheck,
  StageOutcome,
  StagedRelease,
  ApplyOutcome,
  SelfUpdateNotice,
} from "./client";
import type { LicenseView } from "../state/license";
import type { OrderStatusView, PurchaseConfigView, PurchaseOrderView } from "../state/purchase";
import { diffAppUpdates } from "../state/appUpdates";

export type MockScenario =
  | "normal" // 全绿
  | "port_occupied" // S2 有红灯（端口 18789 被占）
  | "disk_low" // 磁盘不足 → PLAN 前 ERROR
  | "hash_mismatch" // C 档：镜像篡改 → EXECUTE ERROR
  | "net_dead" // 全通道挂 → NET_ALL_CHANNELS_DEAD
  | "verify_fail" // VERIFY：模型拒绝（401，非网络因）
  | "verify_net" // VERIFY：网络挂（请求发不出）
  | "verify_weak" // VERIFY：弱判定（ok 但无文本 → TS 侧拒绝）
  | "config_write_fail" // C5：备份失败（如无写权限）
  | "config_parse_fail" // C5：原文件读不懂（CONFIG_PARSE，必须给人话而不是通用失败）
  | "update_available"; // 升级黄条

let scenario: MockScenario = "normal";
export function setMockScenario(s: MockScenario): void {
  scenario = s;
}
export function getMockScenario(): MockScenario {
  return scenario;
}

/** 9 项检查（Rust scan.rs check() 同序）；human 即 i18n key */
function checks(report: {
  disk: "ok" | "warn" | "fail";
  port: "ok" | "warn" | "fail";
  node: "ok" | "warn" | "fail";
  git: "ok" | "warn" | "fail";
}): ScanReport["checks"] {
  const row = (id: string, level: "ok" | "warn" | "fail"): ScanReport["checks"][number] => ({
    id,
    level,
    human: `scan.${id}`,
  });
  return [
    row("os", "ok"),
    row("arch", "ok"),
    row("disk", report.disk),
    row("mem", "ok"),
    row("node", report.node),
    row("git", report.git),
    row("wsl", "warn"),
    row("port", report.port),
    row("installed", "ok"),
  ];
}

/* ── 系统体检 ── */
export function mockScanSystem(): ScanReport {
  const portOk = scenario !== "port_occupied";
  const diskOk = scenario !== "disk_low";
  return {
    os: { platform: "windows", version: "Windows 11 Pro 23H2", arch: "x64" },
    diskFreeGb: diskOk ? 128 : 2.1,
    memTotalGb: 16,
    // node 未装/不满足 runtime（可信常态：SCAN 提示需另装）
    node: { installed: false },
    git: { installed: true, version: "2.56.0" },
    // mock 主机自带 Python 3.11（满足 registry 大多数 requires.python，演示不弹提示）
    python: { installed: true, version: "3.11.9" },
    // mock 主机自带 VS Code 1.101（满足 registry 的 requires.vscode，演示不弹提示）
    vscode: { installed: true, version: "1.101.2" },
    wsl: { installed: false },
    installedApps: [],
    port18789: portOk
      ? { occupied: false }
      : { occupied: true, process: "another-assistant.exe" },
    checks: checks({
      disk: diskOk ? "ok" : "fail",
      port: portOk ? "ok" : "fail",
      node: "fail",
      git: "ok",
    }),
  };
}

/* ── 应用目录 ── */
export function mockRegistryIndex(): AppIndex {
  return {
    registryVersion: "1",
    apps: [
      {
        id: "openclaw",
        name: "OpenClaw",
        tagline: {
          "zh-CN": "把大模型接到你的聊天软件：多渠道 AI 网关",
          en: "Multi-channel AI gateway that plugs LLMs into your messengers",
        },
        difficulty: 3,
        platforms: ["windows", "macos"],
        status: "stable",
      },
      {
        id: "hermes",
        name: "Hermes Agent",
        tagline: {
          "zh-CN": "多智能体编排器，配置更重。",
          en: "Multi-agent orchestrator. Heavier setup.",
        },
        difficulty: 4,
        platforms: ["windows"],
        // 非 stable → S1 徽章「版本核对中」
        status: "beta",
      },
      {
        id: "openclaw-old",
        name: "OpenClaw (旧版)",
        tagline: {
          "zh-CN": "上一版本，保留兼容。",
          en: "Previous release, kept for compatibility.",
        },
        difficulty: 1,
        platforms: ["windows", "macos"],
        status: "stable",
        installedVersion: "0.9.2",
      },
    ],
  };
}

const FAKE_SHA = "0".repeat(64);

/** mock app.json（形状 = registry 真文档；routePlans mock-full 步骤 = 4 任务队列） */
export function mockRegistryApp(id: string): AppManifest {
  void id;
  const pkg = (
    p: string,
    name: string,
    version: string,
    installType: string,
    args: string[],
    probe: { cmd: string; expect: string },
    url: string,
    sizeBytes: number,
  ) => ({
    id: p,
    name,
    version,
    platforms: ["windows", "macos"],
    arch: "any",
    kind: p === "node" || p === "git" ? "runtime" : "app",
    sha256: FAKE_SHA,
    sizeBytes,
    channels: [
      { type: "direct", url, region: "global" },
      { type: "mirror", url: `https://npmmirror.com/${url}`, region: "cn" },
    ],
    install: { type: installType, args, probe },
  });

  return {
    id: "openclaw",
    name: "OpenClaw",
    version: "2026.11.2",
    packages: [
      pkg(
        "node",
        "Node.js LTS",
        "v26.13.0",
        "msi-silent",
        ["/qn", "/norestart"],
        { cmd: "node --version", expect: "^v26\\." },
        "https://nodejs.org/dist/v26.13.0/node-v26.13.0-x64.msi",
        36_000_000,
      ),
      pkg(
        "git",
        "Git",
        "2.56.0",
        "nsis-silent",
        ["/VERYSILENT", "/NORESTART"],
        { cmd: "git --version", expect: "^git version 2\\.56" },
        "https://github.com/git-for-windows/git/releases/download/v2.56.0/Git-64-bit.exe",
        67_000_000,
      ),
      pkg(
        "openclaw",
        "OpenClaw",
        "2026.11.2",
        "npm-prefix",
        ["install", "-g", "openclaw@2026.11.2"],
        { cmd: "openclaw --version", expect: "2026\\.11" },
        "https://registry.npmjs.org/openclaw/-/openclaw-2026.11.2.tgz",
        113_000_000,
      ),
      pkg(
        "hub",
        "OpenClaw Windows Hub",
        "v2026.11.1",
        "nsis-silent",
        ["/S"],
        { cmd: "openclaw --version", expect: "2026\\.11" },
        "https://github.com/openclaw/openclaw-windows-node/releases/download/v2026.11.1/Hub-Setup.exe",
        141_000_000,
      ),
    ],
    // mock 路线：mock-full = 全部 4 步（真 registry 为 nsis-hub / npm-prefix 两步路线）
    routes: { global: ["mock-full"], cn: ["mock-full"] },
    routePlans: {
      "mock-full": {
        label: "Mock full queue",
        target: "openclaw",
        optionalSteps: ["git"],
        steps: ["node", "git", "openclaw", "hub"],
      },
    },
    // C3 keyFormat / C4 recommendedModels 真源兑底（与 aibox-registry app.json 同构）
    maintenance: {
      upgrade: { type: "rerun-dag", notes: "重跑依赖 DAG 覆盖安装" },
      uninstall: {
        steps: [
          "Windows: Settings → Apps → OpenClaw → Uninstall",
          "按 dataPaths 删除配置与对话数据",
        ],
        residualPaths: ["~/.config/openclaw", "~/AppData/Roaming/OpenClaw"],
      },
      dataPaths: ["~/.config/openclaw", "~/AppData/Roaming/OpenClaw"],
      risk: {
        onUninstall:
          "配置与对话历史将被删除，建议先备份 / Configuration and chat history will be deleted — back up first.",
        backupFirst: true,
      },
    },
    modelProviders: {
      openrouter: {
        authType: "api-key",
        keyFormat: "^sk-or-v1-[A-Za-z0-9]{64}$",
        configTarget: "~/.config/openclaw/openclaw.json5",
        configWritable: true,
        configWrite: { format: "json5", fields: [{ path: "models.providers.openrouter.apiKey", value: "<apiKey>" }] },
        getKeyUrl: "https://openrouter.ai/keys",
        recommendedModels: [
          { id: "anthropic/claude-sonnet-4", name: "Claude Sonnet 4", note: "聪明均衡，日常首选", priceHint: "中等" },
          { id: "openai/gpt-5", name: "GPT-5", note: "复杂任务更强", priceHint: "偏高" },
          { id: "google/gemini-2.5-flash", name: "Gemini 2.5 Flash", note: "便宜快速", priceHint: "低" },
        ],
      },
      anthropic: {
        authType: "api-key",
        keyFormat: "^sk-ant-[A-Za-z0-9_-]{40,}$",
        configTarget: "~/.config/openclaw/openclaw.json5",
        configWritable: true,
        configWrite: { format: "json5", fields: [{ path: "models.providers.anthropic.apiKey", value: "<apiKey>" }] },
        getKeyUrl: "https://console.anthropic.com/settings/keys",
        recommendedModels: [
          { id: "claude-sonnet-4-5", name: "Claude Sonnet 4.5", note: "性价比均衡", priceHint: "中等" },
          { id: "claude-haiku-4-5", name: "Claude Haiku 4.5", note: "快而便宜", priceHint: "低" },
        ],
      },
      openai: {
        authType: "api-key",
        keyFormat: "^sk-(proj-)?[A-Za-z0-9_-]{20,}$",
        configTarget: "~/.config/openclaw/openclaw.json5",
        configWritable: true,
        configWrite: { format: "json5", fields: [{ path: "models.providers.openai.apiKey", value: "<apiKey>" }] },
        getKeyUrl: "https://platform.openai.com/api-keys",
        recommendedModels: [
          { id: "gpt-5.1", name: "GPT-5.1", note: "默认推荐", priceHint: "中等" },
          { id: "gpt-5-mini", name: "GPT-5 mini", note: "省预算", priceHint: "低" },
        ],
      },
    },
  };
}

/* ── 网络 ── */
let region: { source: string; effective: "cn" | "global" } = {
  source: "auto",
  effective: "cn",
};
export function mockNetRegion() {
  return region;
}
export function mockNetRegionSet(v: string) {
  region = { source: v, effective: v === "global" ? "global" : "cn" };
}

export function mockNetProbe(): NetProbeRow[] {
  const dead = scenario === "net_dead";
  const row = (resource: string, channel: string, name: string, url: string, ok: boolean, ttfbMs: number, rank: number): NetProbeRow => ({
    resource,
    channel,
    name,
    url,
    ok,
    ttfbMs: ok ? ttfbMs : 0,
    error: ok ? undefined : "connection timed out",
    rank,
  });
  return [
    row("github", "ghfast.top", "GitHub (ghfast proxy)", "https://github.com", !dead, 320, 1),
    row("github", "github.com", "GitHub direct", "https://github.com", !dead, dead ? 0 : 890, 2),
    row("npm", "npmmirror", "npmmirror", "https://registry.npmmirror.com", true, 150, 3),
  ];
}

export function mockNetdoctorRun(): DiagReport {
  const now = Date.now();
  const dead = scenario === "net_dead";
  const row = (
    item: string,
    status: "ok" | "warn" | "fail",
    en: string,
    zh: string,
    fixes: string[] = [],
    detail?: string,
  ): DiagReportItem => ({
    item,
    status,
    summary: { en, "zh-CN": zh },
    detail,
    timestampMs: now,
    fixes,
  });
  return {
    schema: "aibox.diag.v1",
    generatedAtMs: now,
    items: [
      row("D0", "ok", "DNS resolves normally", "DNS 解析正常"),
      row("D1", "ok", "Encrypted DNS works", "加密 DNS 可用"),
      row("D2", "warn", "Proxy detected but not required", "检测到代理但非必需", ["R1"]),
      row("D3", "ok", "Certificates are valid", "证书链有效"),
      row(
        "D4",
        dead ? "fail" : "ok",
        dead ? "No download source reachable" : "Download sources reachable",
        dead ? "下载源全部不可达" : "下载源可达",
        dead ? ["R1", "R2"] : [],
        dead ? "github.com: timeout; ghfast.top: timeout" : undefined,
      ),
    ],
  };
}

/* ── 执行任务 ── */
let jobCounter = 0;
const activeJobs = new Set<string>();
const progressTimers = new Map<string, ReturnType<typeof setInterval>>();

export function mockDownloadStart(task: DownloadTask): string {
  const jobId = `job-${++jobCounter}`;
  activeJobs.add(jobId);
  const taskId = task?.id ?? "task";
  // 模拟 8MB 分段进度：20 步 × 50ms
  let step = 0;
  const total = 8 * 1024 * 1024;
  const timer = setInterval(() => {
    if (!activeJobs.has(jobId)) {
      clearInterval(timer);
      progressTimers.delete(jobId);
      return;
    }
    step += 1;
    const channel = scenario === "net_dead" ? "github.com" : "ghfast.top";
    // 模拟一次「换源」：直连太慢 → 自动改用加速线路（让 mock 模式也能看到人话 toast）
    if (step === 5 && scenario !== "net_dead") {
      globalThis.__aiboxEmit?.({
        event: "channel_switched",
        payload: { from: "github.com", to: "ghfast.top", reason: "slow-channel" },
      });
    }
    globalThis.__aiboxEmit?.({
      event: "download_progress",
      payload: { jobId, done: Math.min(step * 640_000, total), total, channel },
    });
    if (step >= 20) {
      clearInterval(timer);
      progressTimers.delete(jobId);
      activeJobs.delete(jobId);
      globalThis.__aiboxEmit?.({
        event: "log_line",
        payload: { text: `download ok: ${total} bytes via ${channel} (${task?.destName ?? "file"})` },
      });
      globalThis.__aiboxEmit?.({
        event: "download_finished",
        payload: { ok: true, jobId, bytes: total, channel },
      });
      globalThis.__aiboxEmit?.({
        event: "task_phase",
        payload: { taskId, phase: "verify" },
      });
    }
  }, 50);
  progressTimers.set(jobId, timer);
  return jobId;
}

export function mockDownloadCancel(jobId: string): void {
  activeJobs.delete(jobId);
  const t = progressTimers.get(jobId);
  if (t) clearInterval(t);
  progressTimers.delete(jobId);
  globalThis.__aiboxEmit?.({
    event: "log_line",
    payload: { text: "download cancelled (partial kept for resume)" },
  });
  globalThis.__aiboxEmit?.({
    event: "download_finished",
    payload: { ok: false, jobId, code: "USER_CANCELLED" },
  });
}

export function mockVerifySha256(path: string): boolean {
  void path;
  return scenario !== "hash_mismatch";
}

export function mockExecInstall(task: ExecTask): { code: number; out: string } {
  void task;
  if (scenario === "net_dead") return { code: 1, out: "download failed: all channels dead" };
  return { code: 0, out: "installed ok" };
}

export function mockProbeRun(spec: ProbeSpec): { version: string } {
  void spec;
  return { version: "2026.11.2" };
}

/* ── CONFIG / VERIFY ── */
export function mockConfigWrite(input: ConfigWriteInput): ConfigWriteResult {
  // disk_low：磁盘满备份写不进；config_write_fail：无写权限等备份失败
  if (scenario === "disk_low" || scenario === "config_write_fail") {
    return { backupPath: "", ok: false };
  }
  // 坏文件：Rust 抛结构化错误码 → TS 侧必须按码分流（否则用户只看到「写入失败」）
  if (scenario === "config_parse_fail") {
    throw { code: "CONFIG_PARSE", human: "config file is not valid JSON5" };
  }
  void input;
  return {
    backupPath: "C:\\Users\\dev\\.config\\openclaw\\openclaw.json5.bak.20261109-120000",
    ok: true,
    mergedKeys: ["models", "providers"],
  };
}

export function mockVerifySend(input: VerifyInput): {
  ok: boolean;
  text?: string;
  error?: string;
  errorCode?: string;
} {
  void input;
  if (scenario === "verify_fail") {
    // 模型侧拒绝：key 无效（非弱判定——有明确 error）
    return {
      ok: false,
      // 故意带一个 key 回显（真实服务商会在错误体里回显）→ 前端必须脱敏
      error: "VERIFY_HTTP_401: provider rejected key sk-ant-ECHOED1234 (401 unauthorized)",
      errorCode: "VERIFY_HTTP_401",
    };
  }
  if (scenario === "verify_net") {
    // 网络挂：请求根本没发出去
    return {
      ok: false,
      error: "VERIFY_NET_FAIL: network unreachable: connection timed out",
      errorCode: "VERIFY_NET_FAIL",
    };
  }
  if (scenario === "verify_weak") {
    // 弱判定：ok 但无文本 → TS 侧 runVerify 必须拒绝
    return { ok: true };
  }
  return { ok: true, text: "OK", error: undefined };
}

/* ── 诊断 / 更新 / locales ── */
export function mockDiagExport(): string {
  return "C:\\Users\\dev\\Desktop\\aibox-diagnostic-20261109.zip";
}

/** mock 任务日志（形状 = Rust `task_log_read`：磁盘日志真源，面板数据源契约同款） */
export function mockTaskLogRead(appId?: string, task?: string): TaskLogRead {
  const app = appId || "openclaw";
  const t = task || "install";
  return {
    path: `~/.aibox/logs/${app}/2026-11-09-${t}.log`,
    lines: [
      "[2026-11-09T08:00:00Z] download start: dest=… channels=[DIRECT] sizeBytes=1048576",
      "[2026-11-09T08:00:12Z] download finished: ok sha256=ab12…",
      `[2026-11-09T08:00:13Z] exec install: cmd=installer /S → exit 0`,
    ],
  };
}

export function mockUpdateCheck(): UpdateInfo {
  if (scenario === "update_available" || scenario === "normal") {
    // normal 下也给一次可用更新，方便看黄条；测试可用场景开关控制
    return scenario === "update_available"
      ? { hasUpdate: true, version: "0.1.0", url: "https://aibox.im/download" }
      : { hasUpdate: false };
  }
  return { hasUpdate: false };
}

/** 已装应用更新（形状 = Rust check_app_updates；比对逻辑与真分支同款纯函数） */
export function mockCheckAppUpdates(): AppUpdateRow[] {
  return diffAppUpdates(
    [
      { id: "openclaw", version: "2026.11.1" }, // 上游 2026.11.2 → 可升级
      { id: "openclaw-old", version: "0.9.2" }, // 同版本 → 不提醒
    ],
    { openclaw: "2026.11.2", "openclaw-old": "0.9.2" },
  );
}

/* ── MANAGE 维护模式 ── */
export function mockManageBackup(appId: string, dataPaths: string[]): ManageBackupResult {
  const existing = dataPaths.filter(() => true); // mock：声明的都算存在
  if (existing.length === 0) return { backupDir: "", files: [] };
  return {
    backupDir: `C:\\Users\\dev\\.aibox\\backup\\20261113170000\\${appId}`,
    files: existing.map((p) => p.replace(/^~\//, "")),
    skipped: [],
  };
}

export function mockManageRemove(): never {
  throw {
    code: "MANAGE_REMOVE_PAUSED",
    human: "Automatic uninstall is paused. See the manual uninstall guide",
  };
}

/**
 * MANAGE：备份库列表（mock）。
 *
 * 两条：一条 **v1 可还原**（本机、24h 内）+ 一条 **legacy 不可还原**（旧格式 → 只能手动恢复）。
 * mock 只给形状可信的假数据，不代表真实磁盘内容。
 */
export function mockManageBackupList(): BackupRecord[] {
  const now = Date.now();
  return [
    {
      appId: "openclaw",
      dir: "C:\\Users\\dev\\.aibox\\backup\\20261122120000\\openclaw",
      createdAt: new Date(now - 3600_000).toISOString(),
      createdAtMs: now - 3600_000,
      fileCount: 12,
      totalBytes: 4_500_000,
      format: "v1",
      restorable: true,
      ageHours: 1,
    },
    {
      appId: "openclaw-old",
      dir: "C:\\Users\\dev\\.aibox\\backup\\20261001090000\\openclaw-old",
      createdAt: new Date(now - 30 * 24 * 3600_000).toISOString(),
      createdAtMs: now - 30 * 24 * 3600_000,
      fileCount: 0,
      totalBytes: 0,
      format: "legacy",
      restorable: false,
      ageHours: 24 * 30,
    },
  ];
}

/**
 * MANAGE：还原预览（mock）：返回一份**含 3 条 entry** 的假计划。
 *
 * 预览**不写任何东西**（真行为在 Rust 侧）；digest 给一个非空假串（真值由 Rust 算）。
 */
export function mockManageRestorePreview(backupDir: string, appId: string): RestorePreview {
  const app = appId || "openclaw";
  const base = backupDir || `C:\\Users\\dev\\.aibox\\backup\\20261122120000\\${app}`;
  const now = Date.now();
  const entries: PlannedEntry[] = [
    {
      target: `${base}\\data\\config.json5`,
      rel: ".config/openclaw/config.json5",
      payloadRel: "openclaw.json5",
      size: 2048,
      isDir: false,
      exists: true,
      payloadPresent: true,
      sha256: FAKE_SHA,
    },
    {
      target: `${base}\\data\\sessions`,
      rel: ".config/openclaw/sessions",
      payloadRel: "sessions",
      size: 0,
      isDir: true,
      exists: true,
      payloadPresent: true,
      sha256: "",
    },
    {
      target: `${base}\\data\\sessions\\2026-11-21.jsonl`,
      rel: ".config/openclaw/sessions/2026-11-21.jsonl",
      payloadRel: "sessions/2026-11-21.jsonl",
      size: 88_000,
      isDir: false,
      exists: false,
      payloadPresent: true,
      sha256: FAKE_SHA,
    },
  ];
  return {
    appId: app,
    plan: {
      appId: app,
      backupDir: base,
      createdAt: new Date(now - 3600_000).toISOString(),
      createdAtMs: now - 3600_000,
      entries,
      fileCount: 2,
      dirCount: 1,
      totalBytes: 90_048,
      wouldPreserve: 2,
      digest: "mock-plan-digest-0123456789abcdef",
      maxAgeHours: 24,
    },
    registrySource: "github-api",
    dataPaths: ["~/.config/openclaw"],
    maxAgeHours: 24,
  };
}

/**
 * MANAGE：从备份还原（mock）。
 *
 * **不假装写了文件**：mock 模式没有真的备份库可还原，返回「什么都没还原」
 * 并说清原因（`skipped` 里给一条结构化问题：人话原因由 UI 按 `code` 映射，
 * 技术细节在 `detail`）。真行为只在 Rust 侧发生。
 */
export function mockManageRestore(
  backupDir: string,
  appId: string,
  planDigest: string,
): ManageRestoreResult {
  void appId;
  void planDigest;
  return {
    restored: 0,
    restoredPaths: [],
    skipped: [
      {
        target: backupDir || "(unknown)",
        code: "write_failed",
        detail: "mock: 还原未在 mock 模式执行（没有写入任何文件）",
      },
    ],
    failed: [],
  };
}

export function mockManageManifestList(): ManifestEntry[] {
  return [
    { appId: "openclaw", version: "2026.11.1", installedAt: 1791000000000, installs: 2 },
    { appId: "openclaw-old", version: "0.9.2", installedAt: 1790000000000 },
  ];
}

/** 开机自启 mock（内存态，toggle 即时生效） */
let mockAutostart: AutostartState = { enabled: true };
export function mockAutostartGet(): AutostartState {
  return { ...mockAutostart };
}
export function mockAutostartSet(enabled: boolean): AutostartState {
  mockAutostart = { enabled };
  return { ...mockAutostart };
}

/**
 * UI 语言 mock（内存值；真源是 `~/.aibox/settings.json` 的 `ui.lang`）。
 * 测试/开发态用它验证「设置里的语言能覆盖 localStorage」这条 reconcile 链。
 */
let mockUiLang: string | null = null;
export function mockUiLangGet(): string | null {
  return mockUiLang;
}
export function mockUiLangSet(lang: string): void {
  mockUiLang = lang;
}

/** 后台预下载 mock（内存开关；start 恒 busy = 开发态不真下） */
let mockPrefetch: PrefetchState = { enabled: true };
export function mockPrefetchGet(): PrefetchState {
  return { ...mockPrefetch };
}
export function mockPrefetchSet(enabled: boolean): PrefetchState {
  mockPrefetch = { enabled };
  return { ...mockPrefetch };
}
export function mockPrefetchStart(appId: string): PrefetchOutcome {
  return { appId, status: "busy", detail: "mock" };
}

/** 自动更新 mock（内存档位；检查恒「已是最新」= 开发态不真下包） */
let mockSelfUpdateAuto: SelfUpdateAuto = "install";
let mockSelfUpdateSource: SelfUpdateSource = "auto";
let mockSelfUpdateStaged: StagedRelease | undefined;
const MOCK_SELFUPDATE_VERSION = "0.1.44";
export function mockSelfUpdateStatus(): SelfUpdateState {
  return {
    currentVersion: MOCK_SELFUPDATE_VERSION,
    auto: mockSelfUpdateAuto,
    ...(mockSelfUpdateStaged ? { staged: mockSelfUpdateStaged } : {}),
    stagingDir: "~/.aibox/updates",
    source: mockSelfUpdateSource,
    rollback: {
      version: "0.1.43",
      path: "~/.aibox/updates/versions/0.1.43/AiBOX.app",
      adapter: "app-bundle",
      size: 214_958_080,
      fromVersion: MOCK_SELFUPDATE_VERSION,
      createdAtMs: 1_800_000_000_000,
    },
    pinned: { version: MOCK_SELFUPDATE_VERSION, atMs: 1_800_000_000_000 },
  };
}
export function mockSelfUpdateAutoSet(mode: SelfUpdateAuto): SelfUpdateState {
  mockSelfUpdateAuto = mode;
  return mockSelfUpdateStatus();
}
export function mockSelfUpdateSourceSet(source: SelfUpdateSource): SelfUpdateState {
  mockSelfUpdateSource = source;
  return mockSelfUpdateStatus();
}
export function mockSelfUpdateCheck(): SelfUpdateCheck {
  return {
    currentVersion: MOCK_SELFUPDATE_VERSION,
    latestVersion: MOCK_SELFUPDATE_VERSION,
    hasUpdate: false,
  };
}
export function mockSelfUpdateStage(): StageOutcome {
  if (mockSelfUpdateAuto === "off") return { status: "disabled" };
  mockSelfUpdateStaged = {
    version: MOCK_SELFUPDATE_VERSION,
    fileName: `AiBOX-v${MOCK_SELFUPDATE_VERSION}-windows-x64.exe`,
    path: `~/.aibox/updates/${MOCK_SELFUPDATE_VERSION}/AiBOX-v${MOCK_SELFUPDATE_VERSION}-windows-x64.exe`,
    sha256: "0".repeat(64),
    size: 18_942_976,
    stagedAtMs: 1_800_000_000_000,
  };
  return {
    status: "staged",
    version: MOCK_SELFUPDATE_VERSION,
    path: mockSelfUpdateStaged.path,
  };
}

/**
 * 重启并更新 mock：有暂存 → handed-off（真实文件替换只在真 Tauri 发生，
 * 开发态不假装能重启）；没暂存 → no-staged。
 */
export function mockSelfUpdateApply(): ApplyOutcome {
  if (!mockSelfUpdateStaged) return { status: "no-staged" };
  return { status: "handed-off", version: mockSelfUpdateStaged.version };
}

/**
 * 一键退回上一版 mock：开发态恒 failed（没有真快照就不假装能退版）。
 * 真实替换只在真 Tauri + 真快照下发生。
 */
export function mockSelfUpdateRollback(): ApplyOutcome {
  return { status: "failed", detail: "mock: no previous version kept" };
}

/** 上次更新提示 mock：开发态恒 null（不伪造回滚，避免假告警） */
export function mockSelfUpdateNotice(): SelfUpdateNotice | null {
  return null;
}

/* ── 激活码（mock：内存态；重开即未激活）── */

/** 开发态默认**未激活**：细条与「只能查看」的界面才看得见。 */
let mockLicenseCode: string | null = null;

export function mockLicenseState(): LicenseView {
  return {
    active: mockLicenseCode !== null,
    ...(mockLicenseCode ? { codeTail: mockLicenseCode.slice(-4) } : {}),
    deviceHashPrefix: "9f3b2c1a",
    // 完整 ID（64 hex）：mock 用确定的假值，界面/复制按钮才有东西可显示
    deviceId: "9f3b2c1a4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f8",
    ...(mockLicenseCode ? { activatedAt: 1_800_000_000_000 } : {}),
    weakFingerprint: false,
    ...(mockLicenseCode ? { lastVerifiedAtMs: 1_800_000_000_000 } : {}),
    // mock 默认**关闸**（下载即用），细条不出现；要验闸门时改这里
    gateRequired: false,
  };
}

/** mock 激活：只认 `ABCD2345`（演示用），其它按服务端 reason 的机器码失败。 */
export function mockLicenseActivate(code: string): LicenseView {
  const normalized = code.toUpperCase().replace(/[\s\-_]/g, "");
  if (normalized === "ABCD2345") {
    mockLicenseCode = normalized;
    return mockLicenseState();
  }
  if (normalized.length !== 8) {
    throw { code: "LICENSE_BAD_CODE", human: "Activation code must be 8 characters" };
  }
  throw { code: "LICENSE_INVALID_CODE", human: "This activation code does not exist" };
}

/** mock 恢复：同一台机器只认「曾经激活过」。 */
export function mockLicenseRestore(): LicenseView {
  if (mockLicenseCode) return mockLicenseState();
  throw { code: "LICENSE_NOT_BOUND", human: "This device has no activation on record" };
}

/* ── 线上购买（mock：内存单号；`MOCK_PAID_AFTER_POLLS` 次轮询后假装付款成功）── */

/** mock 收银台链接（**不是**真实可付地址；只用于把 UI 走通）。 */
const MOCK_CHECKOUT_URL = "https://pay.aipay.im/checkout/mock-aibox-order";
/** 轮询几次之后算「付了」（开发/单测不用真付钱）。 */
const MOCK_PAID_AFTER_POLLS = 2;

let mockOrderPolls = 0;
let mockOrderReference: string | null = null;

/** mock 配置：默认**未开放**（线上真实开关后才可见主按钮）。 */
export function mockLicensePurchaseConfig(): PurchaseConfigView {
  return { enabled: false, amount: "12.50", asset: "USDT", chainKey: "bsc" };
}

/** mock 建单：已激活 → `already-active`（与服务端同口径）。 */
export function mockLicensePurchaseStart(_os: string, _appVersion: string): PurchaseOrderView {
  if (mockLicenseCode) {
    throw { code: "LICENSE_DEVICE_ALREADY_ACTIVE", human: "This device is already activated" };
  }
  mockOrderPolls = 0;
  mockOrderReference = `ord_mock_${Date.now()}`;
  return {
    reference: mockOrderReference,
    checkoutUrl: MOCK_CHECKOUT_URL,
    amount: "12.50",
    asset: "USDT",
    chainKey: "bsc",
    expiresAt: Date.now() + 30 * 60 * 1000,
  };
}

/** mock 查单：前几次 `pending`，之后 `paid` + 演示码（`ABCD2345`）。 */
export function mockLicenseOrderStatus(reference: string): OrderStatusView {
  if (!mockOrderReference || reference !== mockOrderReference) {
    throw { code: "LICENSE_BAD_REQUEST", human: "Unknown order reference" };
  }
  mockOrderPolls += 1;
  if (mockOrderPolls > MOCK_PAID_AFTER_POLLS) {
    return { status: "paid", code: "ABCD2345", token: "ablt1.mock.payload" };
  }
  return { status: "pending" };
}

/** mock 落令牌：验不过就按服务端同口径报错（演示码的令牌是假的）。 */
export function mockLicenseAdoptToken(code: string, token: string): LicenseView {
  const normalized = code.toUpperCase().replace(/[\s\-_]/g, "");
  if (!token.startsWith("ablt1.")) {
    throw { code: "LICENSE_BAD_TOKEN", human: "License token rejected: malformed" };
  }
  mockLicenseCode = normalized;
  return mockLicenseState();
}

const localesCache: Record<string, Record<string, string>> = {
  en: { "mock.remote.key": "Remote loaded value" },
  "zh-CN": { "mock.remote.key": "远程加载的值" },
};
export function mockLocalesLoad(lang: string): Record<string, string> {
  // 模拟 registry locales 热加载；未知语言抛错 → loader 回落内置 en
  const hit = localesCache[lang];
  if (!hit) throw new Error(`locales not found: ${lang}`);
  return hit;
}

/** 测试直接推进进度的辅助（client.testHooks 暴露） */
export function mockEvents() {
  return activeJobs;
}
export function mockDownloadProgress(jobId: string, done: number, total: number, channel: string) {
  globalThis.__aiboxEmit?.({
    event: "download_progress",
    payload: { jobId, done, total, channel },
  });
}
