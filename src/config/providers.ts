/**
 * CONFIG 路径数据驱动（tokenshub / openrouter / anthropic / openai / google / claude-oauth / ollama）。
 *
 * 顺序即推荐顺序（2026-12-10：TokensHubs 聚合 key 第一位，OpenRouter 第二位且不挂推荐徽章）。
 *
 * **这里不再声明「哪条路完整、哪条是 TODO」**：能不能自动写，唯一事实源是 registry 的
 * `configCapability`（站点/Rust 模板同一份，`scripts/check-config-capability.mjs` 三方校验）。
 * 本文件曾经有一个 `status: "full" | "todo"` 字段，把 google/ollama 标成占位——而 registry
 * 里其实有 12 个应用声明了 google、28 个声明了 ollama（真凭据格式 + 真模型清单）。
 * 那种「副本式结论」只会过期并误导后来者（2026-12-10 删除）。
 *
 * 视觉等权重；推荐徽章是右上角小标签（C1）。
 *
 * C3 key 格式：优先用 registry modelProviders.keyFormat（真数据，经 registry_app
 * 传入），回落本文件的本地 keyPattern（registry 拉不到时的兜底）。
 * C4 模型清单：registry recommendedModels 真数据，fallbackModels() 兜底。
 */
import type { ModelOption, ProviderMeta } from "./types";

export type { ModelOption, ProviderMeta };

export interface ProviderPath {
  id: string;
  nameKey: string;
  descKey: string;
  /** 推荐标签 = 联盟位，需明示返佣（C1①） */
  recommended?: boolean;
  /** key 输入占位与校验（C3）；OAuth/本地路径无 key */
  keyPlaceholder?: string;
  /** 本地 keyPattern 回落（registry keyFormat 缺席时用） */
  keyPattern?: RegExp;
  /** 一句话取舍说明 key（C4 列表头） */
  modelHintKey?: string;
  /**
   * 本地模型 id 回落（registry `recommendedModels` 拉不到时才用）。
   * 空数组是**结论而不是遗漏**：不猜模型名——一个并不存在的模型 id 比空列表更伤人。
   */
  modelIds: string[];
  /** 官网入口（C2；registry getKeyUrl 优先，此处为兜底） */
  siteUrl?: string;
  /** 无 key 路线（OAuth / 本地） */
  noKey?: boolean;
  /**
   * OpenAI / Anthropic 兼容中转的服务地址。
   *
   * 有值意味着「这个 key 不是发给某一家官方的」：用户还得把客户端指向这里，
   * 否则拿着聚合 key 打官方地址只会 401。所以在 C5 必须把它当配置的一部分给出。
   */
  baseUrl?: string;
  /**
   * 「引导式手动」：AiBOX 写不进这个 key（应用没有写入模板），但要给出**可直接粘的两行配置**，
   * 而不是一句「请手动配置」。
   *
   * 与 `noKey` 的区别：noKey 是「不需要填任何东西」；guidedManual 是「要填，但得你自己贴」。
   */
  guidedManual?: boolean;
}

