/**
 * manageReducer 全分支 + 风险卡守卫 + 路径清单组装 单测。
 * 硬规则：备份默认勾选 / 不勾需二次确认 / 取消不触发 / 未确认不执行 / 清单只来自 registry。
 */
import { describe, expect, it } from "vitest";
import {
  buildRemovePaths,
  sameManifest,
  canConfirmRisk,
  createInitialManageState,
  isRetryableManageError,
  manageErrorKey,
  manageReduce,
  type ManageEvent,
  type ManageState,
  type MaintenanceInfo,
} from "./manage";
import type { Task } from "./types";

function task(id: string, status: Task["status"] = "pending"): Task {
  return { id, name: id, version: "1.0", phase: "download", status };
}

function run(events: ManageEvent[], from: ManageState = createInitialManageState()): ManageState {
  return events.reduce(manageReduce, from);
}

describe("风险卡守卫（硬规则①②③）", () => {
  it("backupFirst=true → 默认勾选备份", () => {
    const s = run([
      { type: "M_RISK_OPEN", op: "REMOVE", appId: "jan", backupFirst: true },
    ]);
    expect(s.risk?.backup).toBe(true);
    expect(s.risk?.noBackupAck).toBe(false);
    expect(s.status).toBe("MANAGE");
  });

  it("registry backupFirst=false → 不默认勾选", () => {
    const s = run([
      { type: "M_RISK_OPEN", op: "REMOVE", appId: "jan", backupFirst: false },
    ]);
    expect(s.risk?.backup).toBe(false);
  });

  it("未确认不执行：不勾备份且无二次确认 → 确认被拒（原态）", () => {
    const s = run([
      { type: "M_RISK_OPEN", op: "REMOVE", appId: "jan", backupFirst: false },
      { type: "M_RISK_CONFIRM" },
    ]);
    expect(s.status).toBe("MANAGE");
    expect(s.op).toBeNull();
    expect(canConfirmRisk(s.risk!)).toBe(false);
  });

  it("不勾备份 + 二次确认 → 可执行；backup 定格 false", () => {
    const s = run([
      { type: "M_RISK_OPEN", op: "REMOVE", appId: "jan", backupFirst: false },
      { type: "M_RISK_NO_BACKUP_ACK", acked: true },
      { type: "M_RISK_CONFIRM" },
    ]);
    expect(s.status).toBe("REMOVE");
    expect(s.backup).toBe(false);
    expect(s.risk).toBeNull();
  });

  it("勾选备份 → 直接可执行（无需二次确认）", () => {
    const s = run([
      { type: "M_RISK_OPEN", op: "REINSTALL", appId: "ollama", backupFirst: true },
      { type: "M_RISK_CONFIRM" },
    ]);
    expect(s.status).toBe("REINSTALL");
    expect(s.backup).toBe(true);
  });

  it("取消勾选 → 旧的二次确认作废（必须重新确认）", () => {
    const s = run([
      { type: "M_RISK_OPEN", op: "REMOVE", appId: "jan", backupFirst: true },
      { type: "M_RISK_BACKUP", checked: false },
      { type: "M_RISK_NO_BACKUP_ACK", acked: true },
      { type: "M_RISK_BACKUP", checked: false }, // 再次操作后 noBackupAck 不应复活
    ]);
    // 勾选→取消路径：checked=true 曾清 ack；此处从未勾回 true，ack 保持用户所设
    const s2 = run(
      [
        { type: "M_RISK_OPEN", op: "REMOVE", appId: "jan", backupFirst: true },
        { type: "M_RISK_NO_BACKUP_ACK", acked: true },
        { type: "M_RISK_BACKUP", checked: true }, // 勾回备份 → 二次确认作废
        { type: "M_RISK_BACKUP", checked: false }, // 再取消 → 仍需重新确认
        { type: "M_RISK_CONFIRM" },
      ],
      createInitialManageState(),
    );
    expect(s.risk?.noBackupAck).toBe(true);
    expect(s2.status).toBe("MANAGE"); // 取消备份后旧 ack 作废 → 确认被拒
  });

  it("取消不触发：M_RISK_CANCEL → 回 MANAGE、风险卡清空", () => {
    const s = run([
      { type: "M_RISK_OPEN", op: "REMOVE", appId: "jan", backupFirst: true },
      { type: "M_RISK_CANCEL" },
    ]);
    expect(s.status).toBe("MANAGE");
    expect(s.risk).toBeNull();
    expect(s.op).toBeNull();
  });

  it("风险卡只在 MANAGE 态可开；操作态中 RISK_OPEN 被拒", () => {
    const s = run([
      { type: "M_BEGIN_UPDATE", appId: "jan" },
      { type: "M_RISK_OPEN", op: "REMOVE", appId: "jan", backupFirst: true },
    ]);
    expect(s.risk).toBeNull();
    expect(s.status).toBe("UPDATE");
  });

  it("RISK_CONFIRM 无风险卡（risk=null）→ 拒绝", () => {
    const s = run([{ type: "M_RISK_CONFIRM" }]);
    expect(s.status).toBe("MANAGE");
  });
});

