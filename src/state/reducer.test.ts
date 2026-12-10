/**
 * 状态机转移表全分支测试。
 * 每条转移 + 每条非法转移（不改变状态）+ ERROR 恢复 + 断点续装。
 */
import { describe, expect, it } from "vitest";
import {
  createInitialState,
  type Event,
  type MachineState,
  type Plan,
  type ScanReport,
  type Status,
} from "./types";
import { reduce as reducer } from "./reducer";

const report: ScanReport = {
  os: { platform: "windows", version: "Windows 11", arch: "x64" },
  diskFreeGb: 100,
  memTotalGb: 16,
  node: { installed: false },
  git: { installed: true, version: "2.56.0" },
  python: { installed: true, version: "3.11.9" },
  vscode: { installed: true, version: "1.101.2" },
  wsl: { installed: false },
  installedApps: [],
  port18789: { occupied: false },
  checks: [{ id: "os", level: "ok", human: "scan.os" }],
};

const plan: Plan = {
  appId: "openclaw",
  nodes: [
    { id: "node", name: "Node.js", versionRange: "v26", kind: "install", children: ["oc"] },
    { id: "oc", name: "OpenClaw", versionRange: "2026.11.2", kind: "target", children: [] },
  ],
  tasks: [
    { id: "node", name: "Node.js", version: "v26", role: "required", phase: "download", status: "pending" },
    { id: "oc", name: "OpenClaw", version: "2026.11.2", role: "target", phase: "download", status: "pending" },
  ],
  dataPaths: [],
  route: "ghfast.top",
  channel: "ghfast.top",
  diskMb: 700,
  estMinutes: 6,
};

function at(status: Status): MachineState {
  const s = createInitialState();
  return { ...s, status };
}

/** 沿主流程推进到某态 */
function flowTo(status: Status): MachineState {
  let s = createInitialState();
  s = reducer(s, { type: "START_INSTALL" });
  s = reducer(s, { type: "SCAN_DONE", report });
  if (status === "SCAN") return s;
  s = reducer(s, { type: "PLAN_READY", plan });
  if (status === "PLAN") return s;
  s = reducer(s, { type: "CONFIRM" });
  if (status === "CONFIRM") return s;
  s = reducer(s, { type: "BEGIN" });
  if (status === "EXECUTE") return s;
  s = reducer(s, { type: "TASK_PHASE", taskId: "node", phase: "download" });
  s = reducer(s, { type: "TASK_DONE", taskId: "node" });
  s = reducer(s, { type: "TASK_PHASE", taskId: "oc", phase: "download" });
  s = reducer(s, { type: "TASK_DONE", taskId: "oc", actualVersion: "2026.11.2", probeStatus: "version" });
  s = reducer(s, { type: "ALL_DONE" });
  if (status === "CONFIG") return s;
  s = reducer(s, { type: "CONFIG_WRITTEN", pathId: "openrouter" });
  if (status === "VERIFY") return s;
  s = reducer(s, { type: "VERIFY_OK" });
  return s;
}

