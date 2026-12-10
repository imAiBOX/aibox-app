/**
 * 设置-更新：本体自动更新的**用户决定权**。
 *
 * 为什么单独一栏：AiBOX 常驻后「自动更新」既可能是最大的省心，也可能是最大的惊吓。
 * 所以三档必须显式可选、默认值要写清楚、并且**如实说明边界** ——
 * 自动那一段只做「下好 + 校验 + 放好并告诉你」；真正的替换是用户点
 * 「重启并更新」才发生的（阶段 2），且提示会如实告诉用户「App 现在会自己退出」。
 *
 * 安全信息也如实展示：只从本项目 Releases 走 https、下载后按 sha256 校验、绝不降级；
 * 新版本启动不成功会自动回滚，并把原因写在提示条里（`notice`，后端读完即删）。
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { formatBytes } from "../lib/format";
import { ROLLBACK_BLOCK_TEXT, ROLLBACK_CAVEATS, rollbackBlocker } from "../state/rollback";
import { applyUiPhase, noticeTextKey, progressPercent } from "../state/selfUpdate";
import type { SelfUpdateAuto, SelfUpdateSource } from "../net/client";
import { api } from "../net/client";
import type { SelfUpdateRuntime } from "../hooks/useSelfUpdate";

const SOURCES: { id: SelfUpdateSource; labelKey: string; descKey: string }[] = [
  { id: "auto", labelKey: "update.sourceAuto", descKey: "update.sourceAutoDesc" },
  { id: "mirror", labelKey: "update.sourceMirror", descKey: "update.sourceMirrorDesc" },
];

const MODES: { id: SelfUpdateAuto; labelKey: string; descKey: string }[] = [
  { id: "install", labelKey: "update.autoInstall", descKey: "update.autoInstallDesc" },
  { id: "download", labelKey: "update.autoDownload", descKey: "update.autoDownloadDesc" },
  { id: "off", labelKey: "update.autoOff", descKey: "update.autoOffDesc" },
];

/** epoch ms → 人话时间（无 → 「还没检查过」由调用方给文案） */
function whenText(ms: number, lang: string): string {
  try {
    return new Date(ms).toLocaleString(lang);
  } catch {
    return new Date(ms).toISOString();
  }
}

