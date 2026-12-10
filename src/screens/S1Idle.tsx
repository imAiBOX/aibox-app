/**
 * S1 IDLE 应用目录：卡片网格 auto-fill minmax(260px)，
 * 卡片 = 图标+名称+一句话+难度点+平台徽章+状态徽章（+可升级徽章）；侧栏体检入口 E3。
 * 顶部：已装应用更新聚合条（可展开跳卡片）+ 目录新增提示（可关）。
 */
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { AppIndex, AppIndexEntry, AppUpdateRow } from "../net/client";
import { recommendApps } from "../state/recommend";
import {
  AGGREGATOR_PROVIDERS,
  KEY_HUB_MIN_COVERAGE,
  keyCoverage,
  keyProviderCoverage,
  sharedKeyProvider,
} from "../state/keyHub";
import { isMacPlatform } from "../platform";
import BoardPanel from "../components/BoardPanel";
import { useBoard } from "../hooks/useBoard";
import {
  ALL_CATEGORIES,
  deriveCategories,
  filterApps,
  messageKeyForCode,
  sidebarScanRows,
  type ScanReport,
} from "../state";

function Difficulty({ n }: { n: number }) {
  const { t } = useTranslation();
  const dots = Math.max(0, Math.min(5, Math.round(n)));
  return (
    <span className="font-mono text-[11px] text-aibox-text2" title={t("s1.difficulty")}>
      {"●".repeat(dots)}
      {"○".repeat(5 - dots)}
    </span>
  );
}

/** 徽章派生（registry 真数据 → 三态）：已装 > stable 可安装 > 版本核对中 */
export function appBadge(a: AppIndexEntry): "installed" | "installable" | "checking" {
  if (a.installedVersion) return "installed";
  return a.status === "stable" ? "installable" : "checking";
}

/** 一句话简介：tagline 按当前语言取，回落 en / 空 */
function taglineOf(a: AppIndexEntry, lang: string): string {
  const tl = a.tagline;
  if (!tl) return "";
  return tl[lang] ?? tl[lang.split("-")[0] ?? ""] ?? tl.en ?? Object.values(tl)[0] ?? "";
}

function StatusBadge({ entry, upgradeTo }: { entry: AppIndexEntry; upgradeTo?: string }) {
  const { t } = useTranslation();
  const kind = appBadge(entry);
  return (
    <span className="flex flex-wrap items-center justify-end gap-1.5">
      {kind === "installed" && (
        <span className="rounded-[4px] border border-aibox-ok px-2 py-0.5 font-mono text-[10px] text-aibox-ok">
          {t("s1.statusInstalled")} {entry.installedVersion}
        </span>
      )}
      {kind === "checking" && (
        <span className="rounded-[4px] border border-aibox-info px-2 py-0.5 font-mono text-[10px] text-aibox-info">
          {t("s1.statusChecking")}
        </span>
      )}
      {kind === "installable" && (
        <span className="rounded-[4px] border border-aibox-green px-2 py-0.5 font-mono text-[10px] text-aibox-green">
          {t("s1.statusInstallable")}
        </span>
      )}
      {/* 可升级徽章（info 色，区别于「已装」绿徽章） */}
      {upgradeTo && (
        <span className="rounded-[4px] border border-aibox-info bg-aibox-info/10 px-2 py-0.5 font-mono text-[10px] text-aibox-info">
          {t("s1.upgradeTo", { version: upgradeTo })}
        </span>
      )}
    </span>
  );
}

