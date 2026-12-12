/**
 * 设置-啟用：激活码的**用户界面**。
 *
 * 四条路（规格 §1「没领到码的人怎么办」+ §5「线上购买」）：
 * 1. 我有激活码 → 输入框 + 啟用；
 * 2. 這台機器以前啟用過 → 一键恢复（按设备指紋找回，重装免码）；
 * 3. 線上購買激活碼 → 服务端开关开着才可点：建单 → 二维码（**付款页面**，不是收款地址）
 *    → 每 3 秒查单 → 付完显示大字码 + 保存到文件，并自动启用本机；
 * 4. 如何取得激活碼 → 站点反馈页（线上购买未开放时的唯一真实通道）。
 *
 * 纪律：
 * - 失败只显示**人话**（`licenseErrorKey` / `purchaseErrorKey`），原始机器码放在小字里
 *   便于反馈，绝不糊在说明里；
 * - 界面上只展示码的**末 4 位**（Rust 只回这么多）—— 完整码对用户没有额外价值；
 *   唯一的例外是「刚付款拿到的新码」：用户得把它抄下来/存下来；
 * - 轮询失败**不清空单号、不假装成功**：链接还能复制，单还能付；
 * - 这里是提示层，真正的闸门在 Rust 命令层（令牌验签）：光改 UI 绕不过去。
 */
import QRCode from "qrcode";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { openExternal } from "../lib/openExternal";
import {
  GET_CODE_URL,
  LICENSE_CODE_LEN,
  activatedText,
  codeExpiresAtMs,
  codeExpiresText,
  codeIssue,
  codeTailText,
  deviceIdText,
  payloadLink,
  sanitizeCodeInput,
  showExpiresSoonHint,
  showWeakFingerprintHint,
} from "../state/license";
import { isWaiting, qrPayload, type PurchaseState } from "../state/purchase";
import { usePurchase } from "../hooks/usePurchase";
import type { LicenseRuntime } from "../hooks/useLicense";

const cardClass = "rounded-[6px] border border-aibox-line bg-aibox-raised p-4";

