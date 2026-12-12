/**
 * 消息中心（浮层）：后台公告 + 「發給你的」定向消息。
 *
 * 风格对齐 `Settings` / `S8Manage`：**替换主区内容**（不是盖一层模态遮罩），
 * 所以它不会挡住左栏导航 —— 用户随时能点 ⚙ 走开，不需要先「关掉」。
 *
 * 三条诚实规则（规格 §5）：
 * 1. **点开才记已读**：列表里出现不算读过（「送达 ≠ 看见」）；
 * 2. 正文**保留换行**（`whitespace-pre-wrap`）—— 运营写的分段不该被压成一行；
 * 3. 只有「整条正文就是一个 http(s) 链接」才给「打開連結」按钮，**长文本里的 URL 不变可点**
 *    （理由同 `state/license.ts` 的 `payloadLink`：公告来自运营，替它把 URL 变可点 = 钓鱼温床）。
 */
import { useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { openExternal } from "../lib/openExternal";
import { useEscapeKey } from "../hooks/useEscapeKey";
import type { NoticeRuntime } from "../hooks/useNotice";
import { badgeText, bodyLink, formatTime, groupByCategory, isUnread, type NoticeItem } from "../state/notice";

/** 分类 tab 的显示名：已知分类翻成人话，未知分类原样显示（后台可自定义，别吞掉）。 */
function categoryLabel(category: string, t: (key: string) => string): string {
  if (category === "announcement") return t("notice.catAnnouncement");
  if (category === "release") return t("notice.catRelease");
  if (category === "promo") return t("notice.catPromo");
  return category;
}

/** 小角标（未读/紧急/置顶/發給你的）。 */
function Chip({ tone, children }: { tone: "green" | "danger" | "muted"; children: React.ReactNode }) {
  const cls =
    tone === "green"
      ? "border-aibox-green text-aibox-green"
      : tone === "danger"
        ? "border-aibox-danger text-aibox-danger"
        : "border-aibox-line text-aibox-text2";
  return (
    <span className={`rounded-[2px] border px-1 py-[1px] font-mono text-[10px] leading-none ${cls}`}>
      {children}
    </span>
  );
}

export default function NoticePanel({
  rt,
  onClose,
  focusId,
}: {
  rt: NoticeRuntime;
  onClose: () => void;
  /** 打开时直接进哪一条的详情（启动时「紧急公告」强制弹层用） */
  focusId?: string | null;
}) {
  const { t, i18n } = useTranslation();
  const lang = i18n.resolvedLanguage;
  const [selectedId, setSelectedId] = useState<string | null>(focusId ?? null);
  const [cat, setCat] = useState<string>("all");

  const groups = useMemo(() => groupByCategory(rt.items, rt.local), [rt.items, rt.local]);
  const selected = useMemo(
    () => rt.items.find((i) => i.id === selectedId) ?? null,
    [rt.items, selectedId],
  );
  const visible = useMemo(
    () => (cat === "all" ? rt.items : rt.items.filter((i) => i.category === cat)),
    [rt.items, cat],
  );

  // 打开详情 = 已读（**进详情才记**：列表里出现不算读过）
  useEffect(() => {
    if (selectedId) rt.markRead(selectedId);
    // 只看 selectedId：rt 每次渲染都是新对象，依赖它会把 effect 打成每帧执行
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selectedId]);

  // 打开面板就补拉一次（用户主动看的时候要看到最新的；60 秒门在 hook 里）
  useEffect(() => {
    void rt.refresh(false);
    // 只在挂载时拉一次：rt 每次渲染都是新对象，依赖它会把请求打成死循环
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // ESC：详情里 → 回列表；列表里 → 关面板（**退一步**，不是直接消失）
  useEscapeKey(true, () => {
    if (selectedId) setSelectedId(null);
    else onClose();
  });

  const open = (item: NoticeItem) => setSelectedId(item.id);

  const link = selected ? bodyLink(selected.body) : null;

  return (
    <div className="mx-auto flex h-full max-w-xl flex-col gap-3" data-testid="notice-panel">
      <header className="flex items-center justify-between gap-2">
        <h1 className="flex items-center gap-2 font-display text-xl font-bold text-aibox-cream">
          {selected ? t("notice.detailTitle") : t("notice.title")}
          {!selected && rt.unread > 0 ? (
            <span
              className="rounded-full border border-aibox-green px-1.5 py-[1px] font-mono text-[10px] leading-none text-aibox-green"
              data-testid="notice-unread-total"
            >
              {badgeText(rt.unread)}
            </span>
          ) : null}
          {rt.loading && !selected ? (
            <span className="font-mono text-[10px] font-normal text-aibox-text2">
              {t("notice.loading")}
            </span>
          ) : null}
        </h1>
        <div className="flex shrink-0 items-center gap-2">
          {!selected && rt.unread > 0 ? (
            <button
              type="button"
              data-testid="notice-mark-all"
              onClick={() => rt.markAllRead()}
              className="rounded-[4px] border border-aibox-line px-2.5 py-1 font-mono text-[11px] text-aibox-text2 hover:border-aibox-green hover:text-aibox-green"
            >
              {t("notice.markAllRead")}
            </button>
          ) : null}
          <button
            type="button"
            data-testid="notice-close"
            onClick={selected ? () => setSelectedId(null) : onClose}
            className="rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green"
          >
            {selected ? t("notice.back") : t("notice.close")}
          </button>
        </div>
      </header>

      {selected ? (
        /* ── 详情 ─────────────────────────────────────────────── */
        <section
          className="flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto rounded-[6px] border border-aibox-line bg-aibox-raised p-4"
          data-testid="notice-detail"
          data-notice-id={selected.id}
        >
          <div className="flex flex-wrap items-center gap-1.5">
            {selected.urgent ? <Chip tone="danger">{t("notice.urgent")}</Chip> : null}
            {selected.personal ? <Chip tone="green">{t("notice.personal")}</Chip> : null}
            {selected.pinned ? <Chip tone="muted">{t("notice.pinned")}</Chip> : null}
            <span className="font-mono text-[10px] text-aibox-text2">
              {formatTime(selected.startsAt, lang)}
            </span>
          </div>
          <h2 className="font-display text-base font-semibold leading-snug text-aibox-cream">
            {selected.title}
          </h2>
          <p
            className="whitespace-pre-wrap break-words text-sm leading-relaxed text-aibox-text1"
            data-testid="notice-body"
          >
            {selected.body}
          </p>
          {/* 整条正文就是一个链接才给按钮（长文本里的 URL 刻意不可点） */}
          {link ? (
            <button
              type="button"
              data-testid="notice-open-link"
              onClick={() => void openExternal(link)}
              className="mt-1 self-start rounded-[4px] border border-aibox-green px-3 py-1.5 font-mono text-xs text-aibox-green hover:bg-aibox-green/10"
            >
              {t("notice.openLink")}
            </button>
          ) : null}
        </section>
      ) : (
        /* ── 列表 ─────────────────────────────────────────────── */
        <>
          <div className="flex flex-wrap gap-2" role="tablist" aria-label={t("notice.filter")}>
            <button
              type="button"
              role="tab"
              aria-selected={cat === "all"}
              onClick={() => setCat("all")}
              data-testid="notice-cat-all"
              className={[
                "rounded-[4px] border px-3 py-1.5 font-mono text-[11px]",
                cat === "all"
                  ? "border-aibox-green text-aibox-green"
                  : "border-aibox-line text-aibox-text2 hover:text-aibox-green",
              ].join(" ")}
            >
              {t("notice.all")}
              {rt.unread > 0 ? ` · ${badgeText(rt.unread)}` : ""}
            </button>
            {groups.map((g) => (
              <button
                key={g.category}
                type="button"
                role="tab"
                aria-selected={cat === g.category}
                onClick={() => setCat(g.category)}
                data-testid={`notice-cat-${g.category}`}
                className={[
                  "rounded-[4px] border px-3 py-1.5 font-mono text-[11px]",
                  cat === g.category
                    ? "border-aibox-green text-aibox-green"
                    : "border-aibox-line text-aibox-text2 hover:text-aibox-green",
                ].join(" ")}
              >
                {categoryLabel(g.category, t)}
                {g.unread > 0 ? ` · ${badgeText(g.unread)}` : ""}
              </button>
            ))}
          </div>

          {visible.length === 0 ? (
            // 空态写人话：不是「无数据」，也别让用户以为坏了（可能是真的没有）
            <div
              className="flex flex-1 flex-col items-center justify-center gap-2 rounded-[6px] border border-dashed border-aibox-line p-6 text-center"
              data-testid="notice-empty"
            >
              <p className="text-sm text-aibox-text1">{t("notice.empty")}</p>
              <p className="text-xs leading-relaxed text-aibox-text2">{t("notice.emptyHint")}</p>
            </div>
          ) : (
            <ul className="flex min-h-0 flex-1 flex-col gap-2 overflow-y-auto" data-testid="notice-list">
              {visible.map((item) => {
                const unread = isUnread(item, rt.local);
                return (
                  <li key={item.id}>
                    <button
                      type="button"
                      onClick={() => open(item)}
                      data-testid={`notice-item-${item.id}`}
                      data-unread={unread ? "true" : "false"}
                      className={[
                        "flex w-full items-start gap-2 rounded-[6px] border px-3 py-2 text-left",
                        unread
                          ? "border-aibox-green/50 bg-aibox-green/5 hover:border-aibox-green"
                          : "border-aibox-line bg-aibox-raised hover:border-aibox-green/60",
                      ].join(" ")}
                    >
                      {/* 未读圆点：已读就留一个等宽占位，避免文字左右跳 */}
                      <span
                        aria-hidden="true"
                        className={[
                          "mt-1.5 h-2 w-2 shrink-0 rounded-full",
                          unread ? "bg-aibox-green" : "bg-transparent",
                        ].join(" ")}
                      />
                      <span className="flex min-w-0 flex-1 flex-col gap-1">
                        <span className="flex flex-wrap items-center gap-1.5">
                          {item.urgent ? <Chip tone="danger">{t("notice.urgent")}</Chip> : null}
                          {item.personal ? <Chip tone="green">{t("notice.personal")}</Chip> : null}
                          <span
                            className={[
                              "truncate text-sm",
                              unread ? "font-semibold text-aibox-cream" : "text-aibox-text1",
                            ].join(" ")}
                          >
                            {item.title}
                          </span>
                        </span>
                        {item.body ? (
                          // 摘要：首行 + 单行截断（详情里才给完整正文）
                          <span className="truncate text-xs text-aibox-text2">{item.body}</span>
                        ) : null}
                        <span className="font-mono text-[10px] text-aibox-text2">
                          {formatTime(item.startsAt, lang)}
                        </span>
                      </span>
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </>
      )}
    </div>
  );
}