export default function SettingsUpdate({ rt }: { rt: SelfUpdateRuntime }) {
  const { t, i18n } = useTranslation();
  const [revealErr, setRevealErr] = useState(false);
  /** 正在提交「重启并更新」（按钮 busy 态，防重复点击） */
  const [applying, setApplying] = useState(false);
  /** 退回上一版：确认态（先说要丢什么，再动手）/ 提交中 / 已交出去 */
  const [confirmDowngrade, setConfirmDowngrade] = useState(false);
  const [rollingBack, setRollingBack] = useState(false);
  const [rollbackErr, setRollbackErr] = useState<string | null>(null);
  const [rollbackHandedOff, setRollbackHandedOff] = useState<string | null>(null);
  /** 已交给帮助进程的版本（有值 → 说明「正在重启并更新」，按钮不再可点） */
  const [handedOff, setHandedOff] = useState<string | null>(null);
  /** 没能开始更新的人话原因（后端 detail 优先，其次通用文案） */
  const [applyErr, setApplyErr] = useState<string | null>(null);
  // 档位以 Rust 侧真值为准；本地只在提交瞬间乐观更新（失败会回读覆盖）
  const [mode, setMode] = useState<SelfUpdateAuto | null>(null);
  useEffect(() => {
    if (rt.state?.auto) setMode(rt.state.auto);
  }, [rt.state?.auto]);

  const pick = useCallback(
    (m: SelfUpdateAuto) => {
      setMode(m);
      void rt.setAuto(m).then(() => {
        if (rt.state?.auto && rt.state.auto !== m) setMode(rt.state.auto);
      });
    },
    [rt],
  );

  const openFolder = useCallback(async () => {
    setRevealErr(false);
    const dir = rt.state?.stagingDir;
    if (!dir) return;
    try {
      await api.revealDir(dir);
    } catch {
      setRevealErr(true); // 后端只允许打开家目录内路径；失败要说一声，不能点了没反应
    }
  }, [rt.state?.stagingDir]);

  const pct = rt.progress ? progressPercent(rt.progress.downloaded, rt.progress.total) : null;
  const current = rt.state?.currentVersion ?? rt.check?.currentVersion ?? "—";
  /**
   * 每次进这一页都回读一次状态。
   *
   * 首屏那次读在 App 启动早期，而「延迟更新确认后写上一版快照」发生在启动几秒后
   * （`confirm_boot_at`）—— 不回读的话，用户升完级第一次打开设置页会看到
   * 「还没有保留可退回的版本」，以为没这个功能。
   */
  const { refresh } = rt;
  const refreshedOnce = useRef(false);
  useEffect(() => {
    if (refreshedOnce.current) return;
    refreshedOnce.current = true;
    void refresh?.();
  }, [refresh]);

  // 本机保留的上一版能不能退（同版本/更新版本/没快照都不画可点按钮）
  const blocker = rollbackBlocker(rt.rollback, current);
  const latest = rt.check?.latestVersion ?? "—";
  const staged = rt.staged;
  const stagedVersion = staged?.version;

  /**
   * 重启并更新（阶段 2）：成功交出去后 App 约 400ms 就自己退出，
   * 所以**不回读状态、不期待进程还在** —— 只把「正在重启并更新」说清楚。
   * 失败/没得装 → 把人话原因留在原位，按钮恢复可点。
   */
  const runApply = useCallback(async () => {
    if (applying || handedOff !== null) return;
    setApplying(true);
    setApplyErr(null);
    try {
      const out = await rt.apply();
      const phase = applyUiPhase(out.status);
      if (phase === "handed-off") {
        setHandedOff(out.version ?? stagedVersion ?? "");
      } else if (phase === "no-staged") {
        setApplyErr(out.detail ?? t("update.applyNoStaged"));
      } else {
        setApplyErr(out.detail ?? t("update.applyFailed"));
      }
    } catch {
      // 命令本身就失败（IPC/后端拒绝）→ 人话提示，绝不假装已开始
      setApplyErr(t("update.applyFailed"));
    } finally {
      setApplying(false);
    }
  }, [applying, handedOff, rt, stagedVersion, t]);

  /**
   * 退回上一版（D1）：与「重启并更新」同一条通道 —— 交出去后 App 自己退出，
   * 所以同样**不回读状态**，只把「正在换版本」说清楚。
   */
  const runRollback = useCallback(async () => {
    if (rollingBack || rollbackHandedOff !== null) return;
    setRollingBack(true);
    setRollbackErr(null);
    try {
      const out = await rt.rollbackNow();
      if (applyUiPhase(out.status) === "handed-off") {
        setRollbackHandedOff(out.version ?? rt.rollback?.version ?? "");
      } else {
        setRollbackErr(out.detail ?? t("update.rollbackFailed"));
      }
    } catch {
      setRollbackErr(t("update.rollbackFailed"));
    } finally {
      setRollingBack(false);
    }
  }, [rollingBack, rollbackHandedOff, rt, t]);

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto pr-1">
      {/* 上次更新的结局（回滚 / 替换失败）：后端读完即删 → 这里只说一次，可关闭 */}
      {rt.notice && (
        <div
          className="flex items-start justify-between gap-3 rounded-[6px] border border-aibox-danger/60 bg-aibox-danger/10 px-3 py-2"
          role="status"
          data-testid="selfupdate-notice"
        >
          <p className="text-xs leading-relaxed text-aibox-text1">
            {t(noticeTextKey(rt.notice.kind), {
              version: rt.notice.version,
              reason: rt.notice.reason,
            })}
          </p>
          <button
            type="button"
            onClick={rt.dismissNotice}
            className="shrink-0 font-mono text-[11px] text-aibox-text2 hover:text-aibox-green"
          >
            {t("update.noticeDismiss")}
          </button>
        </div>
      )}

      <p className="text-xs leading-relaxed text-aibox-text2">{t("update.intro")}</p>

      {/* 三档：默认「自动下载」（阶段 1 = 自动下好 + 校验 + 通知） */}
      <section className="rounded-[6px] border border-aibox-line bg-aibox-raised p-4">
        <h3 className="font-display text-sm font-semibold text-aibox-cream">
          {t("update.autoTitle")}
        </h3>
        <div className="mt-3 flex flex-col gap-2">
          {MODES.map((m) => {
            const active = (mode ?? "install") === m.id;
            return (
              <button
                key={m.id}
                type="button"
                role="radio"
                aria-checked={active}
                onClick={() => pick(m.id)}
                className={[
                  "rounded-[4px] border px-3 py-2 text-left transition-colors",
                  active
                    ? "border-aibox-green bg-aibox-green/10"
                    : "border-aibox-line hover:border-aibox-green/60",
                ].join(" ")}
              >
                <span
                  className={[
                    "font-mono text-xs",
                    active ? "text-aibox-green" : "text-aibox-text1",
                  ].join(" ")}
                >
                  {t(m.labelKey)}
                </span>
                <span className="mt-1 block text-xs leading-relaxed text-aibox-text2">
                  {t(m.descKey)}
                </span>
              </button>
            );
          })}
        </div>
        <p className="mt-3 text-[11px] leading-relaxed text-aibox-text2">{t("update.safety")}</p>
      </section>

      {/* 下载源：GitHub 被墙/限速时的第二条路（摘要仍只认 GitHub） */}
      <section className="rounded-[6px] border border-aibox-line bg-aibox-raised p-4">
        <h3 className="font-display text-sm font-semibold text-aibox-cream">
          {t("update.sourceTitle")}
        </h3>
        <div className="mt-3 flex flex-col gap-2">
          {SOURCES.map((s) => {
            const active = (rt.state?.source ?? "auto") === s.id;
            return (
              <button
                key={s.id}
                type="button"
                role="radio"
                aria-checked={active}
                onClick={() => {
                  if (!active) void rt.setSource(s.id);
                }}
                className={[
                  "rounded-[4px] border px-3 py-2 text-left transition-colors",
                  active
                    ? "border-aibox-green bg-aibox-green/10"
                    : "border-aibox-line hover:border-aibox-green/60",
                ].join(" ")}
              >
                <span
                  className={[
                    "font-mono text-xs",
                    active ? "text-aibox-green" : "text-aibox-text1",
                  ].join(" ")}
                >
                  {t(s.labelKey)}
                </span>
                <span className="mt-1 block text-xs leading-relaxed text-aibox-text2">
                  {t(s.descKey)}
                </span>
              </button>
            );
          })}
        </div>
        <p className="mt-3 text-[11px] leading-relaxed text-aibox-text2">{t("update.sourceHint")}</p>
      </section>

      {/* 当前 / 最新 / 上次检查 + 立即检查 */}
      <section className="rounded-[6px] border border-aibox-line bg-aibox-raised p-4">
        <div className="flex items-center justify-between gap-3">
          <h3 className="font-display text-sm font-semibold text-aibox-cream">
            {t("update.versionTitle")}
          </h3>
          <button
            type="button"
            disabled={rt.checking}
            onClick={rt.checkNow}
            className="rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green disabled:opacity-50"
          >
            {rt.checking ? t("update.checking") : t("update.checkNow")}
          </button>
        </div>
        <dl className="mt-3 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 font-mono text-xs">
          <dt className="text-aibox-text2">{t("update.current")}</dt>
          <dd className="text-aibox-text1" data-testid="selfupdate-current">
            {current}
          </dd>
          <dt className="text-aibox-text2">{t("update.latest")}</dt>
          <dd className="text-aibox-text1" data-testid="selfupdate-latest">
            {latest}
          </dd>
          <dt className="text-aibox-text2">{t("update.lastCheck")}</dt>
          <dd className="text-aibox-text1" data-testid="selfupdate-lastcheck">
            {rt.lastCheckMs ? whenText(rt.lastCheckMs, i18n.resolvedLanguage ?? "en") : t("update.neverChecked")}
          </dd>
        </dl>
        {rt.check && !rt.check.hasUpdate && !rt.checking && (
          <p className="mt-2 text-xs text-aibox-green">{t("update.statusLatest")}</p>
        )}

        {/* 下载进度（真实字节；total 未知时不显示假精度） */}
        {rt.progress && (
          <div className="mt-3">
            <p className="font-mono text-[11px] text-aibox-text2">
              {t("update.downloading", {
                done: formatBytes(rt.progress.downloaded),
                total: rt.progress.total ? formatBytes(rt.progress.total) : "?",
              })}
            </p>
            <div className="mt-1 h-1.5 w-full overflow-hidden rounded-full bg-aibox-bg">
              <div
                className="h-full bg-aibox-green transition-[width]"
                style={{ width: `${pct ?? 30}%` }}
                aria-label={t("update.progressLabel")}
              />
            </div>
          </div>
        )}
      </section>

      {/* 已准备好：install 档位 = 退出时静默换文件（下次打开就是新版，全程无提示）；
          download 档位 = 用户自己点「重启并更新」才动文件 */}
      {staged && (
        <section className="rounded-[6px] border border-aibox-green/60 bg-aibox-green/5 p-4">
          <h3 className="font-display text-sm font-semibold text-aibox-green">
            {t("update.readyTitle", { version: staged.version })}
          </h3>
          {mode === "install" ? (
            <p
              className="mt-1 text-xs leading-relaxed text-aibox-text2"
              data-testid="selfupdate-exit-note"
            >
              {t("update.autoInstallExitNote", { version: staged.version })}
            </p>
          ) : (
            <p className="mt-1 text-xs leading-relaxed text-aibox-text2">
              {t("update.readyBody", { size: formatBytes(staged.size) })}
            </p>
          )}
          <p className="mt-2 break-all font-mono text-[11px] text-aibox-text2">{staged.path}</p>

          {/* 这版被「替换/启动失败」自动封禁 → 说明清楚，手动点按钮即视为重试 */}
          {rt.stagedBlocked && (
            <p
              className="mt-2 text-[11px] leading-relaxed text-aibox-danger"
              data-testid="selfupdate-blocked"
            >
              {t("update.applyBlocked", { reason: rt.stagedBlocked })}
            </p>
          )}

          <div className="mt-3 flex flex-wrap items-center gap-2">
            <button
              type="button"
              disabled={applying || handedOff !== null}
              onClick={() => void runApply()}
              className="rounded-[4px] border border-aibox-green bg-aibox-green/15 px-3 py-1.5 font-mono text-xs font-semibold text-aibox-green hover:bg-aibox-green/25 disabled:cursor-not-allowed disabled:opacity-60"
            >
              {applying || handedOff !== null
                ? t("update.restarting")
                : t("update.restartAndUpdate")}
            </button>
            <button
              type="button"
              onClick={() => void openFolder()}
              className="rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green"
            >
              {t("update.openFolder")}
            </button>
          </div>

          {handedOff !== null && (
            <p className="mt-2 text-xs leading-relaxed text-aibox-green">
              {t("update.restartingBody")}
            </p>
          )}
          {applyErr && (
            <p className="mt-2 font-mono text-[11px] leading-relaxed text-aibox-danger" role="alert">
              {applyErr}
            </p>
          )}
          {revealErr && (
            <p className="mt-2 font-mono text-[11px] text-aibox-danger" role="alert">
              {t("update.openFailed")}
            </p>
          )}
        </section>
      )}

      {/* 版本回退（D1）：本机保留的上一版 → 二段确认（先讲清代价）→ 帮助进程换文件重启。
          为什么单独一节：这是「升级失败了怎么办」的唯一退路，藏在日志/官网里等于没有；
          但也绝不能一点就走 —— 会重启、会让新版独有的功能消失，所以先展开代价。 */}
      <section
        className="rounded-[6px] border border-aibox-line bg-aibox-raised p-4"
        data-testid="selfupdate-rollback"
      >
        <h3 className="font-display text-sm font-semibold text-aibox-cream">
          {t("update.rollbackTitle")}
        </h3>
        {blocker === null && rt.rollback ? (
          <>
            <p className="mt-1 text-xs leading-relaxed text-aibox-text1">
              {t("update.rollbackBody", {
                version: rt.rollback.version,
                size: formatBytes(rt.rollback.size),
              })}
            </p>
            <p className="mt-1 break-all font-mono text-[11px] text-aibox-text2">
              {rt.rollback.path}
            </p>
            {rollbackHandedOff === null ? (
              !confirmDowngrade ? (
                <button
                  type="button"
                  onClick={() => {
                    setRollbackErr(null);
                    setConfirmDowngrade(true);
                  }}
                  className="mt-3 rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green"
                  data-testid="selfupdate-rollback-ask"
                >
                  {t("update.rollbackAction", { version: rt.rollback.version })}
                </button>
              ) : (
                <div
                  className="mt-3 rounded-[4px] border border-aibox-danger/50 bg-aibox-danger/5 p-3"
                  data-testid="selfupdate-rollback-confirm"
                >
                  <p className="text-xs font-semibold text-aibox-text1">
                    {t("update.rollbackConfirmTitle", { version: rt.rollback.version })}
                  </p>
                  <ul className="mt-2 list-disc pl-4 text-[11px] leading-relaxed text-aibox-text2">
                    {ROLLBACK_CAVEATS.map((k) => (
                      <li key={k}>{t(k)}</li>
                    ))}
                  </ul>
                  <div className="mt-3 flex flex-wrap items-center gap-2">
                    <button
                      type="button"
                      disabled={rollingBack}
                      onClick={() => void runRollback()}
                      className="rounded-[4px] border border-aibox-danger bg-aibox-danger/15 px-3 py-1.5 font-mono text-xs font-semibold text-aibox-danger hover:bg-aibox-danger/25 disabled:cursor-not-allowed disabled:opacity-60"
                    >
                      {rollingBack ? t("update.rollbacking") : t("update.rollbackConfirm")}
                    </button>
                    <button
                      type="button"
                      disabled={rollingBack}
                      onClick={() => setConfirmDowngrade(false)}
                      className="rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green disabled:opacity-50"
                    >
                      {t("update.rollbackCancel")}
                    </button>
                  </div>
                  {rollbackErr && (
                    <p
                      className="mt-2 font-mono text-[11px] leading-relaxed text-aibox-danger"
                      role="alert"
                    >
                      {rollbackErr}
                    </p>
                  )}
                </div>
              )
            ) : (
              <p className="mt-2 text-xs leading-relaxed text-aibox-green">
                {t("update.rollbackHandedOff")}
              </p>
            )}
          </>
        ) : (
          // 没有可退回的版本也要说清「为什么没有」——不画一个点了没反应的按钮
          <p className="mt-1 text-xs leading-relaxed text-aibox-text2">
            {t(ROLLBACK_BLOCK_TEXT[blocker ?? "no-snapshot"])}
          </p>
        )}
        {/* 刚退掉的那一版：自动更新不会再装回来（否则这次回退等于白点），手动仍可重试 */}
        {rt.pinned && (
          <p
            className="mt-2 text-[11px] leading-relaxed text-aibox-text2"
            data-testid="selfupdate-pinned"
          >
            {t("update.rollbackPinned", { version: rt.pinned.version })}
          </p>
        )}
      </section>
    </div>
  );
}
