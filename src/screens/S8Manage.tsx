/** S8: installed app updates, backup access, and read-only uninstall/reinstall guidance. */
import { KeyBatchPanel } from "../components/KeyBatchPanel";
import UpgradeConfirm, { type UpgradeConfirmEntry } from "../components/UpgradeConfirm";
import ResidualScan from "../components/ResidualScan";
import BoardPanel from "../components/BoardPanel";
import { useBoard } from "../hooks/useBoard";
import { RestorePanel } from "../components/RestorePanel";
import { PreservedPanel } from "../components/PreservedPanel";
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type AppUpdateRow, type ManifestEntry } from "../net/client";
import { fetchGlobalStats, type GlobalStats } from "../lib/siteStats";
import { resolveResidualPaths, resolveUninstallSteps } from "../state/plan";
import { upgradeSafety, type RegistryDocLike } from "../state/upgradeSafety";

interface Props {
  onClose: () => void;
  /** Open the standard install flow for an upgrade. */
  onGotoInstall: (appId: string) => void;
  /** Host platform (ScanReport.os.platform)：残留清单按平台解析（包级 → app 级） */
  platform?: string;
  focus?: "upgrades" | null;
  onUpgradeAll?: (appIds: string[]) => void;
  upgradeBackup?: { appId: string; path: string; at: number } | null;
}

interface Row {
  entry: ManifestEntry;
  /** 应用显示名（registry `name`；拿不到才回落 appId）——小白看不懂 `openclaw` 这种裸 id */
  name: string;
  uninstallSteps: string[];
  /** 本平台手动卸载步骤（`resolveUninstallSteps`：stepsByPlatform → steps → 空） */
  /** 本平台会留下的残留目录（`resolveResidualPaths`：包级 → app 级 → 空） */
  residualPaths: string[];
  /** 升级会重建的用户目录（相对家目录）——非空才弹「升级前确认卡」（G1） */
  rebuildPaths: string[];
  update?: AppUpdateRow;
}

