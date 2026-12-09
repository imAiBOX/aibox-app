/**
 * 升级后自检卡（G3，2026-12-10）。
 *
 * 升级 = 删目录 + 重新解包。装完之后用户最该知道三件事：
 *   ① 版本真的换过来了吗？（probe 结果，不是「我们觉得成功了」）
 *   ② 我声明的那几个数据目录还在吗？（实时 fs 检查，不是猜）
 *   ③ 万一新版有问题，旧的东西在哪？（备份目录 + 回退指引）
 *
 * 三条都只回答「是/否/在哪」，不自动回滚（自动还原是暂停态——见 restore 决策），
 * 也不假装检查过没检查的东西。
 */
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api } from "../net/client";
import { pathRow, versionRow } from "../state/selfCheck";

export interface UpgradeSelfCheckProps {
  /** 探测到的版本（`state.tasks` 里 target 的 probe 版本，可能为 null） */
  version?: string | null;
  /** probe 是否给了确定结论（`version` / `mock`） */
  versionVerified: boolean;
  /** 应用声明的数据目录（registry `maintenance.dataPaths`） */
  dataPaths?: string[];
  /** 升级前备份目录（有才显示「打开备份」） */
  backupPath?: string | null;
}

export default function UpgradeSelfCheck({ version, versionVerified, dataPaths, backupPath }: UpgradeSelfCheckProps) {
  const { t } = useTranslation();
  const paths = dataPaths ?? [];
  /** undefined = 还在查，null = 查不出来（不假装全在） */
  const [missing, setMissing] = useState<string[] | null | undefined>(undefined);
  const [revealErr, setRevealErr] = useState(false);

  useEffect(() => {
    if (paths.length === 0) return;
    let alive = true;
    void api
      .pathExists(paths)
      .then((rows) => {
        if (alive) setMissing(rows.filter((r) => !r.exists).map((r) => r.path));
      })
      .catch(() => {
        if (alive) setMissing(null);
      });
    return () => {
      alive = false;
    };
  }, [paths.join("\u0000")]); // eslint-disable-line react-hooks/exhaustive-deps

  const dataRow = pathRow(paths.length, missing);
  const verRow = versionRow(versionVerified);

  const toneClass = (tone: string) =>
    tone === "ok" ? "text-aibox-green" : tone === "warn" ? "text-aibox-info" : "text-aibox-text2";

  return (
    <section data-testid="upgrade-selfcheck" className="rounded-[6px] border border-aibox-line bg-aibox-raised px-4 py-3">
      <h2 className="font-display text-sm font-semibold text-aibox-cream">{t("s8.selfCheckTitle")}</h2>
      <ul className="mt-2 flex flex-col gap-1.5 text-[12px] leading-relaxed">
        <li className="flex flex-wrap items-baseline gap-2">
          <span className="text-aibox-text2">{t("s8.selfCheckVersionLabel")}</span>
          <span className={toneClass(verRow.tone)}>
            {t(verRow.key, { version: version ?? t("s7.versionUnavailable") })}
          </span>
        </li>
        <li className="flex flex-wrap items-baseline gap-2">
          <span className="text-aibox-text2">{t("s8.selfCheckPathsLabel")}</span>
          <span className={`break-all ${toneClass(dataRow.tone)}`}>{t(dataRow.key, dataRow.params)}</span>
        </li>
        {backupPath && (
          <li className="flex flex-wrap items-center gap-2">
            <span className="text-aibox-text2">{t("s8.selfCheckBackupLabel")}</span>
            <button
              type="button"
              onClick={() => {
                setRevealErr(false);
                void api.revealDir(backupPath).catch(() => setRevealErr(true));
              }}
              className="rounded-[4px] border border-aibox-line px-2.5 py-1 font-mono text-[10px] text-aibox-text2 hover:border-aibox-green hover:text-aibox-green"
            >
              {t("s7.openFolder")}
            </button>
            {revealErr && <span className="text-[11px] text-aibox-danger">{t("s8.restoreRevealFail")}</span>}
          </li>
        )}
      </ul>
      <details className="mt-2 text-[11px] leading-relaxed text-aibox-text2">
        <summary className="cursor-pointer text-aibox-cream">{t("s8.selfCheckRollbackTitle")}</summary>
        <p className="mt-1">{t("s8.selfCheckRollbackBody")}</p>
      </details>
    </section>
  );
}
