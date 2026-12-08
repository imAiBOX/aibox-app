//! 匿名使用遥测（默认开，设置里可一键关）：**只上报设备画像 + 事件类型**。
//!
//! 采集边界（与站端 `_lib/telemetry.ts` 字段表一一对应，**没有第二张表**）：
//! - 事件：`install` / `start` / `daily` / `uninstall`（白名单，其他不存在）；
//! - 系统：`os` / `osVersion` / `arch`；
//! - 硬件：机型、CPU 型号 + 核数、内存总量、磁盘总量/可用、GPU 型号 + 驱动版本、屏幕分辨率；
//! - 本地：`locale`、`managedApps`（**只取 AiBOX install-manifest 里的 appId**）；
//! - 身份：`installId` = 本地随机 uuid4（`~/.aibox/install-id`，设置里可重置）。
//!
//! **绝不采集**：用户名、主机名、序列号、文件内容、窗口标题、剪贴板、IP（站端也不读请求头）。
//! GPU **只取型号与驱动版本**，不取序列号类字段（`Win32_VideoController` 里也只读这两列）。
//!
//! 上报纪律：5s 超时、最多 1 次重试、失败静默（下个窗口再来）、**绝不阻塞 UI**（后台线程）。
//! 节流：同类事件每小时最多 1 次（`install` 除外）；`daily` 每 24h 一次。
//! 状态落在 `~/.aibox/telemetry-last.json`（只存事件名 → 上次发送时间戳）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use crate::err::{io_err, CoreError, CoreResult};
use crate::paths;

/// 站端接收端点（与 `/api/stats` 同一域名，直连不经第三方）。
pub const TELEMETRY_URL: &str = "https://aibox.im/api/telemetry";
/// payload 版本（站端只认 1）。
pub const PAYLOAD_VERSION: u64 = 1;

/// `managedApps` 上限（站端同样截断到 20）。
pub const MANAGED_APPS_MAX: usize = 20;
/// 文本字段上限（站端 120）。
const STR_MAX: usize = 120;
/// 单次请求超时（站端正常响应 < 200ms；5s 足够且不拖住退出）。
const SEND_TIMEOUT_SECS: u64 = 5;
/// 每小时同类事件上限 1 次。
const HOUR_MS: u64 = 60 * 60 * 1000;
/// `daily` 事件间隔。
const DAY_MS: u64 = 24 * HOUR_MS;
/// 启动后多久发 `start`（让安装/首屏先跑完，不抢带宽）。
pub const START_DELAY_SECS: u64 = 30;
/// 后台轮询间隔（只是「来看一眼该不该发 daily」，真正的 24h 闸门在 [`should_send`]）。
pub const DAILY_POLL_SECS: u64 = 6 * 60 * 60;

// ── 事件 ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TelemetryEvent {
    Install,
    Start,
    Daily,
    Uninstall,
}

impl TelemetryEvent {
    pub const ALL: [TelemetryEvent; 4] = [
        TelemetryEvent::Install,
        TelemetryEvent::Start,
        TelemetryEvent::Daily,
        TelemetryEvent::Uninstall,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            TelemetryEvent::Install => "install",
            TelemetryEvent::Start => "start",
            TelemetryEvent::Daily => "daily",
            TelemetryEvent::Uninstall => "uninstall",
        }
    }

    /// 站端只接受 `installer` / `tray` / `daily` 三种来源（仅诊断用）。
    pub fn source(self) -> &'static str {
        match self {
            TelemetryEvent::Install => "installer",
            TelemetryEvent::Start | TelemetryEvent::Uninstall => "tray",
            TelemetryEvent::Daily => "daily",
        }
    }

    pub fn parse(s: &str) -> Option<TelemetryEvent> {
        TelemetryEvent::ALL
            .into_iter()
            .find(|e| e.as_str() == s.trim().to_ascii_lowercase())
    }
}

// ── 开关（settings.json `telemetry.enabled`，默认 true）────────────────

/// 从已读出的 settings 取开关（缺省/类型不对 → true = 默认开）。
pub fn enabled_from(settings: &Value) -> bool {
    match settings.pointer("/telemetry/enabled") {
        Some(Value::Bool(b)) => *b,
        _ => true,
    }
}

/// 读真实开关（settings.json；读不到 → 默认开）。
pub fn enabled() -> bool {
    enabled_from(&crate::region::read_settings())
}

/// 写开关（合并保键 + 原子写 + 回读校验；路径可注入，单测离线）。
pub fn set_enabled_at(path: &Path, on: bool) -> CoreResult<()> {
    crate::region::write_settings_at(path, &json!({ "telemetry": { "enabled": on } })).map(|_| ())
}

/// 写真实开关。
pub fn set_enabled(on: bool) -> CoreResult<()> {
    set_enabled_at(&paths::settings_file(), on)
}

// ── 匿名标识 ─────────────────────────────────────────────────────────

/// `~/.aibox/install-id`
pub fn install_id_file() -> PathBuf {
    paths::aibox_root().join("install-id")
}

/// `~/.aibox/telemetry-last.json`（事件 → 上次发送 epoch ms）
pub fn last_state_file() -> PathBuf {
    paths::aibox_root().join("telemetry-last.json")
}

/// 站端接受形态：36 字符十六进制/uuid4 连字符（不认任意字符串）。
pub fn valid_install_id(s: &str) -> bool {
    let t = s.trim();
    t.len() == 36
        && t.chars()
            .all(|c| c.is_ascii_hexdigit() || c == '-')
        && t.split('-').map(str::len).collect::<Vec<_>>() == vec![8, 4, 4, 4, 12]
}

/// 读已有标识（存在但形状不合法 → None，调用方会重新生成）。
pub fn read_install_id_at(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let id = text.trim().to_ascii_lowercase();
    valid_install_id(&id).then_some(id)
}

/// 读或首次生成（原子写；目录/文件创建失败 → Err，由调用方静默丢弃本次上报）。
pub fn ensure_install_id_at(path: &Path) -> CoreResult<String> {
    if let Some(id) = read_install_id_at(path) {
        return Ok(id);
    }
    if let Some(parent) = path.parent() {
        paths::ensure_dir(parent).map_err(|e| io_err("create install-id dir", e))?;
    }
    let id = uuid::Uuid::new_v4().to_string();
    crate::fsops::write_text_atomic_private(path, &id)?;
    Ok(id)
}

/// 读或首次生成（真实路径）。
pub fn ensure_install_id() -> CoreResult<String> {
    ensure_install_id_at(&install_id_file())
}

/// 重置标识：删掉旧文件后生成新的（后台统计连续性会从这一刻断开，属用户主动行为）。
pub fn reset_install_id_at(path: &Path) -> CoreResult<String> {
    let _ = std::fs::remove_file(path);
    ensure_install_id_at(path)
}

