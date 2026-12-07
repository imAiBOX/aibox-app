/**
 * 人话格式化（纯函数，无 i18n 依赖）。
 *
 * **为什么集中在这里**：`formatBytes` 曾在 `hooks/useDownloadProgress.ts` 与
 * `state/restore.ts` 各有一份，同一个 2 MiB 会显示成 `2.0 MB` 和 `2.00 MB`
 * —— 用户在下载进度和还原计划里看到两种精度，看起来像两个不同的数值。
 * 统一保留**一位小数**（可读性优先，不追求精确到字节）。
 */

/** 字节数 → 人话（`512 B` / `2.0 KB` / `3.0 MB` / `1.2 GB`） */
export function formatBytes(bytes: number): string {
  // 防御：负数/NaN/Infinity 一律按 0 处理（绝不显示 `NaN B`）
  const n = Number.isFinite(bytes) && bytes > 0 ? bytes : 0;
  const units = ["B", "KB", "MB", "GB"] as const;
  let v = n;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v.toFixed(i === 0 ? 0 : 1)} ${units[i]}`;
}
