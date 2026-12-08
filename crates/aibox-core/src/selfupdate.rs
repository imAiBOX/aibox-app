//! 本体自动更新（阶段 1：**安全下载 + 校验 + 暂存 + 提示**）。
//!
//! 现状（改动前）：`update_check` 只查不替换（便携升级跳官网手动下载）。
//! 本模块把「能自动拿到新版本」这件事落到磁盘，但**不做自我替换**：
//!
//! 1. [`check_latest`] —— 读本项目 GitHub Releases（双源：`aibox.im` 受控代理优先 → GitHub 直连）；
//! 2. [`pick_asset`] —— 按平台/架构挑安装包（Windows `.exe` / macOS `.dmg`）；
//! 3. [`download_and_verify`] —— 下到 `~/.aibox/updates/<version>/`，**校验字节数 + sha256**
//!    （来源 = GitHub API `assets[].digest`），通过后写 `ready.json`；任一步失败清理半成品；
//!    下载源双通道：[`asset_candidates`] = GitHub Releases → `https://aibox.im/dl/<asset>`
//!    （边缘镜像；摘要永不取自镜像，仍以 GitHub API 的 digest 为准）；
//! 4. [`prune_old_staging`] —— 只留最近一个版本目录（旧版本留作回滚基准，不再往回删）。
//!
//! 安全红线（不可放宽）：
//! - **只认本项目 Releases 的 https 地址**（[`asset_source_allowed`]；http/第三方域名一律拒绝）；
//! - **必须**有 `sha256` 摘要且与磁盘字节一致 —— 没有摘要就和「不知道下了什么」等价；
//! - **绝不降级**：[`needs_staging`] 只在新版本更高时成立（复用 [`crate::update::is_newer`]）；
//! - 全程只写 `~/.aibox/updates/`，**不碰当前安装**（阶段 1 不存在「装坏」路径）。

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::err::{io_err, CoreError, CoreResult};
use crate::paths;

/// 本项目 Releases API（stable 通道）。
const LATEST_URL: &str = "https://api.github.com/repos/imAiBOX/aibox-app/releases/latest";
/// 预发布通道（GitHub 按发布时间倒序；取第一条）。
const RELEASES_URL: &str = "https://api.github.com/repos/imAiBOX/aibox-app/releases?per_page=10";
/// 受控代理源（site 边缘缓存）：优先，失败/坏体回落直连。
const PROXY_LATEST_URL: &str =
    "https://aibox.im/api/github?path=repos/imAiBOX/aibox-app/releases/latest";
/// 安装包镜像源（CF Pages 边缘缓存，`/dl/<asset-name>`）：
/// GitHub 被墙/限速时的第二条路；**摘要仍只认 GitHub API**（镜像不可信）。
pub const MIRROR_BASE: &str = "https://aibox.im/dl";

/// 单包上限（防御性：API 报的 size 不可信时不至于把磁盘写满）。
const MAX_STAGED_BYTES: u64 = 512 * 1024 * 1024;

// ── 数据结构 ─────────────────────────────────────────────────────────

/// Release 里的一个安装包。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// GitHub API `digest`（`sha256:<hex>`）→ 去前缀的小写 hex；缺失 = None
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// 最新版本（一次 releases 响应的规约）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LatestRelease {
    /// tag 原文（如 `v0.1.43`）
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html_url: Option<String>,
    pub assets: Vec<Asset>,
}

/// 暂存完成记录（`ready.json`；UI/托盘据此提示「已准备好」）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StagedRelease {
    pub version: String,
    pub file_name: String,
    /// 绝对落盘路径（人话展示「在哪个目录」）
    pub path: String,
    pub sha256: String,
    pub size: u64,
    /// 暂存完成时间（epoch ms）
    pub staged_at_ms: u64,
}

/// 更新通道（当前只有 stable 走 UI；pre 保留给后续）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Stable,
    Pre,
}

impl Channel {
    pub fn parse(s: &str) -> Channel {
        match s.trim().to_ascii_lowercase().as_str() {
            "pre" | "prerelease" | "beta" => Channel::Pre,
            _ => Channel::Stable,
        }
    }
}

/// 自动更新三档（`~/.aibox/settings.json` 的 `update.auto`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoMode {
    /// 自动下载并安装（阶段 1 = 自动下载 + 通知，安装由阶段 2 接管）
    Install,
    /// 仅下载并提示
    Download,
    /// 关闭
    Off,
}

impl AutoMode {
    pub fn as_str(self) -> &'static str {
        match self {
            AutoMode::Install => "install",
            AutoMode::Download => "download",
            AutoMode::Off => "off",
        }
    }

    /// 未知值 → None（调用方决定兜底；**不静默猜测**）。
    pub fn parse(s: &str) -> Option<AutoMode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "install" | "auto" => Some(AutoMode::Install),
            "download" | "notify" => Some(AutoMode::Download),
            "off" | "never" | "disabled" => Some(AutoMode::Off),
            _ => None,
        }
    }
}

// ── 设置项（settings.json `update.auto`，默认 install）────────────────

/// 从已读出的 settings 值取档位（缺省/未知 → `install` = 默认自动）。
pub fn auto_from(settings: &serde_json::Value) -> AutoMode {
    settings
        .pointer("/update/auto")
        .and_then(|v| v.as_str())
        .and_then(AutoMode::parse)
        .unwrap_or(AutoMode::Install)
}

/// 读当前档位（真实 settings.json；读不到 → 默认自动）。
pub fn auto() -> AutoMode {
    auto_from(&crate::region::read_settings())
}

/// 写档位（合并保键 + 原子写 + 回读校验；路径可注入，单测离线）。
pub fn set_auto_at(path: &Path, mode: AutoMode) -> CoreResult<()> {
    crate::region::write_settings_at(
        path,
        &serde_json::json!({ "update": { "auto": mode.as_str() } }),
    )
    .map(|_| ())
}

/// 写档位（真实 settings.json）。
pub fn set_auto(mode: AutoMode) -> CoreResult<()> {
    set_auto_at(&paths::settings_file(), mode)
}

/// 下载源顺序（`~/.aibox/settings.json` 的 `update.source`，默认 `auto`）。
///
/// 存在意义：GitHub 在部分网络不可达/极慢，镜像（`aibox.im/dl`）仍可用；
/// 反过来镜像挂掉时也要能退回直连。**摘要永远来自 GitHub API**，换源不换信任根。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourcePref {
    /// GitHub Releases 优先 → 镜像
    Auto,
    /// 镜像优先 → GitHub Releases（GitHub 被墙时手动选它）
    Mirror,
    /// 只走 GitHub Releases（镜像出问题时手动选它）
    Github,
}

impl SourcePref {
    pub fn as_str(self) -> &'static str {
        match self {
            SourcePref::Auto => "auto",
            SourcePref::Mirror => "mirror",
            SourcePref::Github => "github",
        }
    }

    /// 未知值 → None（调用方兜底，不静默猜测）。
    pub fn parse(s: &str) -> Option<SourcePref> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "default" => Some(SourcePref::Auto),
            "mirror" | "mirror-first" | "cn" => Some(SourcePref::Mirror),
            "github" | "direct" | "upstream" => Some(SourcePref::Github),
            _ => None,
        }
    }
}

