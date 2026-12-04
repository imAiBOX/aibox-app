//! `scan_system`（SCAN / ScanReport）：OS/磁盘/内存/Node/Git/WSL/Python/VS Code/
//! 已装应用/端口 18789 占用。**cfg(windows) 与 cfg(unix) 双实现**；解析器为纯函数可单测。
//!
//! `checks[].human` = i18n key（`scan.<id>`，TS 侧翻译；id 清单：
//! os/arch/disk/mem/node/git/port/installed —— 与 src/locales 既有 key 对齐；
//! `wsl` 仅 Windows 产出：WSL 是 Windows-only 概念，非 Windows 平台不产出该项，
//! 否则每个 mac 用户的体检表/确认页都会多一条恒 Warn 的「WSL」）。
//!
//! Python 与 VS Code 只进顶层 `python` / `vscode` 字段（**不进 checks[]**）：它们不是
//! 机器体检项，而是「装 Python 类 / VS Code 扩展类应用前」的前置提示数据源 —— 由 PLAN 页
//! 按目标应用的 `package.requires.python` / `package.requires.vscode` 判定并给人话提示
//! （不阻断：PATH 里没有 ≠ 用户没有）。

use std::io::Read;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use crate::err::{io_err, CoreError, CoreResult};
use crate::paths;

/// ScanReport。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanReport {
    pub os: OsInfo,
    pub disk_free_gb: f64,
    pub mem_total_gb: f64,
    pub node: ToolInfo,
    pub git: ToolInfo,
    /// 主机 Python（unix: `python3`→`python`；windows: `python`→`py -3`）。
    /// 只报「有没有 / 什么版本」，**不判 ok** —— 满不满足取决于目标应用的 requires.python。
    pub python: ToolInfo,
    /// 用户级 python 可跑候选（版本降序、前 5；PLAN 按 `requires.python` 挑
    /// 「安装实际会用的」——满足 → 不出前提卡；无满足 → exec 回退最高，卡片同口径）。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub python_candidates: Vec<ToolCandidateInfo>,
    /// 主机 VS Code CLI（unix `code --version`；windows `cmd /C code --version`，覆盖 `code.cmd` 包装）。
    /// 只报「有没有 / 什么版本」，**不判 ok** —— 满不满足取决于目标应用的 requires.vscode。
    /// 装了 VS Code 但没把 `code` 装进 PATH（macOS 未跑 shell command）→ installed=false，
    /// 由 PLAN 提示文案解释（不阻断）。
    pub vscode: ToolInfo,
    /// 用户级 node 可跑候选（同 `python_candidates`，按 `requires.node`）。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub node_candidates: Vec<ToolCandidateInfo>,
    pub wsl: WslInfo,
    pub installed_apps: Vec<InstalledApp>,
    pub port18789: PortInfo,
    pub checks: Vec<Check>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OsInfo {
    pub platform: String,
    pub version: String,
    pub arch: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolInfo {
    pub installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// 满足目标应用 runtime 要求（ok=满足目标应用 runtime）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// 发现候选（wire）：可跑的用户级安装位 + 实测版本 —— PLAN 按 requires 挑
/// 「安装实际会用的那个」（与 exec 注入同口径）。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ToolCandidateInfo {
    pub path: String,
    pub version: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WslInfo {
    pub installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distros: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledApp {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortInfo {
    pub occupied: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub id: String,
    pub level: Level,
    /// i18n key（`scan.<id>`；TS 翻译）
    pub human: String,
}

fn check(id: &str, level: Level) -> Check {
    Check {
        id: id.to_string(),
        level,
        human: format!("scan.{id}"),
    }
}

/// GB 换算（1 位小数）。
fn to_gb(bytes: u64) -> f64 {
    (bytes as f64 / 1_073_741_824.0 * 10.0).round() / 10.0
}

// ── 纯函数解析器（单测锁语义）────────────────────────────────────────────

/// `/proc/meminfo` → MemTotal（kB）。
pub fn parse_meminfo_kb(text: &str) -> Option<u64> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb);
        }
    }
    None
}

/// `df -kP` 输出 → 可用字节（取第一个含 `NN%` 的数据行，`avail` 字段 ×1024）。
pub fn parse_df_avail_kb(text: &str) -> Option<u64> {
    for line in text.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        let Some(cap_idx) = tokens.iter().position(|t| t.ends_with('%') && t.len() > 1) else {
            continue; // 表头行没有 %
        };
        // tokens: [..., blocks, used, avail, cap%, mounted...]
        if cap_idx < 3 {
            continue;
        }
        let avail: u64 = tokens[cap_idx - 1].parse().ok()?;
        let used: u64 = tokens[cap_idx - 2].parse().ok()?;
        let blocks: u64 = tokens[cap_idx - 3].parse().ok()?;
        if used + avail <= blocks + 1 {
            return Some(avail);
        }
    }
    None
}

/// `node --version` → `v26.13.0`。
pub fn parse_node_version(out: &str) -> Option<String> {
    let v = out.trim().lines().last()?.trim();
    if regex::Regex::new(r"^v\d+\.\d+\.\d+")
        .map(|re| re.is_match(v))
        .unwrap_or(false)
    {
        return Some(v.to_string());
    }
    None
}

/// `git --version` → `2.56.0.windows.4` 等。
pub fn parse_git_version(out: &str) -> Option<String> {
    let v = out.trim().lines().last()?.trim();
    v.strip_prefix("git version ").map(|s| s.to_string())
}

/// `python3 --version` → `3.9.6`（`Python 3.11.2` / `Python 3.13.0rc1` → `3.13.0`）。
/// 输出里找不到 `Python X.Y…` / 版本段不合法 → None（调用方仍记 installed=true）。
pub fn parse_python_version(out: &str) -> Option<String> {
    let line = out
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("Python "))?;
    let rest = &line["Python ".len()..];
    // 取前导 数字/点（容忍 `3.13.0rc1` 这类预发布后缀）；至少 X.Y 两段才认
    let ver: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let ver = ver.trim_end_matches('.');
    let parts: Vec<&str> = ver.split('.').collect();
    if parts.len() < 2 || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    Some(ver.to_string())
}

/// `code --version` → `1.101.2`（首行就是版本号，后续 commit hash / 时间戳行忽略）。
/// 首行取不出 `X.Y…` → None（调用方仍记 installed=true，**不臆造**版本）。
pub fn parse_vscode_version(out: &str) -> Option<String> {
    let line = out.lines().map(str::trim).find(|l| !l.is_empty())?;
    // 取前导 数字/点（容忍 `1.102.0-insider` 这类后缀）；至少 X.Y 两段才认
    let ver: String = line
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let ver = ver.trim_end_matches('.');
    let parts: Vec<&str> = ver.split('.').collect();
    if parts.len() < 2 || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    Some(ver.to_string())
}

/// Node 版本是否满足 OpenClaw runtime（≥24.22.1 <25 / ≥26.12.1 / ≥27）。
pub fn node_ok(version: &str) -> bool {
    let Some(v) = parse_node_version(version) else {
        return false;
    };
    let nums: Vec<u64> = v
        .trim_start_matches('v')
        .split('.')
        .filter_map(|p| p.parse::<u64>().ok())
        .collect();
    let (Some(&major), minor, patch) = (
        nums.first(),
        nums.get(1).copied().unwrap_or(0),
        nums.get(2).copied().unwrap_or(0),
    ) else {
        return false;
    };
    match major {
        24 => minor > 22 || (minor == 22 && patch >= 1),
        26 => minor > 12 || (minor == 12 && patch >= 1),
        27.. => true,
        _ => false, // 22/23/25 及更早：官方明确 unsupported
    }
}

/// `/etc/os-release` → PRETTY_NAME。
pub fn parse_os_release(text: &str) -> String {
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("PRETTY_NAME=") {
            return v.trim().trim_matches('"').to_string();
        }
    }
    String::new()
}

