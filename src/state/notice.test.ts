/**
 * 消息中心纯逻辑：解析、去重、轮询抖动、每日一次上报、紧急只弹一次。
 *
 * 这里钉的是**产品契约**（不是实现细节）：脏数据丢弃、同一条只打扰一次、
 * 抖动区间、上报频率。任何一条坏了，用户那边就变成「收不到 / 被骚扰 / 打爆服务端」。
 */
import { describe, expect, it } from "vitest";
import {
  EMPTY_NOTICE_LOCAL,
  NOTICE_HIDDEN_MS,
  NOTICE_REPORT_INTERVAL_MS,
  NOTICE_REPORT_MAX,
  NOTICE_VISIBLE_MS,
  badgeText,
  bodyLink,
  formatTime,
  groupByCategory,
  markAllRead,
  markRead,
  markSeen,
  normalizeNoticeLocal,
  notifyCandidates,
  parseEnvelope,
  pickUrgentBanner,
  pollIntervalMs,
  reportPayload,
  touchFetch,
  unreadCount,
  type NoticeItem,
  type NoticeLocal,
} from "./notice";

const DEVICE = "9f3b2c1a4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7f8";

function item(over: Partial<NoticeItem> & { id: string }): NoticeItem {
  return {
    id: over.id,
    title: over.title ?? `标题 ${over.id}`,
    body: over.body ?? "正文",
    category: over.category ?? "announcement",
    urgent: over.urgent ?? false,
    pinned: over.pinned ?? false,
    startsAt: over.startsAt ?? 1_800_000_000_000,
    endsAt: over.endsAt ?? 0,
    personal: over.personal ?? false,
  };
}

/** 干净的本地状态（每个用例独立，避免互相污染） */
function local(over: Partial<NoticeLocal> = {}): NoticeLocal {
  return { ...EMPTY_NOTICE_LOCAL, ...over };
}

describe("出参解析（脏数据只丢弃、绝不抛）", () => {
  it("不是 v=1 的信封 → null（调用方保留旧列表，而不是清空）", () => {
    expect(parseEnvelope(null)).toBeNull();
    expect(parseEnvelope(undefined)).toBeNull();
    expect(parseEnvelope("nope")).toBeNull();
    expect(parseEnvelope([])).toBeNull();
    expect(parseEnvelope({ v: 2, items: [], now: 1 })).toBeNull();
    expect(parseEnvelope({ items: [], now: 1 })).toBeNull();
  });

  it("空列表是合法的（= 真的没有消息）", () => {
    const env = parseEnvelope({ v: 1, items: [], now: 123 });
    expect(env).toEqual({ v: 1, items: [], now: 123 });
  });

  it("脏条目逐条丢弃：没 id / id 超长 / 没标题 / 不是对象", () => {
    const env = parseEnvelope({
      v: 1,
      now: 1,
      items: [
        { id: "ok", title: "好的一条" },
        { id: "", title: "空 id" },
        { title: "没有 id" },
        { id: "x".repeat(65), title: "id 超长" },
        { id: "notitle", title: "   " },
        null,
        42,
        "字符串",
        ["数组也算脏"],
      ],
    });
    expect(env?.items.map((i) => i.id)).toEqual(["ok"]);
  });

  it("缺省字段走保守值：分类回落 announcement、时间 0、布尔只认 true/1", () => {
    const env = parseEnvelope({
      v: 1,
      now: 1,
      items: [{ id: "a", title: "t", urgent: "yes", pinned: 1, personal: true }],
    });
    expect(env?.items[0]).toMatchObject({
      category: "announcement",
      urgent: false, // 字符串 "yes" 不算紧急（宁可少弹，也不要被脏数据骗）
      pinned: true,
      personal: true,
      startsAt: 0,
      endsAt: 0,
    });
  });

  it("正文超长 → 截断保留（不整条丢弃，界面还能看）", () => {
    const env = parseEnvelope({ v: 1, now: 1, items: [{ id: "a", title: "t", body: "x".repeat(5000) }] });
    expect(env?.items[0].body.length).toBe(2000);
  });

  it("同一 id 重复出现只留第一条（代理/重放不该出现两行）", () => {
    const env = parseEnvelope({
      v: 1,
      now: 1,
      items: [
        { id: "dup", title: "第一条" },
        { id: "dup", title: "第二条" },
      ],
    });
    expect(env?.items).toHaveLength(1);
    expect(env?.items[0].title).toBe("第一条");
  });
});

