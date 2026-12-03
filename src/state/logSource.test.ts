import { describe, expect, it } from "vitest";
import { mergeLogLines } from "./logSource";

/**
 * 数据源契约测试：磁盘任务日志为底、事件缓冲叠加。
 * 回归锚点：旧版只读事件缓冲 → 重启后「查看日志」面板永远空（mac 批4）。
 */
describe("mergeLogLines（日志面板数据源契约）", () => {
  it("磁盘有日志、事件为空（重启后回看）→ 显示磁盘日志，不再为空", () => {
    const disk = ["[t1] download start: …", "[t2] exec install: … → exit 1"];
    expect(mergeLogLines(disk, [])).toEqual(disk);
  });

  it("事件行追加在磁盘行之后（新的在下）", () => {
    const merged = mergeLogLines(["[t1] a"], ["[t2] b", "[t3] c"]);
    expect(merged).toEqual(["[t1] a", "[t2] b", "[t3] c"]);
  });

  it("与磁盘逐字相同的事件行去重（同一行不显示两次）", () => {
    const merged = mergeLogLines(["[t1] a"], ["[t1] a", "[t2] b"]);
    expect(merged).toEqual(["[t1] a", "[t2] b"]);
  });

  it("事件行之间的重复保留（日志里出现两次就是两次）", () => {
    const merged = mergeLogLines([], ["x", "x", "y"]);
    expect(merged).toEqual(["x", "x", "y"]);
  });

  it("两边都空 → 空数组（面板显示空态文案，不报错）", () => {
    expect(mergeLogLines([], [])).toEqual([]);
  });

  it("只在事件里存在的行（如 config written）不会被磁盘行吃掉", () => {
    const merged = mergeLogLines(["[t1] disk only"], ["config written: api_base_url"]);
    expect(merged).toContain("config written: api_base_url");
    expect(merged[0]).toBe("[t1] disk only");
  });
});
