/**
 * 本体自动更新（阶段 1）编排：**启动 60s 后查一次，之后每 6h**。
 *
 * 职责（只做「拿到新版本并暂存」，不做自我替换）：
 * 1. 定时检查（`selfupdate_check`，双源 + 5min 缓存）；
 * 2. 有新版 + 空闲 + 档位不是 off → `selfupdate_stage`（下载 + 校验 + 暂存）；
 * 3. 订阅 `selfupdate_progress` 事件给出真实进度；
 * 4. 记录「上次检查时间」（只用于展示，不参与安全判定）。
 *
 * 安全边界全在 Rust：只认本项目 https Releases、摘要不符即丢弃、绝不降级。
 * 这里任何失败都静默（下轮再试）—— 自动更新不该在界面上制造噪音。
 */
import { useCallback, useEffect, useRef, useState } from "react";
import {
  api,
  onEvent,
  type SelfUpdateAuto,
  type SelfUpdateCheck,
  type SelfUpdateSource,
  type SelfUpdateState,
} from "../net/client";
import {
  SELFUPDATE_PERIOD_MS,
  SELFUPDATE_START_DELAY_MS,
  createSelfUpdateMemoryStore,
  shouldAutoDownload,
} from "../state/selfUpdate";

export interface SelfUpdateProgress {
  downloaded: number;
  total?: number;
}

export interface SelfUpdateRuntime {
  state: SelfUpdateState | null;
  check: SelfUpdateCheck | null;
  /** 正在下载时的真实进度（不在下载 → null） */
  progress: SelfUpdateProgress | null;
  /** 正在检查/下载（按钮防抖 + 文案） */
  checking: boolean;
  /** 上次检查时间（epoch ms；从未检查 → null） */
  lastCheckMs: number | null;
  /** 立即检查（用户主动 → 失败也静默，但会刷新时间） */
  checkNow: () => void;
  /** 写档位（install | download | off） */
  setAuto: (mode: SelfUpdateAuto) => Promise<void>;
  /** 写下载源顺序（auto | mirror | github） */
  setSource: (source: SelfUpdateSource) => Promise<void>;
  /** 已暂存（下好 + 校验通过）的新版本 */
  staged: SelfUpdateState["staged"];
}

export function useSelfUpdate(busy: boolean): SelfUpdateRuntime {
  const [state, setState] = useState<SelfUpdateState | null>(null);
  const [check, setCheck] = useState<SelfUpdateCheck | null>(null);
  const [progress, setProgress] = useState<SelfUpdateProgress | null>(null);
  const [checking, setChecking] = useState(false);
  const [lastCheckMs, setLastCheckMs] = useState<number | null>(null);
  const store = useRef(createSelfUpdateMemoryStore()).current;
  const inFlight = useRef(false);
  // 异步回调里读最新「是否在装上应用」——不因闭包捕获旧值而抢占带宽
  const busyRef = useRef(busy);
  busyRef.current = busy;

  const runCycle = useCallback(
    async (force = false) => {
      if (inFlight.current) return;
      inFlight.current = true;
      setChecking(true);
      try {
        const st = await api.selfUpdateStatus();
        setState(st);
        setLastCheckMs((await store.load()).lastCheckMs ?? null);
        if (st.auto === "off" && !force) return;
        const result = await api.selfUpdateCheck(force);
        setCheck(result);
        const at = Date.now();
        await store.save({ lastCheckMs: at, latestVersion: result.latestVersion });
        setLastCheckMs(at);
        if (!shouldAutoDownload(st.auto, result.hasUpdate, busyRef.current)) return;
        const outcome = await api.selfUpdateStage();
        if (outcome.status === "staged" || outcome.status === "cached") {
          setState(await api.selfUpdateStatus());
        }
      } catch {
        /* 静默：网络/磁盘失败下轮再试，不打扰用户 */
      } finally {
        inFlight.current = false;
        setChecking(false);
        setProgress(null);
      }
    },
    [store],
  );

  // 首屏状态（纯本地读，无网络）
  useEffect(() => {
    void api
      .selfUpdateStatus()
      .then(setState)
      .catch(() => undefined);
    void store.load().then((m) => setLastCheckMs(m.lastCheckMs ?? null));
  }, [store]);

  // 节奏：启动 60s 后首查，之后每 6h（定时器在窗口隐藏时同样有效）
  useEffect(() => {
    const first = window.setTimeout(() => void runCycle(), SELFUPDATE_START_DELAY_MS);
    const period = window.setInterval(() => void runCycle(), SELFUPDATE_PERIOD_MS);
    return () => {
      window.clearTimeout(first);
      window.clearInterval(period);
    };
  }, [runCycle]);

  // 真实进度（Rust 每 512KB 一次）
  useEffect(
    () =>
      onEvent((e) => {
        if (e.event === "selfupdate_progress") setProgress(e.payload);
      }),
    [],
  );

  const checkNow = useCallback(() => void runCycle(true), [runCycle]);

  const setAuto = useCallback(async (mode: SelfUpdateAuto) => {
    try {
      setState(await api.selfUpdateAutoSet(mode));
    } catch {
      /* 写失败：保持原档位（下次打开设置页会重新读真值） */
    }
  }, []);

  const setSource = useCallback(async (source: SelfUpdateSource) => {
    try {
      setState(await api.selfUpdateSourceSet(source));
    } catch {
      /* 同上：失败保持原值，不假装写成功 */
    }
  }, []);

  return {
    state,
    check,
    progress,
    checking,
    lastCheckMs,
    checkNow,
    setAuto,
    setSource,
    staged: state?.staged,
  };
}