/// `cmd /C ver` → `10.0.26100`。
pub fn parse_windows_ver(out: &str) -> Option<String> {
    let re = regex::Regex::new(r"Version (\d+\.\d+\.\d+)").ok()?;
    re.captures(out)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

/// Windows 构建号 ≥19045 = Win10 20H2+（最低要求）。
pub fn windows_build_ok(ver: &str) -> bool {
    ver.split('.')
        .nth(2)
        .and_then(|b| b.parse::<u32>().ok())
        .map(|b| b >= 19045)
        .unwrap_or(true) // 解析不了不拦
}

/// `wsl -l -q`（UTF-16LE 输出）→ 发行版列表。
/// 判定字节流是否为 UTF-16LE（无 BOM）。
///
/// `wsl -l -q` 的输出编码不固定：有的带 UTF-16LE BOM（FF FE），有的**不带 BOM**。
/// 不带 BOM 时若直接按 UTF-8 解读，每个 ASCII 字符后面会多出一个 NUL
/// （"Ubuntu" → "U\0b\0u\0n\0t\0u\0"），发行版名直接变乱码。
///
/// 判据：按 2 字节分组，第二个字节为 0 的比例达阈值即认为是 UTF-16LE
/// （ASCII 文本的 UTF-16LE 表示里，高位字节恒为 0）。
fn looks_utf16le(bytes: &[u8]) -> bool {
    let pairs = bytes.len() / 2;
    if pairs == 0 {
        return false;
    }
    let high_zero = bytes.chunks_exact(2).filter(|c| c[1] == 0).count();
    high_zero * 100 / pairs >= 30
}

pub fn parse_wsl_distros(bytes: &[u8]) -> Vec<String> {
    // BOM 版：FF FE + UTF-16LE
    let (body, had_bom) = if bytes.starts_with(&[0xFF, 0xFE]) {
        (&bytes[2..], true)
    } else {
        (bytes, false)
    };
    // 无 BOM 但实为 UTF-16LE：按 16 位小端解码（带 BOM 时也走同一路径，行为一致）
    let text = if had_bom || looks_utf16le(body) {
        let units: Vec<u16> = body
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16(&units).unwrap_or_default()
    } else {
        String::from_utf8_lossy(body).into_owned()
    };
    text.lines()
        .map(|l| l.trim().trim_end_matches('\0').to_string())
        .filter(|l| {
            !l.is_empty()
                && !l.eq_ignore_ascii_case("Windows Subsystem for Linux Distributions:")
                && !l.starts_with("Copyright")
        })
        .collect()
}

/// `ss -ltnp` / `netstat -ano` 行 → 端口监听者（unix：pid+进程名）。
pub fn parse_ss_listener(text: &str, port: u16) -> Option<String> {
    let needle = format!(":{port} ");
    for line in text.lines() {
        if !line.contains(&needle) && !line.trim_end().ends_with(&format!(":{port}")) {
            continue;
        }
        // users:(("node",pid=123,fd=5))
        if let Some(s) = line.find("users:(") {
            let seg = &line[s + 7..];
            if let Some(e) = seg.find(')') {
                let seg = &seg[..e];
                let name = seg
                    .split(',')
                    .next()
                    .unwrap_or("")
                    .trim_matches(|c| c == '"' || c == '(')
                    .to_string();
                if !name.is_empty() {
                    return Some(name);
                }
            }
        }
        return Some(String::new());
    }
    None
}

/// `netstat -ano`（Windows）→ 监听该端口的 PID。
pub fn parse_netstat_pid(text: &str, port: u16) -> Option<u32> {
    let needle = format!(":{port}");
    for line in text.lines() {
        let t = line.split_whitespace().collect::<Vec<_>>();
        if t.len() < 5 {
            continue;
        }
        // TCP  127.0.0.1:18789  0.0.0.0:0  LISTENING  1234
        if t[0].eq_ignore_ascii_case("TCP")
            && t[1].ends_with(&needle)
            && t[3].eq_ignore_ascii_case("LISTENING")
        {
            if let Ok(pid) = t[4].parse::<u32>() {
                return Some(pid);
            }
        }
    }
    None
}

/// `tasklist /FI "PID eq N" /NH` → 进程名。
pub fn parse_tasklist(out: &str, pid: u32) -> Option<String> {
    for line in out.lines() {
        let t = line.split_whitespace().collect::<Vec<_>>();
        if t.len() >= 2 && t[1].parse::<u32>().ok() == Some(pid) {
            return Some(t[0].to_string());
        }
    }
    None
}

// ── 实装 ──────────────────────────────────────────────────────────────

fn run_capture(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn os_info() -> OsInfo {
    let arch = std::env::consts::ARCH;
    let arch = match arch {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    }
    .to_string();

    #[cfg(windows)]
    {
        let version = run_capture("cmd", &["/C", "ver"])
            .and_then(|o| parse_windows_ver(&o))
            .unwrap_or_else(|| "10.0".to_string());
        return OsInfo {
            platform: "windows".into(),
            version,
            arch,
        };
    }
    #[cfg(target_os = "macos")]
    {
        let version = run_capture("sw_vers", &["-productVersion"]).unwrap_or_default();
        return OsInfo {
            platform: "macos".into(),
            version: version.trim().to_string(),
            arch,
        };
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let version = std::fs::read_to_string("/etc/os-release")
            .map(|t| parse_os_release(&t))
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                run_capture("uname", &["-sr"])
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default()
            });
        OsInfo {
            platform: "linux".into(),
            version,
            arch,
        }
    }
}

fn disk_free_bytes() -> u64 {
    let home = paths::home_dir();
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let wide: Vec<u16> = home
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut free: u64 = 0;
        let mut total_free: u64 = 0;
        let mut total: u64 = 0;
        unsafe {
            if GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total_free, &mut total) != 0 {
                return free;
            }
        }
    }
    // unix：df -kP（macOS/Linux 通用）
    if let Some(kb) =
        run_capture("df", &["-kP", &home.to_string_lossy()]).and_then(|o| parse_df_avail_kb(&o))
    {
        return kb * 1024;
    }
    0
}

fn mem_total_bytes() -> u64 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        unsafe {
            if GlobalMemoryStatusEx(&mut status) != 0 {
                return status.ullTotalPhys;
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(kb) = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|t| parse_meminfo_kb(&t))
        {
            return kb * 1024;
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(v) =
            run_capture("sysctl", &["-n", "hw.memsize"]).and_then(|o| o.trim().parse::<u64>().ok())
        {
            return v;
        }
    }
    0
}

fn tool_info(program: &str, args: &[&str]) -> ToolInfo {
    match run_capture(program, args) {
        Some(out) => {
            let version = if program == "node" {
                parse_node_version(&out)
            } else if program == "git" {
                parse_git_version(&out)
            } else {
                Some(out.trim().to_string())
            };
            ToolInfo {
                installed: true,
                version,
                ok: None,
                note: None,
            }
        }
        None => ToolInfo {
            installed: false,
            version: None,
            ok: None,
            note: None,
        },
    }
}

/// python 候选命令（按平台）：unix 先 `python3` 再 `python`；windows 先 `python` 再 `py -3`。
#[cfg(windows)]
fn python_candidates() -> [(&'static str, &'static [&'static str]); 2] {
    [("python", &["--version"]), ("py", &["-3", "--version"])]
}

#[cfg(not(windows))]
fn python_candidates() -> [(&'static str, &'static [&'static str]); 2] {
    [("python3", &["--version"]), ("python", &["--version"])]
}

/// 单个 python 候选命令探测。
/// - 命令不存在 → `installed=false`；
/// - 有输出但解析不出版本 → `installed=true` + `version=None`（**不臆造**版本）；
/// - stdout 空则读 stderr（老版本 python 把 `--version` 打到 stderr）；
///   两边都空（如 Windows 的 Microsoft Store 占位 python）→ 当作没装，继续试下一个候选。
fn python_probe(program: &str, args: &[&str]) -> ToolInfo {
    let absent = ToolInfo {
        installed: false,
        version: None,
        ok: None,
        note: None,
    };
    let Ok(out) = Command::new(program).args(args).output() else {
        return absent;
    };
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    if text.trim().is_empty() {
        text = String::from_utf8_lossy(&out.stderr).into_owned();
    }
    if text.trim().is_empty() {
        return absent;
    }
    ToolInfo {
        installed: true,
        version: parse_python_version(&text),
        ok: None,
        note: None,
    }
}

/// 主机 Python 探测（不判 ok：满不满足取决于目标应用的 requires.python）。
/// 先走「用户工具发现」（安装位候选 + 实跑验证 + 最高版本），一个都没有再回退到系统
/// PATH 上的裸命令（unix `python3`→`python`；windows `python`→`py -3`）。
/// `found` = 一轮发现的全部可跑候选（降序）——scan 同轮派生 ToolInfo 与 `pythonCandidates`，
/// 不跑两遍发现（预算/一致性）。
fn python_info_from(found: &[DiscoveredTool]) -> ToolInfo {
    if let Some(best) = found.first() {
        return ToolInfo {
            installed: true,
            version: Some(best.version.clone()),
            ok: None,
            note: None,
        };
    }
    for (program, args) in python_candidates() {
        let info = python_probe(program, args);
        if info.installed {
            return info;
        }
    }
    ToolInfo {
        installed: false,
        version: None,
        ok: None,
        note: None,
    }
}

// ── 用户工具发现（python / node）──────────────────────────────────────────────
//
// AiBOX GUI（launchd PATH = `/usr/bin:/bin:/usr/sbin:/sbin`）与 SSH 非交互 shell 都读不到
// 用户级安装位：官方安装器的 python（`/Library/Frameworks/Python.framework/Versions/*`）、
// 用户态 node（`~/.local/lib/node/bin` → `~/.local/bin/node`）都不在 PATH 里 → 体检报
// 「没装 / 检测到 3.9.6」，装机子进程也找不到 → python 前提卡死循环（装完还是 3.9.6）。
//
// 这里枚举**用户级安装位**候选，逐个实跑 `--version` 验证（2s 超时）：不存在 / 坏软链 /
// 非零退出 / 解析不出版本一律淘汰（mac `~/.local/bin/python3` 就是坏软链，rc=137），
// 取**版本最高且能跑**的那个（并列取候选顺序靠前者），产出 {path, dir, version}。

/// 一个可执行候选（完整路径 + `--version` 参数）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCandidate {
    pub program: PathBuf,
    pub args: Vec<String>,
}

/// 发现结果：能跑 + 版本最高的那个候选。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredTool {
    pub path: PathBuf,
    /// 所在目录（子进程 PATH 前置用）。
    pub dir: PathBuf,
    pub version: String,
}

/// 单个候选的 `--version` 实跑验证：(stdout, stderr)；启动失败 / 超时 2s → None。
///
/// 退出码非 0 一律淘汰（坏软链在 mac 上是 rc=137 SIGKILL；Store 占位 python 也是非 0）。
/// `--version` 输出很小（≪64KB 管道缓冲），先等退出再读不会死锁。
fn run_version(program: &Path, args: &[String]) -> Option<(String, String)> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // 0x08000000 = CREATE_NO_WINDOW（0 终端红线）
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let deadline = Instant::now() + Duration::from_secs(2);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return None,
        }
    };
    if !status.success() {
        return None;
    }
    let mut out = String::new();
    if let Some(mut pipe) = stdout {
        let _ = pipe.read_to_string(&mut out);
    }
    let mut err = String::new();
    if let Some(mut pipe) = stderr {
        let _ = pipe.read_to_string(&mut err);
    }
    Some((out, err))
}