/// 从已读出的 settings 取源顺序（缺省/未知 → `auto`）。
pub fn source_from(settings: &serde_json::Value) -> SourcePref {
    settings
        .pointer("/update/source")
        .and_then(|v| v.as_str())
        .and_then(SourcePref::parse)
        .unwrap_or(SourcePref::Auto)
}

/// 读当前源顺序（真实 settings.json）。
pub fn source() -> SourcePref {
    source_from(&crate::region::read_settings())
}

/// 写源顺序（合并保键 + 原子写 + 回读校验；路径可注入，单测离线）。
pub fn set_source_at(path: &Path, pref: SourcePref) -> CoreResult<()> {
    crate::region::write_settings_at(
        path,
        &serde_json::json!({ "update": { "source": pref.as_str() } }),
    )
    .map(|_| ())
}

/// 写源顺序（真实 settings.json）。
pub fn set_source(pref: SourcePref) -> CoreResult<()> {
    set_source_at(&paths::settings_file(), pref)
}

/// 镜像地址（`https://aibox.im/dl/<asset-name>`）；名字非法（含 `/`、`..`）→ None。
pub fn mirror_url(asset_name: &str) -> Option<String> {
    let name = asset_name.trim();
    let ok = !name.is_empty()
        && name.len() <= 160
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'));
    ok.then(|| format!("{MIRROR_BASE}/{name}"))
}

/// 镜像地址是否可信到「可以尝试下载」（仍需摘要校验）：
/// 必须 https + `aibox.im/dl/` + 单段合法文件名（防路径穿越/任意路径）。
pub fn mirror_source_allowed(url: &str) -> bool {
    let Some(rest) = url.trim().strip_prefix("https://aibox.im/dl/") else {
        return false;
    };
    !rest.is_empty()
        && rest.len() <= 160
        && !rest.contains('/')
        && rest != "."
        && rest != ".."
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
}

/// 一次下载的候选地址（按尝试顺序；GitHub 资产地址本身必须过白名单）。
pub fn asset_candidates(asset: &Asset, pref: SourcePref) -> Vec<String> {
    let github = asset_source_allowed(&asset.url).then(|| asset.url.clone());
    let mirror = mirror_url(&asset.name).filter(|u| mirror_source_allowed(u));
    let ordered = match pref {
        // 默认：本项目 Releases 优先，失败/被墙再走镜像
        SourcePref::Auto => vec![github, mirror],
        // GitHub 不可达时手动选：镜像优先，镜像挂了仍退直连
        SourcePref::Mirror => vec![mirror, github],
        // 镜像有问题时手动选：只走 GitHub
        SourcePref::Github => vec![github],
    };
    let mut out: Vec<String> = Vec::new();
    for u in ordered.into_iter().flatten() {
        if !out.contains(&u) {
            out.push(u);
        }
    }
    out
}

// ── 暂存目录 ─────────────────────────────────────────────────────────

/// `~/.aibox/updates/`（暂存根；与安装目录完全隔离）。
pub fn staging_root() -> PathBuf {
    paths::aibox_root().join("updates")
}

/// 版本 → 目录名（去 `v` 前缀；只允许版本字符，防路径穿越）。
pub fn staging_dir_name(version: &str) -> CoreResult<String> {
    let v = version.trim().trim_start_matches('v');
    // 必须以数字开头（版本号天然如此）→ 顺手把 `keep-me` / `backup` 这类非版本目录排除在清理之外
    let ok = !v.is_empty()
        && v.starts_with(|c: char| c.is_ascii_digit())
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if !ok || v.trim_matches('.').is_empty() || v.contains("..") {
        return Err(CoreError::new(
            "SELFUPDATE_BAD_VERSION",
            format!("Illegal version for staging directory: {version}"),
        ));
    }
    Ok(v.to_string())
}

/// `<root>/<version>/`（root 可注入，单测离线）。
pub fn staging_dir_at(root: &Path, version: &str) -> CoreResult<PathBuf> {
    Ok(root.join(staging_dir_name(version)?))
}

// ── 版本比较 / 是否需要暂存 ───────────────────────────────────────────

fn version_segments(s: &str) -> Vec<String> {
    s.trim()
        .trim_start_matches('v')
        .split(['.', '-', '+'])
        .map(|p| p.to_string())
        .collect()
}

/// 版本全序（`a` 新于 `b` → Greater）。数字段按数值、非数字段字典序；短列表补 0 段。
pub fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (x, y) = (version_segments(a), version_segments(b));
    let n = x.len().max(y.len());
    for i in 0..n {
        let (p, q) = (
            x.get(i).map(String::as_str).unwrap_or("0"),
            y.get(i).map(String::as_str).unwrap_or("0"),
        );
        let (pn, qn) = (
            !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()),
            !q.is_empty() && q.chars().all(|c| c.is_ascii_digit()),
        );
        let ord = match (pn, qn) {
            (true, true) => p
                .parse::<u128>()
                .unwrap_or(0)
                .cmp(&q.parse::<u128>().unwrap_or(0)),
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => p.cmp(q),
        };
        if ord != Ordering::Equal {
            return ord;
        }
    }
    Ordering::Equal
}

/// 是否值得暂存：**只有更高版本才升**（绝不降级；同版本不重复下）。
pub fn needs_staging(current: &str, latest: &str) -> bool {
    crate::update::is_newer(latest, current)
}

// ── Releases 解析（纯函数）───────────────────────────────────────────

/// `digest` 字段 → 小写 hex（`sha256:` 前缀可有可无；非 sha256/非 64 位 → None）。
pub fn parse_digest(raw: &str) -> Option<String> {
    let v = raw.trim().to_ascii_lowercase();
    let hex = v.strip_prefix("sha256:").unwrap_or(&v);
    if hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(hex.to_string())
    } else {
        None
    }
}

/// 一个 release JSON 对象 → [`LatestRelease`]（`tag_name` 缺失 → Err）。
pub fn parse_release_object(v: &serde_json::Value) -> CoreResult<LatestRelease> {
    let version = v
        .get("tag_name")
        .and_then(|t| t.as_str())
        .unwrap_or_default()
        .trim()
        .to_string();
    if version.is_empty() {
        return Err(CoreError::new(
            "SELFUPDATE_BAD_RESPONSE",
            "Latest release has no tag_name",
        ));
    }
    let html_url = v.get("html_url").and_then(|t| t.as_str()).map(String::from);
    let mut assets = Vec::new();
    for a in v.get("assets").and_then(|a| a.as_array()).cloned().unwrap_or_default() {
        let name = a.get("name").and_then(|n| n.as_str()).unwrap_or_default();
        let url = a
            .get("browser_download_url")
            .and_then(|u| u.as_str())
            .unwrap_or_default();
        if name.is_empty() || url.is_empty() {
            continue;
        }
        assets.push(Asset {
            name: name.to_string(),
            url: url.to_string(),
            size: a.get("size").and_then(|s| s.as_u64()).unwrap_or(0),
            sha256: a
                .get("digest")
                .and_then(|d| d.as_str())
                .and_then(parse_digest),
        });
    }
    Ok(LatestRelease {
        version,
        html_url,
        assets,
    })
}