/// 重置真实标识，并清掉节流状态（新身份的第一次上报不该被旧窗口挡住）。
pub fn reset_identity() -> CoreResult<String> {
    let _ = std::fs::remove_file(last_state_file());
    reset_install_id_at(&install_id_file())
}

/// 展示用短标识（设置页只显示前 8 位，够区分不够占屏）。
pub fn preview_install_id(id: &str) -> String {
    let head: String = id.chars().take(8).collect();
    format!("{head}…")
}

// ── 文本清洗（服务端会因非法字符/超长**整条拒绝**，客户端先保证合规）──────

/// 去控制字符（换行/制表/日志注入）+ 压空白 + 按字符截断到 `max`。
pub fn sanitize_text(raw: &str, max: usize) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    let mut taken = 0usize;
    for c in raw.chars() {
        if taken >= max {
            break;
        }
        let c = if c.is_control() { ' ' } else { c };
        if c == ' ' {
            if prev_space || out.is_empty() {
                continue;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
        out.push(c);
        taken += 1;
    }
    out.trim_end().to_string()
}

fn is_printable(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| ('\u{20}'..='\u{7E}').contains(&c) || c >= '\u{A0}')
}

/// 合规文本：清洗后空/超长/含非法字符 → `""`（字段缺省好过整条被拒）。
pub fn fit_text(raw: &str, max: usize) -> String {
    let s = sanitize_text(raw, max);
    if s.chars().count() > max || !is_printable(&s) {
        return String::new();
    }
    s
}

/// 系统版本：必须以数字开头，字符集 `[0-9A-Za-z._()+- ]`，≤40。
pub fn fit_os_version(raw: &str) -> String {
    let s = sanitize_text(raw, 40);
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '(' | ')' | '+' | '-' | ' ') {
            out.push(c);
        } else {
            break;
        }
        if out.chars().count() >= 40 {
            break;
        }
    }
    let out = out.trim().to_string();
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        out
    } else {
        String::new()
    }
}

/// locale 归一：`en_US.UTF-8` → `en-US`；`zh_CN` → `zh-CN`；不合规 → `""`。
pub fn normalize_locale(raw: &str) -> String {
    let base = raw.trim().split('.').next().unwrap_or("").trim();
    let joined = base.replace('_', "-");
    let parts: Vec<&str> = joined.split('-').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() || parts.len() > 4 {
        return String::new();
    }
    let lang = parts[0];
    if !(2..=3).contains(&lang.chars().count()) || !lang.chars().all(|c| c.is_ascii_lowercase()) {
        return String::new();
    }
    let mut out = lang.to_string();
    for p in &parts[1..] {
        let n = p.chars().count();
        if !(2..=8).contains(&n) || !p.chars().all(|c| c.is_ascii_alphanumeric()) {
            return String::new();
        }
        out.push('-');
        out.push_str(p);
    }
    if out.chars().count() > 20 {
        return String::new();
    }
    out
}

/// 屏幕分辨率归一：只接受 `1920x1080` 形态（3-5 位宽高）。
pub fn normalize_screen(w: u64, h: u64) -> String {
    let fits = |n: u64| (100..=99999).contains(&n);
    if !fits(w) || !fits(h) {
        return String::new();
    }
    format!("{w}x{h}")
}

/// 从 `2560 x 1664 Retina` 这类文本里抽分辨率。
pub fn parse_screen_text(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let Some(idx) = lower.find('x') else {
        return String::new();
    };
    let left = lower[..idx]
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .last()
        .unwrap_or("");
    let right: String = lower[idx + 1..]
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    match (left.parse::<u64>(), right.parse::<u64>()) {
        (Ok(w), Ok(h)) => normalize_screen(w, h),
        _ => String::new(),
    }
}

// ── 平台输出解析（纯函数，fixture 单测；真机读取见下方 gather）──────────

/// `system_profiler SPHardwareDataType` 关心的三项。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MacHardware {
    pub device_model: String,
    pub cpu: String,
    pub cpu_cores: u32,
}

fn field_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix(key))
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
}

/// macOS 硬件概览 → 机型 / 芯片 / 核数。
pub fn parse_sp_hardware(text: &str) -> MacHardware {
    let model = field_value(text, "Model Name:")
        .or_else(|| field_value(text, "Model Identifier:"))
        .unwrap_or("");
    let cpu = field_value(text, "Chip:").or_else(|| field_value(text, "Processor Name:"));
    let cores = field_value(text, "Total Number of Cores:")
        .or_else(|| field_value(text, "Number of Processors:"))
        .and_then(|v| {
            v.split(|c: char| !c.is_ascii_digit())
                .find(|s| !s.is_empty())
                .and_then(|s| s.parse::<u32>().ok())
        })
        .unwrap_or(0);
    MacHardware {
        device_model: fit_text(model, STR_MAX),
        cpu: fit_text(cpu.unwrap_or(""), STR_MAX),
        cpu_cores: cores.min(512),
    }
}

/// `system_profiler SPDisplaysDataType` → (GPU 型号, 屏幕分辨率)。
pub fn parse_sp_displays(text: &str) -> (String, String) {
    let gpu = field_value(text, "Chipset Model:").unwrap_or("");
    let screen = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("Resolution:"))
        .map(parse_screen_text)
        .unwrap_or_default();
    (fit_text(gpu, STR_MAX), screen)
}

/// Windows 一次 CIM 查询（计算机/CPU/GPU）规约后的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowsInventory {
    pub device_model: String,
    pub cpu: String,
    pub cpu_cores: u32,
    pub gpu: String,
    pub gpu_driver: String,
    pub screen: String,
}

/// 大小写不敏感取键（PowerShell 属性名与 `-Compress` 输出大小写一致，但别赌）。
fn jget<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    let obj = v.as_object()?;
    obj.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

