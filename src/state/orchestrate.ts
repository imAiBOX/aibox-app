/**
 * EXECUTE 四阶段编排。
 *
 * - deps 全注入（api / dispatch / onEvent / sleep / persistence），单测用 fake api 驱动真分支。
 * - mode="real"：download_start → 等终态（log_line 冻结格式，见 CONTRACT-AUDIT）→
 *   verify_sha256 → exec_install → probe_run → TASK_DONE + 快照 → 下一任务 → ALL_DONE。
 * - mode="mock"：保持行为（阶段定时器 + 场景注入 net_dead/hash_mismatch）作为回落。
 * - 失败 → ERROR{code, messageKey, taskId}（E1 连败由 App 既有 effect 触发）；
 *   stop() 中止循环并取消在途下载（不派发 ERROR，由调用方决定）。
 */
import { isMock, type AiboxEvent, type DownloadTask, type ExecTask, type ProbeSpec } from "../net/client";
import i18n from "../i18n";
import { cacheFileName, versionSatisfies } from "./plan";
import type { Event, SessionSnapshot, Task } from "./types";

/* ── 错误码 → 人话 i18n key（ErrorOverlay t(messageKey)） ── */
/**
 * **精确码**（必须整串相等才匹配）。
 *
 * 为什么单独一档：前缀匹配会把 `VERIFY_HTTP_4010` 认成 `VERIFY_HTTP_401`
 * （HTTP 状态码目前只有 3 位，但这是「靠运气」而不是「靠规则」）。
 * 独立审计 2026-11-20 REJECT-2 即此条。
 */
const EXACT_CODES: Record<string, string> = {
  NET_ALL_CHANNELS_DEAD: "err.netDead",
  NET_HASH_MISMATCH: "err.hashMismatch",
  HASH_MISMATCH: "err.hashMismatch",
  USER_CANCELLED: "err.cancelled",
  SCAN_FAILED: "err.scanFailed",
  // registry 拉取：拒绝类错误与「网络不通」必须分开说。
  // REGISTRY_MISMATCH = ≥2 源可达但内容互不一致（防篡改，拒绝一切降级）；
  // REGISTRY_INTEGRITY = GitHub API blob sha1 校验失败（同样拒绝降级）。
  // 这两个都不是「网络问题」，让用户去检查网络是误导（且重试不会变好）。
  REGISTRY_MISMATCH: "err.registryMismatch",
  REGISTRY_INTEGRITY: "err.registryIntegrity",
  // 单源可达 → 无法交叉核对（S2 严格性），也算「不是纯网络问题」。
  REGISTRY_SINGLE_SOURCE: "err.registrySingleSource",
  // 配置写入（C5）：「原文件读不懂」与「系统写不进去」要分开说，
  // 前者必须告诉用户「原文件没被动过」，后者要指向权限/磁盘。
  CONFIG_PARSE: "err.configParse",
  CONFIG_NO_VALUES: "err.configNoValues",
  // AiBOX 还不会写这个应用的配置格式（YAML/TOML/SQLite…）→
  // 必须明确告诉用户「原文件没被改动」+ 给手动教程入口
  CONFIG_FORMAT_UNSUPPORTED: "err.configUnsupported",
  CONFIG_CATALOG_UNVERIFIED: "err.configCatalogUnverified",
  // 模板要求命中已有条目（如 continue 的 models[]），但用户还没建 → 说清怎么办
  CONFIG_NO_TARGET: "err.configNoTarget",
  // VERIFY_ 精确码（模型测试）；下载期的 SHA 校验码也在此档，
  // 因为 VERIFY_ 前缀被两个流程共用（见 PREFIX_CODES 说明）。
  VERIFY_FILE_MISSING: "err.downloadFailed",
  VERIFY_HTTP_401: "err.verifyKey",
  VERIFY_HTTP_403: "err.verifyKey",
  VERIFY_NET_FAIL: "err.verifyNet",
  VERIFY_EMPTY_TEXT: "err.verifyWeak",
  VERIFY_NO_KEY: "err.verifyNoKey",
  VERIFY_UNSUPPORTED_PROVIDER: "err.verifyUnsupported",
  VERIFY_BAD_RESPONSE: "err.verifyBadResponse",
  // 阶段超时（界面不该无限静默）
  VERIFY_STALLED: "err.verifyStalled",
  INSTALL_STALLED: "err.installStalled",
  PROBE_STALLED: "err.probeStalled",
  PROBE_WRONG_VERSION: "err.wrongVersion",
  PROBE_VERSION_UNCONFIRMED: "err.versionUnconfirmed",
  TASK_TARGET_MISSING: "err.targetMissing",
  // 未啟用（命令层闸门）：必须指向「输入邀请码」而不是让用户猜
  // （`state/license.ts` 的 `LICENSE_ERROR_KEYS` 是同一份映射的另一半）
  LICENSE_REQUIRED: "license.errRequired",
};

