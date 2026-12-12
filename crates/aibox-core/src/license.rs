//! 激活码 —— **客户端本地闸门**（收费引导）。
//!
//! ## 诚实定位：这是「引导付费」，不是 DRM
//! 本地 `~/.aibox/license.json` 里装的是**服务端 Ed25519 签名的令牌**（`ablt1.…`，见下）：
//! 改文件里的码 / 拷别人的文件都会因为「签不出来」或「`deviceHash` 不匹配」而失效。
//! 换二进制仍能绕过——**这是刻意接受的**（桌面单机工具做硬 DRM 的成本远大于收益，还会伤
//! 正常用户：换机、重装、断网）。所以这里的闸门只做一件事：
//! **让没激活的人看到产品、但做不了「会写本机或拉起外部进程」的事**。
//!
//! ## 令牌（规格 `docs/internal/LICENSE-TOKEN-AND-PAYMENTS-20261212.md` §2）
//! `token = "ablt1." + b64url(payloadJSON) + "." + b64url(sig)`；被签名的字节 = **ASCII 串**
//! `ablt1.` + 第二段原样（**不**解析后重新序列化：两端只需要对「字节」达成一致）。
//! 客户端**只做验签**（公钥 `assets/license-pubkey-k1.txt`，按 `kid` 查表），私钥只在站点。
//!
//! **任何一项校验失败 = 未激活**（不 panic、不锁死只读能力、不让启动失败）。
//!
//! ## 采集边界（与 `telemetry.rs` 同一隐私口径）
//! - 只上行设备指纹的 **SHA-256 十六进制**；原始硬件 UUID（macOS `IOPlatformUUID` /
//!   Windows `MachineGuid`）**绝不**落日志、**绝不**上行。
//! - 不采集用户名、主机名、序列号、IP、文件内容。
//! - 取不到硬件 UUID 时回落到 `~/.aibox/install-id`，并在状态里打 `weakFingerprint = true`
//!   ——界面据此如实提示「換主機板／重裝系統後可能要重新啟用」。
//!
//! ## 状态机（`~/.aibox/license.json`，v2）
//! `{v:2, code, deviceHash, token, obtainedAt, lastVerifiedAtMs?, weakFingerprint?}`
//! - 读坏 / 缺字段 / 令牌验不过 → 当作**未激活**（不 panic、不崩启动、不偷偷删除用户文件）；
//! - v1（有 code、无 token）→ 视为无效；启动时**静默**调一次 `restore` 换令牌（成功写 v2）；
//! - 激活必须服务端回 `ok:true` **且**带回能验过的令牌才落盘；
//! - 后台静默校验最多 6 小时一次（[`verify_due`]）；**断网 / 校验失败都不拦人**，
//!   只有服务端明确回 `revoked` 才降级为未激活；
//! - 令牌 `exp - now < 5 天` 时界面提示「請聯網以延長授權」（完全离线到期的降级是必然的）。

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
/// 线上购买：建一张 aipay.im 支付单（规格 §3.2）。
pub const PURCHASE_URL: &str = "https://aibox.im/api/license/purchase";
/// 线上购买：查单（`?reference=…&deviceHash=…`；付完就把码回给这台设备）。
pub const ORDER_URL: &str = "https://aibox.im/api/license/order";
/// 线上购买：公开只读的「开不开卖」状态（不联网猜不出来，必须问服务端）。
pub const CONFIG_STATUS_URL: &str = "https://aibox.im/api/license/config-status";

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
/// 静默校验的最短间隔：**最多 6 小时一次**（令牌有效期 30 天滚动续期，6h 是「到期前
/// 一定能续上」与「不白烧额度」的折中；更疏则吊销生效太慢）。
pub const VERIFY_INTERVAL_MS: u64 = 6 * 60 * 60 * 1000;
/// 启动后多久做第一次静默校验（不抢首屏带宽）。
pub const VERIFY_START_DELAY_SECS: u64 = 20;

/// 令牌前缀（编码版本；与 payload 里的 `v` 是两件事）。
pub const TOKEN_PREFIX: &str = "ablt1";
/// payload 语义版本（只认它，其余一律当未激活）。
pub const TOKEN_VERSION: u64 = 1;
/// 唯一已知的签名密钥 id（换钥加新 kid，不覆盖旧值）。
pub const TOKEN_KID_K1: &str = "k1";
/// 内置公钥表（公开信息）：`kid=k1` 的 base64url 原始 32 字节。
pub const TOKEN_PUBKEY_K1: &str = include_str!("../assets/license-pubkey-k1.txt");
/// 允许的时钟偏差 / 未来票据窗口（`iat <= now + 86400`）。
pub const MAX_IAT_SKEW_SECS: u64 = 86_400;
/// 到期提醒窗口：`exp - now < 5 天` 时提示「請聯網以延長授權」。
pub const EXPIRES_SOON_SECS: u64 = 5 * 24 * 60 * 60;

/// `~/.aibox/license.json`（跟着数据目录走：重装不丢，换机要重新激活）。
pub fn license_file() -> PathBuf {
    paths::aibox_root().join("license.json")
}

/// `~/.aibox/license-gate.json` —— 「要不要激活才能用」的服务端开关缓存。
///
/// 为什么缓存到本地：这是**产品总闸**，不是授权凭证。总闸默认关（下载即用），
/// 但断网时也要能判断（否则离线用户会因为一次请求失败被锁在门外）。
/// 语义与规格 `NOTICE-CENTER-AND-GATE` §1 一致：缺文件/损坏/从没拉到 → 按「不需要」。
pub fn gate_file() -> PathBuf {
    paths::aibox_root().join("license-gate.json")
}

/// 服务端总闸的本地视图。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct GateState {
    /// 是否需要激活码才能安装/升级/启动
    #[serde(default)]
    pub required: bool,
    /// 这次结论是什么时候拿到的（epoch ms；0 = 从没联网确认过）
    #[serde(default)]
    pub checked_at: u64,
}

/// 读总闸（可注入路径；缺文件/损坏 → `required=false`）。
pub fn gate_at(path: &Path) -> GateState {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<GateState>(&t).ok())
        .unwrap_or_default()
}

/// 写总闸（尽力而为：写不进去只是下次还得联网，不影响当前判断）。
pub fn save_gate_at(path: &Path, gate: GateState) -> CoreResult<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| CoreError::new("LICENSE_IO", format!("create dir: {e}")))?;
    }
    let json = serde_json::to_string_pretty(&gate)
        .map_err(|e| CoreError::new("LICENSE_IO", format!("serialize gate: {e}")))?;
    std::fs::write(path, json).map_err(|e| CoreError::new("LICENSE_IO", format!("write gate: {e}")))
}

/// 真实路径的总闸（命令层闸门用它，**必须是纯本地读**，不能联网）。
pub fn gate_required() -> bool {
    gate_at(&gate_file()).required
}

/// 拉一次服务端开关并落盘；失败保持旧值（不把「问不到」当成「不需要」）。
pub fn refresh_gate_with(get: impl Fn(&str) -> CoreResult<Value>, now_ms: u64) -> CoreResult<GateState> {
    refresh_gate_with_at(get, &gate_file(), now_ms)
}

/// 同 [`refresh_gate_with`]，但落盘路径可注入（测试不能写用户真实目录）。
pub fn refresh_gate_with_at(
    get: impl Fn(&str) -> CoreResult<Value>,
    path: &Path,
    now_ms: u64,
) -> CoreResult<GateState> {
    let cfg = parse_purchase_config(&get(CONFIG_STATUS_URL)?)?;
    let gate = GateState { required: cfg.required, checked_at: now_ms };
    save_gate_at(path, gate)?;
    Ok(gate)
}

/// 真实刷新（网络失败 → 返回错误，调用方保留旧缓存）。
pub fn refresh_gate() -> CoreResult<GateState> {
    refresh_gate_with(get_json, now_ms())
}

// ── 码归一化与格式校验（纯函数）─────────────────────────────────

