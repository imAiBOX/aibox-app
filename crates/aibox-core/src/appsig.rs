//! macOS 应用签名 / 公证状态检查（2026-12-09 F2 裁决「做」）。
//!
//! **为什么需要**：从 GitHub Releases 直装的 macOS 应用里，有相当一部分是
//! adhoc 签名（开发者没买 Apple 证书）或压根没签名。这类应用第一次打开会被
//! Gatekeeper 拦下——小白用户看到的是一句英文「无法打开，因为 Apple 无法验证」，
//! 于是以为是我们装坏了（真机实测：`concat` adhoc → `spctl rejected`、
//! `chainner` `no usable signature`）。
//!
//! 这里的职责只有一件：**如实告诉用户「这个应用没签名」并给出一次就能过的打开方式**，
//! 不做任何绕过系统的动作（不跑 `xattr -d`、不改 spctl 数据库）。
//!
//! 纯逻辑（解析 / 分类 / 提取 bundle 路径）可离线单测；真正的 `spctl`/`codesign`
//! 调用只在 macOS 上执行。

use serde::Serialize;
#[cfg(target_os = "macos")]
use std::process::Command;

/// 签名状态（前端按此选文案）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SignState {
    /// 已签名 + 已公证（Apple 背书，双击即开）
    Notarized,
    /// Developer ID 签名但没查到公证（一般也能直接开）
    DeveloperId,
    /// adhoc 签名（能跑，但 Gatekeeper 会拦第一次）
    Adhoc,
    /// 完全没签名
    Unsigned,
    /// 查不出来（不是 macOS / 命令失败 / 路径没解析到）
    Unknown,
}

impl SignState {
    pub fn as_str(self) -> &'static str {
        match self {
            SignState::Notarized => "notarized",
            SignState::DeveloperId => "developerid",
            SignState::Adhoc => "adhoc",
            SignState::Unsigned => "unsigned",
            SignState::Unknown => "unknown",
        }
    }
}

/// 检查结果（原样给前端；`detail` 只进技术细节，默认收起）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SignatureInfo {
    /// `.app` 包路径（解析不到时为 None）
    pub bundle: Option<String>,
    pub state: SignState,
    /// 签名主体（如 `Developer ID Application: Foo Inc. (TEAMID)`）
    pub authority: Option<String>,
    /// `spctl` 判定原文（技术细节）
    pub detail: String,
}

impl SignatureInfo {
    fn unknown(detail: impl Into<String>) -> Self {
        SignatureInfo {
            bundle: None,
            state: SignState::Unknown,
            authority: None,
            detail: detail.into(),
        }
    }
}

/// 从探测命令里取出 `.app` 包路径。
///
/// registry 的 mac probe 大多是 `/Applications/Foo.app/Contents/...`
/// 或 `defaults read "/Applications/Foo.app/Contents/Info.plist" ...`
/// ——直接按 `.app` 后缀截断即可，覆盖 73% 的 mac 包（51/70，2026-12-09 盘点）。
/// 取不到（纯 CLI 应用）就返回 None，前端不显示签名提示。
pub fn bundle_from_cmd(cmd: &str) -> Option<String> {
    // `.app` 边界：后面必须是路径分隔符、引号、空白或字符串结束
    let idx = cmd.find(".app")?;
    let end = idx + ".app".len();
    let after = cmd[end..].chars().next();
    match after {
        None => {}
        Some(c) if c == '/' || c == '"' || c == '\'' || c.is_whitespace() => {}
        Some(_) => {
            // `foo.appx` / `foo.application` 之类：不是 bundle，向后继续找
            let rest = &cmd[end..];
            return bundle_from_cmd(rest);
        }
    }
    let head = &cmd[..end];
    // 往前找路径起点：引号 / 空白 / `=` 之后
    let start = head
        .rfind(|c: char| c == '"' || c == '\'' || c.is_whitespace() || c == '=' || c == '(')
        .map(|i| i + 1)
        .unwrap_or(0);
    let path = head[start..].trim_matches(|c| c == '"' || c == '\'');
    if path.is_empty() || !path.contains(".app") {
        return None;
    }
    Some(path.to_string())
}

/// 解析 `spctl --assess --type execute -vv` + `codesign -dv` 的输出 → 签名状态。
///
/// 现实中会看到（2026-12-09 真机原样）：
/// - `accepted source=Notarized Developer ID origin=Developer ID Application: LocalAI S.R.L. (34F3GGU9A6)`
/// - `accepted source=Developer ID origin=Developer ID Application: Jacob Kolani (VSTAWC326G)`
/// - `rejected source=no usable signature`（chainner）
/// - `code object is not signed at all`（codesign 侧）
/// - `Signature=adhoc`（codesign 侧，spctl 可能 accepted 也可能 rejected）
pub fn classify(spctl: &str, codesign: &str) -> SignState {
    let s = spctl.to_lowercase();
    let c = codesign.to_lowercase();
    if s.contains("notarized") {
        return SignState::Notarized;
    }
    if c.contains("not signed at all") || c.contains("code object is not signed") {
        return SignState::Unsigned;
    }
    if c.contains("signature=adhoc") || c.contains("adhoc") {
        return SignState::Adhoc;
    }
    if s.contains("accepted") || c.contains("developer id application") {
        return SignState::DeveloperId;
    }
    if s.contains("no usable signature") {
        return SignState::Unsigned;
    }
    SignState::Unknown
}

