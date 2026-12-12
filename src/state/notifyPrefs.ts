/**
 * 通知偏好（用户说了算；持久化）。
 *
 * **为什么要有**：AiBOX 常驻后如果什么都通知，用户几天内就会把通知全关掉 ——
 * 那样「有升级」这个价值就废了。所以要做到**可关、可调、且默认克制**：
 * - 首次运行/装完 3 天内不上新提醒（用户还没熟悉，先别吵）
 * - 「上新应用」每天最多 1 条
 * - 同一事件不重复通知（已通知过的版本/应用 id 记下来）
 *
 * 存储：真 Tauri → SQLite kv；mock/浏览器 → localStorage（不可用则内存兜底）。
 * 任何存储错误静默降级 —— 偏好读不到就用默认值，绝不阻塞。
 */
import { isMock } from "../net/client";
import { createKv, isTauriEnv, tauriSqlDriver, type Kv } from "./persistence-sqlite";
import { normalizeNoticeLocal, type NoticeLocal } from "./notice";

export interface NotifyPrefs {
  /** 本体有新版本 → 通知 */
  coreUpdate: boolean;
  /** 已装应用有升级 → 通知 */
  appUpdate: boolean;
  /** 目录上新应用 → 通知 */
  newApps: boolean;
  /** 启动后自动收进托盘（不弹窗口） */
  startMinimized: boolean;
  /** 装完一个应用后自动收进托盘 */
  minimizeAfterInstall: boolean;
  /** 免打扰时段开启（夜里不弹通知，醒来再提醒） */
  quietEnabled: boolean;
  /** 免打扰开始（0-23 小时） */
  quietStart: number;
  /** 免打扰结束（0-23 小时） */
  quietEnd: number;
  /**
   * 消息中心（后台公告 / 定向消息）→ 系统通知。
   *
   * 为什么单开一项：公告是**运营发的**（不是产品自己的更新），有人只想收更新通知；
   * 也有人只看「发给我的」不必弹系统通知 —— 但**紧急**公告无视这个开关
   * （那是后台人工确认过的，少数派也不该错过）。
   */
  notice: boolean;
}

/**
 * 当前是否处于免打扰时段（纯函数）。
 *
 * 支持跨零点（22:00 → 08:00）：start > end 时视为「跨天」。
 */
/**
 * 距离免打扰结束的毫秒数（不在免打扰时段 → 0）。
 *
 * 为什么需要：免打扰时段内我们**不发也不标记**（否则永远补不上），
 * 但时段结束后必须**主动重新评估**一次，否则要等到下一次 4 小时轮询才补发。
 */
export function msUntilQuietEnd(
  prefs: Pick<NotifyPrefs, "quietEnabled" | "quietStart" | "quietEnd">,
  now: Date = new Date(),
): number {
  if (!isQuietNow(prefs, now)) return 0;
  const end = new Date(now);
  end.setHours(prefs.quietEnd, 0, 0, 0);
  if (end.getTime() <= now.getTime()) end.setDate(end.getDate() + 1);
  return end.getTime() - now.getTime();
}

export function isQuietNow(
  prefs: Pick<NotifyPrefs, "quietEnabled" | "quietStart" | "quietEnd">,
  now: Date = new Date(),
): boolean {
  if (!prefs.quietEnabled) return false;
  const h = now.getHours();
  const { quietStart: s, quietEnd: e } = prefs;
  if (s === e) return false;
  return s < e ? h >= s && h < e : h >= s || h < e;
}

export const DEFAULT_NOTIFY_PREFS: NotifyPrefs = {
  coreUpdate: true,
  appUpdate: true,
  newApps: true,
  startMinimized: false,
  minimizeAfterInstall: true,
  quietEnabled: false,
  quietStart: 22,
  quietEnd: 8,
  notice: true,
};

const KV_KEY = "notify.prefs";
const LS_KEY = "aibox.notify.prefs";

/** 已通知过的标记（避免同一事件重复打扰） */
const KV_SEEN = "notify.seen";
const LS_SEEN = "aibox.notify.seen";

/** 最近一次「升级前备份」的记录（用户可自行恢复） */
export interface UpgradeBackupRecord {
  appId: string;
  path: string;
  at: number;
}

/** 消息中心本地状态（已读/已弹/ETag/上报时间）的存储键 */
const KV_NOTICE = "notice.local";
const LS_NOTICE = "aibox.notice.local";