/**
 * **前缀码**（`code === prefix` 或 `code.startsWith(prefix)`）。
 *
 * VERIFY_ 前缀被两个流程共用：下载期的 SHA 校验（VERIFY_FILE_MISSING）与
 * 模型测试（VERIFY_HTTP_ 前缀、VERIFY_NET_FAIL 等）。精确码已在上档先行处理，
 * 这里的 `VERIFY_` 兜底只会命中「下载期」的未知码。
 */
const PREFIX_CODES: Array<[prefix: string, key: string]> = [
  ["REGISTRY_", "err.registry"],
  ["CONFIG_", "err.configFailed"],
  ["IO_ERROR", "err.configIo"],
  ["VERIFY_HTTP_", "err.verifyFailed"],
  ["VERIFY_", "err.downloadFailed"],
  ["EXEC_", "err.execFailed"],
  ["PROBE_", "err.probeFailed"],
  ["DOWNLOAD_", "err.downloadFailed"],
  ["NET_", "err.downloadFailed"],
];

/**
 * 阶段超时上限（毫秒）。
 *
 * **为什么需要**：下载阶段有停滞看门狗（无事件 180s），但 verify / install / probe
 * 三段**没有** —— Rust 侧 exec 超时是 15 分钟，这段时间界面完全静止，
 * 用户只会以为「卡死了」然后去点取消，把好端端的安装搅黄。
 */
export const PHASE_TIMEOUTS = {
  verify: 180_000,
  install: 16 * 60_000,
  probe: 60_000,
} as const;

/** 阶段看门狗只提示，绝不把仍在运行的后端命令判为已停止。 */
async function watchPhase<T>(p: Promise<T>, ms: number, notice: () => void): Promise<T> {
  const timer = setTimeout(notice, ms);
  try {
    return await p;
  } finally {
    clearTimeout(timer);
  }
}

export function messageKeyForCode(code: string): string {
  const exact = EXACT_CODES[code];
  if (exact) return exact;
  for (const [prefix, key] of PREFIX_CODES) {
    if (code === prefix || code.startsWith(prefix)) return key;
  }
  return "err.generic";
}

/**
 * 下载类错误（有「另一个源」可换 → 展示「换个下载源」按钮）：
 * `NET_*` / `DOWNLOAD_*` / 哈希不符。扫描、配置、执行类错误不适用。
 *
 * 例外：`NET_ALL_CHANNELS_DEAD`（**所有**源都超时）——此时「换个源」已经无源可换，
 * 人话提示也已写明「检查网络后重试」；再摆一个「换个下载源」按钮只会让用户白等一轮超时。
 */
export function canSwitchSource(code: string): boolean {
  if (code === "NET_ALL_CHANNELS_DEAD") return false;
  return (
    code.startsWith("NET_") ||
    code.startsWith("DOWNLOAD_") ||
    code.includes("HASH_MISMATCH")
  );
}

/** Rust commands.rs 下载终态 log_line（冻结格式；审计确认） */
const DL_OK = /^download ok:/;
const DL_FAILED = /^download failed \[([A-Z0-9_]+)\]/;
const DL_CANCELLED = /^download cancelled/;
const DL_PANIC = /^download panicked/;