/// 归一化激活码：`toUpperCase` + 去空白与连字符。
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
        return Err(CoreError::new("LICENSE_BAD_CODE", "Activation code is empty"));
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
            format!("Activation code contains {hint}; codes never contain O, I, 0 or 1"),
        ));
    }
    let len = cleaned.chars().count();
    if len != CODE_LEN {
        return Err(CoreError::new(
            "LICENSE_BAD_CODE",
            format!("Activation code must be {CODE_LEN} characters, got {len}"),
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
        // 支付下单接口用的是短名（同一含义）；两个都收，别让前端因为一个连字符就翻不出人话
        "already-active" => "LICENSE_DEVICE_ALREADY_ACTIVE",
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
        "invalid-code" => "This activation code does not exist",
        "code-used" => "This activation code has already been used",
        "revoked" => "This activation code has been revoked",
        "device-already-active" => "This device is already activated",
        "already-active" => "This device is already activated",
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

fn now_secs() -> u64 {
    now_ms() / 1000
}

// ── 授权令牌（`ablt1`）：只验签，不签发 ─────────────────────────────
//
// 客户端**永远不会**有私钥。这里只做两件事：把 base64url 解开、用内置公钥验签。
// 所有失败都归成 [`TokenError`]，由调用方统一降级为「未激活」——绝不让一条坏令牌
// 变成 panic / 启动失败 / 锁死只读能力。

/// 令牌 payload（服务端用固定键序 `JSON.stringify` 产出；客户端**只解析、不重序列化**）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenPayload {
    /// 语义版本（只认 [`TOKEN_VERSION`]）
    pub v: u64,
    /// 签名密钥 id（当前只有 `k1`）
    pub kid: String,
    /// 8 位码（必须与本地存的码一致）
    pub code: String,
    /// 该码绑定的设备指纹（hex 小写 64 位；必须等于本机算出的值）
    pub device_hash: String,
    /// 签发时间（unix 秒）
    pub iat: u64,
    /// 过期时间（unix 秒；`exp = iat + 30 天`）
    pub exp: u64,
}

impl TokenPayload {
    /// 过期时间（epoch ms，界面直接用）。
    pub fn expires_at_ms(&self) -> u64 {
        self.exp.saturating_mul(1000)
    }

    /// 是否快到期了（`exp - now < 5 天`）——界面据此提示「請聯網以延長授權」。
    pub fn expires_soon(&self, now_secs: u64) -> bool {
        self.exp.saturating_sub(now_secs) < EXPIRES_SOON_SECS
    }
}

/// 令牌校验失败的原因。
///
/// **刻意分这么细**：日志里能直接看出「是伪造 / 拷了别人的文件 / 过期 / 时钟不对」，
/// 而界面上永远是同一句「未激活」——细节只对排障有用，对用户是噪音。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenError {
    /// 三段结构 / 前缀 / base64url / JSON 任一不合法
    Malformed,
    /// 签名对不上（改了 payload 或签名）
    BadSignature,
    /// `kid` 不在内置公钥表里（未来换了钥、旧客户端不认）
    UnknownKid,
    /// 令牌绑的不是这台机器（拷了别人的 `license.json`）
    DeviceMismatch,
    /// 令牌里的码与本地存的码不一致（手改了码 / 换了票据里的码）
    CodeMismatch,
    /// 已过期（离线太久，或伪造了一个过去的票据）
    Expired,
    /// 签发时间在未来（系统时钟被拨回去 / 伪造未来票据）
    NotYetValid,
}

impl TokenError {
    /// 稳定机器串（只进日志与测试，**绝不**当用户可见文案）。
    pub fn as_str(self) -> &'static str {
        match self {
            TokenError::Malformed => "malformed",
            TokenError::BadSignature => "bad-signature",
            TokenError::UnknownKid => "unknown-kid",
            TokenError::DeviceMismatch => "device-mismatch",
            TokenError::CodeMismatch => "code-mismatch",
            TokenError::Expired => "expired",
            TokenError::NotYetValid => "not-yet-valid",
        }
    }
}

impl std::fmt::Display for TokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for TokenError {}

/// base64url（**无 padding**，`-`/`_`）解码。
///
/// 容忍尾部 `=`（粘贴场景），但内容必须是字母表内的字符——签名输入错一个字节就该整条拒绝。
/// 返回 `None` = 非法（长度模 4 余 1、或出现表外字符）。
fn b64url_decode(input: &str) -> Option<Vec<u8>> {
    let s = input.trim_end_matches('=');
    if s.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() * 3 / 4 + 2);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for ch in s.bytes() {
        let v = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a' + 26,
            b'0'..=b'9' => ch - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        } as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod test_pubkey {
    //! 只有测试能注入「另一把公钥」：生产代码**没有**改公钥表的口子，
    //! 验签路径永远走 `include_str!` 进来那份。
    //!
    //! 为什么需要：真令牌只能由站点私钥签出；单测要在本机现签，就得让客户端认测试密钥。
    //! 用 `thread_local`（而不是 `static Mutex`）是为了让并行跑的测试互不干扰。
    use std::cell::RefCell;

    thread_local! {
        static OVERRIDE: RefCell<Option<(String, [u8; 32])>> = const { RefCell::new(None) };
    }

    pub(super) fn set(kid: &str, pubkey: [u8; 32]) {
        OVERRIDE.with(|c| *c.borrow_mut() = Some((kid.to_string(), pubkey)));
    }

    pub(super) fn get(kid: &str) -> Option<[u8; 32]> {
        OVERRIDE.with(|c| {
            c.borrow()
                .as_ref()
                .filter(|(k, _)| k == kid)
                .map(|(_, bytes)| *bytes)
        })
    }
}

/// `kid` → 公钥（**唯一真源**；换钥就加一行，旧 kid 不删）。
fn public_key_for(kid: &str) -> Option<ed25519_dalek::VerifyingKey> {
    #[cfg(test)]
    if let Some(bytes) = test_pubkey::get(kid) {
        return ed25519_dalek::VerifyingKey::from_bytes(&bytes).ok();
    }
    let raw = match kid {
        TOKEN_KID_K1 => TOKEN_PUBKEY_K1.trim(),
        _ => return None,
    };
    let bytes: [u8; 32] = b64url_decode(raw)?.as_slice().try_into().ok()?;
    ed25519_dalek::VerifyingKey::from_bytes(&bytes).ok()
}

/// 验签 + 全部字段校验（**唯一真源**）。
///
/// `expected_code = None` 表示调用方还没有本地码（只验「这台机器 + 版本 + 时间」）。
/// 校验顺序按规格 §2：结构 → `kid` → 签名 → `v` → `code` → `deviceHash` → `exp` → `iat`。
pub fn verify_token_ex(
    token: &str,
    expected_device_hash: &str,
    expected_code: Option<&str>,
    now_secs: u64,
) -> Result<TokenPayload, TokenError> {
    let token = token.trim();
    let mut parts = token.split('.');
    let (Some(prefix), Some(payload_b64), Some(sig_b64), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(TokenError::Malformed);
    };
    if prefix != TOKEN_PREFIX || payload_b64.is_empty() || sig_b64.is_empty() {
        return Err(TokenError::Malformed);
    }

    // 1. 先解 payload（只为拿 `kid` 与字段；验签对的是**原始字节**，不是重新序列化的结果）
    let payload_bytes = b64url_decode(payload_b64).ok_or(TokenError::Malformed)?;
    let payload: TokenPayload =
        serde_json::from_slice(&payload_bytes).map_err(|_| TokenError::Malformed)?;

    // 2. `kid` → 公钥
    let pubkey = public_key_for(&payload.kid).ok_or(TokenError::UnknownKid)?;

    // 3. Ed25519 验签（严格模式：拒绝非规范签名，不给可锻性留口子）
    let sig_bytes = b64url_decode(sig_b64).ok_or(TokenError::Malformed)?;
    let sig: [u8; 64] = sig_bytes.as_slice().try_into().map_err(|_| TokenError::Malformed)?;
    let signed = format!("{TOKEN_PREFIX}.{payload_b64}");
    pubkey
        .verify_strict(signed.as_bytes(), &ed25519_dalek::Signature::from_bytes(&sig))
        .map_err(|_| TokenError::BadSignature)?;

    // 4. 语义校验（签名对≠内容对：服务端的 bug / 我们的 bug 都要能挡住）
    if payload.v != TOKEN_VERSION {
        return Err(TokenError::Malformed);
    }
    if let Some(code) = expected_code {
        if !payload.code.eq_ignore_ascii_case(code.trim()) {
            return Err(TokenError::CodeMismatch);
        }
    }
    if !payload.device_hash.eq_ignore_ascii_case(expected_device_hash.trim()) {
        return Err(TokenError::DeviceMismatch);
    }
    if payload.exp <= now_secs {
        return Err(TokenError::Expired);
    }
    if payload.iat > now_secs.saturating_add(MAX_IAT_SKEW_SECS) {
        return Err(TokenError::NotYetValid);
    }
    Ok(payload)
}

/// 验签（系统时钟）：只校验「这台机器 + 版本 + 时间」——本地码的比对由调用方做
/// （[`verify_token_for_code`] 是带码的完整版）。
pub fn verify_token(token: &str, expected_device_hash: &str) -> Result<TokenPayload, TokenError> {
    verify_token_ex(token, expected_device_hash, None, now_secs())
}