describe("状态机全分支", () => {
  it("UPDATE：MANAGE → UPDATE → DONE", () => {
    let s = run([{ type: "M_BEGIN_UPDATE", appId: "jan" }]);
    expect(s.status).toBe("UPDATE");
    expect(s.appId).toBe("jan");
    s = manageReduce(s, { type: "M_TASKS_READY", tasks: [task("a"), task("b")] });
    s = manageReduce(s, { type: "M_TASK_PHASE", taskId: "a", phase: "verify" });
    expect(s.tasks[0].status).toBe("running");
    expect(s.currentTaskIndex).toBe(0);
    s = manageReduce(s, { type: "M_TASK_DONE", taskId: "a" });
    expect(s.tasks[0].status).toBe("done");
    expect(s.currentTaskIndex).toBe(0); // 指向刚完成的任务（与安装 reducer 同语义）
    s = manageReduce(s, { type: "M_TASK_DONE", taskId: "b" });
    s = manageReduce(s, { type: "M_ALL_DONE" });
    expect(s.status).toBe("DONE");
  });

  it("M_ALL_DONE 有未完成任务 → 拒绝（防提前完成）", () => {
    let s = run([{ type: "M_BEGIN_UPDATE", appId: "jan" }]);
    s = manageReduce(s, { type: "M_TASKS_READY", tasks: [task("a"), task("b", "running")] });
    s = manageReduce(s, { type: "M_ALL_DONE" });
    expect(s.status).toBe("UPDATE");
    // 空任务列表也不推进
    const empty = run([{ type: "M_BEGIN_UPDATE", appId: "jan" }]);
    expect(manageReduce(empty, { type: "M_ALL_DONE" }).status).toBe("UPDATE");
  });

  it("REMOVE：确认 → REMOVE → 卸载完成 → DONE（带备份位置）", () => {
    let s = run([
      { type: "M_RISK_OPEN", op: "REMOVE", appId: "jan", backupFirst: true },
      { type: "M_RISK_CONFIRM" },
    ]);
    expect(s.status).toBe("REMOVE");
    s = manageReduce(s, {
      type: "M_REMOVE_DONE",
      backupDir: "/home/u/.aibox/backup/20261113/jan",
      removed: ["~/AppData/Roaming/Jan"],
      skipped: [{ path: "~/x", reason: "not found" }],
    });
    expect(s.status).toBe("DONE");
    expect(s.backupDir).toContain("backup");
    expect(s.removed).toHaveLength(1);
    expect(s.skipped[0].reason).toBe("not found");
  });

  it("REINSTALL：确认 → 卸载完成不进 DONE（等安装链）→ M_ALL_DONE → DONE", () => {
    let s = run([
      { type: "M_RISK_OPEN", op: "REINSTALL", appId: "jan", backupFirst: true },
      { type: "M_RISK_CONFIRM" },
    ]);
    expect(s.status).toBe("REINSTALL");
    s = manageReduce(s, { type: "M_REMOVE_DONE", backupDir: "/b", removed: ["p"] });
    expect(s.status).toBe("REINSTALL"); // 重装：卸载后还需跑安装链
    expect(s.backupDir).toBe("/b");
    s = manageReduce(s, { type: "M_TASKS_READY", tasks: [task("a")] });
    s = manageReduce(s, { type: "M_TASK_DONE", taskId: "a" });
    s = manageReduce(s, { type: "M_ALL_DONE" });
    expect(s.status).toBe("DONE");
  });

  it("ERROR：操作态任意失败 → ERROR；M_RETRY 回原态；M_CLOSE 回 MANAGE", () => {
    let s = run([{ type: "M_BEGIN_UPDATE", appId: "jan" }]);
    s = manageReduce(s, { type: "M_ERROR", code: "NET_ALL_CHANNELS_DEAD", messageKey: "err.netDead" });
    expect(s.status).toBe("ERROR");
    expect(s.error?.from).toBe("UPDATE");
    expect(s.error?.code).toBe("NET_ALL_CHANNELS_DEAD");
    s = manageReduce(s, { type: "M_RETRY" });
    expect(s.status).toBe("UPDATE");
    expect(s.error).toBeNull();
    // DONE → M_CLOSE → MANAGE（复位）
    const done = run([
      { type: "M_RISK_OPEN", op: "REMOVE", appId: "jan", backupFirst: true },
      { type: "M_RISK_CONFIRM" },
      { type: "M_REMOVE_DONE", removed: [] },
    ]);
    const closed = manageReduce(done, { type: "M_CLOSE" });
    expect(closed.status).toBe("MANAGE");
    expect(closed.appId).toBeNull();
    expect(closed.backupDir).toBeNull();
  });

  it("M_ERROR 只在操作态生效；MANAGE/DONE 中被拒", () => {
    const s = run([{ type: "M_ERROR", code: "X", messageKey: "err.generic" }]);
    expect(s.status).toBe("MANAGE");
  });

  it("M_RETRY 只在 ERROR 生效", () => {
    const s = run([{ type: "M_RETRY" }]);
    expect(s.status).toBe("MANAGE");
  });

  it("M_TASK_PHASE/M_TASK_DONE 只在 UPDATE/REINSTALL 生效", () => {
    const s = run([
      { type: "M_RISK_OPEN", op: "REMOVE", appId: "jan", backupFirst: true },
      { type: "M_RISK_CONFIRM" },
      { type: "M_TASK_PHASE", taskId: "x", phase: "download" },
    ]);
    expect(s.tasks).toHaveLength(0);
    expect(s.status).toBe("REMOVE");
  });

  it("M_REMOVE_DONE 在 UPDATE 态被拒", () => {
    const s = run([
      { type: "M_BEGIN_UPDATE", appId: "jan" },
      { type: "M_REMOVE_DONE", removed: [] },
    ]);
    expect(s.status).toBe("UPDATE");
  });

  it("M_OPEN 复位任意态 → 初始态", () => {
    const s = run([
      { type: "M_BEGIN_UPDATE", appId: "jan" },
      { type: "M_ERROR", code: "X", messageKey: "err.generic" },
      { type: "M_OPEN" },
    ]);
    expect(s).toEqual(createInitialManageState());
  });
});