describe("本地状态（存储读回）", () => {
  it("坏形状 → 默认值（已读记录坏了最多再打扰一次，不该崩）", () => {
    expect(normalizeNoticeLocal(null)).toEqual(EMPTY_NOTICE_LOCAL);
    expect(normalizeNoticeLocal("x")).toEqual(EMPTY_NOTICE_LOCAL);
    expect(normalizeNoticeLocal({ read: [], seen: "no" })).toEqual(EMPTY_NOTICE_LOCAL);
  });

  it("只保留合法的时间戳（0/负数/非数字丢弃）", () => {
    const l = normalizeNoticeLocal({
      read: { a: 1, b: 0, c: -5, d: "x" },
      seen: { ok: 2 },
      lastReportAt: 0,
      lastFetchAt: 7,
      etag: '"n1-abc"',
    });
    expect(l.read).toEqual({ a: 1 });
    expect(l.seen).toEqual({ ok: 2 });
    expect(l.lastReportAt).toBe(0);
    expect(l.lastFetchAt).toBe(7);
    expect(l.etag).toBe('"n1-abc"');
  });
});

describe("未读 / 已读", () => {
  const items = [item({ id: "a" }), item({ id: "b" }), item({ id: "c" })];

  it("未读数 = 没进 read 的条数", () => {
    expect(unreadCount(items, local())).toBe(3);
    expect(unreadCount(items, local({ read: { a: 1 } }))).toBe(2);
    expect(unreadCount([], local())).toBe(0);
  });

  it("markRead 是纯函数：不改入参，重复标记不覆盖首次时间", () => {
    const before = local();
    const after = markRead(before, ["a", "a"], 100);
    expect(before.read).toEqual({});
    expect(after.read).toEqual({ a: 100 });
    expect(markRead(after, ["a"], 200).read).toEqual({ a: 100 });
  });

  it("markAllRead 只标当前列表里的（历史 id 不无限增长）", () => {
    const after = markAllRead(local({ read: { old: 1 } }), items, 500);
    expect(after.read).toEqual({ old: 1, a: 500, b: 500, c: 500 });
  });

  it("markSeen 同理；空数组原样返回", () => {
    const l = local();
    expect(markSeen(l, [], 1)).toBe(l);
    expect(markSeen(l, ["a"], 10).seen).toEqual({ a: 10 });
  });
});

describe("分类 tab（含计数）", () => {
  it("按首次出现顺序分组，各自统计未读", () => {
    const items = [
      item({ id: "r1", category: "release" }),
      item({ id: "a1", category: "announcement" }),
      item({ id: "r2", category: "release" }),
    ];
    const groups = groupByCategory(items, local({ read: { r1: 1 } }));
    expect(groups).toEqual([
      { category: "release", total: 2, unread: 1 },
      { category: "announcement", total: 1, unread: 1 },
    ]);
  });

  it("没有消息 → 空数组（界面显示空态，不画空 tab）", () => {
    expect(groupByCategory([], local())).toEqual([]);
  });
});