/// 响应体 → [`LatestRelease`]（`pre` 通道传数组：取第一条）。
pub fn parse_release_body(body: &str, channel: Channel) -> CoreResult<LatestRelease> {
    let v: serde_json::Value = serde_json::from_str(body).map_err(|e| {
        CoreError::new(
            "SELFUPDATE_BAD_RESPONSE",
            format!("Release JSON invalid: {e}"),
        )
    })?;
    match channel {
        Channel::Stable => parse_release_object(&v),
        Channel::Pre => {
            let first = v
                .as_array()
                .and_then(|a| a.first())
                .ok_or_else(|| {
                    CoreError::new("SELFUPDATE_BAD_RESPONSE", "Release list is empty")
                })?;
            parse_release_object(first)
        }
    }
}

// ── 安装包选择（纯函数）──────────────────────────────────────────────

/// 平台归一：`windows`/`win`/`win32` → windows；`macos`/`mac`/`darwin` → macos。
pub fn normalize_platform(s: &str) -> String {
    match s.trim().to_ascii_lowercase().as_str() {
        "win" | "win32" | "windows" | "windows_nt" => "windows".into(),
        "mac" | "macos" | "darwin" | "osx" => "macos".into(),
        other => other.to_string(),
    }
}

/// 架构归一：`x86_64`/`amd64`/`x64` → x64；`aarch64`/`arm64` → arm64。
pub fn normalize_arch(s: &str) -> String {
    match s.trim().to_ascii_lowercase().as_str() {
        "x86_64" | "amd64" | "x64" | "x86-64" => "x64".into(),
        "aarch64" | "arm64" => "arm64".into(),
        other => other.to_string(),
    }
}

/// 按平台/架构挑安装包（命名规则来自实际 Releases：
/// `AiBOX-v<ver>-windows-x64.exe` / `AiBOX-v<ver>-macos-universal.dmg`）。
///
/// 打分：架构精确命中 2 分、`universal` 通用包 1 分；同分取 releases 顺序靠前者。
pub fn pick_asset<'a>(release: &'a LatestRelease, platform: &str, arch: &str) -> Option<&'a Asset> {
    let pf = normalize_platform(platform);
    let ar = normalize_arch(arch);
    let (needle, ext) = match pf.as_str() {
        "windows" => ("-windows-", ".exe"),
        "macos" => ("-macos-", ".dmg"),
        _ => return None,
    };
    let mut best: Option<(u8, &Asset)> = None;
    for a in &release.assets {
        let name = a.name.to_ascii_lowercase();
        if !name.ends_with(ext) || !name.contains(needle) {
            continue;
        }
        let score = if name.contains(&format!("{needle}{ar}.")) {
            2
        } else if name.contains("-universal.") {
            1
        } else {
            continue;
        };
        match best {
            Some((s, _)) if s >= score => {}
            _ => best = Some((score, a)),
        }
    }
    best.map(|(_, a)| a)
}

// ── 来源白名单（只认本项目 Releases 的 https）────────────────────────

/// 安装包地址是否可下载（**安全红线**）：
/// - 必须 `https://`（http 一律拒绝，防降级到明文）；
/// - `github.com` → 路径必须落在 `/imAiBOX/aibox-app/releases/download/`；
/// - `objects.githubusercontent.com` / `release-assets.githubusercontent.com`
///   （GitHub 资产 CDN，`github.com` 302 之后的目标）→ 放行；
/// - 其他域名（含 `aibox.im` 等第三方镜像）→ 拒绝。
pub fn asset_source_allowed(url: &str) -> bool {
    let Some(rest) = url.trim().strip_prefix("https://") else {
        return false;
    };
    let (host, path) = match rest.split_once('/') {
        Some((h, p)) => (h, format!("/{p}")),
        None => (rest, String::new()),
    };
    let host = host
        .split(':')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match host.as_str() {
        "github.com" => path.starts_with("/imAiBOX/aibox-app/releases/download/"),
        "objects.githubusercontent.com" | "release-assets.githubusercontent.com" => true,
        _ => false,
    }
}

// ── 网络（同步；调用方放 spawn_blocking）─────────────────────────────

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(15))
        .timeout_connect(std::time::Duration::from_secs(8))
        .user_agent(concat!("aibox-app/", env!("CARGO_PKG_VERSION")))
        .build()
}

fn fetch_text(url: &str) -> CoreResult<String> {
    match agent()
        .get(url)
        .set("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(r) => r.into_string().map_err(|e| {
            CoreError::new("SELFUPDATE_BAD_RESPONSE", format!("Read release body: {e}"))
        }),
        Err(ureq::Error::Status(code, _)) => Err(CoreError::new(
            "SELFUPDATE_HTTP_ERROR",
            format!("releases endpoint returned HTTP {code}"),
        )),
        Err(ureq::Error::Transport(t)) => Err(CoreError::new(
            "SELFUPDATE_NET_FAIL",
            format!("Could not reach releases endpoint: {t}"),
        )),
    }
}

/// 打开资产下载流（长超时：安装包几十 MB）。
fn open_stream(url: &str) -> CoreResult<Box<dyn Read + Send>> {
    let a = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(30 * 60))
        .timeout_connect(std::time::Duration::from_secs(10))
        .user_agent(concat!("aibox-app/", env!("CARGO_PKG_VERSION")))
        .build();
    match a.get(url).call() {
        Ok(r) => Ok(Box::new(r.into_reader())),
        Err(ureq::Error::Status(code, _)) => Err(CoreError::new(
            "SELFUPDATE_HTTP_ERROR",
            format!("Asset download returned HTTP {code}"),
        )),
        Err(ureq::Error::Transport(t)) => Err(CoreError::new(
            "SELFUPDATE_NET_FAIL",
            format!("Asset download failed: {t}"),
        )),
    }
}

/// 拉 releases（双源：代理优先 → 直连；`pre` 通道只用直连）。
pub fn check_latest(channel: Channel) -> CoreResult<LatestRelease> {
    check_latest_with(channel, fetch_text)
}

/// `check_latest` 的可注入主体（fetch = 取一个 URL 的响应文本）。
pub fn check_latest_with(
    channel: Channel,
    fetch: impl Fn(&str) -> CoreResult<String>,
) -> CoreResult<LatestRelease> {
    if channel == Channel::Pre {
        let body = fetch(RELEASES_URL)?;
        return parse_release_body(&body, Channel::Pre);
    }
    // 代理源坏体/失败都回落直连（与 update_check 同语义）
    if let Ok(body) = fetch(PROXY_LATEST_URL) {
        if let Ok(rel) = parse_release_body(&body, Channel::Stable) {
            return Ok(rel);
        }
    }
    let body = fetch(LATEST_URL)?;
    parse_release_body(&body, Channel::Stable)
}

// ── 下载 + 校验 + 暂存 ───────────────────────────────────────────────

fn now_ms() -> u64 {
    crate::registry::now_ms() as u64
}

fn remove_quiet(p: &Path) {
    let _ = std::fs::remove_file(p);
}