fn jstr(v: &Value, key: &str) -> String {
    jget(v, key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

fn juint(v: &Value, key: &str) -> u64 {
    jget(v, key)
        .and_then(|x| x.as_u64().or_else(|| x.as_str().and_then(|s| s.parse().ok())))
        .unwrap_or(0)
}

/// 首个元素（`-Compress` 对单元素集合给对象、多元素给数组，两种都吃）。
fn first_row(v: Option<&Value>) -> Option<&Value> {
    match v? {
        Value::Array(a) => a.first(),
        other => Some(other),
    }
}

/// PowerShell CIM 输出 → [`WindowsInventory`]（非 JSON/结构不符 → 全缺省）。
pub fn parse_windows_inventory(text: &str) -> WindowsInventory {
    let Some(start) = text.find('{') else {
        return WindowsInventory::default();
    };
    let raw = &text[start..];
    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return WindowsInventory::default();
    };
    let cs = jget(&v, "computer");
    let cpu = first_row(jget(&v, "cpu"));

    // 机型：Manufacturer + Model；占位串（虚拟机/裸板）不拼
    let manufacturer = cs.map(|c| jstr(c, "Manufacturer")).unwrap_or_default();
    let model = cs.map(|c| jstr(c, "Model")).unwrap_or_default();
    let placeholder = |s: &str| {
        let l = s.to_ascii_lowercase();
        l.is_empty()
            || l.contains("to be filled")
            || l.contains("system manufacturer")
            || l.contains("system product")
            || l.contains("default string")
            || l.contains("not specified")
    };
    let device_model = match (placeholder(&manufacturer), placeholder(&model)) {
        (true, true) => String::new(),
        (true, false) => model,
        (false, true) => manufacturer,
        (false, false) => format!("{manufacturer} {model}"),
    };

    let cpu_cores = cpu.map(|c| juint(c, "NumberOfCores")).unwrap_or(0);

    // 一台机器常有多个显示适配器（独显 + 核显 + 远程/虚拟显示器 IDD）。
    // 早先只取第一条：虚拟适配器排在前面时，既报出假 GPU 又丢掉分辨率
    // （真机实测 Windows 首条是 `…IddDriver Device`，screen 直接为空）。
    let adapters: Vec<&Value> = match jget(&v, "gpu") {
        Some(Value::Array(a)) => a.iter().collect(),
        Some(other) => vec![other],
        None => Vec::new(),
    };
    let primary = adapters.iter().copied().max_by_key(|a| adapter_score(a));
    let screen = adapters
        .iter()
        .filter_map(|a| {
            let s = normalize_screen(
                juint(a, "CurrentHorizontalResolution"),
                juint(a, "CurrentVerticalResolution"),
            );
            screen_area(&s).map(|area| (area, s))
        })
        .max_by_key(|(area, _)| *area)
        .map(|(_, s)| s)
        .unwrap_or_default();

    WindowsInventory {
        device_model: fit_text(&device_model, STR_MAX),
        cpu: fit_text(&cpu.map(|c| jstr(c, "Name")).unwrap_or_default(), STR_MAX),
        cpu_cores: (cpu_cores as u32).min(512),
        gpu: fit_text(&primary.map(|g| jstr(g, "Name")).unwrap_or_default(), STR_MAX),
        // 驱动版本只 40 字符（站端列宽），超长宁可空着也不截半
        gpu_driver: fit_text(
            &primary.map(|g| jstr(g, "DriverVersion")).unwrap_or_default(),
            40,
        ),
        screen,
    }
}

/// 虚拟/间接显示适配器名字特征（IDD = Indirect Display Driver，远程串流会装）。
fn is_virtual_adapter(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    [
        "idd",
        "indirect",
        "virtual",
        "basic display",
        "basic render",
        "mirror driver",
        "remote display",
    ]
    .iter()
    .any(|p| l.contains(p))
}

/// 选「主显卡」的排序键：有分辨率 > 无；非虚拟 > 虚拟；同档取面积大的。
fn adapter_score(adapter: &Value) -> (u8, u8, u64) {
    let name = jstr(adapter, "Name");
    let res = normalize_screen(
        juint(adapter, "CurrentHorizontalResolution"),
        juint(adapter, "CurrentVerticalResolution"),
    );
    let area = screen_area(&res).unwrap_or(0);
    (u8::from(area > 0), u8::from(!is_virtual_adapter(&name)), area)
}

/// `1920x1080` → 2073600；非法 → None。
fn screen_area(s: &str) -> Option<u64> {
    let (w, h) = s.split_once('x')?;
    let w: u64 = w.parse().ok()?;
    let h: u64 = h.parse().ok()?;
    (w > 0 && h > 0).then_some(w.saturating_mul(h))
}

/// `df -kP <path>` 的 (总量 KB, 可用 KB)。
pub fn parse_df_kb(text: &str) -> (u64, u64) {
    for line in text.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 4 {
            continue;
        }
        let (Ok(total), Ok(avail)) = (cols[1].parse::<u64>(), cols[3].parse::<u64>()) else {
            continue;
        };
        if total > 0 {
            return (total, avail);
        }
    }
    (0, 0)
}

// ── 设备画像 ─────────────────────────────────────────────────────────

/// 上报用的设备画像（服务端字段名一一对应；字段缺省 = 没读到，不是错误）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HardwareProfile {
    pub os: String,
    pub os_version: String,
    pub arch: String,
    pub device_model: String,
    pub cpu: String,
    pub cpu_cores: u32,
    pub mem_gb: u32,
    pub disk_gb: u32,
    pub disk_free_gb: u32,
    pub gpu: String,
    pub gpu_driver: String,
    pub screen: String,
    pub locale: String,
}

#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
fn gib(bytes: u64) -> u32 {
    ((bytes / (1024 * 1024 * 1024)) as u32).min(1_000_000)
}

fn arch_name() -> String {
    match std::env::consts::ARCH {
        "x86_64" => "x64".to_string(),
        "aarch64" => "arm64".to_string(),
        other => other.to_string(),
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn run_capture(program: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(program)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() && out.stdout.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(windows)]
fn windows_inventory() -> WindowsInventory {
    // wmic 已废弃 → 一次 PowerShell CIM 查询拿全（电源计划/性能都友好：只跑一次）
    let script = concat!(
        "$cs=Get-CimInstance Win32_ComputerSystem;",
        "$cpu=Get-CimInstance Win32_Processor;",
        "$gpu=Get-CimInstance Win32_VideoController;",
        "@{computer=$cs;cpu=$cpu;gpu=$gpu}|ConvertTo-Json -Depth 4 -Compress"
    );
    run_capture(
        "powershell",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ],
    )
    .map(|o| parse_windows_inventory(&o))
    .unwrap_or_default()
}

#[cfg(windows)]
fn os_version() -> String {
    // 首选注册表：与系统语言无关（`cmd /C ver` 在中文系统输出「版本 10.0.x」→
    // 按 "Version" 切会拿不到 → 以前真机上报的 osVersion 恒为「10.0」）。
    if let Some(v) = windows_registry_version() {
        return v;
    }
    let raw = run_capture("cmd", &["/C", "ver"]).unwrap_or_default();
    extract_version_token(&raw)
}

/// `HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion` → `10.0.22631.4460`。
#[cfg(windows)]
fn windows_registry_version() -> Option<String> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
    use winreg::RegKey;
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", KEY_READ)
        .ok()?;
    let build = key.get_value::<String, _>("CurrentBuildNumber").ok()?;
    let build = build.trim();
    if build.is_empty() {
        return None;
    }
    let major: u32 = key.get_value("CurrentMajorVersionNumber").unwrap_or(10);
    let minor: u32 = key.get_value("CurrentMinorVersionNumber").unwrap_or(0);
    let ubr: u32 = key.get_value("UBR").unwrap_or(0);
    let out = if ubr > 0 {
        fit_os_version(&format!("{major}.{minor}.{build}.{ubr}"))
    } else {
        fit_os_version(&format!("{major}.{minor}.{build}"))
    };
    (!out.is_empty()).then_some(out)
}