export default function S1Idle({
  index,
  scan,
  loading,
  indexError,
  onRetryIndex,
  installedIds,
  selectedId,
  onSelect,
  onOpenDoctor,
  appUpdates,
  newApps,
  onDismissNewApps,
}: {
  index: AppIndex | null;
  scan: ScanReport | null;
  loading: boolean;
  /** registry 目录加载失败码（非空 → 显示人话原因 + 重试按钮） */
  indexError: string | null;
  /** 已装应用 id（用于「为你推荐」：同分类优先） */
  installedIds?: string[];
  /** 重试拉目录（S1 空态里的「重试」） */
  onRetryIndex: () => void;
  selectedId: string | null;
  onSelect: (id: string) => void;
  onOpenDoctor: () => void;
  /** check_app_updates 结果（有 hasUpdate 的行 → 徽章/聚合条） */
  appUpdates: AppUpdateRow[];
  /** 目录新增的 app id（首启为空；可关） */
  newApps: string[];
  onDismissNewApps: () => void;
}) {
  const { t, i18n } = useTranslation();
  const lang = i18n.resolvedLanguage ?? "en";
  // 右栏内容位（公告 / 广告）：无投放 → null，什么都不画（不占位）
  const boardItem = useBoard(lang);
  const [updatesOpen, setUpdatesOpen] = useState(false);
  /** 分类 chips（默认 All）+ 搜索框；过滤经 175ms 防抖后与分类组合生效 */
  const [category, setCategory] = useState(ALL_CATEGORIES);
  /** 展开的「一个 key 通吃」服务商 */
  const [hubOpen, setHubOpen] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [debouncedQuery, setDebouncedQuery] = useState("");

  useEffect(() => {
    const id = window.setTimeout(() => setDebouncedQuery(query), 175);
    return () => window.clearTimeout(id);
  }, [query]);

  const allApps = index?.apps ?? [];
  /** 先分类后搜索的组合过滤（纯函数，见 state/appFilter） */
  const visible = filterApps(allApps, debouncedQuery, category);
  /** chips 数据源从 index 推导（不硬编码分类枚举）；计数随搜索收窄；顺序取 registry categoriesOrder */
  const searchHit = filterApps(allApps, debouncedQuery, ALL_CATEGORIES);
  const chips = [
    { id: ALL_CATEGORIES, count: searchHit.length },
    // 顺序真源 = registry `categoriesOrder`（后台可改）；缺失则回落首次出现顺序
    ...deriveCategories(searchHit, index?.categoriesOrder),
  ];
  /** 一键清空：搜索 + 分类同时复位 */
  const clearFilters = () => {
    setQuery("");
    setDebouncedQuery("");
    setCategory(ALL_CATEGORIES);
  };

  const nameOf = (id: string): string => index?.apps.find((a) => a.id === id)?.name ?? id;
  /** 已装应用的分类（推荐理由：同分类） */
  const installedCategories = new Set(
    (index?.apps ?? [])
      .filter((a) => (installedIds ?? []).includes(a.id))
      .map((a) => a.category)
      .filter((x): x is string => !!x),
  );
  /** 「一个 key 通吃」的聚合（纯函数见 state/keyHub.ts） */
  const keyHubs = keyProviderCoverage(index?.apps ?? [])
    .filter((h) => h.count >= KEY_HUB_MIN_COVERAGE)
    .slice(0, 4);
  /** 展开的 key 通吃服务商 → 该 key 能用的应用（直接声明 / 换个地址也能用） */
  const hubCoverage = hubOpen ? keyCoverage(index?.apps ?? [], hubOpen) : { direct: [], compatible: [] };
  const hubApps = hubCoverage.direct;
  const hubCompat = hubCoverage.compatible;
  /** 候选应用与已装应用共用的 key（推荐理由用） */
  const sharedKey = (a: AppIndexEntry): string | null =>
    sharedKeyProvider(a, (index?.apps ?? []).filter((x) => (installedIds ?? []).includes(x.id)));
  /** 为你推荐（纯函数见 state/recommend.ts） */
  const recommended = recommendApps(index?.apps ?? [], {
    installedIds: installedIds ?? [],
    limit: 4,
    platform: isMacPlatform() ? "macos" : "windows",
    // 运营干预（registry 顶层 recommend，后台可改；缺省 = 纯算法排序）
    pin: index?.recommend?.pin,
    hide: index?.recommend?.hide,
    // 已装应用用到的 key 服务商 → 候选共用同一 key 时排更前（配一次就够）
    installedKeyProviders: [
      ...new Set(
        (index?.apps ?? [])
          .filter((a) => (installedIds ?? []).includes(a.id))
          .flatMap((a) => a.keyProviders ?? []),
      ),
    ],
  });
  const updatable = appUpdates.filter((r) => r.hasUpdate);

  /** 展开列表点项 → 跳到对应卡片（选中 + 滚动居中） */
  const jumpTo = (id: string) => {
    onSelect(id);
    window.requestAnimationFrame(() =>
      document.getElementById(`app-card-${id}`)?.scrollIntoView({ behavior: "smooth", block: "center" }),
    );
  };

  return (
    <div className="flex h-full gap-5">
      <div className="min-w-0 flex-1">
        <header className="mb-4 flex items-baseline justify-between">
          <div className="flex items-center gap-2.5">
            <h1 className="font-display text-xl font-bold text-aibox-cream">{t("s1.title")}</h1>
            {/* 离线目录（快照）：网络+缓存全挂时构建时嵌入的 registry 快照兑底 */}
            {index?.offlineSnapshot && (
              <span
                className="rounded-[4px] border border-[#f5c518] px-2 py-0.5 font-mono text-[10px] text-[#f5c518]"
                title={t("s1.offlineSnapshot")}
              >
                {t("s1.offlineSnapshot")}
              </span>
            )}
          </div>
          <span className="font-mono text-[11px] text-aibox-text2">
            {t("s1.subtitle", { count: allApps.length })}
          </span>
        </header>

        {/* 一句话说清「AiBOX 是干什么的、会不会动我的系统」——
            小白第一次打开一个陌生软件，最想知道的就是这两件事。 */}
        <p className="-mt-2 mb-3 text-xs leading-relaxed text-aibox-text2">{t("s1.intro")}</p>

        {/* 已装应用更新聚合条（黄条；点击展开列表 → 跳卡片；本批只提醒+入口） */}
        {updatable.length > 0 && (
          <div className="mb-3 rounded-[6px] border border-[#f5c518] bg-[#f5c518]/15 px-4 py-2 text-sm text-aibox-cream">
            <button
              type="button"
              className="flex w-full items-center justify-between gap-3 text-left"
              onClick={() => setUpdatesOpen((o) => !o)}
              aria-expanded={updatesOpen}
            >
              <span>{t("s1.updatesBar", { count: updatable.length })}</span>
              <span className="font-mono text-[11px] text-aibox-text2">
                {updatesOpen ? "▲" : "▼"}
              </span>
            </button>
            {updatesOpen && (
              <ul className="mt-2 flex flex-col gap-1.5">
                {updatable.map((r) => (
                  <li key={r.appId}>
                    <button
                      type="button"
                      className="flex w-full items-center justify-between gap-3 rounded-[4px] border border-aibox-line bg-aibox-bg px-3 py-1.5 text-left text-xs hover:border-aibox-green"
                      onClick={() => jumpTo(r.appId)}
                    >
                      <span className="text-aibox-text1">{nameOf(r.appId)}</span>
                      <span className="font-mono text-[10px] text-aibox-green">
                        {t("s1.upgradeTo", { version: r.latest ?? "?" })}
                      </span>
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </div>
        )}

        {/* 目录新增提示（人话，可关） */}
        {newApps.length > 0 && (
          <div className="mb-3 flex items-center justify-between gap-3 rounded-[6px] border border-aibox-info/60 bg-aibox-info/10 px-4 py-2 text-xs text-aibox-info">
            <span>
              {t("s1.newApps", {
                names: newApps.map(nameOf).join(lang.startsWith("zh") ? "、" : ", "),
              })}
            </span>
            <button
              type="button"
              onClick={onDismissNewApps}
              title={t("s1.dismiss")}
              aria-label={t("s1.dismiss")}
              className="shrink-0 rounded-[3px] px-1.5 font-mono text-sm text-aibox-info hover:text-aibox-cream"
            >
              ×
            </button>
          </div>
        )}

        {loading && <p className="font-mono text-xs text-aibox-text2">{t("s1.loading")}</p>}
        {/* 目录拉不到：说人话 + 给一条出路（重试）。旧版只有一句「检查下网络」，
            而目录源互不一致（防篡改拒绝）时这句话是误导，且用户无处可试。 */}
        {!loading && indexError && (
          <div className="rounded-[6px] border border-aibox-danger bg-aibox-danger/10 px-4 py-3">
            <p className="text-sm font-semibold text-aibox-text1">{t("s1.loadFail")}</p>
            <p className="mt-1 text-xs leading-relaxed text-aibox-text2">
              {t(messageKeyForCode(indexError))}
            </p>
            <p className="mt-1 font-mono text-[10px] text-aibox-text2">{indexError}</p>
            <button
              type="button"
              onClick={onRetryIndex}
              className="mt-2 rounded-[4px] border border-aibox-green px-3 py-1.5 font-mono text-xs text-aibox-green hover:bg-aibox-green/10"
            >
              {t("err.retry")}
            </button>
          </div>
        )}
        {/* 目录拉回来但是空的（构建期快照损坏/服务端异常）→ 解释 + 给一个「重试」出口 */}
        {!loading && !indexError && (!index || index.apps.length === 0) && (
          <div className="rounded-[6px] border border-aibox-line bg-aibox-raised px-4 py-4">
            <p className="text-sm text-aibox-text2">{t("s1.empty")}</p>
            <button
              type="button"
              onClick={onRetryIndex}
              className="mt-2 rounded-[4px] border border-aibox-green px-3 py-1.5 font-mono text-xs text-aibox-green hover:bg-aibox-green/10"
            >
              {t("err.retry")}
            </button>
          </div>
        )}

        {/* 搜索 + 分类 chips（黑底绿 accent、圆角≤8、等宽 placeholder；组合过滤） */}
        {!loading && index && index.apps.length > 0 && (
          <div className="mb-4 flex flex-col gap-2.5">
            <div className="relative w-full sm:max-w-xs">
              <input
                type="text"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t("s1.searchPlaceholder")}
                aria-label={t("s1.searchPlaceholder")}
                className="w-full rounded-[4px] border border-aibox-line bg-aibox-bg py-2 pl-3 pr-8 font-mono text-sm text-aibox-text1 outline-none placeholder:text-aibox-text2 focus:border-aibox-green"
              />
              {query && (
                <button
                  type="button"
                  onClick={() => setQuery("")}
                  title={t("s1.searchClear")}
                  aria-label={t("s1.searchClear")}
                  className="absolute right-2 top-1/2 -translate-y-1/2 rounded-[3px] px-1 font-mono text-sm text-aibox-text2 hover:text-aibox-green"
                >
                  ×
                </button>
              )}
            </div>
            <div className="flex flex-wrap items-center gap-1.5 overflow-x-auto">
              {chips.map((c) => {
                const active = category === c.id;
                const label =
                  c.id === ALL_CATEGORIES ? t("s1.all") : t(`app.category.${c.id}`, { defaultValue: c.id });
                return (
                  <button
                    key={c.id}
                    type="button"
                    onClick={() => setCategory(c.id)}
                    aria-pressed={active}
                    className={[
                      "rounded-[4px] border px-2.5 py-1 text-xs transition-colors",
                      active
                        ? "border-aibox-green bg-aibox-green/10 text-aibox-green"
                        : "border-aibox-line text-aibox-text2 hover:border-aibox-text2 hover:text-aibox-text1",
                    ].join(" ")}
                  >
                    {label}
                    <span className="ml-1.5 font-mono text-[10px] opacity-70">{c.count}</span>
                  </button>
                );
              })}
            </div>
          </div>
        )}

        {/* 空态人话：有过滤条件但无命中 → 一键清空 */}
        {!loading && index && index.apps.length > 0 && visible.length === 0 && (
          <div className="rounded-[6px] border border-aibox-line bg-aibox-raised px-4 py-6 text-center">
            <p className="text-sm text-aibox-text2">{t("s1.noMatches")}</p>
            <button
              type="button"
              onClick={clearFilters}
              className="mt-3 rounded-[4px] border border-aibox-green px-3 py-1.5 font-mono text-xs text-aibox-green hover:bg-aibox-green/10"
            >
              {t("s1.searchClear")}
            </button>
          </div>
        )}

        {/* 一个 key 通吃：这是本产品与「一堆应用各自要 key」的根本差异 ——
            配一次 key，就能装好一大批应用。放在推荐之上（价值主张先于清单）。 */}
        {keyHubs.length > 0 && (
          <section className="mb-5 rounded-[6px] border border-aibox-green/50 bg-aibox-green/5 p-4">
            <h2 className="mb-1 font-display text-sm font-semibold text-aibox-green">
              {t("s1.keyHubTitle")}
            </h2>
            <p className="mb-3 text-xs leading-relaxed text-aibox-text2">{t("s1.keyHubHint")}</p>
            <div className="flex flex-wrap gap-2">
              {keyHubs.map((h) => {
                // 聚合 key 要多说一句：直接声明之外，还有一批「填个地址就能用」的应用，
                // 否则用户会拿 22 和 openai 的 30 比，误以为主推的这个覆盖更差。
                const compat =
                  (AGGREGATOR_PROVIDERS as readonly string[]).includes(h.provider)
                    ? keyCoverage(index?.apps ?? [], h.provider).compatible.length
                    : 0;
                return (
                  <button
                    key={h.provider}
                    type="button"
                    onClick={() => setHubOpen(h.provider)}
                    className="rounded-[4px] border border-aibox-line bg-aibox-bg px-3 py-2 text-left hover:border-aibox-green"
                  >
                    <span className="block font-mono text-xs text-aibox-text1">{h.provider}</span>
                    <span className="block text-[10px] text-aibox-text2">
                      {t("s1.keyHubDirect", { count: h.count })}
                    </span>
                    {compat > 0 && (
                      <span className="block text-[10px] text-aibox-text2/80">
                        {t("s1.keyHubCompat", { count: compat })}
                      </span>
                    )}
                  </button>
                );
              })}
            </div>
            {hubOpen && (
              <>
                {hubCompat.length > 0 && (
                  <p className="mt-3 border-t border-aibox-line pt-3 text-[11px] leading-relaxed text-aibox-text2">
                    {t("s1.keyHubCompatHint", {
                      direct: hubApps.length,
                      compat: hubCompat.length,
                      provider: hubOpen,
                    })}
                  </p>
                )}
              </>
            )}
            {hubOpen && (
              <ul className="mt-2 flex flex-wrap gap-2">
                {(hubApps ?? []).map((a) => (
                  <li key={a.id}>
                    <button
                      type="button"
                      onClick={() => {
                        setHubOpen(null);
                        onSelect(a.id);
                      }}
                      className="rounded-[4px] border border-aibox-line px-2 py-1 font-mono text-[11px] text-aibox-text2 hover:border-aibox-green hover:text-aibox-green"
                    >
                      {a.name}
                    </button>
                  </li>
                ))}
              </ul>
            )}
            {hubOpen && hubCompat.length > 0 && (
              <ul className="mt-2 flex flex-wrap gap-2">
                {hubCompat.map((a) => (
                  <li key={a.id}>
                    <button
                      type="button"
                      onClick={() => {
                        setHubOpen(null);
                        onSelect(a.id);
                      }}
                      className="rounded-[4px] border border-dashed border-aibox-line px-2 py-1 font-mono text-[11px] text-aibox-text2/70 hover:border-aibox-green hover:text-aibox-green"
                    >
                      {a.name}
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </section>
        )}

        {/* 为你推荐：目录变大后新手会迷路 → 把「你可能正好需要的」放最前面。
            带一句理由（同分类），才不像随机推荐。 */}
        {recommended.length > 0 && (
          <section className="mb-5">
            <div className="mb-2 flex items-baseline gap-2">
              <h2 className="font-display text-sm font-semibold text-aibox-green">
                {t("s1.recommendTitle")}
              </h2>
              <span className="text-[11px] text-aibox-text2">{t("s1.recommendHint")}</span>
            </div>
            <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
              {recommended.map((a) => (
                <button
                  key={a.id}
                  type="button"
                  onClick={() => onSelect(a.id)}
                  className="flex flex-col gap-1 rounded-[6px] border border-aibox-line bg-aibox-raised p-3 text-left hover:border-aibox-green"
                >
                  <span className="text-sm font-semibold text-aibox-text1">{a.name}</span>
                  <span className="text-[11px] leading-relaxed text-aibox-text2">
                    {taglineOf(a, lang) ?? ""}
                  </span>
                  {sharedKey(a) ? (
                    <span className="mt-1 font-mono text-[10px] text-aibox-green">
                      {t("s1.recommendSharedKey", { provider: sharedKey(a) ?? "" })}
                    </span>
                  ) : (
                    a.category &&
                    installedCategories.has(a.category) && (
                      <span className="mt-1 font-mono text-[10px] text-aibox-green">
                        {t("s1.recommendSameCategory")}
                      </span>
                    )
                  )}
                </button>
              ))}
            </div>
          </section>
        )}

        <div className="grid gap-4 [grid-template-columns:repeat(auto-fill,minmax(260px,1fr))]">
          {visible.map((a) => (
            <button
              key={a.id}
              id={`app-card-${a.id}`}
              type="button"
              onClick={() => onSelect(a.id)}
              className={[
                "flex flex-col gap-2 rounded-[6px] border bg-aibox-raised p-4 text-left transition-colors",
                selectedId === a.id
                  ? "border-aibox-green"
                  : "border-aibox-line hover:border-aibox-text2",
              ].join(" ")}
            >
              <div className="flex items-center justify-between">
                {/* 应用图标占位：像素方块母题 */}
                <span
                  aria-hidden
                  className="flex h-9 w-9 items-center justify-center rounded-[4px] bg-aibox-green font-display text-sm font-bold text-aibox-bg"
                >
                  {a.name.slice(0, 1)}
                </span>
                {/* 选中反馈：旧版只有边框变色，小白不知道选没选上 */}
                {selectedId === a.id && (
                  <span className="rounded-[4px] border border-aibox-green px-2 py-0.5 font-mono text-[10px] text-aibox-green">
                    {t("s1.selected")}
                  </span>
                )}
                <StatusBadge entry={a} upgradeTo={appUpdates.find((r) => r.hasUpdate && r.appId === a.id)?.latest} />
              </div>
              <span className="font-display text-base font-semibold text-aibox-text1">
                {a.name}
              </span>
              <span className="text-xs leading-relaxed text-aibox-text2">
                {taglineOf(a, lang)}
              </span>
              <div className="mt-auto flex items-center justify-between gap-2 pt-1">
                <Difficulty n={a.difficulty ?? 3} />
                <span className="flex gap-1">
                  {a.platforms.map((p) => (
                    <span
                      key={p}
                      className="rounded-[3px] border border-aibox-line px-1.5 py-0.5 font-mono text-[10px] text-aibox-text2"
                    >
                      {p === "windows" ? "Windows" : p === "macos" ? "macOS" : p}
                    </span>
                  ))}
                </span>
              </div>
            </button>
          ))}
        </div>
      </div>

      {/* 侧栏体检入口 E3 */}
      {/* 侧栏体检入口：旧版 `lg:flex` → 窗口宽度 <1024px 时**整个入口消失**
          （而窗口最小可缩到 900px）→ 用户以为没有这个功能。改为 md 起可见。 */}
      <aside className="hidden w-52 shrink-0 flex-col gap-3 border-l border-aibox-line pl-4 md:flex">
        <h2 className="font-display text-sm font-semibold text-aibox-cream">{t("s1.doctorTitle")}</h2>
        <p className="text-xs leading-relaxed text-aibox-text2">{t("s1.doctorDesc")}</p>
        {scan && (
          <div className="flex flex-col gap-1.5 font-mono text-[11px]">
            {sidebarScanRows(scan).map((it) => (
              <span key={it.id} className="flex items-center justify-between">
                <span className="text-aibox-text2">{t(it.labelKey)}</span>
                <span className={it.ok ? "text-aibox-ok" : "text-aibox-danger"}>
                  {it.ok ? "√" : "!"} {it.value ?? ""}
                </span>
              </span>
            ))}
          </div>
        )}
        <button
          type="button"
          onClick={onOpenDoctor}
          className="mt-auto rounded-[4px] border border-aibox-line px-3 py-2 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green"
        >
          {t("s1.doctorOpen")}
        </button>
        {/* 体检按钮下方的那片空白 = 公告 / 广告位（坐位 1）。主流量的位置永远留给体检入口，
            内容块放在它下面、不加动效、不带焦点，没有投放时整块不存在。 */}
        <BoardPanel item={boardItem} />
      </aside>
    </div>
  );
}
