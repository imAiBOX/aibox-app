import i18n from "i18next";
import { initReactI18next } from "react-i18next";
import en from "./locales/en.json";
import zhCN from "./locales/zh-CN.json";
import zhTW from "./locales/zh-TW.json";
import ja from "./locales/ja.json";
import ko from "./locales/ko.json";
import fr from "./locales/fr.json";
import de from "./locales/de.json";
import es from "./locales/es.json";
import pt from "./locales/pt.json";
import id from "./locales/id.json";
import hi from "./locales/hi.json";
import vi from "./locales/vi.json";
import tr from "./locales/tr.json";
import { ALL_LANGS, READY_LANGS } from "./lib/langs";

const STORAGE_KEY = "aibox.lang";

/**
 * 目标语种 13 个（`src/lib/langs.json`），**已全部上线**：
 * 波 1 = en / zh-CN / zh-TW / ja / ko；波 2 = fr / de / es / pt / id；波 3 = hi / vi / tr。
 * 波 3 的三语种涉及天城文（Devanagari）、越南语声调符号、土耳其语 i/İ 大小写，
 * 字体与断行另在真机验收（见 docs/internal 的多语言验收记录）。`SUPPORTED_LANGS` 这个名字保留下来是因为
 * 代码里 30+ 处在引用它 —— 语义 = 「已就绪（有完整字典）的语种」。
 */
export const SUPPORTED_LANGS: readonly string[] = READY_LANGS;

/**
 * 语言 id（= locales 文件名 = i18next 语言代码）。
 *
 * 故意用 `string` 而不是字面量联合：13 语种是**数据**（langs.json），类型不该
 * 跟着手写一份；合法性由 `READY_LANGS` 在运行期校验（`detect` / 设置 reconcile）。
 */
export type Lang = string;

/**
 * 系统语言 → 就绪语种（宽松匹配；匹配不上 → `null`，由调用方兜底 `en`）。
 *
 * 规则：
 * 1. 精确命中就绪语种（`en` / `zh-CN`，大小写与 `_`/`-` 宽容）；
 * 2. 繁体（`zh-TW` / `zh-Hant` / `zh-HK` / `zh-MO`）→ `zh-TW`（波 1 已有完整繁体字典；
 *    繁体字典缺键时由 `fallbackLng` 兜 `zh-CN` 再兜 `en`）；
 * 3. 语言主部前缀匹配（`en-GB` → `en`、`zh-Hans-CN` → `zh-CN`）；
 * 4. 其它（`xx-YY`）→ `null`。
 */
export function matchLang(tag: string | undefined | null): string | null {
  if (!tag) return null;
  const t = tag.trim().toLowerCase().replace(/_/g, "-");
  if (!t) return null;
  const exact = READY_LANGS.find((id) => id.toLowerCase() === t);
  if (exact) return exact;
  // 繁体：优先给繁体字典；万一繁体还没上线，退回简体（总比英文强）
  if (/^zh-(tw|hant|hk|mo)(-|$)/.test(t)) {
    if (READY_LANGS.includes("zh-TW")) return "zh-TW";
    return READY_LANGS.includes("zh-CN") ? "zh-CN" : null;
  }
  const base = t.split("-")[0];
  return READY_LANGS.find((id) => id.toLowerCase().split("-")[0] === base) ?? null;
}

/**
 * 首屏语言（同步，保证不闪）：localStorage 保存值（用户手动切换）> 系统语言 > `en`。
 *
 * **注意**：`settings.json` 的 `ui.lang` 是跨设备真源，但 Rust 读不到同步 ——
 * 由 `App.tsx` 启动后 reconcile 一次（见 `useEffect` 里的 `uiLangGet`）。
 */
export function detect(): string {
  try {
    const saved = localStorage.getItem(STORAGE_KEY);
    if (saved && READY_LANGS.includes(saved)) return saved;
  } catch {
    /* localStorage 不可用（隐私模式等）→ 继续看系统语言 */
  }
  try {
    const nav = typeof navigator !== "undefined" ? navigator : undefined;
    const tags = nav?.languages?.length ? nav.languages : nav?.language ? [nav.language] : [];
    for (const tag of tags) {
      const hit = matchLang(tag);
      if (hit) return hit;
    }
  } catch {
    /* navigator 不可用（非浏览器环境）→ 默认英文 */
  }
  return "en";
}

