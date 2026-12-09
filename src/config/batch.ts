/**
 * 批量「一个 key 通吃」——**纯逻辑**（可单测；UI 在 components/KeyBatchPanel.tsx）。
 *
 * 为什么单独抽出来：批量写入要处理三件事，逻辑不能埋在组件里：
 * 1. **哪些应用能自动写**（同向导和 MCP 的平台配置规则）
 * 2. **逐个写入、逐个回执**（一个失败不能影响其他；每个应用独立备份）
 * 3. **如实呈现失败原因**（不可写 / 写入失败 / 找不到条目 → 三种不同的话）
 */

import { CONFIG_PROVIDERS, configCapability } from "./config-capability-v1";

/**
 * 批量面板服务商 chip 列表（展示顺序）。
 *
 * - **TokensHubs 排第一**（产品拍板 2026-12-03：凡出现 openrouter 的服务商展示位必有 TokensHubs 且第一）。
 * - 其余来自 CONFIG_PROVIDERS（config-capability-v1 的自动写入白名单）。
 *   同步点：该文件 vendored 至 aibox-site/functions/_lib（scripts/check-config-capability.mjs 校验两侧一致），
 *   且与 Rust crates/aibox-core/src/config.rs 的 select_template 白名单对应——改一处须三处同步。
 * - registry 侧同步点：index.json 各条目 `keyProviders` 头部已插入 "TokensHubs"
 *   （aibox-registry，与本列表共同构成「一个 key 通吃」的单一事实）。
 * - 注意：TokensHubs **无写入模板**（registry modelProviders 无条目、Rust 白名单不含）
 *   → 选中时永远不能自动写入，buildCandidates 判为 manual/unavailable（见下）。
 */
export const BATCH_PROVIDERS = ["TokensHubs", ...CONFIG_PROVIDERS] as const;

export type BatchProvider = (typeof BATCH_PROVIDERS)[number];

/** 一个候选应用（已装 + registry 元数据）。 */
export interface BatchCandidate {
  appId: string;
  name: string;
  /** 该应用对这个 provider 能否自动写入 */
  writable: boolean;
  /** 不可写的原因码（给人看的文案在 UI 层映射） */
  reason?: "notSupported" | "unknown";
}

/** 批量写入的一条回执（逐应用）。 */
export interface BatchReceipt {
  appId: string;
  name: string;
  ok: boolean;
  /** 人话错误键（i18n key） */
  errorKey?: string;
  /** 机器可读错误码 */
  errorCode?: string;
  /** 成功时的备份路径（用户可回滚） */
  backupPath?: string;
}

/** 把「已装列表 + registry 元数据」整理成候选列表（可写排前面）。
 *
 * @param keyHub registry index 每条目的 keyProviders（app id → 服务商列表；SSOT = registry index.json）。
 *   仅 TokensHubs 支持性判定用；缺省（离线拉不到 index）→ 一律「尚未核实」，不假装支持。
 */
export function buildCandidates(
  installed: { appId: string; name?: string }[],
  profiles: Record<string, unknown>,
  provider: string,
  platform: string | undefined,
  keyHub?: Record<string, string[] | undefined>,
): BatchCandidate[] {
  const list = installed.map((it) => {
    // TokensHubs：registry keyProviders 声明了 key 可用，但**没有写入模板**
    // （app.json modelProviders 无条目 → configCapability 必为 unavailable；Rust select_template 白名单也不含）。
    // 故永不 assisted：支持该 key 的应用 → manual（需手动配置 + 教程链接）；不支持/无数据 → unavailable（尚未核实）。
    const capability =
      provider === "TokensHubs"
        ? keyHub?.[it.appId]?.includes("TokensHubs")
          ? "manual"
          : "unavailable"
        : configCapability(profiles[it.appId], it.appId, provider, platform);
    const writable = capability === "assisted";
    const reason: BatchCandidate["reason"] = capability === "unavailable" ? "unknown" : capability === "manual" ? "notSupported" : undefined;
    return {
      appId: it.appId,
      name: it.name ?? it.appId,
      writable,
      ...(reason ? { reason } : {}),
    };
  });
  return list.sort((a, b) => Number(b.writable) - Number(a.writable) || a.appId.localeCompare(b.appId));
}

/** 只保留被勾选且可写的应用（不可写的**不写**，也不假装写）。 */
export function writableSelected(candidates: BatchCandidate[], selected: string[]): BatchCandidate[] {
  const set = new Set(selected);
  return candidates.filter((c) => c.writable && set.has(c.appId));
}

/**
 * 批量结果汇总。
 *
 * `reasons` = 失败里出现的不同人话错误键（去重、保序）。
 * 为什么带出来：只写「失败 1 个」用户不知道该改什么；把「原文件读不懂」「写入失败」
 * 这类真实原因直接摆出来，才知道下一步是修文件还是重试（真机 P2）。
 */
export function summarize(receipts: BatchReceipt[]): {
  ok: number;
  failed: number;
  total: number;
  reasons: string[];
} {
  const ok = receipts.filter((r) => r.ok).length;
  const reasons: string[] = [];
  for (const r of receipts) {
    if (!r.ok && r.errorKey && !reasons.includes(r.errorKey)) reasons.push(r.errorKey);
  }
  return { ok, failed: receipts.length - ok, total: receipts.length, reasons };
}

/** key 是否符合该 provider 的格式（registry `keyFormat` 正则；缺席 → 只要求非空）。 */
export function keyOk(key: string, keyFormat?: string): boolean {
  const k = key.trim();
  if (!k) return false;
  if (!keyFormat) return true;
  try {
    return new RegExp(keyFormat).test(k);
  } catch {
    return true; // 正则坏掉 → 不拦用户（后端仍会校验）
  }
}