describe("轮询间隔（可见 5 分钟 / 隐藏 60 分钟，±20% 抖动）", () => {
  it("抖动区间必须被单测钉死（rand=0 → 下界，rand=1 → 上界）", () => {
    expect(pollIntervalMs(true, 0)).toBe(Math.round(NOTICE_VISIBLE_MS * 0.8));
    expect(pollIntervalMs(true, 1)).toBe(Math.round(NOTICE_VISIBLE_MS * 1.2));
    expect(pollIntervalMs(false, 0)).toBe(Math.round(NOTICE_HIDDEN_MS * 0.8));
    expect(pollIntervalMs(false, 1)).toBe(Math.round(NOTICE_HIDDEN_MS * 1.2));
  });

  it("rand=0.5 → 就是标称值（5 分钟 / 60 分钟）", () => {
    expect(pollIntervalMs(true, 0.5)).toBe(NOTICE_VISIBLE_MS);
    expect(pollIntervalMs(false, 0.5)).toBe(NOTICE_HIDDEN_MS);
  });

  it("任何 rand 都落在 ±20% 内（夹紧脏值，绝不出负数 → 不会变成死循环）", () => {
    for (const r of [-1, 0, 0.13, 0.5, 0.97, 1, 2, Number.NaN, Number.POSITIVE_INFINITY]) {
      const v = pollIntervalMs(true, r);
      expect(v).toBeGreaterThanOrEqual(NOTICE_VISIBLE_MS * 0.8);
      expect(v).toBeLessThanOrEqual(NOTICE_VISIBLE_MS * 1.2);
      expect(Number.isFinite(v)).toBe(true);
      expect(v).toBeGreaterThan(0);
    }
  });

  it("默认参数（Math.random）也在区间内", () => {
    for (let i = 0; i < 50; i += 1) {
      const v = pollIntervalMs(false);
      expect(v).toBeGreaterThanOrEqual(NOTICE_HIDDEN_MS * 0.8);
      expect(v).toBeLessThanOrEqual(NOTICE_HIDDEN_MS * 1.2);
    }
  });
});

describe("通知候选（同一条只打扰一次）", () => {
  it("seen 里的不选；按「紧急 → 最新」排序", () => {
    const items = [
      item({ id: "old", startsAt: 100 }),
      item({ id: "new", startsAt: 300 }),
      item({ id: "urgent", startsAt: 200, urgent: true }),
    ];
    expect(notifyCandidates(items, local()).map((i) => i.id)).toEqual(["urgent", "new", "old"]);
    expect(notifyCandidates(items, local({ seen: { urgent: 1 } })).map((i) => i.id)).toEqual([
      "new",
      "old",
    ]);
  });

  it("全部弹过 → 空（5 分钟轮询不会变骚扰）", () => {
    expect(notifyCandidates([item({ id: "a" })], local({ seen: { a: 1 } }))).toEqual([]);
  });
});

describe("紧急弹层（未读 + 紧急 + 没弹过）", () => {
  it("未读的紧急公告 → 弹", () => {
    expect(pickUrgentBanner([item({ id: "u", urgent: true })], local())?.id).toBe("u");
  });

  it("同一条只弹一次：seen 里有了就不弹", () => {
    expect(pickUrgentBanner([item({ id: "u", urgent: true })], local({ seen: { u: 1 } }))).toBeNull();
  });

  it("已读的不弹（用户已经在列表里点开过）", () => {
    expect(pickUrgentBanner([item({ id: "u", urgent: true })], local({ read: { u: 1 } }))).toBeNull();
  });

  it("普通公告永远不弹层（只有紧急才抢屏幕）", () => {
    expect(pickUrgentBanner([item({ id: "n" })], local())).toBeNull();
  });

  it("多条紧急 → 只取排序后的第一条（一次弹三层没人会读第二条）", () => {
    const items = [
      item({ id: "u1", urgent: true, startsAt: 200 }),
      item({ id: "u2", urgent: true, startsAt: 100 }),
    ];
    expect(pickUrgentBanner(items, local())?.id).toBe("u1");
  });
});