describe("路径清单组装（硬规则④：只来自 registry maintenance）", () => {
  const m: MaintenanceInfo = {
    dataPaths: ["~/.config/jan", "~/AppData/Roaming/Jan"],
    uninstall: {
      steps: ["Windows: Settings → Jan → uninstall"],
      residualPaths: ["~/AppData/Roaming/Jan"],
    },
    risk: { onUninstall: "本地模型将被删除 / Models deleted", backupFirst: true },
  };

  it("组装 dataPaths/residualPaths/steps/risk 全来自 registry", () => {
    const r = buildRemovePaths(m);
    expect(r.dataPaths).toEqual(m.dataPaths);
    expect(r.residualPaths).toEqual(m.uninstall!.residualPaths);
    expect(r.steps).toEqual(m.uninstall!.steps);
    expect(r.backupFirst).toBe(true);
    expect(r.riskText).toContain("本地模型");
  });

  it("缺省：空清单 + 备份默认开（backupFirst 缺省 true）", () => {
    const r = buildRemovePaths(undefined);
    expect(r.dataPaths).toEqual([]);
    expect(r.residualPaths).toEqual([]);
    expect(r.steps).toEqual([]);
    expect(r.backupFirst).toBe(true);
    expect(r.riskText).toBeUndefined();
    expect(buildRemovePaths(null).backupFirst).toBe(true);
    expect(buildRemovePaths({ risk: { backupFirst: false } }).backupFirst).toBe(false);
  });

  it("组装结果是拷贝（调用方改动不污染 registry 数据）", () => {
    const r = buildRemovePaths(m);
    r.dataPaths.push("/evil/path");
    expect(m.dataPaths).toHaveLength(2);
  });

  it("包级 dataPaths 覆盖 app 级（与备份/还原同一份解析，否则白名单比对会拒）", () => {
    const r = buildRemovePaths(m, { packageDataPaths: ["~/Library/Application Support/Jan"] });
    expect(r.dataPaths).toEqual(["~/Library/Application Support/Jan"]);
    // 其它清单仍来自 registry（覆盖只作用于 dataPaths）
    expect(r.residualPaths).toEqual(m.uninstall!.residualPaths);
    // 空数组 = 没声明 → 不覆盖（避免「包级空清单」把 app 级清掉）
    expect(buildRemovePaths(m, { packageDataPaths: [] }).dataPaths).toEqual(m.dataPaths);
  });

  it("按平台解析的 residualPaths 覆盖 app 级（空数组也是结论：本平台没有残留）", () => {
    // resolveResidualPaths 已经把「包级 → app 级 → 空」算完，这里只负责取值。
    expect(buildRemovePaths(m, { residualPaths: ["~/Library/Caches/Jan"] }).residualPaths).toEqual([
      "~/Library/Caches/Jan",
    ]);
    // 显式空 = 「不会被删的残留」：不能用 app 级的 Windows 目录顶替
    expect(buildRemovePaths(m, { residualPaths: [] }).residualPaths).toEqual([]);
    // 没传（undefined）→ 回落 app 级
    expect(buildRemovePaths(m, { packageDataPaths: ["~/d"] }).residualPaths).toEqual(
      m.uninstall!.residualPaths,
    );
    // 组装结果同样是拷贝
    const r = buildRemovePaths(m, { residualPaths: ["~/x"] });
    r.residualPaths.push("/evil");
    expect(r.residualPaths).toEqual(["~/x", "/evil"]);
    expect(m.uninstall!.residualPaths).toEqual(["~/AppData/Roaming/Jan"]);
  });

  it("按平台解析的 steps 覆盖 app 级（与 Rust 侧同一规则，否则白名单比对会拒）", () => {
    // resolveUninstallSteps 已经把「stepsByPlatform → steps → 空」算完，这里只负责取值。
    const mac = ["drag Jan.app from /Applications to the Trash"];
    expect(buildRemovePaths(m, { steps: mac }).steps).toEqual(mac);
    // 显式空 = 「本平台没有手动步骤」：不能用 app 级的另一系统步骤顶替
    expect(buildRemovePaths(m, { steps: [] }).steps).toEqual([]);
    // 没传（undefined）→ 回落 app 级
    expect(buildRemovePaths(m, { residualPaths: ["~/r"] }).steps).toEqual(m.uninstall!.steps);
    // 组装结果同样是拷贝
    const r = buildRemovePaths(m, { steps: mac });
    r.steps.push("/evil/step");
    expect(r.steps).toEqual([...mac, "/evil/step"]);
    expect(m.uninstall!.steps).toEqual(["Windows: Settings → Jan → uninstall"]);
  });
});