export interface ExecuteApi {
  downloadStart(task: DownloadTask): Promise<string>;
  downloadCancel(jobId: string): Promise<void>;
  verifySha256(path: string, expected: string): Promise<boolean>;
  /** gzip 内层内容摘要校验（源码归档：外层 gzip 会漂移，内层内容稳定） */
  verifyGzInnerSha256?(path: string, expected: string): Promise<boolean>;
  execInstall(task: ExecTask): Promise<{ code: number; out: string; cancelled?: boolean }>;
  /** 取消正在运行的安装进程（后端杀掉子进程并回报「已取消」） */
  execCancel?(taskId: string): Promise<void>;
  probeRun(spec: ProbeSpec): Promise<{ version: string | null }>;
}

export interface ExecuteDeps {
  mode: "mock" | "real";
  api: ExecuteApi;
  dispatch: (e: Event) => void;
  onEvent: (h: (e: AiboxEvent) => void) => () => void;
  sleep: (ms: number) => Promise<void>;
  /** mock 场景开关（仅 mock 分支读取） */
  scenario: () => string;
  saveSnapshot: (snap: SessionSnapshot) => Promise<void>;
  now: () => number;
  /** 下载无任何事件超过该时长 → DOWNLOAD_STALLED（默认 3 分钟） */
  stallMs?: number;
  /** 「换个下载源」：消费一次性跳过通道列表（取后清空；缺省 = 无跳过） */
  takeSkipChannels?: () => string[];
  /** 阶段超时（ms；缺省用 PHASE_TIMEOUTS；测试可注入小值） */
  phaseTimeouts?: Partial<{ verify: number; install: number; probe: number }>;
  onPhaseSlow?: (taskId: string, phase: "verify" | "install" | "probe") => void;
}

export interface ExecuteContext {
  appId: string | null;
  upgradeMode?: boolean;
  /** 进入 EXECUTE 时的任务快照（done/skipped 跳过 = 断点续装语义） */
  tasks: Task[];
}

export interface ExecuteHandle {
  /** 中止循环 + 取消在途下载；不派发 ERROR（调用方负责语义） */
  stop(): void;
  promise: Promise<void>;
}

type RunResult = "done" | "stopped" | "error";

/** GitHub tags may have a release prefix. Compare full versions, including suffixes. */
function normalizeVersion(value?: string): string | undefined {
  const version = value?.trim().replace(/^(?:rust-)?v/, "");
  return version && /^[0-9]+(?:\.[0-9]+)+(?:[-+][0-9A-Za-z.+-]+)?$/.test(version) ? version : undefined;
}

/** 安装产物路径：内容寻址（`<sha256><ext>`，与 Rust download 落盘同构） */
function downloadPath(destName: string, sha256: string): string {
  return `~/.aibox/cache/downloads/${cacheFileName(destName, sha256)}`;
}

/**
 * 等一次下载的终态（成功/失败/取消/停滞）。
 * 订阅先于 download_start，避免终态 log 先于订阅到达。
 */
function waitDownload(
  deps: ExecuteDeps,
  state: { stopped: boolean; lastEventAt: number; abortWait: (() => void) | null },
): Promise<{ ok: true } | { ok: false; code: string }> {
  return new Promise((resolve) => {
    let settled = false;
    const finish = (r: { ok: true } | { ok: false; code: string }) => {
      if (settled) return;
      settled = true;
      off();
      clearInterval(watchdog);
      if (state.abortWait === abort) state.abortWait = null;
      resolve(r);
    };
    const abort = () => finish({ ok: false, code: "USER_CANCELLED" });
    state.abortWait = abort;
    const off = deps.onEvent((e) => {
      if (state.stopped) return finish({ ok: false, code: "USER_CANCELLED" });
      if (e.event === "download_progress" || e.event === "log_line") {
        state.lastEventAt = deps.now();
      }
      // 结构化终态优先（download_finished）；log_line 正则保留为旧版/回退兼容
      if (e.event === "download_finished") {
        const p = e.payload as { ok?: boolean; code?: string };
        return p.ok ? finish({ ok: true }) : finish({ ok: false, code: p.code ?? "DOWNLOAD_FAILED" });
      }
      if (e.event !== "log_line") return;
      const t = e.payload.text;
      if (DL_OK.test(t)) return finish({ ok: true });
      const m = t.match(DL_FAILED);
      if (m) return finish({ ok: false, code: m[1] });
      if (DL_PANIC.test(t)) return finish({ ok: false, code: "DOWNLOAD_PANIC" });
      if (DL_CANCELLED.test(t)) return finish({ ok: false, code: "USER_CANCELLED" });
    });
    const stallMs = deps.stallMs ?? 180_000;
    const watchdog = setInterval(() => {
      if (state.stopped) return finish({ ok: false, code: "USER_CANCELLED" });
      if (deps.now() - state.lastEventAt >= stallMs) {
        return finish({ ok: false, code: "DOWNLOAD_STALLED" });
      }
    }, Math.min(stallMs, 1000));
  });
}