describe("主流程转移表（IDLE→…→DONE）", () => {
  it("IDLE →(START_INSTALL)→ SCAN", () => {
    const s = reducer(createInitialState(), { type: "START_INSTALL" });
    expect(s.status).toBe("SCAN");
    expect(s.error).toBeNull();
  });

  it("SCAN →(SCAN_DONE)→ PLAN（携带报告）", () => {
    const s = reducer(at("SCAN"), { type: "SCAN_DONE", report });
    expect(s.status).toBe("PLAN");
    expect(s.scan).toEqual(report);
  });

  it("PLAN →(PLAN_READY) 自转移（注入计划与任务队列）", () => {
    const s = reducer(at("PLAN"), { type: "PLAN_READY", plan });
    expect(s.status).toBe("PLAN");
    expect(s.plan).toEqual(plan);
    expect(s.tasks).toHaveLength(2);
    expect(s.currentTaskIndex).toBe(0);
  });

  it("PLAN →(CONFIRM)→ CONFIRM", () => {
    expect(reducer(at("PLAN"), { type: "CONFIRM" }).status).toBe("CONFIRM");
  });

  it("CONFIRM →(BEGIN)→ EXECUTE（任务队列就位）", () => {
    const s = reducer({ ...flowTo("CONFIRM"), tasks: plan.tasks }, { type: "BEGIN" });
    expect(s.status).toBe("EXECUTE");
    expect(s.currentTaskIndex).toBe(0);
  });

  it("EXECUTE TASK_PHASE 推进阶段并标记 running", () => {
    const base = { ...flowTo("EXECUTE") };
    const s = reducer(base, { type: "TASK_PHASE", taskId: "node", phase: "verify" });
    expect(s.status).toBe("EXECUTE");
    expect(s.tasks[0]).toMatchObject({ phase: "verify", status: "running" });
    expect(s.currentTaskIndex).toBe(0);
  });

  it("TASK_PHASE 指向未知任务 → 保持 index", () => {
    const s = reducer(flowTo("EXECUTE"), { type: "TASK_PHASE", taskId: "nope", phase: "verify" });
    expect(s.currentTaskIndex).toBe(0);
  });

  it("TASK_DONE 标记完成；全部完成后 ALL_DONE → CONFIG", () => {
    let s = flowTo("EXECUTE");
    s = reducer(s, { type: "TASK_DONE", taskId: "node" });
    s = reducer(s, { type: "TASK_DONE", taskId: "oc", actualVersion: "2026.11.2", probeStatus: "version" });
    expect(s.tasks.every((t) => t.status === "done")).toBe(true);
    const c = reducer(s, { type: "ALL_DONE" });
    expect(c.status).toBe("CONFIG");
  });

  it("主应用被跳过或未完成时不允许进入配置；可选依赖可跳过", () => {
    const base = flowTo("EXECUTE");
    const skippedTarget = { ...base, tasks: base.tasks.map((t) => ({ ...t, status: "skipped" as const })) };
    expect(reducer(skippedTarget, { type: "ALL_DONE" }).status).toBe("ERROR");
    const optional = { ...base, tasks: [
      { ...base.tasks[0], role: "target" as const, status: "done" as const, actualVersion: "1.24.4", probeStatus: "version" as const },
      { ...base.tasks[1], role: "optional" as const, status: "skipped" as const },
    ] };
    const done = reducer(optional, { type: "ALL_DONE" });
    expect(done.status).toBe("CONFIG");
    expect(done.tasks[0].actualVersion).toBe("1.24.4");
  });

  it("presence-only install gets manual guidance; upgrade needs installer proof", () => {
    const base = flowTo("EXECUTE");
    const present = { ...base, tasks: [{ ...base.tasks[1], status: "done" as const, probeStatus: "present" as const }] };
    expect(reducer(present, { type: "ALL_DONE" }).status).toBe("DONE");
    // 升级 + 无安装器成功证据 → 仍拒（不能证明换成了新版）
    const upgrade = reducer({ ...present, upgradeMode: true }, { type: "ALL_DONE" });
    expect(upgrade.status).toBe("ERROR");
    expect(upgrade.error?.code).toBe("PROBE_VERSION_UNCONFIRMED");
    // 升级 + 安装器成功退出 + 装后存在 → 放行（presence 类应用唯一可得证据链）
    const proven = {
      ...present,
      upgradeMode: true,
      tasks: [{ ...present.tasks[0], installerSucceeded: true }],
    };
    const done = reducer(proven, { type: "ALL_DONE" });
    expect(done.status).toBe("DONE");
    expect(done.error).toBeNull();
  });

  it("ALL_DONE 在任务未完成时非法（不转移）", () => {
    const s = reducer(flowTo("EXECUTE"), { type: "ALL_DONE" });
    expect(s.status).toBe("EXECUTE");
  });

  it("CONFIG →(CONFIG_WRITTEN)→ VERIFY（记录 pathId）", () => {
    const s = reducer(at("CONFIG"), { type: "CONFIG_WRITTEN", pathId: "openai" });
    expect(s.status).toBe("VERIFY");
    expect(s.configPathId).toBe("openai");
  });

  it("VERIFY →(VERIFY_OK)→ DONE", () => {
    const s = reducer(at("VERIFY"), { type: "VERIFY_OK" });
    expect(s.status).toBe("DONE");
    expect(s.verifyOk).toBe(true);
  });

  it("DONE →(RESTART)→ IDLE（保留体检结果）", () => {
    const s = reducer({ ...flowTo("DONE"), scan: report }, { type: "RESTART" });
    expect(s.status).toBe("IDLE");
    expect(s.scan).toEqual(report);
    expect(s.plan).toBeNull();
  });
});

