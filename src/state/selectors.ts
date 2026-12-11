/**
 * Selector：屏幕映射、进度、导航六态。
 */
import { FLOW, TASK_PHASES, type MachineState, type Plan, type ScanReport, type ScanRow, type Status, type Task } from "./types";

/** 屏幕映射：S1=IDLE … S7=DONE，ERROR=覆盖层 */
export type ScreenId =
  | "S1Idle"
  | "S2Scan"
  | "S3Plan"
  | "S4Execute"
  | "S5Config"
  | "S6Verify"
  | "S7Done";

export function screenFor(status: Status): ScreenId {
  switch (status) {
    case "IDLE":
      return "S1Idle";
    case "SCAN":
      return "S2Scan";
    case "PLAN":
    case "CONFIRM":
      return "S3Plan";
    case "EXECUTE":
      return "S4Execute";
    case "CONFIG":
      return "S5Config";
    case "VERIFY":
      return "S6Verify";
    case "DONE":
      return "S7Done";
    case "ERROR":
      // ERROR 为覆盖层，底层屏幕保持出错前一屏
      return "S4Execute";
  }
}

/** 左侧 64px 导航的六态圆点（IDLE→VERIFY，DONE 归入 VERIFY 之后的完成点） */
export const NAV_STEPS: readonly Status[] = [
  "IDLE",
  "SCAN",
  "PLAN",
  "EXECUTE",
  "CONFIG",
  "VERIFY",
] as const;

/** 当前导航高亮 index（ERROR 时高亮出错前的态；DONE 高亮最后一格） */
export function navIndex(status: Status, errorFrom?: Status): number {
  const effective: Status =
    status === "ERROR" ? (errorFrom ?? "EXECUTE") : status;
  if (effective === "DONE" || effective === "CONFIRM") {
    // CONFIRM 属 PLAN 步；DONE 属 VERIFY 之后的完成态
    return effective === "DONE" ? NAV_STEPS.length - 1 : NAV_STEPS.indexOf("PLAN");
  }
  const i = NAV_STEPS.indexOf(effective);
  return i < 0 ? 0 : i;
}

export function currentTask(s: MachineState): Task | null {
  if (s.status !== "EXECUTE") return null;
  return s.tasks[s.currentTaskIndex] ?? null;
}

export function completedTasks(s: MachineState): Task[] {
  return s.tasks.filter((t) => t.status === "done" || t.status === "skipped");
}

/** EXECUTE 总进度（按阶段粒度：每任务 4 阶段） */
export function progress(s: MachineState): { done: number; total: number; pct: number } {
  const total = s.tasks.length * TASK_PHASES.length;
  if (total === 0) return { done: 0, total: 0, pct: 0 };
  let done = 0;
  for (const t of s.tasks) {
    if (t.status === "done" || t.status === "skipped") {
      done += TASK_PHASES.length;
    } else if (t.status === "running") {
      done += TASK_PHASES.indexOf(t.phase);
    }
  }
  return { done, total, pct: Math.round((done / total) * 100) };
}

/**
 * 结构性失败：**重试必然复现同一失败**的错误码名单。
 *
 * 名单集中在这里而不是散在 UI 里 —— 新增错误码时只需判断一句
 * 「这个码重跑一遍会好吗？」，不会漏掉某个按钮忘了关。
 *
 * - `TASK_TARGET_MISSING`：计划里没有匹配本机系统的包 / 计划本身为空。
 *   计划是从 registry 派生的静态结果，重建计划还是同一个结果。
 * - `PROBE_VERSION_UNCONFIRMED`：该应用 registry 里**没有 probe spec**
 *   （或装后探测拿不到版本证据）。spec 不会因为再跑一遍而出现。
 *
 * 两者都有「关闭，返回」+「导出诊断」出口，不是死胡同 —— 只是不该让用户
 * 点一个必然再失败一次、还要白等一轮下载/安装的按钮。
 */
const NON_RETRYABLE_CODES: ReadonlySet<string> = new Set([
  "TASK_TARGET_MISSING",
  "PROBE_VERSION_UNCONFIRMED",
  // 未啟用：重跑一遍还是同一个拒绝 —— 该做的是去输邀请码，不是重试
  "LICENSE_REQUIRED",
]);

/** 该错误码「再试一次」是否有意义（纯函数，名单见上） */
export function isRetryable(code: string): boolean {
  return !NON_RETRYABLE_CODES.has(code);
}

