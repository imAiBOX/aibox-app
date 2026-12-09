/**
 * 公告 / 广告位的渲染时钟。
 *
 * 时机（刻意保守，内容位不该抢带宽抢 CPU）：
 * - 启动 **3 秒后**拉一次（不阻塞首屏、不和 registry / 更新检查抢连接）；
 * - 之后每 **6 小时**一次；
 * - 窗口重新可见且距上次拉取超过 **30 分钟**时补拉一次（用户回来看到的是新鲜内容）。
 *
 * 失败一律静默：`fetchBoard` 返回 `null` 时**保留当前显示**（通常来自磁盘缓存），
 * 绝不因为一块可选内容而弹错、清空或重试风暴。
 */
import { useCallback, useEffect, useRef, useState } from "react";
import {
  DEFAULT_SLOT,
  RENDERED_SLOTS,
  cacheUsable,
  fetchBoard,
  makeCache,
  pickBoardItem,
  readCache,
  writeCache,
  type BoardItem,
} from "../lib/board";

/** 启动后多久拉第一次（让首屏先画完）。 */
export const BOARD_START_DELAY_MS = 3_000;
/** 常规刷新周期。 */
export const BOARD_PERIOD_MS = 6 * 60 * 60 * 1000;
/** 窗口重新可见时，缓存超过这么久就补拉。 */
export const BOARD_STALE_MS = 30 * 60 * 1000;

/** 该不该去拉？（从未拉过 → 该；距上次超过 `BOARD_STALE_MS` → 该） */
export function shouldRefresh(lastFetchAt: number | null, now: number): boolean {
  if (lastFetchAt === null) return true;
  return now - lastFetchAt >= BOARD_STALE_MS;
}

/**
 * 订阅一个槽位的内容。
 *
 * 只在 [`RENDERED_SLOTS`] 里的槽位会真的发请求——预留槽位即使后台打开了，
 * 这一版也不画、不拉（省一次 KV 读，也避免「开了却看不见」的神秘现象）。
 */
export function useBoard(lang: string, slot: string = DEFAULT_SLOT): BoardItem | null {
  const [item, setItem] = useState<BoardItem | null>(null);
  const lastFetch = useRef<number | null>(null);
  const alive = useRef(true);
  const enabled = RENDERED_SLOTS.includes(slot as (typeof RENDERED_SLOTS)[number]);

  const refresh = useCallback(
    async (force: boolean) => {
      if (!enabled) return;
      if (!force && !shouldRefresh(lastFetch.current, Date.now())) return;
      const items = await fetchBoard(slot, lang);
      if (!alive.current || items === null) return; // 失败 → 保留现有内容
      const now = Date.now();
      lastFetch.current = now;
      setItem(pickBoardItem(items));
      await writeCache(makeCache(slot, lang, items, now));
    },
    [enabled, slot, lang],
  );

  useEffect(() => {
    alive.current = true;
    if (!enabled) return;
    // 先用磁盘缓存把上次的内容画出来（断网也照常），再去后台拉新的
    void (async () => {
      const cached = await readCache();
      if (!alive.current) return;
      if (cacheUsable(cached, slot, lang, Date.now())) {
        lastFetch.current = cached!.fetchedAt;
        setItem(pickBoardItem(cached!.items));
      } else {
        setItem(null); // 语言/槽位变了或已过期 → 不显示旧内容
      }
    })();

    const startTimer = setTimeout(() => void refresh(true), BOARD_START_DELAY_MS);
    const periodTimer = setInterval(() => void refresh(true), BOARD_PERIOD_MS);
    const onVisible = () => {
      if (typeof document !== "undefined" && document.visibilityState === "hidden") return;
      void refresh(false);
    };
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisible);
    }
    if (typeof window !== "undefined") {
      window.addEventListener("focus", onVisible);
    }
    return () => {
      alive.current = false;
      clearTimeout(startTimer);
      clearInterval(periodTimer);
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisible);
      }
      if (typeof window !== "undefined") {
        window.removeEventListener("focus", onVisible);
      }
    };
  }, [enabled, slot, lang, refresh]);

  return item;
}