describe("CONFIG_SELECT / BACK", () => {
  it("CONFIG_SELECT 仅在 CONFIG 生效", () => {
    const s = reducer(at("CONFIG"), { type: "CONFIG_SELECT", pathId: "anthropic" });
    expect(s.status).toBe("CONFIG");
    expect(s.configPathId).toBe("anthropic");
    const bad = reducer(at("VERIFY"), { type: "CONFIG_SELECT", pathId: "anthropic" });
    expect(bad.configPathId).toBeNull();
  });

  it("BACK：SCAN→IDLE、PLAN→SCAN、CONFIRM→PLAN", () => {
    expect(reducer(at("SCAN"), { type: "BACK" }).status).toBe("IDLE");
    expect(reducer(at("PLAN"), { type: "BACK" }).status).toBe("SCAN");
    expect(reducer(at("CONFIRM"), { type: "BACK" }).status).toBe("PLAN");
  });

  it("BACK 在 EXECUTE/DONE 非法", () => {
    expect(reducer(at("EXECUTE"), { type: "BACK" }).status).toBe("EXECUTE");
    expect(reducer(at("DONE"), { type: "BACK" }).status).toBe("DONE");
  });
});

describe("任意态 → ERROR → 恢复", () => {
  const ALL: Status[] = [
    "IDLE",
    "SCAN",
    "PLAN",
    "CONFIRM",
    "EXECUTE",
    "CONFIG",
    "VERIFY",
    "DONE",
  ];

  it("全部 8 个主流程态都能进 ERROR，并记录 from", () => {
    for (const st of ALL) {
      const s = reducer(at(st), {
        type: "ERROR",
        code: "NET_ALL_CHANNELS_DEAD",
        messageKey: "err.netDead",
      });
      expect(s.status).toBe(st === "DONE" ? "ERROR" : "ERROR");
      expect(s.error?.from).toBe(st);
      expect(s.error?.code).toBe("NET_ALL_CHANNELS_DEAD");
    }
  });

  it("ERROR →(RETRY)→ 出错原态", () => {
    for (const st of ALL) {
      const err = reducer(at(st), { type: "ERROR", code: "X", messageKey: "err.x" });
      const back = reducer(err, { type: "RETRY" });
      expect(back.status).toBe(st);
      expect(back.error).toBeNull();
    }
  });

  it("ERROR →(EXPORT_DIAG)→ 出错原态（导出为副作用）", () => {
    const err = reducer(at("EXECUTE"), { type: "ERROR", code: "X", messageKey: "err.x" });
    expect(reducer(err, { type: "EXPORT_DIAG" }).status).toBe("EXECUTE");
  });

  it("ERROR →(SKIP)→ 出错原态 + 跳过失败任务并推进边界", () => {
    let s = flowTo("EXECUTE");
    s = reducer(s, { type: "ERROR", code: "HASH_MISMATCH", messageKey: "err.hash", taskId: "node" });
    expect(s.error?.taskId).toBe("node");
    // 标记失败任务
    expect(reducer(s, { type: "SKIP" })).toBe(s);
    s = { ...s, tasks: s.tasks.map((t, i) => (i === 0 ? { ...t, status: "failed" as const, role: "optional" as const } : t)) };
    const after = reducer(s, { type: "SKIP" });
    expect(after.status).toBe("EXECUTE");
    expect(after.tasks[0].status).toBe("skipped");
    expect(after.currentTaskIndex).toBe(1);
    expect(after.error).toBeNull();
  });

  it("RETRY/SKIP/EXPORT_DIAG 在非 ERROR 态非法", () => {
    for (const ev of ["RETRY", "SKIP", "EXPORT_DIAG"] as const) {
      expect(reducer(at("EXECUTE"), { type: ev }).status).toBe("EXECUTE");
    }
  });

  it("ERROR 态可再次 ERROR（覆盖 from 为当前 ERROR）", () => {
    const e1 = reducer(at("EXECUTE"), { type: "ERROR", code: "A", messageKey: "err.a" });
    const e2 = reducer(e1, { type: "ERROR", code: "B", messageKey: "err.b" });
    expect(e2.error?.from).toBe("ERROR");
  });

  it("ERROR →(DISMISS)→ 回到 IDLE（**不重跑**安装）", () => {
    // 旧版「关闭」走 RETRY/EXPORT_DIAG → recover() → 回到 EXECUTE →
    // useEffect 重新 startExecute() → 用户点「关闭」反而把安装又跑起来了。
    for (const st of ALL) {
      const err = reducer(at(st), { type: "ERROR", code: "X", messageKey: "err.x" });
      const after = reducer(err, { type: "DISMISS" });
      expect(after.status).toBe("IDLE");
      expect(after.error).toBeNull();
      expect(after.tasks).toEqual([]);
    }
  });

  it("DISMISS 从**任意**态都回 IDLE（取消路径的回归防护）", () => {
    // 底栏「取消」在 EXECUTE 态发 DISMISS；若这里只认 ERROR，
    // 状态机会停在 EXECUTE → 界面永远显示「安装中」（下载已停但界面没退）。
    for (const st of ALL) {
      const s = reducer(at(st), { type: "DISMISS" });
      expect(s.status).toBe("IDLE");
      expect(s.error).toBeNull();
      expect(s.tasks).toEqual([]);
    }
  });

  it("DISMISS 保留体检结果、清掉续装会话", () => {
    let s = flowTo("EXECUTE");
    s = { ...s, resume: { available: true, snapshot: { appId: "a", doneTaskIds: [], savedAt: 1 }, prompt: true } };
    const after = reducer(s, { type: "DISMISS" });
    expect(after.scan).not.toBeNull(); // 体检结果保留（S1 侧栏要显示）
    expect(after.resume.prompt).toBe(false);
    expect(after.resume.available).toBe(false);
  });
});