describe("manage 错误码 → 人话（不给用户看英文原文）", () => {
  it("按机器码分流", () => {
    expect(manageErrorKey("MANAGE_NO_MANIFEST", "x")).toBe("s8.errNoManifest");
    expect(manageErrorKey("MANAGE_PROTECTED", "x")).toBe("s8.errProtected");
    expect(manageErrorKey("MANAGE_OUT_OF_SCOPE", "x")).toBe("s8.errOutOfScope");
    expect(manageErrorKey("MANAGE_SYMLINK_ESCAPE", "x")).toBe("s8.errSymlinkEscape");
    expect(manageErrorKey("MANAGE_BACKUP_FAILED", "x")).toBe("s8.errBackupFailed");
    expect(manageErrorKey("MANAGE_BACKUP_INCOMPLETE", "x")).toBe("s8.errBackupFailed");
    expect(manageErrorKey("MANAGE_DELETE_FAILED", "x")).toBe("s8.errDeleteFailed");
    expect(manageErrorKey("IO_ERROR", "x")).toBe("s8.errIo");
  });

  it("认不出的码 → 按关键字嗅（权限 / 文件被占用），否则通用", () => {
    expect(manageErrorKey("WHAT_IS_THIS", "permission denied (os error 5)")).toBe("s8.errPermission");
    expect(manageErrorKey("WHAT_IS_THIS", "file is being used by another process")).toBe("s8.errInUse");
    expect(manageErrorKey("WHAT_IS_THIS", "something else entirely")).toBe("s8.errRemove");
  });

  it("重试无意义的错误 → 不可重试（白名单 fail-closed）", () => {
    expect(isRetryableManageError("MANAGE_NO_MANIFEST")).toBe(false);
    expect(isRetryableManageError("MANAGE_OUT_OF_SCOPE")).toBe(false);
    expect(isRetryableManageError("MANAGE_SYMLINK_ESCAPE")).toBe(false);
    expect(isRetryableManageError("MANAGE_DELETE_FAILED")).toBe(true);
    expect(isRetryableManageError("IO_ERROR")).toBe(true);
    // 未知码 → 保守：不给重试（后端新增安全码而前端未同步时不能默认可重试）
    expect(isRetryableManageError("MANAGE_SOME_FUTURE_CODE")).toBe(false);
    expect(isRetryableManageError("")).toBe(false);
  });

  // P2-7：还原类错误码各自独立（落 s8.errRemove 是误导——它们都是「整体拒绝」）
  const RESTORE_CODES: [string, string][] = [
    ["RESTORE_NO_MANIFEST", "s8.errRestoreNoManifest"],
    ["RESTORE_HOME_MISMATCH", "s8.errRestoreHomeMismatch"],
    ["RESTORE_TOO_LARGE", "s8.errRestoreTooLarge"],
    ["RESTORE_MANIFEST_TOO_LARGE", "s8.errRestoreManifestTooLarge"],
    ["RESTORE_APP_MISMATCH", "s8.errRestoreAppMismatch"],
    ["RESTORE_NO_WHITELIST", "s8.errRestoreNoWhitelist"],
    ["RESTORE_TARGET_NOT_ALLOWED", "s8.errRestoreTargetNotAllowed"],
    ["RESTORE_BAD_BACKUP_DIR", "s8.errRestoreBadBackupDir"],
  ];

  it("8 个 RESTORE_* 码各自有独立的人话 key（不落通用错误）", () => {
    for (const [code, key] of RESTORE_CODES) {
      expect(manageErrorKey(code, "whatever")).toBe(key);
      expect(key).not.toBe("s8.errRemove");
    }
    // 8 个码 → 8 个不同的 key（不能两个码共用一句）
    expect(new Set(RESTORE_CODES.map(([, k]) => k)).size).toBe(RESTORE_CODES.length);
  });

  it("RESTORE_* 一律不可重试（重试同一个备份结果一样）", () => {
    for (const [code] of RESTORE_CODES) {
      expect(isRetryableManageError(code)).toBe(false);
    }
  });
});

