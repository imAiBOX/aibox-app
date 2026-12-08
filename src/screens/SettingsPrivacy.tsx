/**
 * 设置-隐私与数据：匿名使用数据的**唯一开关**。
 *
 * 产品裁决（默认静默采集 + 一键关闭）在这里落地，且必须「说人话、写清楚边界」：
 * - 采什么：系统/硬件画像 + 事件（装了/启动了/每日一次）；**不采**用户名、主机名、
 *   序列号、文件内容、窗口标题、剪贴板、IP；
 * - 关掉 = 一条都不再发（本地开关，不追回已发出的）；
 * - 重置标识 = 换一个新随机 ID，后台统计连续性会断一次（如实说明，不粉饰）。
 *
 * 状态真值在 Rust（`telemetry_status`），本地只做乐观更新，失败回读覆盖。
 */
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type TelemetryState } from "../net/client";
import { siteUrl } from "../lib/links";
import { openExternal } from "../lib/openExternal";

export default function SettingsPrivacy() {
  const { t, i18n } = useTranslation();
  const [state, setState] = useState<TelemetryState | null>(null);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [confirmReset, setConfirmReset] = useState(false);
  const [resetDone, setResetDone] = useState(false);

  useEffect(() => {
    void api
      .telemetryStatus()
      .then(setState)
      .catch(() => setFailed(true));
  }, []);

  const toggle = useCallback(async () => {
    const next = !(state?.enabled ?? true);
    setBusy(true);
    setFailed(false);
    // 乐观更新：开关要「立刻动」，但真值以 Rust 回读为准
    setState((s) => (s ? { ...s, enabled: next } : s));
    try {
      setState(await api.telemetrySetEnabled(next));
    } catch {
      setFailed(true);
      setState(await api.telemetryStatus().catch(() => null));
    } finally {
      setBusy(false);
    }
  }, [state?.enabled]);

  const reset = useCallback(async () => {
    setBusy(true);
    setFailed(false);
    setResetDone(false);
    try {
      setState(await api.telemetryResetId());
      setResetDone(true);
    } catch {
      setFailed(true);
    } finally {
      setConfirmReset(false);
      setBusy(false);
    }
  }, []);

  const enabled = state?.enabled ?? true;
  const privacy = siteUrl("/privacy/", i18n.resolvedLanguage);

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto pr-1">
      <p className="text-xs leading-relaxed text-aibox-text2">{t("privacy.intro")}</p>

      {/* 总开关（默认开） */}
      <section className="rounded-[6px] border border-aibox-line bg-aibox-raised p-4">
        <div className="flex items-center justify-between gap-3">
          <h3 className="font-display text-sm font-semibold text-aibox-cream">
            {t("privacy.enabledTitle")}
          </h3>
          <button
            type="button"
            role="switch"
            aria-checked={enabled}
            aria-label={t("privacy.enabledTitle")}
            disabled={busy}
            onClick={() => void toggle()}
            className={[
              "h-6 w-11 shrink-0 rounded-full border transition-colors disabled:opacity-50",
              enabled ? "border-aibox-green bg-aibox-green/30" : "border-aibox-line bg-aibox-bg",
            ].join(" ")}
          >
            <span
              className={[
                "block h-4 w-4 rounded-full transition-transform",
                enabled ? "translate-x-6 bg-aibox-green" : "translate-x-1 bg-aibox-text2",
              ].join(" ")}
            />
          </button>
        </div>
        <p className="mt-2 text-xs leading-relaxed text-aibox-text2">
          {enabled ? t("privacy.enabledDesc") : t("privacy.disabledDesc")}
        </p>
        <dl className="mt-3 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 font-mono text-[11px]">
          <dt className="text-aibox-text2">{t("privacy.collectLabel")}</dt>
          <dd className="text-aibox-text1">{t("privacy.collectWhat")}</dd>
          <dt className="text-aibox-text2">{t("privacy.neverLabel")}</dt>
          <dd className="text-aibox-text1" data-testid="privacy-never">
            {t("privacy.neverWhat")}
          </dd>
        </dl>
        <button
          type="button"
          onClick={() => void openExternal(privacy)}
          className="mt-3 rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green"
        >
          {t("privacy.openPolicy")}
        </button>
      </section>

      {/* 匿名标识（可重置；如实说明影响） */}
      <section className="rounded-[6px] border border-aibox-line bg-aibox-raised p-4">
        <h3 className="font-display text-sm font-semibold text-aibox-cream">
          {t("privacy.idTitle")}
        </h3>
        <p className="mt-1 break-all font-mono text-xs text-aibox-text1" data-testid="privacy-id">
          {state?.installIdPreview ?? "…"}
        </p>
        <p className="mt-2 text-xs leading-relaxed text-aibox-text2">{t("privacy.idDesc")}</p>
        {confirmReset ? (
          <div className="mt-3 flex flex-wrap items-center gap-2">
            <button
              type="button"
              disabled={busy}
              onClick={() => void reset()}
              className="rounded-[4px] border border-aibox-danger/70 px-3 py-1.5 font-mono text-xs text-aibox-danger hover:bg-aibox-danger/10 disabled:opacity-50"
            >
              {t("privacy.resetConfirm")}
            </button>
            <button
              type="button"
              disabled={busy}
              onClick={() => setConfirmReset(false)}
              className="rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green disabled:opacity-50"
            >
              {t("privacy.resetCancel")}
            </button>
            <span className="text-[11px] text-aibox-text2">{t("privacy.resetWarning")}</span>
          </div>
        ) : (
          <button
            type="button"
            disabled={busy}
            onClick={() => {
              setResetDone(false);
              setConfirmReset(true);
            }}
            className="mt-3 rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green disabled:opacity-50"
          >
            {t("privacy.reset")}
          </button>
        )}
        {resetDone && (
          <p className="mt-2 font-mono text-[11px] text-aibox-green" role="status">
            {t("privacy.resetDone")}
          </p>
        )}
      </section>

      {failed && (
        <p className="font-mono text-[11px] text-aibox-danger" role="alert">
          {t("privacy.failed")}
        </p>
      )}
    </div>
  );
}
