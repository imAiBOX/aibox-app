//! 邀请码 / 激活码 —— **客户端本地闸门**（收费引导）。
//!
//! ## 诚实定位：这是「引导付费」，不是 DRM
//! 本地 `~/.aibox/license.json` 是可被编辑的：改文件、换二进制都能绕过。
//! 真正的裁决在服务端（激活 / 恢复 / 吊销），本地状态只是「离线也能用」的凭证。
//! 桌面单机工具做硬 DRM 的成本远大于收益，还会伤正常用户（换机、重装、断网）——
//! 所以这里的闸门只做一件事：**让没激活的人看到产品、但做不了「会写本机或拉起外部进程」的事**。
//!
//! ## 采集边界（与 `telemetry.rs` 同一隐私口径）
//! - 只上行设备指纹的 **SHA-256 十六进制**；原始硬件 UUID（macOS `IOPlatformUUID` /
//!   Windows `MachineGuid`）**绝不**落日志、**绝不**上行。
//! - 不采集用户名、主机名、序列号、IP、文件内容。
//! - 取不到硬件 UUID 时回落到 `~/.aibox/install-id`，并在状态里打 `weakFingerprint = true`
//!   ——界面据此如实提示「換主機板／重裝系統後可能要重新啟用」。
//!
//! ## 状态机（`~/.aibox/license.json`）
//! `{code, deviceHash, activatedAt, signature?, lastVerifiedAtMs?, weakFingerprint?}`
//! - 读坏 → 当作**未激活**（不 panic、不崩启动、不偷偷删除用户文件）；
//! - 激活必须服务端回 `ok:true` 才落盘；
//! - 后台静默校验最多 7 天一次（[`verify_due`]）；**断网 / 校验失败都不拦人**，
//!   只有服务端明确回 `revoked` 才降级为未激活。

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::err::{io_err, CoreError, CoreResult};
use crate::paths;

// ── 契约常量（与站点 `docs/internal/LICENSE-INVITE-CODES-20261211.md` §3 一致）──

/// 激活接口（`code` + `deviceHash` + `os` + `appVersion`）。
pub const ACTIVATE_URL: &str = "https://aibox.im/api/license/activate";
/// 恢复接口（`deviceHash` alone；重装免码靠它）。
pub const RESTORE_URL: &str = "https://aibox.im/api/license/restore";
/// 静默校验接口（`code` + `deviceHash`）。
pub const VERIFY_URL: &str = "https://aibox.im/api/license/verify";

/// 闸门拒绝时的机器码（命令层返回它，前端翻成「需要啟用」并引导去启用区）。
pub const LICENSE_REQUIRED: &str = "LICENSE_REQUIRED";

/// 码长（8 位）。
pub const CODE_LEN: usize = 8;
/// 字母表：24 个字母（去掉 `O`、`I`）+ 8 个数字（`2`–`9`）= **32 符号**。
///
/// 去 `O/I/0/1` 是为了「抄写/口述不出错」，不是安全考虑（容量 32⁸ ≈ 1.1×10¹² 已远超需求）。
pub const ALPHABET: &str = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// 网络超时（服务端正常响应 < 200ms；5s 足够，且激活流程会阻塞一次按钮）。
const TIMEOUT_SECS: u64 = 5;
/// 静默校验的最短间隔：**最多 7 天一次**（更密是白烧额度，更疏则吊销生效太慢）。
pub const VERIFY_INTERVAL_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// 启动后多久做第一次静默校验（不抢首屏带宽）。
pub const VERIFY_START_DELAY_SECS: u64 = 20;

/// `~/.aibox/license.json`（跟着数据目录走：重装不丢，换机要重新激活）。
pub fn license_file() -> PathBuf {
    paths::aibox_root().join("license.json")
}

// ── 码归一化与格式校验（纯函数）─────────────────────────────────

/// 归一化邀请码：`toUpperCase` + 去空白与连字符。
///
/// **不猜**：`O` / `I` / `0` / `1` 是刻意排除的字符，用户抄错时直接明确报错
/// （把它们「修正」成 `0`/`1` 只会让用户拿着一个错误的码反复失败）。
pub fn normalize_code(raw: &str) -> CoreResult<String> {
    let cleaned: String = raw
        .trim()
        .to_ascii_uppercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_')
        .collect();
    if cleaned.is_empty() {
        return Err(CoreError::new("LICENSE_BAD_CODE", "Invite code is empty"));
    }
    if let Some(bad) = cleaned.chars().find(|c| !ALPHABET.contains(*c)) {
        let hint = match bad {
            'O' => "the letter O",
            'I' => "the letter I",
            '0' => "the digit 0",
            '1' => "the digit 1",
            _ => "an unsupported character",
        };
        return Err(CoreError::new(
            "LICENSE_BAD_CODE",
            format!("Invite code contains {hint}; codes never contain O, I, 0 or 1"),
        ));
    }
    let len = cleaned.chars().count();
    if len != CODE_LEN {
        return Err(CoreError::new(
            "LICENSE_BAD_CODE",
            format!("Invite code must be {CODE_LEN} characters, got {len}"),
        ));
    }
    Ok(cleaned)
}

