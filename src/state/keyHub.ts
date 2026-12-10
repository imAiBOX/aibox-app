/**
 * 「一个 key 通吃」：把 registry 声明的 **keyProviders** 聚合成「一个 key 能用多少个应用」。
 *
 * **这是本产品与「一堆应用各自要 key」的根本差异**：
 * 用户配一次 OpenRouter/Anthropic/OpenAI 的 key，就能装好一大批 AI 应用，
 * 不用为每个应用重新注册、重新充值、重新配一遍。
 *
 * 数据源：registry index.json 每个条目的 `keyProviders`（app.json 里 authType=api-key 的服务商）。
 * 纯函数，可单测。
 */

export interface KeyHubApp {
  id: string;
  name: string;
  /** 该应用支持且需要 key 的服务商 */
  keyProviders?: string[];
}

export interface KeyProviderCoverage {
  provider: string;
  /** 支持该 key 的应用 id（按目录顺序） */
  appIds: string[];
  /** 覆盖数量 */
  count: number;
}

/** 聚合：每个 key 服务商能通吃多少个应用（按覆盖数降序） */
export function keyProviderCoverage(apps: KeyHubApp[]): KeyProviderCoverage[] {
  const map = new Map<string, string[]>();
  for (const a of apps) {
    for (const p of a.keyProviders ?? []) {
      const list = map.get(p) ?? [];
      list.push(a.id);
      map.set(p, list);
    }
  }
  return [...map.entries()]
    .map(([provider, appIds]) => ({ provider, appIds, count: appIds.length }))
    .sort((a, b) => {
      // 产品拍板（2026-11-30）：TokensHubs 恒排第一（主推的聚合 key），无论覆盖数多少
      const ta = a.provider === "TokensHubs" ? 0 : 1;
      const tb = b.provider === "TokensHubs" ? 0 : 1;
      return (ta - tb) || (b.count - a.count) || a.provider.localeCompare(b.provider);
    });
}

/** 覆盖数达到这个值才值得当作「一个 key 通吃」来宣传（低于它就是普通分类） */
export const KEY_HUB_MIN_COVERAGE = 3;

/**
 * 两个应用是否共用同一个 key（都用 api-key 型服务商）。
 * 返回共用的 provider id（没有则 null）—— 用于推荐理由「和 X 共用一个 key」。
 */
export function sharedKeyProvider(
  candidate: KeyHubApp,
  installed: KeyHubApp[],
): string | null {
  const mine = new Set(candidate.keyProviders ?? []);
  if (mine.size === 0) return null;
  for (const inst of installed) {
    for (const p of inst.keyProviders ?? []) {
      if (mine.has(p)) return p;
    }
  }
  return null;
}

/**
 * 聚合型 key 服务商：它们的协议就是 OpenAI 兼容协议，
 * 所以「没在应用里明确列出来」≠ 不能用 —— 只要应用允许填自定义服务地址就能接入。
 *
 * 这不是营销口径，是协议事实：TokensHubs 官网原文「point your client at …/v1」，
 * OpenRouter 同理。写进代码是为了让界面能如实区分「直接填」和「要多填一行地址」。
 */
export const AGGREGATOR_PROVIDERS = ["TokensHubs", "openrouter"] as const;

/** 应用侧可能声明「可填自定义 OpenAI 兼容地址」的服务商标记 */
const OPENAI_COMPATIBLE_MARKS = ["openai", "openai-compatible", "custom"] as const;

export interface KeyCoverage {
  /** 应用明确声明支持该服务商 */
  direct: KeyHubApp[];
  /** 未声明、但支持自定义 OpenAI 兼容地址（换个地址就能用） */
  compatible: KeyHubApp[];
}

/**
 * 某个 key 的覆盖明细。
 *
 * 只对聚合型服务商算 `compatible`：官方直连 key（OpenAI/Anthropic/Google）换个地址也不能乱用，
 * 给它们编「兼容覆盖」就是假宣传。
 */
export function keyCoverage(apps: KeyHubApp[], provider: string): KeyCoverage {
  const direct = apps.filter((a) => (a.keyProviders ?? []).includes(provider));
  if (!(AGGREGATOR_PROVIDERS as readonly string[]).includes(provider)) {
    return { direct, compatible: [] };
  }
  const directIds = new Set(direct.map((a) => a.id));
  const compatible = apps.filter(
    (a) =>
      !directIds.has(a.id) &&
      (a.keyProviders ?? []).some((p) => (OPENAI_COMPATIBLE_MARKS as readonly string[]).includes(p)),
  );
  return { direct, compatible };
}
