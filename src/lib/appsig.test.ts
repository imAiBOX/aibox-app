/**
 * 未签名 / adhoc 应用提示的纯逻辑（2026-12-09 F2）。
 *
 * 真机证据：`concat` adhoc（spctl rejected）、`chainner` 无可用签名。
 * 公证应用一律不提示——多说只是噪音。
 */
import { describe, expect, it } from "vitest";
import { signatureNotice, signatureProbeCmd } from "./appsig";
import type { SignatureInfo } from "../net/client";

const info = (state: SignatureInfo["state"]): SignatureInfo => ({
  bundle: "/Applications/X.app",
  state,
  detail: "",
});

describe("签名提示判定", () => {
  it("只有 adhoc / unsigned 才提示", () => {
    expect(signatureNotice(info("adhoc"))).toBe("adhoc");
    expect(signatureNotice(info("unsigned"))).toBe("unsigned");
  });

  it("公证 / Developer ID / unknown / null 都不提示", () => {
    expect(signatureNotice(info("notarized"))).toBeNull();
    expect(signatureNotice(info("developerid"))).toBeNull();
    expect(signatureNotice(info("unknown"))).toBeNull();
    expect(signatureNotice(null)).toBeNull();
    expect(signatureNotice(undefined)).toBeNull();
  });
});

describe("挑要检查的探测命令", () => {
  it("优先目标应用的 probe（用户实际双击的那个 .app）", () => {
    const cmd = signatureProbeCmd([
      { role: "required", spec: { probe: { cmd: "node --version" } } },
      { role: "target", spec: { probe: { cmd: 'defaults read "/Applications/Vibe.app/Contents/Info.plist" CFBundleShortVersionString' } } },
    ]);
    expect(cmd).toContain("/Applications/Vibe.app");
  });

  it("没有目标任务 → 第一条带 probe 的（单包应用常见）", () => {
    const cmd = signatureProbeCmd([
      { spec: { probe: { cmd: "aider --version" } } },
      { spec: { probe: { cmd: "second --version" } } },
    ]);
    expect(cmd).toBe("aider --version");
  });

  it("都没有 probe / 空列表 → null（纯 CLI 应用不提示）", () => {
    expect(signatureProbeCmd([{ role: "target" }])).toBeNull();
    expect(signatureProbeCmd([])).toBeNull();
  });
});
