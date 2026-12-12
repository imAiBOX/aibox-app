import { describe, expect, it } from "vitest";
import {
  GET_CODE_URL,
  LICENSE_ALPHABET,
  LICENSE_CODE_LEN,
  LICENSE_ERROR_KEYS,
  LICENSE_REQUIRED,
  activatedText,
  bannerVisible,
  codeExpiresAtMs,
  codeExpiresText,
  codeIssue,
  codeTailText,
  deviceIdText,
  gateBannerVisible,
  payloadLink,
  isLicenseRequired,
  licenseErrorKey,
  sanitizeCodeInput,
  showExpiresSoonHint,
  showWeakFingerprintHint,
  VERIFY_INTERVAL_MS,
  EXPIRES_SOON_MS,
  type LicenseView,
} from "./license";
import { messageKeyForCode } from "./orchestrate";
import { isRetryable } from "./selectors";

const INACTIVE: LicenseView = {
  active: false,
  deviceHashPrefix: "9f3b2c1a",
  deviceId: "9f3b2c1a4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f8",
  weakFingerprint: false,
  // 默认**关闸**（下载即用）：细条不出现——要验闸门时显式打开
  gateRequired: false,
};

const ACTIVE: LicenseView = {
  active: true,
  codeTail: "EFGH",
  deviceHashPrefix: "9f3b2c1a",
  deviceId: "9f3b2c1a4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f8",
  activatedAt: 1_800_000_000_000,
  weakFingerprint: false,
  lastVerifiedAtMs: 1_800_000_000_000,
  gateRequired: false,
};

describe("激活码：输入归一化与格式判定", () => {
  it("只做大写与去分隔符，不删非法字符（用户得看见自己打的 O）", () => {
    expect(sanitizeCodeInput(" abcd-efgh ")).toBe("ABCDEFGH");
    // O 必须原样留着，否则用户永远不知道自己错在哪
    expect(sanitizeCodeInput("o2345678")).toBe("O2345678");
    expect(sanitizeCodeInput("ab_cd efgh")).toBe("ABCDEFGH");
  });

  it("合法码 → 没有问题", () => {
    expect(codeIssue("ABCDEFGH")).toBeNull();
    expect(codeIssue("2345-6789")).toBeNull();
    expect(codeIssue("zyxwvtsr")).toBeNull();
  });

  it("空 / 非法字符 / 长度不对 → 各自明确的问题（不猜、不静默修正）", () => {
    expect(codeIssue("")).toBe("empty");
    expect(codeIssue("   ")).toBe("empty");
    for (const bad of ["O2345678", "I2345678", "02345678", "12345678", "ABC!EFGH"]) {
      expect(codeIssue(bad)).toBe("chars");
    }
    expect(codeIssue("ABCDEFG")).toBe("length");
    expect(codeIssue("ABCDEFGHJ")).toBe("length");
  });

  it("字母表 = 32 符号，且不含 O/I/0/1（与服务端同一张表）", () => {
    expect(LICENSE_ALPHABET).toHaveLength(32);
    for (const c of ["O", "I", "0", "1"]) expect(LICENSE_ALPHABET).not.toContain(c);
    expect(LICENSE_CODE_LEN).toBe(8);
    expect(GET_CODE_URL).toBe("https://aibox.im/feedback");
  });
});

