/**
 * 线上购买：**接线层**（调 Tauri + 定时器；所有判定都在 `state/purchase.ts` 的纯 reducer 里）。
 *
 * 纪律（与 `useLicense` 同一套）：
 * - 配置读不出来 → 按钮不可用但**保留**「去反饋頁取得邀請碼」的旧路（断网不是「不支持」）；
 * - 轮询失败不清空单号、不假装成功 —— 单号还在，用户下一轮还能等到；
 * - 30 分钟超时用 `pollExpired` 判定（reducer 不管时间，只认事件）；
 * - 付完款后**自动**启用本机：有令牌走 `licenseAdoptToken`（不再打一次服务端），
 *   没令牌走既有 `licenseActivate`（服务端幂等，会补发令牌）。
 */
import { useCallback, useEffect, useReducer, useRef } from "react";
import { api } from "../net/client";
import { licensePlatform } from "./useLicense";
import {
  INITIAL_PURCHASE,
  PURCHASE_POLL_INTERVAL_MS,
  isCompleted,
  orderStatusEvent,
  pollExpired,
  purchaseReducer,
  shouldPoll,
  type PurchaseState,
} from "../state/purchase";

export interface PurchaseRuntime {
  state: PurchaseState;
  /** 建单中（按钮忙态） */
  starting: boolean;
  /** 建单（点「線上購買邀請碼」） */
  start: () => Promise<void>;
  /** 停止轮询（单号保留，链接还能复制/付款） */
  cancel: () => void;
  /** 付完款后手动重试「启用本机」（自动跑失败时用） */
  complete: () => Promise<boolean>;
}

function codeOf(e: unknown): string | null {
  return typeof e === "object" && e !== null && "code" in e
    ? String((e as { code: unknown }).code)
    : null;
}

/**
 * @param onActivated 本机启用成功后的回读（设置页传 `rt.refresh`）
 */
export function usePurchase(onActivated: () => void | Promise<void>): PurchaseRuntime {
  const [state, dispatch] = useReducer(purchaseReducer, INITIAL_PURCHASE);
  const alive = useRef(true);
  const completedRef = useRef<string | null>(null);
  const refreshRef = useRef(onActivated);
  refreshRef.current = onActivated;

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  // 公开配置：挂载时读一次（服务端开关随时可能关，不能硬编码）
  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const config = await api.licensePurchaseConfig();
        if (!cancelled) dispatch({ type: "configLoaded", config });
      } catch (e) {
        if (!cancelled) dispatch({ type: "configFailed", code: codeOf(e) });
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  const start = useCallback(async () => {
    dispatch({ type: "start" });
    try {
      const order = await api.licensePurchaseStart(licensePlatform(), __APP_VERSION__);
      if (alive.current) dispatch({ type: "orderCreated", order, now: Date.now() });
    } catch (e) {
      if (!alive.current) return;
      const code = codeOf(e);
      dispatch({ type: "startFailed", code });
      // 已经激活（服务端口径）= 不是错误：回读一次让界面变诚实
      if (code === "LICENSE_DEVICE_ALREADY_ACTIVE") void refreshRef.current();
    }
  }, []);

  const cancel = useCallback(() => {
    dispatch({ type: "cancel" });
  }, []);

  const complete = useCallback(async (): Promise<boolean> => {
    if (!isCompleted(state) || !state.code) return false;
    try {
      if (state.token) {
        // payload 一起落盘：抽奖号是付完款才知道的内容，别等 6 小时静默校验
        await api.licenseAdoptToken(state.code, state.token, state.payload ?? undefined);
      } else {
        // 没令牌就走既有激活流程（服务端幂等，并会补发令牌）
        await api.licenseActivate(state.code, licensePlatform(), __APP_VERSION__);
      }
      await refreshRef.current();
      return true;
    } catch (e) {
      if (alive.current) dispatch({ type: "pollFailed", code: codeOf(e) });
      return false;
    }
  }, [state]);

  // 付完款 → 自动启用（每张单只尝试一次；失败可由用户手动重试）
  useEffect(() => {
    if (!isCompleted(state) || !state.code) return;
    const stamp = `${state.order?.reference ?? ""}:${state.code}`;
    if (completedRef.current === stamp) return;
    completedRef.current = stamp;
    void complete();
  }, [state, complete]);

  // 轮询：3 秒一次，最长 30 分钟（超时由纯函数判定）
  useEffect(() => {
    if (!shouldPoll(state)) return;
    const reference = state.order?.reference;
    if (!reference) return;
    const timer = setInterval(() => {
      if (pollExpired(state, Date.now())) {
        dispatch({ type: "timeout" });
        return;
      }
      dispatch({ type: "tick" });
      void (async () => {
        try {
          const resp = await api.licenseOrderStatus(reference);
          const event = orderStatusEvent(resp);
          if (event && alive.current) dispatch(event);
        } catch (e) {
          if (alive.current) dispatch({ type: "pollFailed", code: codeOf(e) });
        }
      })();
    }, PURCHASE_POLL_INTERVAL_MS);
    return () => clearInterval(timer);
  }, [state]);

  return { state, starting: state.phase === "purchasing", start, cancel, complete };
}
