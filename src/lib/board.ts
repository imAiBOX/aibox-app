/**
 * 公告 / 广告位（站点 `/api/board`）。
 *
 * 分工：**判定全在服务端**（槽位开关 → 生效 → 日期范围 → 时段 → 语言 → 公告优先于广告
 * → priority → 权重轮换），客户端只做三件事：
 * 1. 拿 `items` 再过滤一遍（坏数据/未知 kind 一律丢弃，渲染前最后一道）；
 * 2. 渲染第一条（公告 = 受限 Markdown；广告 = 图 + 外链）；
 * 3. 本地缓存 `~/.aibox/board.json`，断网时显示上次的内容，过期就不显示。
 *
 * 纪律：
 * - 无投放 → `null`（**不占位、不留空盒**）；
 * - 任何失败都静默（这是可选内容位，绝不能影响安装主流程）；
 * - 不做个性化：不传设备标识、不带 cookie，只按界面语言过滤（服务端做）；
 * - 外链只允许 https（`javascript:` / `data:` / `file:` 一律丢弃）。
 */
import { api, isMock } from "../net/client";

/** 站点域名（与 registry / 统计同一套惯例：直连自家域名，不经第三方）。 */
const SITE_BASE = "https://aibox.im";
/** 内容位接口。 */
export const BOARD_ENDPOINT = `${SITE_BASE}/api/board`;
/** 请求超时：拉不到就当没有，绝不阻塞界面。 */
const FETCH_TIMEOUT_MS = 5000;

// ── 槽位 ────────────────────────────────────────────────────────────

/** 全部槽位（v1 只启用第一个，其余先占位、默认关；后台可随时开启）。 */
export const BOARD_SLOTS = [
  "idle-sidebar",
  "idle-footer",
  "idle-card",
  "done-footer",
  "settings-foot",
  "manage-top",
] as const;
export type BoardSlot = (typeof BOARD_SLOTS)[number];

/**
 * 客户端**当前会渲染**的槽位（每个槽位对应一个独立页面/浮层，保证「每屏最多 1 块」）。
 *
 * 2026-12-10 补上另外三个页面：安装完成页底部、设置页底部、管理页顶部——
 * 它们各自是独立界面，不与空闲页同屏，所以不违反「一屏一块」。
 */
export const RENDERED_SLOTS: readonly BoardSlot[] = [
  "idle-sidebar",
  "done-footer",
  "settings-foot",
  "manage-top",
];

/**
 * **退役槽位**：目录里仍保留（历史投放/后台可选），但客户端永远不画。
 *
 * `idle-footer` / `idle-card` 与 `idle-sidebar` 是**同一个空闲页**的三个位置——
 * 同时渲染就变成「一屏三块」，直接违背「每屏最多一块、不与主 CTA 抢视觉」的硬规则。
 * 与其偷偷丢掉其中一个，不如明确退役：运营看到「已退役」就不会往里投素材。
 */
export const RETIRED_SLOTS: readonly BoardSlot[] = ["idle-footer", "idle-card"];

/** 该槽位在这一版会不会被画出来（hook 据此决定要不要发请求）。 */
export function isRenderedSlot(slot: string): boolean {
  return (RENDERED_SLOTS as readonly string[]).includes(slot);
}

/** 默认槽位（空闲页右栏，体检按钮下方）。 */
export const DEFAULT_SLOT: BoardSlot = "idle-sidebar";

// ── 数据形状 ────────────────────────────────────────────────────────

export type BoardKind = "announcement" | "ad";

export interface BoardLink {
  url: string;
  label?: string;
}

export interface BoardItem {
  id: string;
  kind: BoardKind;
  slot: string;
  title: string;
  /** 公告正文（受限 Markdown 子集）；广告可空 */
  body: string;
  /** 绝对或站内路径；`null` = 无图 */
  imageUrl: string | null;
  link: BoardLink | null;
  priority: number;
  weight: number;
}

/** 服务端一次出片的结果。 */
export interface BoardPayload {
  items: BoardItem[];
  resolvedAt?: number;
  ttl?: number;
}