/// 展示用末 4 位（设置页只回末 4 位：够用户核对，不足以被旁人抄走）。
pub fn code_tail(code: &str) -> String {
    let chars: Vec<char> = code.chars().collect();
    let start = chars.len().saturating_sub(4);
    chars[start..].iter().collect()
}

/// 服务端 `reason` → 稳定机器码（**唯一真源**；TS 侧按同一张表翻人话）。
pub fn reason_code(reason: &str) -> &'static str {
    match reason.trim().to_ascii_lowercase().as_str() {
        "invalid-code" => "LICENSE_INVALID_CODE",
        "code-used" => "LICENSE_CODE_USED",
        "revoked" => "LICENSE_REVOKED",
        "device-already-active" => "LICENSE_DEVICE_ALREADY_ACTIVE",
        "rate-limited" => "LICENSE_RATE_LIMITED",
        "bad-request" => "LICENSE_BAD_REQUEST",
        "not-bound" => "LICENSE_NOT_BOUND",
        "not-found" => "LICENSE_NOT_FOUND",
        "mismatch" => "LICENSE_MISMATCH",
        "unavailable" => "LICENSE_UNAVAILABLE",
        _ => "LICENSE_FAILED",
    }
}

/// 服务端拒绝 → 结构化错误（`human` 是英文人话，本地化在 TS 侧）。
fn fail(reason: &str) -> CoreError {
    let human = match reason.trim().to_ascii_lowercase().as_str() {
        "invalid-code" => "This invite code does not exist",
        "code-used" => "This invite code has already been used",
        "revoked" => "This invite code has been revoked",
        "device-already-active" => "This device is already activated",
        "rate-limited" => "Too many attempts, please try again later",
        "bad-request" => "The activation request was rejected",
        "not-bound" => "This device has no activation on record",
        "not-found" => "Activation record not found",
        "mismatch" => "This code is bound to a different device",
        "unavailable" => "Activation service is unreachable",
        _ => "Activation failed",
    };
    CoreError::new(reason_code(reason), human)
}

fn reason_of(v: &Value) -> String {
    v.get("reason")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

fn ok_of(v: &Value) -> bool {
    v.get("ok").and_then(Value::as_bool) == Some(true)
}

// ── 设备指纹 ────────────────────────────────────────────────────

/// 设备标识：`hash` 是**唯一上行**的东西，`weak` 表示它是回落值不是硬件指纹。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceId {
    /// SHA-256 十六进制（小写）
    pub hash: String,
    /// `true` = 取不到硬件 UUID，用的是 `~/.aibox/install-id` 回落
    pub weak: bool,
}

