#!/usr/bin/env node
/**
 * i18n 覆盖率检查（多语种版）：
 *
 * - 语种清单读 `src/lib/langs.json`（与 `src/lib/langs.ts` 同源，不再手写 en/zh-CN）；
 * - **en 必须全量**（它是 fallback）：自己的复数族必须与 Intl.PluralRules 给出的分类**完全相等**
 *   （英文必须 `_one` + `_other`，不许再用 `app(s)` 这种括号糊法）；
 * - `ready` 里的语种必须与 en 的**基础键集**完全相等（多一个/少一个都 error）；
 * - 复数族按语种自己的复数规则校验：中文只有 `_other`（Intl 也只给 other），
 *   所以 zh-CN 不需要 `_one` —— 拿 en 的键集直接比会全部误报；
 *   缺该语种需要的分类 → ready 报错、非 ready 只 warn；多余分类一律 error；
 * - 非 ready 语种若存在文件：允许缺键（warn），但**禁止多余键**（error）。
 *
 * 用法：node scripts/check-i18n.mjs [localesDir]
 */
import { readFileSync, existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, "..");
const dir = resolve(process.argv[2] ?? join(root, "src", "locales"));

/** 语种清单（唯一真理来源；`ready` = 有完整字典、菜单里可选） */
const manifest = JSON.parse(readFileSync(join(root, "src", "lib", "langs.json"), "utf8"));
const ALL = manifest.langs;
const READY = manifest.ready;
const META = new Map(ALL.map((l) => [l.id, l]));

const BASE = "en";
/** i18next v25 的复数后缀（JSON v4 格式） */
const PLURAL_SUFFIXES = ["zero", "one", "two", "few", "many", "other"];
const PLURAL_RE = new RegExp(`_(?:${PLURAL_SUFFIXES.join("|")})$`);

function flatten(obj, prefix = "", out = new Set()) {
  for (const [k, v] of Object.entries(obj)) {
    const key = prefix ? `${prefix}.${k}` : k;
    if (v && typeof v === "object" && !Array.isArray(v)) {
      flatten(v, key, out);
    } else {
      out.add(key);
    }
  }
  return out;
}

/**
 * 把拍平的键集拆成「基础键 + 复数族」。
 * 只有「基键本身不存在、且带合法复数后缀」才算复数键 —— 这样天然键名以 `_other` 结尾
 * 的普通键不会被误判成复数。
 */
function split(keys) {
  const plain = new Set();
  const families = new Map(); // base → Set(suffix)
  for (const k of keys) {
    const m = PLURAL_RE.exec(k);
    const base = m ? k.slice(0, -m[0].length) : null;
    if (m && !keys.has(base)) {
      if (!families.has(base)) families.set(base, new Set());
      families.get(base).add(m[0].slice(1));
    } else {
      plain.add(k);
    }
  }
  return { plain, families };
}

/** 某语种在 Intl 里要求的复数分类（与 i18next v25 的 PluralRules 同源） */
function pluralCategories(id) {
  const bcp47 = META.get(id)?.bcp47 ?? id;
  try {
    return new Set(new Intl.PluralRules(bcp47).resolvedOptions().pluralCategories);
  } catch {
    return new Set(["other"]);
  }
}

function load(id) {
  const p = join(dir, `${id}.json`);
  if (!existsSync(p)) return null;
  return flatten(JSON.parse(readFileSync(p, "utf8")));
}

let failed = false;
const err = (msg) => {
  failed = true;
  console.error(msg);
};
const warn = (msg) => console.warn(msg);

const sets = {};
for (const lang of ALL) {
  const s = load(lang.id);
  if (!s) {
    if (lang.id === BASE || READY.includes(lang.id)) err(`[check-i18n] MISSING FILE ${lang.id}.json (required)`);
    continue;
  }
  sets[lang.id] = s;
}

if (!sets[BASE]) {
  console.error(`[check-i18n] FAIL — ${BASE}.json is required (fallback language)`);
  process.exit(1);
}

const splitBase = split(sets[BASE]);

// 1) en 自己必须全量：每个复数族必须覆盖 en 的全部复数分类
const enCats = pluralCategories(BASE);
for (const [base, suffixes] of splitBase.families) {
  for (const cat of enCats) {
    if (!suffixes.has(cat)) err(`[check-i18n] en missing plural form: ${base}_${cat}`);
  }
}

// 2) 逐个语种比对
for (const lang of ALL) {
  const id = lang.id;
  const keys = sets[id];
  if (!keys || id === BASE) continue;
  const ready = READY.includes(id);
  const hard = ready ? err : warn;
  const { plain, families } = split(keys);

  const missingBase = [...splitBase.plain, ...splitBase.families.keys()].filter(
    (k) => !plain.has(k) && !families.has(k),
  );
  const extraBase = [...plain, ...families.keys()].filter(
    (k) => !splitBase.plain.has(k) && !splitBase.families.has(k),
  );
  for (const k of missingBase.sort()) hard(`[check-i18n] ${id}: missing key ${k}`);
  for (const k of extraBase.sort()) err(`[check-i18n] ${id}: extra key ${k} (not in ${BASE})`);

  // 复数族：该语种需要的分类必须有；en 没有的族 / 多余分类一律 error
  const cats = pluralCategories(id);
  for (const [base, suffixes] of families) {
    if (!splitBase.families.has(base)) {
      err(`[check-i18n] ${id}: plural family ${base}_* not present in ${BASE}`);
      continue;
    }
    for (const s of suffixes) if (!cats.has(s)) err(`[check-i18n] ${id}: unexpected plural form ${base}_${s}`);
    for (const c of cats) if (!suffixes.has(c)) hard(`[check-i18n] ${id}: missing plural form ${base}_${c}`);
  }
  // en 有该族、本语种整个族都缺 → 已在 missingBase 里报过
}

// 3) en 不允许有零键
if (sets[BASE].size === 0) err("[check-i18n] FAIL — no keys found");

if (failed) {
  console.error("[check-i18n] FAIL");
  process.exit(1);
}

const checked = ALL.filter((l) => sets[l.id]).map((l) => l.id);
console.log(
  `[check-i18n] OK — ${checked.join("/")} aligned (base ${BASE}, ${sets[BASE].size} keys, ` +
    `${splitBase.families.size} plural families, ready: ${READY.join("/")})`,
);
