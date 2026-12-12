/**
 * 消息中心（公告 / 定向消息）：前端**纯逻辑层**（可单测，不碰 Tauri、不碰网络）。
 *
 * 规格：`docs/internal/NOTICE-CENTER-AND-GATE-20261212.md`
 * （§4 可见范围、§5 送达与已读的诚实边界、§7 额度与轮询频率）。
 *
 * 分工（重要）：
 * - **判定在服务端**（时间窗、语言、audience、定点设备）——客户端不实现「时间到了自己藏起来」，
 *   否则改一个时间窗就要逼用户升级；
 * - 这里只做四件事：防御式解析、本地已读/已弹记录、轮询节奏、上报体裁剪。
 *
 * 诚实边界（写进代码而不是只写进文档）：
 * - 我们只知道「这台设备**拿到过**哪些消息」，不知道「用户**看见**了」——关掉系统通知、
 *   开专注模式、机器不联网，后台的「已读 n / 送达 m」都到不了。所以这里**不做任何已读回执
 *   的花活**（不点开也算送达，点开才记已读）；
 * - 上报每天一次、失败静默不重试：它是统计，不是用户操作，不能因为它弹错误。
 */
import { payloadLink } from "./license";

/** 读取口（`GET`，带 `If-None-Match` 可 304）。 */
export const NOTICE_ENDPOINT = "https://aibox.im/api/notice";
/** 已读聚合上报（`POST`，每台设备每天最多一次）。 */
export const NOTICE_READ_ENDPOINT = "https://aibox.im/api/notice/read";

/**
 * 轮询间隔：**前台 5 分钟 / 后台 60 分钟**（规格 §7 实测额度）。
 *
 * 为什么前后台差 12 倍：公告的时效价值集中在「用户正看着屏幕」的时候；
 * 窗口藏在托盘里时 60 分钟已经够「紧急通知」在下一次打开时出现，
 * 而 600 台设备 × 60 分钟 ≈ 1.2 万次/日（Functions 免费额度 10 万/日）。
 */
export const NOTICE_VISIBLE_MS = 5 * 60 * 1000;
export const NOTICE_HIDDEN_MS = 60 * 60 * 1000;

/**
 * 抖动幅度（±20%）。
 *
 * 为什么必须有：所有客户端都是「启动后 + 5 分钟整」在拉，同一秒开机的 600 台
 * 会在同一秒打同一个接口 —— 抖动把这一秒摊成 2 分钟。抖动是**本地随机**的，
 * 不需要服务端配合（也就不会因为服务端没实现而失效）。
 */
export const NOTICE_JITTER = 0.2;

/** 上报间隔（每日一次；规格 §5：明细没必要，聚合就够）。 */
export const NOTICE_REPORT_INTERVAL_MS = 24 * 60 * 60 * 1000;

/** 单次上报条数上限（与服务端 `READ_REPORT_MAX` 同口径；超了整包会被拒）。 */
export const NOTICE_REPORT_MAX = 50;

/** 单条正文上限（与服务端 `NOTICE_BODY_MAX` 同口径；超长截断而不是整条丢弃）。 */
export const NOTICE_BODY_MAX = 2000;

/** 一条消息（服务端出参；字段名短，因为每分钟都可能被抓一次）。 */
export interface NoticeItem {
  id: string;
  title: string;
  body: string;
  /** 分类 tab（缺省 `announcement`；后台可自定义，未知分类原样展示） */
  category: string;
  /** 紧急：无视通知偏好与免打扰（只能靠本地去重避免重复弹） */
  urgent: boolean;
  /** 置顶（服务端排序已用；客户端只在列表里显示标记） */
  pinned: boolean;
  /** 生效开始时间（epoch ms；仅用于展示/排序，过滤在服务端） */
  startsAt: number;
  /** 结束时间（0 = 永不结束） */
  endsAt: number;
  /** 定点消息（只发给这一台设备）→ 列表里显示「發給你的」而不是「公告」 */
  personal: boolean;
}

/** 出参信封（`v` 留给以后换协议；只认 `v=1`）。 */
export interface NoticeEnvelope {
  v: 1;
  items: NoticeItem[];
  /** 服务端时间（可用于纠正本地时钟；时间窗判断不看它） */
  now: number;
}

