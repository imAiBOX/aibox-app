/**
 * 邀请码 / 激活码：前端**纯逻辑层**（可单测，不碰 Tauri）。
 *
 * 规格：`docs/internal/LICENSE-INVITE-CODES-20261211.md`。
 *
 * 分工（重要）：
 * - **闸门在 Rust 命令层**（`commands::require_license`）—— 光改 UI 绕不过去；
 * - 这里只做三件事：输入归一化、错误码 → 人话 key、界面判定（细条/区段该显示什么）。
 *
 * 诚实定位：这是「引导付费」不是 DRM。本地 JSON 可被改、二进制可被换；
 * 真正的裁决在服务端。所以我们**不**在这里做任何「防绕过」的花活 ——
 * 该做的是把「为什么不能装」和「怎么激活」说清楚。
 */

/** 码长（与服务端/ Rust 侧一致）。 */
export const LICENSE_CODE_LEN = 8;
/**
 * 字母表：24 个字母（去掉 `O`、`I`）+ 8 个数字（`2`–`9`）= 32 符号。
 *
 * 去 `O/I/0/1` 是为了「抄写/口述不出错」。用户输错时**不猜**，直接告诉他码里没有这些字符。
 */
export const LICENSE_ALPHABET = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/** 闸门拒绝的机器码（Rust `CoreError.code`）。 */
export const LICENSE_REQUIRED = "LICENSE_REQUIRED";

/**
 * 「如何取得邀請碼」——指向站点的反馈/联系页（真的有人看的地方）。
 *
 * 为什么不是专门的 `/get-code` 申请表页：申请表要后端收单 + 反滥用，属于支付那一批（P2）。
 * 现在链到一个不存在的页面 = 点了没反应，比没有链接更糟；反馈页是当前唯一真实的联系通道。
 */
export const GET_CODE_URL = "https://aibox.im/feedback";

/** 静默校验间隔（6 小时；判定在 Rust，这里只做「多久没校验过」的说明）。
 *
 * 为什么不更密：令牌 30 天滚动续期，6 小时已足够在到期前续上；更密只是白烧额度。
 */
export const VERIFY_INTERVAL_MS = 6 * 60 * 60 * 1000;

/** 到期提醒窗口（`exp - now < 5 天` → 提示「請聯網以延長授權」）。 */
export const EXPIRES_SOON_MS = 5 * 24 * 60 * 60 * 1000;

/** `license_state` / `license_activate` / `license_restore` 的返回体（Rust `LicenseView`）。 */
export interface LicenseView {
  /** 本地有有效状态（= 命令层闸门放行） */
  active: boolean;
  /** 码末 4 位（**Rust 只回末 4 位**：屏幕上没必要展示全文） */
  codeTail?: string;
  /** 设备指紋前 8 位（「是这一台」的自证） */
  deviceHashPrefix: string;
  /** 激活时间（epoch ms） */
  activatedAt?: number;
  /** 指紋是回落值（取不到硬件 UUID）→ 提示换主板/重装可能要重新启用 */
  weakFingerprint: boolean;
  /** 最近一次静默校验成功时间（epoch ms） */
  lastVerifiedAtMs?: number;
  /** 令牌快到期（`exp - now < 5 天`）→ 提示「請聯網以延長授權」 */
  expiresSoon?: boolean;
  /** 令牌过期时间（epoch ms；只在已激活时给） */
  expiresAt?: number;
  /** 这条码的附加文本（抽奖号之类）。没有内容时后端不给字段 */
  payload?: string;
  /**
   * 这台机器的 ID（完整 deviceHash，SHA-256 小写 hex，64 位）。
   *
   * 为什么破例回全文（其余字段都只回片段）：这是用户求助时唯一的身份凭证 ——
   * 只给前 8 位，客服就没法定位到具体那台机器、也就没法给它定点发码。
   */
  deviceId: string;
  /** 码的有效期（epoch ms；0/缺省 = 不限期）。服务端说了算，客户端只展示 */
  codeExpiresAt?: number;
  /** 服务端总闸：现在是否「没有激活码就不能用」（默认 false = 下载即用） */
  gateRequired: boolean;
}

/**
 * 错误码 → 人话 i18n key（**唯一真源**）。
 *
 * 服务端 `reason` 的映射在 Rust（`license::reason_code`），这里只翻机器码
 * —— 界面上永远不会出现 `invalid-code` 这种原始串。
 */
export const LICENSE_ERROR_KEYS: Record<string, string> = {
  // 本地输入
  LICENSE_BAD_CODE: "license.errBadCode",
  // 服务端 reason
  LICENSE_INVALID_CODE: "license.errInvalidCode",
  LICENSE_CODE_USED: "license.errCodeUsed",
  LICENSE_REVOKED: "license.errRevoked",
  LICENSE_DEVICE_ALREADY_ACTIVE: "license.errDeviceActive",
  LICENSE_RATE_LIMITED: "license.errRateLimited",
  LICENSE_BAD_REQUEST: "license.errBadRequest",
  LICENSE_NOT_BOUND: "license.errNotBound",
  LICENSE_NOT_FOUND: "license.errNotFound",
  LICENSE_MISMATCH: "license.errMismatch",
  LICENSE_UNAVAILABLE: "license.errUnavailable",
  LICENSE_HTTP_ERROR: "license.errUnavailable",
  LICENSE_BAD_RESPONSE: "license.errFailed",
  // 令牌验不过（伪造 / 拷了别人的票据 / 过期）
  LICENSE_BAD_TOKEN: "license.errToken",
  LICENSE_FAILED: "license.errFailed",
  // 闸门本身（写操作被拦下时）
  [LICENSE_REQUIRED]: "license.errRequired",
};