/// 下载并校验一个 release 的安装包到 `dest_dir`（调用方给 `~/.aibox/updates/<version>/`）。
///
/// 契约（任一步失败都**不留半成品**）：
/// 1. 选包（无匹配 → `SELFUPDATE_NO_ASSET`）；
/// 2. 来源白名单（[`asset_source_allowed`] → 否则 `SELFUPDATE_BAD_SOURCE`）；
/// 3. 摘要在场且合法（否则 `SELFUPDATE_NO_DIGEST` —— 没有摘要等于不知道下了什么）；
/// 4. 流式写入 `<name>.part`（字节数超预期/上限立即中止）；
/// 5. 校验**字节数**（`SELFUPDATE_SIZE_MISMATCH`）与 **sha256**（`SELFUPDATE_DIGEST_MISMATCH`）；
/// 6. `.part` → 正式文件名，写 `ready.json`（版本/摘要/文件名/时间）。
pub fn download_and_verify_with(
    release: &LatestRelease,
    dest_dir: &Path,
    platform: &str,
    arch: &str,
    open: impl Fn(&str) -> CoreResult<Box<dyn Read + Send>>,
    on_progress: impl FnMut(u64, Option<u64>),
) -> CoreResult<StagedRelease> {
    download_and_verify_pref(
        release,
        dest_dir,
        platform,
        arch,
        SourcePref::Auto,
        open,
        on_progress,
    )
}

/// 带源顺序的版本（设置项 `update.source` 通过 [`source`] 传进来）。
///
/// 双源回退语义：**候选按顺序逐个尝试**，任一源下完且 `size` + `sha256` 与
/// GitHub API 公布值一致即通过；两源都失败 → 返回最后一个错误（调用方静默，下轮再试）。
/// 摘要**永远**来自 GitHub API（镜像只提供字节，不可信）。
pub fn download_and_verify_pref(
    release: &LatestRelease,
    dest_dir: &Path,
    platform: &str,
    arch: &str,
    pref: SourcePref,
    open: impl Fn(&str) -> CoreResult<Box<dyn Read + Send>>,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> CoreResult<StagedRelease> {
    let asset = pick_asset(release, platform, arch).ok_or_else(|| {
        CoreError::new(
            "SELFUPDATE_NO_ASSET",
            format!(
                "Release {} has no package for {platform}/{arch}",
                release.version
            ),
        )
    })?;
    if !asset_source_allowed(&asset.url) {
        return Err(CoreError::new(
            "SELFUPDATE_BAD_SOURCE",
            "Package is not served from this project's GitHub Releases over https",
        ));
    }
    // 没有摘要 = 不知道下了什么 → 换源也没意义（镜像同样无从校验）
    let expected = asset.sha256.clone().ok_or_else(|| {
        CoreError::new(
            "SELFUPDATE_NO_DIGEST",
            format!("Release asset {} has no sha256 digest", asset.name),
        )
    })?;
    let expected_size = if asset.size > 0 { Some(asset.size) } else { None };
    let hard_cap = expected_size.unwrap_or(MAX_STAGED_BYTES).min(MAX_STAGED_BYTES);

    std::fs::create_dir_all(dest_dir)
        .map_err(|e| io_err(format!("create staging dir {}", dest_dir.display()), e))?;
    let final_path = dest_dir.join(&asset.name);
    let part_path = dest_dir.join(format!("{}.part", asset.name));
    remove_quiet(&final_path);

    let candidates = asset_candidates(asset, pref);
    if candidates.is_empty() {
        return Err(CoreError::new(
            "SELFUPDATE_BAD_SOURCE",
            "No allowed download source for this package",
        ));
    }

    let mut written: Option<u64> = None;
    let mut last_err: Option<CoreError> = None;
    for url in &candidates {
        // 每个源都从零开始：半成品绝不留到下一次尝试
        remove_quiet(&part_path);
        match copy_stream(url, &part_path, hard_cap, expected_size, &open, &mut on_progress) {
            Ok(n) => {
                if let Some(size) = expected_size {
                    if n != size {
                        remove_quiet(&part_path);
                        last_err = Some(CoreError::new(
                            "SELFUPDATE_SIZE_MISMATCH",
                            format!("Expected {size} bytes, got {n}"),
                        ));
                        continue;
                    }
                }
                match aibox_net::sha256_file(&part_path) {
                    Ok(actual) if actual.eq_ignore_ascii_case(&expected) => {
                        written = Some(n);
                        break;
                    }
                    Ok(_) => {
                        remove_quiet(&part_path);
                        last_err = Some(CoreError::new(
                            "SELFUPDATE_DIGEST_MISMATCH",
                            "Downloaded package does not match the published sha256 digest",
                        ));
                    }
                    Err(e) => {
                        remove_quiet(&part_path);
                        last_err = Some(io_err(format!("hash {}", part_path.display()), e));
                    }
                }
            }
            Err(e) => {
                remove_quiet(&part_path);
                last_err = Some(e);
            }
        }
    }

    let Some(written) = written else {
        return Err(last_err.unwrap_or_else(|| {
            CoreError::new("SELFUPDATE_NET_FAIL", "No download source succeeded")
        }));
    };

    std::fs::rename(&part_path, &final_path).map_err(|e| {
        remove_quiet(&part_path);
        io_err(format!("finalize {}", final_path.display()), e)
    })?;

    let staged = StagedRelease {
        version: release.version.clone(),
        file_name: asset.name.clone(),
        path: final_path.to_string_lossy().into_owned(),
        sha256: expected,
        size: written,
        staged_at_ms: now_ms(),
    };
    let ready = dest_dir.join("ready.json");
    crate::fsops::write_json_atomic(
        &ready,
        &serde_json::to_value(&staged).unwrap_or(serde_json::Value::Null),
    )?;
    Ok(staged)
}

/// 从一个地址把字节流写到 `.part`（只负责「写完整 / 不超上限 / 报进度」；
/// 大小与摘要由调用方校验，因为校验口径对所有源都一样）。
fn copy_stream(
    url: &str,
    part_path: &Path,
    hard_cap: u64,
    expected_size: Option<u64>,
    open: &impl Fn(&str) -> CoreResult<Box<dyn Read + Send>>,
    on_progress: &mut impl FnMut(u64, Option<u64>),
) -> CoreResult<u64> {
    let mut reader = open(url)?;
    let mut file = std::fs::File::create(part_path)
        .map_err(|e| io_err(format!("create {}", part_path.display()), e))?;
    // 64KB 缓冲：19MB 包 ≈ 300 次写；进度按块上抛（UI 不必每字节刷新）
    let mut buf = vec![0u8; 64 * 1024];
    let mut written: u64 = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| io_err("read download stream", e))?;
        if n == 0 {
            break;
        }
        written += n as u64;
        if written > hard_cap {
            return Err(CoreError::new(
                "SELFUPDATE_SIZE_MISMATCH",
                format!("Downloaded more than the announced {hard_cap} bytes"),
            ));
        }
        file.write_all(&buf[..n])
            .map_err(|e| io_err(format!("write {}", part_path.display()), e))?;
        on_progress(written, expected_size);
    }
    file.flush()
        .map_err(|e| io_err(format!("flush {}", part_path.display()), e))?;
    Ok(written)
}