export const PROVIDERS: ProviderPath[] = [
  {
    // 主推（2026-12-10 产品裁决）：聚合 key 放第一位 + 推荐徽章，OpenRouter 退到第二位且不再挂推荐。
    // 事实边界：registry 里没有任何应用声明 `tokenshub` 写入模板 → 走 guidedManual（给可粘的两行），
    // 绝不假装「一键写入」。key 格式官方未公开，所以**不设 keyPattern**，只做通用体检。
    id: "tokenshub",
    nameKey: "config.p.tokenshub.name",
    descKey: "config.p.tokenshub.desc",
    recommended: true,
    // 官网「去哪弄 key」写的是 `sk-TH-…`；这里只做占位提示，**不做硬校验**：
    // 官方若换格式，硬卡前缀会把真 key 判成错的（用户直接卡死在这一步）。
    keyPlaceholder: "sk-TH-…",
    modelIds: ["claude-sonnet-4.6", "claude-opus-4.8", "gemini-3.8-flash", "deepseek-v4-pro"],
    modelHintKey: "config.p.tokenshub.models",
    siteUrl: "https://tokenshubs.com/",
    // 官方文档（tokenshubs.com 首页 FAQ）：「point your client at https://tokenshubs.com/v1」。
    baseUrl: "https://tokenshubs.com/v1",
    guidedManual: true,
  },
  {
    id: "openrouter",
    nameKey: "config.p.openrouter.name",
    descKey: "config.p.openrouter.desc",
    keyPlaceholder: "sk-or-v1-…",
    keyPattern: /^sk-or-v1-[A-Za-z0-9_-]{8,}$/,
    modelIds: ["anthropic/claude-sonnet-4", "openai/gpt-5", "google/gemini-2.5-flash"],
    modelHintKey: "config.p.openrouter.models",
    siteUrl: "https://openrouter.ai/keys",
  },
  {
    id: "anthropic",
    nameKey: "config.p.anthropic.name",
    descKey: "config.p.anthropic.desc",
    keyPlaceholder: "sk-ant-…",
    keyPattern: /^sk-ant-[A-Za-z0-9_-]{8,}$/,
    modelIds: ["claude-sonnet-4-5", "claude-haiku-4-5"],
    modelHintKey: "config.p.anthropic.models",
    siteUrl: "https://console.anthropic.com/settings/keys",
  },
  {
    id: "openai",
    nameKey: "config.p.openai.name",
    descKey: "config.p.openai.desc",
    keyPlaceholder: "sk-…",
    keyPattern: /^sk-(proj-)?[A-Za-z0-9_-]{16,}$/,
    modelIds: ["gpt-5.1", "gpt-5-mini"],
    modelHintKey: "config.p.openai.models",
    siteUrl: "https://platform.openai.com/api-keys",
  },
  {
    id: "google",
    nameKey: "config.p.google.name",
    descKey: "config.p.google.desc",
    keyPlaceholder: "AIza…",
    keyPattern: /^AIza[0-9A-Za-z_-]{35}$/,
    modelIds: [],
    siteUrl: "https://aistudio.google.com/apikey",
  },
  {
    id: "claude-oauth",
    nameKey: "config.p.claudeOAuth.name",
    descKey: "config.p.claudeOAuth.desc",
    noKey: true,
    modelIds: [],
    siteUrl: "https://claude.ai/",
  },
  {
    id: "ollama",
    nameKey: "config.p.ollama.name",
    descKey: "config.p.ollama.desc",
    noKey: true,
    modelIds: [],
    siteUrl: "https://ollama.com/download",
  },
];

export function providerById(id: string | null): ProviderPath | null {
  if (!id) return null;
  return PROVIDERS.find((p) => p.id === id) ?? null;
}

export interface KeyCheck {
  ok: boolean;
  msgKey?: string;
  params?: Record<string, string>;
}

/**
 * C3 即时格式校验。
 * 规则顺序：空 → 粘了整个网页/含换行 → 太短 → keyFormat（registry 优先）。
 * 错误全部人话（「你粘的像是复制了整个网页」这类）。
 *
 * @param keyFormatSrc registry modelProviders.keyFormat（正则源串），缺席回落 p.keyPattern
 */
export function validateKey(
  p: ProviderPath,
  raw: string,
  keyFormatSrc?: string,
): KeyCheck {
  const v = raw.trim();
  if (!v) return { ok: false, msgKey: "config.key.empty" };
  // 粘了整个网页：含内部空白 / 超长 / 像 URL / 像 HTML
  if (v.length > 200 || /\s/.test(v) || /https?:\/\//i.test(v) || /<[a-z/!]/i.test(v)) {
    return { ok: false, msgKey: "config.key.pastedPage" };
  }
  if (v.length < 16) return { ok: false, msgKey: "config.key.tooShort" };
  const src = keyFormatSrc ?? p.keyPattern?.source;
  if (src) {
    let re: RegExp | null = null;
    try {
      re = new RegExp(src);
    } catch {
      re = p.keyPattern ?? null; // registry 给了坏正则 → 本地回落，不炸 UI
    }
    if (re && !re.test(v)) {
      const m = /^\^([A-Za-z0-9_-]+)/.exec(src);
      if (m && !v.startsWith(m[1])) {
        return { ok: false, msgKey: "config.key.wrongPrefix", params: { prefix: m[1] } };
      }
      return { ok: false, msgKey: "config.key.badFormat" };
    }
  }
  return { ok: true };
}

