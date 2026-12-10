/**
 * 安装状态机类型。
 * 本文件与 reducer/selectors 均为纯函数层，不依赖 React / Tauri。
 * 扫描报告 = wire 类型（契约核对统一）。
 */
import type { DownloadTask, ExecTask, ProbeSpec, ScanReport } from "../net/client";

/** 单任务四阶段执行载荷（PLAN 构建时由 registry packages 展开） */
export interface TaskSpec {
  download: DownloadTask;
  exec: ExecTask;
  probe?: ProbeSpec;
  /** 本包声明的 CONFIG 写入目标（registry `packages[].configTarget`）；无 → 用 app 级 */
  configTarget?: string;
  /** 本包声明的数据目录（registry `packages[].dataPaths`）；无 → 用 app 级 */
  dataPaths?: string[];
}

export type { ScanReport };

/** 八态 + ERROR（ERROR 为覆盖层态，不在 FLOW 顺序里） */
export type Status =
  | "IDLE"
  | "SCAN"
  | "PLAN"
  | "CONFIRM"
  | "EXECUTE"
  | "CONFIG"
  | "VERIFY"
  | "DONE"
  | "ERROR";

/** 主流程顺序（左侧 6 步导航用 IDLE→VERIFY，DONE 为终态收尾） */
export const FLOW: readonly Status[] = [
  "IDLE",
  "SCAN",
  "PLAN",
  "CONFIRM",
  "EXECUTE",
  "CONFIG",
  "VERIFY",
  "DONE",
] as const;

/** EXECUTE 单任务四阶段 */
export type TaskPhase = "download" | "verify" | "install" | "probe";
export const TASK_PHASES: readonly TaskPhase[] = [
  "download",
  "verify",
  "install",
  "probe",
] as const;

export type TaskStatus = "pending" | "running" | "done" | "failed" | "skipped";

/** 安装计划中的一个任务（= 一个组件的 下载→校验→安装→探测） */
export interface Task {
  id: string;
  name: string;
  version: string;
  /** 目标应用与必要依赖分开判定；可选依赖失败不阻断目标。 */
  role?: "target" | "required" | "optional";
  /** 实际探测版本；version 仅表示计划/清单版本。 */
  actualVersion?: string;
  catalogVersion?: string;
  probeStatus?: "version" | "present" | "unconfirmed" | "mock";
  phase: TaskPhase;
  status: TaskStatus;
  /** 安装器已成功退出；之后探测失败时重试仅重跑探测。 */
  installerSucceeded?: boolean;
  /** 四阶段执行载荷（PLAN 构建时注入；纯 reducer 测试可缺省） */
  spec?: TaskSpec;
  /**
   * 本包声明的 Python 前提（registry `package.requires.python` + 本机 scan.python）。
   * PLAN 注入 target/required 任务；**只用于提示不用于阻断**（PATH 里没有 ≠ 用户没有）。
   * 失败时（pip/preflight 报 python 类错）据此给「下一步」人话。
   */
  pythonPrereq?: { required: string; detected?: string };
  /**
   * 本包声明的 VS Code 前提（registry `package.requires.vscode` + 本机 scan.vscode）。
   * PLAN 注入 target/required 任务；**只用于提示不用于阻断**（`code` 不在 PATH ≠ 没装 VS Code）。
   * 失败时（`code: command not found` / 扩展装不上）据此给「下一步」人话。
   */
  vscodePrereq?: { required: string; detected?: string };
  /**
   * 本包声明的 Node 前提（registry `package.requires.node` + 本机 scan.node）。
   * PLAN 注入 target/required 任务；**只用于提示不用于阻断**（用户级 node 不在 PATH ≠ 没装）。
   * 失败时（`npm: command not found` / engine Unsupported）据此给「下一步」人话。
   */
  nodePrereq?: { required: string; detected?: string };
}