describe("CONFIG_WRITTEN：跳过模型配置 → 直接 DONE（不进 VERIFY 死胡同）", () => {
  it("pathId='none' → DONE + configSkipped 标记", () => {
    let s = flowTo("CONFIG");
    s = reducer(s, { type: "CONFIG_WRITTEN", pathId: "none" });
    expect(s.status).toBe("DONE");
    expect(s.configSkipped).toBe(true);
    expect(s.configPathId).toBeNull();
    expect(s.verifyOk).toBe(false);
  });

  it("正常路径 → VERIFY（不受影响）", () => {
    let s = flowTo("CONFIG");
    s = reducer(s, { type: "CONFIG_WRITTEN", pathId: "openrouter" });
    expect(s.status).toBe("VERIFY");
    expect(s.configSkipped).toBe(false);
  });
});

describe("CONFIG_WRITTEN(snippet)：引导式手动收尾 → 直接 DONE（不进必定报「无法测试」的 VERIFY）", () => {
  it("snippet=true → DONE + configSkipped，并保留路线 id", () => {
    let s = flowTo("CONFIG");
    s = reducer(s, { type: "CONFIG_WRITTEN", pathId: "tokenshub", snippet: true });
    expect(s.status).toBe("DONE");
    expect(s.configPathId).toBe("tokenshub");
    expect(s.configSkipped).toBe(true);
    expect(s.verifyOk).toBe(false);
  });

  it("snippet=false（能写入的路线）→ 照旧进 VERIFY", () => {
    let s = flowTo("CONFIG");
    s = reducer(s, { type: "CONFIG_WRITTEN", pathId: "openai", snippet: false });
    expect(s.status).toBe("VERIFY");
    expect(s.configSkipped).toBe(false);
  });
});