export function startExecute(deps: ExecuteDeps, ctx: ExecuteContext): ExecuteHandle {
  const state = {
    stopped: false,
    jobId: null as string | null,
    /** 当前执行中的任务 id（取消时用于停掉安装进程） */
    taskId: null as string | null,
    lastEventAt: deps.now(),
    abortWait: null as (() => void) | null,
  };

  const stop = () => {
    state.stopped = true;
    // 打断在途下载等待（否则 promise 悬挂）
    state.abortWait?.();
    const j = state.jobId;
    state.jobId = null;
    if (j) void deps.api.downloadCancel(j).catch(() => undefined);
    // **安装进程也要停**：前端停止编排 ≠ 后台安装器退出。
    // 不停的话，用户取消后立刻重试 → 两个安装器并发覆盖同一批文件。
    const running = state.taskId;
    if (running) void deps.api.execCancel?.(running).catch(() => undefined);
  };

  const fail = (code: string, taskId?: string, human?: string | null): RunResult => {
    if (state.stopped) return "stopped";
    deps.dispatch({
      type: "ERROR",
      code,
      messageKey: messageKeyForCode(code),
      ...(taskId ? { taskId } : {}),
      // 人话原因（Rust 已算好，如「这个软件需要管理员权限」）——
      // 旧版只给一句笼统的「安装失败」，用户完全不知道下一步该做什么。
      ...(human ? { human } : {}),
    });
    return "error";
  };

  const snapshot = async (doneIds: string[], installedIds: string[] = []) => {
    await deps
      .saveSnapshot({
        appId: ctx.appId ?? "",
        doneTaskIds: doneIds,
        ...(installedIds.length ? { installedTaskIds: installedIds } : {}),
        ...(ctx.upgradeMode ? { upgradeMode: true } : {}),
        savedAt: deps.now(),
      })
      .catch(() => undefined);
  };

  /* ── mock 回落：阶段定时器 + 场景注入（行为原样保留） ── */
  const runTaskMock = async (task: Task, doneIds: string[]): Promise<RunResult> => {
    const phases = ["download", "verify", "install", "probe"] as const;
    for (const phase of phases) {
      if (state.stopped) return "stopped";
      const sc = deps.scenario();
      if (sc === "net_dead" && phase === "download") {
        return fail("NET_ALL_CHANNELS_DEAD", task.id);
      }
      if (sc === "hash_mismatch" && phase === "verify") {
        return fail("HASH_MISMATCH", task.id);
      }
      deps.dispatch({ type: "TASK_PHASE", taskId: task.id, phase });
      await deps.sleep(180);
    }
    if (state.stopped) return "stopped";
    deps.dispatch({ type: "TASK_DONE", taskId: task.id, probeStatus: "mock" });
    doneIds.push(task.id);
    await snapshot(doneIds);
    return "done";
  };

  const verifyTask = async (task: Task, doneIds: string[], installedIds: string[] = []): Promise<RunResult> => {
    void installedIds;
    if (state.stopped) return "stopped";
    deps.dispatch({ type: "TASK_PHASE", taskId: task.id, phase: "probe" });
    let actualVersion: string | undefined;
    let probeStatus: Task["probeStatus"] = "unconfirmed";
    if (task.role === "target" && !task.spec?.probe) {
      return fail("PROBE_VERSION_UNCONFIRMED", task.id);
    }
    if (task.spec?.probe) {
      try {
        const probe = await watchPhase(
          deps.api.probeRun(task.spec.probe),
          deps.phaseTimeouts?.probe ?? PHASE_TIMEOUTS.probe,
          () => { if (!state.stopped) deps.onPhaseSlow?.(task.id, "probe"); },
        );
        if (probe.version === null) probeStatus = "present";
        else if (normalizeVersion(probe.version)) {
          actualVersion = probe.version.trim();
          probeStatus = "version";
        }
      } catch (e) {
        return fail(errCode(e, "PROBE_MISMATCH"), task.id, errorHumanOf(e));
      }
    }
    if (state.stopped) return "stopped";
    if (task.role === "target") {
      const actual = normalizeVersion(actualVersion);
      const expected = normalizeVersion(task.version);
      const catalog = normalizeVersion(task.catalogVersion);
      const mismatch = actual && (!expected || actual !== expected || (ctx.upgradeMode && actual !== catalog));
      // 存在性探测（probeStatus="present"：expect 为 installed/True 的结构检查，不产版本号）
      // 在**常规安装**里就是这类应用（macOS .app 等）能给出的全部证据 → 放行；
      // 升级模式默认仍要真实版本（证明换成了新版），但 presence 类应用（goose 等）读不出版本——
      // **下载 sha256 已验 + 安装器成功退出 + 装后存在性复证**是它们能给出的全部证据 → 同样放行，
      // 界面按「版本待核实」如实展示（s7.versionUnavailable）。
      const presenceAccepted =
        probeStatus === "present" && (!ctx.upgradeMode || task.installerSucceeded);
      if ((!actual && !presenceAccepted) || mismatch || (ctx.upgradeMode && !actual && !presenceAccepted)) {
        deps.dispatch({ type: "TASK_PROBED", taskId: task.id, actualVersion, probeStatus });
        return fail(mismatch ? "PROBE_WRONG_VERSION" : "PROBE_VERSION_UNCONFIRMED", task.id, mismatch
          ? `${task.name}: ${actualVersion} → ${ctx.upgradeMode ? task.catalogVersion ?? task.version : task.version}`
          : undefined);
      }
    }
    deps.dispatch({ type: "TASK_DONE", taskId: task.id, actualVersion, probeStatus });
    doneIds.push(task.id);
    await snapshot(doneIds);
    return "done";
  };

  /* ── 真分支：事件驱动四阶段 ── */
  const runTaskReal = async (task: Task, doneIds: string[]): Promise<RunResult> => {
    const spec = task.spec;
    if (!spec) return fail("TASK_NO_SPEC", task.id);
    if (task.installerSucceeded) return verifyTask(task, doneIds, [task.id]);

    // 1) download（「换个下载源」→ 一次性 skipChannels 重发）
    deps.dispatch({ type: "TASK_PHASE", taskId: task.id, phase: "download" });
    const skip = deps.takeSkipChannels?.() ?? [];
    const waiter = waitDownload(deps, state);
    try {
      state.jobId = await deps.api.downloadStart({
        ...spec.download,
        ...(skip.length > 0 ? { skipChannels: skip } : {}),
      });
    } catch (e) {
      return fail(errCode(e, "DOWNLOAD_START_FAILED"), task.id, errorHumanOf(e));
    }
    const outcome = await waiter;
    state.jobId = null;
    if (state.stopped) return "stopped";
    if (!outcome.ok) {
      if (outcome.code === "USER_CANCELLED") return "stopped";
      return fail(outcome.code, task.id);
    }

    // 2) verify（SHA256 零豁免，S1）
    if (state.stopped) return "stopped";
    deps.dispatch({ type: "TASK_PHASE", taskId: task.id, phase: "verify" });
    let verified: boolean;
    try {
      const dlPath = downloadPath(spec.download.destName, spec.download.sha256);
      const verifyP =
        spec.download.hashMode === "content" && deps.api.verifyGzInnerSha256
          ? deps.api.verifyGzInnerSha256(dlPath, spec.download.sha256)
          : deps.api.verifySha256(dlPath, spec.download.sha256);
      const verifyR = await watchPhase(
        verifyP,
        deps.phaseTimeouts?.verify ?? PHASE_TIMEOUTS.verify,
        () => { if (!state.stopped) deps.onPhaseSlow?.(task.id, "verify"); },
      );
      verified = verifyR;
    } catch (e) {
      return fail(errCode(e, "VERIFY_FAILED"), task.id, errorHumanOf(e));
    }
    if (!verified) return fail("HASH_MISMATCH", task.id);

    // 3) install（静默、零提权；exit≠0 → EXEC_FAILED）
    if (state.stopped) return "stopped";
    state.taskId = task.id;
    deps.dispatch({ type: "TASK_PHASE", taskId: task.id, phase: "install" });
    let exit: { code: number; out: string; cancelled?: boolean };
    try {
      const r = await watchPhase(
        deps.api.execInstall(spec.exec),
        deps.phaseTimeouts?.install ?? PHASE_TIMEOUTS.install,
        () => { if (!state.stopped) deps.onPhaseSlow?.(task.id, "install"); },
      );
      exit = r;
    } catch (e) {
      return fail(errCode(e, "EXEC_SPAWN_FAILED"), task.id, errorHumanOf(e, task.pythonPrereq, task.vscodePrereq, task.nodePrereq));
    }
    state.taskId = null;
    // 后端确认「是被取消的」→ 不是失败，是用户取消（前端已停编排）
    if (exit.cancelled) return "stopped";
    if (exit.code !== 0) {
      // 安装输出里的前提失败（Python / VS Code CLI）→ 人话 + 下一步（原始报错仍完整留在任务日志）
      const human =
        pythonGuidanceOf(exit.out, task.pythonPrereq) ??
        vscodeGuidanceOf(exit.out, task.vscodePrereq) ??
        nodeGuidanceOf(exit.out, task.nodePrereq);
      return fail(`EXEC_EXIT_${exit.code}`, task.id, human);
    }

    // Durable boundary: installer succeeded. Persist before probing so probe-only retry
    // survives both an error transition and application restart without repeating exec.
    task = { ...task, installerSucceeded: true };
    deps.dispatch({ type: "TASK_INSTALLER_SUCCEEDED", taskId: task.id });
    await snapshot(doneIds, [...new Set([...ctx.tasks.filter((t) => t.installerSucceeded).map((t) => t.id), task.id])]);
    return verifyTask(task, doneIds, [task.id]);
  };

  const promise = (async (): Promise<void> => {
    const mustReprobe = (task: Task) => task.installerSucceeded || (task.role === "target" && task.status === "done" && !task.probeStatus);
    if (ctx.tasks.length === 0) {
      // 竞态自愈：计划确认页的按钮不等 PLAN_READY 就能点 → 空队列进 EXECUTE。
      // 不报错，回 PLAN 等注入（pendingBegin → 计划就绪后自动续跑）；
      // 「计划已生成却无任务」的真·空计划由 reducer 在 PLAN_FALLBACK 里转原错误。
      // （入口检查同步执行，stop() 不可能先于本分支）
      deps.dispatch({ type: "PLAN_FALLBACK" });
      return;
    }
    if (ctx.tasks.some((t) => t.role) && ctx.tasks.filter((t) => t.role === "target").length !== 1) {
      fail("TASK_TARGET_MISSING");
      return;
    }
    if (deps.mode === "real") {
      const target = ctx.tasks.find((t) => t.role === "target");
      if (target && !target.spec?.probe) {
        fail("PROBE_VERSION_UNCONFIRMED", target.id);
        return;
      }
    }
    const doneIds = ctx.tasks
      .filter((t) => t.status === "done" && !mustReprobe(t))
      .map((t) => t.id);
    for (const task of ctx.tasks) {
      if (state.stopped) return;
      if (mustReprobe(task) && deps.mode === "real") {
        if (await verifyTask(task, doneIds, task.installerSucceeded ? [task.id] : []) !== "done") return;
        continue;
      }
      if (task.status === "done" || task.status === "skipped") continue;
      const result =
        deps.mode === "mock" ? await runTaskMock(task, doneIds) : await runTaskReal(task, doneIds);
      if (result !== "done") return;
    }
    if (state.stopped) return;
    deps.dispatch({ type: "ALL_DONE" });
  })();

  return { stop, promise };
}