export interface NotifyStore {
  loadPrefs(): Promise<NotifyPrefs>;
  savePrefs(p: NotifyPrefs): Promise<void>;
  /** 取已通知集合 */
  loadSeen(): Promise<string[]>;
  /** 只读：这个事件是否已经提醒过（**不标记**，用于「投递成功后才标记」） */
  wasSeen(key: string): Promise<boolean>;
  /** 记入已通知（返回是否首次） */
  markSeen(key: string): Promise<boolean>;
  /** 记下最近一次升级前备份 */
  saveUpgradeBackup(r: UpgradeBackupRecord): Promise<void>;
  /** 读最近一次升级前备份（无 → null） */
  loadUpgradeBackup(): Promise<UpgradeBackupRecord | null>;
  /**
   * 消息中心本地状态（已读 / 已弹 / ETag / 上报时间）。
   *
   * 和通知偏好共用同一个 backend（真机 SQLite kv / 浏览器 localStorage / 测试内存）：
   * 已读记录丢了 = 用户被已经看过的公告再打扰一次，不值得为它单开一套存储。
   */
  loadNotice(): Promise<NoticeLocal>;
  saveNotice(l: NoticeLocal): Promise<void>;
}

export function createNotifyStore(kv?: Kv | null): NotifyStore {
  const backend: "kv" | "ls" | "mem" =
    kv !== undefined
      ? kv
        ? "kv"
        : "mem"
      : !isMock() && isTauriEnv()
        ? "kv"
        : "ls";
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
      /* fallthrough */
    }
    mem.set(k, v);
  };

  return {
    async loadPrefs() {
      try {
        const raw =
          backend === "kv"
            ? await resolveKv()?.get<Partial<NotifyPrefs>>(KV_KEY)
            : lsGet(LS_KEY)
              ? (JSON.parse(lsGet(LS_KEY) as string) as Partial<NotifyPrefs>)
              : null;
        if (raw) return { ...DEFAULT_NOTIFY_PREFS, ...raw };
      } catch {
        /* 损坏 → 默认值 */
      }
      return { ...DEFAULT_NOTIFY_PREFS };
    },
    async savePrefs(p) {
      try {
        if (backend === "kv") {
          const k = resolveKv();
          if (k) {
            await k.set(KV_KEY, p);
            return;
          }
        }
        lsSet(LS_KEY, JSON.stringify(p));
      } catch {
        /* 尽力而为 */
      }
    },
    async loadSeen() {
      try {
        const raw =
          backend === "kv"
            ? await resolveKv()?.get<string[]>(KV_SEEN)
            : lsGet(LS_SEEN)
              ? (JSON.parse(lsGet(LS_SEEN) as string) as string[])
              : null;
        return Array.isArray(raw) ? raw : [];
      } catch {
        return [];
      }
    },
    async saveUpgradeBackup(r) {
      try {
        if (backend === "kv") {
          const k = resolveKv();
          if (k) {
            await k.set("notify.upgradeBackup", r);
            return;
          }
        }
        lsSet("aibox.upgradeBackup", JSON.stringify(r));
      } catch {
        /* 尽力而为 */
      }
    },
    async loadUpgradeBackup() {
      try {
        const raw =
          backend === "kv"
            ? await resolveKv()?.get<UpgradeBackupRecord>("notify.upgradeBackup")
            : lsGet("aibox.upgradeBackup")
              ? (JSON.parse(lsGet("aibox.upgradeBackup") as string) as UpgradeBackupRecord)
              : null;
        return raw && typeof raw.path === "string" ? raw : null;
      } catch {
        return null;
      }
    },
    async wasSeen(key) {
      try {
        return (await this.loadSeen()).includes(key);
      } catch {
        return false;
      }
    },
    async loadNotice() {
      try {
        const raw =
          backend === "kv"
            ? await resolveKv()?.get<NoticeLocal>(KV_NOTICE)
            : lsGet(LS_NOTICE)
              ? (JSON.parse(lsGet(LS_NOTICE) as string) as unknown)
              : null;
        // 任何脏形状 → 默认值（已读记录坏了最多是「再打扰一次」，不该阻塞消息中心）
        return normalizeNoticeLocal(raw);
      } catch {
        return normalizeNoticeLocal(null);
      }
    },
    async saveNotice(l) {
      try {
        if (backend === "kv") {
          const k = resolveKv();
          if (k) {
            await k.set(KV_NOTICE, l);
            return;
          }
        }
        lsSet(LS_NOTICE, JSON.stringify(l));
      } catch {
        /* 尽力而为：写不下去也不影响本次会话 */
      }
    },
    async markSeen(key) {
      try {
        const seen = await this.loadSeen();
        if (seen.includes(key)) return false;
        const next = [...seen, key].slice(-200);
        if (backend === "kv") {
          const k = resolveKv();
          if (k) {
            await k.set(KV_SEEN, next);
            return true;
          }
        }
        lsSet(LS_SEEN, JSON.stringify(next));
        return true;
      } catch {
        return true;
      }
    },
  };
}
