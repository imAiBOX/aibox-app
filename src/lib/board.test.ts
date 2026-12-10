/**
 * 公告 / 广告位的客户端过滤与解析。
 *
 * 这里的每一条测试都在守同一条底线：**服务端给什么都能渲染，坏数据一律当没有**。
 * 右栏是可选内容位，出错必须是「不显示」，绝不能是「显示一个诡异的盒子」。
 */
import { describe, expect, it, vi } from "vitest";
import {
  CACHE_TTL_MS,
  BOARD_SLOTS,
  RENDERED_SLOTS,
  RETIRED_SLOTS,
  isRenderedSlot,
  boardUrl,
  cacheUsable,
  fetchBoard,
  makeCache,
  normalizeLang,
  parseBoardPayload,
  parseCache,
  parseLede,
  pickBoardItem,
  reportBoardEvent,
  resetImpressionSeen,
  sanitizeLink,
  shouldReportImpression,
  type BoardItem,
} from "./board";
import { BOARD_STALE_MS, shouldRefresh } from "../hooks/useBoard";

const item = (over: Partial<BoardItem> = {}): BoardItem => ({
  id: "a-1",
  kind: "announcement",
  slot: "idle-sidebar",
  title: "Hello",
  body: "",
  imageUrl: null,
  link: null,
  priority: 50,
  weight: 5,
  ...over,
});

describe("槽位", () => {
  it("渲染 4 个「各占一屏」的槽位，退役 2 个与空闲页抢位置的", () => {
    expect(BOARD_SLOTS.length).toBe(6);
    expect([...RENDERED_SLOTS]).toEqual([
      "idle-sidebar",
      "done-footer",
      "settings-foot",
      "manage-top",
    ]);
    // idle-footer / idle-card 和 idle-sidebar 是同一个空闲页 → 同时画就是「一屏三块」
    expect([...RETIRED_SLOTS]).toEqual(["idle-footer", "idle-card"]);
    expect(BOARD_SLOTS.filter((s) => !RENDERED_SLOTS.includes(s))).toEqual([
      "idle-footer",
      "idle-card",
    ]);
  });

  it("退役槽位一律不拉不画（后台打开了也不发请求）", () => {
    for (const slot of RETIRED_SLOTS) expect(isRenderedSlot(slot)).toBe(false);
    for (const slot of RENDERED_SLOTS) expect(isRenderedSlot(slot)).toBe(true);
    expect(isRenderedSlot("nope")).toBe(false);
  });

  it("渲染槽位之间没有重复（一屏最多一块靠槽位不重叠保证）", () => {
    expect(new Set(RENDERED_SLOTS).size).toBe(RENDERED_SLOTS.length);
    expect(new Set(BOARD_SLOTS).size).toBe(BOARD_SLOTS.length);
  });

  it("URL 带槽位与语言，且都做了转义", () => {
    expect(boardUrl("idle-sidebar", "zh-CN")).toBe(
      "https://aibox.im/api/board?slot=idle-sidebar&lang=zh-CN",
    );
    expect(boardUrl("a b", "x&y", "https://e.test/api/board")).toBe(
      "https://e.test/api/board?slot=a%20b&lang=x%26y",
    );
  });
});

describe("语言归一化（与服务端同一套）", () => {
  it("简繁分开，其它取主标签", () => {
    expect(normalizeLang("zh-CN")).toBe("zh");
    expect(normalizeLang("zh-Hans")).toBe("zh");
    expect(normalizeLang("zh-TW")).toBe("zh-tw");
    expect(normalizeLang("zh-Hant-HK")).toBe("zh-tw");
    expect(normalizeLang("pt-BR")).toBe("pt");
    expect(normalizeLang("")).toBe("en");
    expect(normalizeLang(undefined)).toBe("en");
  });
});

describe("外链只认 https", () => {
  it("挡住 javascript / data / file / 无主机名", () => {
    expect(sanitizeLink("javascript:alert(1)")).toBeNull();
    expect(sanitizeLink("data:text/html,<b>x</b>")).toBeNull();
    expect(sanitizeLink("file:///etc/passwd")).toBeNull();
    expect(sanitizeLink("http://aibox.im")).toBeNull();
    expect(sanitizeLink("https://localhost/x")).toBeNull();
    expect(sanitizeLink("   ")).toBeNull();
    expect(sanitizeLink(null)).toBeNull();
  });

  it("正常 https 链接归一化后返回", () => {
    expect(sanitizeLink("https://aibox.im/download/")).toBe("https://aibox.im/download/");
  });
});

