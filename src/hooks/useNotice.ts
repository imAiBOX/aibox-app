/**
 * 消息中心（公告 / 定向消息）的**运行时**：拉取节奏 + 本地状态 + 通知投递。
 *
 * 规格：`docs/internal/NOTICE-CENTER-AND-GATE-20261212.md`（§4 可见范围 / §5 诚实边界 / §7 额度）。
 *
 * 时机（和服务端额度对齐，别随意加密）：
 * - 启动 **2.5 秒后**拉一次（先让首屏画完，也别和 registry / 更新检查抢连接）；
 * - 之后 `pollIntervalMs`：前台 5 分钟 / 后台 60 分钟，**±20% 抖动**；
 * - 窗口重新可见 / 用户打开消息中心 → 立刻补拉一次（缓存超过 60 秒才算）；
 * - 结果 **304 → 保留旧列表**；**失败 → 静默**（不弹错、不清空），但退避时间照写。
 *
 * 通知纪律：
 * - 普通公告：用户关掉「消息中心」通知、或处于免打扰时段 → 不发（也不标记，醒来还能补）；
 * - **紧急公告无视偏好与免打扰**：只能靠本地 `seen` 去重，同一条只弹一次；
 * - 投递成功才写 `seen`（用户拒授权时，下次启动还能补一条）。
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { notifyDesktop } from "../lib/notify";
import { fetchNotice, postNoticeRead } from "../lib/noticeApi";
import { isQuietNow, type NotifyPrefs, type NotifyStore } from "../state/notifyPrefs";
import {
  EMPTY_NOTICE_LOCAL,
  markAllRead as markAllReadState,
  markRead as markReadState,
  markSeen,
  notifyCandidates,
  pickUrgentBanner,
  pollIntervalMs,
  reportPayload,
  touchFetch,
  unreadCount,
  type NoticeItem,
  type NoticeLocal,
} from "../state/notice";

/** 启动后多久拉第一次（让首屏先画完）。 */
export const NOTICE_START_DELAY_MS = 2_500;

/**
 * 两次拉取之间的最小间隔。
 *
 * 为什么需要：窗口获得焦点、可见性变化、用户点开消息中心 —— 三个事件可能在同一秒里全触发。
 * 60 秒门把它们压成一次请求（服务端也有一层 `Cache-Control: max-age=60`，这里是不依赖它）。
 */
export const NOTICE_MIN_GAP_MS = 60_000;

export interface NoticeRuntime {
  items: NoticeItem[];
  local: NoticeLocal;
  /** 未读数（左栏 ✉ 角标 / 标题栏） */
  unread: number;
  /** 正在拉取（面板顶部可显示「更新中」；空列表时用于区分「加载中」与「真的没有」） */
  loading: boolean;
  /** 启动时该强制弹出的紧急公告（弹过即清空；**不提供「以后不再提醒」**） */
  urgent: NoticeItem | null;
  /** 拉一次（`force` = 无视 60 秒门；打开面板/可见性变化时用） */
  refresh: (force?: boolean) => Promise<void>;
  markRead: (id: string) => void;
  markAllRead: () => void;
  dismissUrgent: () => void;
}

export interface NoticeOptions {
  /** 界面语言（服务端做小写归一；`zh-CN` 原样传） */
  lang: string;
  /** 完整 deviceHash（64 hex）；空 = 设备 ID 还没读出来（此时不拉，免得拿不到定点消息） */
  deviceId: string;
  /** 是否已激活（服务端按 audience 过滤；不声明只收通用条目） */
  active: boolean;
  prefs: NotifyPrefs;
  prefsLoaded: boolean;
  /** 与通知偏好共用同一个存储（真机 SQLite kv / 浏览器 localStorage / 测试内存） */
  store: NotifyStore;
}