/** Tauri invoke reject / Error → 机器可读 code */
function errCode(e: unknown, fallback: string): string {
  return errorCodeOf(e, fallback);
}

/** Python 前提上下文（PLAN 注入 `task.pythonPrereq`：registry requires.python + 本机检测） */
export interface PythonPrereq {
  required: string;
  detected?: string;
}

/** 安装输出里的 Python 前提失败模式（pip / 安装脚本 preflight / 命令不存在） */
const PY_DIFFERENT = /requires a different Python:\s*([0-9][0-9.]*)\s*not in\s*'([^']+)'/;
const PY_PREFLIGHT = /python3?\s*(?:>=|>)\s*([0-9][0-9.]*)\s*required/i;
const PY_NOT_FOUND = /python3?\s+(?:not found|is not recognized)/i;
const PY_NO_DIST = /No matching distribution found/i;

/**
 * 安装失败输出 → **复用装前提示同一条 i18n 文案**（人话 + 下一步）。
 *
 * - 不吞证据：原始报错完整留在任务日志，这里只是在错误弹层补一句人话；
 * - 只在任务声明了 `requires.python` 时兜底：`No matching distribution` 自己
 *   不带版本信息，不声明就无从判断，乱猜会误导用户；
 * - 版本明明满足还报「找不到发行版」→ 多半是网络/平台原因，不硬说成版本问题。
 */