/// 带码的完整校验（激活 / 本地票据判定都走它）。
pub fn verify_token_for_code(
    token: &str,
    expected_device_hash: &str,
    expected_code: &str,
) -> Result<TokenPayload, TokenError> {
    verify_token_ex(token, expected_device_hash, Some(expected_code), now_secs())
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

/// 本地票据文件格式版本（v1 = 无令牌，一律视为无效）。
pub const STATE_VERSION: u64 = 2;

/// 附加文本上限（与后台/站点同一口径：按 Unicode code point 200）。
pub const PAYLOAD_MAX_CHARS: usize = 200;

/// 清洗服务端下发的附加文本。
///
/// 三件事，都在客户端做一遍（服务端已经做过，但这里不能信**任何**进来的字符串）：
/// 1. 去掉首尾空白；
/// 2. 去掉控制字符（保留 `\n` 换行、`\t`、`\r`：表格/多行文本要靠它们排版）；
/// 3. 超过 200 字符截断 —— 服务端超长是拒绝（不截断），客户端只能截断：
///    宁可少显示一截，也不要让一块文本把消息区撑破。
pub fn clean_payload(raw: &str) -> String {
    let filtered: String = raw
        .chars()
        .filter(|c| {
            let n = *c as u32;
            !(n < 0x20 && n != 0x09 && n != 0x0A && n != 0x0D) && n != 0x7F
        })
        .collect();
    filtered.trim().chars().take(PAYLOAD_MAX_CHARS).collect()
}

/// 从响应里取附加文本；**字段缺失 = `None`**（老服务端/老接口，调用方保留原值）。
/// 码的到期时间（服务端 `codeExpiresAt`；0/缺省 → None = 不限期）。
fn code_expires_of(resp: &Value) -> Option<u64> {
    resp.get("codeExpiresAt")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
}

fn payload_of(resp: &Value) -> Option<String> {
    resp.get("payload").and_then(Value::as_str).map(clean_payload)
}

/// 激活状态（落盘形状 = TS 侧 `LicenseView` 的上游：**只存服务端签名的令牌**）。
///
/// v1（`{code, deviceHash, activatedAt, signature?}`）不再被接受：没有令牌就等于
/// 「改个文本就能白嫖」，正是本轮要堵的口子。启动时会静默调一次 `restore` 换 v2。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct LicenseState {
    /// 格式版本（必须 = [`STATE_VERSION`]）
    pub v: u64,
    /// 8 位激活码（大写）
    pub code: String,
    /// 设备指纹（SHA-256 十六进制；用于「一码一设备」的服务端校验）
    pub device_hash: String,
    /// 服务端签名的授权令牌（`ablt1.<payload>.<sig>`）——**唯一的激活凭证**
    pub token: String,
    /// 拿到这张令牌的本地时间（epoch ms）
    pub obtained_at: u64,
    /// 最近一次静默校验成功的时间（epoch ms；6 小时窗口的锚点）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_verified_at_ms: Option<u64>,
    /// 指纹是回落值（取不到硬件 UUID）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weak_fingerprint: Option<bool>,
    /// 码本身的有效期（epoch ms；None/0 = 不限期）。服务端说了算，本地只存来展示。
    ///
    /// 与令牌的 `exp` 是两件事：令牌 30 天滚动（联网就续），码的到期是运营定的终点。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_expires_at: Option<u64>,
    /// 跟随这条码下发给用户看的文本（抽奖号之类，运营在后台按码填写；空串 = 没有内容）。
    ///
    /// **不进令牌**：令牌 30 天滚动，把可变内容签进去等于「运营改了字要等用户换票」。
    /// `#[serde(default)]` 让没有这个键的旧 v2 文件照样读得出来。
    #[serde(default)]
    pub payload: String,
}

impl LicenseState {
    /// 形状是否「像一个真票据」——坏文件一律当未激活（不 panic、不崩启动）。
    ///
    /// 注意：这里**不**验签（`valid` 是纯形状判定，给序列化/读文件用）；
    /// 「算不算激活」必须走 [`Self::payload`] / [`active_at`]。
    pub fn valid(&self) -> bool {
        self.v == STATE_VERSION
            && self.code.chars().count() == CODE_LEN
            && self.code.chars().all(|c| ALPHABET.contains(c))
            && self.device_hash.len() == 64
            && self.device_hash.chars().all(|c| c.is_ascii_hexdigit())
            && !self.token.trim().is_empty()
            && self.obtained_at > 0
    }

    /// 验签后的 payload（`None` = 票据不被信任：伪造 / 拷来的 / 过期 / 时钟不对）。
    pub fn payload(&self) -> Option<TokenPayload> {
        if !self.valid() {
            return None;
        }
        verify_token_for_code(&self.token, &self.device_hash, &self.code).ok()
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

/// **闸门**：本地票据**重复验签通过**才算激活（纯本地判定，**不联网**）。
///
/// 命令层用它拦「会写本机或拉起外部进程」的动作；只读命令一律放行。
/// 放松逻辑一律不允许：**没有「验签失败但 code 存在就算激活」这种分支**。
pub fn active_at(path: &Path) -> bool {
    state_at(path).is_some_and(|s| s.payload().is_some())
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

/// 把 ureq 的结果统一成「JSON 或结构化错误」（服务端失败也回 200，所以非 2xx 才是真异常）。
fn read_json(result: Result<ureq::Response, ureq::Error>) -> CoreResult<Value> {
    match result {
        Ok(r) => {
            let text = r.into_string().map_err(|e| {
                CoreError::new("LICENSE_BAD_RESPONSE", format!("read license response: {e}"))
            })?;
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

/// POST 一次 JSON 并解析出参。
pub fn post_json(url: &str, payload: &Value) -> CoreResult<Value> {
    let body = serde_json::to_string(payload)
        .map_err(|e| CoreError::new("LICENSE_BODY", format!("serialize payload: {e}")))?;
    read_json(
        agent()
            .post(url)
            .set("Content-Type", "application/json")
            .set("Accept", "application/json")
            .send_string(&body),
    )
}

/// GET 一次 JSON（查单 / 公开配置）。
pub fn get_json(url: &str) -> CoreResult<Value> {
    read_json(agent().get(url).set("Accept", "application/json").call())
}

fn now_ms() -> u64 {
    crate::registry::now_ms() as u64
}

// ── 激活 / 恢复 / 购买 / 校验 ────────────────────────────────────

/// 从服务端响应里取出「可验过」的令牌（**落盘前的唯一入口**）。
///
/// 两个理由：①没令牌 = 旧服务端 / 被中间人捧了 = 不能算激活；
/// ②令牌里的 `code` / `deviceHash` 必须与本次请求一致 —— 否则就是拿了一张别的设备的票。
fn take_token(
    resp: &Value,
    code: &str,
    device_hash: &str,
) -> CoreResult<(String, TokenPayload)> {
    let token = resp
        .get("token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CoreError::new(
                "LICENSE_BAD_RESPONSE",
                "license response has no signed token",
            )
        })?
        .to_string();
    let payload = verify_token_ex(&token, device_hash, Some(code), now_secs()).map_err(|e| {
        CoreError::new(
            "LICENSE_BAD_RESPONSE",
            format!("license token rejected: {e}"),
        )
    })?;
    Ok((token, payload))
}

/// 激活（可注入设备标识、状态路径、HTTP 出口；单测离线）。
///
/// **必须服务端回 `ok:true` 且带回能验过的令牌才写状态** —— 本地先写后报错
/// 等于给用户一个假「已启用」。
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
    let code = resp
        .get("code")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty())
        .unwrap_or(normalized);
    let device_hash = resp
        .get("deviceHash")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| device.hash.clone());
    let (token, _payload) = take_token(&resp, &code, &device_hash)?;
    let state = LicenseState {
        v: STATE_VERSION,
        code,
        device_hash,
        token,
        obtained_at: resp
            .get("activatedAt")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
            .unwrap_or(at),
        last_verified_at_ms: Some(at),
        weak_fingerprint: Some(device.weak),
        code_expires_at: code_expires_of(&resp),
        payload: payload_of(&resp).unwrap_or_default(),
    };
    save_at(path, &state)?;
    Ok(state)
}

/// 真实激活（本机设备 + 真实状态路径 + 真 HTTP）。
pub fn activate(code: &str, os: &str, app_version: &str) -> CoreResult<LicenseState> {
    let device = device_id()?;
    activate_with(code, os, app_version, &device, &license_file(), post_json)
}

/// 用**已有的令牌**落盘（线上购买付完款后：服务端已经把码发给这台设备了）。
///
/// 为什么不让前端再走一次 `activate`：那会白白再打一次服务端（还消耗激活限速），
/// 而令牌本身已经是「这个码 + 这台设备」的完整凭证。验签不过就不落盘。
pub fn adopt_token_with(
    code: &str,
    token: &str,
    device: &DeviceId,
    path: &Path,
) -> CoreResult<LicenseState> {
    adopt_token_with_payload(code, token, "", device, path)
}

/// 同 [`adopt_token_with`]，但把购买响应里的附加文本一起落盘。
///
/// 为什么单独开一个函数：查单接口的 `paid` 体里就带着 payload，白丢一次网络往返才拿得到的
/// 内容没道理——用户付完钱第一眼就该看到自己那份（抽奖号）。
pub fn adopt_token_with_payload(
    code: &str,
    token: &str,
    payload: &str,
    device: &DeviceId,
    path: &Path,
) -> CoreResult<LicenseState> {
    let normalized = normalize_code(code)?;
    verify_token_ex(token, &device.hash, Some(&normalized), now_secs())
        .map_err(|e| CoreError::new("LICENSE_BAD_TOKEN", format!("license token rejected: {e}")))?;
    let state = LicenseState {
        v: STATE_VERSION,
        code: normalized,
        device_hash: device.hash.clone(),
        token: token.trim().to_string(),
        obtained_at: now_ms(),
        last_verified_at_ms: Some(now_ms()),
        weak_fingerprint: Some(device.weak),
        // 查单/激活响应里带的到期时间由调用方随后 verify 刷新；这里不猜
        code_expires_at: None,
        payload: clean_payload(payload),
    };
    save_at(path, &state)?;
    Ok(state)
}

/// 真实「拿令牌落盘」（购买完成路径）。
pub fn adopt_token(code: &str, token: &str, payload: &str) -> CoreResult<LicenseState> {
    let device = device_id()?;
    adopt_token_with_payload(code, token, payload, &device, &license_file())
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
    let at = now_ms();
    let code = resp
        .get("code")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            CoreError::new(
                "LICENSE_BAD_RESPONSE",
                "restore response has no activation code",
            )
        })?;
    let (token, _payload) = take_token(&resp, &code, &device.hash)?;
    let state = LicenseState {
        v: STATE_VERSION,
        code,
        device_hash: device.hash.clone(),
        token,
        obtained_at: resp
            .get("activatedAt")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
            .unwrap_or(at),
        last_verified_at_ms: Some(at),
        weak_fingerprint: Some(device.weak),
        code_expires_at: code_expires_of(&resp),
        payload: payload_of(&resp).unwrap_or_default(),
    };
    save_at(path, &state)?;
    Ok(state)
}