/// 逐段数值比较（缺段补 0）。
fn cmp_padded(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    for i in 0..a.len().max(b.len()) {
        match a.get(i).copied().unwrap_or(0).cmp(&b.get(i).copied().unwrap_or(0)) {
            std::cmp::Ordering::Equal => {}
            ord => return ord,
        }
    }
    std::cmp::Ordering::Equal
}

/// 版本号逐段数值比较（`v` 前缀忽略、缺段补 0）：a<b → Less / 相等 → Equal / a>b → Greater。
fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn nums(v: &str) -> Vec<u64> {
        v.trim()
            .trim_start_matches(['v', 'V'])
            .split('.')
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect()
    }
    cmp_padded(&nums(a), &nums(b))
}

/// 严格版本元组（对齐 TS `versionTuple`：去一个前导 `v`/`V`；每段必须纯数字，否则 None）。
fn version_tuple(v: &str) -> Option<Vec<u64>> {
    let v = v.trim();
    let v = v
        .strip_prefix('v')
        .or_else(|| v.strip_prefix('V'))
        .unwrap_or(v);
    let mut nums = Vec::new();
    for seg in v.split('.') {
        if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        nums.push(seg.parse::<u64>().unwrap_or(0));
    }
    Some(nums)
}

/// 版本要求子句比较符（对齐 TS `versionSatisfies`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReqOp {
    Ge,
    Le,
    Gt,
    Lt,
    Eq,
}

impl ReqOp {
    fn satisfied_by(self, have: &[u64], want: &[u64]) -> bool {
        let c = cmp_padded(have, want);
        match self {
            ReqOp::Ge => c != std::cmp::Ordering::Less,
            ReqOp::Le => c != std::cmp::Ordering::Greater,
            ReqOp::Gt => c == std::cmp::Ordering::Greater,
            ReqOp::Lt => c == std::cmp::Ordering::Less,
            ReqOp::Eq => c == std::cmp::Ordering::Equal,
        }
    }
}

/// registry `requires.*` 版本要求（对齐 TS `versionSatisfies`：逗号分隔多条件 **AND**；
/// 子句形如 `>=3.10` / `<3.13`；**无法识别的子句跳过** —— 脏要求不拦用户）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionReq {
    clauses: Vec<(ReqOp, Vec<u64>)>,
}

impl VersionReq {
    /// 解析 `>=3.10,<3.13` / `>=18,<25`；空白或全部子句无法识别 → None（= 无约束，
    /// 与 TS「脏要求恒真」一致 —— 发现侧表现为取最高可跑）。
    pub fn parse(s: &str) -> Option<VersionReq> {
        let re = regex::Regex::new(r"^(>=|<=|>|<|=)\s*(\d+(?:\.\d+)*)$").ok()?;
        let mut clauses = Vec::new();
        for clause in s.split(',') {
            let clause = clause.trim();
            if clause.is_empty() {
                continue;
            }
            let Some(caps) = re.captures(clause) else {
                continue; // 无法识别的子句跳过（对齐 TS versionSatisfies）
            };
            let op = match &caps[1] {
                ">=" => ReqOp::Ge,
                "<=" => ReqOp::Le,
                ">" => ReqOp::Gt,
                "<" => ReqOp::Lt,
                _ => ReqOp::Eq,
            };
            let want = caps[2]
                .split('.')
                .map(|p| p.parse::<u64>().unwrap_or(0))
                .collect();
            clauses.push((op, want));
        }
        if clauses.is_empty() {
            None
        } else {
            Some(VersionReq { clauses })
        }
    }

    /// 版本是否满足全部子句（版本读不出 → false，与 TS 一致）。
    pub fn matches(&self, version: &str) -> bool {
        let Some(have) = version_tuple(version) else {
            return false;
        };
        self.clauses
            .iter()
            .all(|(op, want)| op.satisfied_by(&have, want))
    }
}

/// 目录名里的版本段（`3.11` → [3,11]；`Python311` → [311]；`py311` → [311]；无数字 → 空）。
fn name_sort_key(name: &str) -> Vec<u64> {
    name.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<u64>().ok())
        .collect()
}

/// `<parent>/<名>/bin` 形式的安装位（`~/Library/Python/*`、`Python.framework/Versions/*`、
/// `~/.nvm/versions/node/*`、conda `envs/*`）：按目录名里的版本号**降序**返回（最高版本优先）。
fn versioned_bin_dirs(parent: &Path, bin: &str) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = rd
        .filter_map(Result::ok)
        .filter(|e| e.path().is_dir())
        .map(|e| e.path())
        .collect();
    dirs.sort_by(|a, b| {
        let (ka, kb) = (
            name_sort_key(&a.file_name().unwrap_or_default().to_string_lossy()),
            name_sort_key(&b.file_name().unwrap_or_default().to_string_lossy()),
        );
        kb.cmp(&ka).then_with(|| b.cmp(a))
    });
    dirs.into_iter()
        .map(|d| if bin.is_empty() { d } else { d.join(bin) })
        .filter(|d| d.is_dir())
        .collect()
}

/// 目录名归一（去尾部分隔符；`/`、`C:\` 这类根原样保留）——否则 `d.contains(&parent)`
/// 这类比较会因为 PATH 里 `…/bin/` 与 `…/bin` 写法不同而假失败。
fn norm_dir(seg: &str) -> PathBuf {
    let trimmed = seg.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() || trimmed.ends_with(':') {
        PathBuf::from(seg)
    } else {
        PathBuf::from(trimmed)
    }
}

/// 当前进程 PATH 里的目录（存在的才收；保持顺序）。
fn path_dirs() -> Vec<PathBuf> {
    let sep = if cfg!(windows) { ';' } else { ':' };
    std::env::var("PATH")
        .unwrap_or_default()
        .split(sep)
        .filter(|s| !s.is_empty())
        .map(norm_dir)
        .filter(|d| d.is_dir())
        .collect()
}

/// 去重（保持首个出现的位置）。
fn dedup_dirs(dirs: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for d in dirs {
        if !out.contains(&d) {
            out.push(d);
        }
    }
    out
}

/// 用户级安装位候选目录（按优先级；不存在的目录直接滤掉）。
#[cfg(not(windows))]
fn candidate_dirs(tool: &str, home: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = vec![home.join("bin"), home.join(".local/bin")];
    if tool == "node" {
        dirs.push(home.join(".local/lib/nodejs/bin"));
    }
    dirs.push(PathBuf::from("/opt/homebrew/bin"));
    dirs.push(PathBuf::from("/usr/local/bin"));
    if tool == "python" {
        // 官方安装器（py.org pkg / python.org dmg）与用户级 pip --user 脚本位
        dirs.extend(versioned_bin_dirs(&home.join("Library/Python"), "bin"));
        dirs.extend(versioned_bin_dirs(
            Path::new("/Library/Frameworks/Python.framework/Versions"),
            "bin",
        ));
        // conda 系（base + 各 env）
        for base in [".miniconda3", "miniconda3", "anaconda3"] {
            let root = home.join(base);
            dirs.push(root.join("bin"));
            dirs.extend(versioned_bin_dirs(&root.join("envs"), "bin"));
        }
        dirs.push(home.join(".pyenv/shims"));
    } else {
        // nvm / 手动解压的 node tarball（mac 实测 `~/.local/lib/node/node-v22.19.0-*/bin`）
        dirs.extend(versioned_bin_dirs(&home.join(".nvm/versions/node"), "bin"));
        dirs.extend(versioned_bin_dirs(&home.join(".local/lib/node"), "bin"));
    }
    dirs.extend(path_dirs());
    dedup_dirs(dirs.into_iter().filter(|d| d.is_dir()).collect())
}

/// 用户级安装位候选目录（Windows：注册表之外的常见安装位，能做多少做多少）。
#[cfg(windows)]
fn candidate_dirs(tool: &str, home: &Path) -> Vec<PathBuf> {
    fn env_dir(name: &str) -> Option<PathBuf> {
        std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_dir())
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(local) = env_dir("LOCALAPPDATA") {
        // python.org / Store 版用户级安装：`%LOCALAPPDATA%\Programs\Python\Python311`
        if tool == "python" {
            dirs.extend(versioned_bin_dirs(&local.join("Programs/Python"), ""));
        } else {
            dirs.push(local.join("Programs/nodejs"));
            dirs.push(local.join("nvm"));
        }
    }
    if let Some(pf) = env_dir("ProgramFiles") {
        if tool == "python" {
            dirs.extend(versioned_bin_dirs(&pf, "").into_iter().filter(|d| {
                d.file_name()
                    .map(|n| n.to_string_lossy().starts_with("Python"))
                    .unwrap_or(false)
            }));
        } else {
            dirs.push(pf.join("nodejs"));
        }
    }
    if let Some(appdata) = env_dir("APPDATA") {
        if tool == "node" {
            dirs.push(appdata.join("npm"));
            dirs.push(appdata.join("nvm"));
        }
    }
    dirs.push(home.join("scoop/shims"));
    dirs.extend(path_dirs());
    dedup_dirs(dirs.into_iter().filter(|d| d.is_dir()).collect())
}

/// 目录里的程序名（按平台；同目录里先试更通用的那个）。
#[cfg(not(windows))]
fn program_names(tool: &str) -> &'static [&'static str] {
    if tool == "node" {
        &["node"]
    } else {
        &["python3", "python"]
    }
}

#[cfg(windows)]
fn program_names(tool: &str) -> &'static [&'static str] {
    if tool == "node" {
        &["node.exe"]
    } else {
        &["python.exe"]
    }
}

