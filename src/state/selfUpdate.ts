/**
 * 本体自动更新（阶段 1：安全下载 + 校验 + 暂存 + 提示）的**前端编排逻辑**。
 *
 * 边界：真正的下载/校验/不降级判定在 Rust（`aibox-core::selfupdate`，摘要不过即丢弃）；
 * 这里只负责「什么时候查、要不要下、进度怎么说、上次检查什么时候」这类
 * 可注入时间的纯逻辑 + 结果持久化。全部纯函数可单测。
 *
 * 节奏（为什么是 60s + 6h）：
 * - 启动 60s 后再查：开机瞬间用户在抢带宽（常驻自启），别跟着挤；
 * - 之后每 6h：bug 修复能当天到，又不至于反复打扰 GitHub / 磁盘；
 * - 用户正在装上应用（有任务在跑）→ **不下载**（不抢带宽、不抢磁盘、不添变数）。
 */
import { isMock } from "../net/client";
import { createKv, isTauriEnv, tauriSqlDriver, type Kv } from "./persistence-sqlite";
import type { SelfUpdateAuto } from "../net/client";

/** 启动后首次检查延迟（60s） */
export const SELFUPDATE_START_DELAY_MS = 60_000;
/** 之后每 6 小时一次 */
export const SELFUPDATE_PERIOD_MS = 6 * 60 * 60 * 1000;

/**
 * 是否应该自动下载（纯函数）。
 *
 * - `off` → 永不（用户明确关掉，连下载都不做；检查仍可由用户手动触发）
 * - 没有更新 → 不下载
 * - 有安装任务在跑 → 不下载（让路，下一轮再来）
 *
 * `install` 与 `download` 在阶段 1 行为相同（都只下不装）；
 * 差别在阶段 2：`install` 下好后再走替换流程，`download` 只提示。
 */
export function shouldAutoDownload(
  mode: SelfUpdateAuto,
  hasUpdate: boolean,
  busy: boolean,
): boolean {
  if (mode === "off") return false;
  if (!hasUpdate) return false;
  return !busy;
}

/** 下载进度百分比（0-100；`total` 未知/非法 → null = 不显示数字） */
export function progressPercent(downloaded: number, total?: number): number | null {
  if (!total || total <= 0) return null;
  const raw = Math.floor((downloaded / total) * 100);
  if (!Number.isFinite(raw)) return null;
  return Math.max(0, Math.min(100, raw));
}

/** 是否有安装任务在跑（`status` 来自 reducer 主状态机） */
export function isBusyStatus(status: string): boolean {
  return !["IDLE", "DONE", "ERROR"].includes(status);
}

/** 上次检查结果的持久化（只用于「上次检查时间 / 最新版本」展示，不参与安全判定） */
export interface SelfUpdateMemory {
  /** 上次成功检查的时间（epoch ms） */
  lastCheckMs?: number;
  /** 上次查到的最新版本（tag 原文，如 `v0.1.43`） */
  latestVersion?: string;
}

const KV_KEY = "selfupdate.memory";
const LS_KEY = "aibox.selfupdate.memory";

export interface SelfUpdateMemoryStore {
  load(): Promise<SelfUpdateMemory>;
  save(m: SelfUpdateMemory): Promise<void>;
}