/** ERROR 覆盖层的三按钮可用性（重试/跳过/导出诊断） */
export function errorActions(s: MachineState): {
  retry: boolean;
  skip: boolean;
  exportDiag: boolean;
  /** 「重试」与「换个下载源」是否该出现（结构性失败两者都不出现） */
  retryable: boolean;
} {
  if (s.status !== "ERROR" || !s.error) {
    return { retry: false, skip: false, exportDiag: false, retryable: false };
  }
  const from = s.error.from;
  const retryable = isRetryable(s.error.code);
  return {
    retry: retryable,
    // SKIP 仅在 EXECUTE 有可跳任务时可用
    skip: from === "EXECUTE" && s.currentTaskIndex < s.tasks.length && s.tasks[s.currentTaskIndex]?.role === "optional",
    exportDiag: true,
    retryable,
  };
}

/**
 * IDLE 底栏主按钮（**自己说明白「先选一个应用」**）。
 *
 * 旧版没选应用时按钮灰着写「开始安装」→ 小白反复点它、点了毫无反应，
 * 也不知道要先点上方卡片。文案与可用性必须自解释。
 */
export function installCta(selectedName: string | null): {
  labelKey: string;
  labelArgs?: { name: string };
  disabled: boolean;
} {
  if (!selectedName) return { labelKey: "btn.startInstallPick", disabled: true };
  return { labelKey: "btn.startInstallNamed", labelArgs: { name: selectedName }, disabled: false };
}

/**
 * CONFIRM 页「开始安装」是否可点。
 *
 * 计划里一个可装包都没有（应用未提供本机系统的安装包）时**绝不能让用户点**：
 * 点了会一路走到 EXECUTE 才炸 `TASK_TARGET_MISSING`（用户已经按下了「开始安装」，
 * 却只收到一个错误弹层）。计划页已有「不支持你的系统」说明卡，这里只需禁用。
 */
export function canBeginInstall(plan: Plan | null): boolean {
  return !!plan && plan.tasks.length > 0;
}

/**
 * ERROR 页「重试」到底重跑什么。
 *
 * - 准备阶段失败（体检/计划还没生成）→ `reprepare`：必须**重新走一遍准备**。
 *   旧版一律 `RETRY` 恢复到出错原态 SCAN，而 SCAN 屏没有任何东西在跑
 *   → 界面永远停在「体检中…」，重试等于没点。
 * - 其余（EXECUTE 等）→ `recover`：恢复出错原态，由 App 的 useEffect 重跑编排。
 */
export function retryIntent(from: Status, hasPlan: boolean): "reprepare" | "recover" {
  if (from === "SCAN") return "reprepare";
  if (from === "PLAN" && !hasPlan) return "reprepare";
  return "recover";
}

/** 是否处于主流程（导航可点）—— ERROR 时底层仍算流程态 */
export function inFlow(status: Status): boolean {
  return FLOW.includes(status) || status === "ERROR";
}

/** 断点续装：是否有可恢复的未完成任务边界 */
export function hasResumableSession(s: MachineState): boolean {
  return s.resume.available && s.resume.prompt && s.resume.snapshot !== null;
}

/**
 * ScanReport → S2 左列行（契约核对：checks 为真源，顶层字段派生 value 列）。
 * hint 仅对存在 `scan.hint.<id>` 语言包的项给出（磁盘/节点/端口/WSL 四项有解释文案）。
 */
const HINT_IDS = new Set(["disk", "node", "port", "wsl"]);

export function scanRows(report: ScanReport | null): ScanRow[] {
  if (!report) return [];
  const v = (id: string): string => {
    switch (id) {
      case "os":
        return `${report.os.platform} ${report.os.version}`;
      case "arch":
        return report.os.arch;
      case "disk":
        return `${report.diskFreeGb} GB`;
      case "mem":
        return `${report.memTotalGb} GB`;
      case "node":
        return report.node.version ?? "—";
      case "git":
        return report.git.version ?? "—";
      case "wsl":
        return report.wsl.installed ? (report.wsl.distros?.join(", ") || "√") : "—";
      case "port":
        return report.port18789.occupied
          ? report.port18789.process || "127.0.0.1:18789"
          : "free";
      case "installed":
        return report.installedApps.length > 0
          ? report.installedApps.map((a) => a.version ?? a.id).join(", ")
          : "—";
      default:
        return "";
    }
  };
  return report.checks.map((c) => ({
    id: c.id,
    labelKey: c.human,
    level: c.level,
    ok: c.level === "ok",
    value: v(c.id),
    ...(HINT_IDS.has(c.id) ? { hintKey: `scan.hint.${c.id}` } : {}),
    // node 不支持的版本：Rust 注入 note（i18n key），作为附加解释
    ...(c.id === "node" && report.node.note ? { noteKey: report.node.note } : {}),
  }));
}

/** S1 侧栏前 5 行（与 S2 同源） */
export function sidebarScanRows(report: ScanReport | null): ScanRow[] {
  return scanRows(report).slice(0, 5);
}