export function pythonGuidanceOf(out: string, prereq?: PythonPrereq | null): string | null {
  if (!prereq) return null;
  let required: string | undefined;
  let detected: string | undefined;

  const different = out.match(PY_DIFFERENT);
  if (different) {
    detected = different[1]; // 报错自带实际版本（工具说的比我们扫的准）
    required = different[2];
  }
  if (!required) {
    const preflight = out.match(PY_PREFLIGHT);
    if (preflight) required = `>=${preflight[1]}`;
  }
  if (!required && PY_NOT_FOUND.test(out)) required = prereq.required;
  if (!required && PY_NO_DIST.test(out)) {
    if (prereq.detected && versionSatisfies(prereq.detected, prereq.required)) return null;
    required = prereq.required;
  }
  if (!required) return null;
  if (!detected) detected = prereq.detected;

  return detected
    ? i18n.t("python.need", { req: required, det: detected })
    : i18n.t("python.missing", { req: required });
}

/** VS Code 前提上下文（PLAN 注入 `task.vscodePrereq`：registry requires.vscode + 本机检测） */
export interface VscodePrereq {
  required: string;
  detected?: string;
}

/** 安装输出里的 VS Code CLI 失败模式（unix / Windows cmd / PowerShell 三种「命令不存在」） */
const VS_NOT_FOUND =
  /code:\s*command not found|is not recognized as (?:an internal or external command|the name of a cmdlet)/i;