/** 机器码 → 人话 key；认不出 → 通用失败（绝不把原始码当说明给用户）。 */
export function licenseErrorKey(code?: string | null): string {
  if (!code) return "license.errFailed";
  return LICENSE_ERROR_KEYS[code] ?? "license.errFailed";
}

/** 这个错误是不是「需要先啟用」。 */
export function isLicenseRequired(e: unknown): boolean {
  return (
    typeof e === "object" &&
    e !== null &&
    "code" in e &&
    (e as { code: unknown }).code === LICENSE_REQUIRED
  );
}

/** 输入去噪：只做大写与去分隔符（**不删非法字符** —— 用户得看见自己打的 O 才知道哪错了）。 */
export function sanitizeCodeInput(raw: string): string {
  return raw.toUpperCase().replace(/[\s\-_]/g, "");
}

/** 输入问题（界面据此给「还差几位 / 码里没有 O」这类具体提示）。 */
export type CodeIssue = "empty" | "chars" | "length" | null;

/** 归一化后的字符串有什么问题（`null` = 看起来合法）。 */
export function codeIssue(raw: string): CodeIssue {
  const code = sanitizeCodeInput(raw);
  if (code.length === 0) return "empty";
  // 逐字符判定：O/I/0/1 与其它符号一律算「字符不合法」
  if ([...code].some((c) => !LICENSE_ALPHABET.includes(c))) return "chars";
  if (code.length !== LICENSE_CODE_LEN) return "length";
  return null;
}

/** 全局细条该不该出现（**未激活**才出现；状态还没读出来时不闪一下）。 */
export function bannerVisible(view: LicenseView | null | undefined): boolean {
  return view != null && !view.active;
}

/**
 * 附加文本整条就是一个 `http(s)` 链接时返回它，否则 `null`（决定要不要给「打开链接」按钮）。
 *
 * 刻意**不**做自动链接化：只在「整条就是一个 URL、且不含空白」时才点亮一个按钮。
 * 长文本里藏一个链接让用户去点，是最常见的钓鱼形态，这条内容来自运营而不是用户信任的人，
 * 更不该替它把 URL 变成可点的东西。
 */
export function payloadLink(text: string | null | undefined): string | null {
  const raw = (text ?? "").trim();
  // 上限定 500：URL 再长就不该在这里点开了（也防止把一大段东西塞进 <a>）
  if (!raw || raw.length > 500 || /\s/.test(raw)) return null;
  if (!/^https?:\/\//i.test(raw)) return null;
  try {
    const url = new URL(raw);
    if (url.protocol !== "http:" && url.protocol !== "https:") return null;
    return url.hostname ? raw : null;
  } catch {
    return null;
  }
}

/** 「已啟用 · 尾碼 XXXX」的尾码（缺失 → 空串，调用方负责不显示括号）。 */
export function codeTailText(view: LicenseView | null | undefined): string {
  return view?.codeTail?.trim() ?? "";
}

/** 激活时间 → 本地化时间串（坏值 → 空串，不抛异常）。 */
export function activatedText(ms: number | undefined, lang: string): string {
  if (!ms) return "";
  try {
    return new Date(ms).toLocaleString(lang);
  } catch {
    return "";
  }
}

/**
 * 码的有效期（epoch ms；`0` = 不限期）。
 *
 * 为什么单独一个函数：`0` 与「字段缺失」在产品上是同一件事（不限期），
 * 但散落在界面上就会变成两种写法（`—` / 空 / 1970）。
 */
export function codeExpiresAtMs(view: LicenseView | null | undefined): number {
  const ms = view?.codeExpiresAt;
  return typeof ms === "number" && Number.isFinite(ms) && ms > 0 ? ms : 0;
}

/** 有效期 → 本地化日期（**只到日**：码的有效期按天算；坏值 → 空串）。 */
export function codeExpiresText(ms: number, lang: string): string {
  if (!ms) return "";
  try {
    return new Date(ms).toLocaleDateString(lang);
  } catch {
    return "";
  }
}

/**
 * 「这台机器的 ID」——**未激活也要给**（未激活正是最需要把 ID 发给客服的时候）。
 *
 * 取不到完整 ID（老版本 Rust / 脏数据）时回落到前 8 位：让用户至少能念出来，
 * 而不是显示一行空白。
 */
export function deviceIdText(view: LicenseView | null | undefined): string {
  const full = view?.deviceId?.trim();
  if (full) return full;
  return view?.deviceHashPrefix?.trim() ?? "";
}

/**
 * 「未啟用细条」该不该出现。
 *
 * `gateRequired === false` 时**不显示**：不强制激活还挂一条「目前只能查看」
 * 等于把人吓走（真实状态是「下载即用」）。状态还没读出来（`view == null`）也不闪。
 */
export function gateBannerVisible(view: LicenseView | null | undefined): boolean {
  return view != null && view.gateRequired === true && !view.active;
}

/**
 * 界面上要不要提示「指紋偏弱」。
 *
 * 只在**已激活**时说：未激活时那句话（「換主機板／重裝系統後可能要重新啟用」）
 * 对一个还没激活的人是纯噪音——他本来就要激活。
 */
export function showWeakFingerprintHint(view: LicenseView | null | undefined): boolean {
  return view != null && view.active && view.weakFingerprint;
}

/**
 * 界面上要不要提示「請聯網以延長授權」。
 *
 * 只在**已激活且快到期**时说：这是 30 天滚动令牌只剩 5 天的唯一提示，
 * 断网太久就会降级为未激活（那不是惩罚，是「票据确实过期了」）。
 */
export function showExpiresSoonHint(view: LicenseView | null | undefined): boolean {
  return view != null && view.active && view.expiresSoon === true;
}
