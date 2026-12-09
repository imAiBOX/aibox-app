/**
 * 13 语种清单的**唯一真理来源**（数据在 `langs.json`，node 侧脚本也读同一份）。
 *
 * 为什么把清单放进 .json：
 * - `scripts/check-i18n.mjs` / `scripts/check-tkeys.mjs` 是 node 脚本，读 ts 只能靠正则抠；
 *   同一份 json 两边 `readFileSync` 即可，杜绝「清单改了脚本没改」的漂移；
 * - 本文件只负责派生类型 + 给前端用的常量（运行时零解析成本）。
 *
 * 语种顺序 = 菜单显示顺序（`en` 第一，其余按国际化常用度排）；`nativeName`
 * **永远用本语种写自己**，不要翻译（"Deutsch" 不是 "German"）。
 */
import manifest from "./langs.json";

export interface LangMeta {
  /** i18next 语言代码（也是 locales 文件名） */
  id: string;
  /** 语言自称（菜单显示，永远用本语种写自己，不要翻译） */
  nativeName: string;
  /** BCP-47（写 documentElement.lang / hreflang 用） */
  bcp47: string;
}

/** 全部 13 个目标语种（顺序即菜单顺序）。 */
export const ALL_LANGS: readonly LangMeta[] = manifest.langs as readonly LangMeta[];

/**
 * **已就绪**的语种 = 有完整 `src/locales/<id>.json` 的语种（菜单只列这些）。
 *
 * 每上线一个语种就往 `langs.json` 的 `ready` 里加一条（当前波 1+2+3 共 13 个，已全量上线）。
 * 未就绪的语种**不显示占位**（不摆「敬请期待」），避免菜单里一堆点了没反应的项。
 */
export const READY_LANGS: readonly string[] = manifest.ready as readonly string[];

/** 按 id 取元数据（未知 id → undefined）。 */
export function langMeta(id: string | undefined | null): LangMeta | undefined {
  if (!id) return undefined;
  return ALL_LANGS.find((l) => l.id === id);
}

/** 已就绪语种的元数据（菜单渲染用；顺序与 ALL_LANGS 一致）。 */
export const READY_LANG_METAS: readonly LangMeta[] = ALL_LANGS.filter((l) =>
  READY_LANGS.includes(l.id),
);
