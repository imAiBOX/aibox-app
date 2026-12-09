/**
 * 语言探测（`detect` / `matchLang`）与 `<html lang>` 写入。
 *
 * 现状：13 语种全部上线（波 1 zh-TW/ja/ko、波 2 fr/de/es/pt/id、波 3 hi/vi/tr）。
 * 繁体落 zh-TW（缺键兜 zh-CN→en），其余按系统语言自动就位；只有不认识的语言标签 → en。
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { applyDocumentLang, detect, matchLang, resolveStartupLang } from "./i18n";

/** 造一个最小 localStorage（detect 只调用 getItem） */
function stubStorage(value: string | null) {
  vi.stubGlobal("localStorage", {
    getItem: () => value,
    setItem: () => undefined,
    removeItem: () => undefined,
  });
}

/** 造一个最小 navigator（languages 优先于 language，与浏览器一致） */
function stubNavigator(language: string, languages?: string[]) {
  vi.stubGlobal("navigator", languages ? { language, languages } : { language });
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("matchLang（系统语言 → 就绪语种）", () => {
  const table: Array<[string | undefined | null, string | null]> = [
    ["zh-TW", "zh-TW"], // 波 1 起繁体有自己的字典（缺键由 fallbackLng 兜 zh-CN）
    ["zh-HK", "zh-TW"],
    ["zh-Hant-HK", "zh-TW"],
    ["zh-Hant", "zh-TW"],
    ["zh-MO", "zh-TW"],
    ["zh", "zh-CN"],
    ["zh-CN", "zh-CN"],
    ["zh_CN", "zh-CN"], // 下划线形态（LANG / AppleLocale）
    ["zh-Hans-CN", "zh-CN"], // 前缀匹配
    ["en", "en"],
    ["en-GB", "en"],
    ["EN-us", "en"], // 大小写宽容
    ["ja-JP", "ja"],
    ["ja_JP", "ja"],
    ["ko-KR", "ko"],
    ["fr-FR", "fr"],
    ["fr", "fr"],
    ["de-DE", "de"],
    ["de", "de"],
    ["es-ES", "es"],
    ["es-419", "es"], // 拉美西语：主部前缀命中
    ["pt-BR", "pt"],
    ["pt-PT", "pt"],
    ["id-ID", "id"],
    ["id", "id"],
    ["hi-IN", "hi"],
    ["vi-VN", "vi"],
    ["tr-TR", "tr"],
    ["tr", "tr"], // 土耳其语：主部精确命中
    ["klingon", null], // 不认识的语言标签 → en
    ["xx-YY", null],
    ["", null],
    [undefined, null],
    [null, null],
  ];
  for (const [input, expected] of table) {
    it(`${String(input)} → ${String(expected)}`, () => {
      expect(matchLang(input)).toBe(expected);
    });
  }
});

describe("detect（localStorage > navigator > en）", () => {
  it("localStorage 优先于系统语言", () => {
    stubStorage("zh-CN");
    stubNavigator("en-US");
    expect(detect()).toBe("zh-CN");
  });

  it("localStorage 里是未就绪语种（或脏值）→ 忽略，回落到系统语言", () => {
    stubStorage("klingon"); // 没见过的值 → 忽略
    stubNavigator("en-US");
    expect(detect()).toBe("en");

    stubStorage("klingon");
    stubNavigator("zh-TW");
    expect(detect()).toBe("zh-TW");
  });

  it("navigator.languages 按顺序取第一个可匹配项", () => {
    stubStorage(null);
    stubNavigator("xx-YY", ["xx-YY", "zh-TW", "en"]); // xx 不认识 → 落到 zh-TW
    expect(detect()).toBe("zh-TW");
  });

  it("只有 navigator.language", () => {
    stubStorage(null);
    stubNavigator("en-GB");
    expect(detect()).toBe("en");
  });

  it("匹配不上 → en", () => {
    stubStorage(null);
    stubNavigator("xx-YY");
    expect(detect()).toBe("en");
  });

  it("localStorage / navigator 都不可用（node 环境）→ en", () => {
    expect(detect()).toBe("en");
  });
});

describe("applyDocumentLang", () => {
  it("写 bcp47（不是内部 id）", () => {
    const el = { lang: "" };
    vi.stubGlobal("document", { documentElement: el });
    applyDocumentLang("zh-CN");
    expect(el.lang).toBe("zh-CN");
    applyDocumentLang("ja");
    expect(el.lang).toBe("ja");
  });

  it("未就绪/脏值 → en（不把内部值写进 <html lang>）", () => {
    const el = { lang: "" };
    vi.stubGlobal("document", { documentElement: el });
    applyDocumentLang("klingon");
    expect(el.lang).toBe("en");
  });

  it("没有 document（node / 测试环境）不抛异常", () => {
    expect(() => applyDocumentLang("zh-CN")).not.toThrow();
  });
});

describe("resolveStartupLang（显式选择 > 系统 UI 语言 > 探测值）", () => {
  it("settings.json 里选过 → 用它（即使系统语言不同）", () => {
    expect(resolveStartupLang("en", "zh-CN", "zh-CN")).toBe("en");
    expect(resolveStartupLang("zh-CN", "en-US", "en")).toBe("zh-CN");
  });

  it("没选过 → 系统 UI 语言（中文 Windows 上 WebView 报 en-US 也要给中文）", () => {
    expect(resolveStartupLang(null, "zh-CN", "en")).toBe("zh-CN");
    expect(resolveStartupLang("", "zh-Hans-CN", "en")).toBe("zh-CN");
    expect(resolveStartupLang(undefined, "zh-TW", "en")).toBe("zh-TW"); // 繁体走自己的字典
  });

  it("系统语言已就绪（日/韩/德/越）→ 直接用；不认识 → 退回探测值", () => {
    expect(resolveStartupLang(null, "ja-JP", "en")).toBe("ja");
    expect(resolveStartupLang(null, "ko-KR", "en")).toBe("ko");
    expect(resolveStartupLang(null, "de-DE", "pt")).toBe("de"); // 波 2 起德语就绪，系统语言优先
    expect(resolveStartupLang(null, "vi-VN", "zh-CN")).toBe("vi"); // 波 3 起越南语就绪
    expect(resolveStartupLang(null, "xx-YY", "zh-CN")).toBe("zh-CN");
  });

  it("系统语言读不到（空串）→ 退回探测值", () => {
    expect(resolveStartupLang(null, "", "en")).toBe("en");
    expect(resolveStartupLang(null, undefined, "zh-CN")).toBe("zh-CN");
  });

  it("settings.json 里的脏值不算显式选择（不把内部值当用户选择）", () => {
    expect(resolveStartupLang("klingon", "zh-CN", "en")).toBe("zh-CN");
  });
});
