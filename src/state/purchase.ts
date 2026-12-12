/**
 * 线上购买激活码：**纯逻辑层**（reducer + 纯函数，可单测，不碰 Tauri / DOM）。
 *
 * 规格：`docs/internal/LICENSE-TOKEN-AND-PAYMENTS-20261212.md` §5。
 *
 * 状态机（一条直线，没有「魔法跳转」）：
 *
 * ```text
 * idle ─configLoaded→ config ─start→ purchasing ─orderCreated→ waiting ─paid→ paid
 *   └─configFailed→ failed        └─failed→ failed            ├─expired/cancelled→ (cancelled)
 *                                                             ├─timeout→ failed
 *                                                             └─cancel→ (cancelled)
 * ```
 *
 * 纪律（与 `state/license.ts` 同一套）：
 * - **轮询失败不清空、不假装成功**：`pending` / 网络错误都留在 `waiting`，只记一条人话；
 * - `paid` **必须带码**才算成功（服务端说 paid 却没码 = 契约破了，我们继续等，不编一个码出来）；
 * - 超时（30 分钟）由调用方按 [`pollExpired`] 判定后发 [`PurchaseEvent`] `timeout`；
 * - 取消只是停止轮询（单号还在，用户可以回去付），不删任何东西。
 */

/** 轮询间隔（规格 §5：每 3 秒）。 */
export const PURCHASE_POLL_INTERVAL_MS = 3_000;
/** 最长轮询时长（规格 §5：30 分钟）——再久就是在给一个早已关掉的收银台打空转。 */
export const PURCHASE_POLL_TIMEOUT_MS = 30 * 60 * 1_000;

/** 支付流程阶段。 */
export type PurchasePhase =
  | "idle"
  | "config"
  | "purchasing"
  | "waiting"
  | "paid"
  | "failed"
  | "cancelled";

/** `GET /api/license/config-status` 的返回（Rust `PurchaseConfig`）。 */
export interface PurchaseConfigView {
  /** 服务端开关 + key 齐 + 价目齐才算开放 */
  enabled: boolean;
  amount: string;
  asset: string;
  chainKey: string;
}

/** `POST /api/license/purchase` 的返回（Rust `PurchaseOrder`）。 */
export interface PurchaseOrderView {
  /** aipay 单号（轮询用） */
  reference: string;
  /** **付款页面**链接（渲染成二维码；不是收款地址） */
  checkoutUrl: string;
  amount: string;
  asset: string;
  chainKey: string;
  /** 单据过期时间（epoch ms；服务端没给就没有） */
  expiresAt?: number;
}

/** `GET /api/license/order` 的返回（Rust `OrderStatus`）。 */
export interface OrderStatusView {
  status: "pending" | "paid" | "expired" | "cancelled";
  code?: string;
  token?: string;
  /** 这条码的附加文本（抽奖号之类；付完款即可拿到） */
  payload?: string;
}

/** 购买流程状态。 */
export interface PurchaseState {
  phase: PurchasePhase;
  /** 服务端公开配置（`null` = 还没读到） */
  config: PurchaseConfigView | null;
  /** 建单结果（取消/失败后仍保留：链接还能复制，单还能付） */
  order: PurchaseOrderView | null;
  /** 已付款拿到的激活码（8 位大写） */
  code: string | null;
  /** 已付款拿到的令牌（可选；没有就走 activate） */
  token: string | null;
  /** 已付款拿到的附加文本（抽奖号之类；没有就是 null） */
  payload: string | null;
  /** 最近一次问题的人话 i18n key（成功时清空） */
  errorKey: string | null;
  /** 最近一次问题的机器码（小字，便于反馈时定位） */
  errorCode: string | null;
  /** 已轮询次数（测试断言用，也方便界面显示「已检查 N 次」） */
  polls: number;
  /** 本轮开始轮询的时间（epoch ms；超时判定的锚点） */
  startedAt: number | null;
}

export type PurchaseEvent =
  | { type: "configLoaded"; config: PurchaseConfigView }
  | { type: "configFailed"; code?: string | null }
  | { type: "start" }
  | { type: "orderCreated"; order: PurchaseOrderView; now: number }
  | { type: "startFailed"; code?: string | null }
  | { type: "tick" }
  | { type: "pending" }
  | { type: "paid"; code: string; token?: string; payload?: string }
  | { type: "expired" }
  | { type: "cancelledOrder" }
  | { type: "pollFailed"; code?: string | null }
  | { type: "timeout" }
  | { type: "cancel" }
  | { type: "reset" };

export const INITIAL_PURCHASE: PurchaseState = {
  phase: "idle",
  config: null,
  order: null,
  code: null,
  token: null,
  payload: null,
  errorKey: null,
  errorCode: null,
  polls: 0,
  startedAt: null,
};

function errorOf(code?: string | null): { errorKey: string; errorCode: string | null } {
  return { errorKey: purchaseErrorKey(code), errorCode: code ?? null };
}

/**
 * 机器码 → 人话 i18n key（**只认购买相关的几个**，其余落通用失败）。
 *
 * 为什么不复用 `licenseErrorKey`：那个表在 `state/license.ts` 里是「激活/恢复」的口径，
 * 这里多一个 `LICENSE_BAD_TOKEN`（付款拿到令牌但验不过）。两处都指向同一批文案 key。
 */
