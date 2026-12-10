/**
 * 状态机 reducer：纯函数，全分支可测。
 *
 * 转移表：
 *   IDLE →(START_INSTALL)→ SCAN →(SCAN_DONE)→ PLAN →(CONFIRM)→ CONFIRM
 *        →(BEGIN)→ EXECUTE →(ALL_DONE)→ CONFIG →(CONFIG_WRITTEN)→ VERIFY
 *        →(VERIFY_OK)→ DONE
 *   任意态 →(ERROR{human_error_code})→ ERROR；ERROR →(RETRY|SKIP|EXPORT_DIAG)→ 出错原态
 *   IDLE 检测未完成会话(DETECT_SESSION) → 弹「继续上次安装？」→ RESUME_SESSION → EXECUTE 边界
 *
 * 不合法事件（当前态不接受）→ 返回原状态（幂等，不抛错）。
 */
import {
  createInitialState,
  type Event,
  type MachineState,
  type Status,
  type Task,
} from "./types";

export { createInitialState };

function setError(
  s: MachineState,
  code: string,
  messageKey: string,
  taskId?: string,
  human?: string,
): MachineState {
  return {
    ...s,
    status: "ERROR",
    error: { code, messageKey, from: s.status, taskId, ...(human ? { human } : {}) },
  };
}

/** 从 ERROR 恢复到出错原态（RETRY/SKIP/EXPORT_DIAG 共用） */
function recover(s: MachineState, opts: { skipFailed?: boolean } = {}): MachineState {
  if (s.status !== "ERROR" || !s.error) return s;
  const from: Status = s.error.from;
  let tasks = s.tasks;
  let idx = s.currentTaskIndex;
  if (opts.skipFailed) {
    if (from !== "EXECUTE" || s.tasks[s.currentTaskIndex]?.role !== "optional" || s.tasks[s.currentTaskIndex]?.status !== "failed") return s;
    tasks = s.tasks.map((t, i) =>
      i === s.currentTaskIndex && t.status === "failed"
        ? { ...t, status: "skipped" as const }
        : t,
    );
    idx = Math.min(s.currentTaskIndex + 1, s.tasks.length);
  }
  return {
    ...s,
    status: from,
    error: null,
    tasks,
    currentTaskIndex: idx,
  };
}

/** 恢复会话：定位到第一个未完成任务的边界（断点续装语义） */
function resumeToExec(
  s: MachineState,
  appId: string,
  doneTaskIds: string[],
  installedTaskIds: string[],
  plan: import("./types").Plan | null,
): MachineState {
  const tasks: Task[] =
    plan && plan.appId === appId
      ? plan.tasks.map((t) =>
          // Legacy snapshots contain IDs only. Re-probe the target instead of trusting
          // an old `done` to prove the currently selected route's version.
          doneTaskIds.includes(t.id)
            ? { ...t, status: "done" as const }
            : installedTaskIds.includes(t.id)
              ? { ...t, installerSucceeded: true, status: "failed" as const }
              : t,
        )
      : s.tasks.map((t) =>
          doneTaskIds.includes(t.id) ? { ...t, status: "done" as const } : installedTaskIds.includes(t.id) ? { ...t, installerSucceeded: true, status: "failed" as const } : t,
        );
  const firstOpen = tasks.findIndex((t) => t.status !== "done");
  return {
    ...s,
    status: "EXECUTE",
    appId,
    tasks,
    currentTaskIndex: firstOpen < 0 ? tasks.length : firstOpen,
    error: null,
    resume: { available: false, snapshot: null, prompt: false },
  };
}