fn sha256_hex(s: &str) -> String {
    let mut h = Sha256::new();
    h.update(s.as_bytes());
    let out = h.finalize();
    let mut hex = String::with_capacity(64);
    for b in out {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

impl DeviceId {
    /// 硬件 UUID → 指纹（大小写归一后再哈希：macOS 给大写、Windows 给小写，
    /// 同一台机器必须得到同一个值）。
    pub fn hardware(uuid: &str) -> Self {
        DeviceId {
            hash: sha256_hex(uuid.trim().to_ascii_lowercase().as_str()),
            weak: false,
        }
    }

    /// 回落指纹（命名空间前缀 `install-id:` 保证与硬件指纹不会撞）。
    pub fn fallback(install_id: &str) -> Self {
        DeviceId {
            hash: sha256_hex(format!("install-id:{}", install_id.trim()).as_str()),
            weak: true,
        }
    }
}

/// `ioreg -rd1 -c IOPlatformExpertDevice` → `IOPlatformUUID` 的值。
pub fn parse_mac_platform_uuid(text: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("\"IOPlatformUUID\"") else {
            continue;
        };
        let value = rest.split_once('=')?.1.trim().trim_matches('"').trim();
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

/// `reg query ... /v MachineGuid` → `MachineGuid    REG_SZ    <guid>` 的值。
pub fn parse_windows_machine_guid(text: &str) -> Option<String> {
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() != Some("MachineGuid") {
            continue;
        }
        let _kind = parts.next(); // REG_SZ
        let value = parts.next().unwrap_or("").trim();
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

/// 读本机硬件 UUID（macOS `IOPlatformUUID` / Windows `MachineGuid`）。
///
/// 其他平台（Linux 开发机 / CI）恒 `None` → 走回落指纹并标记 `weak`。
/// 这是刻意的：宁可诚实说「这指纹弱」，也不去猜一个本机没有的口径。
pub fn hardware_uuid() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("ioreg")
            .args(["-rd1", "-c", "IOPlatformExpertDevice"])
            .output()
            .ok()?;
        return parse_mac_platform_uuid(&String::from_utf8_lossy(&out.stdout));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        /// 不弹控制台（`windows_subsystem = "windows"` 下子进程仍可能闪一下黑框）。
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("reg")
            .args([
                "query",
                r"HKLM\SOFTWARE\Microsoft\Cryptography",
                "/v",
                "MachineGuid",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        return parse_windows_machine_guid(&String::from_utf8_lossy(&out.stdout));
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        None
    }
}

/// 本机设备标识（真实路径；取不到硬件 UUID → 回落 `~/.aibox/install-id`）。
pub fn device_id() -> CoreResult<DeviceId> {
    match hardware_uuid() {
        Some(uuid) => Ok(DeviceId::hardware(&uuid)),
        None => Ok(DeviceId::fallback(&crate::telemetry::ensure_install_id()?)),
    }
}

// ── 本地状态（`~/.aibox/license.json`）────────────────────────────

/// 激活状态（落盘形状 = TS 侧 `LicenseState` 契约）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LicenseState {
    /// 8 位邀请码（大写）
    pub code: String,
    /// 设备指纹（SHA-256 十六进制；用于「一码一设备」的服务端校验）
    pub device_hash: String,
    /// 激活时间（epoch ms）
    pub activated_at: u64,
    /// 服务端签名（本阶段仅存档：真正的裁决在服务端，本地不做验签）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    /// 最近一次静默校验成功的时间（epoch ms；7 天窗口的锚点）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_verified_at_ms: Option<u64>,
    /// 指纹是回落值（取不到硬件 UUID）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weak_fingerprint: Option<bool>,
}

impl LicenseState {
    /// 形状是否「像一个真激活」——坏文件一律当未激活（不 panic、不崩启动）。
    pub fn valid(&self) -> bool {
        self.code.chars().count() == CODE_LEN
            && self.code.chars().all(|c| ALPHABET.contains(c))
            && self.device_hash.len() == 64
            && self.device_hash.chars().all(|c| c.is_ascii_hexdigit())
            && self.activated_at > 0
    }

    /// 指纹是不是弱的（取不到硬件 UUID）。
    pub fn weak(&self) -> bool {
        self.weak_fingerprint.unwrap_or(false)
    }
}

/// 读状态（文件不存在 / 读不了 / 形状不对 → `None`）。
pub fn state_at(path: &Path) -> Option<LicenseState> {
    let text = std::fs::read_to_string(path).ok()?;
    let state: LicenseState = serde_json::from_str(&text).ok()?;
    state.valid().then_some(state)
}

/// 写状态（原子写 + 私有权限：码算半个凭据，别让同机其他用户顺手读到）。
pub fn save_at(path: &Path, state: &LicenseState) -> CoreResult<()> {
    let text = serde_json::to_string_pretty(state)
        .map_err(|e| CoreError::new("LICENSE_STATE", format!("serialize license state: {e}")))?;
    crate::fsops::write_text_atomic_private(path, &text)
        .map_err(|e| io_err(format!("write {}", path.display()), std::io::Error::other(e.to_string())))
}

/// 清状态（登出 / 吊销降级）。文件本来就不存在也算成功。
pub fn clear_at(path: &Path) -> CoreResult<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io_err(format!("remove {}", path.display()), e)),
    }
}

/// 读真实状态。
pub fn state() -> Option<LicenseState> {
    state_at(&license_file())
}

/// **闸门**：本地有有效状态即可（纯本地判定，**不联网**）。
///
/// 命令层用它拦「会写本机或拉起外部进程」的动作；只读命令一律放行。
pub fn active_at(path: &Path) -> bool {
    state_at(path).is_some()
}

/// [`active_at`] 的真实路径版。
pub fn active() -> bool {
    active_at(&license_file())
}

// ── 网络（同步；调用方放 spawn_blocking / 后台线程）──────────────────

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(TIMEOUT_SECS))
        .timeout_connect(Duration::from_secs(3))
        .user_agent(concat!("aibox-app/", env!("CARGO_PKG_VERSION")))
        .build()
}