describe("断点续装（IDLE 检测未完成会话）", () => {
  const snap = { appId: "openclaw", doneTaskIds: ["node"], savedAt: 1 };

  it("IDLE →(DETECT_SESSION) 弹继续询问", () => {
    const s = reducer(createInitialState(), { type: "DETECT_SESSION", snapshot: snap });
    expect(s.status).toBe("IDLE");
    expect(s.resume).toEqual({ available: true, snapshot: snap, prompt: true });
  });

  it("DETECT_SESSION 在非 IDLE 态被忽略", () => {
    const s = reducer(at("EXECUTE"), { type: "DETECT_SESSION", snapshot: snap });
    expect(s.resume.available).toBe(false);
  });

  it("RESUME_SESSION → EXECUTE 该任务边界（已完成任务保持 done）", () => {
    const withSnap = reducer(createInitialState(), { type: "DETECT_SESSION", snapshot: snap });
    const resumed = reducer({ ...withSnap, plan, tasks: plan.tasks }, { type: "RESUME_SESSION" });
    expect(resumed.status).toBe("EXECUTE");
    expect(resumed.tasks[0].status).toBe("done");
    expect(resumed.tasks[1].status).toBe("pending");
    expect(resumed.currentTaskIndex).toBe(1);
    expect(resumed.resume.prompt).toBe(false);
  });

  it("RESUME_SESSION 无快照时非法", () => {
    const s = reducer(createInitialState(), { type: "RESUME_SESSION" });
    expect(s.status).toBe("IDLE");
  });

  it("DISMISS_RESUME 关闭弹层但保留 available", () => {
    const withSnap = reducer(createInitialState(), { type: "DETECT_SESSION", snapshot: snap });
    const s = reducer(withSnap, { type: "DISMISS_RESUME" });
    expect(s.resume.prompt).toBe(false);
    expect(s.resume.available).toBe(true);
    expect(reducer(s, { type: "DISMISS_RESUME" }).resume.prompt).toBe(false);
  });
});

describe("非法事件（当前态不接受）→ 状态不变", () => {
  const cases: { from: Status; ev: Event }[] = [
    { from: "SCAN", ev: { type: "START_INSTALL" } },
    { from: "PLAN", ev: { type: "SCAN_DONE", report } },
    { from: "CONFIRM", ev: { type: "CONFIRM" } },
    { from: "IDLE", ev: { type: "BEGIN" } },
    { from: "IDLE", ev: { type: "ALL_DONE" } },
    { from: "SCAN", ev: { type: "CONFIG_WRITTEN", pathId: "x" } },
    { from: "CONFIG", ev: { type: "VERIFY_OK" } },
    { from: "VERIFY", ev: { type: "RESTART" } },
    { from: "EXECUTE", ev: { type: "TASK_DONE", taskId: "node" } }, // 仍生效但这里验证状态不变
    { from: "IDLE", ev: { type: "PLAN_READY", plan } },
    { from: "IDLE", ev: { type: "TASK_PHASE", taskId: "node", phase: "verify" } },
    { from: "IDLE", ev: { type: "PLAN_FALLBACK" } },
    { from: "PLAN", ev: { type: "PLAN_FALLBACK" } },
    { from: "CONFIRM", ev: { type: "PLAN_FALLBACK" } },
  ];

  for (const { from, ev } of cases) {
    it(`${from} rejects ${ev.type} (status unchanged)`, () => {
      const before = at(from);
      const after = reducer(before, ev);
      // TASK_DONE/PLAN_READY 等在错误态注入数据不改变 status
      expect(after.status).toBe(from);
    });
  }
});

