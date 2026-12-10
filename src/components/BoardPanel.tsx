/**
 * 空闲页右栏的内容位（公告 / 广告）。
 *
 * 规则（与站点 `_lib/board.ts` 的判定配套）：
 * - 服务端说没投放 → `BoardPanel` 渲染 `null`，**不留空盒、不占位**（`useBoard` 已保证）；
 * - 一律带「公告」/「广告」角标——用户有权一眼看出这是不是产品自己的话；
 * - 广告一律可忽略：不加动画、不弹层、不抢焦点，点击走系统浏览器（站内不内嵌）；
 * - 公告正文走受限 Markdown（`parseLede`：只认加粗 / https 链接 / 换行 / 列表）。
 */
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { openExternal } from "../lib/openExternal";
import {
  parseLede,
  reportBoardEvent,
  shouldReportImpression,
  type BoardItem,
  type LedeBlock,
} from "../lib/board";

/** 角标：公告用中性色，广告必须一眼看出是「广告」。 */
function Badge({ kind }: { kind: BoardItem["kind"] }) {
  const { t } = useTranslation();
  const isAd = kind === "ad";
  return (
    <span
      className={
        isAd
          ? "rounded-[2px] border border-aibox-line px-1 py-[1px] font-mono text-[10px] uppercase tracking-wide text-aibox-text2"
          : "rounded-[2px] border border-aibox-green/50 px-1 py-[1px] font-mono text-[10px] tracking-wide text-aibox-green"
      }
    >
      {isAd ? t("board.ad") : t("board.announcement")}
    </span>
  );
}

/** 连续 `li` 合成一个 `<ul>`，段落单独成段。 */
function Lede({ blocks }: { blocks: LedeBlock[] }) {
  const out: React.ReactNode[] = [];
  let list: LedeBlock[] = [];
  const flush = (key: string) => {
    if (list.length === 0) return;
    out.push(
      <ul key={key} className="my-1 list-disc pl-4">
        {list.map((b, i) => (
          <li key={i}>{inlines(b)}</li>
        ))}
      </ul>,
    );
    list = [];
  };
  blocks.forEach((b, idx) => {
    if (b.kind === "li") {
      list.push(b);
      return;
    }
    flush(`ul-${idx}`);
    out.push(
      <p key={`p-${idx}`} className="my-1">
        {inlines(b)}
      </p>,
    );
  });
  flush("ul-end");
  return <div className="text-[11px] leading-relaxed text-aibox-text2">{out}</div>;
}

function inlines(block: LedeBlock): React.ReactNode[] {
  return block.inlines.map((inline, i) => {
    if (inline.kind === "bold") {
      return (
        <strong key={i} className="font-semibold text-aibox-cream">
          {inline.text}
        </strong>
      );
    }
    if (inline.kind === "link") {
      return (
        <button
          key={i}
          type="button"
          className="text-aibox-green underline decoration-dotted underline-offset-2"
          onClick={() => void openExternal(inline.href ?? "")}
        >
          {inline.text}
        </button>
      );
    }
    return <span key={i}>{inline.text}</span>;
  });
}

export type BoardPanelVariant = "card" | "inline";

/**
 * `card` = 空闲页右栏那种带图带正文的卡片；
 * `inline` = 页面底部/顶部的一行（安装完成页、设置页、管理页用）。
 *
 * 为什么 footer 不画大图：这些位置挨着主操作（「开始用」「安装」），
 * 一块带图的广告会把视线从主 CTA 上拽走——规则里「不与主 CTA 抢视觉」就是这条。
 */
export default function BoardPanel({
  item,
  variant = "card",
}: {
  item: BoardItem | null;
  variant?: BoardPanelVariant;
}) {
  const { t } = useTranslation();
  // 图挂了（被删 / 网络）→ 退化成纯文字块，而不是留一个破图标
  const [imgOk, setImgOk] = useState(true);

  // 曝光：真的画出来了才报，且同一进程同一条只报一次（重画不重复计数）。
  // 上报本身静默失败——统计坏了不能让内容位跟着坏。
  useEffect(() => {
    if (!item) return;
    if (!shouldReportImpression(item.id)) return;
    void reportBoardEvent(item.id, "impression");
  }, [item?.id]);

  if (!item) return null;

  const canOpen = Boolean(item.link?.url) && item.kind === "ad";
  // 点击也要记一次：统计「看了但没人点」和「点了」是两件事，投放方才愿意续。
  const open = (url: string | undefined) => {
    if (!url) return;
    void reportBoardEvent(item.id, "click");
    void openExternal(url);
  };
  const body = item.kind === "announcement" ? parseLede(item.body) : [];

  if (variant === "inline") {
    const clickable = canOpen;
    const Row = clickable ? "button" : "div";
    return (
      <div
        className="flex flex-wrap items-baseline gap-x-2 gap-y-1 border-t border-aibox-line pt-2 text-[11px] leading-relaxed text-aibox-text2"
        data-testid="board-panel"
        data-board-kind={item.kind}
        data-board-variant="inline"
      >
        <Badge kind={item.kind} />
        <Row
          {...(clickable
            ? { type: "button" as const, onClick: () => open(item.link?.url), className: "text-left text-aibox-text1 hover:text-aibox-green" }
            : { className: "text-left text-aibox-text1" })}
        >
          {item.title}
        </Row>
        {/* 正文最多两行：footer 只负责「知道有这回事」，细节留给空闲页右栏 / 官网 */}
        {body.length > 0 && item.kind === "announcement" && (
          <span className="line-clamp-2 min-w-0 flex-1 text-aibox-text2">{item.body}</span>
        )}
        {clickable && <span className="font-mono text-[10px] text-aibox-green">{item.link?.label || t("board.openLink")}</span>}
      </div>
    );
  }

  return (
    <section
      className="flex flex-col gap-1 rounded-[4px] border border-aibox-line bg-aibox-raised/40 p-2"
      data-testid="board-panel"
      data-board-kind={item.kind}
    >
      <div className="flex items-center justify-between gap-2">
        <Badge kind={item.kind} />
        {item.kind === "ad" && (
          <span className="font-mono text-[10px] text-aibox-text2">{t("board.sponsored")}</span>
        )}
      </div>

      {item.imageUrl && imgOk && (
        <button
          type="button"
          disabled={!canOpen}
          onClick={() => open(item.link?.url)}
          className={canOpen ? "block cursor-pointer" : "block cursor-default"}
          aria-label={canOpen ? item.link?.label || t("board.openLink") : undefined}
        >
          <img
            src={item.imageUrl}
            alt=""
            loading="lazy"
            className="w-full rounded-[2px] object-contain"
            onError={() => setImgOk(false)}
          />
        </button>
      )}

      <p className="text-xs font-semibold leading-snug text-aibox-cream">{item.title}</p>
      {body.length > 0 && <Lede blocks={body} />}

      {/* 图挂了且正文空 → 只剩标题，别再给一个点不动的链接 */}
      {canOpen && (
        <button
          type="button"
          className="self-start font-mono text-[11px] text-aibox-green underline decoration-dotted underline-offset-2"
          onClick={() => open(item.link?.url)}
        >
          {item.link?.label || t("board.openLink")}
        </button>
      )}
    </section>
  );
}