/// 真实恢复。
pub fn restore() -> CoreResult<LicenseState> {
    let device = device_id()?;
    restore_with(&device, &license_file(), post_json)
}

/// v1 票据 → v2 静默迁移（**不打扰用户**：成功就换票，失败什么都不说）。
///
/// v1 = `{code, deviceHash, activatedAt, signature?}`（无令牌）。它已经不算激活了，
/// 但老用户不该因为升级一下就被锁在外面 —— 启动后台跑一次 `restore`，
/// 服务端认这个设备就把 30 天令牌发回来。
///
/// 返回 `Some(state)` = 迁移成功（已写 v2）；`None` = 不需要 / 迁移不了（文件不动）。
pub fn migrate_v1_at(
    path: &Path,
    post: impl Fn(&str, &Value) -> CoreResult<Value>,
) -> CoreResult<Option<LicenseState>> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok(None);
    };
    let Ok(raw) = serde_json::from_str::<Value>(&text) else {
        return Ok(None);
    };
    // v2 已经不需要迁移（不管验不验得过，都不是「迁移」的事）
    if raw.get("v").and_then(Value::as_u64) == Some(STATE_VERSION) {
        return Ok(None);
    }
    let Some(code) = raw
        .get("code")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| normalize_code(s).is_ok())
    else {
        return Ok(None);
    };
    let device_hash = raw
        .get("deviceHash")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.len() == 64)
        .map(str::to_string);
    // 用**文件里的**指纹去换票：它才是服务端绑定的那个（本机算出来的可能因为换了主板而不同）
    let device = DeviceId {
        hash: device_hash.unwrap_or_else(|| String::new()),
        weak: raw
            .get("weakFingerprint")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    };
    if device.hash.is_empty() {
        return Ok(None);
    }
    match restore_with(&device, path, post) {
        Ok(state) if state.code.eq_ignore_ascii_case(&code) => Ok(Some(state)),
        // 迁移是「顺手做好事」：任何失败都不该报错、也不该删用户的文件
        _ => Ok(None),
    }
}

/// 真实 v1 → v2 迁移（启动后台线程调；失败静默）。
pub fn migrate_v1() -> CoreResult<Option<LicenseState>> {
    migrate_v1_at(&license_file(), post_json)
}

/// 该不该去服务端校验了（6 小时一次；时钟回拨当作「刚校验过」，不被系统时间刷请求）。
pub fn verify_due(state: &LicenseState, now_ms: u64) -> bool {
    match state.last_verified_at_ms {
        Some(last) => now_ms.saturating_sub(last) >= VERIFY_INTERVAL_MS,
        None => true,
    }
}

/// 静默校验的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyOutcome {
    /// 未激活 / 还在 6 小时窗口内 → 什么都没做
    Skipped,
    /// 服务端确认有效（已回写 `lastVerifiedAtMs`，拿到了新令牌就一起换）
    Ok(LicenseState),
    /// 服务端明确回 `revoked` → 本地状态已清除（降级为未激活）
    Revoked,
}

/// 静默校验（可注入；**失败静默由调用方负责**，这里只把契约说清楚）。
///
/// 成功后：服务端发新令牌就**验签后**换掉本地的（滚动 30 天续期）；
/// 没发令牌就只刷新时间戳（旧令牌还有效，不因服务端少给一个字段就踢人）。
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
        if let Some(token) = resp
            .get("token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            // 新令牌也得验过才存：服务端 bug / 中间人都不能把一张无效票据写进本地
            verify_token_ex(token, &state.device_hash, Some(&state.code), now_ms / 1000)
                .map_err(|e| {
                    CoreError::new("LICENSE_BAD_RESPONSE", format!("refresh token rejected: {e}"))
                })?;
            next.token = token.to_string();
        }
        // 内容按服务端当前值刷新（运营后来改的文本，用户联网就能看到新版）；
        // 服务端没回这个字段（老版本）→ 保留本地原值，不清空。
        if let Some(payload) = payload_of(&resp) {
            next.payload = payload;
        }
        // 到期时间同样以服务端当前值为准（后台把 0 改成具体日期，下一次校验就生效）
        if code_expires_of(&resp).is_some() {
            next.code_expires_at = code_expires_of(&resp);
        }
        next.last_verified_at_ms = Some(now_ms);
        save_at(path, &next)?;
        return Ok(VerifyOutcome::Ok(next));
    }
    let reason = reason_of(&resp);
    // `expired` 与 `revoked` 同一个后果：本地票作废（后台给码设了到期时间，到点就该停）。
    // 其它 reason（not-found / mismatch / unavailable）仍然保留本地票：那是服务端数据问题，
    // 不该把用户锁在门外。
    if reason.trim().eq_ignore_ascii_case("revoked") || reason.trim().eq_ignore_ascii_case("expired") {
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
///
/// 顺序：先尝试 v1 → v2 静默迁移（老用户的票据本来就不算激活，能换就顺手换），
/// 再按 6 小时窗口做静默校验。**全程不弹窗、不抦截。**
pub fn spawn_verify() {
    let _ = std::thread::Builder::new()
        .name("aibox-license-verify".into())
        .spawn(|| {
            std::thread::sleep(Duration::from_secs(VERIFY_START_DELAY_SECS));
            let migrated = match migrate_v1() {
                Ok(Some(s)) => Some(format!(
                    "license migrated v1→v2: tail={}",
                    code_tail(&s.code)
                )),
                Ok(None) => None,
                Err(e) => Some(format!("license migration skipped [{}]: {}", e.code, e.human)),
            };
            let line = match verify_now() {
                Ok(VerifyOutcome::Skipped) => migrated,
                Ok(VerifyOutcome::Ok(s)) => Some(format!(
                    "license verify ok: tail={} weak={}",
                    code_tail(&s.code),
                    s.weak()
                )),
                Ok(VerifyOutcome::Revoked) => {
                    Some("license verify: revoked → activation cleared".to_string())
                }
                Err(e) => Some(format!("license verify skipped [{}]: {}", e.code, e.human)),
            };
            if let Some(line) = line {
                let _ = crate::tasklog::append("aibox", "license", &line);
            }
        });
}

// ── 线上购买（aipay.im；规格 §3.2 / §5）──────────────────────────────
//
// 三个接口都是同步的（与激活同款 ureq），调用方放 `spawn_blocking`。
// 全链路 fail-quiet：服务端任何失败都是 200 + `{ok:false, reason}`，
// 所以这里把 reason 翻成稳定机器码，由 TS 翻人话。

/// 公开只读的「开不开卖」（未激活页据此决定按钮能不能点）。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PurchaseConfig {
    /// 服务端开关 + key 齐 + 价目齐才算开放
    pub enabled: bool,
    /// 金额（字符串：保留服务端给的十进制形态，不做浮点运算）
    pub amount: String,
    /// 币种（如 `USDT`）
    pub asset: String,
    /// 链（如 `bsc`）
    pub chain_key: String,
    /// 是否需要激活码（产品总闸；缺省 false —— 老服务端没有这个字段时不能突然锁死所有人）
    pub required: bool,
}

/// 建单成功后的收银台信息（**付款页面链接**，不是收款地址）。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PurchaseOrder {
    /// aipay 单号（轮询 `GET /order` 用）
    pub reference: String,
    /// 收银台链接（客户端渲染成二维码）
    pub checkout_url: String,
    /// 金额
    pub amount: String,
    /// 币种
    pub asset: String,
    /// 链
    pub chain_key: String,
    /// 单据过期时间（epoch ms；服务端没给就不猜）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
}

/// 查单结果（`pending|paid|expired|cancelled`）。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OrderStatus {
    /// 稳定状态串（认不得的一律当 `pending`，不抦测）
    pub status: String,
    /// 已付款时的激活码（8 位大写；未付不可得）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// 已付款时可选的授权令牌（服务端目前只回码，留给以后）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// 已付款时这条码的附加文本（抽奖号之类；服务端可能不回）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<String>,
}

impl OrderStatus {
    /// 已付款（并且拿到了码）
    pub fn is_paid(&self) -> bool {
        self.status == "paid"
    }

    /// 终态（不用再轮询）
    pub fn is_terminal(&self) -> bool {
        matches!(self.status.as_str(), "paid" | "expired" | "cancelled")
    }
}

