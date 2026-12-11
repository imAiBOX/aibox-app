import { describe, expect, it } from "vitest";
import {
  INITIAL_PURCHASE,
  PURCHASE_POLL_INTERVAL_MS,
  PURCHASE_POLL_TIMEOUT_MS,
  isAlreadyActive,
  isCompleted,
  isWaiting,
  orderStatusEvent,
  pollExpired,
  purchaseErrorKey,
  purchaseReducer,
  qrPayload,
  shouldPoll,
  type PurchaseConfigView,
  type PurchaseOrderView,
  type PurchaseState,
} from "./purchase";

const CONFIG_ON: PurchaseConfigView = {
  enabled: true,
  amount: "12.50",
  asset: "USDT",
  chainKey: "bsc",
};

const ORDER: PurchaseOrderView = {
  reference: "ord_abc123",
  checkoutUrl: "https://pay.aipay.im/checkout/ord_abc123",
  amount: "12.50",
  asset: "USDT",
  chainKey: "bsc",
  expiresAt: 1_800_000_000_000,
};

const T0 = 1_700_000_000_000;

function run(state: PurchaseState, ...events: Parameters<typeof purchaseReducer>[1][]) {
  return events.reduce(purchaseReducer, state);
}

/** 走到「等待付款」的公共前缀（测试里不重复写三行）。 */
function waiting(): PurchaseState {
  return run(
    INITIAL_PURCHASE,
    { type: "configLoaded", config: CONFIG_ON },
    { type: "start" },
    { type: "orderCreated", order: ORDER, now: T0 },
  );
}

describe("购买流程：状态机主路", () => {
  it("idle → config → purchasing → waiting", () => {
    const cfg = purchaseReducer(INITIAL_PURCHASE, { type: "configLoaded", config: CONFIG_ON });
    expect(cfg.phase).toBe("config");
    const starting = purchaseReducer(cfg, { type: "start" });
    expect(starting.phase).toBe("purchasing");
    expect(starting.errorKey).toBeNull();
    const w = purchaseReducer(starting, { type: "orderCreated", order: ORDER, now: T0 });
    expect(w.phase).toBe("waiting");
    expect(w.order?.reference).toBe("ord_abc123");
    expect(w.startedAt).toBe(T0);
    expect(shouldPoll(w)).toBe(true);
  });

  it("配置没读到 / 读失败都能建单（配置是提示，不是闸门）", () => {
    const failed = purchaseReducer(INITIAL_PURCHASE, {
      type: "configFailed",
      code: "LICENSE_HTTP_ERROR",
    });
    expect(failed.phase).toBe("failed");
    // 失败态下再点购买仍然能走（服务端才是真闸门）
    expect(purchaseReducer(failed, { type: "start" }).phase).toBe("purchasing");
  });

  it("等待中重复点购买 → 什么都不做（不换单号、不清轮询计数）", () => {
    const w = run(waiting(), { type: "tick" });
    expect(w.polls).toBe(1);
    const again = purchaseReducer(w, { type: "start" });
    expect(again).toBe(w);
  });

  it("pending 清理上一轮网络错误（恢复了就该看起来正常）", () => {
    const failed = purchaseReducer(waiting(), { type: "pollFailed", code: "LICENSE_HTTP_ERROR" });
    expect(failed.errorKey).toBe("license.errUnavailable");
    const back = purchaseReducer(failed, { type: "pending" });
    expect(back.errorKey).toBeNull();
    expect(back.errorCode).toBeNull();
    expect(back.phase).toBe("waiting");
  });
});