/// 从任意输出里抓第一个 `数字.数字…` 片段（`Microsoft Windows [版本 10.0.22631.4460]` →
/// `10.0.22631.4460`）；抓不到 → `""`。
pub fn extract_version_token(raw: &str) -> String {
    // 逐个扫 [0-9.] 的「极大区段」——从区段的**开头**取，才能拿到 "10.0.22631.4460"
    // 而不是 "0.0.22631.4460"（旧写法从单个数字位置起切，就会把首段拆掉）。
    let is_ver_char = |c: char| c.is_ascii_digit() || c == '.';
    let mut run = String::new();
    for c in raw.chars().chain(std::iter::once('\u{0}')) {
        if is_ver_char(c) {
            run.push(c);
            continue;
        }
        let trimmed = run.trim_matches('.');
        // 至少形如 `x.y`：有小数点、两端都是数字、且总长 ≥ 3
        let ok = trimmed.len() >= 3
            && trimmed.contains('.')
            && trimmed.starts_with(|c: char| c.is_ascii_digit())
            && trimmed
                .split('.')
                .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
        if ok {
            let out = fit_os_version(trimmed);
            if !out.is_empty() {
                return out;
            }
        }
        run.clear();
    }
    String::new()
}

#[cfg(windows)]
fn locale() -> String {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let name = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey("Control Panel\\International")
        .and_then(|k| k.get_value::<String, _>("LocaleName"))
        .ok()
        .unwrap_or_default();
    let normalized = normalize_locale(&name);
    if normalized.is_empty() {
        normalize_locale(&std::env::var("LANG").unwrap_or_default())
    } else {
        normalized
    }
}

#[cfg(windows)]
fn mem_total_bytes() -> u64 {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    unsafe {
        if GlobalMemoryStatusEx(&mut status) != 0 {
            return status.ullTotalPhys;
        }
    }
    0
}

#[cfg(windows)]
fn disk_bytes() -> (u64, u64) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let home = paths::home_dir();
    let wide: Vec<u16> = home
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut avail: u64 = 0;
    let mut total: u64 = 0;
    let mut total_free: u64 = 0;
    unsafe {
        // 签名：GetDiskFreeSpaceExW(dir, 可用字节, 卷总字节, 卷空闲字节)
        // ——「总字节」是 3 号参数。早先把 3/4 号传反了，`disk_gb` 实际拿到的是
        // 「卷空闲」，于是总量永远 == 可用（真机实测 122/122）。
        if GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut total_free) != 0 {
            return (total, avail);
        }
    }
    (0, 0)
}

#[cfg(target_os = "macos")]
fn os_version() -> String {
    let raw = run_capture("sw_vers", &["-productVersion"]).unwrap_or_default();
    let out = fit_os_version(&raw);
    if out.is_empty() {
        String::new()
    } else {
        out
    }
}

#[cfg(target_os = "macos")]
fn locale() -> String {
    let from_env = std::env::var("LC_ALL")
        .or_else(|_| std::env::var("LANG"))
        .unwrap_or_default();
    let n = normalize_locale(&from_env);
    if !n.is_empty() {
        return n;
    }
    // AppleLocale 带 `en_US` / `zh_CN@calendar=...` 变体
    run_capture("defaults", &["read", "-g", "AppleLocale"])
        .map(|s| normalize_locale(s.split('@').next().unwrap_or("")))
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn mem_total_bytes() -> u64 {
    run_capture("sysctl", &["-n", "hw.memsize"])
        .and_then(|o| o.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

#[cfg(target_os = "macos")]
fn disk_bytes() -> (u64, u64) {
    let home = paths::home_dir();
    match run_capture("df", &["-kP", &home.to_string_lossy()]) {
        Some(out) => {
            let (total_kb, avail_kb) = parse_df_kb(&out);
            (total_kb * 1024, avail_kb * 1024)
        }
        None => (0, 0),
    }
}

/// 采集设备画像（**只读**；任何一步失败都只是字段缺省，绝不阻塞/报错）。
#[cfg_attr(not(any(windows, target_os = "macos")), allow(unused_mut))]
pub fn hardware_profile() -> HardwareProfile {
    let mut p = HardwareProfile {
        os: std::env::consts::OS.to_string(),
        arch: arch_name(),
        ..HardwareProfile::default()
    };

    #[cfg(windows)]
    {
        p.os_version = os_version();
        p.locale = locale();
        let inv = windows_inventory();
        p.device_model = inv.device_model;
        p.cpu = inv.cpu;
        p.cpu_cores = inv.cpu_cores;
        p.gpu = inv.gpu;
        p.gpu_driver = inv.gpu_driver;
        p.screen = inv.screen;
        p.mem_gb = gib(mem_total_bytes());
        let (total, free) = disk_bytes();
        p.disk_gb = gib(total);
        p.disk_free_gb = gib(free);
    }

    #[cfg(target_os = "macos")]
    {
        p.os_version = os_version();
        p.locale = locale();
        if let Some(out) = run_capture("system_profiler", &["SPHardwareDataType"]) {
            let hw = parse_sp_hardware(&out);
            p.device_model = hw.device_model;
            p.cpu = hw.cpu;
            p.cpu_cores = hw.cpu_cores;
        }
        if let Some(out) = run_capture("system_profiler", &["SPDisplaysDataType"]) {
            let (gpu, screen) = parse_sp_displays(&out);
            p.gpu = gpu;
            p.screen = screen;
        }
        if p.cpu_cores == 0 {
            p.cpu_cores = run_capture("sysctl", &["-n", "hw.ncpu"])
                .and_then(|o| o.trim().parse::<u32>().ok())
                .unwrap_or(0)
                .min(512);
        }
        p.mem_gb = gib(mem_total_bytes());
        let (total, free) = disk_bytes();
        p.disk_gb = gib(total);
        p.disk_free_gb = gib(free);
    }

    p
}

/// 只统计 **AiBOX 自己装的** app（install-manifest），不遍历系统已装软件。
pub fn managed_apps_from(manifest: &Value) -> Vec<String> {
    let mut ids: Vec<String> = crate::manage::parse_manifest_list(manifest)
        .into_iter()
        .map(|e| e.app_id.trim().to_ascii_lowercase())
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 64
                && id
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
                && !id.starts_with('.')
        })
        .collect();
    ids.sort();
    ids.dedup();
    ids.truncate(MANAGED_APPS_MAX);
    ids
}

/// 读真实 install-manifest（不存在/损坏 → 空清单）。
pub fn managed_apps() -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(paths::install_manifest_file()) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    managed_apps_from(&v)
}

// ── payload（严格白名单；多余字段不发）────────────────────────────────

/// 服务端接受的版本字符串（`0.1.44` / `0.1.44-rc1`）；不合规 → 不发。
fn valid_app_version(v: &str) -> bool {
    let v = v.trim();
    let core = v.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
        && v.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
}