describe("ERROR → 重新确认风险卡 → REMOVE（第三轮审计 REJECT 的回归防护）", () => {
  it("从 ERROR 开风险卡必须离开 ERROR 态，否则界面提前 return → 用户卡死", () => {
    let s = createInitialManageState();
    s = manageReduce(s, { type: "M_RISK_OPEN", op: "REMOVE", appId: "a", backupFirst: true });
    s = manageReduce(s, { type: "M_RISK_CONFIRM" });
    expect(s.status).toBe("REMOVE");

    // 制造一次错误
    s = manageReduce(s, { type: "M_ERROR", code: "MANAGE_DELETE_FAILED", messageKey: "s8.errRemove" });
    expect(s.status).toBe("ERROR");

    // 从 ERROR 重新开风险卡（registry 清单变了 → 要按新清单再确认）
    s = manageReduce(s, {
      type: "M_RISK_OPEN",
      op: "REMOVE",
      appId: "a",
      backupFirst: true,
      dataPaths: ["/new/path"],
      residualPaths: ["/residual"],
      steps: ["rm -rf /new/path"],
    });
    expect(s.status).toBe("MANAGE"); // 必须离开 ERROR
    expect(s.error).toBeNull();
    expect(s.risk?.dataPaths).toEqual(["/new/path"]);
    expect(s.risk?.residualPaths).toEqual(["/residual"]);
    expect(s.risk?.steps).toEqual(["rm -rf /new/path"]);

    // 确认（备份默认勾选）→ 回到 REMOVE，可执行
    s = manageReduce(s, { type: "M_RISK_CONFIRM" });
    expect(s.status).toBe("REMOVE");
  });
});