describe("flowTo 编排辅助自检", () => {
  it("走到 DONE 全程状态正确", () => {
    expect(flowTo("DONE").status).toBe("DONE");
    expect(flowTo("CONFIG").status).toBe("CONFIG");
    expect(flowTo("VERIFY").status).toBe("VERIFY");
  });
});

describe("断点续装：不得空队列进 EXECUTE（死锁回归防护）", () => {
  it("冷启动（plan=null, tasks=[]）下 RESUME_SESSION → 留在 IDLE，不进 EXECUTE", () => {
    const s = reducer(createInitialState(), {
      type: "DETECT_SESSION",
      snapshot: { appId: "openclaw", doneTaskIds: ["node"], savedAt: 1 },
    });
    const after = reducer(s, { type: "RESUME_SESSION" });
    // 旧版：tasks=[] 也进 EXECUTE → ALL_DONE 守卫 tasks.length>0 → 界面永远停在「安装中」
    expect(after.status).toBe("IDLE");
    expect(after.tasks).toEqual([]);
  });

  it("ALL_DONE 且任务队列为空 → 回 IDLE（不空转）", () => {
    const s = { ...createInitialState(), status: "EXECUTE" as const, tasks: [] };
    expect(reducer(s, { type: "ALL_DONE" }).status).toBe("IDLE");
  });

  it("RESUME_PLAN 注入计划后再 RESUME_SESSION → 进 EXECUTE 且跳过已完成任务", () => {
    const s0 = reducer(createInitialState(), {
      type: "DETECT_SESSION",
      snapshot: { appId: "openclaw", doneTaskIds: ["node"], savedAt: 1 },
    });
    const withPlan = reducer(s0, { type: "RESUME_PLAN", plan });
    expect(withPlan.plan).not.toBeNull();
    expect(withPlan.tasks.length).toBe(plan.tasks.length);
    const resumed = reducer(withPlan, { type: "RESUME_SESSION" });
    expect(resumed.status).toBe("EXECUTE");
    expect(resumed.tasks[0].status).toBe("done");
    expect(resumed.currentTaskIndex).toBe(1);
  });
});

