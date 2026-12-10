/**
 * 卸载残留的实际检查（2026-12-10）。
 *
 * registry 声明的 `residualPaths` 是「可能会留下这些目录」；用户真正想知道的是
 * 「我这台机器上现在还剩下什么」。所以这里在用户展开时才去问一次文件系统
 * （复用 `path_exists`，只回是/否），把每条路径标成「还在 / 已不在 / 查不出来」。
 *
 * 三条底线：不读目录内容、查不出来就说查不出来、**只提供打开入口，绝不自动删**。
 */
import { useCallback, useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api } from "../net/client";
import { residualLeftCount, residualRows, type ResidualRow } from "../state/residual";

export interface ResidualScanProps {
  /** registry 里该应用（按当前平台解析后）的残留目录清单 */
  paths: string[];
}

export default function ResidualScan({ paths }: ResidualScanProps) {
  const { t } = useTranslation();
  const [opened, setOpened] = useState(false);
  /** undefined = 还没查；null 已由 residualRows 表达，这里只存后端返回 */
  const [statuses, setStatuses] = useState<Awaited<ReturnType<typeof api.pathExists>> | null | undefined>(undefined);
  const [revealErr, setRevealErr] = useState<string | null>(null);
  const runId = useRef(0);

  const check = useCallback(() => {
    const id = ++runId.current;
    setStatuses(undefined);
    void api
      .pathExists(paths)
      .then((rows) => {
        if (id === runId.current) setStatuses(rows);
      })
      .catch(() => {
        if (id === runId.current) setStatuses(null);
      });
  }, [paths.join("\u0000")]); // eslint-disable-line react-hooks/exhaustive-deps

  // 只在用户展开这段详情时才真的去问文件系统（不在列表渲染时刷一遍盘）。
  // 依赖里不放 statuses：否则「重新检查」置空状态会再触发一次，白跑一遍 fs。
  useEffect(() => {
    if (opened) check();
  }, [opened, check]);

  const rows: ResidualRow[] = residualRows(paths, statuses);
  const left = residualLeftCount(rows);

  const stateText = (row: ResidualRow) => {
    switch (row.state) {
      case "checking":
        return { text: t("s8.residualChecking"), cls: "text-aibox-text2" };
      case "exists":
        return { text: t("s8.residualExists"), cls: "text-aibox-info" };
      case "gone":
        return { text: t("s8.residualGone"), cls: "text-aibox-green" };
      default:
        return { text: t("s8.residualUnknown"), cls: "text-aibox-text2" };
    }
  };

  return (
    <details
      data-testid="residual-scan"
      className="mt-2"
      onToggle={(e) => setOpened((e.currentTarget as HTMLDetailsElement).open)}
    >
      <summary className="cursor-pointer text-aibox-cream">{t("s8.manualResidualPaths")}</summary>
      <p className="mt-1 text-[11px] text-aibox-text2">{t("s8.residualHint")}</p>
      <ul className="mt-1 space-y-1">
        {rows.map((row) => {
          const s = stateText(row);
          return (
            <li key={row.path} className="flex flex-wrap items-center gap-2">
              <span className="break-all font-mono text-[11px] text-aibox-text2">{row.path}</span>
              <span className={`text-[11px] ${s.cls}`}>{s.text}</span>
              {row.state === "exists" && (
                <button
                  type="button"
                  onClick={() => {
                    setRevealErr(null);
                    void api.revealDir(row.path).catch(() => setRevealErr(row.path));
                  }}
                  className="rounded-[4px] border border-aibox-line px-2 py-0.5 text-[10px] text-aibox-text2 hover:border-aibox-green hover:text-aibox-green"
                >
                  {t("s8.residualOpen")}
                </button>
              )}
            </li>
          );
        })}
      </ul>
      <div className="mt-1.5 flex flex-wrap items-center gap-2">
        <button
          type="button"
          onClick={check}
          className="rounded-[4px] border border-aibox-line px-2 py-0.5 text-[10px] text-aibox-text2 hover:border-aibox-green hover:text-aibox-green"
        >
          {t("s8.residualRecheck")}
        </button>
        {statuses !== undefined && (
          <span className="text-[11px] text-aibox-text2">
            {statuses === null ? t("s8.residualUnknown") : t("s8.residualSummary", { n: left })}
          </span>
        )}
        {revealErr && <span className="text-[11px] text-aibox-info">{t("s8.residualOpenFailed")}</span>}
      </div>
    </details>
  );
}