// ── 语言 ────────────────────────────────────────────────────────────

/**
 * 界面语言 → 接口语言（服务端按同一套归一化匹配）。
 * `zh-CN`/`zh-Hans*` → `zh`；`zh-TW`/`zh-HK`/`zh-Hant*` → `zh-tw`；其余取主标签。
 */
export function normalizeLang(lang: string | undefined | null): string {
  const raw = (lang ?? "").trim().toLowerCase();
  if (!raw) return "en";
  if (raw === "zh" || raw.startsWith("zh-hans") || raw === "zh-cn" || raw === "zh-sg") return "zh";
  if (raw === "zh-tw" || raw.startsWith("zh-hant") || raw === "zh-hk" || raw === "zh-mo") {
    return "zh-tw";
  }
  return raw.split(/[-_]/)[0] || "en";
}

// ── 外链 ────────────────────────────────────────────────────────────

/**
 * 只接受 `https://` 绝对地址（站内相对路径交给站点，不在这里处理）。
 * 返回 `null` = 这条链接不可点（整条广告仍然可以只显示图片）。
 */
export function sanitizeLink(url: string | undefined | null): string | null {
  const raw = (url ?? "").trim();
  if (!raw) return null;
  // 手写解析比 `new URL` 更保守：先卡协议字面量，挡掉 `javascript:` / `data:` / 空白绕过
  if (!/^https:\/\//i.test(raw)) return null;
  try {
    const u = new URL(raw);
    if (u.protocol !== "https:") return null;
    if (!u.hostname || !u.hostname.includes(".")) return null;
    return u.toString();
  } catch {
    return null;
  }
}

// ── 响应解析（坏数据一律丢弃）────────────────────────────────────────

function asItem(raw: unknown, slot: string): BoardItem | null {
  if (!raw || typeof raw !== "object") return null;
  const o = raw as Record<string, unknown>;
  const id = typeof o.id === "string" ? o.id : "";
  if (!id || id.length > 64) return null;
  const kind = o.kind === "announcement" || o.kind === "ad" ? o.kind : null;
  if (!kind) return null;
  const title = typeof o.title === "string" ? o.title.slice(0, 200) : "";
  // 公告必须有标题（没有标题的公告渲染出来是个空盒子）；广告必须能画出东西（图或标题）
  if (!title) return null;
  const body = typeof o.body === "string" ? o.body.slice(0, 4000) : "";
  const imageUrl = (() => {
    const v = typeof o.imageUrl === "string" ? o.imageUrl.trim() : "";
    if (!v) return null;
    if (v.startsWith("/api/board-img/")) return `${SITE_BASE}${v}`;
    return sanitizeLink(v);
  })();
  if (kind === "ad" && !imageUrl && !body) return null;
  const linkRaw = o.link as { url?: unknown; label?: unknown } | null | undefined;
  const url = sanitizeLink(typeof linkRaw?.url === "string" ? linkRaw.url : null);
  const link = url
    ? { url, ...(typeof linkRaw?.label === "string" ? { label: linkRaw.label.slice(0, 40) } : {}) }
    : null;
  return {
    id,
    kind,
    slot: typeof o.slot === "string" ? o.slot : slot,
    title,
    body,
    imageUrl,
    link,
    priority: typeof o.priority === "number" && Number.isFinite(o.priority) ? o.priority : 0,
    weight: typeof o.weight === "number" && Number.isFinite(o.weight) ? o.weight : 1,
  };
}

/** 解析接口响应；形状不认识 → `[]`（= 什么都不显示）。 */
export function parseBoardPayload(body: unknown, slot: string = DEFAULT_SLOT): BoardItem[] {
  if (!body || typeof body !== "object") return [];
  const items = (body as { items?: unknown }).items;
  if (!Array.isArray(items)) return [];
  const out: BoardItem[] = [];
  for (const raw of items) {
    if (out.length >= 3) break; // 客户端只用第一条，多拿无意义
    const it = asItem(raw, slot);
    if (it) out.push(it);
  }
  return out;
}

/** 取当前要展示的那条（服务端已排好序；客户端只认第一条）。 */
export function pickBoardItem(items: BoardItem[] | null | undefined): BoardItem | null {
  if (!items || items.length === 0) return null;
  return items[0] ?? null;
}

// ── 受限 Markdown（公告正文）─────────────────────────────────────────

export interface LedeInline {
  kind: "text" | "bold" | "link";
  text: string;
  href?: string;
}

export interface LedeBlock {
  kind: "p" | "li";
  inlines: LedeInline[];
}

/**
 * 只认四种写法：`**粗体**`、`[文字](https://…)`、换行分段、`- ` 列表。
 * 其它标记（HTML、图片、标题、代码块）**按纯文本原样显示**——后台是小白的，
 * 不引入编辑器就不该存在注入面。
 */
export function parseLede(text: string, maxBlocks = 12): LedeBlock[] {
  const src = (text ?? "").slice(0, 4000);
  if (!src.trim()) return [];
  const blocks: LedeBlock[] = [];
  for (const rawLine of src.split(/\r?\n/)) {
    if (blocks.length >= maxBlocks) break;
    const line = rawLine.trim();
    if (!line) continue;
    const isItem = /^[-*]\s+/.test(line);
    const body = isItem ? line.replace(/^[-*]\s+/, "") : line;
    blocks.push({ kind: isItem ? "li" : "p", inlines: parseInlines(body) });
  }
  return blocks;
}

const INLINE_RE = /\*\*([^*]{1,200})\*\*|\[([^\]]{1,120})\]\(([^)\s]{1,500})\)/g;

