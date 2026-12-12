/**
 * 消息中心的**网络层**（只有两个请求；判定全在服务端）。
 *
 * 为什么单独一层：`state/notice.ts` 是纯逻辑（可单测、不碰 fetch），
 * 这里只负责「怎么问」——超时、ETag、mock 短路。两条纪律：
 * - 失败**不抛**（返回 `{status:'error'}`）：消息中心是可选的，用户对公告没有责任；
 * - 一律 `credentials: 'omit'`、不带 cookie：只按「语言 + 设备 ID + 是否已激活」过滤，
 *   不引入任何账号体系（规格 §3：设备 ID 是本地哈希，服务端拿不到原始硬件信息）。
 */
import { isMock } from "../net/client";
import {
  NOTICE_ENDPOINT,
  NOTICE_READ_ENDPOINT,
  parseEnvelope,
  type NoticeEnvelope,
  type NoticeItem,
  type NoticeReadReport,
} from "../state/notice";

/** 请求超时：拉不到就当「没有新消息」，绝不阻塞界面。 */
const FETCH_TIMEOUT_MS = 8000;

export type NoticeFetchResult =
  | { status: "ok"; items: NoticeItem[]; etag: string | null; now: number }
  /** 304：列表没变 → 调用方**保留旧列表**（也保留 ETag） */
  | { status: "not-modified" }
  /** 网络/解析失败：调用方保留旧列表、只更新退避时间 */
  | { status: "error"; reason: string };

/** 可注入的 fetch（单测/预览用假实现）。 */
export type NoticeFetch = (input: string, init?: RequestInit) => Promise<Response>;

export interface NoticeQuery {
  /** 界面语言（`zh-CN` / `en`…；服务端两侧都做小写归一） */
  lang: string;
  /** 完整 deviceHash（64 hex）；空 → 只收广播（看不到任何定点消息） */
  deviceId: string;
  /** 是否已激活：服务端据此过滤 `audience`（不声明只收通用条目） */
  active: boolean;
}

/** 查询串（顺序固定：便于日志/缓存比对，也让单测能钉死）。 */
export function noticeUrl(q: NoticeQuery, base: string = NOTICE_ENDPOINT): string {
  const params = new URLSearchParams({
    lang: q.lang || "en",
    device: (q.deviceId || "").trim().toLowerCase(),
    active: q.active ? "1" : "0",
  });
  return `${base}?${params.toString()}`;
}

/**
 * 拉一次消息列表。
 *
 * 304 与「真的没有消息」必须分开：前者保留旧列表（用户正在看的东西不会突然消失），
 * 后者才把列表清空（后台确实撤下了）。
 */
export async function fetchNotice(
  q: NoticeQuery,
  etag: string,
  fetchImpl: NoticeFetch = fetch as NoticeFetch,
  base: string = NOTICE_ENDPOINT,
): Promise<NoticeFetchResult> {
  // mock / 浏览器预览不打扰真实接口（同 `lib/board.ts`：预览里出现的假公告会误导人）
  if (isMock()) return { status: "error", reason: "mock" };
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), FETCH_TIMEOUT_MS);
  try {
    const res = await fetchImpl(noticeUrl(q, base), {
      signal: ctrl.signal,
      credentials: "omit",
      headers: {
        accept: "application/json",
        ...(etag ? { "If-None-Match": etag } : {}),
      },
    });
    if (res.status === 304) return { status: "not-modified" };
    if (!res.ok) return { status: "error", reason: `http-${res.status}` };
    const envelope: NoticeEnvelope | null = parseEnvelope(await res.json().catch(() => null));
    if (!envelope) return { status: "error", reason: "bad-payload" };
    return {
      status: "ok",
      items: envelope.items,
      etag: res.headers?.get?.("etag") ?? null,
      now: envelope.now,
    };
  } catch (e) {
    return { status: "error", reason: e instanceof Error ? e.name : "fetch-failed" };
  } finally {
    clearTimeout(timer);
  }
}

/**
 * 上报「这台设备见过哪些消息」（每日一次聚合）。
 *
 * 返回是否真的存下了：**调用方不看这个结果**（失败也不重试，否则断网时每轮都重发），
 * 但测试需要它来证明「失败是静默的」。
 */
export async function postNoticeRead(
  report: NoticeReadReport,
  fetchImpl: NoticeFetch = fetch as NoticeFetch,
  base: string = NOTICE_READ_ENDPOINT,
): Promise<boolean> {
  if (isMock()) return false;
  if (report.items.length === 0) return false;
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), FETCH_TIMEOUT_MS);
  try {
    const res = await fetchImpl(base, {
      method: "POST",
      signal: ctrl.signal,
      credentials: "omit",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(report),
    });
    if (!res.ok) return false;
    const body = (await res.json().catch(() => null)) as { ok?: unknown } | null;
    return body?.ok === true;
  } catch {
    return false;
  } finally {
    clearTimeout(timer);
  }
}