export function reduce(state: MachineState, event: Event): MachineState {
  switch (event.type) {
    case "START_INSTALL":
      return state.status === "IDLE"
        ? { ...state, status: "SCAN", error: null, pendingBegin: false }
        : state;

    case "SCAN_DONE":
      return state.status === "SCAN"
        ? { ...state, status: "PLAN", scan: event.report, error: null }
        : state;

    case "PLAN_READY": {
      // 注入窗口：PLAN（原语义）+ 抢点竞态窗口（CONFIRM/EXECUTE 且计划尚未注入）。
      // 为什么放宽：计划确认页的按钮不等 PLAN_READY 就能点；一旦进了 CONFIRM/EXECUTE，
      // 迟到的 PLAN_READY 若被丢弃 → 空队列进 EXECUTE → TASK_TARGET_MISSING（批量升级首应用偶发）。
      // 计划已注入后的重复/迟到事件一律忽略（绝不覆盖运行中的任务队列）。
      const injectable =
        state.status === "PLAN" ||
        ((state.status === "CONFIRM" || state.status === "EXECUTE") && state.plan === null);
      if (!injectable) return state;
      return {
        ...state,
        plan: event.plan,
        appId: event.plan.appId,
        tasks: event.plan.tasks,
        currentTaskIndex: 0,
      };
    }

    case "CONFIRM":
      return state.status === "PLAN"
        ? { ...state, status: "CONFIRM", error: null }
        : state;

    case "BEGIN":
      return state.status === "CONFIRM"
        ? { ...state, status: "EXECUTE", currentTaskIndex: 0, error: null, pendingBegin: false }
        : state;

    case "PLAN_FALLBACK": {
      // 执行入口任务队列为空（PLAN_READY 竞态）：
      // - 计划尚未注入 → 回 PLAN 等 PLAN_READY，置 pendingBegin（就绪后 App 自动续跑）；
      // - 计划已生成却无任务 = 真·空计划（registry 无匹配包）→ 保持原错误语义。
      if (state.status !== "EXECUTE") return state;
      if (state.plan !== null && state.tasks.length === 0) {
        return setError(state, "TASK_TARGET_MISSING", "err.targetMissing");
      }
      return { ...state, status: "PLAN", error: null, pendingBegin: true, currentTaskIndex: 0 };
    }

    case "TASK_PHASE": {
      if (state.status !== "EXECUTE") return state;
      const tasks = state.tasks.map((t) =>
        t.id === event.taskId ? { ...t, phase: event.phase, status: "running" as const } : t,
      );
      const idx = tasks.findIndex((t) => t.id === event.taskId);
      return { ...state, tasks, currentTaskIndex: idx < 0 ? state.currentTaskIndex : idx };
    }

    case "TASK_INSTALLER_SUCCEEDED":
      return state.status === "EXECUTE"
        ? { ...state, tasks: state.tasks.map((t) => t.id === event.taskId ? { ...t, installerSucceeded: true } : t) }
        : state;

    case "TASK_PROBED":
    case "TASK_DONE": {
      if (state.status !== "EXECUTE") return state;
      const tasks = state.tasks.map((t) =>
        t.id === event.taskId
          ? { ...t, status: event.type === "TASK_DONE" ? "done" as const : t.status,
              installerSucceeded: t.installerSucceeded, phase: "probe" as const, actualVersion: event.actualVersion, probeStatus: event.probeStatus }
          : t,
      );
      const idx = tasks.findIndex((t) => t.id === event.taskId);
      return {
        ...state,
        tasks,
        currentTaskIndex: idx < 0 ? state.currentTaskIndex : idx,
      };
    }

    case "UPGRADE_MODE":
      // 升级流程：装完直接结束（不进「配置 key」——升级不该要求重新配 key）
      return { ...state, upgradeMode: true };

    case "ALL_DONE":
      // 只有可选依赖可跳过；主应用/必要组件未完成时绝不进入配置成功态。
      if (state.status !== "EXECUTE") return state;
      if (state.tasks.length === 0) {
        // **空队列兜底**：没有任务可执行 → 回 IDLE（绝不能停在 EXECUTE 空转）。
        // 真实触发路径：断点续装时 plan 还没重建好就进了 EXECUTE（冷启动 state.plan=null）。
        return { ...state, status: "IDLE", error: null };
      }
      if (!state.tasks.every((t) => t.status === "done" || t.status === "skipped")) return state;
      if (state.tasks.some((t) => t.status === "skipped" && t.role !== "optional")) {
        return setError(state, "TASK_TARGET_MISSING", "err.targetMissing");
      }
      const targets = state.tasks.filter((t) => t.role === "target");
      if (targets.length !== 1 || targets[0].status !== "done") {
        return setError(state, "TASK_TARGET_MISSING", "err.targetMissing");
      }
      const target = targets[0];
      const verified = (target.probeStatus === "version" && Boolean(target.actualVersion)) || target.probeStatus === "mock";
      // 升级默认要版本证据；presence-only + 安装器成功退出（下载 sha 已验 + exec 0 + 装后存在复证）
      // 是 goose 等无版本读取能力应用的全部可得证据 → 放行（界面「版本待核实」）。
      const presenceProven = target.probeStatus === "present" && Boolean(target.installerSucceeded);
      if (state.upgradeMode && !verified && !presenceProven) {
        return setError(state, "PROBE_VERSION_UNCONFIRMED", "err.versionUnconfirmed", target.id);
      }
      // Config requires a verified target; a presence-only result gets manual guidance.
      if (state.upgradeMode || !verified) {
        return { ...state, status: "DONE", error: null };
      }
      return { ...state, status: "CONFIG", error: null };

    case "CONFIG_WRITTEN":
      // 「跳过配置」（pathId = "none"）→ **不进 VERIFY**：
      // 用户根本没配 key，VERIFY 会拿 provider="none" 去请求 → 必失败且是死胡同。
      // 安装已完成 → 直接到 DONE，完成页如实说明「模型还没配置」。
      if (state.status !== "CONFIG") return state;
      if (event.pathId === "none") {
        return {
          ...state,
          status: "DONE",
          configPathId: null,
          configSkipped: true,
          verifyOk: false,
          error: null,
        };
      }
      // 引导式手动（guidedManual，如聚合中转）：key 只是「给用户两行让他自己贴」，
      // AiBOX 没往应用里写任何东西 → VERIFY 拿这个 provider 去请求只会得到
      // `VERIFY_UNSUPPORTED_PROVIDER`，界面上还得建议「换一家服务商」（把人往错的方向推）。
      // 正确收尾：直接到 DONE，并用「模型还没设定」卡如实说明还得自己贴。
      if (event.snippet) {
        return {
          ...state,
          status: "DONE",
          configPathId: event.pathId,
          configSkipped: true,
          verifyOk: false,
          error: null,
        };
      }
      return { ...state, status: "VERIFY", configPathId: event.pathId, error: null };

    case "VERIFY_OK":
      return state.status === "VERIFY"
        ? { ...state, status: "DONE", verifyOk: true, error: null }
        : state;

    case "SKIP_VERIFY":
      // 「稍后验证」：用户没 key / 不想现在测 → 只能离开验证页（旧版无此路径 = 死胡同）。
      // 不置 verifyOk（DONE 页会如实说「还没验证」）。
      return state.status === "VERIFY"
        ? { ...state, status: "DONE", verifyOk: false, error: null }
        : state;

    case "ERROR": {
      // EXECUTE 内带 taskId 的失败 → 同步标 failed
      // （否则 SKIP 的 failed→skipped 转移永远不命中，任务会重跑）
      const next = setError(state, event.code, event.messageKey, event.taskId, event.human);
      if (event.taskId && state.status === "EXECUTE") {
        next.tasks = state.tasks.map((t) =>
          t.id === event.taskId && t.status !== "done" && t.status !== "skipped"
            ? { ...t, status: "failed" as const }
            : t,
        );
      }
      return next;
    }

    case "RETRY":
      return recover(state);

    case "SKIP":
      return recover(state, { skipFailed: true });

    case "EXPORT_DIAG":
      // 导出是副作用（调用方执行），状态机只负责恢复出错原态
      return recover(state);

    case "DISMISS":
      // 放弃并返回：回 IDLE，**不重跑任何东西**。
      // 旧版「关闭」走 RETRY/EXPORT_DIAG → recover() → 回到出错原态（EXECUTE）→
      // useEffect 重新 startExecute() → 用户点「关闭」反而把安装又跑起来了。
      //
      // **必须从任意态都转移**（独立审计 2026-11-20 REJECT-3）：
      // 底栏「取消」是在 EXECUTE 态直接发 DISMISS 的；若这里只认 ERROR，
      // 状态机会停在 EXECUTE → 界面永远显示「安装中」（下载已停但界面没退）。
      return { ...createInitialState(), scan: state.scan };

    case "CONFIG_SELECT":
      // CONFIG 态内选 provider 路径（自转移，不写入）
      return state.status === "CONFIG"
        ? { ...state, configPathId: event.pathId }
        : state;

    case "BACK": {
      // 仅早期态可回退（SCAN→IDLE、PLAN→SCAN、CONFIRM→PLAN）
      const back: Partial<Record<Status, Status>> = {
        SCAN: "IDLE",
        PLAN: "SCAN",
        CONFIRM: "PLAN",
      };
      const prev = back[state.status];
      return prev ? { ...state, status: prev, error: null, pendingBegin: false } : state;
    }

    case "DETECT_SESSION":
      // 仅 IDLE 态响应；弹「继续上次安装？」
      return state.status === "IDLE"
        ? {
            ...state,
            resume: { available: true, snapshot: event.snapshot, prompt: true },
          }
        : state;

    case "RESUME_PLAN":
      // 续装前注入重建好的 plan（冷启动时 state.plan 为 null → 没有任务队列）
      return state.status === "IDLE" && state.resume.snapshot
        ? {
            ...state,
            plan: event.plan,
            appId: event.plan.appId,
            tasks: event.plan.tasks,
            currentTaskIndex: 0,
          }
        : state;

    case "RESUME_SESSION": {
      if (state.status !== "IDLE" || !state.resume.snapshot) return state;
      const snap = state.resume.snapshot;
      const next = resumeToExec({ ...state, upgradeMode: snap.upgradeMode === true }, snap.appId, snap.doneTaskIds, snap.installedTaskIds ?? [], state.plan);
      // 兜底：既没有 plan 也没有任务 → 留在 IDLE（进 EXECUTE 会空转卡死）
      if (next.tasks.length === 0) return state;
      return next;
    }

    case "DISMISS_RESUME":
      return state.resume.prompt
        ? { ...state, resume: { ...state.resume, prompt: false } }
        : state;

    case "RESTART":
      return state.status === "DONE"
        ? {
            ...createInitialState(),
            // 保留体检结果与已装列表到下次 S1 状态徽章展示
            scan: state.scan,
          }
        : state;

    default: {
      // 穷尽性检查：event 类型必须全部处理
      const _never: never = event;
      void _never;
      return state;
    }
  }
}