describe("错误码 → 人话（绝不显示原始码）", () => {
  it("LICENSE_REQUIRED 翻成「需要先啟用」", () => {
    expect(LICENSE_REQUIRED).toBe("LICENSE_REQUIRED");
    expect(licenseErrorKey(LICENSE_REQUIRED)).toBe("license.errRequired");
    expect(LICENSE_ERROR_KEYS[LICENSE_REQUIRED]).toBe("license.errRequired");
    // 安装链（ErrorOverlay）走的是另一张表，必须指到同一句话
    expect(messageKeyForCode(LICENSE_REQUIRED)).toBe("license.errRequired");
  });

  it("服务端 reason 全部有对应人话", () => {
    const expectKeys: Record<string, string> = {
      LICENSE_INVALID_CODE: "license.errInvalidCode",
      LICENSE_CODE_USED: "license.errCodeUsed",
      LICENSE_REVOKED: "license.errRevoked",
      LICENSE_DEVICE_ALREADY_ACTIVE: "license.errDeviceActive",
      LICENSE_RATE_LIMITED: "license.errRateLimited",
      LICENSE_NOT_BOUND: "license.errNotBound",
      LICENSE_BAD_CODE: "license.errBadCode",
      LICENSE_UNAVAILABLE: "license.errUnavailable",
    };
    for (const [code, key] of Object.entries(expectKeys)) {
      expect(licenseErrorKey(code)).toBe(key);
    }
  });

  it("认不出的码 → 通用失败（不是把码本身当说明）", () => {
    expect(licenseErrorKey("SOMETHING_ELSE")).toBe("license.errFailed");
    expect(licenseErrorKey(undefined)).toBe("license.errFailed");
    expect(licenseErrorKey(null)).toBe("license.errFailed");
    // 令牌验不过（伪造 / 拷来的 / 过期）也要有人话
    expect(licenseErrorKey("LICENSE_BAD_TOKEN")).toBe("license.errToken");
    // 所有映射值都必须是 license.* 前缀（check-i18n 才有得查）
    for (const key of Object.values(LICENSE_ERROR_KEYS)) {
      expect(key.startsWith("license.")).toBe(true);
    }
  });

  it("未啟用不是「可重试」错误（重跑一遍还是同一个拒绝）", () => {
    expect(isRetryable(LICENSE_REQUIRED)).toBe(false);
    // 别的错误不受影响
    expect(isRetryable("NET_ALL_CHANNELS_DEAD")).toBe(true);
  });

  it("isLicenseRequired 只认结构化 code", () => {
    expect(isLicenseRequired({ code: LICENSE_REQUIRED })).toBe(true);
    expect(isLicenseRequired({ code: "LICENSE_INVALID_CODE" })).toBe(false);
    expect(isLicenseRequired(new Error(LICENSE_REQUIRED))).toBe(false);
    expect(isLicenseRequired(null)).toBe(false);
    expect(isLicenseRequired("LICENSE_REQUIRED")).toBe(false);
  });
});

describe("未啟用细条的渲染判定", () => {
  it("状态还没读出来 → 不闪（null 不等于未啟用）", () => {
    expect(bannerVisible(null)).toBe(false);
    expect(bannerVisible(undefined)).toBe(false);
  });

  it("已啟用 → 不出现；未啟用 → 出现", () => {
    expect(bannerVisible(ACTIVE)).toBe(false);
    expect(bannerVisible(INACTIVE)).toBe(true);
  });

  it("尾码只取 Rust 回的末 4 位；没有就空串（调用方负责不显示括号）", () => {
    expect(codeTailText(ACTIVE)).toBe("EFGH");
    expect(codeTailText(INACTIVE)).toBe("");
    expect(codeTailText(null)).toBe("");
  });

  it("弱指紋提示只在已啟用时出现（未啟用的人本来就要啟用）", () => {
    expect(showWeakFingerprintHint(ACTIVE)).toBe(false);
    expect(showWeakFingerprintHint({ ...ACTIVE, weakFingerprint: true })).toBe(true);
    expect(showWeakFingerprintHint({ ...INACTIVE, weakFingerprint: true })).toBe(false);
    expect(showWeakFingerprintHint(null)).toBe(false);
  });

  it("6 小时静默校验 / 5 天到期提醒（与 Rust 同一组常量）", () => {
    expect(VERIFY_INTERVAL_MS).toBe(6 * 60 * 60 * 1000);
    expect(EXPIRES_SOON_MS).toBe(5 * 24 * 60 * 60 * 1000);
  });

  it("「請聯網以延長授權」只在已啟用且快到期时出现", () => {
    expect(showExpiresSoonHint(ACTIVE)).toBe(false);
    expect(showExpiresSoonHint({ ...ACTIVE, expiresSoon: true })).toBe(true);
    // 未啟用的人不需要「续期」提示（他先要啟用）
    expect(showExpiresSoonHint({ ...INACTIVE, expiresSoon: true })).toBe(false);
    expect(showExpiresSoonHint(null)).toBe(false);
  });

  it("激活时间：坏值/缺失 → 空串，不抛异常", () => {
    expect(activatedText(undefined, "en")).toBe("");
    expect(activatedText(0, "en")).toBe("");
    expect(activatedText(1_800_000_000_000, "en")).not.toBe("");
  });

  it("payloadLink：只在整条是一个 http(s) 链接时才给按钮", () => {
    expect(payloadLink("https://aibox.im/gift/0001")).toBe("https://aibox.im/gift/0001");
    expect(payloadLink("  http://example.com/x?y=1  ")).toBe("http://example.com/x?y=1");
    // 抽奖号、带空白的句子、非 http 协议、坏 URL → 都不点亮（防钓鱼链接藏在长文本里）
    expect(payloadLink("抽奖号 0001")).toBeNull();
    expect(payloadLink("兑奖见 https://aibox.im")).toBeNull();
    expect(payloadLink("javascript:alert(1)")).toBeNull();
    expect(payloadLink("https://")).toBeNull();
    expect(payloadLink("")).toBeNull();
    expect(payloadLink(undefined)).toBeNull();
  });
});

