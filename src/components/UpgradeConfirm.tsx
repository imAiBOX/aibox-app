/**
 * 升级前确认卡（G1，2026-12-10）。
 *
 * 为什么需要它：AiBOX 的升级 = 删掉应用目录 + 重新解包。用户点「升级」时看到的只是
 * 一个按钮，他并不知道「我放在那里的东西会被重建，但会先备份一份」。
 * 出了事（备份盘满、备份没覆盖到）才开始解释，太晚了。
 *
 * 触发条件（**只在真有事可说的时候弹**）：这个应用声明了 `maintenance.dataPaths`，
 * 且安装脚本确实会删掉其中某个目录 → 弹出「这次会重建什么、备份到哪」。
 * 没有用户数据可丢的应用（大多数）照旧一键升级，不制造无意义的确认。
 * 批量升级时把「有数据的那些应用」合并进一张卡，不连着弹 N 次。
 */
import { useTranslation } from "react-i18next";

export interface UpgradeConfirmEntry {
  appId: string;
  /** 应用显示名（拿不到就用 appId） */
  appName: string;
  /** 会被重建的用户目录（相对家目录，如 `SillyTavern`） */
  rebuildPaths: string[];
}

export interface UpgradeConfirmProps {
  entries: UpgradeConfirmEntry[];
  /** 备份根（`~/.aibox/backup`）——告诉用户东西会存到哪 */
  backupRoot?: string;
  onConfirm: () => void;
  onCancel: () => void;
}

export default function UpgradeConfirm({ entries, backupRoot, onConfirm, onCancel }: UpgradeConfirmProps) {
  const { t } = useTranslation();
  const many = entries.length > 1;
  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/70 px-4">
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby="upgrade-confirm-title"
        data-testid="upgrade-confirm"
        className="w-full max-w-lg rounded-[6px] border border-aibox-line bg-aibox-raised p-5"
      >
        <h2 id="upgrade-confirm-title" className="font-display text-base font-semibold text-aibox-cream">
          {many
            ? t("s8.upgradeConfirmTitleMany", { n: entries.length })
            : t("s8.upgradeConfirmTitle", { app: entries[0]?.appName ?? "" })}
        </h2>
        <p className="mt-2 text-sm leading-relaxed text-aibox-text2">{t("s8.upgradeConfirmLede")}</p>
        <ul className="mt-3 flex flex-col gap-2 text-[11px]">
          {entries.map((e) => (
            <li key={e.appId}>
              {many && <p className="font-display text-[12px] text-aibox-cream">{e.appName}</p>}
              <ul className="mt-0.5 flex flex-col gap-0.5 font-mono text-aibox-text1">
                {e.rebuildPaths.map((p) => (
                  <li key={p} className="break-all">
                    ~/{p}
                  </li>
                ))}
              </ul>
            </li>
          ))}
        </ul>
        {backupRoot && (
          <p className="mt-3 break-all font-mono text-[11px] text-aibox-text2">
            {t("s8.upgradeConfirmBackup", { path: backupRoot })}
          </p>
        )}
        <p className="mt-2 text-[11px] leading-relaxed text-aibox-text2">{t("s8.upgradeConfirmAbort")}</p>
        <div className="mt-4 flex flex-wrap justify-end gap-2">
          <button
            type="button"
            onClick={onCancel}
            className="rounded-[4px] border border-aibox-line px-4 py-2 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green"
          >
            {t("s8.upgradeConfirmCancel")}
          </button>
          <button
            type="button"
            onClick={onConfirm}
            data-testid="upgrade-confirm-ok"
            className="rounded-[4px] bg-aibox-green px-4 py-2 font-display text-sm font-semibold text-aibox-bg"
          >
            {t("s8.upgradeConfirmOk")}
          </button>
        </div>
      </div>
    </div>
  );
}
