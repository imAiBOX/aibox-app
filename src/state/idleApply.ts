/**
 * 空闲静默升级的判定（2026-12-09）。
 *
 * 背景：AiBOX 是常驻托盘的，很多人几个月不点「退出」——只在退出时换文件的话，
 * 这批用户永远拿不到新版。所以再加一条路径：**用户长时间不用时**换成新版并静默重启
 * （新进程带 `--aibox-silent`，不弹窗口，只在托盘）。
 *
 * 为什么阈值这么保守：换文件 + 重启是唯一可能打断用户的动作。宁可晚几天升级，
 * 也不要在用户正盯着屏幕时窗口一闪。
 *
 * 纯函数（时间/可见性/状态全注入），规则可单测。
 */
import type { Status } from "./types";

/** 窗口隐藏（收在托盘）多久之后允许动手：5 分钟。 */
export const IDLE_HIDDEN_MS = 5 * 60 * 1000;
/** 窗口可见但完全没交互多久之后允许动手：30 分钟（含鼠标键盘/点击）。 */
export const IDLE_VISIBLE_MS = 30 * 60 * 1000;
/** 暂存完成后至少等这么久（下载刚结束的瞬间不动手，避免和收尾抢磁盘）。 */
export const STAGED_GRACE_MS = 10 * 60 * 1000;

export interface IdleApplyInput {
  /** 更新档位（settings `update.auto`）：只有 install 才自动换 */
  auto?: string | null;
  /** 已暂存的新版本号（无 → 不动） */
  stagedVersion?: string | null;
  /** 暂存完成时间（epoch ms；未知按「刚下完」处理 = 先等宽限期） */
  stagedAtMs?: number | null;
  /** 当前安装流程状态 */
  status: Status;
  /** 主窗口是否可见 */
  windowVisible: boolean;
  /** 距上次用户交互（鼠标/键盘/点击托盘）的毫秒数 */
  idleMs: number;
  nowMs: number;
  /** 本次进程生命周期内已经试过的版本（同一版本不反复试） */
  triedVersions: readonly string[];
}

export type IdleApplyDecision = { apply: false; reason: string } | { apply: true; version: string };

/**
 * 该不该现在静默升级。
 *
 * 拒绝理由用字符串常量（便于日志/测试断言），界面不展示。
 */
export function shouldIdleApply(input: IdleApplyInput): IdleApplyDecision {
  const version = (input.stagedVersion ?? "").trim();
  if (input.auto !== "install") return { apply: false, reason: "mode" };
  if (!version) return { apply: false, reason: "no-staged" };
  if (input.status !== "IDLE") return { apply: false, reason: "busy" };
  if (input.triedVersions.includes(version)) return { apply: false, reason: "tried" };
  if (input.stagedAtMs != null && input.nowMs - input.stagedAtMs < STAGED_GRACE_MS) {
    return { apply: false, reason: "grace" };
  }
  const need = input.windowVisible ? IDLE_VISIBLE_MS : IDLE_HIDDEN_MS;
  if (input.idleMs < need) return { apply: false, reason: "active" };
  return { apply: true, version };
}
