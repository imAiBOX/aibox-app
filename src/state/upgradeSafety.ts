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
  dataPaths?: string[];
}

/** dataPaths → 相对用户家目录的路径段（`~/a/b` → `a/b`）。 */
export function homeRelativeDataPaths(doc: RegistryDocLike | null | undefined): string[] {
  const raw = [...(doc?.maintenance?.dataPaths ?? []), ...(doc?.dataPaths ?? [])];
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
  const blob = (pkg?.install?.args ?? []).map((a) => String(a)).join(" ");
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
  for (const pkg of doc?.packages ?? []) {
    const plats = (pkg.platforms ?? []).map((p) => String(p).toLowerCase());
    if (want && plats.length > 0 && !plats.includes(want)) continue;
    for (const target of homeDeletes(pkg)) {
      if (coveredByDataPaths(target, dp)) rebuild.add(target);
      else unsafe.add(target);
    }
  }
  return { safe: unsafe.size === 0, unsafePaths: [...unsafe], rebuildPaths: [...rebuild] };
}