/** 体检报告左列行（由 ScanReport.checks + 顶层字段派生，S2/S1 侧栏共用） */
export interface ScanRow {
  id: string;
  labelKey: string;
  ok: boolean;
  level: "ok" | "warn" | "fail";
  /** 人话解释（红灯项点击展开，S2 规格） */
  hintKey?: string;
  value?: string;
  /** 附加说明 i18n key（如 node 版本不受支持：scan.node.unsupported） */
  noteKey?: string;
}

/** DAG 节点三色：reuse=已满足(--ok) / install=将安装(--info) / skip=无需(灰) */
export type PlanNodeKind = "target" | "install" | "reuse" | "skip";

export interface PlanNode {
  id: string;
  name: string;
  versionRange: string;
  kind: PlanNodeKind;
  children: string[];
}

export interface Plan {
  appId: string;
  nodes: PlanNode[];
  tasks: Task[];
  /**
   * 本次安装的数据目录（**备份范围 / 完成页「装到哪了」的唯一来源**）。
   * 解析优先级：本平台包的 `packages[].dataPaths` → app 级 `maintenance.dataPaths` → 空。
   * 见 `plan.ts::resolveDataPaths`。
   */
  dataPaths: string[];
  /** 路线（CONFIRM 页明示路线与通道） */
  route: string;
  channel: string;
  /** 占磁盘（MB，**可能带小数**；展示用 `formatDiskMb()` 把 <1 写成「<1」） */
  diskMb: number;
  estMinutes: number;
  /** 区域判定来源（诊断：last-plan.json 里一眼可见当时生效判定） */
  netRegion?: { source: string; effective: "cn" | "global" };
  /**
   * 装前 Python 前提提示（已满足 → 不带此字段）。
   * 计划页一次/应用展示，不在每个 task 重复。
   */
  pythonPrereq?: { required: string; detected?: string };
  /**
   * 装前 VS Code 前提提示（本机已满足 → 不带此字段）。
   * 计划页一次/应用展示，不在每个 task 重复。
   */
  vscodePrereq?: { required: string; detected?: string };
  /**
   * 装前 Node 前提提示（本机已满足 → 不带此字段）。
   * 计划页一次/应用展示，不在每个 task 重复。
   */
  nodePrereq?: { required: string; detected?: string };
  /**
   * 架构回落：本机没有对应架构的包（如 ARM 机器只有 x64 包）→ 用同平台其它架构的包安装。
   * 计划页告知（Windows ARM 走系统模拟、Apple Silicon 需 Rosetta），避免用户看到空白无按钮。
   */
  archFallback?: { requested: string; available: string[] };
}

/** 任意态 → ERROR 携带的人话错误码 */
export interface AppError {
  code: string;
  messageKey: string;
  /** 出错时所在主流程态（RETRY/SKIP/EXPORT_DIAG 恢复用） */
  from: Status;
  taskId?: string;
  /** 人话原因（Rust CoreError.human；如「这个软件需要管理员权限」） */
  human?: string;
}

/** 断点续装快照（EXECUTE 每任务完成持久化） */
export interface SessionSnapshot {
  appId: string;
  doneTaskIds: string[];
  /** 已成功运行安装器但尚未通过探测的任务（持久化后重启也不重复安装）。 */
  installedTaskIds?: string[];
  upgradeMode?: boolean;
  savedAt: number;
}

export interface ResumeState {
  /** 是否检测到未完成会话 */
  available: boolean;
  snapshot: SessionSnapshot | null;
  /** 「继续上次安装？」弹层是否展示 */
  prompt: boolean;
}