export default function SettingsLicense({ rt }: { rt: LicenseRuntime }) {
  const { t, i18n } = useTranslation();
  const [code, setCode] = useState("");
  const [copied, setCopied] = useState(false);
  const [idCopied, setIdCopied] = useState(false);
  const [qr, setQr] = useState<string | null>(null);
  const purchase = usePurchase(rt.refresh);
  const view = rt.state;
  const active = view?.active === true;
  /** 我的 ID（完整 deviceHash）：**未激活也给**，那是求助时唯一能定位到这台机器的凭证 */
  const deviceId = deviceIdText(view);
  const idRef = useRef<HTMLParagraphElement | null>(null);
  /** 码的有效期（`0` = 不限期） */
  const expiresAt = codeExpiresAtMs(view);
  // 这条码的附赠内容（抽奖号之类）：运营在后台按码填，激活/校验时随令牌响应回来
  const gift = view?.payload?.trim() ?? "";
  const giftLink = payloadLink(gift);
  const issue = codeIssue(code);
  const canSubmit = !rt.busy && issue === null;
  const shop = purchase.state;

  const submit = useCallback(async () => {
    if (issue !== null || rt.busy) return;
    const ok = await rt.activate(code);
    if (ok) setCode("");
  }, [code, issue, rt]);

  // 二维码：**付款页面链接**（不是收款地址）——文案在下面如实说清
  const payload = qrPayload(shop);
  useEffect(() => {
    let cancelled = false;
    if (!payload) {
      setQr(null);
      return;
    }
    void (async () => {
      try {
        const dataUrl = await QRCode.toDataURL(payload, {
          margin: 1,
          width: 208,
          errorCorrectionLevel: "M",
          color: { dark: "#0b0f0e", light: "#ffffff" },
        });
        if (!cancelled) setQr(dataUrl);
      } catch {
        // 渲染不出来不是「付款失败」：链接照样可复制/可打开
        if (!cancelled) setQr(null);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [payload]);

  const copyText = useCallback(async (value: string | undefined) => {
    if (!value) return;
    try {
      await navigator.clipboard?.writeText(value);
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    } catch {
      // 剪贴板不可用（权限/非安全上下文）→ 链接本来就在屏幕上，可手动选中
    }
  }, []);

  /**
   * 复制「我的 ID」。
   *
   * 剪贴板不可用（非安全上下文 / 用户拒权限）时**回落选中**：用户自己 Cmd+C 就能取走 ——
   * 这里没有「复制失败」这种结果，只有「你自己选一下」。
   */
  const copyDeviceId = useCallback(async () => {
    if (!deviceId) return;
    try {
      await navigator.clipboard?.writeText(deviceId);
      setIdCopied(true);
      setTimeout(() => setIdCopied(false), 1500);
    } catch {
      const el = idRef.current;
      if (!el || typeof window === "undefined" || typeof window.getSelection !== "function") return;
      const range = document.createRange();
      range.selectNodeContents(el);
      const sel = window.getSelection();
      sel?.removeAllRanges();
      sel?.addRange(range);
    }
  }, [deviceId]);

  const saveCode = useCallback(
    (value: string | null | undefined) => {
      if (!value) return;
      const text = `AiBOX activation code: ${value}\n`;
      const blob = new Blob([text], { type: "text/plain;charset=utf-8" });
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `aibox-activation-${value}.txt`;
      a.click();
      URL.revokeObjectURL(url);
    },
    [],
  );

  return (
    <div className="flex flex-col gap-4" data-testid="settings-license">
      {/*
        我的 ID（deviceHash）——**未激活也显示**。
        为什么放在最顶部：用户来求助时第一句话就是「我的激活码不行了」，
        而客服能做的第一件事是拿到这串 ID 去后台查。藏到已激活区就没人看得到。
      */}
      <section className={cardClass} data-testid="license-device-id">
        <div className="flex items-center justify-between gap-2">
          <h2 className="font-display text-sm font-semibold text-aibox-cream">
            {t("license.deviceIdLabel")}
          </h2>
          <button
            type="button"
            data-testid="license-device-id-copy"
            onClick={() => void copyDeviceId()}
            disabled={!deviceId}
            className="shrink-0 rounded-[4px] border border-aibox-line px-2.5 py-1 font-mono text-[11px] text-aibox-text2 hover:border-aibox-green hover:text-aibox-green disabled:opacity-40"
          >
            {idCopied ? t("license.copied") : t("license.copy")}
          </button>
        </div>
        <p
          ref={idRef}
          data-testid="license-device-id-text"
          // 小字 + 可换行：64 位 hex 在手窄的机器上不能把页面顶出横向滚动条
          className="mt-2 select-all break-all font-mono text-[11px] leading-relaxed text-aibox-text1"
        >
          {deviceId || "—"}
        </p>
        <p className="mt-2 text-xs leading-relaxed text-aibox-text2">
          {t("license.deviceIdHint")}
        </p>
      </section>

      {/* 当前状态 */}
      <section className={cardClass}>
        <div className="flex items-center justify-between gap-3">
          <h2 className="font-display text-sm font-semibold text-aibox-cream">
            {t("license.title")}
          </h2>
          <span
            className={[
              "rounded-[4px] border px-2 py-0.5 font-mono text-[11px]",
              active
                ? "border-aibox-ok text-aibox-ok"
                : "border-aibox-danger text-aibox-danger",
            ].join(" ")}
            data-testid="license-status"
            data-active={active ? "true" : "false"}
          >
            {active ? t("license.active") : t("license.inactive")}
          </span>
        </div>

        {active ? (
          <>
            <p className="mt-2 text-sm text-aibox-text1" data-testid="license-tail">
              {t("license.activeTail", { tail: codeTailText(view) || "—" })}
            </p>
            {view?.activatedAt ? (
              <p className="mt-1 font-mono text-[11px] text-aibox-text2">
                {activatedText(view.activatedAt, i18n.resolvedLanguage ?? "en")}
              </p>
            ) : null}
            {/* 码的有效期：后台设了才显示日期；没设就是「不限期」（产品默认） */}
            <p
              className="mt-1 font-mono text-[11px] text-aibox-text2"
              data-testid="license-valid-until"
            >
              {t("license.validUntil")}:{" "}
              {expiresAt
                ? codeExpiresText(expiresAt, i18n.resolvedLanguage ?? "en")
                : t("license.unlimited")}
            </p>
            {/* 附赠内容：先在「已啟用」区显示，不放进一次性 toast —— 用户关掉就再也看不到了 */}
            {gift ? (
              <div
                className="mt-3 rounded-[4px] border border-aibox-green/40 bg-aibox-green/5 px-3 py-2"
                data-testid="license-payload"
              >
                <p className="font-mono text-[11px] uppercase tracking-wide text-aibox-text2">
                  {t("license.payloadLabel")}
                </p>
                <p
                  className="mt-1 whitespace-pre-wrap break-words font-mono text-sm leading-relaxed text-aibox-green"
                  data-testid="license-payload-text"
                >
                  {gift}
                </p>
                {giftLink ? (
                  <button
                    type="button"
                    data-testid="license-payload-link"
                    className="mt-2 rounded-[4px] border border-aibox-green px-2.5 py-1 font-mono text-[11px] text-aibox-green hover:bg-aibox-green/10"
                    onClick={() => void openExternal(giftLink)}
                  >
                    {t("license.openLink")}
                  </button>
                ) : null}
              </div>
            ) : null}
            {/* 「換機器要先在後台解綁」——不写清楚，用户换机时只会以为码坏了 */}
            <p className="mt-2 text-xs leading-relaxed text-aibox-text2">
              {t("license.activeDesc")}
            </p>
            {/* 30 天滚动令牌只剩 5 天：不通网续期就会降级（如实提前说） */}
            {showExpiresSoonHint(view) ? (
              <p
                className="mt-2 rounded-[4px] border border-aibox-line px-2 py-1.5 text-xs leading-relaxed text-aibox-text2"
                data-testid="license-expires-soon"
              >
                {t("license.expiresSoon")}
              </p>
            ) : null}
          </>
        ) : (
          <p className="mt-2 text-xs leading-relaxed text-aibox-text2">{t("license.intro")}</p>
        )}

        {/* 弱指紋提示：只在已啟用时说（未啟用的人本来就要啟用，这句话是噪音） */}
        {showWeakFingerprintHint(view) ? (
          <p
            className="mt-2 rounded-[4px] border border-aibox-line px-2 py-1.5 text-xs leading-relaxed text-aibox-text2"
            data-testid="license-weak"
          >
            {t("license.weakHint")}
          </p>
        ) : null}
      </section>

      {/* 激活入口（已啟用就不必再输码） */}
      {!active ? (
        <section className={cardClass}>
          <label
            htmlFor="license-code"
            className="block font-display text-sm font-semibold text-aibox-cream"
          >
            {t("license.codeLabel")}
          </label>
          <div className="mt-2 flex flex-col gap-2 sm:flex-row">
            <input
              id="license-code"
              data-testid="license-input"
              value={code}
              onChange={(e) => setCode(sanitizeCodeInput(e.target.value))}
              onKeyDown={(e) => {
                if (e.key === "Enter") void submit();
              }}
              placeholder={t("license.codePlaceholder")}
              // 不用 type=password：用户要把码抄下来/发给别人，看得见才方便
              autoComplete="off"
              autoCapitalize="characters"
              spellCheck={false}
              maxLength={LICENSE_CODE_LEN + 4}
              aria-invalid={issue === "chars" || issue === "length"}
              className="min-w-0 flex-1 rounded-[4px] border border-aibox-line bg-aibox-bg px-3 py-2 font-mono text-sm tracking-[0.2em] text-aibox-text1 outline-none focus:border-aibox-green"
            />
            <button
              type="button"
              data-testid="license-activate"
              disabled={!canSubmit}
              onClick={() => void submit()}
              className="rounded-[4px] bg-aibox-green px-4 py-2 font-display text-sm font-semibold text-aibox-bg disabled:cursor-not-allowed disabled:opacity-40"
            >
              {rt.busy ? t("license.activating") : t("license.activate")}
            </button>
          </div>

          {/* 输入就地纠错：只在「已经打了字但不行」时说，空输入不提前骂人 */}
          {issue === "chars" || issue === "length" ? (
            <p className="mt-2 text-xs leading-relaxed text-aibox-text2" data-testid="license-hint">
              {t("license.errBadCode")}
            </p>
          ) : null}

          {/* 恢复：重装免码（本机以前启用过） */}
          <button
            type="button"
            data-testid="license-restore"
            disabled={rt.busy}
            onClick={() => void rt.restore()}
            className="mt-2 rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green disabled:opacity-40"
          >
            {rt.busy ? t("license.restoring") : t("license.restore")}
          </button>
        </section>
      ) : null}

      {/* 线上购买（未激活时的第三条路；开关在服务端） */}
      {!active ? (
        <PurchasePanel
          shop={shop}
          starting={purchase.starting}
          copied={copied}
          qr={qr}
          onStart={() => void purchase.start()}
          onCancel={purchase.cancel}
          onCopy={copyText}
          onSave={saveCode}
        />
      ) : null}

      {/* 失败原因（人话优先；机器码只是小字） */}
      {rt.errorKey ? (
        <p
          role="alert"
          data-testid="license-error"
          className="rounded-[6px] border border-aibox-danger px-3 py-2 text-xs leading-relaxed text-aibox-danger"
        >
          {t(rt.errorKey)}
          {rt.errorCode ? (
            <span className="ml-2 font-mono text-[10px] text-aibox-text2">{rt.errorCode}</span>
          ) : null}
        </p>
      ) : null}

      {/* 获取路径 */}
      <section className={cardClass}>
        <button
          type="button"
          data-testid="license-getcode"
          onClick={() => void openExternal(GET_CODE_URL)}
          className="font-mono text-xs text-aibox-green underline-offset-2 hover:underline"
        >
          {t("license.howToGet")}
        </button>
      </section>
    </div>
  );
}

/** 线上购买面板（拆出来只为让主组件短一点；状态仍在 `usePurchase` 里）。 */
function PurchasePanel({
  shop,
  starting,
  copied,
  qr,
  onStart,
  onCancel,
  onCopy,
  onSave,
}: {
  shop: PurchaseState;
  starting: boolean;
  copied: boolean;
  qr: string | null;
  onStart: () => void;
  onCancel: () => void;
  onCopy: (value: string | undefined) => void;
  onSave: (value: string | null | undefined) => void;
}) {
  const { t } = useTranslation();
  const enabled = shop.config?.enabled === true;
  const price = useMemo(() => {
    const amount = shop.order?.amount || shop.config?.amount || "";
    const asset = shop.order?.asset || shop.config?.asset || "";
    return amount ? t("license.purchasePrice", { amount, asset }) : "";
  }, [shop.config, shop.order, t]);

  const order = shop.order;
  const paid = shop.phase === "paid" && !!shop.code;

  return (
    <section className={cardClass} data-testid="license-purchase">
      <h3 className="font-display text-sm font-semibold text-aibox-cream">
        {t("license.purchase")}
      </h3>

      {/* 未开放：不是错误，是「还买不了」——把既有反馈链接留着 */}
      {!enabled ? (
        <p
          className="mt-2 text-xs leading-relaxed text-aibox-text2"
          data-testid="license-purchase-unavailable"
        >
          {t("license.purchaseUnavailable")}
        </p>
      ) : (
        <>
          {price ? (
            <p className="mt-1 font-mono text-[11px] text-aibox-text2">{price}</p>
          ) : null}

          {!order && !paid ? (
            <button
              type="button"
              data-testid="license-purchase-start"
              disabled={starting}
              onClick={onStart}
              className="mt-2 rounded-[4px] border border-aibox-green px-3 py-1.5 font-mono text-xs text-aibox-green hover:bg-aibox-green hover:text-aibox-bg disabled:opacity-40"
            >
              {starting ? t("license.purchaseBusy") : t("license.purchase")}
            </button>
          ) : null}

          {/* 收银台：二维码是**付款页面**，不是收款地址（如实写清） */}
          {order && !paid ? (
            <div className="mt-3 flex flex-col gap-2" data-testid="license-purchase-order">
              {qr ? (
                <img
                  src={qr}
                  alt={t("license.purchaseQrAlt")}
                  width={208}
                  height={208}
                  className="rounded-[4px] border border-aibox-line bg-white p-1"
                />
              ) : null}
              <p className="text-xs leading-relaxed text-aibox-text2">
                {t("license.purchaseQrHint")}
              </p>
              <p
                className="break-all rounded-[4px] border border-aibox-line bg-aibox-bg px-2 py-1.5 font-mono text-[10px] text-aibox-text2"
                data-testid="license-purchase-link"
              >
                {order.checkoutUrl}
              </p>
              <div className="flex flex-wrap gap-2">
                <button
                  type="button"
                  data-testid="license-purchase-copy"
                  onClick={() => onCopy(order.checkoutUrl)}
                  className="rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green"
                >
                  {copied ? t("license.copied") : t("license.copy")}
                </button>
                <button
                  type="button"
                  data-testid="license-purchase-open"
                  onClick={() => void openExternal(order.checkoutUrl)}
                  className="rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green"
                >
                  {t("license.openBrowser")}
                </button>
                {isWaiting(shop) ? (
                  <button
                    type="button"
                    data-testid="license-purchase-cancel"
                    onClick={onCancel}
                    className="rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-xs text-aibox-text2 hover:border-aibox-danger hover:text-aibox-danger"
                  >
                    {t("license.cancel")}
                  </button>
                ) : null}
              </div>
              <p className="font-mono text-[11px] text-aibox-text2" data-testid="license-purchase-status">
                {shop.phase === "cancelled"
                  ? t("license.cancelled")
                  : shop.phase === "failed"
                    ? t("license.timeout")
                    : t("license.waiting", { n: shop.polls })}
              </p>
              {/* 轮询失败：人话 + 机器码（**不**清空链接、不假装成功） */}
              {shop.errorKey ? (
                <p
                  role="alert"
                  data-testid="license-purchase-error"
                  className="rounded-[6px] border border-aibox-danger px-3 py-2 text-xs leading-relaxed text-aibox-danger"
                >
                  {t(shop.errorKey)}
                  {shop.errorCode ? (
                    <span className="ml-2 font-mono text-[10px] text-aibox-text2">
                      {shop.errorCode}
                    </span>
                  ) : null}
                </p>
              ) : null}
            </div>
          ) : null}

          {/* 付完款：大字码 + 复制 + 保存到文件（用户得能带走它） */}
          {paid ? (
            <div className="mt-3 flex flex-col gap-2" data-testid="license-purchase-paid">
              <p className="text-xs leading-relaxed text-aibox-text1">
                {t("license.paidHint")}
              </p>
              <p
                className="select-all rounded-[4px] border border-aibox-ok px-3 py-2 text-center font-mono text-2xl tracking-[0.3em] text-aibox-ok"
                data-testid="license-purchase-code"
              >
                {shop.code}
              </p>
              <div className="flex flex-wrap gap-2">
                <button
                  type="button"
                  data-testid="license-purchase-copy-code"
                  onClick={() => onCopy(shop.code ?? "")}
                  className="rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green"
                >
                  {copied ? t("license.copied") : t("license.copy")}
                </button>
                <button
                  type="button"
                  data-testid="license-purchase-save"
                  onClick={() => onSave(shop.code)}
                  className="rounded-[4px] border border-aibox-line px-3 py-1.5 font-mono text-xs text-aibox-text2 hover:border-aibox-green hover:text-aibox-green"
                >
                  {t("license.saveToFile")}
                </button>
              </div>
            </div>
          ) : null}
        </>
      )}
    </section>
  );
}
