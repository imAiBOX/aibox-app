#!/usr/bin/env node
/**
 * t() 引用核对：
 * 1) 代码里静态引用的 t("key") / labelKey/messageKey 字面量必须存在于 en.json；
 * 2) 动态模板前缀（net.status.${...} 等）按已知族抽查存在；
 * 3) 输出 en.json 中零引用的候选 key（人工复核后删除，勿自动删）。
 *
 * 复数键（i18next v25 / JSON v4 的 `key_one` / `key_other`）：代码里仍然是
 * `t("key", { count })`，字典里却是带后缀的键 —— 所以基键「有 suffix 就算命中」，
 * 反向也把 `*_one|_other|…` 视作被基键的引用覆盖（否则 27 个族全成零引用噪音）。
 * 用法：node scripts/check-tkeys.mjs
 */
import { readFileSync, readdirSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "..");
const localesDir = join(root, "src", "locales");

function flatten(obj, prefix = "", out = new Set()) {
  for (const [k, v] of Object.entries(obj)) {
    const key = prefix ? `${prefix}.${k}` : k;
    if (v && typeof v === "object" && !Array.isArray(v)) flatten(v, key, out);
    else out.add(key);
  }
  return out;
}

const keys = flatten(JSON.parse(readFileSync(join(localesDir, "en.json"), "utf8")));

/** 已知动态模板族（前缀必须存在至少一个 key） */
const DYNAMIC_FAMILIES = [
  "net.status.",
  "net.region.",
  "net.fixHint.",
  "net.fixBadge.",
  "scan.hint.",
  "scan.",
  "s4.phase",
  "s5.nav",
  "err.",
  "btn.",
  "nav.",
  "app.category.",
  "first.",
  // 托盘位置人话（notify.ts 的 trayWhereKey() 动态选 win/mac）
  "tray.where.",
];

/** 复数后缀（与 check-i18n.mjs 同一份语义） */
const PLURAL_RE = /_(?:zero|one|two|few|many|other)$/;

function walk(dir, acc = []) {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (name === "locales" || name === "node_modules") continue;
    if (statSync(p).isDirectory()) walk(p, acc);
    else if (/\.tsx?$/.test(name) && !/\.test\.ts$/.test(name)) acc.push(p);
  }
  return acc;
}

/** 形似 i18n key 但实际是 KV/localStorage key 的字面量（排除误报） */
const NON_I18N_LITERALS = new Set(["net.settings"]);

const used = new Set();
const dynTemplates = new Set();
for (const file of walk(join(root, "src"))) {
  const src = readFileSync(file, "utf8");
  for (const m of src.matchAll(/\bt\(\s*"([^"]+)"/g)) used.add(m[1]);
  for (const m of src.matchAll(/\bt\(\s*'([^']+)'/g)) used.add(m[1]);
  for (const m of src.matchAll(/\bt\(\s*`([^`]+)`/g)) dynTemplates.add(m[1]);
  for (const m of src.matchAll(/(?:labelKey|messageKey|hintKey|noteKey):\s*"([^"]+)"/g)) used.add(m[1]);
  // 所有形如 family.key 的字符串字面量（含数组里的 ss.step1、config.p.*.name 等间接 t() 引用）
  // 注：`s[1-8]` —— 旧版漏了 s8，导致 s8.* 的键永远被当成「零引用候选」
  for (const m of src.matchAll(/"((?:scan|err|btn|nav|ss|gk|s[1-8]|net|e1|update|resume|config|diag|app)\.[A-Za-z0-9_.]+)"/g)) {
    if (!NON_I18N_LITERALS.has(m[1])) used.add(m[1]);
  }
}

/** 基键是否可在字典里找到（本体命中，或它的某个复数后缀命中） */
const hasKey = (k) => {
  if (keys.has(k)) return true;
  const base = k.replace(PLURAL_RE, "");
  for (const suffix of ["zero", "one", "two", "few", "many", "other"]) {
    if (keys.has(`${base}_${suffix}`)) return true;
  }
  return false;
};

let failed = false;
const missing = [...used].filter((k) => !k.includes("${") && !hasKey(k)).sort();
if (missing.length) {
  failed = true;
  console.error("[check-tkeys] MISSING keys (used in code, absent in en.json):");
  for (const k of missing) console.error("  ", k);
}

for (const fam of DYNAMIC_FAMILIES) {
  const hit = [...keys].some((k) => k.startsWith(fam));
  if (!hit) {
    failed = true;
    console.error(`[check-tkeys] dynamic family has no keys: ${fam}`);
  }
}

// 零引用候选（仅提示；测试文件与动态族覆盖的不算）
const covered = (k) => {
  if (used.has(k)) return true;
  // 复数键：基键被引用即算覆盖（t("key", { count }) 是唯一调用形态）
  const base = k.replace(PLURAL_RE, "");
  if (base !== k && used.has(base)) return true;
  return DYNAMIC_FAMILIES.some((f) => k.startsWith(f));
};
const unused = [...keys].filter((k) => !covered(k)).sort();
if (unused.length) {
  console.warn("[check-tkeys] zero-reference candidates (review before deleting):");
  for (const k of unused) console.warn("  ", k);
}

if (failed) {
  console.error("[check-tkeys] FAIL");
  process.exit(1);
}
console.log(`[check-tkeys] OK — ${used.size} static refs resolved, ${dynTemplates.size} dynamic templates, ${keys.size} keys`);