export function useNotice({
  lang,
  deviceId,
  active,
  prefs,
  prefsLoaded,
  store,
}: NoticeOptions): NoticeRuntime {
  const { t } = useTranslation();
  const [items, setItems] = useState<NoticeItem[]>([]);
  const [local, setLocal] = useState<NoticeLocal>(EMPTY_NOTICE_LOCAL);
  const [loading, setLoading] = useState(false);
  const [urgent, setUrgent] = useState<NoticeItem | null>(null);

  const localRef = useRef<NoticeLocal>(EMPTY_NOTICE_LOCAL);
  const itemsRef = useRef<NoticeItem[]>([]);
  itemsRef.current = items;
  const prefsRef = useRef(prefs);
  prefsRef.current = prefs;
  const prefsLoadedRef = useRef(prefsLoaded);
  prefsLoadedRef.current = prefsLoaded;
  /** 挂载守卫：卸载后的异步回调不许再写状态（React 会警告，也会写出「幽灵」已读） */
  const aliveRef = useRef(true);
  /** 本地状态是否已读出（没读出来就拉，会把已读记录覆盖成空） */
  const loadedRef = useRef<Promise<void> | null>(null);
  /** 紧急弹层每次启动只判断一次（之后靠 seen 去重） */
  const urgentCheckedRef = useRef(false);

  useEffect(() => {
    aliveRef.current = true;
    return () => {
      aliveRef.current = false;
    };
  }, []);

  const persist = useCallback(
    (next: NoticeLocal) => {
      localRef.current = next;
      setLocal(next);
      void store.saveNotice(next);
    },
    [store],
  );

  // 首屏：读本地状态（已读/已弹/ETag）。任何失败 → 默认值（`loadNotice` 内部已兜底）
  useEffect(() => {
    let alive = true;
    loadedRef.current = store.loadNotice().then((s) => {
      if (!alive) return;
      localRef.current = s;
      setLocal(s);
    });
    return () => {
      alive = false;
    };
  }, [store]);

  const refresh = useCallback(
    async (force = false) => {
      // 设备 ID 还没读出来 → 先不拉：没有它，定点消息（「送你一个激活码」）一条都收不到
      if (!deviceId) return;
      const loaded = loadedRef.current;
      // 本地状态还没读出来 → 这次算了（否则会拿空的已读记录覆盖磁盘上那份）
      if (!loaded) return;
      await loaded;
      if (!aliveRef.current) return;
      const startedAt = Date.now();
      const cur = localRef.current;
      if (!force && cur.lastFetchAt > 0 && startedAt - cur.lastFetchAt < NOTICE_MIN_GAP_MS) return;

      setLoading(true);
      const res = await fetchNotice({ lang, deviceId, active }, cur.etag);
      if (!aliveRef.current) return;
      setLoading(false);

      if (res.status !== "ok") {
        // 失败 / 304 都**保留旧列表**：前者是网络问题，后者是内容没变。
        // 只更新退避时间 —— 断网时不能让可见性变化变成重试风暴。
        persist(touchFetch(cur, startedAt));
        return;
      }

      const fetchedAt = Date.now();
      let next = touchFetch(cur, fetchedAt, res.etag);

      // ① 紧急弹层：每次启动只判断一次（之后的紧急公告走系统通知，不再抢屏幕）
      let banner: NoticeItem | null = null;
      if (!urgentCheckedRef.current) {
        urgentCheckedRef.current = true;
        banner = pickUrgentBanner(res.items, next);
        if (banner) {
          setUrgent(banner);
          // 弹过就记：用户关掉后不该在下一次轮询又弹出来（「同一条只弹一次」）
          next = markSeen(next, [banner.id], fetchedAt);
        }
      }

      setItems(res.items);

      // ② 系统通知：紧急无视偏好与免打扰；普通公告看偏好 + 免打扰
      const candidates = notifyCandidates(res.items, cur);
      if (candidates.length > 0) {
        const quiet = isQuietNow(prefsRef.current);
        const allowNormal = prefsLoadedRef.current && prefsRef.current.notice !== false && !quiet;
        const delivered: string[] = [];
        for (const item of candidates) {
          if (item.id === banner?.id) continue; // 弹层已经让人看见了，不重复打扰
          if (!item.urgent && !allowNormal) continue;
          const ok = await notifyDesktop(t("notice.notifyTitle"), item.title);
          if (ok) delivered.push(item.id);
        }
        if (delivered.length > 0) next = markSeen(next, delivered, Date.now());
      }

      // ③ 每日一次已读聚合上报（失败静默、不重试 —— 它只是统计）
      const report = reportPayload(deviceId, next, res.items, Date.now());
      if (report) {
        next = { ...next, lastReportAt: Date.now() };
        void postNoticeRead(report);
      }

      persist(next);
    },
    [active, deviceId, lang, persist, t],
  );

  /**
   * 轮询（`setTimeout` 链而不是 `setInterval`）。
   *
   * 为什么用链：间隔是**每次重算**的（可见性变了就该换节奏、还有 ±20% 抖动），
   * `setInterval` 只能在创建时定死；而隐藏 60 分钟后的那次醒来必须用新间隔。
   */
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | null = null;
    const visible = () =>
      typeof document === "undefined" || document.visibilityState !== "hidden";
    const scheduleNext = () => {
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => {
        void refresh(true);
        scheduleNext();
      }, pollIntervalMs(visible()));
    };
    const start = setTimeout(() => {
      void refresh(true);
      scheduleNext();
    }, NOTICE_START_DELAY_MS);
    const onVisible = () => {
      // 节奏重排（隐藏 ↔ 可见 12 倍差）；回到前台且距上次超过 60 秒就立刻补拉
      scheduleNext();
      if (visible()) void refresh(false);
    };
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisible);
    }
    if (typeof window !== "undefined") {
      window.addEventListener("focus", onVisible);
    }
    return () => {
      clearTimeout(start);
      if (timer) clearTimeout(timer);
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisible);
      }
      if (typeof window !== "undefined") {
        window.removeEventListener("focus", onVisible);
      }
    };
  }, [refresh]);

  const markRead = useCallback(
    (id: string) => {
      if (!id || localRef.current.read[id]) return;
      persist(markReadState(localRef.current, [id], Date.now()));
    },
    [persist],
  );

  const markAllRead = useCallback(() => {
    const next = markAllReadState(localRef.current, itemsRef.current, Date.now());
    if (next === localRef.current) return;
    persist(next);
  }, [persist]);

  const dismissUrgent = useCallback(() => setUrgent(null), []);

  return {
    items,
    local,
    unread: unreadCount(items, local),
    loading,
    urgent,
    refresh,
    markRead,
    markAllRead,
    dismissUrgent,
  };
}