/// 候选清单：目录 × 程序名（存在的才入列）。
pub fn tool_candidates(tool: &str) -> Vec<ToolCandidate> {
    let home = paths::home_dir();
    let mut out: Vec<ToolCandidate> = Vec::new();
    for dir in candidate_dirs(tool, &home) {
        for name in program_names(tool) {
            let program = dir.join(name);
            if program.is_file() {
                out.push(ToolCandidate {
                    program,
                    args: vec!["--version".to_string()],
                });
            }
        }
    }
    #[cfg(windows)]
    if tool == "python" {
        // py launcher：不在安装目录里，直接走 PATH（GUI 的 System32 在 PATH 上）
        out.push(ToolCandidate {
            program: PathBuf::from("py"),
            args: vec!["-3".to_string(), "--version".to_string()],
        });
    }
    out
}

/// 在给定候选里挑出**全部能跑的**，按版本降序（稳定排序 → 并列取候选顺序靠前者）。
/// 每个候选用 `--version` 实跑验证；总预算 6s（超了就用已找到的结果——发现发生在
/// exec/probe 启动之前，不计入它们的超时，但也不能让一个挂死的候选把用户晾着）。
pub fn discover_runnable_from(tool: &str, candidates: &[ToolCandidate]) -> Vec<DiscoveredTool> {
    let started = Instant::now();
    let mut found: Vec<DiscoveredTool> = Vec::new();
    for (i, cand) in candidates.iter().enumerate() {
        if i > 0 && started.elapsed() > Duration::from_secs(6) {
            break;
        }
        let Some((out, err)) = run_version(&cand.program, &cand.args) else {
            continue;
        };
        let version = if tool == "node" {
            parse_node_version(&out).or_else(|| parse_node_version(&err))
        } else {
            parse_python_version(&out).or_else(|| parse_python_version(&err))
        };
        let Some(version) = version else {
            continue;
        };
        let dir = cand
            .program
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        found.push(DiscoveredTool {
            path: cand.program.clone(),
            dir,
            version,
        });
    }
    // 降序（稳定排序：版本并列保持候选顺序 → 靠前者胜，与旧「严格更大才替换」一致）
    found.sort_by(|a, b| version_cmp(&b.version, &a.version));
    found
}

/// 从**已降序**的可跑候选里按约束挑：满足 `req` 的最高者；无满足者 → 最高可跑
/// （回退现状语义 —— 卡片/执行都用它，诚实报「检测到 X 不满足」）；空列表 → None。
fn select_discovered(all: &[DiscoveredTool], req: Option<&VersionReq>) -> Option<DiscoveredTool> {
    let best = all.first()?;
    match req {
        None => Some(best.clone()),
        Some(r) => Some(
            all.iter()
                .find(|d| r.matches(&d.version))
                .cloned()
                .unwrap_or_else(|| best.clone()),
        ),
    }
}

/// 在给定候选里按约束挑「能跑的那个」（候选由调用方给 → 单测可注入临时目录）。
/// 无 `req` → 最高可跑（现状）；有 `req` → 满足约束的最高，无满足 → 回退最高可跑。
pub fn discover_from(
    tool: &str,
    candidates: &[ToolCandidate],
    req: Option<&VersionReq>,
) -> Option<DiscoveredTool> {
    select_discovered(&discover_runnable_from(tool, candidates), req)
}

/// 全部可跑候选（版本降序）；scan 据此产出 `pythonCandidates`/`nodeCandidates` wire 字段。
pub fn discover_runnable(tool: &str) -> Vec<DiscoveredTool> {
    discover_runnable_from(tool, &tool_candidates(tool))
}

/// 用户工具发现（`tool` = `python` / `node`）：候选清单 + 实跑验证 + 按约束挑选。
pub fn discover_tool(tool: &str, req: Option<&VersionReq>) -> Option<DiscoveredTool> {
    discover_from(tool, &tool_candidates(tool), req)
}

/// 子进程 PATH 前置用：按各自 `requires` 约束挑的 python + node 所在目录
/// （去重；某侧无 req → 现状取最高；没发现就不加）。
pub fn exec_tool_dirs(python_req: Option<&VersionReq>, node_req: Option<&VersionReq>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(found) = discover_tool("python", python_req) {
        if !dirs.contains(&found.dir) {
            dirs.push(found.dir);
        }
    }
    if let Some(found) = discover_tool("node", node_req) {
        if !dirs.contains(&found.dir) {
            dirs.push(found.dir);
        }
    }
    dirs
}

/// 把工具目录**前置**进给定 base PATH（纯函数；只加这两个 dir，不重写全量 PATH）。
pub fn tool_path_env_with(dirs: &[PathBuf], base: &str) -> Vec<(String, String)> {
    if dirs.is_empty() {
        return Vec::new();
    }
    let sep = if cfg!(windows) { ';' } else { ':' };
    let prefix = dirs
        .iter()
        .map(|d| d.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(&sep.to_string());
    let path = if base.is_empty() {
        prefix
    } else {
        format!("{prefix}{sep}{base}")
    };
    vec![("PATH".to_string(), path)]
}

/// 子进程 env：按约束挑选的 python/node 目录前置进 PATH（exec/probe 共用）。
pub fn exec_path_env(python_req: Option<&VersionReq>, node_req: Option<&VersionReq>) -> Vec<(String, String)> {
    let dirs = exec_tool_dirs(python_req, node_req);
    let base = std::env::var("PATH").unwrap_or_default();
    tool_path_env_with(&dirs, &base)
}

/// 单个 `code` CLI 命令探测：**只看 stdout** —— 命令不存在时错误在 stderr
/// （unix `sh: code: command not found` / windows cmd「不是内部或外部命令」），
/// stdout 空 → installed=false（不拿报错文本冒充「已安装」）。
fn vscode_probe(program: &str, args: &[&str]) -> ToolInfo {
    let absent = ToolInfo {
        installed: false,
        version: None,
        ok: None,
        note: None,
    };
    let Ok(out) = Command::new(program).args(args).output() else {
        return absent;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    if text.trim().is_empty() {
        return absent;
    }
    ToolInfo {
        installed: true,
        version: parse_vscode_version(&text),
        ok: None,
        note: None,
    }
}

/// 主机 Node 探测（先用户工具发现，回退系统 PATH 裸 `node --version`）。
/// `ok`/`note` 语义不变：满足 OpenClaw runtime 才 ok，否则带 `scan.node.unsupported`。
/// `found` = 一轮发现的可跑候选（降序，见 `python_info_from`）。
fn node_info_from(found: &[DiscoveredTool]) -> ToolInfo {
    let mut node = match found.first() {
        Some(best) => ToolInfo {
            installed: true,
            version: Some(best.version.clone()),
            ok: None,
            note: None,
        },
        None => tool_info("node", &["--version"]),
    };
    if node.installed {
        let raw = node.version.clone().unwrap_or_default();
        node.ok = Some(node_ok(&raw));
        if !node.ok.unwrap_or(false) {
            node.note = Some("scan.node.unsupported".into());
        }
    }
    node
}

/// 主机 VS Code CLI 探测（不判 ok：满不满足取决于目标应用的 requires.vscode）。
/// windows 的 `code` 是 `code.cmd` 包装 → 走 `cmd /C`（与 probe.rs 同款）。
fn vscode_info() -> ToolInfo {
    #[cfg(windows)]
    {
        return vscode_probe("cmd", &["/C", "code", "--version"]);
    }
    #[cfg(not(windows))]
    {
        vscode_probe("code", &["--version"])
    }
}

fn wsl_info() -> WslInfo {
    #[cfg(windows)]
    {
        let out = Command::new("wsl")
            .args(["-l", "-q"])
            .output()
            .map(|o| o.stdout)
            .ok();
        return match out {
            Some(bytes) if !bytes.is_empty() => {
                let distros = parse_wsl_distros(&bytes);
                if distros.is_empty() {
                    WslInfo {
                        installed: false,
                        distros: None,
                    }
                } else {
                    WslInfo {
                        installed: true,
                        distros: Some(distros),
                    }
                }
            }
            _ => WslInfo {
                installed: false,
                distros: None,
            },
        };
    }
    #[cfg(not(windows))]
    WslInfo {
        installed: false,
        distros: None,
    }
}

pub fn installed_apps() -> Vec<InstalledApp> {
    let path = paths::install_manifest_file();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    parse_install_manifest(&v)
}

/// 安装完成登记：upsert `~/.aibox/install-manifest.json`（保留既有条目/字段）。
/// 同时 `installs` 计数 +1（本机安装/升级完成次数，供管理页展示；纯本地零 PII）。
/// 返回写入路径；失败不阻塞安装流程（调用方 best-effort）。
pub fn record_install(id: &str, version: Option<&str>) -> CoreResult<String> {
    crate::registry::validate_id(id)?;
    let path = paths::install_manifest_file();
    let mut v: Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| serde_json::json!({"apps": []}));
    upsert_install_manifest(&mut v, id, version);
    // 首次登记 → 记 installedAt（unix ms；MANAGE 已装列表用；重复登记不覆盖）
    stamp_installed_at(&mut v, id, crate::registry::now_ms() as u64);
    // 每次完成登记（安装或升级）→ 本机安装次数 +1（旧条目无字段 → 从 1 起）
    bump_install_count(&mut v, id);
    if let Some(dir) = path.parent() {
        paths::ensure_dir(dir).map_err(|e| io_err("create install-manifest dir", e))?;
    }
    let text = serde_json::to_string_pretty(&v)
        .map_err(|e| CoreError::new("INSTALL_RECORD", format!("serialize install-manifest: {e}")))?;
    std::fs::write(&path, text)
        .map_err(|e| io_err("write install-manifest", e))?;
    Ok(path.to_string_lossy().into_owned())
}

/// 首次登记时间戳（已有 installedAt 不覆盖；纯函数，单测）。
pub fn stamp_installed_at(v: &mut Value, id: &str, now_ms: u64) {
    let Some(arr) = v.get_mut("apps").and_then(|a| a.as_array_mut()) else {
        return;
    };
    if let Some(e) = arr
        .iter_mut()
        .find(|e| e.get("id").and_then(|x| x.as_str()) == Some(id))
    {
        if e.get("installedAt").is_none() {
            e["installedAt"] = serde_json::json!(now_ms);
        }
    }
}

/// 本机安装完成次数 +1（纯函数，单测）。
/// 语义：每次 record_install（新装或升级完成）+1；旧条目无 `installs` 字段 →
/// 从 1 起（历史次数不可回溯，计数自该能力上线起累计，不假装旧数据）。
pub fn bump_install_count(v: &mut Value, id: &str) {
    let Some(arr) = v.get_mut("apps").and_then(|a| a.as_array_mut()) else {
        return;
    };
    if let Some(entry) = arr
        .iter_mut()
        .find(|e| e.get("id").and_then(|x| x.as_str()) == Some(id))
    {
        let n = entry.get("installs").and_then(|x| x.as_u64()).unwrap_or(0);
        entry["installs"] = serde_json::json!(n + 1);
    }
}

/// 卸载后注销：从 install-manifest 移除条目（不存在 → 幂等成功）。
pub fn remove_install(id: &str) -> CoreResult<String> {
    crate::registry::validate_id(id)?;
    let path = paths::install_manifest_file();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Ok(path.to_string_lossy().into_owned());
    };
    let Ok(mut v) = serde_json::from_str::<Value>(&text) else {
        return Ok(path.to_string_lossy().into_owned());
    };
    let before = v.get("apps").and_then(|a| a.as_array()).map(|a| a.len());
    if let Some(arr) = v.get_mut("apps").and_then(|a| a.as_array_mut()) {
        arr.retain(|e| e.get("id").and_then(|x| x.as_str()) != Some(id));
    }
    let after = v.get("apps").and_then(|a| a.as_array()).map(|a| a.len());
    if before == after {
        return Ok(path.to_string_lossy().into_owned()); // 幂等（无该条目）
    }
    let out = serde_json::to_string_pretty(&v)
        .map_err(|e| CoreError::new("INSTALL_FORGET", format!("serialize: {e}")))?;
    std::fs::write(&path, out).map_err(|e| io_err("write install-manifest", e))?;
    Ok(path.to_string_lossy().into_owned())
}

