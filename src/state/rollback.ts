/**
 * 「退回上一版」（D1 版本回退）的纯逻辑：数据全注入，可单测。
 *
 * Rust 侧同样会再判一遍（`applyupdate::downgrade_block`）—— 前端这层只决定
 * **要不要把按钮画出来**与**该怎么解释**，绝不作为安全边界：
 * 就算界面被绕过，后端也不会把「同版本 / 更新版本 / 快照不存在」当成可退版本。
 */
import { isNewer } from "./appUpdates";

/** 不能退的原因（`null` = 可以退）。 */
export type RollbackBlocker =
  | "no-snapshot"
  | "same-version"
  | "newer-than-current";

/** 版本全序（复用 appUpdates 的 isNewer：数字段按数值比，非数字段字典序）。 */
export function compareVersions(a: string, b: string): number {
  if (isNewer(a, b)) return 1;
  if (isNewer(b, a)) return -1;
  return 0;
}

/**
 * 这个快照现在能不能退？
 * - 没有快照 → `no-snapshot`（从没在本机升级成功过，或快照已被上一次回退消耗）
 * - 同版本 → `same-version`（退回去等于原地重启，没有任何意义）
 * - 比当前新 → `newer-than-current`（那是「升级」，该走检查更新）
 */
export function rollbackBlocker(
  snapshot: { version: string } | null | undefined,
  current: string,
): RollbackBlocker | null {
  if (!snapshot) return "no-snapshot";
  const cmp = compareVersions(snapshot.version, current);
  if (cmp === 0) return "same-version";
  if (cmp > 0) return "newer-than-current";
  return null;
}

/** 原因 → 文案 key（诚实说清「为什么没有这个按钮」）。 */
export const ROLLBACK_BLOCK_TEXT: Record<RollbackBlocker, string> = {
  "no-snapshot": "update.rollbackNone",
  "same-version": "update.rollbackSame",
  "newer-than-current": "update.rollbackNewer",
};

/**
 * 确认页必须逐条说清的代价（按此顺序显示；缺一条都不算「说明了会丢什么」）。
 * 顺序 = 先讲动作（会重启）→ 再讲功能（新版独有会消失）→ 再讲数据（不动）
 * → 再讲我们会顺手改什么设置（自动安装降为只下载）→ 最后讲回头路（改回去就又会升）。
 */
export const ROLLBACK_CAVEATS = [
  "update.rollbackCaveatRestart",
  "update.rollbackCaveatFeatures",
  "update.rollbackCaveatData",
  "update.rollbackCaveatAutoOff",
  "update.rollbackCaveatReupdate",
] as const;