describe("响应解析", () => {
  it("公告必须有标题、广告必须能画出东西", () => {
    const got = parseBoardPayload({
      items: [
        { id: "a", kind: "announcement", title: "有标题" },
        { id: "b", kind: "announcement", title: "" },
        { id: "c", kind: "ad", title: "广告", imageUrl: "/api/board-img/k1" },
        { id: "d", kind: "ad", title: "空广告" },
      ],
    });
    expect(got.map((i) => i.id)).toEqual(["a", "c"]);
    // 站内图片路径补成站点绝对地址（WebView 里相对路径不可用）
    expect(got[1].imageUrl).toBe("https://aibox.im/api/board-img/k1");
  });

  it("未知 kind / 缺 id / 非法链接都被丢弃或降级", () => {
    const got = parseBoardPayload({
      items: [
        { id: "x", kind: "sponsored", title: "别的类型" },
        { kind: "announcement", title: "没 id" },
        {
          id: "y",
          kind: "ad",
          title: "广告",
          imageUrl: "https://aibox.im/a.png",
          link: { url: "javascript:alert(1)", label: "点我" },
        },
        "garbage",
        null,
      ],
    });
    expect(got.map((i) => i.id)).toEqual(["y"]);
    expect(got[0].link).toBeNull(); // 危险链接整条丢弃，图片仍然显示
  });

  it("坏响应 → 空数组（= 什么都不显示）", () => {
    expect(parseBoardPayload(null)).toEqual([]);
    expect(parseBoardPayload({})).toEqual([]);
    expect(parseBoardPayload({ items: "nope" })).toEqual([]);
    expect(pickBoardItem([])).toBeNull();
    expect(pickBoardItem(null)).toBeNull();
  });

  it("只取前 3 条（客户端只用第一条）", () => {
    const many = {
      items: Array.from({ length: 10 }, (_, i) => ({
        id: `a-${i}`,
        kind: "announcement",
        title: `t${i}`,
      })),
    };
    expect(parseBoardPayload(many).length).toBe(3);
    expect(pickBoardItem(parseBoardPayload(many))?.id).toBe("a-0");
  });
});

describe("受限 Markdown", () => {
  it("只认加粗 / https 链接 / 换行 / 列表", () => {
    const blocks = parseLede("**重点**来了\n- 第一项\n- [官网](https://aibox.im)");
    expect(blocks.map((b) => b.kind)).toEqual(["p", "li", "li"]);
    expect(blocks[0].inlines[0]).toEqual({ kind: "bold", text: "重点" });
    expect(blocks[2].inlines[0]).toEqual({
      kind: "link",
      text: "官网",
      href: "https://aibox.im/",
    });
  });

  it("危险链接退化成纯文字（不丢内容、不可点）", () => {
    const blocks = parseLede("[点我](javascript:alert(1))");
    expect(blocks[0].inlines.some((i) => i.kind === "link")).toBe(false);
    expect(blocks[0].inlines.map((i) => i.text).join("")).toContain("点我");
  });

  it("HTML 原样当文本（没有注入面）", () => {
    const blocks = parseLede('<img src=x onerror="alert(1)">');
    expect(blocks[0].inlines).toEqual([{ kind: "text", text: '<img src=x onerror="alert(1)">' }]);
  });

  it("空正文 / 超长正文都被收住", () => {
    expect(parseLede("")).toEqual([]);
    expect(parseLede("   \n\n ")).toEqual([]);
    const long = Array.from({ length: 40 }, (_, i) => `line ${i}`).join("\n");
    expect(parseLede(long).length).toBe(12);
  });
});

