import type { ManageBackupResult } from "../net/client";
import type { Status } from "./types";

/** 备份完成后能否作为安装起点：IDLE/DONE 都合法（RESTART 只在 DONE 生效、START_INSTALL 只在 IDLE 生效，runUpgrade 随后两者都 dispatch，故两者皆可）。其余态=备份期间别的流程插了进来 → 必须中止。 */
export function canStartUpgradeFrom(current: Status): boolean {
  return current === "IDLE" || current === "DONE";
}

export function createUpgradeQueue() {
  let remaining: string[] = [];
  let advanced = false;
  return {
    replace(ids: string[]) {
      remaining = [...ids];
    },
    size() {
      return remaining.length;
    },
    next(done: boolean) {
      if (!done) {
        advanced = false;
        return undefined;
      }
      if (advanced) return undefined;
      const id = remaining.shift();
      if (id) advanced = true;
      return id;
    },
  };
}

export function completeUpgradeBackup(result: ManageBackupResult): string | null {
  if (result.failed?.length || result.refused?.length) {
    throw new Error("Incomplete upgrade backup");
  }
  return result.backupDir || null;
}