/// upsert 语义：已有同 id 条目 → 更新 version（保留 path 等字段）；否则追加。
/// 兼容 map 形态旧文件（归一化为 `{apps:[...]}`，不丢既有条目）。
pub fn upsert_install_manifest(v: &mut Value, id: &str, version: Option<&str>) {
    if v.get("apps").and_then(|a| a.as_array()).is_none() {
        let mut apps: Vec<Value> = Vec::new();
        if let Some(map) = v.as_object() {
            for (k, item) in map {
                if k == "apps" {
                    continue;
                }
                let mut e = serde_json::json!({"id": k});
                if let Some(ver) = item.get("version").and_then(|x| x.as_str()) {
                    e["version"] = serde_json::json!(ver);
                }
                if let Some(p) = item.get("path").and_then(|x| x.as_str()) {
                    e["path"] = serde_json::json!(p);
                }
                apps.push(e);
            }
        }
        *v = serde_json::json!({"apps": apps});
    }
    let Some(arr) = v.get_mut("apps").and_then(|a| a.as_array_mut()) else {
        return;
    };
    if let Some(entry) = arr
        .iter_mut()
        .find(|e| e.get("id").and_then(|x| x.as_str()) == Some(id))
    {
        if let Some(ver) = version {
            entry["version"] = serde_json::json!(ver);
        }
    } else {
        let mut e = serde_json::json!({"id": id});
        if let Some(ver) = version {
            e["version"] = serde_json::json!(ver);
        }
        arr.push(e);
    }
}

/// 容错解析 install-manifest：`{apps:[...]}` 或 `{id:{version,path}}` 映射。
pub fn parse_install_manifest(v: &Value) -> Vec<InstalledApp> {
    let mut out = Vec::new();
    if let Some(arr) = v.get("apps").and_then(|a| a.as_array()) {
        for item in arr {
            if let Some(id) = item.get("id").and_then(|x| x.as_str()) {
                out.push(InstalledApp {
                    id: id.to_string(),
                    version: item
                        .get("version")
                        .and_then(|x| x.as_str())
                        .map(String::from),
                    path: item.get("path").and_then(|x| x.as_str()).map(String::from),
                });
            }
        }
        return out;
    }
    if let Some(map) = v.as_object() {
        for (id, item) in map {
            out.push(InstalledApp {
                id: id.clone(),
                version: item
                    .get("version")
                    .and_then(|x| x.as_str())
                    .map(String::from),
                path: item.get("path").and_then(|x| x.as_str()).map(String::from),
            });
        }
    }
    out
}

fn tcp_port_open(port: u16) -> bool {
    let addrs = ("127.0.0.1", port).to_socket_addrs();
    match addrs {
        Ok(mut it) => {
            if let Some(addr) = it.next() {
                return TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok();
            }
            false
        }
        Err(_) => false,
    }
}

fn find_listener_process(port: u16) -> Option<String> {
    #[cfg(windows)]
    {
        let out = run_capture("netstat", &["-ano"])?;
        let pid = parse_netstat_pid(&out, port)?;
        let tl = run_capture("tasklist", &["/FI", &format!("PID eq {pid}"), "/NH"])?;
        let name = parse_tasklist(&tl, pid);
        return Some(name.unwrap_or_else(|| format!("pid {pid}")));
    }
    #[cfg(unix)]
    {
        // ss 优先（iproute2），lsof 兜底；都缺 → None（占用判定回落 TCP 连接）
        if let Some(out) = run_capture("ss", &["-ltnp"]) {
            if let Some(who) = parse_ss_listener(&out, port) {
                return Some(if who.is_empty() {
                    "listener".to_string()
                } else {
                    who
                });
            }
        }
        if let Some(out) = run_capture("lsof", &["-nP", &format!("-iTCP:{port}"), "-sTCP:LISTEN"]) {
            let mut lines = out.lines().skip(1);
            if let Some(line) = lines.next() {
                let name = line.split_whitespace().next().unwrap_or("").to_string();
                if !name.is_empty() {
                    return Some(name);
                }
            }
        }
        None
    }
}

fn port_info() -> PortInfo {
    if let Some(process) = find_listener_process(18789) {
        return PortInfo {
            occupied: true,
            process: Some(process),
        };
    }
    if tcp_port_open(18789) {
        return PortInfo {
            occupied: true,
            process: None,
        };
    }
    PortInfo {
        occupied: false,
        process: None,
    }
}

/// 汇总 `checks[]`（i18n key = `scan.<id>`）。
fn build_checks(
    os: &OsInfo,
    disk_gb: f64,
    mem_gb: f64,
    node: &ToolInfo,
    git: &ToolInfo,
    wsl: &WslInfo,
    port: &PortInfo,
    _apps: &[InstalledApp],
) -> Vec<Check> {
    let os_level = if os.platform == "windows" && !windows_build_ok(&os.version) {
        Level::Warn
    } else {
        Level::Ok
    };
    let arch_ok = matches!(os.arch.as_str(), "x64" | "arm64");
    let disk_level = if disk_gb >= 5.0 {
        Level::Ok
    } else if disk_gb >= 2.0 {
        Level::Warn
    } else {
        Level::Fail
    };
    let mem_level = if mem_gb >= 4.0 {
        Level::Ok
    } else {
        Level::Warn
    };
    let node_level = if node.installed {
        if node.ok.unwrap_or(false) {
            Level::Ok
        } else {
            Level::Warn
        }
    } else {
        Level::Warn // 缺失 = 计划将静默安装（hint 文案安抚）
    };
    let git_level = if git.installed {
        Level::Ok
    } else {
        Level::Warn
    };
    let wsl_level = if wsl.installed {
        Level::Ok
    } else {
        Level::Warn
    };
    let port_level = if port.occupied {
        Level::Warn
    } else {
        Level::Ok
    };

    let mut checks = vec![
        check("os", os_level),
        check("arch", if arch_ok { Level::Ok } else { Level::Warn }),
        check("disk", disk_level),
        check("mem", mem_level),
        check("node", node_level),
        check("git", git_level),
    ];
    // WSL 是 Windows-only 概念：非 Windows 平台不产出 wsl 检查项（mac 真机实见
    // 每个用户都多一条恒 Warn 的「WSL」）。Windows 侧行为不变：缺 WSL 仍是 Warn。
    if os.platform == "windows" {
        checks.push(check("wsl", wsl_level));
    }
    checks.push(check("port", port_level));
    checks.push(check("installed", Level::Ok));
    checks
}

/// 执行系统体检（同步；调用方放入 spawn_blocking）。
pub fn scan_system() -> ScanReport {
    let os = os_info();
    let disk_free_gb = to_gb(disk_free_bytes());
    let mem_total_gb = to_gb(mem_total_bytes());

    // 每工具一轮发现：ToolInfo 与候选列表同源（不跑两遍发现——预算/一致性）。
    let node_found = discover_runnable("node");
    let node = node_info_from(&node_found);

    let git = tool_info("git", &["--version"]);
    let python_found = discover_runnable("python");
    let python = python_info_from(&python_found);
    let vscode = vscode_info();
    let wsl = wsl_info();
    let apps = installed_apps();
    let port = port_info();

    let checks = build_checks(
        &os,
        disk_free_gb,
        mem_total_gb,
        &node,
        &git,
        &wsl,
        &port,
        &apps,
    );

    ScanReport {
        os,
        disk_free_gb,
        mem_total_gb,
        node,
        git,
        python,
        python_candidates: candidate_infos(&python_found),
        vscode,
        node_candidates: candidate_infos(&node_found),
        wsl,
        installed_apps: apps,
        port18789: port,
        checks,
    }
}