describe("sameManifest（破坏性清单比较，三项全比）", () => {
  const base = { dataPaths: ["/d1"], residualPaths: ["/r1"], steps: ["s1"] };
  it("完全相同 → true（**与顺序无关**：调换顺序仍应判相同）", () => {
    expect(sameManifest(base, { dataPaths: ["/d1"], residualPaths: ["/r1"], steps: ["s1"] })).toBe(true);
    // 顺序调换 → 仍相同
    expect(
      sameManifest(
        { dataPaths: ["/d1", "/d2"], residualPaths: ["/r1", "/r2"], steps: ["s1", "s2"] },
        { dataPaths: ["/d2", "/d1"], residualPaths: ["/r2", "/r1"], steps: ["s2", "s1"] },
      ),
    ).toBe(true);
  });
  it("空数组边界：两边都空 → true；一边空一边有 → false", () => {
    const empty = { dataPaths: [], residualPaths: [], steps: [] };
    expect(sameManifest(empty, { dataPaths: [], residualPaths: [], steps: [] })).toBe(true);
    expect(sameManifest(empty, { dataPaths: ["/d"], residualPaths: [], steps: [] })).toBe(false);
    expect(sameManifest(base, empty)).toBe(false);
  });
  it("仅 residualPaths 变 → false（第四轮审计 REJECT-A：不能只比 dataPaths）", () => {
    expect(sameManifest(base, { dataPaths: ["/d1"], residualPaths: ["/r2"], steps: ["s1"] })).toBe(false);
  });
  it("仅 steps 变 → false", () => {
    expect(sameManifest(base, { dataPaths: ["/d1"], residualPaths: ["/r1"], steps: ["s2"] })).toBe(false);
  });
  it("仅 dataPaths 变 → false", () => {
    expect(sameManifest(base, { dataPaths: ["/d2"], residualPaths: ["/r1"], steps: ["s1"] })).toBe(false);
  });
});
