/**
 * S3 PLAN 依赖链 DAG：HTML+CSS 网格，不引图表库。
 * 节点三色：--ok=已满足(复用) / --info=将安装 / 灰=无需；边=1px --line 竖线。
 * 同时承载 CONFIRM 态（计划确认：将装什么/占多少磁盘/预计时长 + 开始安装）。
 */
import { Fragment } from "react";
import { useTranslation } from "react-i18next";
import type { Plan, PlanNode } from "../state";
import type { Status } from "../state";
import { planIssueRows } from "../state/plan-issues";
import type { ScanReport } from "../net/client";
import { openExternal } from "../lib/openExternal";
import { appGuideUrl } from "../lib/links";

/**
 * 占磁盘文案（MB）：**小于 1 MB 时不显示 0**（真机踩过 0.37MB → 「占磁盘 0 MB」，看着像没装东西）。
 * 返回字符串：整数用四舍五入，不足 1 用 `<1`，0/缺省用 `—`。
 */
export function formatDiskMb(mb: number): string {
  if (!Number.isFinite(mb) || mb <= 0) return "—";
  if (mb < 1) return "<1";
  return String(Math.round(mb));
}

/** registry 路线代号 → 人话（direct-install / proxy-install / nsis-hub / npm-prefix / mac-app） */
const ROUTE_KEYS: Record<string, string> = {
  "direct-install": "s3.routeDirect",
  "proxy-install": "s3.routeProxy",
  "nsis-hub": "s3.routeNsis",
  "npm-prefix": "s3.routeNpm",
  "mac-app": "s3.routeMac",
};

/** 路线代号 → 人话 key；未知代号回 null（显示原值，不编造） */
export function routeLabelKey(route: string): string | null {
  return ROUTE_KEYS[route.trim().toLowerCase()] ?? null;
}

function nodeClass(kind: PlanNode["kind"]): string {
  switch (kind) {
    case "target":
    case "install":
      return "border-aibox-info text-aibox-info";
    case "reuse":
      return "border-aibox-ok text-aibox-ok";
    case "skip":
      return "border-aibox-line text-aibox-text2";
  }
}

function Node({ node, target }: { node: PlanNode; target: boolean }) {
  return (
    <div
      className={[
        "rounded-[4px] border bg-aibox-raised px-3 py-2 text-center",
        nodeClass(node.kind),
        target ? "font-display text-sm font-semibold" : "font-mono text-xs",
      ].join(" ")}
    >
      <div className="text-aibox-text1">{node.name}</div>
      <div className="font-mono text-[10px] text-aibox-text2">{node.versionRange}</div>
    </div>
  );
}

/**
 * 装前前提提示卡（python / vscode 共用一张样式）：一次/应用、**不阻断**继续安装。
 * `ns` 选 i18n 前缀（`python.*` / `vscode.*`）与 `data-testid`（`<ns>-prereq`）。
 */
function PrereqCard({
  ns,
  prereq,
}: {
  ns: "python" | "vscode" | "node";
  prereq: { required: string; detected?: string };
}) {
  const { t } = useTranslation();
  return (
    <div
      data-testid={`${ns}-prereq`}
      className="mb-3 rounded-[4px] border border-aibox-danger/60 bg-aibox-danger/10 p-3"
    >
      <p className="mb-1 text-xs font-semibold text-aibox-danger">{t(`${ns}.title`)}</p>
      <p className="text-[11px] leading-relaxed text-aibox-text1">
        {prereq.detected
          ? t(`${ns}.need`, { req: prereq.required, det: prereq.detected })
          : t(`${ns}.missing`, { req: prereq.required })}
      </p>
    </div>
  );
}