function parseInlines(text: string): LedeInline[] {
  const out: LedeInline[] = [];
  let last = 0;
  for (const m of text.matchAll(INLINE_RE)) {
    const idx = m.index ?? 0;
    if (idx > last) out.push({ kind: "text", text: text.slice(last, idx) });
    if (m[1] !== undefined) {
      out.push({ kind: "bold", text: m[1] });
    } else {
      const href = sanitizeLink(m[3]);
      // 链接协议不合法 → 退化成纯文字（不丢内容、不可点）
      if (href) out.push({ kind: "link", text: m[2], href });
      else out.push({ kind: "text", text: m[2] });
    }
    last = idx + m[0].length;
  }
  if (last < text.length) out.push({ kind: "text", text: text.slice(last) });
  return out;
}

// ── 本地缓存 ────────────────────────────────────────────────────────

/** 离线可用的窗口：拿到之后 24h 内断网也照常显示（超过就当过期，宁可不显示）。 */
export const CACHE_TTL_MS = 24 * 60 * 60 * 1000;

export interface BoardCache {
  v: 1;
  slot: string;
  lang: string;
  fetchedAt: number;
  expiresAt: number;
  items: BoardItem[];
}

export function makeCache(
  slot: string,
  lang: string,
  items: BoardItem[],
  now: number,
): BoardCache {
  return { v: 1, slot, lang, fetchedAt: now, expiresAt: now + CACHE_TTL_MS, items };
}

/** 缓存还能用吗？（槽位/语言必须一致，否则等于拿别人的内容） */
export function cacheUsable(
  c: BoardCache | null | undefined,
  slot: string,
  lang: string,
  now: number,
): boolean {
  if (!c || c.v !== 1) return false;
  if (c.slot !== slot || c.lang !== lang) return false;
  if (!Number.isFinite(c.expiresAt) || c.expiresAt <= now) return false;
  return Array.isArray(c.items);
}

/** 解析磁盘缓存文本（坏 → `null`）。 */
export function parseCache(text: string | null | undefined): BoardCache | null {
  if (!text) return null;
  try {
    const v = JSON.parse(text) as Partial<BoardCache>;
    if (v?.v !== 1 || !Array.isArray(v.items)) return null;
    return {
      v: 1,
      slot: String(v.slot ?? ""),
      lang: String(v.lang ?? ""),
      fetchedAt: Number(v.fetchedAt ?? 0),
      expiresAt: Number(v.expiresAt ?? 0),
      items: v.items as BoardItem[],
    };
  } catch {
    return null;
  }
}

// ── 拉取 ────────────────────────────────────────────────────────────