/** 引擎不兼容（VS Code 自己的报错：Unable to install extension … not compatible with VS Code 'X.Y.Z'，X.Y.Z = 本机版本） */
const VS_INCOMPATIBLE = /not compatible with VS Code '([0-9][0-9.]*)'/;

/**
 * 安装失败输出 → **复用装前提示同一条 i18n 文案**（人话 + 下一步）。
 *
 * - 不吞证据：原始报错完整留在任务日志，这里只在错误弹层补一句人话；
 * - 只在任务声明了 `requires.vscode` 时兜底（否则乱猜会把别的失败说成 VS Code 问题）；
 * - `code` 不在 PATH（macOS 未跑 shell command / Windows 未入 PATH）→ 一律给「缺失」文案：
 *   此时扫到的版本也帮不上忙，用户需要的是「怎么把 code 弄进 PATH」。
 */
export function vscodeGuidanceOf(out: string, prereq?: VscodePrereq | null): string | null {
  if (!prereq) return null;
  const incompatible = out.match(VS_INCOMPATIBLE);
  if (incompatible) {
    // 报错自带本机 VS Code 版本（工具说的比我们扫的准）
    return i18n.t("vscode.need", { req: prereq.required, det: incompatible[1] });
  }
  if (VS_NOT_FOUND.test(out)) return i18n.t("vscode.missing", { req: prereq.required });
  return null;
}