/// 真实 HTTP 版本（`open` = ureq；源顺序取当前设置）。
pub fn download_and_verify(
    release: &LatestRelease,
    dest_dir: &Path,
    platform: &str,
    arch: &str,
    on_progress: impl FnMut(u64, Option<u64>),
) -> CoreResult<StagedRelease> {
    download_and_verify_pref(
        release,
        dest_dir,
        platform,
        arch,
        source(),
        open_stream,
        on_progress,
    )
}

/// 当前进程平台（`windows` / `macos` / …）。
pub fn current_platform() -> &'static str {
    std::env::consts::OS
}

/// 当前进程架构（`x64` / `arm64` / …）。
pub fn current_arch() -> String {
    normalize_arch(std::env::consts::ARCH)
}

// ── 暂存区读取 / 清理 ────────────────────────────────────────────────

/// 读某目录的 `ready.json`（不存在/损坏 → None）。
pub fn read_ready_at(dir: &Path) -> Option<StagedRelease> {
    let text = std::fs::read_to_string(dir.join("ready.json")).ok()?;
    serde_json::from_str::<StagedRelease>(&text).ok()
}

/// 暂存根下所有「已就绪」的版本目录（按版本从新到旧）。
pub fn list_staged_at(root: &Path) -> Vec<StagedRelease> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return out;
    };
    for e in entries.flatten() {
        if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        if let Some(staged) = read_ready_at(&e.path()) {
            out.push(staged);
        }
    }
    out.sort_by(|a, b| version_cmp(&b.version, &a.version));
    out
}

/// 最近一个已就绪的暂存版本（无 → None）。
pub fn latest_staged_at(root: &Path) -> Option<StagedRelease> {
    list_staged_at(root).into_iter().next()
}

/// 只保留最近 `keep` 个版本目录（其余 best-effort 删除；非版本目录**不碰**）。
pub fn prune_old_staging_at(root: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let mut versions: Vec<String> = entries
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .filter_map(|e| e.file_name().to_str().map(String::from))
        .filter(|n| staging_dir_name(n).is_ok())
        .collect();
    versions.sort_by(|a, b| version_cmp(b, a));
    for old in versions.into_iter().skip(keep) {
        let _ = std::fs::remove_dir_all(root.join(old));
    }
}