describe("设备 ID（我的 ID）", () => {
  it("完整 ID 原样给出（求助时客服要靠它定位到具体机器）", () => {
    expect(deviceIdText(ACTIVE)).toBe(ACTIVE.deviceId);
    expect(deviceIdText(INACTIVE)).toHaveLength(64);
  });

  it("老版本 / 脏数据 → 回落前 8 位（至少能念出来，不是一行空白）", () => {
    expect(deviceIdText({ ...INACTIVE, deviceId: "" })).toBe("9f3b2c1a");
    expect(deviceIdText({ ...INACTIVE, deviceId: "   " })).toBe("9f3b2c1a");
    expect(deviceIdText(null)).toBe("");
    expect(deviceIdText(undefined)).toBe("");
  });
});

describe("码有效期（默认不限期）", () => {
  it("0 / 缺失 / 脏值 → 0（界面显示「不限期」）", () => {
    expect(codeExpiresAtMs(ACTIVE)).toBe(0);
    expect(codeExpiresAtMs({ ...ACTIVE, codeExpiresAt: 0 })).toBe(0);
    expect(codeExpiresAtMs({ ...ACTIVE, codeExpiresAt: -1 })).toBe(0);
    expect(codeExpiresAtMs({ ...ACTIVE, codeExpiresAt: Number.NaN })).toBe(0);
    expect(codeExpiresAtMs(null)).toBe(0);
  });

  it("真的设了有效期 → 给出时间戳，并能格式化成日期", () => {
    const view = { ...ACTIVE, codeExpiresAt: 1_800_000_000_000 };
    expect(codeExpiresAtMs(view)).toBe(1_800_000_000_000);
    expect(codeExpiresText(1_800_000_000_000, "en")).not.toBe("");
    expect(codeExpiresText(0, "en")).toBe("");
  });
});

describe("激活总闸（gateRequired）", () => {
  it("总闸关（默认）→ 未啟用也不吓人：细条不显示", () => {
    expect(gateBannerVisible(INACTIVE)).toBe(false);
  });

  it("总闸开 + 未啟用 → 显示；总闸开 + 已啟用 → 不显示", () => {
    expect(gateBannerVisible({ ...INACTIVE, gateRequired: true })).toBe(true);
    expect(gateBannerVisible({ ...ACTIVE, gateRequired: true })).toBe(false);
  });

  it("状态还没读出来（null）→ 不闪", () => {
    expect(gateBannerVisible(null)).toBe(false);
    expect(gateBannerVisible(undefined)).toBe(false);
  });
});
