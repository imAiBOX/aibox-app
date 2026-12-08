/**
 * 语言探测（`detect` / `matchLang`）与 `<html lang>` 写入。
 *
 * 波 0 的硬要求：**用户可见行为不变** —— 系统是繁体/日文/德文…的用户
 * 依然落到 en（zh-* 落到简体），菜单里只有 en / zh-CN。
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
    ["zh-TW", "zh-CN"], // 繁体：波 0 只有简体字典 → 先落简体
    ["zh-HK", "zh-CN"],
    ["zh-Hant-HK", "zh-CN"],
    ["zh-MO", "zh-CN"],
    ["zh", "zh-CN"],
    ["zh-CN", "zh-CN"],
    ["zh_CN", "zh-CN"], // 下划线形态（LANG / AppleLocale）
    ["zh-Hans-CN", "zh-CN"], // 前缀匹配
    ["en", "en"],
    ["en-GB", "en"],
    ["EN-us", "en"], // 大小写宽容
    ["ja-JP", null], // 未就绪 → 由 detect 兜底 en（不抢跑）
    ["de", null],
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
    stubStorage("fr");
    stubNavigator("en-US");
    expect(detect()).toBe("en");

    stubStorage("klingon");
    stubNavigator("zh-TW");
    expect(detect()).toBe("zh-CN");
  });

  it("navigator.languages 按顺序取第一个可匹配项", () => {
    stubStorage(null);
    stubNavigator("de-DE", ["de-DE", "zh-TW", "en"]);
    expect(detect()).toBe("zh-CN");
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
    expect(resolveStartupLang(undefined, "zh-TW", "en")).toBe("zh-CN"); // 繁体先落简体
  });

  it("系统语言未就绪（日/德…）→ 退回探测值", () => {
    expect(resolveStartupLang(null, "ja-JP", "en")).toBe("en");
    expect(resolveStartupLang(null, "de-DE", "zh-CN")).toBe("zh-CN");
  });

  it("系统语言读不到（空串）→ 退回探测值", () => {
    expect(resolveStartupLang(null, "", "en")).toBe("en");
    expect(resolveStartupLang(null, undefined, "zh-CN")).toBe("zh-CN");
  });

  it("settings.json 里的脏值不算显式选择（不把内部值当用户选择）", () => {
    expect(resolveStartupLang("klingon", "zh-CN", "en")).toBe("zh-CN");
  });
});