export default function S8Manage({ onClose, onGotoInstall, platform, focus, onUpgradeAll, upgradeBackup }: Props) {
  const { t, i18n } = useTranslation();
  // 管理页顶部内容位（公告 / 广告）：无投放 → 不画，不占位
  const boardItem = useBoard(i18n.resolvedLanguage ?? "en", "manage-top");
  const [rows, setRows] = useState<Row[] | null>(null);
  const [loadErr, setLoadErr] = useState(false);
  const [revealErr, setRevealErr] = useState(false);
  // 全网计数（一次全量 GET，N 行也只有 1 请求）：undefined=加载中，null=拉取失败（显示「暂无统计」）
  const [globalStats, setGlobalStats] = useState<GlobalStats | null | undefined>(undefined);
  /** 待确认的升级（G1：脚本会重建用户目录时先说明，再动手）；确认后按 appIds 走单装/批量 */
  const [pendingUpgrade, setPendingUpgrade] = useState<{ entries: UpgradeConfirmEntry[]; appIds: string[] } | null>(null);
  /**
   * 「檢查更新」進行中。
   *
   * 為什麼要單獨一個狀態：reload 會把 `rows` 整批換掉，而按鈕的可用性依賴上一輪的
   * `update.hasUpdate`——檢查期間那個值還是舊的，於是「更新」看起來可點，點下去
   * 因為新一輪資料已經變了而沒有任何反應（真機復現 2 次，像按鈕壞了）。
   * 檢查期間一律置忙：兩個按鈕都禁用、檢查按鈕自己顯示「檢查中…」。
   */
  const [checking, setChecking] = useState(false);

  const reload = useCallback(async () => {
    setChecking(true);
    try {
      setGlobalStats(undefined);
      const [manifest, updates, stats] = await Promise.all([
        api.manageManifestList(),
        api.checkAppUpdates().catch(() => [] as AppUpdateRow[]),
        fetchGlobalStats(), // 失败 → null（不假装 0）
      ]);
      setGlobalStats(stats);
      const loaded = await Promise.all(
        manifest.map(async (entry) => {
          let uninstallSteps: string[] = [];
          let residualPaths: string[] = [];
          let rebuildPaths: string[] = [];
          let name = entry.appId;
          try {
            const app = await api.registryApp(entry.appId);
            if (typeof app.name === "string" && app.name.trim()) name = app.name;
            // 按本机平台解析：app 级 steps 可能只对一个系统成立（mac 上出现 %LOCALAPPDATA% 这种）。
            uninstallSteps = resolveUninstallSteps(app, platform);
            // 按本机平台解析（app 级通常只有一侧系统的路径）——直接读 app 级会把
            // Windows 目录展示到 mac 用户面前，真正会留的那个目录反而没提。
            residualPaths = resolveResidualPaths(app, platform);
            // 升级会重建哪些用户目录（覆盖到的是「会备份再重建」，没覆盖的已被 G2 拦下）
            rebuildPaths = upgradeSafety(app as RegistryDocLike, platform).rebuildPaths;
          } catch {
            // Registry unavailable: the guide still points to official instructions.
          }
          return { entry, name, uninstallSteps, residualPaths, rebuildPaths, update: updates.find((u) => u.appId === entry.appId) };
        }),
      );
      setRows(loaded);
      setLoadErr(false);
    } catch {
      setLoadErr(true);
    } finally {
      setChecking(false);
    }
  }, [platform]);

  useEffect(() => {
    void reload();
  }, [reload]);

  const updatableRows = (rows ?? [])
    .filter((r) => r.update?.hasUpdate)
    .sort((a, b) => (a.update?.latest ?? "").localeCompare(b.update?.latest ?? ""));
  const orderedRows = focus === "upgrades"
    ? [...updatableRows, ...(rows ?? []).filter((r) => !r.update?.hasUpdate)]
    : (rows ?? []);

  return (
    <div className="mx-auto flex h-full max-w-2xl flex-col gap-4">
      <header className="flex items-center justify-between">
        <h1 className="font-display text-xl font-bold text-aibox-cream">{t("s8.title")}</h1>
        <button type="button" onClick={onClose} className="rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green">
          {t("net.back")}
        </button>
      </header>
      <p className="text-sm text-aibox-text2">{t("s8.lede")}</p>

      {/* 管理页顶部的内容位：整页只有这一块，且在所有升级按钮之上、只是一行字（不抢「升级」） */}
      <BoardPanel item={boardItem} variant="inline" />

      {upgradeBackup && (
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-[6px] border border-aibox-line bg-aibox-raised px-4 py-3">
          <span className="min-w-0 flex-1 text-xs leading-relaxed text-aibox-text2">
            {t("s8.backupLast", { appId: upgradeBackup.appId, path: upgradeBackup.path })}
          </span>
          <button
            type="button"
            onClick={() => {
              setRevealErr(false);
              void api.revealDir(upgradeBackup.path).catch(() => setRevealErr(true));
            }}
            className="shrink-0 rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-[10px] text-aibox-text2 hover:border-aibox-green hover:text-aibox-green"
          >
            {t("s7.openFolder")}
          </button>
          {revealErr && <p className="w-full text-[11px] text-aibox-danger">{t("s8.restoreRevealFail")}</p>}
        </div>
      )}

      {focus === "upgrades" && updatableRows.length > 0 && (
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-[6px] border border-aibox-green/60 bg-aibox-green/10 px-4 py-3">
          <span className="text-sm text-aibox-cream">{t("s8.upgradeFocus", { count: updatableRows.length })}</span>
          <span className="flex gap-2">
            {updatableRows.length > 1 && onUpgradeAll && (
              <button
                type="button"
                onClick={() => {
                  const ids = updatableRows.map((r) => r.entry.appId);
                  const risky = updatableRows.filter((r) => r.rebuildPaths.length > 0);
                  // 批量里只要有「会重建用户目录」的，就先合并成一张确认卡（不连着弹 N 次）
                  if (risky.length > 0) {
                    setPendingUpgrade({
                      entries: risky.map((r) => ({ appId: r.entry.appId, appName: r.name, rebuildPaths: r.rebuildPaths })),
                      appIds: ids,
                    });
                    return;
                  }
                  onUpgradeAll(ids);
                }}
                data-testid="s8-upgrade-all"
                className="rounded-[4px] border border-aibox-green px-4 py-2 font-mono text-xs text-aibox-green hover:bg-aibox-green/10"
              >
                {t("s8.upgradeAll")}
              </button>
            )}
            <button
              type="button"
              onClick={() => {
                const first = updatableRows[0];
                if (first.rebuildPaths.length > 0) {
                  setPendingUpgrade({
                    entries: [{ appId: first.entry.appId, appName: first.name, rebuildPaths: first.rebuildPaths }],
                    appIds: [first.entry.appId],
                  });
                  return;
                }
                onGotoInstall(first.entry.appId);
              }}
              className="rounded-[4px] bg-aibox-green px-4 py-2 font-display text-sm font-semibold text-aibox-bg"
            >
              {t("s8.upgradeNext")}
            </button>
          </span>
        </div>
      )}

      {loadErr && (
        <div className="panel flex items-center justify-between gap-3 text-sm text-aibox-danger">
          <span>{t("s8.loadErr")}</span>
          <button
            type="button"
            onClick={() => void reload()}
            className="shrink-0 rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green"
          >
            {t("s8.reload")}
          </button>
        </div>
      )}
      {rows && rows.length === 0 && !loadErr && (
        <div className="rounded-[4px] border border-dashed border-aibox-line p-6 text-sm text-aibox-text2">
          {t("s8.empty")}
        </div>
      )}
      {rows && rows.length > 0 && (
        <KeyBatchPanel installed={rows.map((r) => ({ appId: r.entry.appId }))} />
      )}
      <RestorePanel />
      <PreservedPanel />

      <ul className="space-y-3">
        {orderedRows.map(({ entry, name, uninstallSteps, residualPaths, rebuildPaths, update }) => {
          // 匿名统计行：本机次数（本地 manifest，旧条目无计数则不显示该段）
          // + 全网安装/下载（GET /api/stats；失败 → 「暂无统计」，不假装 0）
          const statsParts = [
            entry.installs !== undefined ? t("s8.statsLocal", { count: entry.installs }) : null,
            globalStats
              ? `${t("s8.statsGlobal", { count: globalStats.installs[entry.appId] ?? 0 })} · ${t("s8.statsDownloads", { count: globalStats.downloads[entry.appId] ?? 0 })}`
              : globalStats === null
                ? t("s8.statsUnavailable")
                : null, // 加载中 → 先不渲染，避免闪烁
          ].filter((s): s is string => !!s);
          return (
          <li key={entry.appId} className="panel space-y-3">
            <div className="flex flex-wrap items-center justify-between gap-3">
              <div className="min-w-0">
                <p className="font-display font-semibold text-aibox-cream">{name}</p>
                <p className="font-mono text-xs text-aibox-text2">
                  {t("s8.installed")}: {entry.version ?? t("s7.versionUnavailable")}
                  {update?.hasUpdate && update.latest && (
                    <span className="ml-2 text-aibox-info">{t("s8.updatable", { version: update.latest })}</span>
                  )}
                  {!update?.hasUpdate && update?.installed && update.latest && <span className="ml-2 text-aibox-text2">{t("s8.noUpdate")}</span>}
                </p>
                {statsParts.length > 0 && (
                  <p className="font-mono text-[10px] text-aibox-text2">{statsParts.join(" · ")}</p>
                )}
              </div>
              <div className="flex flex-wrap gap-2">
                <button
                  type="button"
                  disabled={checking}
                  onClick={() => void reload()}
                  className="rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green disabled:opacity-40"
                >
                  {checking ? t("s8.checking") : t("s8.checkUpdate")}
                </button>
                <button
                  type="button"
                  disabled={checking || !update?.hasUpdate}
                  onClick={() => {
                    // 会重建用户目录 → 先说明（G1）；没有数据可丢的应用照旧一键升级
                    if (rebuildPaths.length > 0) {
                      setPendingUpgrade({
                        entries: [{ appId: entry.appId, appName: name, rebuildPaths }],
                        appIds: [entry.appId],
                      });
                      return;
                    }
                    onGotoInstall(entry.appId);
                  }}
                  className="rounded-[4px] bg-aibox-green px-3 py-1.5 font-mono text-xs font-semibold text-aibox-bg disabled:opacity-40"
                >
                  {t("s8.upgrade")}
                </button>
              </div>
              {!update?.hasUpdate && update?.installed && update.latest && <span className="w-full text-right font-mono text-[10px] text-aibox-text2">{t("s8.noUpdateHint")}</span>}
            </div>
            <details className="border-t border-aibox-line pt-2 text-xs leading-relaxed text-aibox-text2">
              <summary className="cursor-pointer text-aibox-cream">{t("s8.manualGuideTitle")}</summary>
              <p className="mt-2">{t("s8.manualUninstall")}</p>
              {uninstallSteps.length > 0 ? (
                <>
                  <p className="mt-2">{t("s8.manualPublishedSteps")}</p>
                  <ol className="list-decimal space-y-1 pl-5">
                    {uninstallSteps.map((step, index) => (
                      <li key={index} className="whitespace-pre-wrap break-words">{step}</li>
                    ))}
                  </ol>
                </>
              ) : (
                <p className="mt-2">{t("s8.manualNoSteps")}</p>
              )}
              {/* 残留目录：展开才去问文件系统（不在列表渲染时刷一遍盘），
                  只显示「还在 / 已不在 / 查不出来」+ 打开入口，从不自动删。 */}
              {residualPaths.length > 0 && <ResidualScan paths={residualPaths} />}
              <p className="mt-2">{t("s8.manualReinstall")}</p>
              <p className="mt-2">{t("s8.manualRecord")}</p>
            </details>
          </li>
          );
        })}
      </ul>
      {pendingUpgrade && (
        <UpgradeConfirm
          entries={pendingUpgrade.entries}
          backupRoot="~/.aibox/backup"
          onCancel={() => setPendingUpgrade(null)}
          onConfirm={() => {
            const { appIds } = pendingUpgrade;
            setPendingUpgrade(null);
            // 单个 → 走标准升级流；多个 → 走批量（批量本身就逐个排队）
            if (appIds.length === 1) onGotoInstall(appIds[0]);
            else onUpgradeAll?.(appIds);
          }}
        />
      )}
    </div>
  );
}