/**
 * 本地状态（持久化；跨启动保留）。
 *
 * - `read`：用户**点开过**哪条（epoch ms）→ 未读圆点、未读数
 * - `seen`：**已经弹过系统通知/紧急弹层**哪条 → 同一条只打扰一次
 *   （两者刻意分开：被免打扰压下的通知没弹过，醒来还能补；但已读就是已读）
 * - `lastReportAt`：最近一次聚合上报的时间（每日一次的门）
 * - `lastFetchAt`：最近一次**尝试**拉取的时间（失败也写，用于退避——否则断网时
 *   每次可见性变化都重试一遍，等于把失败变成风暴）
 * - `etag`：上次拿到的内容标记（304 时省流量、也避免列表整体重渲染）
 */
export interface NoticeLocal {
  read: Record<string, number>;
  seen: Record<string, number>;
  lastReportAt: number;
  lastFetchAt: number;
  etag: string;
}

export const EMPTY_NOTICE_LOCAL: NoticeLocal = {
  read: {},
  seen: {},
  lastReportAt: 0,
  lastFetchAt: 0,
  etag: "",
};

/** 分类 tab 的一栏（含计数；未读数 > 0 才显示角标）。 */
export interface NoticeCategoryGroup {
  category: string;
  total: number;
  unread: number;
}

// ── 防御式解析 ──────────────────────────────────────────────────────

function str(v: unknown): string {
  return typeof v === "string" ? v : v == null ? "" : String(v);
}

function bool(v: unknown): boolean {
  return v === true || v === 1;
}

function ms(v: unknown): number {
  const n = typeof v === "number" ? v : Number(v);
  return Number.isFinite(n) && n > 0 ? n : 0;
}

/** 一张 `Record<id, ms>`（坏值丢弃，不抛）。 */
function msMap(v: unknown): Record<string, number> {
  if (!v || typeof v !== "object" || Array.isArray(v)) return {};
  const out: Record<string, number> = {};
  for (const [k, raw] of Object.entries(v as Record<string, unknown>)) {
    const n = ms(raw);
    if (!k || n === 0) continue;
    out[k] = n;
  }
  return out;
}

/**
 * 单条解析：**脏条目丢弃**（返回 `null`），不抛、不猜。
 *
 * 丢弃条件：没有 id（无法去重/上报）、id 超长（服务端上限 64）、没有标题
 * （一条没标题的公告在列表里就是一行空白，用户只会以为界面坏了）。
 * 正文超长**截断**（保留内容比整条丢掉有用）。
 */
function asItem(raw: unknown): NoticeItem | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const o = raw as Record<string, unknown>;
  const id = str(o.id).trim();
  if (!id || id.length > 64) return null;
  const title = str(o.title).trim();
  if (!title) return null;
  return {
    id,
    title,
    body: str(o.body).slice(0, NOTICE_BODY_MAX),
    category: str(o.category).trim() || "announcement",
    urgent: bool(o.urgent),
    pinned: bool(o.pinned),
    startsAt: ms(o.startsAt),
    endsAt: ms(o.endsAt),
    personal: bool(o.personal),
  };
}

/**
 * 解析出参信封。**不是 v=1 的信封就返回 `null`**（调用方保留旧列表）。
 *
 * 为什么坏信封是 `null` 而不是空列表：空列表 = 「真的没有新消息」，
 * 会被写进本地状态并清空界面；而一个解析不出的响应更可能是代理/网关的
 * 错误页 —— 那不该让用户的消息凭空消失。
 */
export function parseEnvelope(raw: unknown): NoticeEnvelope | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const o = raw as Record<string, unknown>;
  if (o.v !== 1) return null;
  const items: NoticeItem[] = [];
  const seen = new Set<string>();
  const rawItems = Array.isArray(o.items) ? o.items : [];
  for (const r of rawItems) {
    const item = asItem(r);
    // 同一 id 只留第一条（服务端不会给重复，但代理/重放可能）
    if (!item || seen.has(item.id)) continue;
    seen.add(item.id);
    items.push(item);
  }
  return { v: 1, items, now: ms(o.now) };
}