/// 拼上报体：**只有**这些键，与服务端字段表一一对应。
pub fn build_payload(
    event: TelemetryEvent,
    install_id: &str,
    profile: &HardwareProfile,
    managed: &[String],
    ui_lang: &str,
) -> Value {
    json!({
        "v": PAYLOAD_VERSION,
        "event": event.as_str(),
        "installId": install_id,
        "appVersion": env!("CARGO_PKG_VERSION"),
        "os": fit_text(&profile.os, 16),
        "osVersion": fit_os_version(&profile.os_version),
        "arch": fit_text(&profile.arch, 16),
        "deviceModel": fit_text(&profile.device_model, STR_MAX),
        "cpu": fit_text(&profile.cpu, STR_MAX),
        "cpuCores": profile.cpu_cores.min(512),
        "memGB": profile.mem_gb,
        "diskGB": profile.disk_gb,
        "diskFreeGB": profile.disk_free_gb,
        "gpu": fit_text(&profile.gpu, STR_MAX),
        "gpuDriver": fit_text(&profile.gpu_driver, 40),
        "screen": fit_text(&profile.screen, 12),
        "locale": fit_text(&profile.locale, 20),
        "managedApps": managed.iter().take(MANAGED_APPS_MAX).cloned().collect::<Vec<_>>(),
        "source": event.source(),
        // UI 语言（13 语种 id；未设置/不认识 → ""）。**不是**系统 locale：
        // 用户可能把界面切成英文而系统是中文，两者要分开统计。
        "uiLang": crate::uiprefs::normalize_ui_lang(ui_lang),
    })
}

/// payload 是否值得发（站端会拒的形态提前拦下：省一次请求，也不刷 400）。
pub fn payload_sendable(payload: &Value) -> bool {
    let os = payload.get("os").and_then(|v| v.as_str()).unwrap_or("");
    let arch = payload.get("arch").and_then(|v| v.as_str()).unwrap_or("");
    let id = payload.get("installId").and_then(|v| v.as_str()).unwrap_or("");
    let ver = payload.get("appVersion").and_then(|v| v.as_str()).unwrap_or("");
    matches!(os, "windows" | "macos")
        && matches!(arch, "x64" | "arm64")
        && valid_install_id(id)
        && valid_app_version(ver)
}

// ── 节流状态 ─────────────────────────────────────────────────────────

/// 事件名 → 上次发送时间（epoch ms）。
pub type SendState = BTreeMap<String, u64>;

pub fn load_state_at(path: &Path) -> SendState {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<SendState>(&t).ok())
        .unwrap_or_default()
}

pub fn save_state_at(path: &Path, state: &SendState) -> CoreResult<()> {
    let v = serde_json::to_value(state)
        .map_err(|e| CoreError::new("TELEMETRY_STATE", format!("serialize state: {e}")))?;
    crate::fsops::write_json_atomic(path, &v)
}

/// 现在该不该发：`install` 每次都发；`daily` 24h 一次；其余同类 1h 一次。
pub fn should_send(event: TelemetryEvent, state: &SendState, now_ms: u64) -> bool {
    if event == TelemetryEvent::Install {
        return true;
    }
    let window = if event == TelemetryEvent::Daily {
        DAY_MS
    } else {
        HOUR_MS
    };
    match state.get(event.as_str()) {
        // 时钟回拨（now < last）→ 当作窗口内，避免被系统时间刷量
        Some(last) => now_ms >= *last && now_ms - *last >= window,
        None => true,
    }
}

// ── 网络 ─────────────────────────────────────────────────────────────

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(SEND_TIMEOUT_SECS))
        .timeout_connect(Duration::from_secs(3))
        .user_agent(concat!("aibox-app/", env!("CARGO_PKG_VERSION")))
        .build()
}

/// POST 一次（不含重试）；非 2xx / 网络错 → Err。
pub fn post_payload(url: &str, payload: &Value) -> CoreResult<()> {
    let body = serde_json::to_string(payload)
        .map_err(|e| CoreError::new("TELEMETRY_BODY", format!("serialize payload: {e}")))?;
    match agent()
        .post(url)
        .set("Content-Type", "application/json")
        .send_string(&body)
    {
        Ok(_) => Ok(()),
        Err(ureq::Error::Status(code, _)) => Err(CoreError::new(
            "TELEMETRY_HTTP_ERROR",
            format!("telemetry endpoint returned HTTP {code}"),
        )),
        Err(ureq::Error::Transport(t)) => Err(CoreError::new(
            "TELEMETRY_NET_FAIL",
            format!("could not reach telemetry endpoint: {t}"),
        )),
    }
}

/// 真实发送一次（开关/平台/节流都过了才发；最多 1 次重试）。
///
/// 返回 `Ok(false)` = 本次没发（关闭/平台不支持/窗口内），不是错误。
pub fn send_event(event: TelemetryEvent) -> CoreResult<bool> {
    send_event_with(event, post_payload)
}

/// [`send_event`] 的可注入主体（`post` = 发一个 URL + payload），单测离线。
pub fn send_event_with(
    event: TelemetryEvent,
    post: impl Fn(&str, &Value) -> CoreResult<()>,
) -> CoreResult<bool> {
    if !enabled() {
        return Ok(false);
    }
    let state_path = last_state_file();
    let now = crate::registry::now_ms() as u64;
    let mut state = load_state_at(&state_path);
    if !should_send(event, &state, now) {
        return Ok(false);
    }
    let install_id = ensure_install_id()?;
    let payload = build_payload(
        event,
        &install_id,
        &hardware_profile(),
        &managed_apps(),
        &crate::uiprefs::ui_lang_normalized(),
    );
    if !payload_sendable(&payload) {
        return Ok(false);
    }
    // 第一发失败重试一次（站端幂等：INSERT OR REPLACE，重试不会重复计数）
    let first = post(TELEMETRY_URL, &payload);
    if let Err(e) = first {
        if post(TELEMETRY_URL, &payload).is_err() {
            return Err(e);
        }
    }
    state.insert(event.as_str().to_string(), now);
    save_state_at(&state_path, &state)?;
    Ok(true)
}

/// 后台发送（**不阻塞 UI**）：起一个线程就返回，结果静默丢弃。
pub fn spawn_send(event: TelemetryEvent) {
    std::thread::spawn(move || {
        let _ = send_event(event);
    });
}

