import { describe, expect, it } from "vitest";
import { formatBytes } from "./format";

describe("formatBytes（全仓唯一实现）", () => {
  it("B：整数、无小数", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(1)).toBe("1 B");
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1023)).toBe("1023 B");
  });

  it("KB/MB/GB 边界：1024 进一级，一位小数", () => {
    expect(formatBytes(1024)).toBe("1.0 KB");
    expect(formatBytes(2048)).toBe("2.0 KB");
    expect(formatBytes(1024 * 1024 - 1)).toBe("1024.0 KB");
    expect(formatBytes(1024 * 1024)).toBe("1.0 MB");
    expect(formatBytes(5 * 1024 * 1024)).toBe("5.0 MB");
    expect(formatBytes(3 * 1024 * 1024 * 1024)).toBe("3.0 GB");
    expect(formatBytes(1.2 * 1024 * 1024 * 1024)).toBe("1.2 GB");
  });

  it("超过 GB 仍用 GB（不引入 TB 单位）", () => {
    expect(formatBytes(2 * 1024 * 1024 * 1024 * 1024)).toBe("2048.0 GB");
  });

  it("防御：负数 / NaN / Infinity → 0 B", () => {
    expect(formatBytes(-1)).toBe("0 B");
    expect(formatBytes(-1024 * 1024)).toBe("0 B");
    expect(formatBytes(Number.NaN)).toBe("0 B");
    expect(formatBytes(Number.POSITIVE_INFINITY)).toBe("0 B");
  });
});

describe("formatBytes 单一实现（回归：两处各自实现导致 2.0 / 2.00 不一致）", () => {
  it("还原流程与下载进度的 formatBytes 指向同一实现", async () => {
    const { formatBytes: fromRestore } = await import("../state/restore");
    const { formatBytes: fromHook } = await import("../hooks/useDownloadProgress");
    expect(fromRestore).toBe(formatBytes);
    expect(fromHook).toBe(formatBytes);
  });

  it("两个模块都不再自带实现（源码钉子：出现 `export function formatBytes` 即失败）", () => {
    // 用 Vite 的 ?raw 导入（不依赖 node 类型声明）
    const sources = import.meta.glob<string>(
      ["../hooks/useDownloadProgress.ts", "../state/restore.ts"],
      { query: "?raw", eager: true, import: "default" },
    );
    expect(Object.keys(sources)).toHaveLength(2);
    for (const [file, src] of Object.entries(sources)) {
      expect(`${file}:${/export function formatBytes/.test(src)}`).toBe(`${file}:false`);
      expect(src).toMatch(/lib\/format/);
    }
  });
});