/** 从存储读回的本地状态（任何坏形状都退化成默认值，绝不抛）。 */
export function normalizeNoticeLocal(raw: unknown): NoticeLocal {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return { ...EMPTY_NOTICE_LOCAL };
  const o = raw as Record<string, unknown>;
  return {
    read: msMap(o.read),
    seen: msMap(o.seen),
    lastReportAt: ms(o.lastReportAt),
    lastFetchAt: ms(o.lastFetchAt),
    etag: str(o.etag),
  };
}

// ── 未读 / 已读 ────────────────────────────────────────────────────

/** 未读数（列表角标 + 左栏 ✉ 的红色小点）。 */
export function unreadCount(items: NoticeItem[], local: NoticeLocal): number {
  let n = 0;
  for (const item of items) if (!local.read[item.id]) n += 1;
  return n;
}

/** 是否未读（单条；列表渲染用）。 */
export function isUnread(item: NoticeItem, local: NoticeLocal): boolean {
  return !local.read[item.id];
}

/** 标记若干条为已读（返回新对象；纯函数，不修改入参）。 */
export function markRead(local: NoticeLocal, ids: string[], now: number): NoticeLocal {
  if (ids.length === 0) return local;
  const read = { ...local.read };
  for (const id of ids) if (id && !read[id]) read[id] = now;
  return { ...local, read };
}

/** 全部标为已读（只标当前列表里有的，历史 id 不无限增长）。 */
export function markAllRead(local: NoticeLocal, items: NoticeItem[], now: number): NoticeLocal {
  return markRead(
    local,
    items.map((i) => i.id),
    now,
  );
}

/** 记「已经打扰过」（系统通知投递成功 / 紧急弹层弹过之后才调用）。 */
export function markSeen(local: NoticeLocal, ids: string[], now: number): NoticeLocal {
  if (ids.length === 0) return local;
  const seen = { ...local.seen };
  for (const id of ids) if (id && !seen[id]) seen[id] = now;
  return { ...local, seen };
}

/** 记一次「尝试拉取」（成功/失败都写：失败也要退避）。 */
export function touchFetch(local: NoticeLocal, now: number, etag?: string | null): NoticeLocal {
  return { ...local, lastFetchAt: now, etag: etag ?? local.etag };
}

// ── 分类 tab ───────────────────────────────────────────────────────

/**
 * 按分类分组（顺序 = 列表里第一次出现的顺序，即服务端的「置顶 → 最新」）。
 *
 * 为什么不多带一个「全部」：那是调用方的事（它的未读数是总和，不是某一类），
 * 在这里塞进去会让「分类」这个语义变成「分类 + 一个假分类」。
 */
export function groupByCategory(items: NoticeItem[], local: NoticeLocal): NoticeCategoryGroup[] {
  const map = new Map<string, NoticeCategoryGroup>();
  for (const item of items) {
    const g = map.get(item.category) ?? { category: item.category, total: 0, unread: 0 };
    g.total += 1;
    if (!local.read[item.id]) g.unread += 1;
    map.set(item.category, g);
  }
  return [...map.values()];
}

// ── 轮询节奏 ───────────────────────────────────────────────────────

/**
 * 下一次轮询的间隔（含 ±20% 抖动）。
 *
 * `rand` 可注入（`[0,1)`，默认 `Math.random`）：抖动区间必须能被单测钉死，
 * 否则「±20%」只是一句注释。
 */
export function pollIntervalMs(visible: boolean, rand: number = Math.random()): number {
  const base = visible ? NOTICE_VISIBLE_MS : NOTICE_HIDDEN_MS;
  // 夹到 [0,1]：调用方传了脏值也不该让间隔变成负数（负 setTimeout = 立刻重排 = 死循环）
  const r = Math.min(1, Math.max(0, Number.isFinite(rand) ? rand : 0.5));
  const factor = 1 + (r * 2 - 1) * NOTICE_JITTER;
  return Math.round(base * factor);
}

// ── 通知 / 弹层 ───────────────────────────────────────────────────

/**
 * 该发系统通知的条目：**只挑没弹过的**（`seen`），紧急的排在前面。
 *
 * 「紧急无视偏好与免打扰」的判定放在调用方（hook），因为那要看用户设置；
 * 这里只负责「同一条只打扰一次」——没有这条去重，5 分钟轮询会变成骚扰。
 */
