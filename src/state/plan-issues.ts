/**
 * CONFIRM 页「开始之前先看一眼」要显示的体检红灯（纯逻辑，可单测）。
 *
 * **为什么要筛**（2026-12-09 真机 P1）：体检是全机通用的 9 项（os/arch/disk/mem/node/git/wsl/port/installed），
 * 但一次安装只关心其中几项。旧版把**所有**非 ok 项原样搬上确认页，于是给一个纯 Python 应用（aider）
 * 挂出「Node.js」一行——用户会以为要先装 Node.js，或者以为体检没跑完。
 *
 * 规则（按「这次安装真的会用到吗」判定，宁可少说不吓人）：
 * - `os` / `arch` / `disk` / `mem`：永远相关（装不下、跑不了是硬事实）。
 * - `node`：只有本次计划里真用到 Node 才说（任务带 node 前提，或计划里含 node-* 依赖包）；
 *   已在确认页顶部用「安装前提提示」卡说过的（`plan.nodePrereq`）不再重复列一遍。
 * - `git`：只有计划里含 git-* 依赖包才说。
 * - `wsl` / `port`：只有 OpenClaw 这种需要 WSL + 本地端口的产品才说，其余应用一律不提。
 * - `installed`：不拦截任何东西，永不列（它永远 ok，防御性排除）。
 */

import { scanRows } from "./selectors";
import type { Plan, ScanReport, ScanRow } from "./types";

/** 与 OpenClaw 相关的体检项（WSL / 本地端口 18789）只对它有意义 */
const OPENCLAW_APP_ID = "openclaw";

/** 体检项 → 这次安装是否真的相关 */
export function issueRelevant(id: string, plan: Pick<Plan, "appId" | "tasks" | "nodePrereq"> | null): boolean {
  switch (id) {
    case "os":
    case "arch":
    case "disk":
    case "mem":
      return true;
    case "node": {
      if (!plan) return true;
      // 顶部前提卡已经说了同一件事（且更具体：要哪个版本）→ 不再重复
      if (plan.nodePrereq) return false;
      return plan.tasks.some((t) => t.nodePrereq !== undefined || t.id.startsWith("node-"));
    }
    case "git":
      if (!plan) return true;
      return plan.tasks.some((t) => t.id.startsWith("git-"));
    case "wsl":
    case "port":
      return plan ? plan.appId === OPENCLAW_APP_ID : true;
    default:
      // installed 等：不参与「装之前先看一眼」
      return false;
  }
}

/**
 * CONFIRM 页要列出的体检红灯行（已按相关性筛过、保持体检原顺序）。
 * `hintKey` 缺失时由 UI 用通用一句（`s3.scanIssueGeneric`）兜底，绝不留空行。
 */
export function planIssueRows(report: ScanReport | null, plan: Plan | null): ScanRow[] {
  if (!report) return [];
  return scanRows(report).filter((r) => !r.ok && issueRelevant(r.id, plan));
}
