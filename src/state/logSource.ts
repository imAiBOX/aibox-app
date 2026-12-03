/**
 * 「查看日志」面板的数据源契约（锁在这里，改数据源必改测试）。
 *
 * **真源 = 磁盘任务日志**（`~/.aibox/logs/<app>/<date>-<task>.log`，由 Rust
 * `tasklog` 落盘、`task_log_read` 读回）——它跨会话、跨重启都在，且带 UTC 时间戳。
 * `log_line` 事件环形缓冲只是**叠加层**：本会话新发生的行（配置写入、诊断导出等
 * 不落盘任务日志的事件也在这里）。
 *
 * 旧版只读事件缓冲 → 装完重启后再点「查看日志」永远是空的（mac 批4 实锤）。
 *
 * 合并规则：
 * 1. 磁盘行在前（按时间序、带时间戳），本会话新增行追加在后；
 * 2. 与磁盘**逐字相同**的事件行去重（同一行既落盘又推了事件 → 只显示一次）；
 * 3. 事件行之间的重复**保留**（真实日志里同一句话出现两次就是两次）。
 */
export function mergeLogLines(disk: string[], live: string[]): string[] {
  const inDisk = new Set(disk);
  return [...disk, ...live.filter((line) => !inDisk.has(line))];
}
