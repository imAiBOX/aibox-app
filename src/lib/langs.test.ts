/**
 * 13 语种清单 + 复数键的完整性测试。
 *
 * 清单只认 `src/lib/langs.json`（node 脚本也读它）——这里主要防「手改清单改出重复 id」
 * 和「新语种只加了 `_other` 忘了英文的 `_one`」这类不报错的错。
 */
import { describe, expect, it } from "vitest";
import { ALL_LANGS, READY_LANGS, READY_LANG_METAS, langMeta } from "./langs";
// Rust 侧的语种常量（`?raw` 由 vite/vitest 提供，tsc 走 vite/client 的声明）
import uiprefsRs from "../../crates/aibox-core/src/uiprefs.rs?raw";
import en from "../locales/en.json";
import zhCN from "../locales/zh-CN.json";

/** 拍平（与 scripts/check-i18n.mjs 同算法） */
function flatten(obj: object, prefix = "", out = new Map<string, string>()): Map<string, string> {
  for (const [k, v] of Object.entries(obj)) {
    const key = prefix ? `${prefix}.${k}` : k;
    if (v && typeof v === "object" && !Array.isArray(v)) flatten(v as object, key, out);
    else out.set(key, String(v));
  }
  return out;
}

const PLURAL_RE = /_(zero|one|two|few|many|other)$/;

/** 拆出「复数族」（基键不存在、带合法后缀才算） */
function families(keys: Iterable<string>): Map<string, Set<string>> {
  const set = new Set(keys);
  const out = new Map<string, Set<string>>();
  for (const k of set) {
    const m = PLURAL_RE.exec(k);
    if (!m) continue;
    const base = k.slice(0, -m[0].length);
    if (set.has(base)) continue; // 普通键名恰好以 _other 结尾
    if (!out.has(base)) out.set(base, new Set());
    out.get(base)!.add(m[1]);
  }
  return out;
}

describe("语种清单（src/lib/langs.json）", () => {
  it("正好 13 条，且 en 第一", () => {
    expect(ALL_LANGS).toHaveLength(13);
    expect(ALL_LANGS[0].id).toBe("en");
  });

  it("id 与 bcp47 都唯一（重复 = 字典/菜单串味）", () => {
    expect(new Set(ALL_LANGS.map((l) => l.id)).size).toBe(ALL_LANGS.length);
    expect(new Set(ALL_LANGS.map((l) => l.bcp47)).size).toBe(ALL_LANGS.length);
  });

  it("每条都有自称（nativeName 用本语种写自己）与合法 id", () => {
    for (const l of ALL_LANGS) {
      expect(l.id).toMatch(/^[a-z]{2}(-[A-Z]{2})?$/);
      expect(l.bcp47.length).toBeGreaterThan(0);
      expect(l.nativeName.trim().length).toBeGreaterThan(0);
    }
  });

  it("READY_LANGS ⊆ ALL_LANGS，且波 1+2 共开了 10 个语种", () => {
    for (const id of READY_LANGS) expect(ALL_LANGS.some((l) => l.id === id)).toBe(true);
    // 顺序跟随 ALL_LANGS（菜单顺序），波 2 新增 pt / id / fr / de / es 五个
    expect([...READY_LANGS]).toEqual([
      "en",
      "zh-CN",
      "zh-TW",
      "ja",
      "ko",
      "pt",
      "id",
      "fr",
      "de",
      "es",
    ]);
    expect(READY_LANG_METAS.map((m) => m.id)).toEqual([...READY_LANGS]);
  });

  it("langMeta 按 id 取元数据；未知 id → undefined", () => {
    expect(langMeta("ja")?.nativeName).toBe("日本語");
    expect(langMeta("klingon")).toBeUndefined();
    expect(langMeta(undefined)).toBeUndefined();
  });
});

describe("复数键（i18next v25 / JSON v4）", () => {
  const enKeys = flatten(en);
  const zhKeys = flatten(zhCN);
  const enFams = families(enKeys.keys());
  const zhFams = families(zhKeys.keys());

  it("英文每个复数族都有 _one 与 _other（不许 app(s) 括号糊法）", () => {
    const bad: string[] = [];
    for (const [base, suffixes] of enFams) {
      if (!suffixes.has("one")) bad.push(`${base}_one`);
      if (!suffixes.has("other")) bad.push(`${base}_other`);
    }
    expect(bad).toEqual([]);
    expect(enFams.size).toBeGreaterThan(0);
  });

  it("还带 {{count}} 的键必须已经复数化（后缀键）", () => {
    const leftover = [...enKeys.entries()]
      .filter(([k, v]) => v.includes("{{count}}") && !PLURAL_RE.test(k))
      .map(([k]) => k);
    expect(leftover).toEqual([]);
    expect([...zhKeys.entries()].filter(([k, v]) => v.includes("{{count}}") && !PLURAL_RE.test(k))).toEqual([]);
  });

  it("中文只有 _other（i18next 的 zh 复数规则只有 other）", () => {
    const offenders: string[] = [];
    for (const [base, suffixes] of zhFams) {
      for (const s of suffixes) if (s !== "other") offenders.push(`${base}_${s}`);
      if (!suffixes.has("other")) offenders.push(`${base}_other(缺)`);
    }
    expect(offenders).toEqual([]);
  });

  it("两个语种的复数族一一对应（基键集合相等）", () => {
    expect([...zhFams.keys()].sort()).toEqual([...enFams.keys()].sort());
  });
});

describe("跨语言一致性（TS 清单 ↔ Rust 常量）", () => {
  it("crates/aibox-core/src/uiprefs.rs 的 UI_LANGS 与 langs.json 完全一致", () => {
    // 为什么测这个：`ui_lang_set` 用 Rust 常量校验值域，清单搬家/加语种时
    // 忘了同步 → 前端发过去就被拒（UI_LANG_BAD_VALUE），用户点了没反应。
    const block = /pub const UI_LANGS: \[&str; \d+\] = \[([\s\S]*?)\];/.exec(uiprefsRs);
    expect(block, "uiprefs.rs 里找不到 UI_LANGS 常量").toBeTruthy();
    const ids = [...block![1].matchAll(/"([^"]+)"/g)].map((m) => m[1]);
    expect(ids).toEqual(ALL_LANGS.map((l) => l.id));
  });
});
