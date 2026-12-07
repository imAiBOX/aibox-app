/**
 * 关键 selector 测试。
 */
import { describe, expect, it } from "vitest";
import {
  canBeginInstall,
  canSwitchSource,
  createInitialState,
  errorActions,
  hasResumableSession,
  inFlow,
  installCta,
  isRetryable,
  navIndex,
  progress,
  retryIntent,
  screenFor,
  type MachineState,
  type Plan,
} from "./index";

const plan: Plan = {
  appId: "openclaw",
  nodes: [],
  tasks: [
    { id: "a", name: "Node.js", version: "v26", phase: "download", status: "done" },
    { id: "b", name: "Git", version: "2.56", phase: "download", status: "running" },
    { id: "c", name: "OpenClaw", version: "2026.11.2", phase: "download", status: "pending" },
  ],
  dataPaths: [],
  route: "ghfast.top",
  channel: "ghfast.top",
  diskMb: 700,
  estMinutes: 6,
};

function execState(): MachineState {
  return { ...createInitialState(), status: "EXECUTE", plan, tasks: plan.tasks, currentTaskIndex: 1 };
}

describe("screenFor 屏幕映射", () => {
  it("八态 + ERROR 映射", () => {
    expect(screenFor("IDLE")).toBe("S1Idle");
    expect(screenFor("SCAN")).toBe("S2Scan");
    expect(screenFor("PLAN")).toBe("S3Plan");
    expect(screenFor("CONFIRM")).toBe("S3Plan");
    expect(screenFor("EXECUTE")).toBe("S4Execute");
    expect(screenFor("CONFIG")).toBe("S5Config");
    expect(screenFor("VERIFY")).toBe("S6Verify");
    expect(screenFor("DONE")).toBe("S7Done");
    expect(screenFor("ERROR")).toBe("S4Execute"); // 覆盖层，底层保持
  });
});

describe("navIndex 左侧六态导航", () => {
  it("主流程各态高亮格", () => {
    expect(navIndex("IDLE")).toBe(0);
    expect(navIndex("SCAN")).toBe(1);
    expect(navIndex("PLAN")).toBe(2);
    expect(navIndex("CONFIRM")).toBe(2); // CONFIRM 属 PLAN 步
    expect(navIndex("EXECUTE")).toBe(3);
    expect(navIndex("CONFIG")).toBe(4);
    expect(navIndex("VERIFY")).toBe(5);
    expect(navIndex("DONE")).toBe(5); // 终态收尾
  });
  it("ERROR 高亮出错前的态", () => {
    expect(navIndex("ERROR", "CONFIG")).toBe(4);
    expect(navIndex("ERROR")).toBe(3); // 默认 EXECUTE
  });
});

describe("progress 进度（4 阶段/任务）", () => {
  it("混合状态计算", () => {
    const p = progress(execState());
    // a=done 4 + b=running download(0) + c pending → 4/12
    expect(p.total).toBe(12);
    expect(p.done).toBe(4);
    expect(p.pct).toBe(33);
  });
  it("空任务队列 → 0", () => {
    expect(progress(createInitialState())).toEqual({ done: 0, total: 0, pct: 0 });
  });
  it("running 在 install 阶段 → 4+2", () => {
    const s = execState();
    s.tasks = s.tasks.map((t, i) => (i === 1 ? { ...t, phase: "install" as const } : t));
    expect(progress(s).done).toBe(6);
  });
  it("skipped 计满 4", () => {
    const s = execState();
    s.tasks = s.tasks.map((t, i) => (i === 1 ? { ...t, status: "skipped" as const } : t));
    expect(progress(s).done).toBe(8);
  });
});

describe("errorActions 三按钮可用性", () => {
  it("非 ERROR → 全 false", () => {
    expect(errorActions(createInitialState())).toEqual({
      retry: false,
      skip: false,
      exportDiag: false,
      retryable: false,
    });
  });
  it("ERROR@EXECUTE 仅可选依赖提供跳过操作", () => {
    const s: MachineState = {
      ...execState(),
      status: "ERROR",
      error: { code: "X", messageKey: "err.x", from: "EXECUTE" },
    };
    expect(errorActions(s).skip).toBe(false);
    const optional = { ...s, tasks: s.tasks.map((t) => ({ ...t, role: "optional" as const })) };
    expect(errorActions(optional)).toEqual({ retry: true, skip: true, exportDiag: true, retryable: true });
  });
  it("ERROR@SCAN → skip false（无可跳任务）", () => {
    const s: MachineState = {
      ...createInitialState(),
      status: "ERROR",
      error: { code: "X", messageKey: "err.x", from: "SCAN" },
    };
    expect(errorActions(s)).toEqual({ retry: true, skip: false, exportDiag: true, retryable: true });
  });
});