describe("已读上报（每天最多一次，≤50 条，未读优先）", () => {
  const now = 1_800_000_000_000;

  it("没有 deviceHash / 没有条目 → null（没身份的上报服务端会直接拒）", () => {
    expect(reportPayload("", local(), [item({ id: "a" })], now)).toBeNull();
    expect(reportPayload("  ", local(), [item({ id: "a" })], now)).toBeNull();
    expect(reportPayload(DEVICE, local(), [], now)).toBeNull();
  });

  it("24 小时内只报一次（第二次 → null）", () => {
    const report = reportPayload(DEVICE, local(), [item({ id: "a" })], now);
    expect(report).not.toBeNull();
    const after = { ...local(), lastReportAt: now };
    expect(reportPayload(DEVICE, after, [item({ id: "b" })], now + 60_000)).toBeNull();
    // 过了门就可以再报
    expect(
      reportPayload(DEVICE, after, [item({ id: "b" })], now + NOTICE_REPORT_INTERVAL_MS + 1),
    ).not.toBeNull();
  });

  it("deviceHash 归一成小写（与后台查询同口径）", () => {
    const report = reportPayload(DEVICE.toUpperCase(), local(), [item({ id: "a" })], now);
    expect(report?.deviceHash).toBe(DEVICE);
  });

  it("超过 50 条 → 截断，且**未读的优先进包**", () => {
    const items = Array.from({ length: 60 }, (_, i) => item({ id: `m${i}`, startsAt: 1000 + i }));
    const read: Record<string, number> = {};
    // 后 30 条已读（id 越大越新）
    for (let i = 30; i < 60; i += 1) read[`m${i}`] = 1;
    const report = reportPayload(DEVICE, local({ read }), items, now);
    expect(report?.items).toHaveLength(NOTICE_REPORT_MAX);
    const unreadInReport = report!.items.filter((i) => !i.read).length;
    // 未读正好 30 条，必须全部进包（先报没读过的）
    expect(unreadInReport).toBe(30);
    expect(report!.items.slice(0, 30).every((i) => !i.read)).toBe(true);
  });

  it("read 字段是布尔（服务端 `read === true` 才算已读）", () => {
    const report = reportPayload(DEVICE, local({ read: { a: 5 } }), [item({ id: "a" }), item({ id: "b" })], now);
    expect(report?.items).toEqual([
      { id: "b", read: false },
      { id: "a", read: true },
    ]);
  });
});

describe("展示辅助", () => {
  it("touchFetch：成功时带新 ETag，失败时保留旧 ETag（下次还能 304）", () => {
    const l = local({ etag: '"old"' });
    expect(touchFetch(l, 10, '"new"')).toEqual({ ...l, lastFetchAt: 10, etag: '"new"' });
    expect(touchFetch(l, 10, null)).toEqual({ ...l, lastFetchAt: 10, etag: '"old"' });
  });

  it("bodyLink：只在整条是一个 http(s) 链接时才给按钮", () => {
    expect(bodyLink("https://aibox.im/notice/1")).toBe("https://aibox.im/notice/1");
    expect(bodyLink("详见 https://aibox.im")).toBeNull();
    expect(bodyLink("javascript:alert(1)")).toBeNull();
    expect(bodyLink("")).toBeNull();
    expect(bodyLink(null)).toBeNull();
  });

  it("badgeText：0 → 空串，≥99 → 99+（不把角标撑成四位数）", () => {
    expect(badgeText(0)).toBe("");
    expect(badgeText(-3)).toBe("");
    expect(badgeText(1)).toBe("1");
    expect(badgeText(98)).toBe("98");
    expect(badgeText(99)).toBe("99+");
    expect(badgeText(1000)).toBe("99+");
    expect(badgeText(Number.NaN)).toBe("");
  });

  it("formatTime：坏值 → 空串，不抛", () => {
    expect(formatTime(0, "en")).toBe("");
    expect(formatTime(1_800_000_000_000, "en")).not.toBe("");
  });
});
