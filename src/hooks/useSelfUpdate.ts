/**
 * 本体自动更新编排：**启动 60s 后查一次，之后每 6h**。
 *
 * 职责：
 * 1. 定时检查（`selfupdate_check`，双源 + 5min 缓存）；
 * 2. 有新版 + 空闲 + 档位不是 off → `selfupdate_stage`（下载 + 校验 + 暂存）；
 * 3. 订阅 `selfupdate_progress` 事件给出真实进度；
 * 4. 记录「上次检查时间」（只用于展示，不参与安全判定）；
 * 5. 启动时取一次「上次更新留下的提示」（`selfupdate_notice`，读完即删）——
 *    回滚/替换失败的说明只能拿一次，存进状态给设置页显示。
 *
 * 真正的替换在用户点「重启并更新」（`selfupdate_apply`）时才发生：交出去之后
 * App 会自己退出，所以调用方不应期待进程还在。
 *
 * 安全边界全在 Rust：只认本项目 https Releases、摘要不符即丢弃、绝不降级。
 * 这里任何失败都静默（下轮再试）—— 自动更新不该在界面上制造噪音。
 */
import { useCallback, useEffect, useRef, useState } from "react";
import {
  api,
  onEvent,
  type ApplyOutcome,
  type SelfUpdateAuto,
  type RollbackSnapshot,
  type SelfUpdateCheck,
  type SelfUpdateNotice,
  type SelfUpdateSource,
  type SelfUpdateState,
} from "../net/client";
import {
  SELFUPDATE_PERIOD_MS,
  SELFUPDATE_START_DELAY_MS,
  createSelfUpdateMemoryStore,
  noticeId,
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
  /** 当前暂存版本被「替换/启动失败」自动封禁的原因（有值 → 这版自动安装已暂停） */
  stagedBlocked?: string;
  /** 上次更新留下的提示（回滚/替换失败）；可关闭，关掉后本次不再显示 */
  notice: SelfUpdateNotice | null;
  dismissNotice: () => void;
  /** 重启并更新：交给帮助进程换文件（handed-off → App 约 400ms 后自己退出） */
  apply: () => Promise<ApplyOutcome>;
  /** 本机保留的上一版（D1 版本回退的数据来源；没有 → 没有可退回的版本） */
  rollback?: RollbackSnapshot;
  /** 刚被用户退掉的那一版（自动更新不会装回来；手动重试可以） */
  pinned?: { version: string; atMs: number };
  /** 退回上一版：交给帮助进程换文件（handed-off → App 约 400ms 后自己退出） */
  rollbackNow: () => Promise<ApplyOutcome>;
  /** 回读状态（设置页每次打开都调：延迟更新确认后才有快照，早读会看漏） */
  refresh?: () => Promise<void>;
}

export function useSelfUpdate(busy: boolean): SelfUpdateRuntime {
  const [state, setState] = useState<SelfUpdateState | null>(null);
  const [check, setCheck] = useState<SelfUpdateCheck | null>(null);
  const [progress, setProgress] = useState<SelfUpdateProgress | null>(null);
  const [checking, setChecking] = useState(false);
  const [lastCheckMs, setLastCheckMs] = useState<number | null>(null);
  const [notice, setNotice] = useState<SelfUpdateNotice | null>(null);
  const store = useRef(createSelfUpdateMemoryStore()).current;
  const inFlight = useRef(false);
  // 提示去重：状态接口与单独接口都可能取到同一条（同 kind+version+时间 → 只展示一条）
  const seenNotices = useRef<Set<string>>(new Set());
  const acceptNotice = useCallback((n: SelfUpdateNotice | null | undefined) => {
    if (!n) return;
    const id = noticeId(n);
    if (seenNotices.current.has(id)) return;
    seenNotices.current.add(id);
    setNotice(n);
  }, []);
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
        acceptNotice(st.notice);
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
    [store, acceptNotice],
  );

  /**
   * 回读状态（纯本地读，无网络）。
   *
   * 为什么要「再读一次」：首屏那次读发生在启动早期，而**延迟更新确认后写快照**是在
   * 启动几秒后（`confirm_boot_at`）——早读会把「刚刚有了上一版」读成「没有上一版」，
   * 用户升完级第一次进设置页就以为没这个功能。设置页打开时重读一次即可。
   */
  const refresh = useCallback(async () => {
    try {
      const st = await api.selfUpdateStatus();
      setState(st);
      acceptNotice(st.notice);
    } catch {
      /* 读失败保持上一次的值（不假装没有快照） */
    }
  }, [acceptNotice]);

  // 首屏状态
  useEffect(() => {
    void refresh();
    void store.load().then((m) => setLastCheckMs(m.lastCheckMs ?? null));
  }, [refresh, store]);

  // 启动时单独取一次「上次更新留下的提示」（后端读完即删 → 只能取一次）。
  // 失败静默：提示是「额外的解释」，宁可不打扰也不能阻塞启动。
  useEffect(() => {
    void api
      .selfUpdateNotice()
      .then((n) => acceptNotice(n))
      .catch(() => undefined);
  }, [acceptNotice]);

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

  const dismissNotice = useCallback(() => setNotice(null), []);

  // 重启并更新：**不回读状态**（handed-off 后进程就要没了），错误交给调用方展示。
  const apply = useCallback(async () => api.selfUpdateApply(), []);

  // 退回上一版：与 apply 同一条通道，同样不回读状态（换完文件进程就换成旧版了）。
  const rollbackNow = useCallback(async () => api.selfUpdateRollback(), []);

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
    stagedBlocked: state?.stagedBlocked,
    notice,
    dismissNotice,
    apply,
    rollback: state?.rollback,
    pinned: state?.pinned,
    rollbackNow,
    refresh,
  };
}
