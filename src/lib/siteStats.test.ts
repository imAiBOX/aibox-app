/**
 * siteStats 单测：安装上报（payload/超时/静默/mock 跳过）+ 全网计数解析（形状容错）。
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import { fetchGlobalStats, parseGlobalStats, reportInstall, STATS_ENDPOINT } from "./siteStats";

const ok = (body?: unknown): Response =>
  new Response(body === undefined ? null : JSON.stringify(body), { status: 200 });

describe("reportInstall", () => {
  afterEach(() => {
    vi.unstubAllEnvs();
    vi.unstubAllGlobals();
  });

  it("POSTs only {appId,event:'install'} to the aibox.im endpoint", async () => {
    const fetchImpl = vi.fn(async () => ok());
    const done = await reportInstall("openclaw", { fetchImpl });
    expect(done).toBe(true);
    expect(fetchImpl).toHaveBeenCalledTimes(1); // 不重试
    const [url, init] = fetchImpl.mock.calls[0] as unknown as [string, RequestInit];
    expect(url).toBe(STATS_ENDPOINT);
    expect(url.startsWith("https://aibox.im/")).toBe(true);
    expect(init.method).toBe("POST");
    // 零 PII：body 只有两个字段
    expect(JSON.parse(String(init.body))).toEqual({ appId: "openclaw", event: "install" });
  });

  it("returns false silently on network error (no throw, no retry)", async () => {
    const fetchImpl = vi.fn(async () => {
      throw new Error("offline");
    });
    await expect(reportInstall("ollama", { fetchImpl })).resolves.toBe(false);
    expect(fetchImpl).toHaveBeenCalledTimes(1);
  });

  it("aborts and returns false after the timeout", async () => {
    const fetchImpl = vi.fn(
      (_url: string, init?: RequestInit) =>
        new Promise<Response>((_resolve, reject) => {
          init?.signal?.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")));
        }),
    );
    await expect(reportInstall("aider", { fetchImpl, timeoutMs: 20 })).resolves.toBe(false);
    expect(fetchImpl).toHaveBeenCalledTimes(1);
  });

  it("skips entirely in mock mode (no network call)", async () => {
    vi.stubEnv("VITE_AIBOX_MOCK", "1");
    const fetchImpl = vi.fn(async () => ok());
    await expect(reportInstall("openclaw", { fetchImpl })).resolves.toBe(false);
    expect(fetchImpl).not.toHaveBeenCalled();
  });

  it("rejects empty appId without calling the network", async () => {
    const fetchImpl = vi.fn(async () => ok());
    await expect(reportInstall("", { fetchImpl })).resolves.toBe(false);
    expect(fetchImpl).not.toHaveBeenCalled();
  });
});

describe("parseGlobalStats / fetchGlobalStats", () => {
  afterEach(() => {
    vi.unstubAllEnvs();
    vi.unstubAllGlobals();
  });

  it("parses {counts,downloads,installs} into typed maps", () => {
    const parsed = parseGlobalStats({
      counts: { openclaw: 12 },
      downloads: { openclaw: 3 },
      installs: { openclaw: 1, bad: -1, weird: "x" },
    });
    expect(parsed).toEqual({
      views: { openclaw: 12 },
      downloads: { openclaw: 3 },
      installs: { openclaw: 1 }, // 脏值被丢弃
    });
  });

  it("returns null for wrong shapes (UI shows 暂无统计, never fake zeros)", () => {
    expect(parseGlobalStats(null)).toBeNull();
    expect(parseGlobalStats("junk")).toBeNull();
    expect(parseGlobalStats({ downloads: {} })).toBeNull(); // 缺 counts
  });

  it("fetchGlobalStats returns parsed data on 200", async () => {
    const fetchImpl = vi.fn(async () => ok({ counts: { jan: 7 }, downloads: {}, installs: { jan: 2 } }));
    await expect(fetchGlobalStats({ fetchImpl })).resolves.toEqual({
      views: { jan: 7 },
      downloads: {},
      installs: { jan: 2 },
    });
  });

  it("fetchGlobalStats returns null on HTTP error, network error, and in mock mode", async () => {
    await expect(
      fetchGlobalStats({ fetchImpl: async () => new Response(null, { status: 500 }) }),
    ).resolves.toBeNull();
    await expect(
      fetchGlobalStats({
        fetchImpl: async () => {
          throw new Error("offline");
        },
      }),
    ).resolves.toBeNull();
    vi.stubEnv("VITE_AIBOX_MOCK", "1");
    const fetchImpl = vi.fn(async () => ok({ counts: {} }));
    await expect(fetchGlobalStats({ fetchImpl })).resolves.toBeNull();
    expect(fetchImpl).not.toHaveBeenCalled();
  });
});