describe("TASK_TARGET_MISSING 竞态自愈：PLAN_FALLBACK + PLAN_READY 宽窗口注入", () => {
  it("EXECUTE →(PLAN_FALLBACK)→ PLAN + pendingBegin（计划未注入，不报错）", () => {
    const s = { ...createInitialState(), status: "EXECUTE" as const };
    const after = reducer(s, { type: "PLAN_FALLBACK" });
    expect(after.status).toBe("PLAN");
    expect(after.pendingBegin).toBe(true);
    expect(after.error).toBeNull();
  });

  it("计划已生成却无任务（真·空计划）→ PLAN_FALLBACK 报 TASK_TARGET_MISSING（保留原错误语义）", () => {
    const emptyPlan: Plan = { ...plan, tasks: [] };
    const s = { ...createInitialState(), status: "EXECUTE" as const, plan: emptyPlan, appId: plan.appId };
    const after = reducer(s, { type: "PLAN_FALLBACK" });
    expect(after.status).toBe("ERROR");
    expect(after.error?.code).toBe("TASK_TARGET_MISSING");
    expect(after.error?.from).toBe("EXECUTE");
  });

  it("PLAN_READY 在 CONFIRM（抢点窗口）注入计划与任务，状态不变", () => {
    const s = { ...createInitialState(), status: "CONFIRM" as const };
    const after = reducer(s, { type: "PLAN_READY", plan });
    expect(after.status).toBe("CONFIRM"); // 状态机不回跳，用户点开始即带任务进 EXECUTE
    expect(after.plan).toEqual(plan);
    expect(after.tasks).toHaveLength(2);
    expect(after.currentTaskIndex).toBe(0);
  });

  it("PLAN_READY 在 EXECUTE（任务队列仍空）注入；已有任务时忽略（不覆盖在跑的队列）", () => {
    const empty = { ...createInitialState(), status: "EXECUTE" as const };
    const injected = reducer(empty, { type: "PLAN_READY", plan });
    expect(injected.status).toBe("EXECUTE");
    expect(injected.tasks).toHaveLength(2);

    // 已有任务的 EXECUTE：迟到的 PLAN_READY 不得覆盖（否则在跑的进度被重置）
    const running = flowTo("EXECUTE");
    const before = running.tasks;
    const ignored = reducer(running, { type: "PLAN_READY", plan });
    expect(ignored.tasks).toBe(before);
    expect(ignored.plan).toBe(running.plan);
  });

  it("回 PLAN 后 PLAN_READY 注入 → pendingBegin 自动续跑（CONFIRM→BEGIN→EXECUTE 带任务）", () => {
    // 竞态：PLAN_READY 未到就点进 EXECUTE → 空队列 → PLAN_FALLBACK 回 PLAN
    let s: MachineState = { ...createInitialState(), status: "EXECUTE" };
    s = reducer(s, { type: "PLAN_FALLBACK" });
    expect(s.status).toBe("PLAN");
    expect(s.pendingBegin).toBe(true);

    // PLAN_READY 迟到注入（PLAN 态，原语义）
    s = reducer(s, { type: "PLAN_READY", plan });
    expect(s.tasks).toHaveLength(2);

    // App 自动续跑（用户/驱动已点过「开始安装」，不再要求重点）
    s = reducer(s, { type: "CONFIRM" });
    s = reducer(s, { type: "BEGIN" });
    expect(s.status).toBe("EXECUTE");
    expect(s.pendingBegin).toBe(false); // BEGIN 清标记，防重复自动续跑
    expect(s.tasks).toHaveLength(2);
  });

  it("pendingBegin 清除路径：BACK / START_INSTALL / DISMISS", () => {
    let s: MachineState = { ...createInitialState(), status: "PLAN", pendingBegin: true };
    s = reducer(s, { type: "BACK" });
    expect(s.pendingBegin).toBe(false);

    s = { ...createInitialState(), status: "IDLE", pendingBegin: true };
    s = reducer(s, { type: "START_INSTALL" });
    expect(s.pendingBegin).toBe(false);

    s = { ...createInitialState(), status: "EXECUTE", pendingBegin: true };
    s = reducer(s, { type: "DISMISS" });
    expect(s.pendingBegin).toBe(false);
  });
});

describe("navigation escapes (2026-12-07 UX: no dead ends)", () => {
  it("VERIFY →(SKIP_VERIFY)→ DONE without marking verified", () => {
    const s = reducer(at("VERIFY"), { type: "SKIP_VERIFY" });
    expect(s.status).toBe("DONE");
    expect(s.verifyOk).toBe(false);
    expect(s.error).toBeNull();
  });

  it("SKIP_VERIFY is a no-op outside VERIFY", () => {
    const s = reducer(at("EXECUTE"), { type: "SKIP_VERIFY" });
    expect(s.status).toBe("EXECUTE");
  });

  it("SCAN →(BACK)→ IDLE and SCAN →(DISMISS)→ IDLE (both escape routes work)", () => {
    const scan = at("SCAN");
    expect(reducer(scan, { type: "BACK" }).status).toBe("IDLE");
    expect(reducer(scan, { type: "DISMISS" }).status).toBe("IDLE");
  });

  it("PLAN →(DISMISS)→ IDLE (「返回首页」no longer strands the user on SCAN)", () => {
    const s = reducer(at("PLAN"), { type: "DISMISS" });
    expect(s.status).toBe("IDLE");
    expect(s.plan).toBeNull();
  });
});