describe("购买流程：付款成功", () => {
  it("paid + 码 → 成功态，码归一化为大写", () => {
    const paid = purchaseReducer(waiting(), { type: "paid", code: " abcd2345 " });
    expect(paid.phase).toBe("paid");
    expect(paid.code).toBe("ABCD2345");
    expect(isCompleted(paid)).toBe(true);
    expect(shouldPoll(paid)).toBe(false);
  });

  it("服务端说 paid 却没给码 → 不编一个码，继续等（phase 不变）", () => {
    const w = waiting();
    expect(purchaseReducer(w, { type: "paid", code: "" })).toBe(w);
    expect(purchaseReducer(w, { type: "paid", code: "   " })).toBe(w);
    expect(isCompleted(w)).toBe(false);
  });

  it("令牌可带可空（空令牌 → 走既有 activate 流程）", () => {
    const paid = purchaseReducer(waiting(), { type: "paid", code: "ABCD2345", token: "  " });
    expect(paid.token).toBeNull();
  });

  it("拿码后本机启用失败 → 码保留、错误显示（可重试，不是「重来一次」）", () => {
    const paid = purchaseReducer(waiting(), { type: "paid", code: "ABCD2345", token: "ablt1.x.y" });
    const failed = purchaseReducer(paid, { type: "pollFailed", code: "LICENSE_BAD_TOKEN" });
    expect(failed.phase).toBe("paid");
    expect(failed.code).toBe("ABCD2345");
    expect(failed.errorKey).toBe("license.errToken");
  });
});

describe("购买流程：失败与超时", () => {
  it("建单失败 → failed + 人话 + 机器码", () => {
    const s = run(
      INITIAL_PURCHASE,
      { type: "start" },
      { type: "startFailed", code: "LICENSE_RATE_LIMITED" },
    );
    expect(s.phase).toBe("failed");
    expect(s.errorKey).toBe("license.errRateLimited");
    expect(s.errorCode).toBe("LICENSE_RATE_LIMITED");
    expect(s.order).toBeNull();
  });

  it("已成激活（already-active）可被识别（界面据此回读状态，而不是报错）", () => {
    const s = purchaseReducer(waiting(), {
      type: "pollFailed",
      code: "LICENSE_DEVICE_ALREADY_ACTIVE",
    });
    expect(isAlreadyActive(s)).toBe(true);
    expect(purchaseErrorKey("LICENSE_DEVICE_ALREADY_ACTIVE")).toBe("license.errDeviceActive");
  });

  it("轮询失败不清空单号（下一轮还能继续问）", () => {
    const s = purchaseReducer(waiting(), { type: "pollFailed", code: "LICENSE_HTTP_ERROR" });
    expect(s.order?.reference).toBe("ord_abc123");
    expect(s.phase).toBe("waiting");
    expect(shouldPoll(s)).toBe(true);
  });

  it("30 分钟超时 → failed + 超时文案", () => {
    const w = waiting();
    expect(pollExpired(w, T0 + PURCHASE_POLL_TIMEOUT_MS - 1)).toBe(false);
    expect(pollExpired(w, T0 + PURCHASE_POLL_TIMEOUT_MS)).toBe(true);
    const expired = purchaseReducer(w, { type: "timeout" });
    expect(expired.phase).toBe("failed");
    expect(expired.errorKey).toBe("license.timeout");
    expect(shouldPoll(expired)).toBe(false);
  });

  it("取消 → cancelled，单号与链接保留（想付还能付）；非等待态取消无效", () => {
    const c = purchaseReducer(waiting(), { type: "cancel" });
    expect(c.phase).toBe("cancelled");
    expect(c.order?.checkoutUrl).toBe(ORDER.checkoutUrl);
    expect(shouldPoll(c)).toBe(false);
    expect(purchaseReducer(INITIAL_PURCHASE, { type: "cancel" })).toBe(INITIAL_PURCHASE);
  });

  it("单据过期 / 服务端取消 → cancelled 且各说各的", () => {
    expect(purchaseReducer(waiting(), { type: "expired" }).errorKey).toBe("license.expired");
    expect(purchaseReducer(waiting(), { type: "cancelledOrder" }).errorKey).toBe("license.cancelled");
  });

  it("重置保留配置（重开一轮不用重新拉开关）", () => {
    const r = purchaseReducer(waiting(), { type: "reset" });
    expect(r.phase).toBe("idle");
    expect(r.order).toBeNull();
    expect(r.config?.enabled).toBe(true);
  });
});

