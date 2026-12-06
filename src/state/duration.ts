/**
 * 时长 → 人话（纯函数：只算 i18n key + 参数，翻译由调用方 `t()` 决定）。
 *
 * **为什么单独抽**：旧版把「秒 / 分」直接硬编在 `formatEta` / `formatElapsed` 里，
 * 英文界面于是出现「Still working (running for 45 秒)」「about 1 分 20 秒 left」——
 * 一半中文一半英文，用户读不懂单位。
 */
export interface DurationLabel {
  /** i18n key（`dur.sec` / `dur.min` / `dur.minSec`） */
  key: string;
  /** 插值参数（`n` = 秒或分；`m`/`s` = 分与秒） */
  params: Record<string, number>;
}

/**
 * 秒数 → 人话时长。
 *
 * - `null` / 非有限数 / 负数 → `null`（调用方据此不渲染，绝不显示 `NaN`）
 * - < 60 秒 → ``dur.sec``（英文 45s / 中文 45 秒）
 * - 整分 → ``dur.min``（2 min / 2 分）
 * - 其余 → ``dur.minSec``（1 min 20 s / 1 分 20 秒）
 */
export function formatDuration(sec: number | null | undefined): DurationLabel | null {
  if (sec === null || sec === undefined || !Number.isFinite(sec) || sec < 0) return null;
  const total = Math.round(sec);
  if (total < 60) return { key: "dur.sec", params: { n: total } };
  const m = Math.floor(total / 60);
  const s = total % 60;
  return s === 0
    ? { key: "dur.min", params: { n: m } }
    : { key: "dur.minSec", params: { m, s } };
}