describe("本地缓存", () => {
  const now = 1_800_000_000_000;

  it("24h 内可用，过期即不显示", () => {
    const c = makeCache("idle-sidebar", "zh", [item()], now);
    expect(cacheUsable(c, "idle-sidebar", "zh", now + 1000)).toBe(true);
    expect(cacheUsable(c, "idle-sidebar", "zh", now + CACHE_TTL_MS + 1)).toBe(false);
  });

  it("槽位/语言不一致就不算可用（别把英文内容画到日文界面）", () => {
    const c = makeCache("idle-sidebar", "en", [item()], now);
    expect(cacheUsable(c, "idle-sidebar", "ja", now)).toBe(false);
    expect(cacheUsable(c, "idle-footer", "en", now)).toBe(false);
    expect(cacheUsable(null, "idle-sidebar", "en", now)).toBe(false);
  });

  it("坏缓存文本 → null", () => {
    expect(parseCache("")).toBeNull();
    expect(parseCache("{oops")).toBeNull();
    expect(parseCache(JSON.stringify({ v: 2, items: [] }))).toBeNull();
    const good = JSON.stringify(makeCache("idle-sidebar", "en", [item()], now));
    expect(parseCache(good)?.items[0].id).toBe("a-1");
  });
});

describe("拉取（失败静默）", () => {
  it("200 + 正常体 → items", async () => {
    const fetchImpl = vi.fn(async () =>
      new Response(JSON.stringify({ items: [{ id: "a", kind: "announcement", title: "t" }] }), {
        status: 200,
      }),
    );
    const items = await fetchBoard("idle-sidebar", "en", fetchImpl as never, "https://e.test/x");
    expect(items?.length).toBe(1);
    expect(fetchImpl).toHaveBeenCalledOnce();
  });

  it("5xx / 网络异常 / 坏 JSON → null（调用方保留现状）", async () => {
    const bad = (async () => new Response("nope", { status: 502 })) as never;
    expect(await fetchBoard("idle-sidebar", "en", bad, "https://e.test/x")).toBeNull();
    const boom = (async () => {
      throw new Error("offline");
    }) as never;
    expect(await fetchBoard("idle-sidebar", "en", boom, "https://e.test/x")).toBeNull();
    const garbled = (async () => new Response("{oops", { status: 200 })) as never;
    expect(await fetchBoard("idle-sidebar", "en", garbled, "https://e.test/x")).toBeNull();
  });
});

describe("刷新时机", () => {
  it("从未拉过 → 该拉；不足 30 分钟 → 不拉；超过 → 拉", () => {
    const now = 1_800_000_000_000;
    expect(shouldRefresh(null, now)).toBe(true);
    expect(shouldRefresh(now - 60_000, now)).toBe(false);
    expect(shouldRefresh(now - BOARD_STALE_MS, now)).toBe(true);
  });
});

describe("匿名计数上报（看到 / 点了）", () => {
  const okResponse = () => new Response(JSON.stringify({ ok: true }), { status: 200 });

  it("只发 itemId + event，且不带 cookie/标识", async () => {
    const fetchImpl = vi.fn(async () => okResponse());
    await expect(reportBoardEvent("a-1", "impression", fetchImpl as unknown as typeof fetch)).resolves.toBe(true);

    expect(fetchImpl).toHaveBeenCalledTimes(1);
    const [url, init] = fetchImpl.mock.calls[0] as unknown as [string, RequestInit];
    expect(url).toBe("https://aibox.im/api/board");
    expect(init.method).toBe("POST");
    expect(init.credentials).toBe("omit");
    expect(JSON.parse(String(init.body))).toEqual({ itemId: "a-1", event: "impression" });
  });

  it("接口报错/网络抛错都只返回 false，绝不抛给界面", async () => {
    const bad = vi.fn(async () => new Response("nope", { status: 500 }));
    await expect(reportBoardEvent("a-1", "click", bad as unknown as typeof fetch)).resolves.toBe(false);

    const throws = vi.fn(async () => {
      throw new Error("offline");
    });
    await expect(reportBoardEvent("a-1", "click", throws as unknown as typeof fetch)).resolves.toBe(false);
  });

  it("itemId 为空根本不发请求", async () => {
    const fetchImpl = vi.fn(async () => okResponse());
    await expect(reportBoardEvent("", "impression", fetchImpl as unknown as typeof fetch)).resolves.toBe(false);
    expect(fetchImpl).not.toHaveBeenCalled();
  });

  it("同一条内容在同一进程内只报一次曝光（重画不重复计数）", () => {
    resetImpressionSeen();
    expect(shouldReportImpression("a-1")).toBe(true);
    expect(shouldReportImpression("a-1")).toBe(false);
    expect(shouldReportImpression("b-2")).toBe(true);
    expect(shouldReportImpression("")).toBe(false);
    resetImpressionSeen();
    expect(shouldReportImpression("a-1")).toBe(true);
  });
});
