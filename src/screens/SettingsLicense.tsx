/**
 * 设置-啟用：邀请码 / 激活码的**用户界面**。
 *
 * 三条路（规格 §1「没领到码的人怎么办」）：
 * 1. 我有邀请码 → 输入框 + 啟用；
 * 2. 這台機器以前啟用過 → 一键恢复（按设备指紋找回，重装免码）；
 * 3. 如何取得邀請碼 → 站点反馈页（申请表与支付属 P2；链到不存在的页比没链接更糟）。
 *
 * 纪律：
 * - 失败只显示**人话**（`licenseErrorKey`），原始机器码放在小字里便于反馈，绝不糊在说明里；
 * - 界面上只展示码的**末 4 位**（Rust 只回这么多）—— 完整码对用户没有额外价值；
 * - 这里是提示层，真正的闸门在 Rust 命令层：光改 UI 绕不过去。
 */
import { useCallback, useState } from "react";
import { useTranslation } from "react-i18next";
import { openExternal } from "../lib/openExternal";
import {
  GET_CODE_URL,
  LICENSE_CODE_LEN,
  activatedText,
  codeIssue,
  codeTailText,
  sanitizeCodeInput,
  showWeakFingerprintHint,
} from "../state/license";
import type { LicenseRuntime } from "../hooks/useLicense";

export default function SettingsLicense({ rt }: { rt: LicenseRuntime }) {
  const { t, i18n } = useTranslation();
  const [code, setCode] = useState("");
  const view = rt.state;
  const active = view?.active === true;
  const issue = codeIssue(code);
  const canSubmit = !rt.busy && issue === null;

  const submit = useCallback(async () => {
    if (issue !== null || rt.busy) return;
    const ok = await rt.activate(code);
    if (ok) setCode("");
  }, [code, issue, rt]);

  const cardClass = "rounded-[6px] border border-aibox-line bg-aibox-raised p-4";

  return (
    <div className="flex flex-col gap-4" data-testid="settings-license">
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
            {/* 「換機器要先在後台解綁」——不写清楚，用户换机时只会以为码坏了 */}
            <p className="mt-2 text-xs leading-relaxed text-aibox-text2">
              {t("license.activeDesc")}
            </p>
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