/**
 * 启动时的语言裁决（纯函数，可单测）：
 *
 * 1. 用户显式选过（`settings.json` 的 `ui.lang`）→ 用它（可备份的真源）；
 * 2. 否则用**系统首选 UI 语言**（Rust 侧 `GetUserDefaultUILanguage` / `AppleLanguages`）；
 * 3. 再否则用首屏探测值（`detect()`：localStorage / navigator）。
 *
 * 为什么不能只靠 `detect()`：WebView2 的 `navigator.languages` 是**浏览器进程**的语言，
 * 中文 Windows 上实测恒为 `en-US` → 中文用户被错给英文界面（2026-12-08 真机发现）。
 */
export function resolveStartupLang(
  saved: string | null | undefined,
  systemLocale: string | null | undefined,
  detected: string,
): string {
  if (saved && READY_LANGS.includes(saved)) return saved;
  const fromSystem = systemLocale ? matchLang(systemLocale) : null;
  if (fromSystem) return fromSystem;
  return READY_LANGS.includes(detected) ? detected : "en";
}

/**
 * 把当前语言写进 `<html lang>`（正确性不是为了好看：
 * 屏幕阅读器、`text-transform`、字体回退、CJK 断行都读它）。
 *
 * 模块加载即执行一次（**首启也要正确**，不能只在 `setLang` 时才写）。
 */
export function applyDocumentLang(lang?: string): void {
  if (typeof document === "undefined") return;
  const id = lang ?? i18n.resolvedLanguage ?? i18n.language ?? "en";
  const meta =
    ALL_LANGS.find((m) => m.id === id) ??
    ALL_LANGS.find((m) => m.id === id.split("-")[0]);
  document.documentElement.lang = meta?.bcp47 ?? "en";
}

i18n.use(initReactI18next).init({
  resources: {
    en: { translation: en },
    "zh-CN": { translation: zhCN },
    "zh-TW": { translation: zhTW },
    ja: { translation: ja },
    ko: { translation: ko },
    fr: { translation: fr },
    de: { translation: de },
    es: { translation: es },
    pt: { translation: pt },
    id: { translation: id },
    hi: { translation: hi },
    vi: { translation: vi },
    tr: { translation: tr },
  },
  lng: detect(),
  /**
   * 回落链：繁体缺键 → 简体（同一语言，用户仍然看得懂）→ 英文（最终兜底）。
   * 其它语种保持直接回落英文 —— 让 ja 缺键时显示中文是**错**的。
   */
  fallbackLng: { "zh-TW": ["zh-CN", "en"], default: ["en"] },
  interpolation: { escapeValue: false },
});

applyDocumentLang();

/**
 * 是否跑在真 Tauri 里（浏览器 `vite dev` / 单测没有命令通道）。
 *
 * 为什么需要：`ui_lang_set` 是 Tauri command，浏览器里调会抛 `Cannot read properties of
 * undefined (reading 'invoke')` —— 那是**开发态限制**，不是用户能遇到的错误，不该在控制台
 * 每次切换语言都报一次警。
 */
function inTauri(): boolean {
  return typeof globalThis !== "undefined" && "__TAURI_INTERNALS__" in globalThis;
}

/**
 * 切换语言：立即切 i18next（界面同步重渲染）→ 写 localStorage（首屏不闪）→
 * 异步写 `~/.aibox/settings.json` 的 `ui.lang`（进备份/诊断；失败静默，只 warn）。
 *
 * 为什么两处都写：localStorage 是**同步**的（首屏渲染前就要定下来），
 * settings.json 是**可备份**的（换机/还原后语言跟着走）。两者不同步时以设置文件为准。
 */
export function setLang(lang: Lang): void {
  void i18n.changeLanguage(lang);
  try {
    localStorage.setItem(STORAGE_KEY, lang);
  } catch {
    /* 忽略写入失败 */
  }
  applyDocumentLang(lang);
  // 浏览器 dev/preview 没有命令通道 → 只写 localStorage（不制造噪音）
  if (!inTauri()) return;
  // 动态 import：i18n.ts 是几乎所有模块的依赖，不能为了一个写设置把 net 层拉进初始化链
  void import("./net/client")
    .then((m) => m.api.uiLangSet(lang))
    .catch((e: unknown) => {
      console.warn("[aibox] ui_lang_set failed (language still applied):", e);
    });
}

export default i18n;