/// POST 一次 JSON 并解析出参（服务端失败也回 200，所以非 2xx 才是真异常）。
pub fn post_json(url: &str, payload: &Value) -> CoreResult<Value> {
    let body = serde_json::to_string(payload)
        .map_err(|e| CoreError::new("LICENSE_BODY", format!("serialize payload: {e}")))?;
    match agent()
        .post(url)
        .set("Content-Type", "application/json")
        .set("Accept", "application/json")
        .send_string(&body)
    {
        Ok(r) => {
            let text = r
                .into_string()
                .map_err(|e| CoreError::new("LICENSE_BAD_RESPONSE", format!("read license response: {e}")))?;
            serde_json::from_str::<Value>(&text).map_err(|e| {
                CoreError::new("LICENSE_BAD_RESPONSE", format!("parse license response: {e}"))
            })
        }
        Err(ureq::Error::Status(code, _)) => Err(CoreError::new(
            "LICENSE_HTTP_ERROR",
            format!("license endpoint returned HTTP {code}"),
        )),
        Err(ureq::Error::Transport(t)) => Err(CoreError::new(
            "LICENSE_UNAVAILABLE",
            format!("could not reach license endpoint: {t}"),
        )),
    }
}

fn now_ms() -> u64 {
    crate::registry::now_ms() as u64
}

// ── 激活 / 恢复 / 校验 ────────────────────────────────────────────

/// 激活（可注入设备标识、状态路径、HTTP 出口；单测离线）。
///
/// **必须服务端回 `ok:true` 才写状态** —— 本地先写后报错等于给用户一个假「已启用」。
pub fn activate_with(
    code: &str,
    os: &str,
    app_version: &str,
    device: &DeviceId,
    path: &Path,
    post: impl Fn(&str, &Value) -> CoreResult<Value>,
) -> CoreResult<LicenseState> {
    let normalized = normalize_code(code)?;
    let body = json!({
        "code": normalized,
        "deviceHash": device.hash,
        "os": os,
        "appVersion": app_version,
    });
    let resp = post(ACTIVATE_URL, &body)?;
    if !ok_of(&resp) {
        return Err(fail(&reason_of(&resp)));
    }
    let at = now_ms();
    let state = LicenseState {
        code: resp
            .get("code")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty())
            .unwrap_or(normalized),
        device_hash: resp
            .get("deviceHash")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| device.hash.clone()),
        activated_at: resp
            .get("activatedAt")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
            .unwrap_or(at),
        signature: resp
            .get("signature")
            .and_then(Value::as_str)
            .map(str::to_string),
        last_verified_at_ms: Some(at),
        weak_fingerprint: Some(device.weak),
    };
    save_at(path, &state)?;
    Ok(state)
}

/// 真实激活（本机设备 + 真实状态路径 + 真 HTTP）。
pub fn activate(code: &str, os: &str, app_version: &str) -> CoreResult<LicenseState> {
    let device = device_id()?;
    activate_with(code, os, app_version, &device, &license_file(), post_json)
}

/// 恢复到本机已绑定过的码（可注入；重装免码的路径）。
pub fn restore_with(
    device: &DeviceId,
    path: &Path,
    post: impl Fn(&str, &Value) -> CoreResult<Value>,
) -> CoreResult<LicenseState> {
    let resp = post(RESTORE_URL, &json!({ "deviceHash": device.hash }))?;
    if !ok_of(&resp) {
        return Err(fail(&reason_of(&resp)));
    }
    let code = resp
        .get("code")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CoreError::new(
                "LICENSE_BAD_RESPONSE",
                "restore response has no invite code",
            )
        })?;
    let at = now_ms();
    let state = LicenseState {
        code,
        device_hash: device.hash.clone(),
        activated_at: resp
            .get("activatedAt")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
            .unwrap_or(at),
        signature: resp
            .get("signature")
            .and_then(Value::as_str)
            .map(str::to_string),
        last_verified_at_ms: Some(at),
        weak_fingerprint: Some(device.weak),
    };
    save_at(path, &state)?;
    Ok(state)
}

/// 真实恢复。
pub fn restore() -> CoreResult<LicenseState> {
    let device = device_id()?;
    restore_with(&device, &license_file(), post_json)
}

/// 该不该去服务端校验了（7 天一次；时钟回拨当作「刚校验过」，不被系统时间刷请求）。
pub fn verify_due(state: &LicenseState, now_ms: u64) -> bool {
    match state.last_verified_at_ms {
        Some(last) => now_ms.saturating_sub(last) >= VERIFY_INTERVAL_MS,
        None => true,
    }
}

/// 静默校验的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyOutcome {
    /// 未激活 / 还在 7 天窗口内 → 什么都没做
    Skipped,
    /// 服务端确认有效（已回写 `lastVerifiedAtMs`）
    Ok(LicenseState),
    /// 服务端明确回 `revoked` → 本地状态已清除（降级为未激活）
    Revoked,
}