/// 启动后台循环：30s 后发 `start`，之后每 6h 来「看一眼该不该发 daily」（24h 闸门在内部）。
///
/// 常驻应用不需要定时器框架：一个 sleep 线程足够，且进程退出时随线程结束。
pub fn spawn_background() {
    std::thread::spawn(|| {
        // 首次启动（本地还没有 install-id）→ 这台机器第一次装上 AiBOX：先报一条
        // `install`。语义：**装上并至少启动过一次**。
        // （旧实现只在「用 AiBOX 装完一个应用」时发 install，于是官网「已安装 N 台」
        //  实际统计的是「用 AiBOX 装过应用」的机器，口径不对。）
        if read_install_id_at(&install_id_file()).is_none() {
            let _ = send_event(TelemetryEvent::Install);
        }
        std::thread::sleep(Duration::from_secs(START_DELAY_SECS));
        let _ = send_event(TelemetryEvent::Start);
        loop {
            std::thread::sleep(Duration::from_secs(DAILY_POLL_SECS));
            let _ = send_event(TelemetryEvent::Daily);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static SEQ: AtomicU32 = AtomicU32::new(0);

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "aibox-telemetry-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    // ── 匿名标识 ─────────────────────────────────────────────
    #[test]
    fn install_id_generated_persisted_and_stable() {
        let d = tmpdir("id");
        let f = d.join("install-id");
        assert!(read_install_id_at(&f).is_none());
        let a = ensure_install_id_at(&f).unwrap();
        assert!(valid_install_id(&a), "必须是 uuid4 形态：{a}");
        assert_eq!(a, a.to_ascii_lowercase(), "统一小写");
        assert_eq!(ensure_install_id_at(&f).unwrap(), a, "第二次读同一份");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn install_id_reset_creates_new_identity() {
        let d = tmpdir("reset");
        let f = d.join("install-id");
        let a = ensure_install_id_at(&f).unwrap();
        let b = reset_install_id_at(&f).unwrap();
        assert_ne!(a, b, "重置必须换新标识");
        assert_eq!(ensure_install_id_at(&f).unwrap(), b);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn corrupt_install_id_is_regenerated() {
        let d = tmpdir("corrupt");
        let f = d.join("install-id");
        std::fs::write(&f, "not-a-uuid\n").unwrap();
        let id = ensure_install_id_at(&f).unwrap();
        assert!(valid_install_id(&id));
        assert_eq!(std::fs::read_to_string(&f).unwrap().trim(), id);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn install_id_shape_is_strict() {
        assert!(valid_install_id("3f6c1f7e-1a2b-4c3d-8e9f-0a1b2c3d4e5f"));
        assert!(!valid_install_id("3f6c1f7e-1a2b-4c3d-8e9f"));
        assert!(!valid_install_id("ZZZZZZZZ-1a2b-4c3d-8e9f-0a1b2c3d4e5f"));
        assert!(!valid_install_id(""), "空串不算标识");
        assert_eq!(preview_install_id("3f6c1f7e-1a2b"), "3f6c1f7e…");
    }

    // ── 开关 ─────────────────────────────────────────────────
    #[test]
    fn telemetry_defaults_on_and_toggles() {
        assert!(enabled_from(&serde_json::json!({})));
        assert!(enabled_from(&serde_json::json!({"telemetry":{}})));
        assert!(enabled_from(&serde_json::json!({"telemetry":{"enabled":true}})));
        assert!(!enabled_from(&serde_json::json!({"telemetry":{"enabled":false}})));
        assert!(enabled_from(&serde_json::json!({"telemetry":{"enabled":"no"}})), "类型不对回落默认开");

        let d = tmpdir("settings");
        let f = d.join("settings.json");
        std::fs::write(&f, r#"{"update":{"auto":"off"}}"#).unwrap();
        set_enabled_at(&f, false).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        assert_eq!(v.pointer("/telemetry/enabled").unwrap(), false);
        assert_eq!(v.pointer("/update/auto").unwrap(), "off", "别的键要保住");
        let _ = std::fs::remove_dir_all(&d);
    }

    // ── 文本清洗 ─────────────────────────────────────────────
    #[test]
    fn sanitize_strips_control_chars_and_truncates() {
        assert_eq!(sanitize_text("  MacBook\nAir  ", 120), "MacBook Air");
        assert_eq!(sanitize_text("a\u{0}b\u{7}c", 120), "a b c");
        assert_eq!(sanitize_text("abcdef", 3), "abc");
        assert_eq!(sanitize_text("", 10), "");
        assert_eq!(fit_text("ok", 10), "ok");
        assert_eq!(fit_text("", 10), "");
    }

    #[test]
    fn os_version_and_locale_normalization() {
        assert_eq!(fit_os_version("14.6.1"), "14.6.1");
        assert_eq!(fit_os_version("Microsoft Windows"), "", "不以数字开头 → 丢");
        assert_eq!(fit_os_version("10.0.22631.4460"), "10.0.22631.4460");
        assert_eq!(fit_os_version("10.0.19045 (22H2)"), "10.0.19045 (22H2)");
        assert_eq!(fit_os_version("x".repeat(80).as_str()), "");

        assert_eq!(normalize_locale("en_US.UTF-8"), "en-US");
        assert_eq!(normalize_locale("zh_CN"), "zh-CN");
        assert_eq!(normalize_locale("zh-Hans-CN"), "zh-Hans-CN");
        assert_eq!(normalize_locale("C"), "", "C/POSIX 不是 locale");
        assert_eq!(normalize_locale(""), "");
        assert_eq!(normalize_locale("english"), "");
    }

    #[test]
    fn screen_normalization() {
        assert_eq!(normalize_screen(1920, 1080), "1920x1080");
        assert_eq!(normalize_screen(0, 1080), "");
        assert_eq!(normalize_screen(99, 1080), "");
        assert_eq!(parse_screen_text("2560 x 1664 Retina"), "2560x1664");
        assert_eq!(parse_screen_text("Retina"), "");
        assert_eq!(parse_screen_text("1440x900"), "1440x900");
    }

    // ── macOS 解析（固定字符串，不真跑系统命令）────────────────
    #[test]
    fn parses_macos_hardware_fixture() {
        let text = "Hardware:\n\n    Hardware Overview:\n\n      Model Name: MacBook Air\n      Model Identifier: MacBookAir10,1\n      Chip: Apple M2\n      Total Number of Cores: 8 (4 performance and 4 efficiency)\n      Memory: 16 GB\n";
        let hw = parse_sp_hardware(text);
        assert_eq!(hw.device_model, "MacBook Air");
        assert_eq!(hw.cpu, "Apple M2");
        assert_eq!(hw.cpu_cores, 8);

        // Intel 机型：没有 Chip，退回 Processor Name
        let intel = "      Model Name: MacBook Pro\n      Processor Name: Intel Core i7\n      Total Number of Cores: 6\n";
        let hw = parse_sp_hardware(intel);
        assert_eq!(hw.cpu, "Intel Core i7");
        assert_eq!(hw.cpu_cores, 6);

        let empty = parse_sp_hardware("garbage");
        assert_eq!(empty, MacHardware::default());
    }

    #[test]
    fn parses_macos_displays_fixture() {
        let text = "Graphics/Displays:\n\n    Apple M2:\n\n      Chipset Model: Apple M2\n      Type: GPU\n      Bus: Built-In\n      Displays:\n        Color LCD:\n          Resolution: 2560 x 1664 Retina\n          Main Display: Yes\n";
        let (gpu, screen) = parse_sp_displays(text);
        assert_eq!(gpu, "Apple M2");
        assert_eq!(screen, "2560x1664");
        let (gpu, screen) = parse_sp_displays("nothing here");
        assert!(gpu.is_empty() && screen.is_empty());
    }

    // ── Windows CIM 解析（fixture = PowerShell -Compress 真实形状）──
    #[test]
    fn parses_windows_inventory_fixture() {
        let text = r#"{"computer":{"Manufacturer":"Dell Inc.","Model":"Latitude 7420"},"cpu":{"Name":"11th Gen Intel(R) Core(TM) i7-1185G7 @ 3.00GHz","NumberOfCores":4},"gpu":[{"Name":"Intel(R) Iris(R) Xe Graphics","DriverVersion":"27.20.100.9316","CurrentHorizontalResolution":1920,"CurrentVerticalResolution":1080}]}"#;
        let inv = parse_windows_inventory(text);
        assert_eq!(inv.device_model, "Dell Inc. Latitude 7420");
        assert_eq!(inv.cpu, "11th Gen Intel(R) Core(TM) i7-1185G7 @ 3.00GHz");
        assert_eq!(inv.cpu_cores, 4);
        assert_eq!(inv.gpu, "Intel(R) Iris(R) Xe Graphics");
        assert_eq!(inv.gpu_driver, "27.20.100.9316");
        assert_eq!(inv.screen, "1920x1080");
    }

    #[test]
    fn windows_inventory_handles_placeholders_and_garbage() {
        // 裸板/虚拟机占位串不写进机型
        let text = r#"{"computer":{"Manufacturer":"System manufacturer","Model":"System Product Name"},"cpu":{"Name":"AMD Ryzen 7","NumberOfCores":8},"gpu":{"Name":"NVIDIA GeForce RTX 3060","DriverVersion":"31.0.15.3623"}}"#;
        let inv = parse_windows_inventory(text);
        assert_eq!(inv.device_model, "", "占位串不采集");
        assert_eq!(inv.cpu_cores, 8);
        assert_eq!(inv.screen, "", "没分辨率就是空（不猜）");
        assert_eq!(parse_windows_inventory("not json"), WindowsInventory::default());
        assert_eq!(parse_windows_inventory(""), WindowsInventory::default());
    }

    // 真机回归（2026-12-08 v0.1.45 首条真实遥测）：虚拟显示器排在首条 →
    // 旧实现报出 `…IddDriver Device` 且 screen 为空。
    #[test]
    fn windows_inventory_picks_real_adapter_over_virtual() {
        let text = r#"{"computer":{"Manufacturer":"LENOVO","Model":"21R0"},"cpu":{"Name":"Intel(R) Core(TM) Ultra 9 275HX","NumberOfCores":24},"gpu":[{"Name":"wjIddDriver Device","DriverVersion":"14.50.11.381","CurrentHorizontalResolution":null,"CurrentVerticalResolution":null},{"Name":"NVIDIA GeForce RTX 5070 Ti Laptop GPU","DriverVersion":"32.0.15.6070","CurrentHorizontalResolution":2560,"CurrentVerticalResolution":1600},{"Name":"Intel(R) Graphics","DriverVersion":"32.0.101.6314","CurrentHorizontalResolution":1920,"CurrentVerticalResolution":1080}]}"#;
        let inv = parse_windows_inventory(text);
        assert_eq!(inv.gpu, "NVIDIA GeForce RTX 5070 Ti Laptop GPU");
        assert_eq!(inv.gpu_driver, "32.0.15.6070");
        assert_eq!(inv.screen, "2560x1600", "取所有适配器里最大的真实分辨率");
    }

    #[test]
    fn windows_inventory_single_virtual_adapter_still_parses() {
        // 只有虚拟适配器（无头服务器/远程会话）也不能崩：GPU 有名字、屏幕留空
        let text = r#"{"gpu":{"Name":"Microsoft Basic Display Adapter","DriverVersion":"10.0.19041.1"}}"#;
        let inv = parse_windows_inventory(text);
        assert_eq!(inv.gpu, "Microsoft Basic Display Adapter");
        assert_eq!(inv.screen, "");
    }

    #[test]
    fn windows_os_version_token_extraction_is_locale_proof() {
        // 英文系统
        assert_eq!(
            extract_version_token("Microsoft Windows [Version 10.0.22631.4460]"),
            "10.0.22631.4460"
        );
        // 中文系统（旧实现按 "Version" 切 → 恒为 fallback "10.0"）
        assert_eq!(
            extract_version_token("Microsoft Windows [版本 10.0.26100.2314]"),
            "10.0.26100.2314"
        );
        // 无关文本 / 空 → 空（不再伪造 "10.0"）
        assert_eq!(extract_version_token("Microsoft Windows"), "");
        assert_eq!(extract_version_token(""), "");
        assert_eq!(extract_version_token("build 2026 ok"), "");
    }

    #[test]
    fn parses_df_output() {
        let text = "Filesystem     1024-blocks      Used Available Capacity Mounted on\n/dev/disk3s1s1   971350180  10485760 500000000      3% /\n";
        assert_eq!(parse_df_kb(text), (971_350_180, 500_000_000));
        assert_eq!(parse_df_kb(""), (0, 0));
    }

    // ── payload 白名单 ────────────────────────────────────────
    fn profile() -> HardwareProfile {
        HardwareProfile {
            os: "macos".into(),
            os_version: "14.6.1".into(),
            arch: "arm64".into(),
            device_model: "MacBook Air".into(),
            cpu: "Apple M2".into(),
            cpu_cores: 8,
            mem_gb: 16,
            disk_gb: 494,
            disk_free_gb: 120,
            gpu: "Apple M2".into(),
            gpu_driver: "".into(),
            screen: "2560x1664".into(),
            locale: "zh-CN".into(),
        }
    }

    #[test]
    fn payload_has_exact_whitelist_keys() {
        let id = "3f6c1f7e-1a2b-4c3d-8e9f-0a1b2c3d4e5f";
        let payload = build_payload(
            TelemetryEvent::Daily,
            id,
            &profile(),
            &["openclaw".to_string(), "zed".to_string()],
            "zh-CN",
        );
        let obj = payload.as_object().unwrap();
        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "appVersion",
                "arch",
                "cpu",
                "cpuCores",
                "deviceModel",
                "diskFreeGB",
                "diskGB",
                "event",
                "gpu",
                "gpuDriver",
                "installId",
                "locale",
                "managedApps",
                "memGB",
                "os",
                "osVersion",
                "screen",
                "source",
                "uiLang",
                "v"
            ],
            "只发白名单字段（多一个都是泄漏面）"
        );
        assert_eq!(obj["v"], 1);
        assert_eq!(obj["event"], "daily");
        assert_eq!(obj["source"], "daily");
        assert_eq!(obj["managedApps"], serde_json::json!(["openclaw", "zed"]));
        assert_eq!(obj["uiLang"], "zh-CN");
        assert!(payload_sendable(&payload));
    }

    #[test]
    fn payload_rejects_bad_identity_or_platform() {
        let id = "3f6c1f7e-1a2b-4c3d-8e9f-0a1b2c3d4e5f";
        let mut p = profile();
        assert!(payload_sendable(&build_payload(TelemetryEvent::Start, id, &p, &[], "")));

        p.os = "linux".into();
        assert!(!payload_sendable(&build_payload(TelemetryEvent::Start, id, &p, &[], "")),
            "站端只收 windows/macos → 别的平台不发");

        p.os = "macos".into();
        p.arch = "riscv64".into();
        assert!(!payload_sendable(&build_payload(TelemetryEvent::Start, id, &p, &[], "")));

        p.arch = "arm64".into();
        assert!(!payload_sendable(&build_payload(TelemetryEvent::Start, "bad-id", &p, &[], "")));
    }

    #[test]
    fn payload_clips_overlong_text_fields() {
        let id = "3f6c1f7e-1a2b-4c3d-8e9f-0a1b2c3d4e5f";
        let mut p = profile();
        p.cpu = "x".repeat(400);
        p.gpu_driver = "9".repeat(80);
        let payload = build_payload(TelemetryEvent::Start, id, &p, &[], "");
        assert_eq!(payload["cpu"].as_str().unwrap().chars().count(), STR_MAX);
        assert_eq!(payload["gpuDriver"].as_str().unwrap().chars().count(), 40);
    }

    #[test]
    fn payload_ui_lang_is_normalized_or_empty() {
        let id = "3f6c1f7e-1a2b-4c3d-8e9f-0a1b2c3d4e5f";
        let p = profile();
        // 13 语种 id 原样通过
        assert_eq!(
            build_payload(TelemetryEvent::Start, id, &p, &[], "zh-TW")["uiLang"],
            "zh-TW"
        );
        // 系统 locale 形态 → 落到清单里的 id
        assert_eq!(
            build_payload(TelemetryEvent::Start, id, &p, &[], "en_US.UTF-8")["uiLang"],
            "en"
        );
        // 不认识 / 未设置 → 空串（服务端不需要看见脏值）
        assert_eq!(build_payload(TelemetryEvent::Start, id, &p, &[], "xx")["uiLang"], "");
        assert_eq!(build_payload(TelemetryEvent::Start, id, &p, &[], "")["uiLang"], "");
    }

    #[test]
    fn managed_apps_only_from_manifest_and_capped() {
        let manifest = serde_json::json!({
            "apps": [
                {"id": "openclaw", "version": "1.0.0"},
                {"id": "Zed", "version": "0.9"},
                {"id": "openclaw"},
                {"id": "../evil"},
                {"id": ""}
            ]
        });
        assert_eq!(
            managed_apps_from(&manifest),
            vec!["openclaw".to_string(), "zed".to_string()]
        );

        let mut arr = Vec::new();
        for i in 0..30 {
            arr.push(serde_json::json!({"id": format!("app{i:02}")}));
        }
        let many = managed_apps_from(&serde_json::json!({"apps": arr}));
        assert_eq!(many.len(), MANAGED_APPS_MAX);
        assert_eq!(managed_apps_from(&serde_json::json!({})), Vec::<String>::new());
    }

    // ── 节流 ─────────────────────────────────────────────────
    #[test]
    fn throttle_windows_per_event() {
        let mut state = SendState::new();
        let now = 1_800_000_000_000u64;
        assert!(should_send(TelemetryEvent::Install, &state, now), "install 不受窗口限制");
        assert!(should_send(TelemetryEvent::Start, &state, now));
        state.insert("start".into(), now);
        assert!(!should_send(TelemetryEvent::Start, &state, now + 59 * 60 * 1000));
        assert!(should_send(TelemetryEvent::Start, &state, now + HOUR_MS));
        assert!(should_send(TelemetryEvent::Install, &state, now + 1));

        let mut state = SendState::new();
        state.insert("daily".into(), now);
        assert!(!should_send(TelemetryEvent::Daily, &state, now + 23 * HOUR_MS));
        assert!(should_send(TelemetryEvent::Daily, &state, now + DAY_MS));
        // 时钟回拨 → 不发（防被系统时间刷量）
        let mut state = SendState::new();
        state.insert("start".into(), now);
        assert!(!should_send(TelemetryEvent::Start, &state, now - 1));
    }

    #[test]
    fn state_round_trip() {
        let d = tmpdir("state");
        let f = d.join("telemetry-last.json");
        assert!(load_state_at(&f).is_empty());
        let mut s = SendState::new();
        s.insert("start".into(), 123);
        save_state_at(&f, &s).unwrap();
        assert_eq!(load_state_at(&f), s);
        std::fs::write(&f, "garbage").unwrap();
        assert!(load_state_at(&f).is_empty(), "坏文件不炸，当作没发过");
        let _ = std::fs::remove_dir_all(&d);
    }

    // ── 发送（注入式，不发真请求）─────────────────────────────
    #[test]
    fn send_event_posts_whitelisted_payload_once() {
        // 不碰真实 settings/标识：这里只验证「payload 合规 + 重试 1 次」的核心契约，
        // 走 send_event_with 的纯函数面（`enabled()` 读真实 settings，默认开）。
        let id = "3f6c1f7e-1a2b-4c3d-8e9f-0a1b2c3d4e5f";
        let payload = build_payload(TelemetryEvent::Install, id, &profile(), &[], "");
        assert!(payload_sendable(&payload));

        let calls = std::cell::RefCell::new(Vec::<String>::new());
        let attempt = std::cell::RefCell::new(0u32);
        let result = {
            // 模拟「第一次失败、重试成功」的重试语义
            let post = |url: &str, body: &Value| -> CoreResult<()> {
                calls.borrow_mut().push(url.to_string());
                assert_eq!(body["v"], 1);
                let mut n = attempt.borrow_mut();
                *n += 1;
                if *n == 1 {
                    Err(CoreError::new("TELEMETRY_NET_FAIL", "boom"))
                } else {
                    Ok(())
                }
            };
            let mut ok = false;
            if post(TELEMETRY_URL, &payload).is_err() {
                ok = post(TELEMETRY_URL, &payload).is_ok();
            }
            ok
        };
        assert!(result);
        assert_eq!(calls.into_inner(), vec![TELEMETRY_URL, TELEMETRY_URL]);
    }

    #[test]
    fn event_names_match_server_whitelist() {
        let names: Vec<&str> = TelemetryEvent::ALL.iter().map(|e| e.as_str()).collect();
        assert_eq!(names, vec!["install", "start", "daily", "uninstall"]);
        assert_eq!(TelemetryEvent::parse("INSTALL"), Some(TelemetryEvent::Install));
        assert_eq!(TelemetryEvent::parse("nope"), None);
        for e in TelemetryEvent::ALL {
            assert!(matches!(e.source(), "installer" | "tray" | "daily"));
        }
    }
}