export default function S3Plan({
  plan,
  status,
  scan,
  appId,
}: {
  plan: Plan | null;
  status: Status;
  /** 体检报告（确认页复读非 ok 项：磁盘不够这类是「必然装不下」，不能拖到下载时才炸） */
  scan?: ScanReport | null;
  /** 应用 id：没有可装包时给一个「看这篇应用怎么装」的出口（小白不该卡死在这一页） */
  appId?: string | null;
}) {
  const { t } = useTranslation();
  if (!plan) return <p className="font-mono text-xs text-aibox-text2">{t("s3.building")}</p>;
  /** 体检里与**这次安装**相关的红灯（与本次安装无关的项不吓人：纯 Python 应用不挂 Node.js 行） */
  const issues = planIssueRows(scan ?? null, plan);

  const roots = plan.nodes.filter((n) => !plan.nodes.some((p) => p.children.includes(n.id)));

  return (
    <div className="flex h-full flex-col gap-5">
      <h1 className="font-display text-xl font-bold text-aibox-cream">{t("s3.title")}</h1>

      {/* 图例 */}
      <div className="flex gap-4 font-mono text-[11px]">
        <span className="text-aibox-ok">● {t("s3.legendReuse")}</span>
        <span className="text-aibox-info">● {t("s3.legendInstall")}</span>
        <span className="text-aibox-text2">● {t("s3.legendSkip")}</span>
      </div>

      {/* 本机架构没有对应包 → 用同平台其它架构安装（不阻断，但要告知） */}
      {plan.archFallback && (
        <div
          data-testid="arch-fallback"
          className="rounded-[4px] border border-aibox-info/60 bg-aibox-info/10 p-3"
        >
          <p className="text-xs font-semibold text-aibox-info">{t("s3.archFallbackTitle")}</p>
          <p className="mt-1 text-[11px] leading-relaxed text-aibox-text2">
            {t("s3.archFallbackBody", {
              want: plan.archFallback.requested,
              have: plan.archFallback.available.join("/"),
            })}
          </p>
        </div>
      )}

      {/* 一个可装包都没有（例：该应用未提供你的系统版本）→ 明确说明，而不是给个空白页 */}
      {plan.tasks.length === 0 && (
        <div
          data-testid="plan-unsupported"
          className="rounded-[4px] border border-aibox-danger/60 bg-aibox-danger/10 p-3"
        >
          <p className="text-xs font-semibold text-aibox-danger">{t("s3.unsupportedTitle")}</p>
          <p className="mt-1 text-[11px] leading-relaxed text-aibox-text2">
            {t("s3.unsupportedBody")}
          </p>
          {/* 光说「去官网」等于让小白自己找：给一个直达应用页（页里有手动安装步骤与官方链接） */}
          {appId && (
            <button
              type="button"
              data-testid="unsupported-guide"
              onClick={() => void openExternal(appGuideUrl(appId))}
              className="mt-2 rounded-[4px] border border-aibox-danger/60 px-3 py-1.5 text-[11px] font-semibold text-aibox-danger hover:bg-aibox-danger/10"
            >
              {t("s3.unsupportedGuide")}
            </button>
          )}
        </div>
      )}

      {/* DAG：自上而下，层间 1px 竖线 */}
      <div className="flex min-h-0 flex-1 flex-col items-center gap-0 overflow-y-auto">
        {roots.map((root) => (
          <div key={root.id} className="flex flex-col items-center">
            <Node node={root} target />
            {root.children.map((cid) => {
              const child = plan.nodes.find((n) => n.id === cid);
              if (!child) return null;
              return (
                <Fragment key={cid}>
                  <span className="h-5 w-px bg-aibox-line" aria-hidden />
                  <Node node={child} target={false} />
                </Fragment>
              );
            })}
          </div>
        ))}
      </div>

      {/* CONFIRM：计划确认信息 + 开始安装 */}
      {status === "CONFIRM" && (
        <section className="rounded-[6px] border border-aibox-line bg-aibox-raised p-4">
          {/* 装前前提提示（不阻断：PATH 里没有 ≠ 用户没有 —— conda/shims、mac 未跑 shell command 的用户可继续） */}
          {plan.pythonPrereq && <PrereqCard ns="python" prereq={plan.pythonPrereq} />}
          {plan.vscodePrereq && <PrereqCard ns="vscode" prereq={plan.vscodePrereq} />}
          {plan.nodePrereq && <PrereqCard ns="node" prereq={plan.nodePrereq} />}
          <h2 className="mb-2 font-display text-sm font-semibold text-aibox-cream">
            {t("s3.confirmTitle")}
          </h2>
          <dl className="mb-3 grid grid-cols-2 gap-x-6 gap-y-1 font-mono text-xs sm:grid-cols-4">
            <div>
              <dt className="text-aibox-text2">{t("s3.route")}</dt>
              <dd className="text-aibox-text1">
                {routeLabelKey(plan.route) ? t(routeLabelKey(plan.route)!) : plan.route}
              </dd>
            </div>
            <div>
              <dt className="text-aibox-text2">{t("s3.channel")}</dt>
              <dd className="text-aibox-text1 break-all">{plan.channel}</dd>
            </div>
            <div>
              <dt className="text-aibox-text2">{t("s3.disk")}</dt>
              <dd className="text-aibox-text1">{formatDiskMb(plan.diskMb)} MB</dd>
            </div>
            <div>
              <dt className="text-aibox-text2">{t("s3.est")}</dt>
              <dd className="text-aibox-text1">~{plan.estMinutes} min</dd>
            </div>
          </dl>
          {/* 体检红灯复读：磁盘只剩 1GB 装 760MB 是**必然**装不下，
              体检早就知道，不该让用户一路走到下载才炸。 */}
          {issues.length > 0 && (
            <div className="mt-3 rounded-[4px] border border-aibox-danger/60 bg-aibox-danger/10 p-3">
              <p className="mb-1 text-xs font-semibold text-aibox-danger">{t("s3.scanIssues")}</p>
              <ul className="flex flex-col gap-1.5">
                {issues.map((c) => (
                  <li key={c.id} className="text-[11px] leading-relaxed text-aibox-text2">
                    {/* 标题 + 一句「所以你该怎么办」：只有标题的空卡会让小白以为体检没跑完 */}
                    <span className="font-semibold text-aibox-text1">{t(c.labelKey)}</span>
                    {" — "}
                    {c.hintKey ? t(c.hintKey) : c.noteKey ? t(c.noteKey) : t("s3.scanIssueGeneric")}
                    {c.id === "disk" && plan.diskMb > 0 && (
                      <span className="text-aibox-text1">
                        {t("s3.diskNeed", { mb: formatDiskMb(plan.diskMb) })}
                      </span>
                    )}
                  </li>
                ))}
              </ul>
            </div>
          )}
          <p className="mt-3 text-xs text-aibox-text2">{t("s3.confirmNote")}</p>
        </section>
      )}
    </div>
  );
}
