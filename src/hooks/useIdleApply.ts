/**
 * 空闲静默升级的编排（判定在 `state/idleApply.ts`，这里只管计时与调用）。
 *
 * 挂载后每 30 秒看一次「现在能不能悄悄换版本」：
 * - 档位 `install` + 有暂存 + 没在装东西 + 用户确实很久没动；
 * - 命中就调 `selfupdate_idle_apply`（Rust 会再判一遍），成功即退出、帮助进程换完文件
 *   带 `--aibox-silent` 重启——用户看到的是「托盘图标闪一下」，不是窗口。
 *
 * 失败/被拒一律静默：下个周期还会试，绝不弹窗，绝不循环重启（同版本只试一次）。
 */
import { useEffect, useRef } from "react";
import { api } from "../net/client";
import type { SelfUpdateAuto } from "../net/client";
import type { Status } from "../state/types";
import { shouldIdleApply } from "../state/idleApply";

/** 检查周期：30 秒（判定本身很便宜） */
const TICK_MS = 30_000;

export function useIdleApply(input: {
  auto?: SelfUpdateAuto | null;
  staged?: { version: string; stagedAtMs?: number } | null;
  status: Status;
}): void {
  const { auto, staged, status } = input;
  const visibleRef = useRef(typeof document === "undefined" ? true : document.visibilityState === "visible");
  const lastActiveRef = useRef(Date.now());
  const triedRef = useRef<string[]>([]);
  const busyRef = useRef(false);
  const statusRef = useRef(status);
  statusRef.current = status;

  // 用户交互 / 窗口显隐 → 刷新「最后一次活跃」
  useEffect(() => {
    if (typeof document === "undefined") return;
    const touch = () => {
      lastActiveRef.current = Date.now();
    };
    const onVis = () => {
      visibleRef.current = document.visibilityState === "visible";
      touch();
      // 窗口刚藏起来那一刻不算「闲了 5 分钟」——从藏起来开始重新计时
    };
    const events: (keyof DocumentEventMap)[] = ["pointerdown", "keydown", "wheel", "touchstart"];
    for (const e of events) document.addEventListener(e, touch, { passive: true });
    document.addEventListener("visibilitychange", onVis);
    return () => {
      for (const e of events) document.removeEventListener(e, touch);
      document.removeEventListener("visibilitychange", onVis);
    };
  }, []);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const id = window.setInterval(() => {
      if (busyRef.current) return;
      const decision = shouldIdleApply({
        auto,
        stagedVersion: staged?.version ?? null,
        stagedAtMs: staged?.stagedAtMs ?? null,
        status: statusRef.current,
        windowVisible: visibleRef.current,
        idleMs: Date.now() - lastActiveRef.current,
        nowMs: Date.now(),
        triedVersions: triedRef.current,
      });
      if (!decision.apply) return;
      busyRef.current = true;
      triedRef.current = [...triedRef.current, decision.version];
      void api
        .selfUpdateIdleApply()
        .catch(() => undefined)
        .finally(() => {
          busyRef.current = false;
        });
    }, TICK_MS);
    return () => window.clearInterval(id);
  }, [auto, staged?.version, staged?.stagedAtMs]);
}