/** 记录持久化（真 Tauri → SQLite kv；mock/浏览器 → localStorage，兜底内存）。 */
export function createSelfUpdateMemoryStore(kv?: Kv | null): SelfUpdateMemoryStore {
  const backend: "kv" | "ls" | "mem" =
    kv !== undefined ? (kv ? "kv" : "mem") : !isMock() && isTauriEnv() ? "kv" : "ls";
  const mem = new Map<string, string>();
  const resolveKv = (): Kv | null => {
    if (kv !== undefined) return kv;
    if (backend === "kv") {
      try {
        return createKv(tauriSqlDriver());
      } catch {
        return null;
      }
    }
    return null;
  };
  const lsGet = (k: string): string | null => {
    try {
      if (typeof localStorage !== "undefined") return localStorage.getItem(k);
    } catch {
      /* 隐私模式 → 内存 */
    }
    return mem.get(k) ?? null;
  };
  const lsSet = (k: string, v: string): void => {
    try {
      if (typeof localStorage !== "undefined") {
        localStorage.setItem(k, v);
        return;
      }
    } catch {
      /* fallthrough → 内存 */
    }
    mem.set(k, v);
  };

  return {
    async load() {
      try {
        const raw =
          backend === "kv"
            ? await resolveKv()?.get<SelfUpdateMemory>(KV_KEY)
            : lsGet(LS_KEY)
              ? (JSON.parse(lsGet(LS_KEY) as string) as SelfUpdateMemory)
              : null;
        if (raw && typeof raw === "object") return raw;
      } catch {
        /* 损坏 → 空记录（只是展示用） */
      }
      return {};
    },
    async save(m) {
      try {
        if (backend === "kv") {
          const k = resolveKv();
          if (k) {
            await k.set(KV_KEY, m);
            return;
          }
        }
        lsSet(LS_KEY, JSON.stringify(m));
      } catch {
        /* 尽力而为：记录丢失不影响更新 */
      }
    },
  };
}

/**
 * 人话状态标签（i18n key；不含内部码）。
 * 输入是 Rust `StageOutcome.status`，未知值 → 通用失败文案（绝不把内部字符串漏给用户）。
 */
export function stageStatusKey(status: string): string {
  switch (status) {
    case "staged":
    case "cached":
      return "update.statusReady";
    case "disabled":
      return "update.statusOff";
    case "busy":
      return "update.statusBusy";
    case "no-update":
      return "update.statusLatest";
    case "no-asset":
      return "update.statusNoAsset";
    default:
      return "update.statusFailed";
  }
}

/* ── 阶段 2（重启并更新）的 UI 归一化 ───────────────────────────────
 * 为什么单独一层：Rust `ApplyOutcome.status` 是机器码，界面上只能有三种结果。
 * 未知码一律当失败（宁可说「没能开始」，也不编造一个好的结果）。
 */

/** 一次「重启并更新」在界面上的三种归宿（`idle` = 还没点过） */
export type ApplyUiPhase = "idle" | "handed-off" | "no-staged" | "failed";

/** `selfupdate_apply` 状态 → UI 状态（未知值 → failed） */
export function applyUiPhase(status: string): Exclude<ApplyUiPhase, "idle"> {
  switch (status) {
    case "handed-off":
      return "handed-off";
    case "no-staged":
      return "no-staged";
    default:
      return "failed";
  }
}

export type NoticeTextKey =
  | "update.noticeRollback"
  | "update.noticeApplyFailed"
  | "update.noticeDowngraded"
  | "update.noticeDowngradeFailed";

/**
 * 提示条文案 key（四种结局，一步都不能含糊）：
 * - `rollback` → 「新版本没起来，已自动回到上一版」
 * - `apply-failed` → 「换文件失败，还在原版本」
 * - `downgraded` → 「已退回上一版」（用户自己点的，得给个确认）
 * - `downgrade-failed` → 「退回失败，已换回原版本」（不能说成「升级回滚」）
 * 未知 kind → 按「安装失败」说（不声称发生过任何版本的切换）。
 */
export function noticeTextKey(kind: string): NoticeTextKey {
  switch (kind) {
    case "rollback":
      return "update.noticeRollback";
    case "downgraded":
      return "update.noticeDowngraded";
    case "downgrade-failed":
      return "update.noticeDowngradeFailed";
    default:
      return "update.noticeApplyFailed";
  }
}

/**
 * 提示身份（去重）：后端「读完即删」，但状态接口与单独接口可能各取到一次；
 * 同一条提示（kind + version + 时间）只应展示一条。
 */
export function noticeId(n: { kind: string; version: string; atMs: number }): string {
  return `${n.kind}:${n.version}:${n.atMs}`;
}
