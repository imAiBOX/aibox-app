/**
 * 升级前安全闸门（2026-12-09，G2）。
 *
 * 背景：We 的安装脚本是「重建式」的——先 `rm -rf` 目标目录再解包。升级会先按
 * registry `maintenance.dataPaths` 备份用户数据，但如果**脚本删的目录没被 dataPaths 覆盖**，
 * 备份会「成功」（复制的是别处），用户的聊天记录/模型照样被删。
 *
 * 真机证据（2026-12-09）：`sillytavern` 的 dataPaths 写的是
 * `~/Library/Application Support/SillyTavern`，而脚本删的是 `~/SillyTavern`
 * （聊天记录就在里面）→ 升级 = 静默丢聊天记录。
 *
 * 所以这里做**运行期**兜底（registry CI 也有同规则的静态测试，双保险）：
 * 命中「脚本删了、备份没覆盖」→ 拦下升级，告诉用户先手动备份哪个目录。
 *
 * 纯函数，无 IO，规则可单测。
 */

/** 明确「不可能是用户资产」的路径前缀（AiBOX 自家缓存/系统临时目录）。 */
const SAFE_PREFIX = [/^\.aibox(\/|$)/, /^AppData\/Local\/Temp(\/|$)/, /^tmp(\/|$)/];

const HOME_DELETE = [
  /rm\s+-rf\s+["']?\$(?:\{HOME\}|HOME)\/([^"'\s;&|]+)/g,
  /rm\s+-rf\s+["']?~\/([^"'\s;&|]+)/g,
  /Remove-Item[^;|]*?\$env:USERPROFILE\\([^"';|\s}]+)/g,
];

/** registry 文档里我们关心的最小形状（不引入完整类型依赖）。 */
export interface RegistryDocLike {
  packages?: {
    id?: string;
    platforms?: string[];
    install?: { args?: unknown[] };
  }[];
  maintenance?: { dataPaths?: string[] };
  /**
   * 顶层 dataPaths：多数应用没有，个别应用写成了 `{}`/字符串（2026-12-10 真机踩到
   * `sillytavern` 写成 `{}`）。这里按 unknown 收，读之前一律过 `asList`。
   */
  dataPaths?: unknown;
}

/**
 * 把「应该是数组」的字段安全读成数组。
 *
 * 为什么不用 `?? []`：那只挡 null/undefined。registry 是外部数据，`{}`、`"x"`、`123`
 * 都会让展开/迭代抛 TypeError —— 而调用方（S8Manage 的逐应用 try/catch）会把它吞掉，
 * 结果是 **G1 说明卡静默不弹、直接进重装流程**（2026-12-10 真机：`sillytavern` 的
 * `dataPaths: {}` 正是这样绕过 G1/G2 的）。安全闸门不许因为一条脏数据 fail-open。
 */
function asList<T = unknown>(value: unknown): T[] {
  return Array.isArray(value) ? (value as T[]) : [];
}

/** dataPaths → 相对用户家目录的路径段（`~/a/b` → `a/b`）。 */
export function homeRelativeDataPaths(doc: RegistryDocLike | null | undefined): string[] {
  const raw = [...asList<string>(doc?.maintenance?.dataPaths), ...asList<string>(doc?.dataPaths)];
  return raw
    .filter((p): p is string => typeof p === "string")
    .map((p) => p.trim())
    .map((p) => {
      if (p.startsWith("~/")) return p.slice(2);
      if (p.startsWith("$HOME/")) return p.slice(6);
      if (p.startsWith("%USERPROFILE%\\")) return p.slice("%USERPROFILE%\\".length).replaceAll("\\", "/");
      return p;
    })
    .map((p) => p.replace(/\/+$/, ""))
    .filter(Boolean);
}

/** 某个安装包里会被删掉、且位于用户家目录下的路径（相对家目录）。 */
export function homeDeletes(pkg: { install?: { args?: unknown[] } } | null | undefined): string[] {
  const blob = asList(pkg?.install?.args)
    .map((a) => String(a))
    .join(" ");
  const out = new Set<string>();
  for (const re of HOME_DELETE) {
    for (const m of blob.matchAll(re)) {
      const p = (m[1] ?? "").replaceAll("\\", "/").replace(/\/+$/, "");
      if (!p || p.startsWith("$")) continue;
      if (SAFE_PREFIX.some((s) => s.test(p))) continue;
      out.add(p);
    }
  }
  return [...out];
}

/** 删除目录是否被 dataPaths 覆盖（按路径段比较，两个方向的父子都算覆盖）。 */
export function coveredByDataPaths(target: string, dataPaths: readonly string[]): boolean {
  const b = target.replace(/\/+$/, "");
  return dataPaths.some((dp) => {
    const a = dp.replace(/\/+$/, "");
    return a === b || b.startsWith(`${a}/`) || a.startsWith(`${b}/`);
  });
}

export interface UpgradeSafety {
  safe: boolean;
  /** 脚本会删、但备份覆盖不到的目录（相对家目录）；非空即拦截。 */
  unsafePaths: string[];
  /** 本次升级**会重建**的用户目录（相对家目录；已被备份覆盖的那些）。空 = 没什么可丢的。 */
  rebuildPaths: string[];
}

/**
 * 判定这次升级安不安全。
 *
 * @param platform 本机平台（`Windows` / `macOS`，大小写不敏感；缺省则检查全部包 —— 宁严不宽）
 */
export function upgradeSafety(doc: RegistryDocLike | null | undefined, platform?: string): UpgradeSafety {
  const dp = homeRelativeDataPaths(doc);
  const want = (platform ?? "").trim().toLowerCase();
  const unsafe = new Set<string>();
  const rebuild = new Set<string>();
  for (const pkg of asList<NonNullable<RegistryDocLike["packages"]>[number]>(doc?.packages)) {
    const plats = asList<string>(pkg?.platforms).map((p) => String(p).toLowerCase());
    if (want && plats.length > 0 && !plats.includes(want)) continue;
    for (const target of homeDeletes(pkg)) {
      if (coveredByDataPaths(target, dp)) rebuild.add(target);
      else unsafe.add(target);
    }
  }
  return { safe: unsafe.size === 0, unsafePaths: [...unsafe], rebuildPaths: [...rebuild] };
}
