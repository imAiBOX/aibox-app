/**
 * 卸载残留目录的**实际检查结果**（2026-12-10）。
 *
 * 背景：registry 里每个应用都声明了 `maintenance.uninstall.residualPaths`
 * （卸载后可能留下的配置/缓存目录），但客户端以前只是**原样打印这串路径**——
 * 用户看到的是「可能会留下这些东西」，不是「你这台机器上到底还剩什么」。
 * 声明与事实之间的差距就是信任的缺口：说不清就干脆让用户自己看得见。
 *
 * 三条纪律（都是「别装懂」的同一件事）：
 *   ① 只问**存在与否**（复用 `path_exists`），绝不去读目录内容；
 *   ② 查不出来就写「查不出来」，不默认「已清理干净」；
 *   ③ 只给「打开所在文件夹」入口，**绝不自动删**——删用户文件是另一类产品。
 */

/** 单条残留路径的检查状态。`checking` / `unknown` 是两种不同的「还不知道」。 */
export type ResidualState = "checking" | "exists" | "gone" | "unknown";

export interface ResidualRow {
  path: string;
  state: ResidualState;
}

/** 与 Rust `PathStatus` 同形（这里不 import，保持纯函数可测）。 */
export interface PathStatusLike {
  path: string;
  exists: boolean;
}

/**
 * 把「声明的路径」与「后端返回的存在性」拼成展示行。
 *
 * - `statuses === undefined` → 还在查（`checking`）；
 * - `statuses === null` → 整次检查失败（`unknown`）；
 * - 返回里**缺某条路径** → 该条 `unknown`：宁可说查不出来，也不猜「已清理」。
 */
export function residualRows(paths: string[], statuses?: PathStatusLike[] | null): ResidualRow[] {
  if (!statuses) {
    return paths.map((path) => ({ path, state: statuses === null ? "unknown" : "checking" }));
  }
  const byPath = new Map(statuses.map((s) => [s.path, s.exists] as const));
  return paths.map((path) => {
    const exists = byPath.get(path);
    if (exists === undefined) return { path, state: "unknown" };
    return { path, state: exists ? "exists" : "gone" };
  });
}

/** 有多少条确认还在（只用于汇总文案，不做任何推测）。 */
export function residualLeftCount(rows: ResidualRow[]): number {
  return rows.filter((r) => r.state === "exists").length;
}