describe("购买流程：查单响应 → 事件（唯一真源）", () => {
  it("认得的状态各转一个事件", () => {
    expect(orderStatusEvent({ status: "pending" })).toEqual({ type: "pending" });
    expect(orderStatusEvent({ status: "expired" })).toEqual({ type: "expired" });
    expect(orderStatusEvent({ status: "cancelled" })).toEqual({ type: "cancelledOrder" });
    expect(orderStatusEvent({ status: "paid", code: "ABCD2345" })).toEqual({
      type: "paid",
      code: "ABCD2345",
      token: undefined,
    });
  });

  it("paid 无码 / 认不得的状态 → null（当作这一轮没消息，不猜）", () => {
    expect(orderStatusEvent({ status: "paid" })).toBeNull();
    expect(orderStatusEvent({ status: "paid", code: "  " })).toBeNull();
    expect(orderStatusEvent({ status: "weird" as never })).toBeNull();
  });
});

describe("购买流程：展示判定", () => {
  it("二维码只编码 https 付款页（非 https/空 → 不渲染）", () => {
    expect(qrPayload(waiting())).toBe(ORDER.checkoutUrl);
    expect(qrPayload(INITIAL_PURCHASE)).toBeNull();
    expect(
      qrPayload({ ...waiting(), order: { ...ORDER, checkoutUrl: "http://pay.aipay.im/x" } }),
    ).toBeNull();
    expect(qrPayload({ ...waiting(), order: { ...ORDER, checkoutUrl: "  " } })).toBeNull();
  });

  it("isWaiting 覆盖「建单中/等付款」两种忙态", () => {
    expect(isWaiting(INITIAL_PURCHASE)).toBe(false);
    expect(isWaiting(run(INITIAL_PURCHASE, { type: "start" }))).toBe(true);
    expect(isWaiting(waiting())).toBe(true);
    expect(isWaiting(purchaseReducer(waiting(), { type: "paid", code: "ABCD2345" }))).toBe(false);
  });

  it("3 秒轮询 / 30 分钟上限（规格 §5 的硬数字）", () => {
    expect(PURCHASE_POLL_INTERVAL_MS).toBe(3_000);
    expect(PURCHASE_POLL_TIMEOUT_MS).toBe(30 * 60 * 1_000);
    // startedAt 还没设（还在建单）时不算超时
    expect(pollExpired(run(INITIAL_PURCHASE, { type: "start" }), T0)).toBe(false);
  });

  it("错误码 → 人话，未知码落通用失败（不把码当说明）", () => {
    expect(purchaseErrorKey("LICENSE_RATE_LIMITED")).toBe("license.errRateLimited");
    // 「不开放」与「连不上」必须分开说（共用一句话会误导）
    expect(purchaseErrorKey("LICENSE_UNAVAILABLE")).toBe("license.purchaseUnavailable");
    expect(purchaseErrorKey("LICENSE_HTTP_ERROR")).toBe("license.errUnavailable");
    expect(purchaseErrorKey("LICENSE_BAD_REQUEST")).toBe("license.errBadRequest");
    expect(purchaseErrorKey("WHATEVER")).toBe("license.errFailed");
    expect(purchaseErrorKey(undefined)).toBe("license.errFailed");
  });

  it("paid 之前的 tick 不改状态（只有 waiting 计数）", () => {
    expect(purchaseReducer(INITIAL_PURCHASE, { type: "tick" })).toBe(INITIAL_PURCHASE);
    const w = run(waiting(), { type: "tick" }, { type: "tick" });
    expect(w.polls).toBe(2);
  });
});