export interface MachineState {
  status: Status;
  appId: string | null;
  scan: ScanReport | null;
  plan: Plan | null;
  tasks: Task[];
  currentTaskIndex: number;
  error: AppError | null;
  resume: ResumeState;
  /** CONFIG 已选 provider 路径 id（S5 C1） */
  configPathId: string | null;
  verifyOk: boolean;
  /** 用户在 C5 点了「跳过配置」→ 模型 key 没配（完成页要如实说明） */
  configSkipped: boolean;
  /** 升级流程：装完直接结束，不进「配置 key」步骤（升级不重新配 key） */
  upgradeMode: boolean;
  /**
   * 执行入口任务队列为空（PLAN_READY 竞态窗口）已回 PLAN 等待 → 计划就绪后
   * 自动补「确认→开始安装」（用户/驱动已点过一次，不该让他们再点）。
   * 仅由 PLAN_FALLBACK 置位；BEGIN/BACK/START_INSTALL 清除。
   */
  pendingBegin: boolean;
}

/** 事件契约（签名即文档） */
export type Event =
  | { type: "START_INSTALL" } // IDLE → SCAN
  | { type: "SCAN_DONE"; report: ScanReport } // SCAN → PLAN
  | { type: "PLAN_READY"; plan: Plan } // PLAN 自持（数据注入）
  | { type: "CONFIRM" } // PLAN → CONFIRM
  | { type: "BEGIN" } // CONFIRM → EXECUTE
  | { type: "PLAN_FALLBACK" } // EXECUTE(空队列) → PLAN 等 PLAN_READY（竞态自愈，不报错）
  | { type: "TASK_PHASE"; taskId: string; phase: TaskPhase } // EXECUTE 内推进
  | { type: "TASK_DONE"; taskId: string; actualVersion?: string; probeStatus?: Task["probeStatus"] }
  | { type: "TASK_PROBED"; taskId: string; actualVersion?: string; probeStatus: Task["probeStatus"] }
  | { type: "TASK_INSTALLER_SUCCEEDED"; taskId: string }
  | { type: "ALL_DONE" } // EXECUTE → CONFIG（升级模式 → DONE）
  | { type: "UPGRADE_MODE" } // 标记本次为升级（装完不进配置步骤）
  // CONFIG → VERIFY（pathId="none" → DONE，跳过模型配置）
  // snippet=true → DONE，引导式手动（guidedManual）收尾：key 从来没写进应用，没有可测的东西
  | { type: "CONFIG_WRITTEN"; pathId: string; snippet?: boolean }
  | { type: "VERIFY_OK" } // VERIFY → DONE
  | { type: "SKIP_VERIFY" } // VERIFY → DONE（未验证；用户没 key/不想测时的退出口）
  | { type: "ERROR"; code: string; messageKey: string; taskId?: string; human?: string } // 任意态 → ERROR
  | { type: "RETRY" } // ERROR → 出错原态
  | { type: "SKIP" } // ERROR → 出错原态（跳过失败任务）
  | { type: "EXPORT_DIAG" } // ERROR → 出错原态（导出为副作用）
  | { type: "DISMISS" } // ERROR → IDLE（**放弃并返回**，不重跑任何东西）
  | { type: "CONFIG_SELECT"; pathId: string } // CONFIG 内选路径（不转移状态）
  | { type: "BACK" } // 主流程回退一步（仅 IDLE/SCAN/PLAN 可回）
  | { type: "DETECT_SESSION"; snapshot: SessionSnapshot } // IDLE 检测未完成会话
  | { type: "RESUME_PLAN"; plan: Plan } // 续装前注入重建的计划（冷启动 state.plan=null）
  | { type: "RESUME_SESSION" } // 恢复到 EXECUTE 该任务边界
  | { type: "DISMISS_RESUME" } // 放弃继续
  | { type: "RESTART" }; // DONE → IDLE（再装一个）

export function createInitialState(): MachineState {
  return {
    status: "IDLE",
    appId: null,
    scan: null,
    plan: null,
    tasks: [],
    currentTaskIndex: 0,
    error: null,
    resume: { available: false, snapshot: null, prompt: false },
    configPathId: null,
    verifyOk: false,
    configSkipped: false,
    upgradeMode: false,
    pendingBegin: false,
  };
}