export function boardUrl(slot: string, lang: string, base: string = BOARD_ENDPOINT): string {
  return `${base}?slot=${encodeURIComponent(slot)}&lang=${encodeURIComponent(lang)}`;
}

/** 可注入的 fetch（单测用假实现）。 */
export type BoardFetch = (input: string, init?: RequestInit) => Promise<Response>;

/**
 * 拉一次内容位。失败 → `null`（**不抛**：调用方不需要为一块可选内容写错误分支）。
 */
export async function fetchBoard(
  slot: string,
  lang: string,
  fetchImpl: BoardFetch = fetch,
  base: string = BOARD_ENDPOINT,
): Promise<BoardItem[] | null> {
  if (isMock()) return null; // mock / 浏览器预览不打扰真实接口
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), FETCH_TIMEOUT_MS);
  try {
    const res = await fetchImpl(boardUrl(slot, lang, base), {
      signal: ctrl.signal,
      // 不带 cookie（跨域也不发），纯匿名 GET
      credentials: "omit",
      headers: { accept: "application/json" },
    });
    if (!res.ok) return null;
    return parseBoardPayload(await res.json(), slot);
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
  }
}

/** 读/写磁盘缓存走 Rust（`~/.aibox/board.json`，64 KiB 上限 + 形状校验）。 */
export async function readCache(): Promise<BoardCache | null> {
  try {
    return parseCache(await api.boardCacheGet());
  } catch {
    return null;
  }
}

export async function writeCache(c: BoardCache): Promise<void> {
  try {
    await api.boardCacheSet(JSON.stringify(c));
  } catch {
    /* 缓存写不进去不影响本次显示 */
  }
}

// ── 匿名计数上报（看到 / 点了）──────────────────────────────────────

/**
 * 上报事件：`impression` = 这条内容真的画出来给用户看了；`click` = 用户点了。
 *
 * 隐私边界（写在这里，防止后人「顺手」加字段）：只发 `{itemId, event}` 两个值。
 * 不带设备标识、不带安装 id、不带 cookie、不带 UA、不带时间戳——服务端也只存两个整数。
 * 也**不发任何特色化信息**：不看你是谁，只看这条素材一共被看到/点了几次。
 */
export type BoardMetricEvent = "impression" | "click";

/** 上报超时：统计不该占着连接不放。 */
const REPORT_TIMEOUT_MS = 3_000;

/**
 * 同一进程内每条内容只报一次「看到」。
 *
 * 为什么需要：内容位会在窗口重新可见、刷新时钟到期时重画；用户看着同一张图十分钟，
 * 不该被算成十次曝光。进程重启后重新计一次是合理的（新的一次使用会话）。
 */
const impressionSeen = new Set<string>();

/** 该不该为这条内容报一次曝光？（同一进程同一条内容只报一次） */
export function shouldReportImpression(itemId: string): boolean {
  if (!itemId || impressionSeen.has(itemId)) return false;
  impressionSeen.add(itemId);
  return true;
}

/** 单测用：清空曝光去重表。 */
export function resetImpressionSeen(): void {
  impressionSeen.clear();
}

/**
 * 发一次匿名计数。返回是否**确认送达**（`true` 只代表 `2xx`）。
 *
 * 失败一律静默：内容位是可选功能，统计更可选——网络不通、接口改了、被防火墙拦了，
 * 用户那边什么都不该发生（不弹错、不重试风暴、不影响内容显示）。
 */
export async function reportBoardEvent(
  itemId: string,
  event: BoardMetricEvent,
  fetchImpl: BoardFetch = fetch,
  base: string = BOARD_ENDPOINT,
): Promise<boolean> {
  if (!itemId) return false;
  if (isMock()) return false; // mock / 浏览器预览不打扰真实接口
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), REPORT_TIMEOUT_MS);
  try {
    const res = await fetchImpl(base, {
      method: "POST",
      signal: ctrl.signal,
      credentials: "omit",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ itemId, event }),
    });
    return res.ok;
  } catch {
    return false;
  } finally {
    clearTimeout(timer);
  }
}
