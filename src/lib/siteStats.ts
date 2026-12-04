/**
 * 官网统计（https://aibox.im/api/stats）：安装成功上报 + 全网计数拉取。
 *
 * 纪律：
 * - 零 PII：POST 只发 `{appId, event:"install"}`（appId+事件类型，无 IP/UA/设备号）；
 * - best-effort：5s 超时、失败静默（返回 false）、**不重试**——统计绝不影响安装流程；
 * - 网络策略与现有调用对齐（update_check/registry 拉取同样不做 Wi-Fi 门控，直连尽力而为）；
 * - mock 模式（VITE_AIBOX_MOCK=1）不上报/不拉取，避免污染真实计数。
 */
import { isMock } from "../net/client";

/** 受控端点（与 check_update 的 aibox.im 优先惯例一致，直连不经第三方）。 */
export const STATS_ENDPOINT = "https://aibox.im/api/stats";
const TIMEOUT_MS = 5000;

/** 可注入的 fetch 签名（单测注入假实现；生产用全局 fetch）。 */
export type FetchLike = (input: string, init?: RequestInit) => Promise<Response>;

export interface GlobalStats {
  /** appId → 浏览次数（服务端字段名 counts，此处归一为 views） */
  views: Record<string, number>;
  /** appId → 下载按钮点击次数 */
  downloads: Record<string, number>;
  /** appId → 安装完成上报次数 */
  installs: Record<string, number>;
}

function asCountMap(v: unknown): Record<string, number> {
  if (!v || typeof v !== "object") return {};
  const out: Record<string, number> = {};
  for (const [k, n] of Object.entries(v as Record<string, unknown>)) {
    if (typeof n === "number" && Number.isFinite(n) && n >= 0) out[k] = n;
  }
  return out;
}

/** 解析全量 GET 响应（{counts,downloads,installs}）；形状不符 → null（调用方显示「暂无统计」）。 */
export function parseGlobalStats(body: unknown): GlobalStats | null {
  if (!body || typeof body !== "object") return null;
  const o = body as { counts?: unknown; downloads?: unknown; installs?: unknown };
  if (typeof o.counts !== "object" || o.counts === null) return null;
  return {
    views: asCountMap(o.counts),
    downloads: asCountMap(o.downloads),
    installs: asCountMap(o.installs),
  };
}

async function withTimeout(
  run: (signal: AbortSignal) => Promise<Response>,
  timeoutMs: number,
): Promise<Response> {
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), timeoutMs);
  try {
    return await run(ctrl.signal);
  } finally {
    clearTimeout(timer);
  }
}

/**
 * 安装完成上报（record_install 同时机，App.tsx 调用）。
 * best-effort：成功 true；超时/网络错/mock → false，静默不抛、不重试。
 */
export async function reportInstall(
  appId: string,
  opts: { fetchImpl?: FetchLike; timeoutMs?: number } = {},
): Promise<boolean> {
  if (!appId || isMock()) return false;
  const { fetchImpl = fetch, timeoutMs = TIMEOUT_MS } = opts;
  try {
    const res = await withTimeout(
      (signal) =>
        fetchImpl(STATS_ENDPOINT, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ appId, event: "install" }),
          signal,
          keepalive: true,
        }),
      timeoutMs,
    );
    return res.ok;
  } catch {
    return false; // 静默：统计失败绝不影响安装流程
  }
}

/**
 * 拉取全网计数（管理页一次全量 GET，N 行也只有 1 请求）。
 * 失败/超时/mock → null（UI 显示「暂无统计」，不假装 0）。
 */
export async function fetchGlobalStats(
  opts: { fetchImpl?: FetchLike; timeoutMs?: number } = {},
): Promise<GlobalStats | null> {
  if (isMock()) return null;
  const { fetchImpl = fetch, timeoutMs = TIMEOUT_MS } = opts;
  try {
    const res = await withTimeout(
      (signal) => fetchImpl(STATS_ENDPOINT, { headers: { accept: "application/json" }, signal }),
      timeoutMs,
    );
    if (!res.ok) return null;
    return parseGlobalStats(await res.json());
  } catch {
    return null;
  }
}
