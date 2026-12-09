/**
 * 升级后自检的判定逻辑（纯函数，供 UpgradeSelfCheck 渲染 + 单测）。
 *
 * 三种状态要分清，不能混成一句话糊过去：
 *   - 还没查（`undefined`）→ 说「检查中」
 *   - 查不出来（`null`）  → 说「查不出来，你自己看一下」（不假装全在）
 *   - 查到了              → 说「都在」/「缺 N 个：<路径>」
 */
export type PathCheckState = string[] | null | undefined;

export type CheckTone = "ok" | "warn" | "muted";

export interface PathRow {
  tone: CheckTone;
  /** i18n key */
  key:
    | "s8.selfCheckNoPaths"
    | "s8.selfCheckChecking"
    | "s8.selfCheckUnknown"
    | "s8.selfCheckPathsOk"
    | "s8.selfCheckPathsMissing";
  /** 插值参数（`{ n }` 或 `{ n, paths }`） */
  params: Record<string, string | number>;
}

/** 数据目录那一行该怎么描述（miss=缺失路径列表） */
export function pathRow(total: number, missing: PathCheckState): PathRow {
  if (total === 0) return { tone: "muted", key: "s8.selfCheckNoPaths", params: {} };
  if (missing === undefined) return { tone: "muted", key: "s8.selfCheckChecking", params: {} };
  if (missing === null) return { tone: "warn", key: "s8.selfCheckUnknown", params: {} };
  if (missing.length === 0) return { tone: "ok", key: "s8.selfCheckPathsOk", params: { n: total } };
  return { tone: "warn", key: "s8.selfCheckPathsMissing", params: { n: missing.length, paths: missing.join(", ") } };
}

/** 版本那一行：probe 给了确定结论才算「确认」，否则提醒用户自己打开一次 */
export function versionRow(verified: boolean): { tone: CheckTone; key: "s8.selfCheckVersionOk" | "s8.selfCheckVersionUnverified" } {
  return verified
    ? { tone: "ok", key: "s8.selfCheckVersionOk" }
    : { tone: "warn", key: "s8.selfCheckVersionUnverified" };
}