/// 从 `spctl` 输出里取签名主体（`origin=...`）。
pub fn authority_of(spctl: &str) -> Option<String> {
    let key = "origin=";
    let i = spctl.find(key)?;
    let rest = spctl[i + key.len()..].trim();
    let v: String = rest.lines().next()?.trim().to_string();
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

/// 检查一个 `.app` 包的签名/公证状态。
///
/// 非 macOS → `Unknown`（前端不显示提示）；命令失败也给 `Unknown`（**绝不猜**）。
pub fn check_bundle(bundle: &str) -> SignatureInfo {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = bundle;
        SignatureInfo::unknown("not macOS")
    }
    #[cfg(target_os = "macos")]
    {
        let spctl_out = run("spctl", &["--assess", "--type", "execute", "-vv", bundle]);
        let codesign_out = run("codesign", &["-dv", "--verbose=2", bundle]);
        let state = classify(&spctl_out, &codesign_out);
        SignatureInfo {
            bundle: Some(bundle.to_string()),
            state,
            authority: authority_of(&spctl_out),
            detail: format!("spctl: {}\ncodesign: {}", spctl_out.trim(), codesign_out.trim()),
        }
    }
}

/// 从探测命令推断 bundle 并检查（前端只需给 probe cmd）。
pub fn check_probe_cmd(cmd: &str) -> SignatureInfo {
    match bundle_from_cmd(cmd) {
        Some(b) => check_bundle(&b),
        None => SignatureInfo::unknown("no .app bundle in probe command"),
    }
}

#[cfg(target_os = "macos")]
fn run(exe: &str, args: &[&str]) -> String {
    match Command::new(exe).args(args).output() {
        Ok(o) => {
            // spctl / codesign 的判定在 stderr 里（stdout 常为空）→ 两路都收
            let mut s = String::from_utf8_lossy(&o.stdout).into_owned();
            s.push_str(&String::from_utf8_lossy(&o.stderr));
            s
        }
        Err(e) => format!("{} failed: {e}", exe),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_extracted_from_real_probe_commands() {
        let cases = [
            (
                r#"defaults read "/Applications/Anarlog.app/Contents/Info.plist" CFBundleShortVersionString"#,
                "/Applications/Anarlog.app",
            ),
            (
                r#"bash -lc "ls -d /Applications/5ire.app >/dev/null 2>&1 && echo installed""#,
                "/Applications/5ire.app",
            ),
            (
                "defaults read ~/Applications/Vibe.app/Contents/Info.plist CFBundleShortVersionString",
                "~/Applications/Vibe.app",
            ),
        ];
        for (cmd, want) in cases {
            assert_eq!(bundle_from_cmd(cmd).as_deref(), Some(want), "cmd={cmd}");
        }
    }

    #[test]
    fn bundle_none_for_cli_only_probes() {
        assert_eq!(bundle_from_cmd("aider --version"), None);
        assert_eq!(bundle_from_cmd("ollama --version"), None);
        // `application` / `.appx` 不是 bundle
        assert_eq!(bundle_from_cmd("echo foo.application"), None);
    }

    #[test]
    fn classify_covers_real_world_outputs() {
        // 真机原样（Notarized / Developer ID / 两种 rejected）
        assert_eq!(
            classify(
                "/Applications/LocalAI.app: accepted source=Notarized Developer ID origin=Developer ID Application: LocalAI S.R.L. (34F3GGU9A6)",
                "Signature=adhoc"
            ),
            SignState::Notarized,
            "公证优先于「adhoc」字样"
        );
        assert_eq!(
            classify("accepted source=Developer ID", "Authority=Developer ID Application: X (Y)"),
            SignState::DeveloperId
        );
        assert_eq!(
            classify("/Applications/ChaiNNer.app: rejected\nsource=no usable signature", ""),
            SignState::Unsigned
        );
        assert_eq!(
            classify("/Applications/Concat.app: rejected", "Signature=adhoc\nTeamIdentifier=not set"),
            SignState::Adhoc
        );
        assert_eq!(
            classify("", "code object is not signed at all"),
            SignState::Unsigned
        );
        assert_eq!(classify("weird output", "weird"), SignState::Unknown);
    }

    #[test]
    fn authority_parsed_from_origin() {
        assert_eq!(
            authority_of("accepted source=Notarized Developer ID origin=Developer ID Application: LocalAI S.R.L. (34F3GGU9A6)").as_deref(),
            Some("Developer ID Application: LocalAI S.R.L. (34F3GGU9A6)")
        );
        assert_eq!(authority_of("rejected source=no usable signature"), None);
    }

    #[test]
    fn unknown_when_no_bundle() {
        let info = check_probe_cmd("aider --version");
        assert_eq!(info.state, SignState::Unknown);
        assert!(info.bundle.is_none());
    }
}
