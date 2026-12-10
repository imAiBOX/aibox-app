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

/**
 * 只留下**当前系统上说得通**的数据目录。
 *
 * 为什么需要：`maintenance.dataPaths` 是 app 级列表，为了照顾两个平台，很多应用会把
 * `~/Library/Application Support/X` 和 `~/AppData/Roaming/X` 一起写上。升级后自检照着
 * 全量查，在 macOS 上必然「找不到 ~/AppData/...」—— 用户看到的是「2 个找不到」，
 * 第一反应是「我的数据丢了」，其实那个目录在这个系统上根本不该存在
 * （真机：SillyTavern，2026-12-10）。
 *
 * 只排除**明确属于另一个系统**的写法；平台未知时原样返回（不猜、不替用户删路径）。
 */
export function platformDataPaths(paths: string[], platform?: string | null): string[] {
  const p = (platform ?? "").trim().toLowerCase();
  const isMac = p === "macos" || p === "mac" || p === "darwin";
  const isWin = p === "windows" || p === "win" || p === "win32";
  if (!isMac && !isWin) return paths;

  const looksWindows = (s: string) =>
    s.includes("%USERPROFILE%") ||
    /(^|[\\/])AppData[\\/]/i.test(s) ||
    /^[A-Za-z]:[\\/]/.test(s) ||
    /Program Files/i.test(s);
  const looksMac = (s: string) => s.includes("/Library/Application Support") || s.startsWith("/Applications/");

  return paths.filter((s) => (isMac ? !looksWindows(s) : !looksMac(s)));
}