/// 静默校验（可注入；**失败静默由调用方负责**，这里只把契约说清楚）。
pub fn verify_with(
    state: &LicenseState,
    path: &Path,
    post: impl Fn(&str, &Value) -> CoreResult<Value>,
    now_ms: u64,
) -> CoreResult<VerifyOutcome> {
    if !verify_due(state, now_ms) {
        return Ok(VerifyOutcome::Skipped);
    }
    let resp = post(
        VERIFY_URL,
        &json!({ "code": state.code, "deviceHash": state.device_hash }),
    )?;
    if ok_of(&resp) {
        let mut next = state.clone();
        next.last_verified_at_ms = Some(now_ms);
        save_at(path, &next)?;
        return Ok(VerifyOutcome::Ok(next));
    }
    let reason = reason_of(&resp);
    if reason.trim().eq_ignore_ascii_case("revoked") {
        // **只有明确吊销才降级**：`not-found` / `mismatch` 也可能是服务端数据问题，
        // 拿它踢人 = 用户什么都没做就被锁在门外。
        clear_at(path)?;
        return Ok(VerifyOutcome::Revoked);
    }
    Err(fail(&reason))
}

/// 真实静默校验（未激活 → `Skipped`）。
pub fn verify_now() -> CoreResult<VerifyOutcome> {
    let path = license_file();
    let Some(state) = state_at(&path) else {
        return Ok(VerifyOutcome::Skipped);
    };
    verify_with(&state, &path, post_json, now_ms())
}