export function purchaseErrorKey(code?: string | null): string {
  switch (code) {
    case "LICENSE_DEVICE_ALREADY_ACTIVE":
      return "license.errDeviceActive";
    case "LICENSE_RATE_LIMITED":
      return "license.errRateLimited";
    case "LICENSE_UNAVAILABLE":
      // 服务端说「不开放」≠ 网络不通：两句不能共用一条（共用会让人以为自己断网了）
      return "license.purchaseUnavailable";
    case "LICENSE_HTTP_ERROR":
      return "license.errUnavailable";
    case "LICENSE_BAD_TOKEN":
      return "license.errToken";
    case "LICENSE_BAD_REQUEST":
      return "license.errBadRequest";
    default:
      return "license.errFailed";
  }
}

/** 是否还在等付款（界面据此显示「等待中」与取消按钮）。 */
export function isWaiting(state: PurchaseState): boolean {
  return state.phase === "waiting" || state.phase === "purchasing";
}

/** 该不该继续轮询（只有 `waiting` 才轮；`paid`/`failed`/`cancelled` 一律停）。 */
export function shouldPoll(state: PurchaseState): boolean {
  return state.phase === "waiting" && state.order != null;
}

/** 30 分钟到了没有（调用方定时器每次 tick 时问一次）。 */
export function pollExpired(state: PurchaseState, nowMs: number): boolean {
  if (state.phase !== "waiting" || state.startedAt == null) return false;
  return nowMs - state.startedAt >= PURCHASE_POLL_TIMEOUT_MS;
}

/** 二维码该编码什么：**付款页面链接**（不是收款地址）。 */
export function qrPayload(state: PurchaseState): string | null {
  const url = state.order?.checkoutUrl?.trim();
  return url && url.startsWith("https://") ? url : null;
}

/** 「已為這台裝置啟用」——只有拿到码才算（`paid` 且 code 非空）。 */
export function isCompleted(state: PurchaseState): boolean {
  return state.phase === "paid" && (state.code?.length ?? 0) > 0;
}

export function purchaseReducer(state: PurchaseState, event: PurchaseEvent): PurchaseState {
  switch (event.type) {
    case "configLoaded":
      // 只读配置：不影响正在进行的流程（挂载时读一次，重进页面不该把等待中的单清掉）
      if (isWaiting(state) || state.phase === "paid") return state;
      return { ...state, phase: "config", config: event.config, errorKey: null, errorCode: null };

    case "configFailed":
      if (isWaiting(state) || state.phase === "paid") return state;
      return { ...state, phase: "failed", ...errorOf(event.code) };

    case "start":
      // 防重复点击：正在建单/等待中再点一次什么都不做
      if (state.phase === "purchasing" || state.phase === "waiting") return state;
      return {
        ...state,
        phase: "purchasing",
        order: null,
        code: null,
        token: null,
        polls: 0,
        startedAt: null,
        errorKey: null,
        errorCode: null,
      };

    case "orderCreated":
      return {
        ...state,
        phase: "waiting",
        order: event.order,
        polls: 0,
        startedAt: event.now,
        errorKey: null,
        errorCode: null,
      };

    case "startFailed":
      return { ...state, phase: "failed", order: null, ...errorOf(event.code) };

    case "tick":
      if (state.phase !== "waiting") return state;
      return { ...state, polls: state.polls + 1 };

    case "pending":
      // 还没付：**清掉上次的网络错误**（恢复了就该看起来正常）
      if (state.phase !== "waiting") return state;
      return { ...state, errorKey: null, errorCode: null };

    case "paid": {
      if (state.phase !== "waiting" && state.phase !== "paid") return state;
      const code = (event.code ?? "").trim().toUpperCase();
      // 服务端说付了却没给码 = 契约破了：**不编一个码出来**，继续等
      if (!code) return state;
      return {
        ...state,
        phase: "paid",
        code,
        token: event.token?.trim() || null,
        payload: event.payload?.trim() || null,
        errorKey: null,
        errorCode: null,
      };
    }

    case "expired":
    case "cancelledOrder":
      if (state.phase !== "waiting") return state;
      return {
        ...state,
        phase: "cancelled",
        errorKey: event.type === "expired" ? "license.expired" : "license.cancelled",
        errorCode: null,
      };

    case "pollFailed":
      // **不清空、不假装成功**：单号还在，下一轮继续问；
      // `paid` 阶段也允许记错——那是「拿到码但本机启用失败」，码要继续显示（可重试）。
      if (state.phase !== "waiting" && state.phase !== "paid") return state;
      return { ...state, ...errorOf(event.code) };

    case "timeout":
      if (state.phase !== "waiting") return state;
      return { ...state, phase: "failed", errorKey: "license.timeout", errorCode: null };

    case "cancel":
      if (state.phase !== "waiting" && state.phase !== "purchasing") return state;
      return { ...state, phase: "cancelled", errorKey: null, errorCode: null };

    case "reset":
      return { ...INITIAL_PURCHASE, config: state.config };

    default:
      return state;
  }
}

/**
 * 查单响应 → 事件（**唯一真源**：轮询循环只调它，测试也只测它）。
 *
 * 认不得的状态不猜：返回 `null`，调用方当作「这一轮没消息」。
 */
export function orderStatusEvent(resp: OrderStatusView): PurchaseEvent | null {
  switch (resp.status) {
    case "paid": {
      const code = resp.code?.trim();
      return code ? { type: "paid", code, token: resp.token, payload: resp.payload } : null;
    }
    case "pending":
      return { type: "pending" };
    case "expired":
      return { type: "expired" };
    case "cancelled":
      return { type: "cancelledOrder" };
    default:
      return null;
  }
}

/** 失败原因 → 能否重试（`already-active` 不是错误，是「已经好了」）。 */
export function isAlreadyActive(state: PurchaseState): boolean {
  return state.errorCode === "LICENSE_DEVICE_ALREADY_ACTIVE";
}
