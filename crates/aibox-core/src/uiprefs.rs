//! UI 偏好（`~/.aibox/settings.json` → `ui.{lang}`）。
//!
//! 为什么放 settings.json 而不是 SQLite kv：
//! - settings.json 本来就被备份/诊断包收录 → 语言跟着用户走（换机/还原后不丢）；
//! - 结构自由（`fsops::read_json5` + `merge_preserve`），不为一两个键引入 struct。
//!
//! 与前端的分工：`src/lib/langs.json` 是 13 语种清单的**唯一真理来源**，
//! 这里只是同一份 id 的 Rust 副本（服务端遥测也只认这些值）。
//! 两边不一致 → `ui_lang_set` 会拒（`UI_LANG_BAD_VALUE`），不会静默写脏数据。

use std::path::Path;

use serde_json::json;

use crate::err::{CoreError, CoreResult};
use crate::{fsops, paths};

/// 13 语种 id（顺序 = `src/lib/langs.json` 的 ALL_LANGS 顺序；en 第一）。
pub const UI_LANGS: [&str; 13] = [
    "en", "zh-CN", "zh-TW", "ja", "ko", "hi", "vi", "tr", "pt", "id", "fr", "de", "es",
];

/// 是否是受支持的语种 id（**精确匹配**，大小写与连字符都要对）。
pub fn is_ui_lang(v: &str) -> bool {
    UI_LANGS.iter().any(|l| *l == v)
}

/// 把任意来源的语言串归一成 13 语种 id；不认识 → 空串。
///
/// 复用 `telemetry::normalize_locale` 的写法（`en_US.UTF-8` → `en-US`），再落到清单：
/// 1) 整体精确命中（`zh-CN` / `pt`）；
/// 2) 否则退回语言主部（`en-US` → `en`、`zh-Hans-CN` → `zh` 无此 id → 空）。
///
/// 注意：`zh-TW` 是**独立**语种，不会被折叠成 `zh-CN`（折叠只发生在 UI 侧的
/// `matchLang`，因为波 0 还没有繁体字典）。
pub fn normalize_ui_lang(raw: &str) -> String {
    let norm = crate::telemetry::normalize_locale(raw);
    if norm.is_empty() {
        return String::new();
    }
    if let Some(hit) = UI_LANGS.iter().find(|l| l.eq_ignore_ascii_case(&norm)) {
        return (*hit).to_string();
    }
    let base = norm.split('-').next().unwrap_or("");
    match UI_LANGS.iter().find(|l| l.eq_ignore_ascii_case(base)) {
        Some(hit) => (*hit).to_string(),
        None => String::new(),
    }
}

/// 系统「首选 UI 语言」原始串（`zh-CN` / `en-US` / `zh-Hans-CN` …）；读不到 → 空串。
///
/// **为什么不用 WebView 的 `navigator.languages`**：那是 WebView2 **浏览器进程**的语言，
/// 在 profile 创建时就定死了（本机 2026-12-08 实测：中文 Windows 上恒报 `en-US`），
/// 与用户系统的显示语言无关 → 中文用户会得到英文界面。系统 API 才是权威。
///
/// 返回**未归一化**的原始串：归一（→ 13 语种 id）交给 `normalize_ui_lang`，
/// 「繁体先落简体」这类产品决策留在前端 `matchLang` 一处，不在两层各写一份。
#[cfg(windows)]
pub fn system_ui_locale() -> String {
    use windows_sys::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName};

    /// `LOCALE_NAME_MAX_LENGTH`
    const NAME_MAX: usize = 85;
    let langid = unsafe { GetUserDefaultUILanguage() };
    let mut buf = [0u16; NAME_MAX];
    // 返回写入的字符数（含结尾 NUL）；0 = 失败
    let n = unsafe { LCIDToLocaleName(langid as u32, buf.as_mut_ptr(), NAME_MAX as i32, 0) };
    if n <= 0 {
        return String::new();
    }
    let end = (n as usize - 1).min(NAME_MAX);
    String::from_utf16_lossy(&buf[..end])
}

/// macOS：`AppleLanguages` 数组首项（`zh-Hans-CN`），退回 `LANG`。
#[cfg(target_os = "macos")]
pub fn system_ui_locale() -> String {
    // `defaults read -g AppleLanguages` → `(\n    "zh-Hans-CN",\n    "en-US"\n)`
    let raw = std::process::Command::new("defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    if let Some(first) = raw.lines().map(str::trim).find(|l| l.starts_with('"')) {
        let name = first.trim_matches(|c| c == '"' || c == ',').trim();
        if !name.is_empty() {
            return name.to_string();
        }
    }
    std::env::var("LC_ALL")
        .or_else(|_| std::env::var("LANG"))
        .unwrap_or_default()
}

/// Linux：`LC_ALL` > `LANG`（桌面环境自身也是这两者的语义）。
#[cfg(all(unix, not(target_os = "macos")))]
pub fn system_ui_locale() -> String {
    std::env::var("LC_ALL")
        .or_else(|_| std::env::var("LANG"))
        .unwrap_or_default()
}

/// 读 `ui.lang`（未设置/不认识 → `None`）。
pub fn ui_lang() -> Option<String> {
    ui_lang_at(&paths::settings_file())
}