/// 可跑候选 → wire（版本降序已排好；限量前 5 —— 足够 PLAN 按 requires 挑，
/// 不把多版本机器的整张清单塞进每次体检的 JSON）。
fn candidate_infos(found: &[DiscoveredTool]) -> Vec<ToolCandidateInfo> {
    found
        .iter()
        .take(5)
        .map(|d| ToolCandidateInfo {
            path: d.path.to_string_lossy().into_owned(),
            version: d.version.clone(),
        })
        .collect()
}

/// 供诊断包引用（只读快照）。
pub fn scan_report_value() -> Value {
    serde_json::to_value(scan_system()).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meminfo_parser() {
        let sample = "MemTotal:       16384000 kB\nMemFree: 123 kB\n";
        assert_eq!(parse_meminfo_kb(sample), Some(16_384_000));
        assert_eq!(parse_meminfo_kb("nope"), None);
    }

    #[test]
    fn df_parser_skips_header() {
        let sample = "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 1000000 400000 600000 40% /\n";
        assert_eq!(parse_df_avail_kb(sample), Some(600_000));
        assert_eq!(parse_df_avail_kb("garbage"), None);
    }

    #[test]
    fn node_and_git_version_parsers() {
        assert_eq!(
            parse_node_version("v26.13.0\n").as_deref(),
            Some("v26.13.0")
        );
        assert_eq!(parse_node_version("not installed"), None);
        assert_eq!(
            parse_git_version("git version 2.56.0.windows.4").as_deref(),
            Some("2.56.0.windows.4")
        );
    }

    #[test]
    fn python_version_parser() {
        assert_eq!(parse_python_version("Python 3.9.6\n").as_deref(), Some("3.9.6"));
        assert_eq!(parse_python_version("Python 3.11.2").as_deref(), Some("3.11.2"));
        assert_eq!(
            parse_python_version("Python 3.13.0rc1\n").as_deref(),
            Some("3.13.0"),
            "预发布后缀截掉"
        );
        // 非法输出 → None（不臆造版本）
        assert_eq!(parse_python_version("not a version"), None);
        assert_eq!(parse_python_version(""), None);
        assert_eq!(parse_python_version("Python 3"), None, "单段不认");
        // 多行输出里找 Python 行
        assert_eq!(
            parse_python_version("warning: noise\nPython 3.11.2\n").as_deref(),
            Some("3.11.2")
        );
    }

    /// 探测分流：命令不存在 / 有输出但解析不出 / 真实 python。
    #[cfg(unix)]
    #[test]
    fn python_probe_missing_garbage_and_real() {
        let missing = python_probe("definitely-not-a-real-binary-aibox", &["--version"]);
        assert!(!missing.installed);
        assert!(missing.version.is_none());

        let garbage = python_probe("sh", &["-c", "echo hello world"]);
        assert!(garbage.installed, "有输出 = 命令存在");
        assert!(garbage.version.is_none(), "解析不了 → version=None");

        let real = python_info_from(&discover_runnable("python"));
        if real.installed {
            assert!(real.version.is_some(), "能跑的 python 必须能解析出版本");
        }
    }

    #[test]
    fn vscode_version_parser() {
        // `code --version` 三行：版本 / commit hash / 时间戳
        assert_eq!(
            parse_vscode_version("1.101.2\n8b17c54\n2026-09-10T12:00:00.000Z\n").as_deref(),
            Some("1.101.2")
        );
        assert_eq!(parse_vscode_version("1.70\n").as_deref(), Some("1.70"));
        assert_eq!(
            parse_vscode_version("1.102.0-insider\n").as_deref(),
            Some("1.102.0"),
            "insider 后缀截掉"
        );
        assert_eq!(parse_vscode_version("\n\n1.101.2\n").as_deref(), Some("1.101.2"), "跳过空行");
        // 非法输出 → None（不臆造版本）
        assert_eq!(parse_vscode_version("not a version"), None);
        assert_eq!(parse_vscode_version(""), None);
        assert_eq!(parse_vscode_version("1"), None, "单段不认");
    }

    /// 探测分流：命令不存在（报错在 stderr、stdout 空）/ 有输出但解析不出 / 真实 code CLI。
    #[cfg(unix)]
    #[test]
    fn vscode_probe_missing_garbage_and_real() {
        let missing = vscode_probe("definitely-not-a-real-binary-aibox", &["--version"]);
        assert!(!missing.installed, "命令不存在 → installed=false");
        assert!(missing.version.is_none());

        // stderr 有报错但 stdout 空（如 `sh: code: command not found`）→ 同样不算装了
        let stderr_only = vscode_probe("sh", &["-c", "echo oops >&2; exit 1"]);
        assert!(!stderr_only.installed, "stdout 空 = 没装（不拿报错冒充已装）");

        let garbage = vscode_probe("sh", &["-c", "echo hello world"]);
        assert!(garbage.installed, "有输出 = 命令存在");
        assert!(garbage.version.is_none(), "解析不了 → version=None");

        let real = vscode_info();
        if real.installed {
            assert!(real.version.is_some(), "能跑的 code 必须能解析出版本");
        }
    }

    #[test]
    fn node_policy_matches_appendix_a() {
        assert!(node_ok("v26.13.0"));
        assert!(node_ok("v24.22.1"));
        assert!(node_ok("v24.30.0"));
        assert!(node_ok("v27.1.0"));
        assert!(!node_ok("v26.11.0"), "26.12.1 之前 unsupported");
        assert!(!node_ok("v24.20.0"), "24.22.1 之前 unsupported");
        assert!(!node_ok("v22.19.0"), "22.x unsupported");
        assert!(!node_ok("v25.1.0"), "25.x unsupported");
        assert!(!node_ok("garbage"));
    }

    #[test]
    fn windows_ver_parser_and_build_gate() {
        assert_eq!(
            parse_windows_ver("Microsoft Windows [Version 10.0.26100]").as_deref(),
            Some("10.0.26100")
        );
        assert!(windows_build_ok("10.0.26100"));
        assert!(windows_build_ok("10.0.19045"));
        assert!(!windows_build_ok("10.0.19044"), "20H2 之前不满足");
    }

    #[test]
    fn wsl_utf16_parser() {
        let text = "Ubuntu\r\nDebian\r\n";
        let mut bytes: Vec<u8> = vec![0xFF, 0xFE];
        for u in text.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let d = parse_wsl_distros(&bytes);
        assert_eq!(d, vec!["Ubuntu".to_string(), "Debian".to_string()]);
    }

    /// 回归：用户诊断包（2026-11-19）实测 `wsl -l -q` 输出为 **无 BOM 的 UTF-16LE**，
    /// 旧实现按 UTF-8 解读 → "Ubuntu" 变成 "U\0b\0u\0n\0t\0u\0"（发行版名乱码）。
    #[test]
    fn wsl_utf16le_without_bom_is_not_mojibake() {
        let text = "Ubuntu\r\ndocker-desktop\r\n";
        let mut bytes: Vec<u8> = Vec::new(); // 故意不加 BOM
        for u in text.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let d = parse_wsl_distros(&bytes);
        assert_eq!(d, vec!["Ubuntu".to_string(), "docker-desktop".to_string()]);
    }

    /// 回归：纯 UTF-8（ASCII）输出不能被误判为 UTF-16LE。
    #[test]
    fn wsl_plain_utf8_still_parses() {
        let d = parse_wsl_distros(b"Ubuntu\ndocker-desktop\n");
        assert_eq!(d, vec!["Ubuntu".to_string(), "docker-desktop".to_string()]);
    }

    /// 回归：UTF-8 中文输出不能被误判为 UTF-16LE（否则会解成乱码）。
    #[test]
    fn wsl_utf8_cjk_is_not_misread_as_utf16() {
        let d = parse_wsl_distros("发行版\n".as_bytes());
        assert_eq!(d, vec!["发行版".to_string()]);
    }

    #[test]
    fn ss_and_netstat_parsers() {
        let ss = "LISTEN 0 128 127.0.0.1:18789 0.0.0.0:* users:((\"node\",pid=4242,fd=5))\n";
        assert_eq!(parse_ss_listener(ss, 18789).as_deref(), Some("node"));
        let netstat = "  TCP    127.0.0.1:18789     0.0.0.0:0              LISTENING       4242\n";
        assert_eq!(parse_netstat_pid(netstat, 18789), Some(4242));
        assert_eq!(parse_netstat_pid(netstat, 9999), None);
        let tl = "node.exe                   4242 Console                    1     50,000 K\n";
        assert_eq!(parse_tasklist(tl, 4242).as_deref(), Some("node.exe"));
    }

    #[test]
    fn install_manifest_shapes() {
        let v = serde_json::json!({"apps": [{"id": "openclaw", "version": "2026.11.2", "path": "C:/x"}]});
        let apps = parse_install_manifest(&v);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].id, "openclaw");
        let v2 = serde_json::json!({"openclaw": {"version": "1.0"}});
        let apps2 = parse_install_manifest(&v2);
        assert_eq!(apps2[0].id, "openclaw");
        assert_eq!(apps2[0].version.as_deref(), Some("1.0"));
    }

    #[test]
    fn upsert_install_manifest_append_and_update() {
        // 新装 → 追加
        let mut v = serde_json::json!({"apps": []});
        upsert_install_manifest(&mut v, "openclaw", Some("2026.11.2"));
        assert_eq!(v["apps"].as_array().unwrap().len(), 1);
        // 同 id 再登记（版本升级）→ 更新而非重复；无关字段保留
        upsert_install_manifest(&mut v, "openclaw", Some("2026.11.3"));
        assert_eq!(v["apps"].as_array().unwrap().len(), 1);
        assert_eq!(v["apps"][0]["version"], "2026.11.3");
        // 不同 id → 追加第二条
        upsert_install_manifest(&mut v, "cherry-studio", None);
        assert_eq!(v["apps"].as_array().unwrap().len(), 2);
        assert!(v["apps"][1].get("version").is_none(), "无版本不写 null 字段");
        // map 形态旧文件 → 归一化且不丢条目
        let mut legacy = serde_json::json!({"jan": {"version": "1.0", "path": "/opt/jan"}});
        upsert_install_manifest(&mut legacy, "ollama", Some("0.5.0"));
        let apps = legacy["apps"].as_array().unwrap();
        assert_eq!(apps.len(), 2);
        let jan = apps.iter().find(|a| a["id"] == "jan").unwrap();
        assert_eq!(jan["version"], "1.0");
        assert_eq!(jan["path"], "/opt/jan");
        // 幂等：重复 upsert 不产生重复条目
        upsert_install_manifest(&mut legacy, "jan", Some("1.1"));
        assert_eq!(legacy["apps"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn stamp_installed_at_only_once() {
        let mut v = serde_json::json!({"apps": [{"id": "jan"}]});
        stamp_installed_at(&mut v, "jan", 1000);
        assert_eq!(v["apps"][0]["installedAt"], 1000);
        stamp_installed_at(&mut v, "jan", 2000); // 已有 → 不覆盖
        assert_eq!(v["apps"][0]["installedAt"], 1000);
        stamp_installed_at(&mut v, "missing", 3000); // 无条目 → 不新建
        assert_eq!(v["apps"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn bump_install_count_increments_and_starts_at_one() {
        let mut v = serde_json::json!({"apps": [{"id": "jan"}, {"id": "zed", "installs": 4}]});
        bump_install_count(&mut v, "jan"); // 旧条目无字段 → 从 1 起
        assert_eq!(v["apps"][0]["installs"], 1);
        bump_install_count(&mut v, "jan");
        assert_eq!(v["apps"][0]["installs"], 2);
        bump_install_count(&mut v, "zed"); // 已有计数 → 累加
        assert_eq!(v["apps"][1]["installs"], 5);
        bump_install_count(&mut v, "missing"); // 无条目 → 不新建
        assert_eq!(v["apps"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn checks_have_i18n_keys_and_levels() {
        let os = OsInfo {
            platform: "linux".into(),
            version: "Ubuntu 24.04".into(),
            arch: "x64".into(),
        };
        let node = ToolInfo {
            installed: true,
            version: Some("v26.13.0".into()),
            ok: Some(true),
            note: None,
        };
        let git = ToolInfo {
            installed: true,
            version: Some("2.56.0".into()),
            ok: None,
            note: None,
        };
        let wsl = WslInfo {
            installed: true,
            distros: Some(vec!["Ubuntu".into()]),
        };
        let port = PortInfo {
            occupied: false,
            process: None,
        };
        let checks = build_checks(&os, 100.0, 16.0, &node, &git, &wsl, &port, &[]);
        // 非 Windows（linux/macos）：不产出 wsl 检查项 → 8 项
        assert_eq!(checks.len(), 8);
        assert!(!checks.iter().any(|c| c.id == "wsl"), "非 Windows 不产出 wsl");
        for c in &checks {
            assert_eq!(c.human, format!("scan.{}", c.id));
        }
        assert!(checks.iter().all(|c| c.level == Level::Ok));
        // 低磁盘 + 端口占用 → warn/fail 分级（序：os/arch/disk/mem/node/git/port/installed）
        let checks2 = build_checks(&os, 3.0, 16.0, &node, &git, &wsl, &port, &[]);
        assert_eq!(checks2[2].level, Level::Warn, "disk 3GB → warn");
        let checks3 = build_checks(&os, 1.0, 16.0, &node, &git, &wsl, &port, &[]);
        assert_eq!(checks3[2].level, Level::Fail, "disk 1GB → fail");
        let busy = PortInfo {
            occupied: true,
            process: Some("node".into()),
        };
        let checks4 = build_checks(&os, 100.0, 16.0, &node, &git, &wsl, &busy, &[]);
        assert_eq!(checks4[6].level, Level::Warn, "port occupied → warn");
    }

    /// wsl 检查项只在 Windows 产出；Windows 既有行为（缺 WSL → Warn）不变。
    #[test]
    fn wsl_check_only_on_windows() {
        let node = ToolInfo {
            installed: true,
            version: Some("v26.13.0".into()),
            ok: Some(true),
            note: None,
        };
        let git = ToolInfo {
            installed: true,
            version: Some("2.56.0".into()),
            ok: None,
            note: None,
        };
        let port = PortInfo {
            occupied: false,
            process: None,
        };
        let no_wsl = WslInfo {
            installed: false,
            distros: None,
        };
        // Windows：9 项，缺 WSL → warn（安抚文案，非阻断，既有行为）
        let win = OsInfo {
            platform: "windows".into(),
            version: "10.0.26100".into(),
            arch: "x64".into(),
        };
        let checks = build_checks(&win, 100.0, 16.0, &node, &git, &no_wsl, &port, &[]);
        assert_eq!(checks.len(), 9);
        let wsl_row = checks.iter().find(|c| c.id == "wsl").expect("Windows 必须有 wsl 检查项");
        assert_eq!(wsl_row.level, Level::Warn, "Windows 缺 WSL → warn");
        assert_eq!(wsl_row.human, "scan.wsl");
        let with_wsl = WslInfo {
            installed: true,
            distros: Some(vec!["Ubuntu".into()]),
        };
        let ok = build_checks(&win, 100.0, 16.0, &node, &git, &with_wsl, &port, &[]);
        assert_eq!(ok.iter().find(|c| c.id == "wsl").unwrap().level, Level::Ok);
        // macOS / Linux：不产出 wsl 项（8 项），即使 WSL 探测结果存在也忽略
        for platform in ["macos", "linux"] {
            let os = OsInfo {
                platform: platform.into(),
                version: "26.5.2".into(),
                arch: "arm64".into(),
            };
            let c = build_checks(&os, 100.0, 16.0, &node, &git, &with_wsl, &port, &[]);
            assert_eq!(c.len(), 8, "{platform} 不产出 wsl 检查项");
            assert!(!c.iter().any(|x| x.id == "wsl"), "{platform} 无 wsl 行");
        }
    }

    /// 真实本机扫描冒烟（Linux CI 可跑；只断言结构不依赖具体机器状态）。
    #[test]
    fn scan_system_smoke() {
        let r = scan_system();
        assert_eq!(r.os.platform, std::env::consts::OS);
        assert!(r.disk_free_gb >= 0.0);
        assert!(r.mem_total_gb > 0.0, "mem must be readable on Linux");
        // 非 Windows 不产出 wsl 检查项（Windows 9 项 / 其余 8 项）
        #[cfg(windows)]
        assert_eq!(r.checks.len(), 9);
        #[cfg(not(windows))]
        assert_eq!(r.checks.len(), 8);
        assert_eq!(
            r.checks.iter().any(|c| c.id == "wsl"),
            cfg!(windows),
            "wsl 检查项只在 Windows 出现"
        );
        assert!(r.checks.iter().any(|c| c.human == "scan.node"));
        // 序列化为 camelCase
        let v = serde_json::to_value(&r).unwrap();
        assert!(v.get("diskFreeGb").is_some());
        assert!(v.get("python").is_some(), "python 前置字段进 wire 契约");
        assert!(v["python"].get("installed").is_some());
        assert!(v.get("vscode").is_some(), "vscode 前置字段进 wire 契约");
        assert!(v["vscode"].get("installed").is_some());
        assert!(v.get("memTotalGb").is_some());
        assert!(v.get("port18789").is_some());
        assert!(v.get("installedApps").is_some());
        assert!(v["checks"][0].get("human").is_some());
    }

    // ── 用户工具发现（python / node）──

    fn tmp_tool_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aibox-discover-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    fn write_script(dir: &Path, name: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    fn cand(dir: &Path, name: &str) -> ToolCandidate {
        ToolCandidate {
            program: dir.join(name),
            args: vec!["--version".to_string()],
        }
    }

    /// 坏软链 / 非零退出必须淘汰（mac `~/.local/bin/python3` 就是 rc=137 的坏链）。
    #[cfg(unix)]
    #[test]
    fn discovery_rejects_broken_symlink_and_nonzero_exit() {
        let dir = tmp_tool_dir("broken");
        std::os::unix::fs::symlink(dir.join("no-such-target"), dir.join("python3")).unwrap();
        write_script(&dir, "python", "#!/bin/sh\nexit 127\n");
        let found = discover_from("python", &[cand(&dir, "python3"), cand(&dir, "python")], None);
        assert!(found.is_none(), "坏软链/非零退出一律淘汰: {found:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 版本最高者胜（候选顺序只用于并列）；stdout / stderr 两种 `--version` 形态都认。
    #[cfg(unix)]
    #[test]
    fn discovery_picks_highest_version_and_tie_prefers_first() {
        let old = tmp_tool_dir("old");
        let new = tmp_tool_dir("new");
        let tie = tmp_tool_dir("tie");
        let errout = tmp_tool_dir("errout");
        write_script(&old, "python3", "#!/bin/sh\necho 'Python 3.9.6'\n");
        write_script(&new, "python3", "#!/bin/sh\necho 'Python 3.11.18'\n");
        write_script(&tie, "python3", "#!/bin/sh\necho 'Python 3.11.18'\n");
        write_script(&errout, "python3", "#!/bin/sh\necho 'Python 3.13.2' 1>&2\n");

        let found = discover_from("python", &[cand(&old, "python3"), cand(&new, "python3")], None).unwrap();
        assert_eq!(found.version, "3.11.18", "高版本胜出");
        assert_eq!(found.dir, new);

        let found = discover_from("python", &[cand(&tie, "python3"), cand(&new, "python3")], None).unwrap();
        assert_eq!(found.dir, tie, "并列取候选顺序靠前者");

        let found = discover_from("python", &[cand(&errout, "python3")], None).unwrap();
        assert_eq!(found.version, "3.13.2", "stderr 版本（老 python 形态）也要认");
        assert_eq!(found.path, errout.join("python3"));

        for d in [old, new, tie, errout] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[cfg(unix)]
    #[test]
    fn discovery_reads_node_version_with_v_prefix() {
        let dir = tmp_tool_dir("node");
        write_script(&dir, "node", "#!/bin/sh\necho 'v22.19.0'\n");
        let found = discover_from("node", &[cand(&dir, "node")], None).unwrap();
        assert_eq!(found.version, "v22.19.0");
        assert_eq!(found.dir, dir);
        assert_eq!(version_cmp("v22.19.0", "v20.15.0"), std::cmp::Ordering::Greater);
        assert_eq!(version_cmp("3.9", "3.11.0"), std::cmp::Ordering::Less);
        assert_eq!(version_cmp("3.11", "3.11.0"), std::cmp::Ordering::Equal);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 无候选 → None（调用方回退系统 PATH 裸命令）。
    #[test]
    fn discovery_without_candidates_is_none() {
        assert!(discover_from("python", &[], None).is_none());
        assert!(discover_from("node", &[], None).is_none());
        // 候选清单里的程序必须真实存在（PATH 里有就收）
        for tool in ["python", "node"] {
            for c in tool_candidates(tool).iter().take(3) {
                assert!(c.program.exists(), "候选必须存在: {:?}", c.program);
            }
        }
    }

    // ── 需求感知发现（requirement-aware discovery）──

    /// VersionReq 解析/匹配对齐 TS `versionSatisfies`：逗号多条件 AND、单段、v 前缀、脏子句跳过。
    #[test]
    fn version_req_matches_ts_semantics() {
        let req = VersionReq::parse(">=3.10,<3.13").unwrap();
        assert!(req.matches("3.11.18"));
        assert!(req.matches("3.10.0"));
        assert!(!req.matches("3.14.10"), "上界也要卡");
        assert!(!req.matches("3.9.6"), "下界也要卡");
        assert!(!req.matches("garbage"), "读不出版本 → 不算满足");

        // 单段 + v 前缀（node `>=18,<25` 形态）
        let node = VersionReq::parse(">=18,<25").unwrap();
        assert!(node.matches("v22.19.0"));
        assert!(!node.matches("v16.20.2"));
        assert!(!node.matches("v26.1.0"));

        // 等值 / 缺段补 0
        assert!(VersionReq::parse("=3.11.18").unwrap().matches("3.11.18"));
        assert!(VersionReq::parse(">=3.11").unwrap().matches("3.11"));

        // 脏要求不拦用户：无可识别子句 → None（= 无约束，发现侧取最高，与 TS 恒真一致）
        assert!(VersionReq::parse("not-a-requirement").is_none());
        assert!(VersionReq::parse("").is_none());
        // 混合：可识别子句保留，脏子句跳过（TS 同款 continue）
        let mixed = VersionReq::parse(">=3.10,garbage").unwrap();
        assert!(!mixed.matches("3.9.6"));
        assert!(mixed.matches("3.11.0"));
    }

    /// 有约束 → 在可跑候选里选满足约束的最高版本（不是全局最高）；
    /// 无满足 → 回退最高可跑；无约束 → 现状（最高）。坏链在带约束时仍淘汰。
    #[cfg(unix)]
    #[test]
    fn discovery_is_requirement_aware() {
        let old = tmp_tool_dir("req-old");
        let mid = tmp_tool_dir("req-mid");
        let new = tmp_tool_dir("req-new");
        let broken = tmp_tool_dir("req-broken");
        write_script(&old, "python3", "#!/bin/sh\necho 'Python 3.9.6'\n");
        write_script(&mid, "python3", "#!/bin/sh\necho 'Python 3.11.18'\n");
        write_script(&new, "python3", "#!/bin/sh\necho 'Python 3.14.10'\n");
        std::os::unix::fs::symlink(broken.join("no-such"), broken.join("python3")).unwrap();
        let cands = [
            cand(&old, "python3"),
            cand(&mid, "python3"),
            cand(&new, "python3"),
            cand(&broken, "python3"),
        ];

        // aider 形态：`>=3.10,<3.13` → 选 3.11.18（全局最高 3.14.10 不满足）
        let req = VersionReq::parse(">=3.10,<3.13").unwrap();
        let found = discover_from("python", &cands, Some(&req)).unwrap();
        assert_eq!(found.version, "3.11.18", "必须选满足约束的版本而非全局最高");
        assert_eq!(found.dir, mid, "注入 dir 必须指向满足约束的那个安装位");

        // 无满足者 → 回退最高可跑（3.14.10），卡片据此诚实报「检测到 X 不满足」
        let none = VersionReq::parse(">=99").unwrap();
        let found = discover_from("python", &cands, Some(&none)).unwrap();
        assert_eq!(found.version, "3.14.10");
        assert_eq!(found.dir, new);

        // 无约束 → 现状（最高可跑）
        let found = discover_from("python", &cands, None).unwrap();
        assert_eq!(found.version, "3.14.10");

        // 带约束时坏链同样淘汰（found 已从上面三次返回值验证：无一来自 broken）
        for d in [old, mid, new, broken] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    /// 注入链：满足约束的候选 dir → PATH 头部就是它（exec/probe 同一条 tool_path_env 链路）。
    #[cfg(unix)]
    #[test]
    fn satisfying_candidate_dir_lands_in_path_head() {
        let mid = tmp_tool_dir("head-mid");
        let new = tmp_tool_dir("head-new");
        write_script(&mid, "python3", "#!/bin/sh\necho 'Python 3.11.18'\n");
        write_script(&new, "python3", "#!/bin/sh\necho 'Python 3.14.10'\n");
        let req = VersionReq::parse(">=3.10,<3.13").unwrap();
        let found = discover_from(
            "python",
            &[cand(&mid, "python3"), cand(&new, "python3")],
            Some(&req),
        )
        .unwrap();
        let env = tool_path_env_with(&[found.dir.clone()], "/usr/bin:/bin");
        let sep = if cfg!(windows) { ';' } else { ':' };
        let head = env[0].1.split(sep).next().unwrap();
        assert_eq!(Path::new(head), mid, "PATH 头部必须是满足约束的 dir");
        let _ = std::fs::remove_dir_all(mid);
        let _ = std::fs::remove_dir_all(new);
    }

    /// PATH 前置是纯函数：只加给定目录，不重写全量 PATH。
    #[test]
    fn tool_path_env_prepends_only_the_given_dirs() {
        let dirs = vec![PathBuf::from("/a/bin"), PathBuf::from("/b/bin")];
        let env = tool_path_env_with(&dirs, "/usr/bin:/bin");
        assert_eq!(env.len(), 1);
        assert_eq!(env[0].0, "PATH");
        let sep = if cfg!(windows) { ';' } else { ':' };
        assert_eq!(env[0].1, format!("/a/bin{sep}/b/bin{sep}/usr/bin:/bin"));
        assert!(tool_path_env_with(&[], "/usr/bin").is_empty(), "没发现就不动 PATH");
    }

    /// exec/probe 拿到的 env：**只前置、不重写**——PATH 头部是真实存在的目录，原 PATH 原样跟在后面。
    ///
    /// 不比对「两轮发现给出同一批目录」：发现带总预算，机器高负载时两轮可能截断在不同位置
    /// （CI 实测），那是降级而非错误——单轮结果自洽才是契约（纯函数侧见 tool_path_env_with）。
    #[test]
    fn exec_path_env_puts_discovered_dirs_first() {
        let env = exec_path_env(None, None);
        let dirs = exec_tool_dirs(None, None);
        assert_eq!(env.is_empty(), dirs.is_empty(), "没发现就不动 PATH");
        if let Some((key, path)) = env.first() {
            assert_eq!(key, "PATH");
            let sep = if cfg!(windows) { ';' } else { ':' };
            let head = path.split(sep).next().unwrap_or("");
            assert!(!head.is_empty(), "PATH 头部不能是空串: {path}");
            assert!(
                std::path::Path::new(head).is_dir(),
                "PATH 头部必须是真实目录: {head}"
            );
            let base = std::env::var("PATH").unwrap_or_default();
            if !base.is_empty() {
                assert!(
                    path.ends_with(&base),
                    "原 PATH 必须原样保留在后面（只前置不重写）"
                );
            }
        }
    }

    /// 真机发现冒烟：能跑就必有版本；单轮发现不能拖体检（预算护栏）。
    #[test]
    fn discovery_on_this_machine_is_bounded() {
        let started = Instant::now();
        let python = discover_tool("python", None);
        let python_elapsed = started.elapsed();
        let started = Instant::now();
        let node = discover_tool("node", None);
        let node_elapsed = started.elapsed();
        // 单轮预算 6s（+单个候选 2s 超时的尾差）——超了说明发现失控
        assert!(
            python_elapsed < Duration::from_secs(12),
            "python 发现不能拖体检: {python_elapsed:?}"
        );
        assert!(
            node_elapsed < Duration::from_secs(12),
            "node 发现不能拖体检: {node_elapsed:?}"
        );
        for found in [python, node].into_iter().flatten() {
            assert!(!found.dir.as_os_str().is_empty());
            assert!(!found.version.is_empty());
            assert!(found.path.is_file());
        }
        // scan 字段同源：发现到了 → 对应 ToolInfo 必然 installed（不比对版本号：
        // python_info 内部是另一轮发现，负载下可能截断在不同候选）
        if discover_tool("python", None).is_some() {
            assert!(python_info_from(&discover_runnable("python")).installed);
        }
        if discover_tool("node", None).is_some() {
            assert!(node_info_from(&discover_runnable("node")).installed);
        }
    }
}