/** Node 前提上下文（PLAN 注入 `task.nodePrereq`：registry requires.node + 本机 scan.node） */
export interface NodePrereq {
  required: string;
  detected?: string;
}

/** 安装输出里的 Node 前提失败模式（`node`/`npm`/`npx` 不在 PATH、npm engine 不支持） */
const NODE_NOT_FOUND =
  /\b(?:node|npm|npx)\b[^\n]{0,48}\b(?:not found|is not recognized|No such file or directory)\b/i;
const NODE_ENGINE = /npm ERR!?\s*engine\s+Unsupported|EBADENGINE/i;

/**
 * 安装失败输出 → **复用装前提示同一条 i18n 文案**（人话 + 下一步）。
 *
 * - 不吞证据：原始报错完整留在任务日志，这里只在错误弹层补一句人话；
 * - 只在任务声明了 `requires.node` 时兜底（否则会把别的失败说成 Node 问题）；
 * - 最常见的一类：node/npm 装在用户级安装位（`~/.local/bin`），而 GUI 的 launchd PATH
 *   读不到 → `command not found`。体检扫到过版本就带上检测到的版本，让用户看到机器上
 *   到底有什么，而不是笼统地说「没装」。
 */
export function nodeGuidanceOf(out: string, prereq?: NodePrereq | null): string | null {
  if (!prereq) return null;
  if (!NODE_NOT_FOUND.test(out) && !NODE_ENGINE.test(out)) return null;
  return prereq.detected
    ? i18n.t("node.need", { req: prereq.required, det: prereq.detected })
    : i18n.t("node.missing", { req: prereq.required });
}

/**
 * 取 Rust `CommandError.human`（人话原因）；非结构化错误 → null。
 * 没有 Rust 人话时按已知失败模式给「下一步」（Python / VS Code / Node 前提类，见 `pythonGuidanceOf`）。
 */
export function errorHumanOf(
  e: unknown,
  pythonPrereq?: PythonPrereq | null,
  vscodePrereq?: VscodePrereq | null,
  nodePrereq?: NodePrereq | null,
): string | null {
  if (e && typeof e === "object" && "human" in e && typeof (e as { human: unknown }).human === "string") {
    return (e as { human: string }).human;
  }
  const msg =
    e && typeof e === "object" && "message" in e && typeof (e as { message: unknown }).message === "string"
      ? (e as { message: string }).message
      : "";
  return (
    pythonGuidanceOf(msg, pythonPrereq) ??
    vscodeGuidanceOf(msg, vscodePrereq) ??
    nodeGuidanceOf(msg, nodePrereq)
  );
}

/**
 * 取 Rust `CommandError.code`；非结构化错误 → null（**不臆造** fallback）。
 * 需要「有没有 code」而不是「缺省是什么」时用这个。
 */
export function errorCodeOrNull(e: unknown): string | null {
  if (e && typeof e === "object" && "code" in e && typeof (e as { code: unknown }).code === "string") {
    return (e as { code: string }).code;
  }
  return null;
}

/**
 * Tauri invoke reject 对象（Rust 侧 `CommandError {code, human}`）→ 机器可读 code。
 * 非 Tauri / 非结构化错误 → fallback（前端自行拍一个默认值）。
 */
export function errorCodeOf(e: unknown, fallback: string): string {
  return errorCodeOrNull(e) ?? fallback;
}

/** 便捷构造（App 用真实 api 接线） */
export function realDeps(
  api: ExecuteApi,
  base: Omit<ExecuteDeps, "mode" | "api">,
): ExecuteDeps {
  return { mode: isMock() ? "mock" : "real", api, ...base };
}
