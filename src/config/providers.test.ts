/**
 * C3 key 校验纯函数：各 provider 正反例 + 人话纠错分支。
 * key 全部为明显假值（sk-test-…），绝不使用任何真实 key。
 */
import { describe, expect, it } from "vitest";
import {
  PROVIDERS,
  fallbackModels,
  maskKey,
  metaFor,
  priceHintKey,
  providerById,
  validateKey,
  modelDisplayName,
} from "./providers";

const openrouter = providerById("openrouter")!;
const anthropic = providerById("anthropic")!;
const openai = providerById("openai")!;
const google = providerById("google")!;

// registry keyFormat（与 aibox-registry app.json 一致）
const FMT = {
  openrouter: "^sk-or-v1-[A-Za-z0-9]{64}$",
  anthropic: "^sk-ant-[A-Za-z0-9_-]{40,}$",
  openai: "^sk-(proj-)?[A-Za-z0-9_-]{20,}$",
  google: "^AIza[0-9A-Za-z_-]{35}$",
};

// 明显假 key（仅测试用）
const KEY = {
  openrouter: `sk-or-v1-${"a".repeat(64)}`,
  anthropic: `sk-ant-${"b".repeat(40)}`,
  openai: `sk-${"c".repeat(24)}`,
  openaiProj: `sk-proj-${"c".repeat(24)}`,
  google: `AIza${"d".repeat(35)}`,
};

describe("validateKey 各 provider 正例（registry keyFormat）", () => {
  it("openrouter：sk-or-v1- + 64 位", () => {
    expect(validateKey(openrouter, KEY.openrouter, FMT.openrouter)).toEqual({ ok: true });
  });
  it("anthropic：sk-ant- + ≥40 位", () => {
    expect(validateKey(anthropic, KEY.anthropic, FMT.anthropic)).toEqual({ ok: true });
  });
  it("openai：sk- 与 sk-proj- 均可", () => {
    expect(validateKey(openai, KEY.openai, FMT.openai)).toEqual({ ok: true });
    expect(validateKey(openai, KEY.openaiProj, FMT.openai)).toEqual({ ok: true });
  });
  it("google：AIza + 35 位", () => {
    expect(validateKey(google, KEY.google, FMT.google)).toEqual({ ok: true });
  });
});

describe("validateKey 反例与人话纠错", () => {
  it("空 → config.key.empty", () => {
    expect(validateKey(openrouter, "   ", FMT.openrouter).msgKey).toBe("config.key.empty");
  });
  it("粘了整个网页（URL）→ pastedPage", () => {
    expect(
      validateKey(openrouter, "https://openrouter.ai/keys sk-or-v1-xxx", FMT.openrouter).msgKey,
    ).toBe("config.key.pastedPage");
  });
  it("粘了整个网页（含换行/HTML）→ pastedPage", () => {
    expect(validateKey(openrouter, "<html>\n<body>key</body>", FMT.openrouter).msgKey).toBe(
      "config.key.pastedPage",
    );
    expect(validateKey(openrouter, `sk-or-v1-${"a".repeat(30)}\nextra`, FMT.openrouter).msgKey).toBe(
      "config.key.pastedPage",
    );
  });
  it("太短 → tooShort", () => {
    expect(validateKey(openrouter, "sk-or-v1-abc", FMT.openrouter).msgKey).toBe(
      "config.key.tooShort",
    );
  });
  it("前缀不对 → wrongPrefix（带 {{prefix}} 参数）", () => {
    const r = validateKey(openrouter, KEY.anthropic, FMT.openrouter);
    expect(r.msgKey).toBe("config.key.wrongPrefix");
    expect(r.params?.prefix).toBe("sk-or-v1-");
  });
  it("前缀对但格式不符 → badFormat", () => {
    // sk-or-v1- 前缀正确、长度 ≥16 但不足 64
    const r = validateKey(openrouter, `sk-or-v1-${"a".repeat(20)}`, FMT.openrouter);
    expect(r.msgKey).toBe("config.key.badFormat");
  });
  it("无 registry keyFormat → 本地 pattern 回落", () => {
    expect(validateKey(openrouter, KEY.openrouter)).toEqual({ ok: true });
    expect(validateKey(openrouter, "sk-ant-nope-nope-nope").ok).toBe(false);
  });
  it("registry 给了坏正则 → 不炸，回落本地 pattern", () => {
    expect(validateKey(openrouter, KEY.openrouter, "([")).toEqual({ ok: true });
  });
});