export function notifyCandidates(items: NoticeItem[], local: NoticeLocal): NoticeItem[] {
  return items
    .filter((item) => !local.seen[item.id])
    .sort((a, b) => {
      if (a.urgent !== b.urgent) return a.urgent ? -1 : 1;
      if (a.startsAt !== b.startsAt) return b.startsAt - a.startsAt;
      return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
    });
}

/**
 * 启动时该不该弹「紧急公告」大弹层（未读 + 紧急 + 没弹过）。
 *
 * 返回**最新的一条**（服务端已按「置顶 → 最新」排好，取第一条即可）：
 * 一次弹三层弹层没人会读第二条，先看完这条，剩下的留在列表里。
 */
export function pickUrgentBanner(items: NoticeItem[], local: NoticeLocal): NoticeItem | null {
  for (const item of items) {
    if (!item.urgent) continue;
    if (local.read[item.id] || local.seen[item.id]) continue;
    return item;
  }
  return null;
}

// ── 已读上报 ───────────────────────────────────────────────────────

/** 上报体（与服务端 `parseReadReport` 同形状）。 */
export interface NoticeReadReport {
  deviceHash: string;
  items: { id: string; read: boolean }[];
}

/**
 * 生成每日一次的已读上报体；不该上报时返回 `null`。
 *
 * 三条规则：
 * 1. **每天最多一次**（`lastReportAt` 门）——它是统计，不是实时同步；
 * 2. **未读优先**：条目超过 50 条时，先报没读过的（后台想知道「哪些没人看」，
 *    「哪些看了」从已读条数就能推）；
 * 3. 没有 deviceHash / 没有条目 → `null`（没身份的上报服务端会直接拒）。
 *
 * 调用方在拿到非 `null` 后应立刻把 `lastReportAt` 写成 `nowMs`：
 * 上报失败**不重试**（否则断网时每次轮询都重发同一包）。
 */
export function reportPayload(
  deviceHash: string,
  local: NoticeLocal,
  items: NoticeItem[],
  nowMs: number,
): NoticeReadReport | null {
  if (!deviceHash.trim()) return null;
  if (items.length === 0) return null;
  if (local.lastReportAt > 0 && nowMs - local.lastReportAt < NOTICE_REPORT_INTERVAL_MS) return null;
  const ordered = [...items].sort((a, b) => {
    const ua = local.read[a.id] ? 1 : 0;
    const ub = local.read[b.id] ? 1 : 0;
    if (ua !== ub) return ua - ub; // 未读在前
    if (a.startsAt !== b.startsAt) return b.startsAt - a.startsAt;
    return a.id < b.id ? -1 : a.id > b.id ? 1 : 0;
  });
  return {
    deviceHash: deviceHash.trim().toLowerCase(),
    items: ordered.slice(0, NOTICE_REPORT_MAX).map((i) => ({ id: i.id, read: Boolean(local.read[i.id]) })),
  };
}

// ── 展示辅助 ───────────────────────────────────────────────────────

/**
 * 正文整条就是一个 `http(s)` 链接时返回它，否则 `null`（决定要不要给「打开链接」按钮）。
 *
 * 刻意**不**把长文本里的 URL 自动变可点（理由见 `state/license.ts` 的 `payloadLink`）：
 * 公告内容来自运营而不是用户信任的人，替它把 URL 变成可点的东西是最常见的钓鱼形态。
 */
export function bodyLink(body: string | null | undefined): string | null {
  return payloadLink(body);
}

/**
 * 时间串（跟随界面语言；坏值 → 空串，绝不抛）。
 *
 * 只到「月/日 时:分」：消息中心里精确到秒没有意义，而长格式在 64px 栏宽的
 * 小列表里会换行。
 */
export function formatTime(ms: number, lang: string | undefined): string {
  if (!ms) return "";
  try {
    return new Date(ms).toLocaleString(lang || "en", {
      month: "numeric",
      day: "numeric",
      hour: "2-digit",
      minute: "2-digit",
    });
  } catch {
    return "";
  }
}

/** 角标文案（≥99 显示 `99+`；未读 0 → 空串，调用方据此不渲染）。 */
export function badgeText(unread: number): string {
  if (!Number.isFinite(unread) || unread <= 0) return "";
  return unread >= 99 ? "99+" : String(unread);
}
