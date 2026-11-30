import { describe, expect, it } from "vitest";
import type { Status } from "./types";
import {
  canStartUpgradeFrom,
  completeUpgradeBackup,
  createUpgradeQueue,
} from "./upgradeQueue";

const ALL_STATUSES: Status[] = [
  "IDLE",
  "SCAN",
  "PLAN",
  "CONFIRM",
  "EXECUTE",
  "CONFIG",
  "VERIFY",
  "DONE",
  "ERROR",
];

describe("canStartUpgradeFrom", () => {
  it("allows only IDLE and DONE (exhaustive over all 9 statuses)", () => {
    expect(ALL_STATUSES).toHaveLength(9);
    for (const s of ALL_STATUSES) {
      expect(canStartUpgradeFrom(s), s).toBe(s === "IDLE" || s === "DONE");
    }
    expect(canStartUpgradeFrom("IDLE")).toBe(true);
    expect(canStartUpgradeFrom("DONE")).toBe(true);
    for (const s of ["SCAN", "PLAN", "CONFIRM", "EXECUTE", "CONFIG", "VERIFY", "ERROR"] as Status[]) {
      expect(canStartUpgradeFrom(s), s).toBe(false);
    }
  });

  it("RESTART race: captured DONE with current IDLE still passes (captured value no longer participates)", () => {
    // onGotoInstall 先 dispatch(RESTART)（DONE→IDLE）再同步 runUpgrade：
    // 旧逻辑拿捕获值 DONE 比对 current IDLE → 必不等 → 静默掉队。
    // 现在只看「当前态能否作为安装起点」，捕获值不参与判定。
    const captured: Status = "DONE";
    const current: Status = "IDLE";
    expect(captured).not.toBe(current);
    expect(canStartUpgradeFrom(current)).toBe(true);
  });
});

describe("upgrade queue size()", () => {
  it("tracks the lifecycle: 0 → 2 → 1 → 0", () => {
    const queue = createUpgradeQueue();
    expect(queue.size()).toBe(0);
    queue.replace(["second", "third"]);
    expect(queue.size()).toBe(2);
    expect(queue.next(true)).toBe("second");
    expect(queue.size()).toBe(1);
    queue.replace([]);
    expect(queue.size()).toBe(0);
  });
});

describe("batch upgrade", () => {
  it("keeps the second and third apps and advances once per completion", () => {
    const queue = createUpgradeQueue();
    queue.replace(["second", "third"]);
    expect(queue.next(true)).toBe("second");
    expect(queue.next(true)).toBeUndefined();
    expect(queue.next(false)).toBeUndefined();
    expect(queue.next(true)).toBe("third");
    expect(queue.next(false)).toBeUndefined();
    expect(queue.next(true)).toBeUndefined();
  });

  it("drops pending upgrades when the batch is abandoned", () => {
    const queue = createUpgradeQueue();
    queue.replace(["second", "third"]);
    expect(queue.next(true)).toBe("second");
    queue.replace([]);
    queue.next(false);
    expect(queue.next(true)).toBeUndefined();
  });

  it("rejects partial backups even when a backup folder was created", () => {
    const result = { backupDir: "/backup", files: ["saved.json"] };
    expect(() => completeUpgradeBackup({ ...result, failed: ["read error"] })).toThrow();
    expect(() => completeUpgradeBackup({ ...result, refused: ["blocked path"] })).toThrow();
    expect(completeUpgradeBackup(result)).toBe("/backup");
    expect(completeUpgradeBackup({ backupDir: "", files: [], skipped: ["missing.json"] })).toBeNull();
  });
});