/// 真实暂存根清理（只留最近 1 个版本）。
pub fn prune_old_staging() {
    prune_old_staging_at(&staging_root(), 1);
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    fn asset(name: &str, sha: Option<&str>, size: u64) -> Asset {
        Asset {
            name: name.into(),
            url: format!("https://github.com/imAiBOX/aibox-app/releases/download/v9.9.9/{name}"),
            size,
            sha256: sha.map(String::from),
        }
    }

    fn release() -> LatestRelease {
        LatestRelease {
            version: "v9.9.9".into(),
            html_url: Some("https://github.com/imAiBOX/aibox-app/releases/tag/v9.9.9".into()),
            assets: vec![
                asset("AiBOX-v9.9.9-macos-universal.dmg", Some(&"a".repeat(64)), 10),
                asset("AiBOX-v9.9.9-windows-x64.exe", Some(&"b".repeat(64)), 6),
            ],
        }
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "aibox-selfupdate-{tag}-{}-{}",
            std::process::id(),
            crate::registry::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    // ── 设置项 ────────────────────────────────────────────────
    #[test]
    fn auto_mode_defaults_to_install_and_rejects_unknown() {
        assert_eq!(auto_from(&serde_json::json!({})), AutoMode::Install);
        assert_eq!(
            auto_from(&serde_json::json!({"update":{"auto":"off"}})),
            AutoMode::Off
        );
        assert_eq!(
            auto_from(&serde_json::json!({"update":{"auto":"nonsense"}})),
            AutoMode::Install,
            "未知值回落默认（自动），不静默变成关闭"
        );
        assert_eq!(AutoMode::parse("download"), Some(AutoMode::Download));
        assert_eq!(AutoMode::parse("AUTO"), Some(AutoMode::Install));
        assert_eq!(AutoMode::parse("maybe"), None);
        assert_eq!(AutoMode::Off.as_str(), "off");
    }

    #[test]
    fn set_auto_at_merges_and_preserves_other_keys() {
        let d = tmpdir("auto");
        let f = d.join("settings.json");
        std::fs::write(&f, r#"{"net":{"useSystemProxy":false}}"#).unwrap();
        set_auto_at(&f, AutoMode::Download).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        assert_eq!(v.pointer("/update/auto").unwrap(), "download");
        assert_eq!(v.pointer("/net/useSystemProxy").unwrap(), false);
        assert_eq!(auto_from(&v), AutoMode::Download);
        let _ = std::fs::remove_dir_all(&d);
    }

    // ── 版本比较（不降级）──────────────────────────────────────
    #[test]
    fn needs_staging_never_downgrades() {
        assert!(needs_staging("0.1.42", "0.1.43"));
        assert!(needs_staging("v0.1.9", "v0.1.10"), "数字段按数值比较");
        assert!(!needs_staging("0.1.43", "0.1.43"), "同版本不重复下载");
        assert!(!needs_staging("0.1.43", "0.1.42"), "旧版本绝不降级");
        assert!(!needs_staging("0.1.43", "v0.1.42"));
    }

    #[test]
    fn version_cmp_orders_numerically() {
        use std::cmp::Ordering;
        assert_eq!(version_cmp("0.1.10", "0.1.9"), Ordering::Greater);
        assert_eq!(version_cmp("v0.1.43", "0.1.43"), Ordering::Equal);
        assert_eq!(version_cmp("0.1.1", "0.1.2"), Ordering::Less);
    }

    #[test]
    fn staging_dir_name_rejects_traversal() {
        assert_eq!(staging_dir_name("v0.1.43").unwrap(), "0.1.43");
        assert!(staging_dir_name("../evil").is_err());
        assert!(staging_dir_name("").is_err());
        assert!(staging_dir_name("..").is_err());
        assert!(staging_dir_name("a/b").is_err());
        assert!(staging_dir_name("keep-me").is_err(), "非版本目录不算版本目录");
        assert_eq!(staging_dir_name("0.1.43-rc1").unwrap(), "0.1.43-rc1");
    }

    // ── releases 解析 ─────────────────────────────────────────
    #[test]
    fn parses_real_release_shape() {
        // 真实 releases/latest 形状（2026-12-08 实读，字段名与 digest 前缀一致）
        let body = r#"{
          "tag_name": "v0.1.42",
          "html_url": "https://github.com/imAiBOX/aibox-app/releases/tag/v0.1.42",
          "assets": [
            {"name":"AiBOX-v0.1.42-macos-universal.dmg","size":15389923,
             "digest":"sha256:7314794d0e07f8bc88d2afdc7621091e32653df6e7fd91eee1ed5d24c45ffea1",
             "browser_download_url":"https://github.com/imAiBOX/aibox-app/releases/download/v0.1.42/AiBOX-v0.1.42-macos-universal.dmg"},
            {"name":"AiBOX-v0.1.42-windows-x64.exe","size":18942976,
             "digest":"sha256:bbf1bed60c7e42fdb34a653246716c6e09c4578d69b7db86b85e5487ada3e84e",
             "browser_download_url":"https://github.com/imAiBOX/aibox-app/releases/download/v0.1.42/AiBOX-v0.1.42-windows-x64.exe"}
          ]
        }"#;
        let rel = parse_release_body(body, Channel::Stable).unwrap();
        assert_eq!(rel.version, "v0.1.42");
        assert_eq!(rel.assets.len(), 2);
        assert_eq!(
            rel.assets[0].sha256.as_deref(),
            Some("7314794d0e07f8bc88d2afdc7621091e32653df6e7fd91eee1ed5d24c45ffea1")
        );
        assert_eq!(rel.assets[1].size, 18942976);
    }

    #[test]
    fn digest_without_prefix_and_garbage() {
        assert_eq!(parse_digest(&"c".repeat(64)), Some("c".repeat(64)));
        assert_eq!(parse_digest(&format!("SHA256:{}", "D".repeat(64))), Some("d".repeat(64)));
        assert_eq!(parse_digest("sha512:abcd"), None);
        assert_eq!(parse_digest(""), None);
    }

    #[test]
    fn missing_tag_is_error() {
        assert_eq!(
            parse_release_body(r#"{"assets":[]}"#, Channel::Stable)
                .unwrap_err()
                .code,
            "SELFUPDATE_BAD_RESPONSE"
        );
        assert!(parse_release_body("nope", Channel::Stable).is_err());
        assert!(parse_release_body("[]", Channel::Pre).is_err(), "pre 通道空列表 → Err");
    }

    #[test]
    fn pre_channel_takes_first_entry() {
        let body = r#"[{"tag_name":"v2.0.0-rc1","assets":[]},{"tag_name":"v1.9.0","assets":[]}]"#;
        assert_eq!(
            parse_release_body(body, Channel::Pre).unwrap().version,
            "v2.0.0-rc1"
        );
    }

    #[test]
    fn release_without_digest_still_parses_but_has_none() {
        let body = r#"{"tag_name":"v1.0.0","assets":[{"name":"AiBOX-v1.0.0-windows-x64.exe","size":1,"browser_download_url":"https://github.com/imAiBOX/aibox-app/releases/download/v1.0.0/AiBOX-v1.0.0-windows-x64.exe"}]}"#;
        let rel = parse_release_body(body, Channel::Stable).unwrap();
        assert_eq!(rel.assets[0].sha256, None);
    }

    // ── 源顺序设置 ───────────────────────────────────────────
    #[test]
    fn source_pref_defaults_and_round_trip() {
        assert_eq!(source_from(&serde_json::json!({})), SourcePref::Auto);
        assert_eq!(
            source_from(&serde_json::json!({"update":{"source":"mirror"}})),
            SourcePref::Mirror
        );
        assert_eq!(
            source_from(&serde_json::json!({"update":{"source":"nonsense"}})),
            SourcePref::Auto,
            "未知值回落默认（GitHub 优先），不静默变成镜像"
        );
        assert_eq!(SourcePref::parse("GITHUB"), Some(SourcePref::Github));
        assert_eq!(SourcePref::parse("mirror"), Some(SourcePref::Mirror));
        assert_eq!(SourcePref::parse("maybe"), None);
        assert_eq!(SourcePref::Mirror.as_str(), "mirror");

        let d = tmpdir("source");
        let f = d.join("settings.json");
        std::fs::write(&f, r#"{"telemetry":{"enabled":false}}"#).unwrap();
        set_source_at(&f, SourcePref::Mirror).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        assert_eq!(v.pointer("/update/source").unwrap(), "mirror");
        assert_eq!(v.pointer("/telemetry/enabled").unwrap(), false, "别的键要保住");
        assert_eq!(source_from(&v), SourcePref::Mirror);
        let _ = std::fs::remove_dir_all(&d);
    }

    // ── 镜像地址 ─────────────────────────────────────────────
    #[test]
    fn mirror_url_and_whitelist() {
        let a = asset("AiBOX-v9.9.9-windows-x64.exe", Some(&"a".repeat(64)), 1);
        assert_eq!(
            mirror_url(&a.name).unwrap(),
            "https://aibox.im/dl/AiBOX-v9.9.9-windows-x64.exe"
        );
        assert!(mirror_url("../../etc/passwd").is_none());
        assert!(mirror_url("a/b.exe").is_none());
        assert!(mirror_url("").is_none());
        assert!(mirror_source_allowed(
            "https://aibox.im/dl/AiBOX-v9.9.9-macos-universal.dmg"
        ));
        assert!(!mirror_source_allowed("http://aibox.im/dl/x.dmg"), "http 不行");
        assert!(!mirror_source_allowed("https://aibox.im/dl/a/b.dmg"), "多段路径不行");
        assert!(!mirror_source_allowed("https://evil.example.com/dl/x.dmg"));
        assert!(!mirror_source_allowed("https://aibox.im/other/x.dmg"));
    }

    #[test]
    fn asset_candidates_order_per_pref() {
        let a = asset("AiBOX-v9.9.9-windows-x64.exe", Some(&"a".repeat(64)), 1);
        let github = a.url.clone();
        let mirror = mirror_url(&a.name).unwrap();
        assert_eq!(
            asset_candidates(&a, SourcePref::Auto),
            vec![github.clone(), mirror.clone()],
            "默认 GitHub 优先"
        );
        assert_eq!(
            asset_candidates(&a, SourcePref::Mirror),
            vec![mirror.clone(), github.clone()],
            "镜像优先但保留直连兜底"
        );
        assert_eq!(
            asset_candidates(&a, SourcePref::Github),
            vec![github],
            "只走 GitHub（镜像出问题时）"
        );
        // 资产地址本身不合规 → 只剩镜像候选（但 BAD_SOURCE 在下载前已拦）
        let mut bad = a.clone();
        bad.url = "https://evil.example.com/x.exe".into();
        assert_eq!(asset_candidates(&bad, SourcePref::Auto), vec![mirror]);
    }

    // ── 选包 ─────────────────────────────────────────────────
    #[test]
    fn picks_platform_package() {
        let rel = release();
        assert_eq!(
            pick_asset(&rel, "windows", "x86_64").unwrap().name,
            "AiBOX-v9.9.9-windows-x64.exe"
        );
        assert_eq!(
            pick_asset(&rel, "macOS", "aarch64").unwrap().name,
            "AiBOX-v9.9.9-macos-universal.dmg",
            "universal 包对 arm64 同样适用"
        );
        assert!(pick_asset(&rel, "linux", "x64").is_none());
        // 架构不匹配又没有 universal → 无包
        let only_arm = LatestRelease {
            version: "v1.0.0".into(),
            html_url: None,
            assets: vec![asset("AiBOX-v1.0.0-windows-arm64.exe", None, 1)],
        };
        assert!(pick_asset(&only_arm, "windows", "x64").is_none());
        assert!(pick_asset(&only_arm, "windows", "arm64").is_some());
    }

    #[test]
    fn asset_selection_prefers_exact_arch_over_universal() {
        let rel = LatestRelease {
            version: "v1.0.0".into(),
            html_url: None,
            assets: vec![
                asset("AiBOX-v1.0.0-macos-universal.dmg", None, 1),
                asset("AiBOX-v1.0.0-macos-x64.dmg", None, 1),
            ],
        };
        assert_eq!(
            pick_asset(&rel, "macos", "x64").unwrap().name,
            "AiBOX-v1.0.0-macos-x64.dmg"
        );
        assert_eq!(
            pick_asset(&rel, "macos", "arm64").unwrap().name,
            "AiBOX-v1.0.0-macos-universal.dmg"
        );
    }

    // ── 来源白名单 ───────────────────────────────────────────
    #[test]
    fn only_https_project_releases_allowed() {
        assert!(asset_source_allowed(
            "https://github.com/imAiBOX/aibox-app/releases/download/v0.1.42/AiBOX-v0.1.42-windows-x64.exe"
        ));
        assert!(asset_source_allowed(
            "https://objects.githubusercontent.com/github-production-release-asset-2e65be/x"
        ));
        assert!(!asset_source_allowed(
            "http://github.com/imAiBOX/aibox-app/releases/download/v1/x.exe"
        ), "http 一律拒绝");
        assert!(!asset_source_allowed(
            "https://github.com/someone-else/aibox-app/releases/download/v1/x.exe"
        ), "别人的仓库不行");
        assert!(!asset_source_allowed(
            "https://evil.example.com/imAiBOX/aibox-app/releases/download/v1/x.exe"
        ));
        assert!(!asset_source_allowed("https://aibox.im/download/x.exe"));
        assert!(!asset_source_allowed(""));
    }

    // ── 双源 ─────────────────────────────────────────────────
    #[test]
    fn proxy_first_then_direct() {
        let calls = std::cell::RefCell::new(Vec::new());
        let body = r#"{"tag_name":"v0.1.42","assets":[]}"#;
        let rel = check_latest_with(Channel::Stable, |u| {
            calls.borrow_mut().push(u.to_string());
            Ok(body.to_string())
        })
        .unwrap();
        assert_eq!(rel.version, "v0.1.42");
        assert_eq!(calls.into_inner(), vec![PROXY_LATEST_URL], "代理健康时不碰直连");

        let calls = std::cell::RefCell::new(Vec::new());
        let rel = check_latest_with(Channel::Stable, |u| {
            calls.borrow_mut().push(u.to_string());
            if u == PROXY_LATEST_URL {
                Ok("<html>oops</html>".to_string())
            } else {
                Ok(body.to_string())
            }
        })
        .unwrap();
        assert_eq!(rel.version, "v0.1.42");
        assert_eq!(calls.into_inner(), vec![PROXY_LATEST_URL, LATEST_URL]);

        // pre 通道只走直连
        let calls = std::cell::RefCell::new(Vec::new());
        let _ = check_latest_with(Channel::Pre, |u| {
            calls.borrow_mut().push(u.to_string());
            Ok(r#"[{"tag_name":"v2.0.0","assets":[]}]"#.to_string())
        });
        assert_eq!(calls.into_inner(), vec![RELEASES_URL]);
    }

    // ── 下载 + 校验 ───────────────────────────────────────────
    fn open_bytes(data: &'static [u8]) -> impl Fn(&str) -> CoreResult<Box<dyn Read + Send>> {
        move |_url| Ok(Box::new(std::io::Cursor::new(data)) as Box<dyn Read + Send>)
    }

    #[test]
    fn stages_when_digest_and_size_match() {
        let d = tmpdir("ok");
        let payload: &'static [u8] = b"aibox-updater-fixture"; // 20 bytes
        let sha = aibox_net::sha256_hex(payload);
        let rel = LatestRelease {
            version: "v0.1.44".into(),
            html_url: None,
            assets: vec![asset(
                "AiBOX-v0.1.44-windows-x64.exe",
                Some(&sha),
                payload.len() as u64,
            )],
        };
        let dir = staging_dir_at(&d, &rel.version).unwrap();
        let mut progress = Vec::new();
        let staged = download_and_verify_with(
            &rel,
            &dir,
            "windows",
            "x64",
            open_bytes(payload),
            |done, total| progress.push((done, total)),
        )
        .unwrap();
        assert_eq!(staged.sha256, sha);
        assert_eq!(staged.size, payload.len() as u64);
        assert!(Path::new(&staged.path).is_file());
        assert!(!dir.join("AiBOX-v0.1.44-windows-x64.exe.part").exists());
        assert!(!progress.is_empty(), "进度至少回调一次");
        // ready.json 可回读
        let ready = read_ready_at(&dir).unwrap();
        assert_eq!(ready, staged);
        assert_eq!(latest_staged_at(&d).unwrap().version, "v0.1.44");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn digest_mismatch_fails_and_cleans_up() {
        let d = tmpdir("bad-digest");
        let payload: &'static [u8] = b"tampered";
        let rel = LatestRelease {
            version: "v0.1.44".into(),
            html_url: None,
            assets: vec![asset(
                "AiBOX-v0.1.44-windows-x64.exe",
                Some(&"0".repeat(64)),
                payload.len() as u64,
            )],
        };
        let dir = staging_dir_at(&d, &rel.version).unwrap();
        let err = download_and_verify_with(&rel, &dir, "windows", "x64", open_bytes(payload), |_, _| {})
            .unwrap_err();
        assert_eq!(err.code, "SELFUPDATE_DIGEST_MISMATCH");
        // 半成品与成品都不留
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(left.is_empty(), "失败后目录应为空，实际 {left:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn size_mismatch_fails_before_hashing() {
        let d = tmpdir("bad-size");
        let payload: &'static [u8] = b"short";
        let sha = aibox_net::sha256_hex(payload);
        let rel = LatestRelease {
            version: "v0.1.44".into(),
            html_url: None,
            assets: vec![asset(
                "AiBOX-v0.1.44-windows-x64.exe",
                Some(&sha),
                payload.len() as u64 + 5, // 上游声明更大
            )],
        };
        let dir = staging_dir_at(&d, &rel.version).unwrap();
        let err = download_and_verify_with(&rel, &dir, "windows", "x64", open_bytes(payload), |_, _| {})
            .unwrap_err();
        assert_eq!(err.code, "SELFUPDATE_SIZE_MISMATCH");
        assert!(!dir.join("AiBOX-v0.1.44-windows-x64.exe.part").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_digest_or_asset_or_bad_source_is_rejected() {
        let d = tmpdir("guards");
        let payload: &'static [u8] = b"x";
        // 无摘要
        let no_digest = LatestRelease {
            version: "v1.0.0".into(),
            html_url: None,
            assets: vec![asset("AiBOX-v1.0.0-windows-x64.exe", None, 1)],
        };
        let dir = staging_dir_at(&d, &no_digest.version).unwrap();
        assert_eq!(
            download_and_verify_with(&no_digest, &dir, "windows", "x64", open_bytes(payload), |_, _| {})
                .unwrap_err()
                .code,
            "SELFUPDATE_NO_DIGEST"
        );
        // 无匹配包
        assert_eq!(
            download_and_verify_with(&no_digest, &dir, "linux", "x64", open_bytes(payload), |_, _| {})
                .unwrap_err()
                .code,
            "SELFUPDATE_NO_ASSET"
        );
        // 来源不是本项目 Releases
        let mut bad = no_digest.clone();
        bad.assets[0].sha256 = Some("a".repeat(64));
        bad.assets[0].url = "https://evil.example.com/x.exe".into();
        assert_eq!(
            download_and_verify_with(&bad, &dir, "windows", "x64", open_bytes(payload), |_, _| {})
                .unwrap_err()
                .code,
            "SELFUPDATE_BAD_SOURCE"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn network_error_leaves_no_partial_file() {
        let d = tmpdir("net");
        let rel = release();
        let dir = staging_dir_at(&d, &rel.version).unwrap();
        let err = download_and_verify_with(
            &rel,
            &dir,
            "windows",
            "x64",
            |_u| Err(CoreError::new("SELFUPDATE_NET_FAIL", "down")),
            |_, _| {},
        )
        .unwrap_err();
        assert_eq!(err.code, "SELFUPDATE_NET_FAIL");
        let left = std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(0);
        assert_eq!(left, 0, "网络失败不留 .part");
        let _ = std::fs::remove_dir_all(&d);
    }

    // ── 双源回退（GitHub 失败 → 镜像成功）────────────────────
    #[test]
    fn falls_back_to_mirror_when_github_fails() {
        let d = tmpdir("mirror-fallback");
        let payload: &'static [u8] = b"aibox-updater-fixture";
        let sha = aibox_net::sha256_hex(payload);
        let rel = LatestRelease {
            version: "v0.1.44".into(),
            html_url: None,
            assets: vec![asset(
                "AiBOX-v0.1.44-windows-x64.exe",
                Some(&sha),
                payload.len() as u64,
            )],
        };
        let dir = staging_dir_at(&d, &rel.version).unwrap();
        let calls = std::cell::RefCell::new(Vec::<String>::new());
        let staged = download_and_verify_pref(
            &rel,
            &dir,
            "windows",
            "x64",
            SourcePref::Auto,
            |url| {
                calls.borrow_mut().push(url.to_string());
                if url.contains("github.com") {
                    Err(CoreError::new("SELFUPDATE_NET_FAIL", "blocked"))
                } else {
                    Ok(Box::new(std::io::Cursor::new(payload)) as Box<dyn Read + Send>)
                }
            },
            |_, _| {},
        )
        .unwrap();

        assert_eq!(staged.sha256, sha);
        assert_eq!(staged.size, payload.len() as u64);
        assert!(Path::new(&staged.path).is_file());
        let seen = calls.into_inner();
        assert_eq!(seen.len(), 2, "先 GitHub 再镜像");
        assert!(seen[0].contains("github.com"));
        assert!(seen[1].starts_with(MIRROR_BASE));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn mirror_bytes_are_verified_against_github_digest() {
        let d = tmpdir("mirror-tampered");
        let payload: &'static [u8] = b"tampered-mirror-payload";
        let expected_sha = aibox_net::sha256_hex(b"real-release-bytes");
        let rel = LatestRelease {
            version: "v0.1.44".into(),
            html_url: None,
            assets: vec![asset(
                "AiBOX-v0.1.44-macos-universal.dmg",
                Some(&expected_sha),
                payload.len() as u64,
            )],
        };
        let dir = staging_dir_at(&d, &rel.version).unwrap();
        let err = download_and_verify_pref(
            &rel,
            &dir,
            "macos",
            "arm64",
            SourcePref::Auto,
            |url| {
                if url.contains("github.com") {
                    Err(CoreError::new("SELFUPDATE_NET_FAIL", "blocked"))
                } else {
                    Ok(Box::new(std::io::Cursor::new(payload)) as Box<dyn Read + Send>)
                }
            },
            |_, _| {},
        )
        .unwrap_err();
        assert_eq!(
            err.code, "SELFUPDATE_DIGEST_MISMATCH",
            "镜像的字节不可信：摘要只认 GitHub API"
        );
        let left = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(left, 0, "两个源都失败 → 不留半成品");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn mirror_first_pref_tries_mirror_before_github() {
        let d = tmpdir("mirror-first");
        let payload: &'static [u8] = b"mirror-first-payload";
        let sha = aibox_net::sha256_hex(payload);
        let rel = LatestRelease {
            version: "v0.1.44".into(),
            html_url: None,
            assets: vec![asset(
                "AiBOX-v0.1.44-windows-x64.exe",
                Some(&sha),
                payload.len() as u64,
            )],
        };
        let dir = staging_dir_at(&d, &rel.version).unwrap();
        let calls = std::cell::RefCell::new(Vec::<String>::new());
        let staged = download_and_verify_pref(
            &rel,
            &dir,
            "windows",
            "x64",
            SourcePref::Mirror,
            |url| {
                calls.borrow_mut().push(url.to_string());
                // 镜像挂了 → 必须回退 GitHub 直连
                if url.starts_with(MIRROR_BASE) {
                    Err(CoreError::new("SELFUPDATE_HTTP_ERROR", "mirror 404"))
                } else {
                    Ok(Box::new(std::io::Cursor::new(payload)) as Box<dyn Read + Send>)
                }
            },
            |_, _| {},
        )
        .unwrap();
        assert_eq!(staged.sha256, sha);
        let seen = calls.into_inner();
        assert_eq!(seen.len(), 2);
        assert!(seen[0].starts_with(MIRROR_BASE));
        assert!(seen[1].contains("github.com"));
        let _ = std::fs::remove_dir_all(&d);
    }

    // ── 清理 ─────────────────────────────────────────────────
    #[test]
    fn prune_keeps_newest_version_only() {
        let d = tmpdir("prune");
        for v in ["0.1.40", "0.1.42", "v0.1.43"] {
            let dir = d.join(staging_dir_name(v).unwrap());
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("ready.json"),
                serde_json::to_string(&StagedRelease {
                    version: v.into(),
                    file_name: "x.exe".into(),
                    path: dir.join("x.exe").to_string_lossy().into_owned(),
                    sha256: "a".repeat(64),
                    size: 1,
                    staged_at_ms: NOW,
                })
                .unwrap(),
            )
            .unwrap();
        }
        // 非版本目录不碰
        std::fs::create_dir_all(d.join("keep-me")).unwrap();
        prune_old_staging_at(&d, 1);
        let mut names: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["0.1.43".to_string(), "keep-me".to_string()]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn list_staged_orders_newest_first_and_ignores_garbage() {
        let d = tmpdir("list");
        std::fs::create_dir_all(d.join("0.1.9")).unwrap();
        std::fs::write(
            d.join("0.1.9/ready.json"),
            r#"{"version":"0.1.9","fileName":"a.exe","path":"/a","sha256":"aa","size":1,"stagedAtMs":1}"#,
        )
        .unwrap();
        std::fs::create_dir_all(d.join("0.1.10")).unwrap();
        std::fs::write(
            d.join("0.1.10/ready.json"),
            r#"{"version":"0.1.10","fileName":"b.exe","path":"/b","sha256":"bb","size":1,"stagedAtMs":2}"#,
        )
        .unwrap();
        std::fs::create_dir_all(d.join("junk")).unwrap();
        std::fs::write(d.join("junk/ready.json"), "not json").unwrap();
        let list = list_staged_at(&d);
        assert_eq!(
            list.iter().map(|s| s.version.as_str()).collect::<Vec<_>>(),
            vec!["0.1.10", "0.1.9"]
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