describe("辅助纯函数", () => {
  it("maskKey：sk-**** 形式（硬规则）", () => {
    expect(maskKey(KEY.openrouter)).toBe(`sk-****${KEY.openrouter.slice(-4)}`);
    expect(maskKey("short")).toBe("****");
  });
  it("priceHintKey：中英同义短语都命中，未知原样", () => {
    expect(priceHintKey("低")).toBe("s5.price.low");
    expect(priceHintKey("已含订阅")).toBe("s5.price.included");
    expect(priceHintKey("随机")).toBeNull();
    // 2026-12-09 真机 P2：registry 实际存在的英文值不许漏到界面
    for (const [raw, want] of [
      ["medium", "s5.price.mid"],
      ["MEDIUM", "s5.price.mid"],
      [" mid ", "s5.price.mid"],
      ["low", "s5.price.low"],
      ["higher", "s5.price.high"],
      ["paid", "s5.price.high"],
      ["free", "s5.price.free"],
      ["较高", "s5.price.high"],
      ["中等", "s5.price.mid"],
    ] as const) {
      expect(priceHintKey(raw), raw).toBe(want);
    }
    expect(priceHintKey(undefined)).toBeNull();
    expect(priceHintKey("   ")).toBeNull();
  });
  it("fallbackModels：registry 缺席时按 modelIds 兜底", () => {
    expect(fallbackModels(openrouter).length).toBe(3);
    expect(fallbackModels(google)).toEqual([]);
  });
  it("metaFor：只取指定 provider 的 registry 元数据", () => {
    const metas = { openrouter: { keyFormat: FMT.openrouter } };
    expect(metaFor(metas, "openrouter")?.keyFormat).toBe(FMT.openrouter);
    expect(metaFor(metas, "anthropic")).toBeUndefined();
    expect(metaFor(undefined, "openrouter")).toBeUndefined();
  });
  it("路径构成：顺序稳定、id 唯一、**只有 TokensHubs 首位推荐**", () => {
    // 2026-12-10 产品裁决：聚合 key 放第一位并挂推荐徽章，OpenRouter 退到第二位且不再推荐。
    // 顺序即界面顺序 → 用 toEqual 钉死，谁把 tokenshub 挪走这里先红。
    expect(PROVIDERS.map((p) => p.id)).toEqual([
      "tokenshub",
      "openrouter",
      "anthropic",
      "openai",
      "google",
      "claude-oauth",
      "ollama",
    ]);
    expect(new Set(PROVIDERS.map((p) => p.id)).size).toBe(PROVIDERS.length);
    expect(PROVIDERS[0].id).toBe("tokenshub");
    expect(PROVIDERS.filter((p) => p.recommended).map((p) => p.id)).toEqual(["tokenshub"]);
  });
  it("TokensHubs = 引导式手动（写不进配置但要给可粘的 base URL）", () => {
    const th = providerById("tokenshub")!;
    expect(th.guidedManual).toBe(true);
    // 官方文档给的接入地址（tokenshubs.com 首页 FAQ：point your client at https://tokenshubs.com/v1）
    expect(th.baseUrl).toBe("https://tokenshubs.com/v1");
    // 官方未公开 key 格式 → 不设本地 keyPattern（乱设会误伤真 key）
    expect(th.keyPattern).toBeUndefined();
    // 聚合中转不是「不需要 key」路线
    expect(th.noKey).toBeFalsy();
  });
  it("商家直连 key 不得声明 guidedManual/baseUrl（只给聚合中转用）", () => {
    for (const id of ["openai", "anthropic", "google"]) {
      const p = providerById(id)!;
      expect(p.guidedManual).toBeFalsy();
      expect(p.baseUrl).toBeUndefined();
    }
  });
  it("本文件不再自带「完整/TODO」结论（唯一事实源是 registry configCapability）", () => {
    for (const p of PROVIDERS) expect(p).not.toHaveProperty("status");
  });
  it("无 key 路线：只有 claude-oauth / ollama 声明 noKey", () => {
    expect(PROVIDERS.filter((p) => p.noKey).map((p) => p.id)).toEqual(["claude-oauth", "ollama"]);
  });
});

describe("modelDisplayName（裸模型 id → 人话名）", () => {
  it("去 provider 前缀 + kebab 转 Title Case", () => {
    expect(modelDisplayName("anthropic/claude-sonnet-4")).toBe("Claude Sonnet 4");
    expect(modelDisplayName("gpt-5.1")).toBe("GPT 5.1");
    expect(modelDisplayName("google/gemini-2.5-flash")).toBe("Gemini 2.5 Flash");
  });
  it("空/异常输入原样返回", () => {
    expect(modelDisplayName("")).toBe("");
    expect(modelDisplayName("...")).toBe("...");
  });
  it("fallbackModels 用人话名而不是裸 id", () => {
    const p = providerById("openrouter");
    expect(p).toBeTruthy();
    const models = fallbackModels(p!);
    expect(models[0].name).not.toBe(models[0].id);
    expect(models[0].name).toContain("Claude");
  });
});