/** registry recommendedModels 缺席时的兜底（mock 兜底同源：名字=id） */
/**
 * 模型 id → 人话名（小白不该看到 `anthropic/claude-sonnet-4` 这种裸 id）。
 *
 * 规则：去掉 `provider/` 前缀 → kebab/点号/下划线转空格 → 首字母大写。
 * 例：`anthropic/claude-sonnet-4` → `Claude Sonnet 4`；`gpt-5.1` → `Gpt 5.1`。
 */
export function modelDisplayName(id: string): string {
  const tail = id.includes("/") ? id.slice(id.lastIndexOf("/") + 1) : id;
  const words = tail
    // 只把 - 和 _ 当分隔符；**保留 .**（版本号里的点：gpt-5.1 → GPT 5.1）
    .replace(/[-_]+/g, " ")
    .trim()
    .split(/\s+/)
    .filter(Boolean)
    .map((w) => /^(gpt|api|ai)$/i.test(w) ? w.toUpperCase() : w[0].toUpperCase() + w.slice(1));
  return words.length > 0 ? words.join(" ") : id;
}

export function fallbackModels(p: ProviderPath): ModelOption[] {
  return p.modelIds.map((id) => ({ id, name: modelDisplayName(id) }));
}

/** 从 manifest.modelProviders 取该 provider 的 registry 元数据（可空） */
export function metaFor(
  metas: Record<string, ProviderMeta> | undefined,
  providerId: string,
): ProviderMeta | undefined {
  return metas?.[providerId];
}

/**
 * C4 priceHint（registry 自由文本）→ i18n key。未知值 → null（界面原样显示，不翻译也不假装）。
 *
 * registry 是历史累积数据，同一含义有多种写法（2026-12-09 盘点：free 57 / 中等 45 / 低 39 /
 * medium 32 / low 28 / 免费 15 / 偏高 8 / higher 5 / 已含订阅 4 / 较高 3 / mid 1 / paid 1）。
 * 旧版只认 5 个中文词 → 英文 medium 直接漏到界面上（真机 P2）。
 * 这里按「归一化后查表」处理：大小写/空格/连字符都不敏感，中英同义都收。
 */
const PRICE_HINT_KEYS: Record<string, string> = {
  low: "s5.price.low",
  cheap: "s5.price.low",
  低: "s5.price.low",
  较低: "s5.price.low",
  便宜: "s5.price.low",
  mid: "s5.price.mid",
  medium: "s5.price.mid",
  moderate: "s5.price.mid",
  中: "s5.price.mid",
  中等: "s5.price.mid",
  适中: "s5.price.mid",
  high: "s5.price.high",
  higher: "s5.price.high",
  pricey: "s5.price.high",
  expensive: "s5.price.high",
  paid: "s5.price.high",
  高: "s5.price.high",
  较高: "s5.price.high",
  偏高: "s5.price.high",
  贵: "s5.price.high",
  free: "s5.price.free",
  gratis: "s5.price.free",
  免费: "s5.price.free",
  included: "s5.price.included",
  subscription: "s5.price.included",
  已含订阅: "s5.price.included",
  包含在订阅内: "s5.price.included",
};

export function priceHintKey(hint: string | undefined): string | null {
  if (!hint) return null;
  const norm = hint.trim().toLowerCase().replace(/[\s_-]+/g, "");
  if (!norm) return null;
  return PRICE_HINT_KEYS[norm] ?? null;
}

/** key 脱敏（硬规则：日志/诊断一律 sk-****1234 形式） */
export function maskKey(raw: string): string {
  const v = raw.trim();
  if (v.length <= 8) return "****";
  return `${v.slice(0, 3)}****${v.slice(-4)}`;
}