describe("isRetryable（结构性失败不给「重试」）", () => {
  it("两类结构性错误码不可重试", () => {
    // registry 无匹配包/计划为空；registry 无 probe spec
    expect(isRetryable("TASK_TARGET_MISSING")).toBe(false);
    expect(isRetryable("PROBE_VERSION_UNCONFIRMED")).toBe(false);
  });

  it("普通（可恢复）错误码可重试", () => {
    for (const code of [
      "NET_ALL_CHANNELS_DEAD",
      "HASH_MISMATCH",
      "DOWNLOAD_STALLED",
      "EXEC_EXIT_1",
      "SCAN_FAILED",
      "INSTALL_STALLED",
      "SOMETHING_NEW",
    ]) {
      expect(isRetryable(code)).toBe(true);
    }
  });

  it("errorActions：不可重试码 → retry=false，「关闭，返回」与「导出诊断」仍在，换源也不出现", () => {
    for (const code of ["TASK_TARGET_MISSING", "PROBE_VERSION_UNCONFIRMED"]) {
      const s: MachineState = {
        ...execState(),
        status: "ERROR",
        error: { code, messageKey: `err.${code}`, from: "EXECUTE" },
      };
      const acts = errorActions(s);
      expect(acts.retry).toBe(false);
      expect(acts.retryable).toBe(false);
      // 「关闭，返回」与「导出诊断」始终可用（不是死胡同）
      expect(acts.exportDiag).toBe(true);
      // 换源按钮的条件 = 下载类错误 && 可重试（结构性失败两者都不满足）
      expect(canSwitchSource(code) && acts.retryable).toBe(false);
    }
  });

  it("errorActions：普通码 → retry=true，换源条件照旧", () => {
    const s: MachineState = {
      ...execState(),
      status: "ERROR",
      error: { code: "HASH_MISMATCH", messageKey: "err.hashMismatch", from: "EXECUTE" },
    };
    const acts = errorActions(s);
    expect(acts.retry).toBe(true);
    expect(canSwitchSource("HASH_MISMATCH") && acts.retryable).toBe(true);
  });
});

describe("inFlow / hasResumableSession", () => {
  it("主流程 8 态 + ERROR 均算流程内", () => {
    for (const st of ["IDLE", "SCAN", "PLAN", "CONFIRM", "EXECUTE", "CONFIG", "VERIFY", "DONE", "ERROR"] as const) {
      expect(inFlow(st)).toBe(true);
    }
  });
  it("有快照且弹层展示 → true", () => {
    const s: MachineState = {
      ...createInitialState(),
      resume: {
        available: true,
        prompt: true,
        snapshot: { appId: "openclaw", doneTaskIds: ["a"], savedAt: 1 },
      },
    };
    expect(hasResumableSession(s)).toBe(true);
    expect(hasResumableSession(createInitialState())).toBe(false);
  });
});

describe("installCta（IDLE 底栏主按钮自解释）", () => {
  it("没选应用 → 禁用 + 文案直说「先选一个应用」", () => {
    expect(installCta(null)).toEqual({ labelKey: "btn.startInstallPick", disabled: true });
  });
  it("选中应用 → 按钮写明装的是哪个 + 可点", () => {
    expect(installCta("OpenClaw")).toEqual({
      labelKey: "btn.startInstallNamed",
      labelArgs: { name: "OpenClaw" },
      disabled: false,
    });
  });
});

describe("canBeginInstall（CONFIRM 页开始安装）", () => {
  it("有可装包 → 可点", () => {
    expect(canBeginInstall(plan)).toBe(true);
  });
  it("计划还没生成 / 一个可装包都没有 → 不可点（否则必炸 TASK_TARGET_MISSING）", () => {
    expect(canBeginInstall(null)).toBe(false);
    expect(canBeginInstall({ ...plan, tasks: [] })).toBe(false);
  });
});

describe("retryIntent（ERROR 页「重试」的真实语义）", () => {
  it("准备阶段（SCAN）失败 → 重新走准备（否则重试只是回到一动不动的体检屏）", () => {
    expect(retryIntent("SCAN", false)).toBe("reprepare");
  });
  it("计划态但计划还没生成 → 重新走准备", () => {
    expect(retryIntent("PLAN", false)).toBe("reprepare");
    expect(retryIntent("PLAN", true)).toBe("recover");
  });
  it("执行/其它阶段 → 恢复出错原态（编排由 App 重跑）", () => {
    expect(retryIntent("EXECUTE", true)).toBe("recover");
    expect(retryIntent("CONFIG", true)).toBe("recover");
    expect(retryIntent("IDLE", false)).toBe("recover");
  });
});