/// 单号只允许 URL 安全字符（阻止把参数拼进 path/query 的注入）。
fn valid_reference(reference: &str) -> bool {
    let r = reference.trim();
    !r.is_empty() && r.len() <= 128 && r.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn parse_purchase_config(resp: &Value) -> CoreResult<PurchaseConfig> {
    if !ok_of(resp) {
        return Err(fail(&reason_of(resp)));
    }
    Ok(PurchaseConfig {
        enabled: resp.get("enabled").and_then(Value::as_bool) == Some(true),
        amount: resp
            .get("amount")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string(),
        asset: resp
            .get("asset")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string(),
        chain_key: resp
            .get("chainKey")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string(),
        required: resp.get("required").and_then(Value::as_bool) == Some(true),
    })
}

/// 读「开不开卖」（可注入 HTTP）。
pub fn purchase_config_with(get: impl Fn(&str) -> CoreResult<Value>) -> CoreResult<PurchaseConfig> {
    parse_purchase_config(&get(CONFIG_STATUS_URL)?)
}

/// 真实读取。
pub fn purchase_config() -> CoreResult<PurchaseConfig> {
    purchase_config_with(get_json)
}

fn parse_purchase_order(resp: &Value) -> CoreResult<PurchaseOrder> {
    if !ok_of(resp) {
        return Err(fail(&reason_of(resp)));
    }
    let text = |key: &str| -> String {
        resp.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let reference = text("reference");
    let checkout_url = text("checkoutUrl");
    if !valid_reference(&reference) || !checkout_url.starts_with("https://") {
        return Err(CoreError::new(
            "LICENSE_BAD_RESPONSE",
            "purchase response is missing a usable reference/checkoutUrl",
        ));
    }
    Ok(PurchaseOrder {
        reference,
        checkout_url,
        amount: text("amount"),
        asset: text("asset"),
        chain_key: text("chainKey"),
        expires_at: resp.get("expiresAt").and_then(Value::as_u64).filter(|n| *n > 0),
    })
}

/// 建支付单（可注入设备标识与 HTTP 出口；单测离线）。
pub fn purchase_start_with(
    os: &str,
    app_version: &str,
    device: &DeviceId,
    post: impl Fn(&str, &Value) -> CoreResult<Value>,
) -> CoreResult<PurchaseOrder> {
    let body = json!({
        "deviceHash": device.hash,
        "os": os,
        "appVersion": app_version,
    });
    parse_purchase_order(&post(PURCHASE_URL, &body)?)
}

/// 真实建单。
pub fn purchase_start(os: &str, app_version: &str) -> CoreResult<PurchaseOrder> {
    let device = device_id()?;
    purchase_start_with(os, app_version, &device, post_json)
}

fn parse_order_status(resp: &Value) -> CoreResult<OrderStatus> {
    if !ok_of(resp) {
        return Err(fail(&reason_of(resp)));
    }
    let status = resp
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    // 认不得的状态 = 服务端契约变了：如实报错，不猜「付了」也不猜「过期了」
    if !matches!(status.as_str(), "pending" | "paid" | "expired" | "cancelled") {
        return Err(CoreError::new(
            "LICENSE_BAD_RESPONSE",
            format!("unknown order status: {status}"),
        ));
    }
    Ok(OrderStatus {
        status,
        code: resp
            .get("code")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty()),
        token: resp
            .get("token")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        // 付完款第一眼就该看到它（抽奖号是购买后才知道的内容），别等 6 小时静默校验
        payload: payload_of(resp).filter(|s| !s.is_empty()),
    })
}

/// 查单（可注入设备标识与 HTTP 出口；单测离线）。
pub fn order_status_with(
    reference: &str,
    device: &DeviceId,
    get: impl Fn(&str) -> CoreResult<Value>,
) -> CoreResult<OrderStatus> {
    if !valid_reference(reference) {
        return Err(CoreError::new(
            "LICENSE_BAD_REQUEST",
            "order reference is not a valid order id",
        ));
    }
    let url = format!(
        "{ORDER_URL}?reference={}&deviceHash={}",
        reference.trim(),
        device.hash
    );
    parse_order_status(&get(&url)?)
}

/// 真实查单。
pub fn order_status(reference: &str) -> CoreResult<OrderStatus> {
    let device = device_id()?;
    order_status_with(reference, &device, get_json)
}

#[cfg(test)]
mod tests {
    use super::*;
    // 只有测试能签名：生产代码里没有 `SigningKey`（签不出来 = 改文件白嫆失效）。
    use ed25519_dalek::{Signer, SigningKey};

    /// 测试密钥 seed（固定值：同样的测试每跑一次都得到同一张令牌，方便对比）。
    const TEST_SEED: [u8; 32] = [7u8; 32];

    fn signing_key() -> SigningKey {
        SigningKey::from_bytes(&TEST_SEED)
    }

    /// 测试公钥装上（`thread_local`；同一测试线程内生效）。
    fn install_test_key() {
        test_pubkey::set(TOKEN_KID_K1, signing_key().verifying_key().to_bytes());
    }

    /// base64url 无 padding（与服务端 `b64url` 同一张表）。
    fn b64url(input: &[u8]) -> String {
        const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
        for chunk in input.chunks(3) {
            let n = ((chunk[0] as u32) << 16)
                | ((*chunk.get(1).unwrap_or(&0) as u32) << 8)
                | *chunk.get(2).unwrap_or(&0) as u32;
            // 1 字节→2 字符，2 字节→3 字符，3 字节→4 字符
            let take = match chunk.len() {
                1 => 2,
                2 => 3,
                _ => 4,
            };
            for i in 0..take {
                out.push(TABLE[((n >> (18 - 6 * i)) & 63) as usize] as char);
            }
        }
        out
    }

    /// 现签一张令牌（**固定键序**：与站点 `JSON.stringify` 产出逐字节一致）。
    fn mint_with(code: &str, device_hash: &str, iat: u64, exp: u64, kid: &str) -> String {
        let payload = format!(
            r#"{{"code":"{code}","deviceHash":"{device_hash}","exp":{exp},"iat":{iat},"kid":"{kid}","v":1}}"#
        );
        let p = b64url(payload.as_bytes());
        let sig = signing_key().sign(format!("{TOKEN_PREFIX}.{p}").as_bytes());
        format!("{TOKEN_PREFIX}.{p}.{}", b64url(&sig.to_bytes()))
    }

    /// 当前时间签一张 30 天令牌。
    fn mint(code: &str, device_hash: &str) -> String {
        let now = now_secs();
        mint_with(code, device_hash, now, now + 2_592_000, TOKEN_KID_K1)
    }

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
        install_test_key();
        let device_hash = "a".repeat(64);
        LicenseState {
            v: STATE_VERSION,
            code: code.to_string(),
            device_hash: device_hash.clone(),
            token: mint(code, &device_hash),
            obtained_at: 1_700_000_000_000,
            last_verified_at_ms: None,
            weak_fingerprint: Some(false),
            code_expires_at: None,
            payload: String::new(),
        }
    }

    // ── 总闸（要不要激活才能用）──

    fn gate_tmp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aibox-gate-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("license-gate.json")
    }

    #[test]
    fn gate_missing_file_means_not_required() {
        // 从没联网确认过 → 不能把离线用户锁在门外
        assert!(!gate_at(&gate_tmp()).required);
    }

    #[test]
    fn gate_roundtrip_and_corrupt_falls_back_to_false() {
        let path = gate_tmp();
        save_gate_at(&path, GateState { required: true, checked_at: 42 }).unwrap();
        let got = gate_at(&path);
        assert!(got.required);
        assert_eq!(got.checked_at, 42);

        std::fs::write(&path, "{not json").unwrap();
        assert!(!gate_at(&path).required, "损坏 → 按不需要，不猜");
    }

    #[test]
    fn refresh_gate_reads_required_from_server_and_keeps_old_on_error() {
        let path = gate_tmp();
        // 先落一个「开」的旧值
        save_gate_at(&path, GateState { required: true, checked_at: 1 }).unwrap();

        // 服务端说 required=1 → 写 1
        let gate = refresh_gate_with_at(
            |_url| Ok(json!({ "ok": true, "required": true, "enabled": false })),
            &path,
            100,
        )
        .unwrap();
        assert!(gate.required);
        assert_eq!(gate_at(&path).checked_at, 100);

        // 老服务端没有 required 字段 → 视为 false（不能因为缺字段就锁人）
        let gate = refresh_gate_with_at(
            |_url| Ok(json!({ "ok": true, "enabled": false })),
            &path,
            200,
        )
        .unwrap();
        assert!(!gate.required);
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
        assert_eq!(fail("revoked").human, "This activation code has been revoked");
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

    /// 坏文件（截断 / 类型不对 / 形状不合法 / v1 旧格式 / 令牌为空）→ 未激活，**不 panic**。
    #[test]
    fn broken_state_file_degrades_to_inactive() {
        let path = tmp_path("broken");
        let hash = "a".repeat(64);
        for bad in [
            "{".to_string(),
            "null".to_string(),
            "[]".to_string(),
            r#"{"code":"ABC"}"#.to_string(),
            // v2 形状但字段缺失/不合法
            format!(r#"{{"v":2,"code":"ABCDEFGH","deviceHash":"short","token":"t","obtainedAt":1}}"#),
            format!(r#"{{"v":2,"code":"ABCDEFGH","deviceHash":"{hash}","token":"","obtainedAt":1}}"#),
            format!(r#"{{"v":2,"code":"ABCDEFGH","deviceHash":"{hash}","token":"t","obtainedAt":0}}"#),
            format!(r#"{{"v":2,"code":"ABCDEFG1","deviceHash":"{hash}","token":"t","obtainedAt":1}}"#),
            // v1（无 token）→ 一律无效（静默迁移是另一条路）
            format!(r#"{{"code":"ABCDEFGH","deviceHash":"{hash}","activatedAt":1}}"#),
        ] {
            std::fs::write(&path, &bad).unwrap();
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
        assert_eq!(v["v"], 2, "落盘格式 = v2");
        assert_eq!(v["code"], "ABCDEFGH");
        assert_eq!(v["deviceHash"].as_str().unwrap().len(), 64);
        assert!(v["token"].as_str().unwrap().starts_with("ablt1."));
        assert_eq!(v["obtainedAt"], 1_700_000_000_000u64);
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
        install_test_key();
        let path = tmp_path("activate");
        let device = DeviceId::hardware("9F3B2C1A-1234-5678-9ABC-DEF012345678");
        let hash = device.hash.clone();
        let post = move |url: &str, body: &Value| {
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
                "token": mint("ABCDEFGH", &hash),
            }))
        };
        let s = activate_with("abcd-efgh", "macos", "0.1.60", &device, &path, post).unwrap();
        assert_eq!(s.code, "ABCDEFGH");
        assert_eq!(s.v, STATE_VERSION);
        assert!(s.token.starts_with("ablt1."));
        assert_eq!(s.obtained_at, 1_800_000_000_000);
        assert_eq!(s.device_hash, device.hash);
        assert!(s.last_verified_at_ms.is_some());
        assert!(active_at(&path), "验得过的令牌 = 已激活");
        assert_eq!(state_at(&path).as_ref(), Some(&s));
    }

    // ── 附加文本（payload）：抽奖号这类「跟着码走」的展示内容 ──

    #[test]
    fn clean_payload_strips_controls_and_caps() {
        assert_eq!(clean_payload("  抽奖码 0001  "), "抽奖码 0001");
        // 换行保留（多行内容会排版），其它控制字符去掉
        assert_eq!(clean_payload("甲\n乙\u{0}丙\u{1b}"), "甲\n乙丙");
        // 上限 200 个字符，多的截断（服务端是拒绝，客户端只能截断）
        assert_eq!(clean_payload(&"字".repeat(300)).chars().count(), PAYLOAD_MAX_CHARS);
    }

    #[test]
    fn activate_stores_payload_from_response() {
        install_test_key();
        let path = tmp_path("activate-payload");
        let device = DeviceId::hardware("uuid-payload");
        let hash = device.hash.clone();
        let post = move |_u: &str, b: &Value| {
            Ok(json!({
                "ok": true,
                "code": "ABCDEFGH",
                "deviceHash": b["deviceHash"].clone(),
                "token": mint("ABCDEFGH", &hash),
                "payload": "  抽奖码 0001\n兑奖截止 12-31  ",
            }))
        };
        let s = activate_with("ABCDEFGH", "macos", "0.1.60", &device, &path, post).unwrap();
        assert_eq!(s.payload, "抽奖码 0001\n兑奖截止 12-31");
        // 落盘后读回来一致（重装/重启要还能看到）
        assert_eq!(state_at(&path).unwrap().payload, s.payload);
    }

    #[test]
    fn activate_without_payload_field_stores_empty() {
        install_test_key();
        let path = tmp_path("activate-nopayload");
        let device = DeviceId::hardware("uuid-nopayload");
        let hash = device.hash.clone();
        let post = move |_u: &str, b: &Value| {
            Ok(json!({
                "ok": true,
                "code": "ABCDEFGH",
                "deviceHash": b["deviceHash"].clone(),
                "token": mint("ABCDEFGH", &hash),
            }))
        };
        let s = activate_with("ABCDEFGH", "macos", "0.1.60", &device, &path, post).unwrap();
        assert_eq!(s.payload, "");
    }

    /// 旧 v2 文件里没有 `payload` 键 → 照样读得出来（`#[serde(default)]`），不能因为升级就变未激活。
    #[test]
    fn old_state_without_payload_key_still_loads() {
        install_test_key();
        let path = tmp_path("state-no-payload");
        let device = DeviceId::hardware("uuid-legacy");
        let token = mint("ABCDEFGH", &device.hash);
        let raw = json!({
            "v": STATE_VERSION,
            "code": "ABCDEFGH",
            "deviceHash": device.hash,
            "token": token,
            "obtainedAt": 1_700_000_000_000u64,
        });
        std::fs::write(&path, raw.to_string()).unwrap();
        let s = state_at(&path).expect("旧文件必须还能读");
        assert_eq!(s.payload, "");
        assert!(active_at(&path));
    }

    #[test]
    fn adopt_token_with_payload_writes_content() {
        install_test_key();
        let path = tmp_path("adopt-payload");
        let device = DeviceId::hardware("uuid-adopt-payload");
        let token = mint("ABCDEFGH", &device.hash);
        let s = adopt_token_with_payload("ABCDEFGH", &token, " 抽奖码 0009 ", &device, &path).unwrap();
        assert_eq!(s.payload, "抽奖码 0009");
    }

    /// 服务端回 `ok:true` 但**没有令牌**（旧服务端 / 被篡改）→ 不能算激活，也不能落盘。
    #[test]
    fn activate_without_token_is_rejected() {
        let path = tmp_path("activate-notoken");
        let device = DeviceId::hardware("uuid");
        let post = |_u: &str, _b: &Value| {
            Ok(json!({
                "ok": true,
                "code": "ABCDEFGH",
                "activatedAt": 1_800_000_000_000u64,
            }))
        };
        let err = activate_with("ABCDEFGH", "macos", "0.1.60", &device, &path, post).unwrap_err();
        assert_eq!(err.code, "LICENSE_BAD_RESPONSE");
        assert!(!active_at(&path), "没令牌不能落盘");
    }

    /// 令牌里的 `deviceHash` 不是本机 → 拒（拄了别人的票据）。
    #[test]
    fn activate_rejects_token_for_another_device() {
        install_test_key();
        let path = tmp_path("activate-wrongdevice");
        let device = DeviceId::hardware("uuid-a");
        let other = DeviceId::hardware("uuid-b");
        let token = mint("ABCDEFGH", &other.hash);
        let post = move |_u: &str, _b: &Value| {
            Ok(json!({
                "ok": true,
                "code": "ABCDEFGH",
                "activatedAt": 1_800_000_000_000u64,
                "token": token,
            }))
        };
        let err = activate_with("ABCDEFGH", "macos", "0.1.60", &device, &path, post).unwrap_err();
        assert_eq!(err.code, "LICENSE_BAD_RESPONSE");
        assert!(!active_at(&path));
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
        install_test_key();
        let path = tmp_path("restore");
        let device = DeviceId::hardware("uuid");
        let token = mint("ABCDEFGH", &device.hash);
        let post = {
            let expected = device.hash.clone();
            move |url: &str, body: &Value| {
                assert_eq!(url, RESTORE_URL);
                assert_eq!(body["deviceHash"], expected);
                Ok(json!({
                    "ok": true,
                    "code": "abcdefgh",
                    "activatedAt": 1_700_000_000_001u64,
                    "token": token,
                }))
            }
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

        // 服务端 ok、给了 code，但没给令牌 → 也不能算激活
        let path3 = tmp_path("restore-notoken");
        let post = |_u: &str, _b: &Value| Ok(json!({ "ok": true, "code": "ABCDEFGH" }));
        let err = restore_with(&device, &path3, post).unwrap_err();
        assert_eq!(err.code, "LICENSE_BAD_RESPONSE");
        assert!(!active_at(&path3));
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
    fn verify_due_only_after_six_hours() {
        assert_eq!(VERIFY_INTERVAL_MS, 6 * 60 * 60 * 1000, "规格 §2：6 小时");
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
            panic!("6 小时内不该联网校验");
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

    /// 滚动续期：服务端回新令牌 → 本地**验签后**换掉（旧令牌到期也不会把人锁在外面）。
    #[test]
    fn verify_ok_rotates_the_token() {
        install_test_key();
        let path = tmp_path("verify-rotate");
        let hash = "a".repeat(64);
        let mut s = sample("ABCDEFGH");
        let now = now_ms();
        s.last_verified_at_ms = Some(now.saturating_sub(VERIFY_INTERVAL_MS));
        save_at(&path, &s).unwrap();
        // 新令牌：晚 60 秒签发（`exp` 也向后滑）
        let iat = now_secs() + 1;
        let fresh = mint_with("ABCDEFGH", &hash, iat, iat + 2_592_000, TOKEN_KID_K1);
        let post = {
            let fresh = fresh.clone();
            move |_u: &str, _b: &Value| Ok(json!({ "ok": true, "status": "active", "token": fresh }))
        };
        let out = verify_with(&s, &path, post, now).unwrap();
        let VerifyOutcome::Ok(next) = out else {
            panic!("必须是 Ok");
        };
        assert_eq!(next.token, fresh, "新令牌要落盘");
        assert!(active_at(&path));
    }

    /// 服务端回了**验不过的**令牌 → 报错且**不**刷新时间戳（下次还会重试）。
    #[test]
    fn verify_rejects_unverifiable_token() {
        install_test_key();
        let path = tmp_path("verify-badtoken");
        let mut s = sample("ABCDEFGH");
        let now = now_ms();
        s.last_verified_at_ms = Some(now.saturating_sub(VERIFY_INTERVAL_MS));
        save_at(&path, &s).unwrap();
        // 令牌是给**另一个设备**签的
        let other = mint("ABCDEFGH", &"b".repeat(64));
        let post = move |_u: &str, _b: &Value| {
            Ok(json!({ "ok": true, "status": "active", "token": other }))
        };
        let err = verify_with(&s, &path, post, now).unwrap_err();
        assert_eq!(err.code, "LICENSE_BAD_RESPONSE");
        assert_eq!(
            state_at(&path).unwrap().last_verified_at_ms,
            s.last_verified_at_ms,
            "验不过就不该刷新时间戳"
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

    // ── 授权令牌（ablt1）：验签、字段、边界 ──

    /// 把令牌拆成三段（测试辅助；生产代码里没有「拆完再拼」的写法）。
    fn split3(token: &str) -> (String, String, String) {
        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 3, "令牌必须是三段：{token}");
        (parts[0].to_string(), parts[1].to_string(), parts[2].to_string())
    }

    #[test]
    fn token_prefix_and_builtin_pubkey_are_stable() {
        assert_eq!(TOKEN_PREFIX, "ablt1");
        assert_eq!(TOKEN_VERSION, 1);
        // 公钥是 b64url 原始 32 字节（不是 PEM、不是 hex）
        let bytes = b64url_decode(TOKEN_PUBKEY_K1.trim()).expect("公钥必须能 b64url 解码");
        assert_eq!(bytes.len(), 32, "公钥必须是 32 字节 Ed25519 原始公钥");
        // `kid → 公钥` 表能扩展：只为 `k1` 兜底
        assert_eq!(TOKEN_KID_K1, "k1");
        assert_eq!(MAX_IAT_SKEW_SECS, 86_400);
        assert_eq!(EXPIRES_SOON_SECS, 5 * 24 * 60 * 60);
    }

    #[test]
    fn verify_token_accepts_a_fresh_token() {
        install_test_key();
        let hash = "a".repeat(64);
        let token = mint("ABCDEFGH", &hash);
        let payload = verify_token(&token, &hash).expect("现签的令牌必须验过");
        assert_eq!(payload.v, 1);
        assert_eq!(payload.kid, TOKEN_KID_K1);
        assert_eq!(payload.code, "ABCDEFGH");
        assert_eq!(payload.device_hash, hash);
        assert!(payload.exp > payload.iat);
        // 带码的完整版同样通过
        verify_token_for_code(&token, &hash, "ABCDEFGH").expect("码一致必须通过");
        // 大小写宽容（服务端归一大写，本地也可能是小写输入）
        verify_token_for_code(&token, &hash, "abcdefgh").expect("码大小写不该影响判定");
    }

    /// 改 payload 一个字节（保持合法 JSON）→ 签名对不上。
    #[test]
    fn verify_token_rejects_tampered_payload() {
        install_test_key();
        let hash = "a".repeat(64);
        let token = mint("ABCDEFGH", &hash);
        let (prefix, payload_b64, sig_b64) = split3(&token);
        let json = String::from_utf8(b64url_decode(&payload_b64).unwrap()).unwrap();
        // 只把码的最后一个字符换掉：JSON 依然合法，但字节变了
        let tampered_json = json.replace("\"code\":\"ABCDEFGH\"", "\"code\":\"ABCDEFGJ\"");
        assert_ne!(tampered_json, json, "改动必须真的落到 payload 上");
        let tampered = format!("{prefix}.{}.{sig_b64}", b64url(tampered_json.as_bytes()));
        assert_eq!(
            verify_token(&tampered, &hash).unwrap_err(),
            TokenError::BadSignature
        );
    }

    /// 改签名一个字符 → 拒绝。
    #[test]
    fn verify_token_rejects_tampered_signature() {
        install_test_key();
        let hash = "a".repeat(64);
        let token = mint("ABCDEFGH", &hash);
        let (prefix, payload_b64, sig_b64) = split3(&token);
        let mut chars: Vec<char> = sig_b64.chars().collect();
        chars[0] = if chars[0] == 'A' { 'B' } else { 'A' };
        let flipped: String = chars.into_iter().collect();
        let tampered = format!("{prefix}.{payload_b64}.{flipped}");
        assert_eq!(
            verify_token(&tampered, &hash).unwrap_err(),
            TokenError::BadSignature
        );
    }

    /// 拷了别人的 `license.json`：`deviceHash` 不匹配 → 拒绝。
    #[test]
    fn verify_token_rejects_another_device() {
        install_test_key();
        let token = mint("ABCDEFGH", &"b".repeat(64));
        assert_eq!(
            verify_token(&token, &"a".repeat(64)).unwrap_err(),
            TokenError::DeviceMismatch
        );
    }

    /// 本地码与令牌里的码不一致（手改了 `license.json` 的 code）→ 拒绝。
    #[test]
    fn verify_token_rejects_code_mismatch() {
        install_test_key();
        let hash = "a".repeat(64);
        let token = mint("ABCDEFGH", &hash);
        assert_eq!(
            verify_token_for_code(&token, &hash, "23456789").unwrap_err(),
            TokenError::CodeMismatch
        );
    }

    /// 过期令牌（离线 30 天）→ 拒绝，且**不 panic**。
    #[test]
    fn verify_token_rejects_expired() {
        install_test_key();
        let hash = "a".repeat(64);
        let now = now_secs();
        let token = mint_with("ABCDEFGH", &hash, now - 100, now - 1, TOKEN_KID_K1);
        assert_eq!(
            verify_token_ex(&token, &hash, Some("ABCDEFGH"), now).unwrap_err(),
            TokenError::Expired
        );
    }

    /// 未来票据（`iat` 超前 1 天以上）→ 拒绝（防「签一张 10 年后的票」）。
    #[test]
    fn verify_token_rejects_future_iat() {
        install_test_key();
        let hash = "a".repeat(64);
        let now = now_secs();
        let token = mint_with(
            "ABCDEFGH",
            &hash,
            now + MAX_IAT_SKEW_SECS + 60,
            now + 2_592_000,
            TOKEN_KID_K1,
        );
        assert_eq!(
            verify_token_ex(&token, &hash, Some("ABCDEFGH"), now).unwrap_err(),
            TokenError::NotYetValid
        );
        // 只超前 1 小时（在允许的时钟偏差内）→ 通过
        let ok = mint_with("ABCDEFGH", &hash, now + 3_600, now + 2_592_000, TOKEN_KID_K1);
        verify_token_ex(&ok, &hash, Some("ABCDEFGH"), now).expect("1 小时偏差必须容忍");
    }

    /// 不认识的 `kid`（未来换了钥）→ 干净拒绝，不是「验签失败」。
    #[test]
    fn verify_token_rejects_unknown_kid() {
        install_test_key();
        let hash = "a".repeat(64);
        let now = now_secs();
        let token = mint_with("ABCDEFGH", &hash, now, now + 2_592_000, "k9");
        assert_eq!(
            verify_token_ex(&token, &hash, Some("ABCDEFGH"), now).unwrap_err(),
            TokenError::UnknownKid
        );
    }

    /// 结构不对（段数、前缀、空段）→ `Malformed`。
    #[test]
    fn verify_token_rejects_bad_structure() {
        install_test_key();
        let hash = "a".repeat(64);
        let token = mint("ABCDEFGH", &hash);
        let (_, payload_b64, sig_b64) = split3(&token);
        for bad in [
            String::new(),
            "ablt1".to_string(),
            format!("ablt1.{payload_b64}"),
            format!("ablt1.{payload_b64}.{sig_b64}.extra"),
            format!("ablt2.{payload_b64}.{sig_b64}"),
            format!("ablt1..{sig_b64}"),
            format!("ablt1.{payload_b64}."),
            "not-a-token".to_string(),
        ] {
            assert_eq!(
                verify_token(&bad, &hash).unwrap_err(),
                TokenError::Malformed,
                "结构非法必须 Malformed：{bad}"
            );
        }
    }

    /// 表外字符 / 长度模 4 余 1 → `Malformed`（不猜、不跳过）。
    #[test]
    fn verify_token_rejects_invalid_b64url() {
        install_test_key();
        let hash = "a".repeat(64);
        let token = mint("ABCDEFGH", &hash);
        let (prefix, payload_b64, sig_b64) = split3(&token);
        for bad in [
            format!("{prefix}.{payload_b64}!.{sig_b64}"),
            format!("{prefix}.{payload_b64}.{sig_b64}+"),
            format!("{prefix}.A.{sig_b64}"),
        ] {
            assert_eq!(
                verify_token(&bad, &hash).unwrap_err(),
                TokenError::Malformed,
                "非法 base64url 必须 Malformed：{bad}"
            );
        }
    }

    /// 尾部 padding（粘贴场景）→ 容忍：签名段不影响被签名字节。
    #[test]
    fn verify_token_tolerates_trailing_padding() {
        install_test_key();
        let hash = "a".repeat(64);
        let token = mint("ABCDEFGH", &hash);
        let (prefix, payload_b64, sig_b64) = split3(&token);
        let padded = format!("{prefix}.{payload_b64}.{sig_b64}==");
        assert!(verify_token(&padded, &hash).is_ok(), "尾部 = 必须能解析");
    }

    #[test]
    fn token_expires_soon_window_is_five_days() {
        let now = 1_800_000_000u64;
        let mut p = TokenPayload {
            v: 1,
            kid: TOKEN_KID_K1.to_string(),
            code: "ABCDEFGH".to_string(),
            device_hash: "a".repeat(64),
            iat: now,
            exp: now + EXPIRES_SOON_SECS,
        };
        assert!(!p.expires_soon(now), "正好 5 天不提示");
        p.exp = now + EXPIRES_SOON_SECS - 1;
        assert!(p.expires_soon(now), "少于 5 天必须提示");
        assert_eq!(p.expires_at_ms(), p.exp * 1000);
    }

    // ── 拿令牌落盘（线上购买完成路径）──

    #[test]
    fn adopt_token_writes_v2_state() {
        install_test_key();
        let path = tmp_path("adopt");
        let device = DeviceId::hardware("uuid-adopt");
        let token = mint("ABCDEFGH", &device.hash);
        let s = adopt_token_with("abcdefgh", &token, &device, &path).unwrap();
        assert_eq!(s.v, STATE_VERSION);
        assert_eq!(s.code, "ABCDEFGH");
        assert_eq!(s.token, token);
        assert_eq!(s.device_hash, device.hash);
        assert!(s.obtained_at > 0);
        assert!(active_at(&path), "验得过的令牌 = 已激活");

        // 令牌与码不符（把别人的码填进来）→ 不落盘
        let path2 = tmp_path("adopt-badcode");
        let err = adopt_token_with("23456789", &token, &device, &path2).unwrap_err();
        assert_eq!(err.code, "LICENSE_BAD_TOKEN");
        assert!(!active_at(&path2), "验不过绝不能落盘");
    }

    // ── v1 → v2 静默迁移 ──

    #[test]
    fn migrate_v1_rewrites_legacy_file() {
        install_test_key();
        let path = tmp_path("migrate");
        let hash = "a".repeat(64);
        // v1 形状：有码、有指纹、没有令牌
        std::fs::write(
            &path,
            format!(
                r#"{{"code":"ABCDEFGH","deviceHash":"{hash}","activatedAt":1700000000000}}"#
            ),
        )
        .unwrap();
        assert!(!active_at(&path), "v1 一律视为未激活");
        let token = mint("ABCDEFGH", &hash);
        let post = move |url: &str, body: &Value| {
            assert_eq!(url, RESTORE_URL);
            assert_eq!(body["deviceHash"], hash);
            Ok(json!({ "ok": true, "code": "ABCDEFGH", "activatedAt": 1_700_000_000_002u64, "token": token }))
        };
        let migrated = migrate_v1_at(&path, post).unwrap().expect("必须迁移成功");
        assert_eq!(migrated.v, STATE_VERSION);
        assert!(migrated.token.starts_with("ablt1."));
        assert!(active_at(&path), "迁移后 = 已激活");
        // 再跑一次：已经是 v2，不再动
        assert!(migrate_v1_at(&path, |_u, _b| {
            panic!("v2 文件不该再迁移")
        })
        .unwrap()
        .is_none());
    }

    #[test]
    fn migrate_v1_is_silent_when_server_says_no() {
        let path = tmp_path("migrate-fail");
        let hash = "a".repeat(64);
        std::fs::write(
            &path,
            format!(r#"{{"code":"ABCDEFGH","deviceHash":"{hash}","activatedAt":1}}"#),
        )
        .unwrap();
        let post = |_u: &str, _b: &Value| Ok(json!({ "ok": false, "reason": "not-bound" }));
        assert!(migrate_v1_at(&path, post).unwrap().is_none());
        // 文件不动（不偷偷删用户的记录），但仍然未激活
        assert!(!active_at(&path));
        assert!(std::fs::read_to_string(&path).unwrap().contains("ABCDEFGH"));
        // 不是 v1 形状 → 什么都不做
        let path2 = tmp_path("migrate-broken");
        std::fs::write(&path2, "{").unwrap();
        assert!(migrate_v1_at(&path2, |_u, _b| Ok(json!({ "ok": true })))
            .unwrap()
            .is_none());
    }

    // ── 线上购买（aipay.im；注入假 HTTP）──

    #[test]
    fn purchase_config_reads_public_status() {
        let cfg = purchase_config_with(|url: &str| {
            assert_eq!(url, CONFIG_STATUS_URL);
            Ok(json!({ "ok": true, "enabled": true, "amount": "12.50", "asset": "USDT", "chainKey": "bsc" }))
        })
        .unwrap();
        assert!(cfg.enabled);
        assert_eq!(cfg.amount, "12.50");
        assert_eq!(cfg.asset, "USDT");
        assert_eq!(cfg.chain_key, "bsc");

        // 未开放：ok:true + enabled:false —— 这不是错误，界面据此禁用按钮
        let off = purchase_config_with(|_u: &str| Ok(json!({ "ok": true, "enabled": false }))).unwrap();
        assert!(!off.enabled);
        assert_eq!(off.amount, "");

        // 服务端不 ok → 机器码
        let err = purchase_config_with(|_u: &str| Ok(json!({ "ok": false, "reason": "unavailable" })))
            .unwrap_err();
        assert_eq!(err.code, "LICENSE_UNAVAILABLE");
    }

    #[test]
    fn purchase_start_sends_device_and_requires_checkout_url() {
        let device = DeviceId::hardware("uuid-buy");
        let hash = device.hash.clone();
        let order = purchase_start_with("macos", "0.1.60", &device, |url: &str, body: &Value| {
            assert_eq!(url, PURCHASE_URL);
            assert_eq!(body["deviceHash"], hash);
            assert_eq!(body["os"], "macos");
            assert_eq!(body["appVersion"], "0.1.60");
            Ok(json!({
                "ok": true,
                "reference": "ord_123abc",
                "checkoutUrl": "https://pay.aipay.im/c/abc",
                "amount": "12.50",
                "asset": "USDT",
                "chainKey": "bsc",
                "expiresAt": 1_800_000_000_000u64,
            }))
        })
        .unwrap();
        assert_eq!(order.reference, "ord_123abc");
        assert_eq!(order.checkout_url, "https://pay.aipay.im/c/abc");
        assert_eq!(order.expires_at, Some(1_800_000_000_000));

        // 没 checkoutUrl / 不是 https → 契约破了，明确报错
        for broken in [
            json!({ "ok": true, "reference": "ord_1" }),
            json!({ "ok": true, "reference": "ord_1", "checkoutUrl": "http://insecure.example/x" }),
            json!({ "ok": true, "reference": "has space", "checkoutUrl": "https://pay.example/x" }),
        ] {
            let device2 = DeviceId::hardware("uuid-buy");
            let shown = broken.to_string();
            let err = purchase_start_with("macos", "0.1.60", &device2, move |_u, _b| {
                Ok(broken.clone())
            })
            .unwrap_err();
            assert_eq!(err.code, "LICENSE_BAD_RESPONSE", "{shown} 必须被拒");
        }
    }

    #[test]
    fn purchase_start_maps_reasons_to_machine_codes() {
        let device = DeviceId::hardware("uuid-buy2");
        for (reason, code) in [
            ("already-active", "LICENSE_DEVICE_ALREADY_ACTIVE"),
            ("rate-limited", "LICENSE_RATE_LIMITED"),
            ("unavailable", "LICENSE_UNAVAILABLE"),
        ] {
            let r = reason.to_string();
            let err = purchase_start_with("macos", "0.1.60", &device, move |_u, _b| {
                Ok(json!({ "ok": false, "reason": r }))
            })
            .unwrap_err();
            assert_eq!(err.code, code, "{reason} 必须映射成 {code}");
        }
    }

    #[test]
    fn order_status_polls_by_reference_and_device() {
        let device = DeviceId::hardware("uuid-order");
        let hash = device.hash.clone();
        let pending = order_status_with("ord_123abc", &device, |url: &str| {
            assert!(url.starts_with(ORDER_URL), "必须打查单接口：{url}");
            assert!(url.contains("reference=ord_123abc"), "带上单号：{url}");
            assert!(url.contains(&format!("deviceHash={hash}")), "带上设备指纹：{url}");
            Ok(json!({ "ok": true, "status": "pending" }))
        })
        .unwrap();
        assert_eq!(pending.status, "pending");
        assert!(!pending.is_paid());
        assert!(!pending.is_terminal());

        let paid = order_status_with("ord_123abc", &device, |_u: &str| {
            Ok(json!({ "ok": true, "status": "paid", "code": "abcdefgh" }))
        })
        .unwrap();
        assert!(paid.is_paid());
        assert!(paid.is_terminal());
        assert_eq!(paid.code.as_deref(), Some("ABCDEFGH"), "码要归一大写");
        assert!(paid.token.is_none());

        // 认不得的状态 = 契约变了：报错，不猜「付了」也不猜「过期了」
        let err = order_status_with("ord_123abc", &device, |_u: &str| {
            Ok(json!({ "ok": true, "status": "refunded" }))
        })
        .unwrap_err();
        assert_eq!(err.code, "LICENSE_BAD_RESPONSE");

        // 单号非法（注入）→ 本地就先拒，不发请求
        let err = order_status_with("../../etc/passwd", &device, |_u: &str| {
            panic!("非法单号不该发请求")
        })
        .unwrap_err();
        assert_eq!(err.code, "LICENSE_BAD_REQUEST");
        let err = order_status_with("", &device, |_u: &str| {
            panic!("空单号不该发请求")
        })
        .unwrap_err();
        assert_eq!(err.code, "LICENSE_BAD_REQUEST");
    }
}
