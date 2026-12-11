/**
 * 设置页外壳：标题 + 返回 + 页签（通用 / 啟用 / 更新 / 网络 / 通知）。
 * 默认落在网络页——体检入口（E3）与「查看日志」都从这里进。
 * 「更新」单独一栏：自动更新是用户最需要明确表态的开关（见 SettingsUpdate）。
 * 没有「隐私」栏：产品裁决（2026-12-10）——不做面向用户的采集开关与说明，
 * 采集口径由服务端总开关控制（后台「数据健康」页）。
 */
import { useState } from "react";
import { useTranslation } from "react-i18next";
import SettingsGeneral from "./SettingsGeneral";
import SettingsLicense from "./SettingsLicense";
import SettingsNetwork from "./SettingsNetwork";
import SettingsNotify from "./SettingsNotify";
import SettingsUpdate from "./SettingsUpdate";
import BoardPanel from "../components/BoardPanel";
import { useBoard } from "../hooks/useBoard";
import type { SelfUpdateRuntime } from "../hooks/useSelfUpdate";
import { EMPTY_LICENSE, type LicenseRuntime } from "../hooks/useLicense";
import { DEFAULT_NOTIFY_PREFS, type NotifyPrefs } from "../state/notifyPrefs";

type Tab = "general" | "license" | "update" | "network" | "notify";

/** 未接线时的空状态（页面仍可打开、只是没有实时数据；避免为可测性塞非空断言） */
const EMPTY_SELF_UPDATE: SelfUpdateRuntime = {
  state: null,
  check: null,
  progress: null,
  checking: false,
  lastCheckMs: null,
  checkNow: () => undefined,
  setAuto: async () => undefined,
  setSource: async () => undefined,
  staged: undefined,
  stagedBlocked: undefined,
  notice: null,
  dismissNotice: () => undefined,
  apply: async () => ({ status: "no-staged" }),
  rollback: undefined,
  rollbackNow: async () => ({ status: "failed" }),
  refresh: async () => undefined,
};

export default function Settings({
  onClose,
  autoRunDoctor,
  notifyPrefs,
  onNotifyPrefsChange,
  trayHint,
  selfUpdate,
  license,
  initialTab,
}: {
  onClose: () => void;
  /** 打开即自动跑一次网络体检（首屏侧栏「打开体检」用：承诺「看看你的电脑」就要真看） */
  autoRunDoctor?: boolean;
  /** 通知偏好（用户说了算） */
  notifyPrefs?: NotifyPrefs;
  onNotifyPrefsChange?: (p: NotifyPrefs) => void;
  /** 「AiBOX 在哪」的人话说明（按平台自适应） */
  trayHint?: string;
  /** 本体自动更新状态/操作（设置-更新栏；缺省 → 该页签仍可打开，显示默认档位） */
  selfUpdate?: SelfUpdateRuntime;
  /** 邀请码 / 激活码状态与操作（设置-啟用栏） */
  license?: LicenseRuntime;
  /**
   * 打开时落在哪一栏。
   *
   * 「未啟用」细条上的按钮要**直接进啟用区**：让用户自己再点一次页签
   * 等于「点了没反应」的近亲（他不知道该点哪个）。
   */
  initialTab?: Tab;
}) {
  const { t, i18n } = useTranslation();
  const [tab, setTab] = useState<Tab>(initialTab ?? "network");
  // 设置页底部的内容位：整页只有这一条，且永远在页签内容之后（不挡任何开关）
  const boardItem = useBoard(i18n.resolvedLanguage ?? "en", "settings-foot");

  const tabs: { id: Tab; labelKey: string }[] = [
    { id: "general", labelKey: "gen.title" },
    { id: "license", labelKey: "license.tab" },
    { id: "update", labelKey: "update.tab" },
    { id: "network", labelKey: "net.tab" },
    { id: "notify", labelKey: "notify.tab" },
  ];

  return (
    <div className="mx-auto flex h-full max-w-xl flex-col gap-4">
      <header className="flex items-center justify-between">
        <h1 className="font-display text-xl font-bold text-aibox-cream">{t("set.title")}</h1>
        <button
          type="button"
          onClick={onClose}
          className="rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green"
        >
          {t("net.back")}
        </button>
      </header>

      <div className="flex gap-2">
        {tabs.map((x) => (
          <button
            key={x.id}
            type="button"
            onClick={() => setTab(x.id)}
            className={[
              "rounded-[4px] border px-3 py-1.5 font-mono text-xs",
              tab === x.id
                ? "border-aibox-green text-aibox-green"
                : "border-aibox-line text-aibox-text2",
            ].join(" ")}
          >
            {t(x.labelKey)}
          </button>
        ))}
      </div>

      {tab === "general" ? (
        <SettingsGeneral />
      ) : tab === "license" ? (
        <SettingsLicense rt={license ?? EMPTY_LICENSE} />
      ) : tab === "update" ? (
        <SettingsUpdate rt={selfUpdate ?? EMPTY_SELF_UPDATE} />
      ) : tab === "notify" ? (
        <SettingsNotify
          prefs={notifyPrefs ?? DEFAULT_NOTIFY_PREFS}
          onChange={onNotifyPrefsChange ?? (() => undefined)}
          trayHint={trayHint ?? ""}
        />
      ) : (
        <SettingsNetwork autoRun={autoRunDoctor} />
      )}

      <BoardPanel item={boardItem} variant="inline" />
    </div>
  );
}