/// 启动后异步跑一次静默校验（**绝不阻塞首屏**；结果只写任务日志）。
pub fn spawn_verify() {
    let _ = std::thread::Builder::new()
        .name("aibox-license-verify".into())
        .spawn(|| {
            std::thread::sleep(Duration::from_secs(VERIFY_START_DELAY_SECS));
            let line = match verify_now() {
                Ok(VerifyOutcome::Skipped) => return,
                Ok(VerifyOutcome::Ok(s)) => format!(
                    "license verify ok: tail={} weak={}",
                    code_tail(&s.code),
                    s.weak()
                ),
                Ok(VerifyOutcome::Revoked) => {
                    "license verify: revoked → activation cleared".to_string()
                }
                Err(e) => format!("license verify skipped [{}]: {}", e.code, e.human),
            };
            let _ = crate::tasklog::append("aibox", "license", &line);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aibox-license-{}-{}",
            name,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("license.json")
    }

    fn sample(code: &str) -> LicenseState {
        LicenseState {
            code: code.to_string(),
            device_hash: "a".repeat(64),
            activated_at: 1_700_000_000_000,
            signature: None,
            last_verified_at_ms: None,
            weak_fingerprint: Some(false),
        }
    }

    // ── 码归一化 ──

    #[test]
    fn normalize_accepts_lowercase_spaces_and_dashes() {
        assert_eq!(normalize_code(" abcd-efgh ").unwrap(), "ABCDEFGH");
        assert_eq!(normalize_code("ab cd ef gh").unwrap(), "ABCDEFGH");
        assert_eq!(normalize_code("AB_CD-EFGH").unwrap(), "ABCDEFGH");
        // 字母表里的字符都合法（24 字母 + 2..9）
        assert_eq!(normalize_code("23456789").unwrap(), "23456789");
        assert_eq!(normalize_code("ZYXWVTSR").unwrap(), "ZYXWVTSR");
    }

    #[test]
    fn normalize_rejects_excluded_characters() {
        for bad in ["O2345678", "I2345678", "02345678", "12345678"] {
            let err = normalize_code(bad).unwrap_err();
            assert_eq!(err.code, "LICENSE_BAD_CODE", "{bad} 必须被拒");
            assert!(
                err.human.contains("O, I, 0 or 1"),
                "必须明确说清码里没有 O/I/0/1：{}",
                err.human
            );
        }
        // 小写同样被拒（归一化后是大写）
        assert_eq!(normalize_code("o2345678").unwrap_err().code, "LICENSE_BAD_CODE");
        // 其它非法字符
        assert_eq!(normalize_code("ABC!EFGH").unwrap_err().code, "LICENSE_BAD_CODE");
        assert_eq!(normalize_code("   ").unwrap_err().code, "LICENSE_BAD_CODE");
    }

    #[test]
    fn normalize_rejects_wrong_length() {
        for bad in ["ABCDEFG", "ABCDEFGHJ", ""] {
            assert_eq!(
                normalize_code(bad).unwrap_err().code,
                "LICENSE_BAD_CODE",
                "{bad:?} 长度不对必须报错"
            );
        }
        assert_eq!(normalize_code("ABCDEFGH").unwrap().len(), CODE_LEN);
    }

    #[test]
    fn alphabet_is_32_symbols_without_ambiguous_chars() {
        assert_eq!(ALPHABET.chars().count(), 32);
        for c in ['O', 'I', '0', '1'] {
            assert!(!ALPHABET.contains(c), "{c} 不该在字母表里");
        }
    }

    #[test]
    fn code_tail_keeps_last_four() {
        assert_eq!(code_tail("ABCDEFGH"), "EFGH");
        assert_eq!(code_tail("AB"), "AB");
    }

    // ── 服务端 reason 映射 ──

    #[test]
    fn reason_codes_are_stable() {
        assert_eq!(reason_code("invalid-code"), "LICENSE_INVALID_CODE");
        assert_eq!(reason_code("code-used"), "LICENSE_CODE_USED");
        assert_eq!(reason_code("revoked"), "LICENSE_REVOKED");
        assert_eq!(
            reason_code("device-already-active"),
            "LICENSE_DEVICE_ALREADY_ACTIVE"
        );
        assert_eq!(reason_code("rate-limited"), "LICENSE_RATE_LIMITED");
        assert_eq!(reason_code("bad-request"), "LICENSE_BAD_REQUEST");
        assert_eq!(reason_code("not-bound"), "LICENSE_NOT_BOUND");
        assert_eq!(reason_code("unavailable"), "LICENSE_UNAVAILABLE");
        // 未知 reason 不猜
        assert_eq!(reason_code("who-knows"), "LICENSE_FAILED");
        // 大小写与空白宽容
        assert_eq!(reason_code("  Revoked "), "LICENSE_REVOKED");
        assert_eq!(fail("revoked").human, "This invite code has been revoked");
    }

    // ── 设备指纹 ──

    #[test]
    fn parse_mac_platform_uuid_from_ioreg() {
        let fixture = r#"+-o Imac14,1  <class IOPlatformExpertDevice, id 0x1000001fa, registered, matched, active, busy 0 (267 ms), retain 7>
    {
      "IOPlatformSerialNumber" = "C02ABCDEFGHI"
      "IOPlatformUUID" = "9F3B2C1A-1234-5678-9ABC-DEF012345678"
      "model" = "iMac14,1"
    }"#;
        assert_eq!(
            parse_mac_platform_uuid(fixture).as_deref(),
            Some("9F3B2C1A-1234-5678-9ABC-DEF012345678")
        );
        assert_eq!(parse_mac_platform_uuid("nothing here"), None);
        assert_eq!(parse_mac_platform_uuid("\"IOPlatformUUID\" = \"\""), None);
    }

    #[test]
    fn parse_windows_machine_guid_from_reg_query() {
        let fixture = "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Cryptography\r\n    MachineGuid    REG_SZ    3f2e1b7c-9d55-4a1e-8f00-abcdef012345\r\n\r\n";
        assert_eq!(
            parse_windows_machine_guid(fixture).as_deref(),
            Some("3f2e1b7c-9d55-4a1e-8f00-abcdef012345")
        );
        assert_eq!(parse_windows_machine_guid("MachineGuid    REG_SZ\r\n"), None);
        assert_eq!(parse_windows_machine_guid(""), None);
    }

    /// 同一个硬件 UUID 的不同大小写必须得到同一个指纹（macOS 大写 / Windows 小写）。
    #[test]
    fn device_hash_is_case_insensitive_and_never_contains_raw_value() {
        let a = DeviceId::hardware("9F3B2C1A-1234-5678-9ABC-DEF012345678");
        let b = DeviceId::hardware("  9f3b2c1a-1234-5678-9abc-def012345678  ");
        assert_eq!(a, b);
        assert!(!a.weak);
        assert_eq!(a.hash.len(), 64);
        assert!(a.hash.chars().all(|c| c.is_ascii_hexdigit()));
        // 原始值不能出现在哈希里（哈希是摘要，不是拼接）
        assert!(!a.hash.contains("9f3b"));
        // 64 个小写十六进制与 sha256("9f3b...") 一致
        assert_eq!(a.hash, sha256_hex("9f3b2c1a-1234-5678-9abc-def012345678"));
    }

    #[test]
    fn fallback_fingerprint_is_flagged_weak_and_namespaced() {
        let weak = DeviceId::fallback("00000000-0000-4000-8000-000000000000");
        assert!(weak.weak);
        assert_eq!(weak.hash.len(), 64);
        // 与「同字符串当硬件 UUID」不同的命名空间 → 不会撞
        assert_ne!(
            weak.hash,
            DeviceId::hardware("00000000-0000-4000-8000-000000000000").hash
        );
    }

    // ── 状态文件 ──

    #[test]
    fn state_roundtrip_and_clear() {
        let path = tmp_path("roundtrip");
        assert!(state_at(&path).is_none(), "没文件 = 未激活");
        let s = sample("ABCDEFGH");
        save_at(&path, &s).unwrap();
        assert_eq!(state_at(&path).as_ref(), Some(&s));
        assert!(active_at(&path));
        clear_at(&path).unwrap();
        assert!(state_at(&path).is_none());
        assert!(!active_at(&path));
        // 幂等：本来就没有也返回成功
        clear_at(&path).unwrap();
    }

    /// 坏文件（截断 / 类型不对 / 形状不合法）→ 未激活，**不 panic**。
    #[test]
    fn broken_state_file_degrades_to_inactive() {
        let path = tmp_path("broken");
        for bad in [
            "{",
            "null",
            "[]",
            r#"{"code":"ABC"}"#,
            r#"{"code":"ABCDEFGH","deviceHash":"short","activatedAt":1}"#,
            r#"{"code":"ABCDEFGH","deviceHash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","activatedAt":0}"#,
            r#"{"code":"ABCDEFG1","deviceHash":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","activatedAt":1}"#,
        ] {
            std::fs::write(&path, bad).unwrap();
            assert!(state_at(&path).is_none(), "坏文件必须当未激活：{bad}");
            assert!(!active_at(&path));
        }
    }

    #[test]
    fn saved_state_file_is_private_json_with_camel_case_keys() {
        let path = tmp_path("shape");
        save_at(&path, &sample("ABCDEFGH")).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["code"], "ABCDEFGH");
        assert_eq!(v["deviceHash"].as_str().unwrap().len(), 64);
        assert_eq!(v["activatedAt"], 1_700_000_000_000u64);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "码算半个凭据，文件必须 0600");
        }
    }

    // ── 激活 / 恢复（注入假 HTTP，不联网）──

    #[test]
    fn activate_writes_state_only_after_server_accepts() {
        let path = tmp_path("activate");
        let device = DeviceId::hardware("9F3B2C1A-1234-5678-9ABC-DEF012345678");
        let post = |url: &str, body: &Value| {
            assert_eq!(url, ACTIVATE_URL);
            assert_eq!(body["code"], "ABCDEFGH");
            assert_eq!(body["os"], "macos");
            assert_eq!(body["appVersion"], "0.1.60");
            assert_eq!(body["deviceHash"].as_str().unwrap().len(), 64);
            Ok(json!({
                "ok": true,
                "code": "ABCDEFGH",
                "deviceHash": body["deviceHash"].clone(),
                "activatedAt": 1_800_000_000_000u64,
                "signature": "sig",
            }))
        };
        let s = activate_with("abcd-efgh", "macos", "0.1.60", &device, &path, post).unwrap();
        assert_eq!(s.code, "ABCDEFGH");
        assert_eq!(s.activated_at, 1_800_000_000_000);
        assert_eq!(s.signature.as_deref(), Some("sig"));
        assert_eq!(s.device_hash, device.hash);
        assert!(s.last_verified_at_ms.is_some());
        assert_eq!(state_at(&path).as_ref(), Some(&s));
    }

    #[test]
    fn activate_rejection_never_writes_state() {
        let path = tmp_path("activate-reject");
        let device = DeviceId::hardware("uuid");
        for (reason, code) in [
            ("invalid-code", "LICENSE_INVALID_CODE"),
            ("code-used", "LICENSE_CODE_USED"),
            ("revoked", "LICENSE_REVOKED"),
            ("device-already-active", "LICENSE_DEVICE_ALREADY_ACTIVE"),
            ("rate-limited", "LICENSE_RATE_LIMITED"),
        ] {
            let r = reason.to_string();
            let post = move |_u: &str, _b: &Value| Ok(json!({ "ok": false, "reason": r }));
            let err = activate_with("ABCDEFGH", "macos", "0.1.60", &device, &path, post).unwrap_err();
            assert_eq!(err.code, code, "{reason} 必须映射成 {code}");
            assert!(state_at(&path).is_none(), "失败绝不能落盘");
        }
    }

    #[test]
    fn activate_rejects_bad_code_before_any_network_call() {
        let path = tmp_path("activate-badcode");
        let device = DeviceId::hardware("uuid");
        let post = |_u: &str, _b: &Value| -> CoreResult<Value> {
            panic!("码不合法时不该发请求");
        };
        let err = activate_with("ABC", "macos", "0.1.60", &device, &path, post).unwrap_err();
        assert_eq!(err.code, "LICENSE_BAD_CODE");
        assert!(state_at(&path).is_none());
    }

    #[test]
    fn restore_binds_device_and_requires_code() {
        let path = tmp_path("restore");
        let device = DeviceId::hardware("uuid");
        let post = |url: &str, body: &Value| {
            assert_eq!(url, RESTORE_URL);
            assert_eq!(body["deviceHash"], device.hash);
            Ok(json!({ "ok": true, "code": "abcdefgh", "activatedAt": 1_700_000_000_001u64 }))
        };
        let s = restore_with(&device, &path, post).unwrap();
        assert_eq!(s.code, "ABCDEFGH", "恢复的码要归一大写");
        assert_eq!(s.device_hash, device.hash);
        assert!(active_at(&path));

        // 服务端 ok 但没给 code → 不写状态、明确报错
        let path2 = tmp_path("restore-nocode");
        let post = |_u: &str, _b: &Value| Ok(json!({ "ok": true }));
        let err = restore_with(&device, &path2, post).unwrap_err();
        assert_eq!(err.code, "LICENSE_BAD_RESPONSE");
        assert!(!active_at(&path2));
    }

    #[test]
    fn restore_not_bound_is_a_clear_error() {
        let path = tmp_path("restore-notbound");
        let device = DeviceId::hardware("uuid");
        let post = |_u: &str, _b: &Value| Ok(json!({ "ok": false, "reason": "not-bound" }));
        let err = restore_with(&device, &path, post).unwrap_err();
        assert_eq!(err.code, "LICENSE_NOT_BOUND");
    }

    // ── 静默校验 ──

    #[test]
    fn verify_due_only_after_seven_days() {
        let mut s = sample("ABCDEFGH");
        s.last_verified_at_ms = None;
        assert!(verify_due(&s, 1));
        s.last_verified_at_ms = Some(1_000_000);
        assert!(!verify_due(&s, 1_000_000 + VERIFY_INTERVAL_MS - 1));
        assert!(verify_due(&s, 1_000_000 + VERIFY_INTERVAL_MS));
        // 时钟回拨 → 当作窗口内（不被系统时间刷请求）
        assert!(!verify_due(&s, 1));
    }

    #[test]
    fn verify_skips_inside_window_without_calling_server() {
        let path = tmp_path("verify-skip");
        let mut s = sample("ABCDEFGH");
        s.last_verified_at_ms = Some(1_000_000);
        save_at(&path, &s).unwrap();
        let post = |_u: &str, _b: &Value| -> CoreResult<Value> {
            panic!("7 天内不该联网校验");
        };
        let out = verify_with(&s, &path, post, 1_000_001).unwrap();
        assert_eq!(out, VerifyOutcome::Skipped);
    }

    #[test]
    fn verify_ok_refreshes_last_verified_at() {
        let path = tmp_path("verify-ok");
        let mut s = sample("ABCDEFGH");
        s.last_verified_at_ms = Some(1_000_000);
        save_at(&path, &s).unwrap();
        let post = |url: &str, body: &Value| {
            assert_eq!(url, VERIFY_URL);
            assert_eq!(body["code"], "ABCDEFGH");
            Ok(json!({ "ok": true, "status": "active" }))
        };
        let now = 1_000_000 + VERIFY_INTERVAL_MS;
        let out = verify_with(&s, &path, post, now).unwrap();
        match out {
            VerifyOutcome::Ok(next) => assert_eq!(next.last_verified_at_ms, Some(now)),
            other => panic!("必须是 Ok：{other:?}"),
        }
        assert_eq!(
            state_at(&path).unwrap().last_verified_at_ms,
            Some(now),
            "回写必须落盘"
        );
    }

    #[test]
    fn verify_revoked_clears_local_state() {
        let path = tmp_path("verify-revoked");
        let mut s = sample("ABCDEFGH");
        s.last_verified_at_ms = Some(1_000_000);
        save_at(&path, &s).unwrap();
        let post = |_u: &str, _b: &Value| Ok(json!({ "ok": false, "reason": "revoked" }));
        let out = verify_with(&s, &path, post, 1_000_000 + VERIFY_INTERVAL_MS).unwrap();
        assert_eq!(out, VerifyOutcome::Revoked);
        assert!(!active_at(&path), "吊销后必须降级为未激活");
    }

    /// `not-found` / `mismatch` **不**降级（可能是服务端数据问题），也不静默通过。
    #[test]
    fn verify_non_revoked_failure_keeps_state() {
        let path = tmp_path("verify-softfail");
        let mut s = sample("ABCDEFGH");
        s.last_verified_at_ms = Some(1_000_000);
        for reason in ["not-found", "mismatch", "unavailable"] {
            save_at(&path, &s).unwrap();
            let r = reason.to_string();
            let post = move |_u: &str, _b: &Value| Ok(json!({ "ok": false, "reason": r }));
            let err = verify_with(&s, &path, post, 1_000_000 + VERIFY_INTERVAL_MS).unwrap_err();
            assert_eq!(err.code, reason_code(reason));
            assert!(active_at(&path), "{reason} 不该把人踢出去");
            assert_eq!(
                state_at(&path).unwrap().last_verified_at_ms,
                Some(1_000_000),
                "失败不刷新时间戳（下轮还会重试）"
            );
        }
    }

    #[test]
    fn verify_network_failure_is_silent_for_the_user() {
        let path = tmp_path("verify-net");
        let s = sample("ABCDEFGH");
        save_at(&path, &s).unwrap();
        let post = |_u: &str, _b: &Value| -> CoreResult<Value> {
            Err(CoreError::new("LICENSE_UNAVAILABLE", "offline"))
        };
        assert!(verify_with(&s, &path, post, 1_000_000 + VERIFY_INTERVAL_MS).is_err());
        assert!(active_at(&path), "断网不能把已激活的人锁在门外");
    }
}