/// 读指定 settings 文件的 `ui.lang`（测试注入用）。
pub fn ui_lang_at(path: &Path) -> Option<String> {
    let v = fsops::read_json5(path)
        .unwrap_or_else(|_| json!({}))
        .pointer("/ui/lang")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let n = normalize_ui_lang(&v);
    if n.is_empty() {
        None
    } else {
        Some(n)
    }
}

/// 遥测用：`ui.lang` 归一值，未设置 → 空串（等于 `None`）。
pub fn ui_lang_normalized() -> String {
    ui_lang().unwrap_or_default()
}

/// 写 `ui.lang`（合并写 + 原子落盘 + 回读校验，与 `region::set_region` 同款四步）。
///
/// 非法值**不静默忽略**：返回 `UI_LANG_BAD_VALUE`（前端只可能是自己的清单写错，
/// 静默会把用户选择悄悄丢掉）。
pub fn set_ui_lang(lang: &str) -> CoreResult<()> {
    set_ui_lang_at(&paths::settings_file(), lang)
}

/// 写指定 settings 文件（测试注入用）。
pub fn set_ui_lang_at(path: &Path, lang: &str) -> CoreResult<()> {
    if !is_ui_lang(lang) {
        return Err(CoreError::new(
            "UI_LANG_BAD_VALUE",
            format!("Invalid ui language: {lang} (expected one of UI_LANGS)"),
        ));
    }
    let mut settings = fsops::read_json5(path)?;
    let patch = json!({ "ui": { "lang": lang } });
    fsops::merge_preserve(&mut settings, &patch);
    fsops::write_json_atomic(path, &settings)?;
    if !fsops::readback_verify(path, &settings)? {
        return Err(CoreError::new(
            "SETTINGS_WRITE_FAILED",
            "Settings file did not verify after write",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_settings(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aibox-uiprefs-{}-{}",
            tag,
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir.join("settings.json")
    }

    #[test]
    fn all_13_ids_are_accepted_verbatim() {
        for id in UI_LANGS {
            assert!(is_ui_lang(id), "{id} 必须是合法 id");
            assert_eq!(normalize_ui_lang(id), id, "{id} 归一后必须原样");
        }
        assert!(!is_ui_lang("zh"), "清单外的 zh 不是合法 id");
        assert!(!is_ui_lang("EN"), "精确匹配，不接受大小写变体");
        assert!(!is_ui_lang(""));
    }

    #[test]
    fn normalize_ui_lang_maps_system_locales() {
        assert_eq!(normalize_ui_lang("en_US.UTF-8"), "en");
        assert_eq!(normalize_ui_lang("zh_CN.UTF-8"), "zh-CN");
        assert_eq!(normalize_ui_lang("zh_TW"), "zh-TW");
        assert_eq!(normalize_ui_lang("zh-Hant-HK"), "", "香港繁体不是独立 id");
        assert_eq!(normalize_ui_lang("ja_JP"), "ja");
        assert_eq!(normalize_ui_lang("xx"), "");
        assert_eq!(normalize_ui_lang(""), "");
        assert_eq!(normalize_ui_lang("   "), "");
    }

    #[test]
    fn set_then_get_roundtrips_and_preserves_other_keys() {
        let path = temp_settings("roundtrip");
        let _ = std::fs::remove_file(&path);
        crate::fsops::write_json_atomic(
            &path,
            &json!({ "net": { "region": "cn" }, "ui": { "theme": "dark" } }),
        )
        .unwrap();

        assert_eq!(ui_lang_at(&path), None, "未写 lang → None");
        set_ui_lang_at(&path, "zh-TW").unwrap();
        assert_eq!(ui_lang_at(&path).as_deref(), Some("zh-TW"));

        let after = crate::fsops::read_json5(&path).unwrap();
        assert_eq!(after["net"]["region"], "cn", "别的键不能丢");
        assert_eq!(after["ui"]["theme"], "dark", "同级未知键不能丢");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn set_rejects_unknown_value() {
        let path = temp_settings("badvalue");
        let err = set_ui_lang_at(&path, "klingon").unwrap_err();
        assert_eq!(err.code, "UI_LANG_BAD_VALUE");
        assert!(!path.exists(), "非法值不写盘");
    }

    #[test]
    fn get_ignores_unknown_stored_value() {
        let path = temp_settings("stored-bad");
        let _ = std::fs::remove_file(&path);
        crate::fsops::write_json_atomic(&path, &json!({ "ui": { "lang": "klingon" } })).unwrap();
        assert_eq!(ui_lang_at(&path), None, "脏值当未设置（遥测发空串）");
        let _ = std::fs::remove_file(&path);
    }

    /// 系统 UI 语言只能真机验（CI 环境各不相同）：这里只钉「不 panic + 归一结果要么空要么合法」。
    #[test]
    fn system_ui_locale_is_safe_to_normalize() {
        let raw = system_ui_locale();
        let id = normalize_ui_lang(&raw);
        assert!(
            id.is_empty() || is_ui_lang(&id),
            "系统语言 {raw:?} 必须能归一成空串或 13 语种之一（得到 {id:?}）"
        );
    }
}
