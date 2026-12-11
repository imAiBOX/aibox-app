/**
 * 邀请码 / 激活码：状态 + 操作（UI 侧）。
 *
 * 纪律（与 `useSelfUpdate` 同一套习惯）：
 * - 挂载时读一次状态；**失败保留旧值**（读不出来不等于「未激活」，别把人误锁在门外）；
 * - 激活/恢复失败 → 只记人话 key（`licenseErrorKey`），**绝不把原始错误码糊在界面上**；
 * - 成功后立刻回读一次（Rust 是真源，前端不做乐观合并）。
 *
 * 真正的闸门在 Rust 命令层（`commands::require_license`）；这里只是「让用户能激活 + 知道为什么」。
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { api, type LicenseView } from "../net/client";
import { isMacPlatform } from "../platform";
import { licenseErrorKey } from "../state/license";

export interface LicenseRuntime {
  /** 当前状态（读取中 → null；`active` 才是闸门判定） */
  state: LicenseView | null;
  /** 激活/恢复进行中（按钮忙态 + 防重复点击） */
  busy: boolean;
  /** 最近一次失败的人话 i18n key（成功/新一次尝试时清空） */
  errorKey: string | null;
  /** 最近一次失败的机器码（小字，便于反馈时定位） */
  errorCode: string | null;
  /** 用邀请码激活；返回是否成功 */
  activate: (code: string) => Promise<boolean>;
  /** 「這台機器以前啟用過」：按设备指紋找回 */
  restore: () => Promise<boolean>;
  /** 只读回读（**不发校验请求**：连点不该把服务端限速打满） */
  refresh: () => Promise<void>;
}

/** 当前平台串（服务端只用于统计；`macos` / `windows`）。 */
export function licensePlatform(): string {
  return isMacPlatform() ? "macos" : "windows";
}

export function useLicense(): LicenseRuntime {
  const [state, setState] = useState<LicenseView | null>(null);
  const [busy, setBusy] = useState(false);
  const [errorKey, setErrorKey] = useState<string | null>(null);
  const [errorCode, setErrorCode] = useState<string | null>(null);
  const alive = useRef(true);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  const refresh = useCallback(async () => {
    try {
      const next = await api.licenseState();
      if (alive.current) setState(next);
    } catch {
      // 读不出来 → 保留旧值（不把「读失败」当成「未激活」）
    }
  }, []);

  // 首屏读一次：顶部细条与设置页都要靠它决定显示什么
  useEffect(() => {
    void refresh();
  }, [refresh]);

  /**
   * 周期性回读（60s，只读本地状态文件，不发任何网络请求）。
   *
   * 为什么需要：静默校验（Rust 后台线程，启动 20s 后跑一次）如果判定 `revoked`，
   * 会把本地状态清掉并降级——但那是**别的线程**干的活，前端不知道。
   * 不回读的后果：细条一直不出现，用户点什么都报「需要先启用」，却看不到为什么。
   * 60s 是「够快被发现」与「够省（一次小文件读）」的折中。
   */
  useEffect(() => {
    const timer = setInterval(() => {
      void refresh();
    }, 60_000);
    return () => clearInterval(timer);
  }, [refresh]);

  const fail = useCallback((e: unknown) => {
    const code =
      typeof e === "object" && e !== null && "code" in e
        ? String((e as { code: unknown }).code)
        : null;
    setErrorCode(code);
    setErrorKey(licenseErrorKey(code));
  }, []);

  const activate = useCallback(
    async (code: string): Promise<boolean> => {
      setBusy(true);
      setErrorKey(null);
      setErrorCode(null);
      try {
        const next = await api.licenseActivate(code, licensePlatform(), __APP_VERSION__);
        if (alive.current) setState(next);
        return next.active;
      } catch (e) {
        if (alive.current) fail(e);
        return false;
      } finally {
        if (alive.current) setBusy(false);
      }
    },
    [fail],
  );

  const restore = useCallback(async (): Promise<boolean> => {
    setBusy(true);
    setErrorKey(null);
    setErrorCode(null);
    try {
      const next = await api.licenseRestore();
      if (alive.current) setState(next);
      return next.active;
    } catch (e) {
      if (alive.current) fail(e);
      return false;
    } finally {
      if (alive.current) setBusy(false);
    }
  }, [fail]);

  return { state, busy, errorKey, errorCode, activate, restore, refresh };
}

/**
 * 未接线时的空状态（设置页/测试可打开而不需要真实后端）。
 * `active: false` 是刻意的：**没有状态就是未激活**（fail-closed），
 * 但 `state: null` 让细条不闪 —— 见 `bannerVisible`。
 */
export const EMPTY_LICENSE: LicenseRuntime = {
  state: null,
  busy: false,
  errorKey: null,
  errorCode: null,
  activate: async () => false,
  restore: async () => false,
  refresh: async () => undefined,
};
