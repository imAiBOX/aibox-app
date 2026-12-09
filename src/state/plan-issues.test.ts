/**
 * CONFIRM 页「开始之前先看一眼」的筛选规则（2026-12-09 真机 P1 回归）。
 *
 * 背景：真机给纯 Python 应用（aider）挂了一张标题为「Node.js」的空卡——
 * 体检是全机通用的，但确认页只该说**这次安装真会用到**的项。
 */
import { describe, expect, it } from "vitest";
import { issueRelevant, planIssueRows } from "./plan-issues";
import type { Plan, ScanReport, Task } from "./types";

/** 体检报告（只填 checks 用得上的字段；其它字段当成真实形状的必要占位） */
function report(levels: Record<string, "ok" | "warn" | "fail">): ScanReport {
  return {
    os: { platform: "macos", version: "26.5.2", arch: "arm64" },
    diskFreeGb: 100,
    memTotalGb: 16,
    node: { ok: levels.node === "ok", version: "v20.0.0" },
    nodeCandidates: [],
    python: { version: "3.11.6" },
    pythonCandidates: [],
    vscode: {},
    git: { installed: true, version: "2.40.0" },
    wsl: { installed: false },
    port18789: { occupied: false },
    installedApps: [],
    checks: Object.entries(levels).map(([id, level]) => ({
      id,
      level,
      human: `scan.${id}`,
    })),
  } as unknown as ScanReport;
}

function task(id: string, extra: Partial<Task> = {}): Task {
  return { id, name: id, version: "1.0.0", phase: "download", status: "pending", ...extra };
}

function plan(appId: string, tasks: Task[], extra: Partial<Plan> = {}): Plan {
  return {
    appId,
    nodes: [],
    tasks,
    dataPaths: [],
    route: "direct",
    channel: "direct",
    diskMb: 10,
    estMinutes: 2,
    ...extra,
  };
}

describe("计划页体检红灯按相关性筛选", () => {
  it("纯 Python 应用：Node.js 红灯不出现（真机 P1）", () => {
    const aider = plan("aider", [task("aider-mac", { pythonPrereq: { required: ">=3.10" } })]);
    const rows = planIssueRows(report({ node: "warn", disk: "ok" }), aider);
    expect(rows.map((r) => r.id)).not.toContain("node");
  });

  it("需要 Node 的应用：Node.js 红灯保留，并带解释文案", () => {
    const openclawLike = plan("openclaw", [task("node-mac")]);
    const rows = planIssueRows(report({ node: "warn" }), openclawLike);
    const node = rows.find((r) => r.id === "node");
    expect(node?.hintKey).toBe("scan.hint.node");
  });

  it("顶部已有「安装前提提示」卡时不再重复列同一项", () => {
    const p = plan("openclaw", [task("node-mac")], {
      nodePrereq: { required: ">=22", detected: "v20.0.0" },
    });
    const rows = planIssueRows(report({ node: "warn" }), p);
    expect(rows.map((r) => r.id)).not.toContain("node");
  });

  it("磁盘/内存/系统/架构永远保留（装不下、跑不了是硬事实）", () => {
    const p = plan("aider", [task("aider-mac")]);
    const rows = planIssueRows(
      report({ disk: "fail", mem: "warn", os: "warn", arch: "warn" }),
      p,
    );
    expect(rows.map((r) => r.id).sort()).toEqual(["arch", "disk", "mem", "os"]);
  });

  it("WSL / 端口只对 OpenClaw 有意义", () => {
    const aider = plan("aider", [task("aider-mac")]);
    const openclaw = plan("openclaw", [task("openclaw-cli")]);
    const bad = report({ wsl: "warn", port: "warn" });
    expect(planIssueRows(bad, aider).map((r) => r.id)).toEqual([]);
    expect(planIssueRows(bad, openclaw).map((r) => r.id)).toEqual(["wsl", "port"]);
  });

  it("git 只在计划里真要装 git 时才提", () => {
    const withGit = plan("openclaw", [task("git-mac"), task("openclaw-cli")]);
    const noGit = plan("vibe", [task("vibe-mac")]);
    const bad = report({ git: "warn" });
    expect(planIssueRows(bad, withGit).map((r) => r.id)).toEqual(["git"]);
    expect(planIssueRows(bad, noGit).map((r) => r.id)).toEqual([]);
  });

  it("没有体检 / 没有计划：不炸、不显示", () => {
    expect(planIssueRows(null, null)).toEqual([]);
    expect(planIssueRows(report({ disk: "fail" }), null).map((r) => r.id)).toEqual(["disk"]);
  });

  it("issueRelevant 的默认分支：installed 等永不列", () => {
    const p = plan("vibe", [task("vibe-mac")]);
    expect(issueRelevant("installed", p)).toBe(false);
    expect(issueRelevant("disk", p)).toBe(true);
  });
});
