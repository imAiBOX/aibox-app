/**
 * 升级黄条纯逻辑：会话内只弹一次（dismiss 后 5min 缓存重查也不再弹）+ 官网下载页。
 */
import { describe, expect, it } from "vitest";
import {
  bannerReduce,
  bannerVisible,
  coreBannerVisible,
  createBannerState,
  OFFICIAL_DOWNLOAD_URL,
} from "./useUpdateBanner";

describe("bannerReduce / 会话内只弹一次", () => {
  it("有新版 → 可见", () => {
    let s = createBannerState();
    s = bannerReduce(s, { type: "CHECK_RESULT", info: { hasUpdate: true, version: "0.1.0" } });
    expect(bannerVisible(s)).toBe(true);
    expect(s.info?.version).toBe("0.1.0");
  });

  it("无新版 → 零 UI", () => {
    let s = createBannerState();
    s = bannerReduce(s, { type: "CHECK_RESULT", info: { hasUpdate: false } });
    expect(bannerVisible(s)).toBe(false);
  });

  it("关闭后再次 CHECK_RESULT（5min 缓存重查）→ 本会话不再弹", () => {
    let s = createBannerState();
    s = bannerReduce(s, { type: "CHECK_RESULT", info: { hasUpdate: true, version: "0.1.0" } });
    s = bannerReduce(s, { type: "DISMISS" });
    expect(bannerVisible(s)).toBe(false);
    // 第二次 update_check 结果进来（真分支启动时可能发生）
    s = bannerReduce(s, { type: "CHECK_RESULT", info: { hasUpdate: true, version: "0.1.1" } });
    expect(bannerVisible(s)).toBe(false);
    expect(s.dismissed).toBe(true);
  });

  it("DISMISS 是幂等的", () => {
    let s = createBannerState();
    s = bannerReduce(s, { type: "DISMISS" });
    s = bannerReduce(s, { type: "DISMISS" });
    expect(s.dismissed).toBe(true);
  });
});

describe("黄条跳转", () => {
  it("固定官网下载页（不自替换）", () => {
    expect(OFFICIAL_DOWNLOAD_URL).toBe("https://aibox.im/download/");
  });
});

describe("档位决定黄条（auto=install 不弹）", () => {
  const withUpdate = () =>
    bannerReduce(createBannerState(), {
      type: "CHECK_RESULT",
      info: { hasUpdate: true, version: "0.1.50" },
    });

  it("install 档位（退出时静默更新）→ 永不出现黄条", () => {
    // 这条路径下更新由「关闭 AiBOX 时换文件」完成，再让用户「去下载」自相矛盾
    expect(coreBannerVisible(withUpdate(), "install")).toBe(false);
  });

  it("download 档位 → 仍然弹（用户自己决定何时下载）", () => {
    expect(coreBannerVisible(withUpdate(), "download")).toBe(true);
  });

  it("off 档位照常按「有新版」判定（后端不会再自动查，但手动查到了要能看到）", () => {
    expect(coreBannerVisible(withUpdate(), "off")).toBe(true);
  });

  it("档位未知（首帧 Rust 状态还没回来）→ 不改变原有可见性", () => {
    expect(coreBannerVisible(withUpdate(), undefined)).toBe(true);
    // 首启仍不弹：刚装完的用户不该第一眼看到「发现新版本」
    expect(coreBannerVisible(withUpdate(), undefined, true)).toBe(false);
  });

  it("没有新版时任何档位都不可见", () => {
    for (const auto of ["install", "download", "off", undefined]) {
      expect(coreBannerVisible(createBannerState(), auto)).toBe(false);
    }
    expect(bannerVisible(withUpdate())).toBe(true);
  });
});
