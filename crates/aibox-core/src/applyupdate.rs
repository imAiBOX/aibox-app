//! 本体自动更新 **阶段 2**：自我替换 + 启动校验 + 自动回滚。
//!
//! 阶段 1（[`crate::selfupdate`]）只做「下载 + 校验 + 暂存」，完全不动当前安装。
//! 本模块接管最后一步：把暂存产物换成正在运行的程序，并在新版本启动失败时**自动换回旧版本**。
//!
//! ## 为什么要独立帮助进程
//!
//! 运行中的可执行文件不能被覆盖（Windows 上立刻失败；macOS 上同理但表现更隐蔽）。
//! 所以由 App 先写下 `apply.json`，拉起一个**帮助进程**（同一个二进制 + `--apply-update`），
//! 自己退出；帮助进程等父进程退干净后再做替换、重启、校验。
//!
//! - Windows：帮助进程是**当前 exe 的副本**（`updates/helper/AiBOX-helper.exe`），
//!   这样目标文件不在运行中，`rename` / `copy` 都不受占用影响（不依赖「运行中改名」这类玄学）。
//! - macOS：帮助进程就是当前 bundle 里的二进制。POSIX 下可以重命名正在运行的 bundle，
//!   进程按 inode 继续跑，替换完由帮助进程 `open` 新 bundle。
//!
//! ## 状态机（全部落在 `~/.aibox/updates/`，与安装目录隔离）
//!
//! | 文件 | 写入者 | 含义 |
//! |---|---|---|
//! | `apply.json` | App | 本次替换的**完整计划**（目标、暂存产物、摘要、父进程 pid、换完是否重启） |
//! | `pending.json` | 帮助进程 | 已替换、等待新版本「启动成功」证据 |
//! | `boot-ok.json` | 新版本 App | 启动约 8s 后写：`{version, atMs, pid}` —— 唯一的启动成功证据 |
//! | `boot-attempts.json` | App | 同一版本的连续启动次数（崩溃环路自愈用） |
//! | `rollback.json` → `notice.json` | 帮助进程 | 回滚发生（给用户看的一句话） |
//! | `blocked.json` | 帮助进程 | 该版本替换/启动失败过 → 不再自动重试（手动可重试） |
//!
//! ## 回滚判据（不依赖「坏版本自己报告失败」）
//!
//! 坏版本可能**根本起不来**，因此判据由**帮助进程**掌握：
//! 替换并启动新版本后，在 [`BOOT_OK_TIMEOUT_MS`] 内必须看到 `boot-ok.json`（版本匹配 + 时间戳晚于本次启动）。
//! 看不到 → 杀掉刚起的进程 → 用 `<target>.old` 换回 → 重启旧版本 → 标记该版本 blocked。
//!
//! ## 两种交接时机（同一套帮助进程，差别只在「换完要不要重启」）
//!
//! - **退出时**（`update.auto=install` 的常规路径）：用户关窗口 / 托盘退出 → 写计划、
//!   拉起帮助进程 → App 立刻退出；帮助进程换完文件**安静退场**，用户下次打开就是新版，
//!   全程无提示、无操作。启动证据由新版本下次启动补写（`confirm_boot_at` 收尾）。
//! - **启动最开头**（兜底）：上次退出没走完（强杀 / 断电 / 关闭时还在装应用）→ 先换再进。
//!   这条路径仍带完整的「等 boot-ok + 失败回滚」保护。
//!
//! 退出式交接拿不到「新版本能不能起来」的证据，所以另配一张安全网：`boot-attempts.json`
//! 记同一版本的连续启动次数，若连续两次「短命启动」还没写出启动证据（`guard_start_at`），
//! 就把 `.old`（上一版）换回去并重启，同时封禁坏版本（`handoff_restore_at`）。
//!
//! ## 不做的（本阶段明确边界）
//!
//! - 退出式交接**不重启 App**：用户主动关掉的东西不能自己又冒出来。
//! - 不做多实例互斥（现有产品没有单实例锁）；替换期间若有别的实例在跑旧版，备份清理是 best-effort。
//! - 不做签名校验之外的任何信任提升：只接受阶段 1 已按 digest 校验过、且**本次再校验一遍**的暂存文件。
use crate::fsops;
use crate::selfupdate::{self, StagedRelease};
use crate::{CoreError, CoreResult};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// 帮助进程入口参数（`main` 里**最先**判断，命中则不进 Tauri）。
pub const HELPER_FLAG: &str = "--apply-update";
/// 帮助进程「装完重开」参数（当前总是带；保留位便于日后加「不重开」模式）。
pub const HELPER_RELAUNCH: &str = "--relaunch";
/// 静默重启标记：新进程启动时不弹主窗口（空闲静默升级用，见 `try_idle_apply_at`）。
pub const SILENT_FLAG: &str = "--aibox-silent";

pub const APPLY_FILE: &str = "apply.json";
pub const PENDING_FILE: &str = "pending.json";
pub const BOOT_OK_FILE: &str = "boot-ok.json";
pub const ROLLBACK_FILE: &str = "rollback.json";
pub const NOTICE_FILE: &str = "notice.json";
pub const BLOCKED_FILE: &str = "blocked.json";
pub const HELPER_DIR: &str = "helper";
/// 启动尝试计数（崩溃环路自愈用）：`{version, count, firstStartMs, lastStartMs}`。
pub const BOOT_ATTEMPTS_FILE: &str = "boot-attempts.json";
/// 上一版快照根（**回退到上一版**的数据来源；只在升级成功那一刻写入）。
pub const VERSIONS_DIR: &str = "versions";
/// 快照元数据文件名（`versions/<version>/entry.json`）。
pub const SNAPSHOT_FILE: &str = "entry.json";
/// 「刚被用户退掉的那一版」（`rollback-pin.json`）：只挡**自动**安装，手动重试照旧。
pub const PIN_FILE: &str = "rollback-pin.json";
/// 引入 `downgraded` 提示的版本：退回到比它更老的版本时**不写**这条提示。
///
/// 老版本的 `noticeTextKey` 没有这个分支，未知 kind 会落到默认的「安装失败」→ 假报。
pub const DOWNGRADE_NOTICE_SINCE: &str = "0.1.59";
/// 上一次启动距今超过这么久，就不算「崩溃环路」（用户是正常用完后才重开的）。
pub const CRASH_LOOP_WINDOW_MS: u64 = 120_000;

/// 新版本必须在这么多毫秒内给出 `boot-ok.json`，否则视为启动失败。
pub const BOOT_OK_TIMEOUT_MS: u64 = 45_000;
/// 新版本写 `boot-ok` 的延迟（`main` 里起线程睡这么久再写）。
pub const BOOT_OK_DELAY_MS: u64 = 8_000;
/// 帮助进程等父进程退出的上限。
pub const WAIT_PARENT_MS: u64 = 90_000;
/// 启动证据轮询间隔。
pub const POLL_MS: u64 = 1_000;
/// 替换前的额外余量（除暂存产物外还要留这么多，防写半截把盘写满）。
pub const FREE_SPACE_SLACK: u64 = 64 * 1024 * 1024;
/// `apply.json` 被视为「过期垃圾」的时限（帮助进程没起来时 App 自行清掉）。
pub const STALE_APPLY_MS: u64 = 10 * 60 * 1000;

/// 替换形态：便携 exe 文件，还是 macOS `.app` 目录。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Adapter {
    Exe,
    AppBundle,
}

/// `apply.json`：一次替换的完整计划（App 写，帮助进程读）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyPlan {
    /// 新版本号（已去 `v` 前缀）
    pub version: String,
    /// 暂存产物绝对路径（exe / dmg）
    pub staged: String,
    /// 暂存产物的 sha256（帮助进程**替换前再校验一遍**）
    pub staged_sha256: String,
    /// 暂存产物字节数（替换后核对）
    pub staged_size: u64,
    /// 被替换的目标：exe 文件 或 `.app` 目录
    pub target: String,
    pub adapter: Adapter,
    /// 旧版本备份路径（`<target>.old`）
    pub old: String,
    /// 拉起帮助进程的 App 进程 pid（帮助进程等它退出）
    pub parent_pid: u32,
    pub created_at_ms: u64,
    /// 替换前正在跑的那个版本（退出时静默更新要记下来：崩溃环路自愈时换回它）。
    #[serde(default)]
    pub previous_version: String,
    /// 换完是否重新拉起 App。
    ///
    /// - `true`（默认，旧行为）：启动交接 / 用户点「重启并更新」/ 崩溃自愈换回旧版。
    /// - `false`：**退出时静默更新**——用户是主动关掉 AiBOX 的，帮助进程换完文件必须安静退场，
    ///   绝不能自己把窗口又拉起来（那等于「关不掉」）。启动证据由下次启动补写。
    #[serde(default = "default_restart")]
    pub restart: bool,
    /// 重启时带 `--aibox-silent`：新进程**不弹主窗口**，只在托盘常驻。
    ///
    /// 只给「空闲静默升级」用：用户没关 App，是我们趁他不用的时候换成新版并重启，
    /// 此时把窗口推到他脸上就是打扰。手动「重启并更新」和启动交接都保持 `false`。
    #[serde(default)]
    pub silent: bool,
    /// 退版计划专用：settings.json 的绝对路径（空 = 普通升级，不碰用户设置）。
    ///
    /// 只有 `try_downgrade_at` 会填它：退版成功后要把 `update.auto` 从 `install` 降为
    /// `download`，否则**退回去的旧版不认 pin**，下次退出又会自己装回来。
    /// 留空是为了单测不碰真实设置文件。
    #[serde(default)]
    pub settings_path: String,
    /// 这次替换是**用户主动退回旧版**（D1 版本回退）。
    ///
    /// 只影响两句话：验证失败时写 `downgrade-failed` 而不是 `rollback`（否则会说成
    /// 「新版本没起来，已用到上一版」，而用户点的本来就是「回上一版」），成功后写
    /// `downgraded` 并**删掉已消耗的快照**（当前就是旧版，快照不该再留一份）。
    #[serde(default)]
    pub downgrade: bool,
}

fn default_restart() -> bool {
    true
}

/// 「静默重启」是否真的生效：只有**会重启**的交接才允许静默（不重启就没人需要隐藏窗口）。
pub fn silent_effective(restart: bool, silent: bool) -> bool {
    silent && restart
}

/// `boot-ok.json`：新版本「起来了」的唯一证据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootOk {
    pub version: String,
    pub at_ms: u64,
    pub pid: u32,
}

/// 给用户看的一句话（回滚 / 替换失败）；App 启动时取走并提示，随后删除。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    /// `rollback` | `apply-failed`
    pub kind: String,
    pub version: String,
    /// 人话原因（写日志/通知用，不含路径以外的隐私）
    pub reason: String,
    pub at_ms: u64,
}

/// 被禁止自动重试的版本记录。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Blocked {
    /// `{version, reason, atMs}`；最多保留 [`MAX_BLOCKED`] 条
    #[serde(default)]
    pub versions: Vec<BlockedEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockedEntry {
    pub version: String,
    pub reason: String,
    pub at_ms: u64,
}

const MAX_BLOCKED: usize = 8;

/// 上一版快照（`versions/<version>/entry.json`）：**回退到上一版**的唯一数据来源。
///
/// 为什么需要它：升级会把 `.old`（上一版）在「新版本启动成功」后删掉——那一刻旧版确实
/// 没用了，但用户第二天发现新版不能用时，就再也没有可退回去的东西了。所以升级成功时
/// 把本该删掉的 `.old` 搬进这里存一份（只留 1 份，下次升级覆盖）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    /// 可回退到的版本（已去 `v` 前缀）
    pub version: String,
    /// 快照本体绝对路径（`.app` 目录 / `.exe` 文件）
    pub path: String,
    pub adapter: Adapter,
    /// 字节数（目录 = 递归总和；帮助进程拿它算磁盘余量）
    pub size: u64,
    /// 从哪个版本退下来的（= 快照创建时刚装上的新版本）
    pub from_version: String,
    pub created_at_ms: u64,
}

impl Snapshot {
    /// 快照还在不在（路径被用户删了 → 不能拿它回退）。
    pub fn exists(&self) -> bool {
        Path::new(&self.path).exists()
    }
}

/// 用户刚退掉的那一版（`rollback-pin.json`）。
///
/// 为什么需要它：用户退版通常是因为「新版在我这儿不能用」。如果自动更新接着又把同一版
/// 装回来，这次回退就等于白点。所以退版成功后**只挡自动路径**（启动交接 / 空闲静默 /
/// 退出式静默），手动「重启并更新」不受影响（那条路本来就会先清封禁再装）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pin {
    /// 被退掉的版本（已去 `v` 前缀）
    pub version: String,
    pub at_ms: u64,
}

pub fn read_pin_at(root: &Path) -> Option<Pin> {
    read_json(&pin_path(root))
}

pub fn write_pin_at(root: &Path, version: &str) -> CoreResult<()> {
    write_json(
        &pin_path(root),
        &Pin {
            version: version.trim_start_matches('v').to_string(),
            at_ms: now_ms(),
        },
    )
}

pub fn clear_pin_at(root: &Path) {
    let _ = std::fs::remove_file(pin_path(root));
}

/// 退版成功后的两道「别自己装回来」的锁（路径可注入，单测不碰真实设置）。
///
/// ① `rollback-pin.json` —— 本版及以后的代码在自动路径上会跳过这一版；
/// ② 把 `update.auto` 从 `install` 降为 `download` —— **旧版不认 pin**（它比这个功能还老），
///    但它认 settings.json，所以退回去的旧版也不会自己静默装回来。
///
/// 只降 `install → download`；`off` / `download` 原样保留。用户随时可在设置里改回去。
/// 返回是否顺手降了档位（调用方写日志用）。
pub fn pin_and_quiet_auto_at(root: &Path, settings_path: &Path, version: &str) -> bool {
    let _ = write_pin_at(root, version);
    let text = std::fs::read_to_string(settings_path).unwrap_or_default();
    let settings: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if selfupdate::auto_from(&settings) != selfupdate::AutoMode::Install {
        return false;
    }
    selfupdate::set_auto_at(settings_path, selfupdate::AutoMode::Download).is_ok()
}

/// 这个暂存版本是不是「用户刚退掉的那一版」（是 → 自动路径一律不动它）。
pub fn pinned_at(root: &Path, version: &str) -> bool {
    match read_pin_at(root) {
        Some(pin) => pin.version.trim_start_matches('v') == version.trim_start_matches('v'),
        None => false,
    }
}

/// 帮助进程的最终结果（写日志 + 单测断言用）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HelperOutcome {
    /// 是否真的把文件换掉了
    pub applied: bool,
    /// 新版本是否给出了启动证据
    pub verified: bool,
    /// 是否发生了回滚
    pub rolled_back: bool,
    /// 一句话说明（日志）
    pub detail: String,
}

// ── 路径 ─────────────────────────────────────────────────────────────

/// 状态根目录（与阶段 1 暂存共用 `~/.aibox/updates/`）。
pub fn root_dir() -> PathBuf {
    selfupdate::staging_root()
}

fn state(root: &Path, name: &str) -> PathBuf {
    root.join(name)
}

pub fn apply_path(root: &Path) -> PathBuf {
    state(root, APPLY_FILE)
}
pub fn pending_path(root: &Path) -> PathBuf {
    state(root, PENDING_FILE)
}
pub fn boot_ok_path(root: &Path) -> PathBuf {
    state(root, BOOT_OK_FILE)
}
pub fn rollback_path(root: &Path) -> PathBuf {
    state(root, ROLLBACK_FILE)
}
pub fn notice_path(root: &Path) -> PathBuf {
    state(root, NOTICE_FILE)
}
pub fn blocked_path(root: &Path) -> PathBuf {
    state(root, BLOCKED_FILE)
}
pub fn helper_dir(root: &Path) -> PathBuf {
    root.join(HELPER_DIR)
}
/// `~/.aibox/updates/versions/`（上一版快照根；`prune_old_staging_at` 不碰它，名字不以数字开头）。
pub fn versions_root_at(root: &Path) -> PathBuf {
    state(root, VERSIONS_DIR)
}
pub fn pin_path(root: &Path) -> PathBuf {
    state(root, PIN_FILE)
}

/// 当前时间（epoch ms；复用 registry 的时钟，行为一致）。
fn now_ms() -> u64 {
    crate::registry::now_ms() as u64
}

// ── 上一版快照（D1 版本回退的数据来源）──────────────────────────────

/// 递归字节数（目录；符号链接不跟随；取不到的长度算 0）。
fn dir_size_bytes(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    let mut total = 0u64;
    if let Ok(entries) = std::fs::read_dir(path) {
        for e in entries.flatten() {
            total = total.saturating_add(dir_size_bytes(&e.path()));
        }
    }
    total
}

/// 拷贝一棵树/一个文件。macOS 上目录优先用 `ditto`（保留扩展属性与代码签名，`.app` 拷完还能跑）；
/// 其它平台（以及 ditto 失败时）逐层递归拷贝。
fn copy_tree(src: &Path, dst: &Path) -> CoreResult<()> {
    let meta = std::fs::symlink_metadata(src)
        .map_err(|e| CoreError::new("SELFUPDATE_IO", format!("stat {}: {e}", src.display())))?;
    if meta.is_dir() {
        #[cfg(target_os = "macos")]
        {
            if let Ok(out) = std::process::Command::new("ditto")
                .arg(src)
                .arg(dst)
                .output()
            {
                if out.status.success() {
                    return Ok(());
                }
            }
            let _ = remove_any(dst);
        }
        std::fs::create_dir_all(dst).map_err(|e| {
            CoreError::new("SELFUPDATE_IO", format!("mkdir {}: {e}", dst.display()))
        })?;
        let entries = std::fs::read_dir(src)
            .map_err(|e| CoreError::new("SELFUPDATE_IO", format!("read {}: {e}", src.display())))?;
        for entry in entries.flatten() {
            copy_tree(&entry.path(), &dst.join(entry.file_name()))?;
        }
        return Ok(());
    }
    std::fs::copy(src, dst)
        .map(|_| ())
        .map_err(|e| {
            CoreError::new(
                "SELFUPDATE_IO",
                format!("copy {} -> {}: {e}", src.display(), dst.display()),
            )
        })
}

/// 读一个快照目录的 `entry.json`。
pub fn read_snapshot_at(dir: &Path) -> Option<Snapshot> {
    read_json::<Snapshot>(&dir.join(SNAPSHOT_FILE))
}

/// 本机所有保留的快照（按创建时间从新到旧）。
pub fn list_snapshots_at(root: &Path) -> Vec<Snapshot> {
    let mut out: Vec<Snapshot> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(versions_root_at(root)) {
        for e in entries.flatten() {
            if !e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            if let Some(snap) = read_snapshot_at(&e.path()) {
                out.push(snap);
            }
        }
    }
    out.sort_by(|a, b| b.created_at_ms.cmp(&a.created_at_ms));
    out
}

/// 最近一份快照（= 一键回退的默认目标）。
pub fn latest_snapshot_at(root: &Path) -> Option<Snapshot> {
    list_snapshots_at(root).into_iter().next()
}

/// 只保留 `keep` 这一份（其余 best-effort 删除；keep = None → 全清）。
pub fn prune_snapshots_at(root: &Path, keep: Option<&str>) {
    let Ok(entries) = std::fs::read_dir(versions_root_at(root)) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if keep == Some(name.as_str()) {
            continue;
        }
        let _ = remove_any(&e.path());
    }
}

/// **留住上一版**：把本该删掉的 `.old` 搬进 `versions/<version>/` 并写 `entry.json`。
///
/// 失败一律返回 `None`（回退能力是「额外的好处」，绝不能因为它影响升级本身）；
/// 成功后**只保留这一份**快照（磁盘可控，语义也只有「上一版」一个）。
pub fn snapshot_previous_at(
    root: &Path,
    previous_version: &str,
    old: &Path,
    current_version: &str,
) -> Option<Snapshot> {
    let version = selfupdate::staging_dir_name(previous_version).ok()?;
    let meta = std::fs::symlink_metadata(old).ok()?;
    let name = old.file_name()?.to_str()?.to_string();
    let versions = versions_root_at(root);
    if std::fs::create_dir_all(&versions).is_err() {
        return None;
    }
    let dir = versions.join(&version);
    // 同名旧快照（上次也停在这个版本）先清，避免目录叠着目录
    let _ = remove_any(&dir);
    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }
    let dst = dir.join(&name);
    if let Err(e) = copy_tree(old, &dst) {
        let _ = remove_any(&dir);
        let _ = crate::tasklog::append(
            "aibox",
            "selfupdate",
            &format!("snapshot previous failed [{}]: {}", e.code, e.human),
        );
        return None;
    }
    let size = dir_size_bytes(&dst);
    if size == 0 {
        let _ = remove_any(&dir);
        return None;
    }
    let snapshot = Snapshot {
        version: version.clone(),
        path: dst.to_string_lossy().into_owned(),
        adapter: if meta.is_dir() {
            Adapter::AppBundle
        } else {
            Adapter::Exe
        },
        size,
        from_version: current_version.trim_start_matches('v').to_string(),
        created_at_ms: now_ms(),
    };
    if write_json(&dir.join(SNAPSHOT_FILE), &snapshot).is_err() {
        let _ = remove_any(&dir);
        return None;
    }
    prune_snapshots_at(root, Some(&version));
    Some(snapshot)
}

/// 这个快照现在能不能用来回退？`None` = 可以；`Some(reason)` = 不能（reason 进日志/命令行错误码）。
pub fn downgrade_block(snapshot: &Snapshot, current_version: &str) -> Option<&'static str> {
    if !snapshot.exists() {
        return Some("snapshot-missing");
    }
    match selfupdate::version_cmp(&snapshot.version, current_version) {
        std::cmp::Ordering::Less => None,
        std::cmp::Ordering::Equal => Some("same-version"),
        std::cmp::Ordering::Greater => Some("newer-than-current"),
    }
}

/// 组装「退回上一版」的计划（纯逻辑，可单测）。
///
/// `staged_sha256` 留空 = 没有发布摘要可比（与崩溃自愈换回 `.old` 同一条路径，
/// 帮助进程会跳过摘要校验，但仍会检查目标可写与磁盘余量）。
pub fn downgrade_plan_for(
    snapshot: &Snapshot,
    exe: &Path,
    current_version: &str,
    now: u64,
) -> CoreResult<ApplyPlan> {
    let version = selfupdate::staging_dir_name(&snapshot.version)?;
    let (target, adapter) = target_for(exe);
    let old = old_path_for(&target)?;
    Ok(ApplyPlan {
        version,
        staged: snapshot.path.clone(),
        staged_sha256: String::new(),
        staged_size: snapshot.size,
        target: target.to_string_lossy().into_owned(),
        adapter,
        old: old.to_string_lossy().into_owned(),
        parent_pid: std::process::id(),
        created_at_ms: now,
        previous_version: current_version.trim_start_matches('v').to_string(),
        restart: true,
        silent: false,
        // 默认空：只有 `try_downgrade_at`（真实入口）才填真实 settings 路径
        settings_path: String::new(),
        downgrade: true,
    })
}

// ── 目标判定 ─────────────────────────────────────────────────────────

/// macOS：从可执行文件向上找以 `.app` 结尾的祖先（即 bundle 根）。
pub fn find_app_bundle(exe: &Path) -> Option<PathBuf> {
    let mut cur: Option<&Path> = Some(exe);
    while let Some(p) = cur {
        if p.extension().and_then(|e| e.to_str()) == Some("app") {
            return Some(p.to_path_buf());
        }
        cur = p.parent();
    }
    None
}

/// 「被替换的目标」= `.app` 目录（能识别 bundle 时）否则 exe 文件自身。
pub fn target_for(exe: &Path) -> (PathBuf, Adapter) {
    match find_app_bundle(exe) {
        Some(bundle) => (bundle, Adapter::AppBundle),
        None => (exe.to_path_buf(), Adapter::Exe),
    }
}

/// 备份路径：同目录、同名字 + `.old` 后缀（**必须在同一卷**，rename 才原子）。
pub fn old_path_for(target: &Path) -> CoreResult<PathBuf> {
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| CoreError::new("SELFUPDATE_BAD_TARGET", "target has no file name"))?;
    let parent = target
        .parent()
        .ok_or_else(|| CoreError::new("SELFUPDATE_BAD_TARGET", "target has no parent dir"))?;
    Ok(parent.join(format!("{name}.old")))
}

/// 组装计划（版本字符集与暂存目录同规则，防路径穿越）。
pub fn plan_for(root: &Path, staged: &StagedRelease, exe: &Path) -> CoreResult<ApplyPlan> {
    let _ = root;
    let version = selfupdate::staging_dir_name(&staged.version)?;
    let (target, adapter) = target_for(exe);
    let old = old_path_for(&target)?;
    Ok(ApplyPlan {
        version,
        staged: staged.path.clone(),
        staged_sha256: staged.sha256.clone(),
        staged_size: staged.size,
        target: target.to_string_lossy().into_owned(),
        adapter,
        old: old.to_string_lossy().into_owned(),
        parent_pid: std::process::id(),
        created_at_ms: now_ms(),
        previous_version: String::new(),
        restart: true,
        silent: false,
        settings_path: String::new(),
        downgrade: false,
    })
}

// ── JSON 读写（损坏一律当没有）────────────────────────────────────────

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<T>(&text).ok()
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> CoreResult<()> {
    let v = serde_json::to_value(value)
        .map_err(|e| CoreError::new("SELFUPDATE_SERIALIZE", e.to_string()))?;
    fsops::write_json_atomic(path, &v)
}

pub fn read_plan_at(root: &Path) -> Option<ApplyPlan> {
    read_json(&apply_path(root))
}

pub fn write_plan_at(root: &Path, plan: &ApplyPlan) -> CoreResult<()> {
    write_json(&apply_path(root), plan)
}

pub fn read_boot_ok_at(root: &Path) -> Option<BootOk> {
    read_json(&boot_ok_path(root))
}

pub fn write_boot_ok_at(root: &Path, version: &str, pid: u32) -> CoreResult<()> {
    write_json(
        &boot_ok_path(root),
        &BootOk {
            version: version.trim_start_matches('v').to_string(),
            at_ms: now_ms(),
            pid,
        },
    )
}

pub fn read_pending_at(root: &Path) -> Option<Value> {
    read_json(&pending_path(root))
}

pub fn is_blocked(blocked: &Blocked, version: &str) -> bool {
    let v = version.trim_start_matches('v');
    blocked.versions.iter().any(|e| e.version == v)
}

pub fn read_blocked_at(root: &Path) -> Blocked {
    read_json(&blocked_path(root)).unwrap_or_default()
}

/// 记一个「这版别再自动试」的版本（同版本覆盖旧原因，只留最近 [`MAX_BLOCKED`] 条）。
pub fn mark_blocked_at(root: &Path, version: &str, reason: &str) -> CoreResult<()> {
    let v = version.trim_start_matches('v').to_string();
    let mut blocked = read_blocked_at(root);
    blocked.versions.retain(|e| e.version != v);
    blocked.versions.push(BlockedEntry {
        version: v,
        reason: reason.to_string(),
        at_ms: now_ms(),
    });
    let extra = blocked.versions.len().saturating_sub(MAX_BLOCKED);
    if extra > 0 {
        blocked.versions.drain(0..extra);
    }
    write_json(&blocked_path(root), &blocked)
}

/// 清掉某版本的 blocked 记录（用户主动重试 / 出现更新版本时）。
pub fn clear_blocked_at(root: &Path, version: &str) -> CoreResult<()> {
    let v = version.trim_start_matches('v');
    let mut blocked = read_blocked_at(root);
    let before = blocked.versions.len();
    blocked.versions.retain(|e| e.version != v);
    if blocked.versions.len() != before {
        write_json(&blocked_path(root), &blocked)?;
    }
    Ok(())
}

/// 取走给用户看的通知（读完即删；无 → None）。
pub fn take_notice_at(root: &Path) -> Option<Notice> {
    let p = notice_path(root);
    let notice = read_json::<Notice>(&p)?;
    let _ = std::fs::remove_file(&p);
    Some(notice)
}

fn write_notice_at(root: &Path, notice: &Notice) {
    let _ = write_json(&notice_path(root), notice);
}

// ── 启动证据判定（纯函数，单测）──────────────────────────────────────

/// `boot-ok` 是否算「本次启动」的证据：版本必须一致，且时间戳不早于本次启动。
///
/// 允许 2s 的时钟容差（`boot-ok` 由新版本自己写，两个进程同一台机器，
/// 系统时间回拨时不该因此误判为失败）。
pub fn boot_ok_is_fresh(ok: &BootOk, version: &str, launched_at_ms: u64) -> bool {
    let want = version.trim_start_matches('v');
    ok.version.trim_start_matches('v') == want && ok.at_ms + 2_000 >= launched_at_ms
}

// ── 替换（真实文件操作；跨平台，Linux 单测直接跑）────────────────────

fn remove_any(path: &Path) -> CoreResult<()> {
    if !path.exists() && std::fs::symlink_metadata(path).is_err() {
        return Ok(());
    }
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| CoreError::new("SELFUPDATE_IO", format!("stat {}: {e}", path.display())))?;
    let res = if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    res.map_err(|e| CoreError::new("SELFUPDATE_IO", format!("remove {}: {e}", path.display())))
}

/// 目标同侧的临时名（`<target>.new`；同卷 → rename 原子）。
fn new_path_for(target: &Path) -> CoreResult<PathBuf> {
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| CoreError::new("SELFUPDATE_BAD_TARGET", "target has no file name"))?;
    let parent = target
        .parent()
        .ok_or_else(|| CoreError::new("SELFUPDATE_BAD_TARGET", "target has no parent dir"))?;
    Ok(parent.join(format!("{name}.new")))
}

/// 目标是否可写（在目标同目录建一个临时文件再删掉）。
pub fn target_writable(target: &Path) -> bool {
    let Some(parent) = target.parent() else {
        return false;
    };
    let probe = parent.join(format!(".aibox-w-{}.tmp", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// 原子替换（exe）：`copy staged → target.new` + 核对字节数 → `rename target → old` → `rename new → target`。
///
/// 失败语义（fail-closed）：任何一步失败都返回 Err；此时**要么旧文件还在（可能已被改名成 old，
/// 由调用方决定是否换回）**，要么退化成「old 在、target 缺失」——调用方必须调用
/// [`restore_old`] 兜底，绝不留下「没有可执行文件」的状态。
pub fn swap_exe(plan: &ApplyPlan) -> CoreResult<()> {
    let staged = Path::new(&plan.staged);
    let target = Path::new(&plan.target);
    let old = Path::new(&plan.old);
    let new = new_path_for(target)?;

    if !staged.is_file() {
        return Err(CoreError::new(
            "SELFUPDATE_MISSING_STAGED",
            format!("staged file missing: {}", staged.display()),
        ));
    }
    if !target.exists() {
        return Err(CoreError::new(
            "SELFUPDATE_MISSING_TARGET",
            format!("current install missing: {}", target.display()),
        ));
    }
    // 残留的 .new（上次半途失败）→ 先清掉，避免把旧垃圾当成新版本
    remove_any(&new)?;
    std::fs::copy(staged, &new).map_err(|e| {
        CoreError::new(
            "SELFUPDATE_COPY_FAILED",
            format!("copy to {}: {e}", new.display()),
        )
    })?;
    let got = std::fs::metadata(&new).map(|m| m.len()).unwrap_or(0);
    if got != plan.staged_size {
        let _ = remove_any(&new);
        return Err(CoreError::new(
            "SELFUPDATE_COPY_SHORT",
            format!("copied {got} bytes, expected {}", plan.staged_size),
        ));
    }
    // 旧备份先清（可能来自上一次失败）
    remove_any(old)?;
    std::fs::rename(target, old).map_err(|e| {
        CoreError::new(
            "SELFUPDATE_RENAME_OLD",
            format!("rename {} -> {}: {e}", target.display(), old.display()),
        )
    })?;
    if let Err(e) = std::fs::rename(&new, target) {
        // 关键兜底：新文件换不上去 → 立刻把旧文件换回来
        let _ = std::fs::rename(old, target);
        return Err(CoreError::new(
            "SELFUPDATE_RENAME_NEW",
            format!("rename {} -> {}: {e}", new.display(), target.display()),
        ));
    }
    Ok(())
}

/// `target` 缺失而 `old` 还在 → 换回来（错误恢复用，幂等）。
pub fn restore_old(plan: &ApplyPlan) -> bool {
    let target = Path::new(&plan.target);
    let old = Path::new(&plan.old);
    if target.exists() || !old.exists() {
        return target.exists();
    }
    std::fs::rename(old, target).is_ok()
}

// ── macOS bundle 替换（只在 macos 编译）──────────────────────────────

#[cfg(target_os = "macos")]
fn swap_bundle(plan: &ApplyPlan, root: &Path) -> CoreResult<()> {
    use std::process::Command;
    let staged = Path::new(&plan.staged);
    let target = Path::new(&plan.target);
    let old = Path::new(&plan.old);
    let new = new_path_for(target)?;
    if !staged.is_file() && !staged.is_dir() {
        return Err(CoreError::new(
            "SELFUPDATE_MISSING_STAGED",
            format!("staged build missing: {}", staged.display()),
        ));
    }
    if !target.is_dir() {
        return Err(CoreError::new(
            "SELFUPDATE_MISSING_TARGET",
            format!("app bundle missing: {}", target.display()),
        ));
    }
    let mount = root.join(format!("mnt-{}", plan.version));
    remove_any(&mount)?;

    // 本地快照（D1 回退）：`staged` 已经是一个 `.app` 目录 —— 不挂载，直接 ditto。
    // 与 dmg 路径共用同一套「先出 new、再换名、失败回换」的原子性逻辑。
    if staged.is_dir() {
        remove_any(&new)?;
        let ditto = Command::new("ditto")
            .arg(staged)
            .arg(&new)
            .output()
            .map_err(|e| CoreError::new("SELFUPDATE_COPY_FAILED", format!("ditto: {e}")))?;
        if !ditto.status.success() {
            let _ = remove_any(&new);
            return Err(CoreError::new(
                "SELFUPDATE_COPY_FAILED",
                format!(
                    "ditto failed: {}",
                    String::from_utf8_lossy(&ditto.stderr).trim()
                ),
            ));
        }
        remove_any(old)?;
        std::fs::rename(target, old).map_err(|e| {
            CoreError::new(
                "SELFUPDATE_RENAME_OLD",
                format!(
                    "rename bundle {} -> {}: {e}",
                    target.display(),
                    old.display()
                ),
            )
        })?;
        if let Err(e) = std::fs::rename(&new, target) {
            let _ = std::fs::rename(old, target);
            return Err(CoreError::new(
                "SELFUPDATE_RENAME_NEW",
                format!("rename {} -> {}: {e}", new.display(), target.display()),
            ));
        }
        return Ok(());
    }

    std::fs::create_dir_all(&mount)
        .map_err(|e| CoreError::new("SELFUPDATE_IO", format!("mkdir {}: {e}", mount.display())))?;
    let attach = Command::new("hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-mountpoint"])
        .arg(&mount)
        .arg(staged)
        .output()
        .map_err(|e| CoreError::new("SELFUPDATE_MOUNT", format!("hdiutil attach: {e}")))?;
    if !attach.status.success() {
        let _ = remove_any(&mount);
        return Err(CoreError::new(
            "SELFUPDATE_MOUNT",
            format!(
                "hdiutil attach failed: {}",
                String::from_utf8_lossy(&attach.stderr).trim()
            ),
        ));
    }
    let result = (|| -> CoreResult<()> {
        let app = std::fs::read_dir(&mount)
            .map_err(|e| CoreError::new("SELFUPDATE_MOUNT", format!("read mount: {e}")))?
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().and_then(|x| x.to_str()) == Some("app"))
            .ok_or_else(|| {
                CoreError::new("SELFUPDATE_NO_APP", "dmg has no .app bundle".to_string())
            })?;
        remove_any(&new)?;
        let ditto = Command::new("ditto")
            .arg(&app)
            .arg(&new)
            .output()
            .map_err(|e| CoreError::new("SELFUPDATE_COPY_FAILED", format!("ditto: {e}")))?;
        if !ditto.status.success() {
            return Err(CoreError::new(
                "SELFUPDATE_COPY_FAILED",
                format!(
                    "ditto failed: {}",
                    String::from_utf8_lossy(&ditto.stderr).trim()
                ),
            ));
        }
        remove_any(old)?;
        std::fs::rename(target, old).map_err(|e| {
            CoreError::new(
                "SELFUPDATE_RENAME_OLD",
                format!(
                    "rename bundle {} -> {}: {e}",
                    target.display(),
                    old.display()
                ),
            )
        })?;
        if let Err(e) = std::fs::rename(&new, target) {
            let _ = std::fs::rename(old, target);
            return Err(CoreError::new(
                "SELFUPDATE_RENAME_NEW",
                format!(
                    "rename bundle {} -> {}: {e}",
                    new.display(),
                    target.display()
                ),
            ));
        }
        Ok(())
    })();
    // 卸载（best-effort；失败只影响残留挂载点）
    let _ = Command::new("hdiutil")
        .args(["detach", "-quiet", "-force"])
        .arg(&mount)
        .output();
    let _ = remove_any(&mount);
    result
}

// ── 磁盘余量 / 进程操作（平台实现）──────────────────────────────────

#[cfg(windows)]
fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = dir
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut avail: u64 = 0;
    let mut total: u64 = 0;
    let mut total_free: u64 = 0;
    unsafe {
        if GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut total_free) != 0 {
            return Some(avail);
        }
    }
    None
}

#[cfg(unix)]
fn free_bytes(dir: &Path) -> Option<u64> {
    let stat = rustix::fs::statvfs(dir).ok()?;
    // f_bavail 是「非特权用户可用块数」；两个字段在 rustix 里是 u64
    Some(stat.f_bavail.saturating_mul(stat.f_frsize))
}

/// 拉起一个进程（detached：不继承标准句柄，父进程退出后继续跑）。
pub fn launch_detached(target: &Path) -> CoreResult<u32> {
    launch_detached_with(target, false)
}

/// 同 [`launch_detached`]，`silent=true` 时带上 [`SILENT_FLAG`]（新进程只在托盘）。
pub fn launch_detached_with(target: &Path, silent: bool) -> CoreResult<u32> {
    #[cfg(target_os = "macos")]
    {
        use std::process::Command;
        // bundle → `open`；裸二进制（非 bundle 安装）→ 直接 exec
        let mut cmd = if target.extension().and_then(|e| e.to_str()) == Some("app") {
            // `open -n <app> --args ...` 才能把参数传进 App 内部
            let mut c = Command::new("open");
            c.arg("-n").arg(target);
            if silent {
                c.arg("--args").arg(SILENT_FLAG);
            }
            c
        } else {
            let mut c = Command::new(target);
            if silent {
                c.arg(SILENT_FLAG);
            }
            c
        };
        let child = cmd.spawn();
        return child
            .map(|c| c.id())
            .map_err(|e| CoreError::new("SELFUPDATE_LAUNCH", format!("launch: {e}")));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut cmd = std::process::Command::new(target);
        if silent {
            cmd.arg(SILENT_FLAG);
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // DETACHED_PROCESS(0x8) | CREATE_NEW_PROCESS_GROUP(0x200)：不附带控制台、不随父进程组信号退出
            cmd.creation_flags(0x0000_0008 | 0x0000_0200);
        }
        cmd.spawn()
            .map(|c| c.id())
            .map_err(|e| CoreError::new("SELFUPDATE_LAUNCH", format!("launch: {e}")))
    }
}

#[cfg(windows)]
fn terminate(pid: u32) {
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !h.is_null() {
            TerminateProcess(h, 1);
            windows_sys::Win32::Foundation::CloseHandle(h);
        }
    }
}

#[cfg(unix)]
fn terminate(pid: u32) {
    if let Some(pid) = rustix::process::Pid::from_raw(pid as i32) {
        let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    }
}

#[cfg(not(any(unix, windows)))]
fn terminate(_pid: u32) {}

// ── 帮助进程主体 ─────────────────────────────────────────────────────

/// 帮助进程要用到的全部外部能力（真实实现见 [`RealHost`]；单测用 [`tests::FakeHost`]）。
pub trait HelperHost {
    fn log(&mut self, line: &str);
    /// 等父进程退出（真实现按 pid 轮询；返回 false = 超时）
    fn wait_parent(&mut self, pid: u32, timeout_ms: u64) -> bool;
    fn free_bytes(&mut self, dir: &Path) -> Option<u64>;
    /// 执行替换（exe / bundle 由 adapter 决定）
    fn swap(&mut self, plan: &ApplyPlan, root: &Path) -> CoreResult<()>;
    fn launch(&mut self, plan: &ApplyPlan) -> CoreResult<u32>;
    fn kill(&mut self, pid: u32);
    fn sleep_ms(&mut self, ms: u64);
    fn boot_ok(&mut self, root: &Path) -> Option<BootOk>;
    fn now_ms(&mut self) -> u64;
}

/// 真实实现（文件 + 进程）。
pub struct RealHost {
    launched_at_ms: u64,
}

impl Default for RealHost {
    fn default() -> Self {
        RealHost { launched_at_ms: 0 }
    }
}

impl HelperHost for RealHost {
    fn log(&mut self, line: &str) {
        let _ = crate::tasklog::append("aibox", "selfupdate", line);
    }

    fn wait_parent(&mut self, pid: u32, timeout_ms: u64) -> bool {
        let started = std::time::Instant::now();
        loop {
            if !process_alive(pid) {
                return true;
            }
            if started.elapsed().as_millis() as u64 >= timeout_ms {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    }

    fn free_bytes(&mut self, dir: &Path) -> Option<u64> {
        free_bytes(dir)
    }

    fn swap(&mut self, plan: &ApplyPlan, root: &Path) -> CoreResult<()> {
        match plan.adapter {
            Adapter::Exe => swap_exe(plan),
            Adapter::AppBundle => {
                #[cfg(target_os = "macos")]
                {
                    swap_bundle(plan, root)
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let _ = root;
                    Err(CoreError::new(
                        "SELFUPDATE_UNSUPPORTED",
                        "app bundle updates are only supported on macOS".to_string(),
                    ))
                }
            }
        }
    }

    fn launch(&mut self, plan: &ApplyPlan) -> CoreResult<u32> {
        self.launched_at_ms = now_ms();
        launch_detached_with(Path::new(&plan.target), plan.silent)
    }

    fn kill(&mut self, pid: u32) {
        terminate(pid);
    }

    fn sleep_ms(&mut self, ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }

    fn boot_ok(&mut self, root: &Path) -> Option<BootOk> {
        read_boot_ok_at(root)
    }

    fn now_ms(&mut self) -> u64 {
        now_ms()
    }
}

/// 进程是否还活着（pid 复用风险可接受：这里只用于「父进程退了吗」）。
#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    // kill(pid, 0) 不动进程，只探存在；EPERM 也算活着
    match rustix::process::Pid::from_raw(pid as i32) {
        Some(p) => rustix::process::test_kill_process(p).is_ok(),
        None => false,
    }
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::STILL_ACTIVE;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(h, &mut code);
        windows_sys::Win32::Foundation::CloseHandle(h);
        // STILL_ACTIVE 是 NTSTATUS（`0x103 as _`），比较时按 u32 值 259 看
        ok != 0 && code == STILL_ACTIVE as u32
    }
}

#[cfg(not(any(unix, windows)))]
fn process_alive(_pid: u32) -> bool {
    false
}

/// 帮助进程主体：等父进程 → 再校验摘要 → 余量检查 → 替换 → 重启 → 等启动证据 → 确认/回滚。
pub fn run_helper_with(plan: &ApplyPlan, root: &Path, host: &mut dyn HelperHost) -> HelperOutcome {
    let mut out = HelperOutcome::default();
    host.log(&format!(
        "helper start: {} -> {} (adapter={:?}, parent={})",
        plan.version, plan.target, plan.adapter, plan.parent_pid
    ));

    // ① 等父进程退出（父进程还在 → 文件被占用，替换必然失败）
    if !host.wait_parent(plan.parent_pid, WAIT_PARENT_MS) {
        out.detail = "parent still running; aborted".to_string();
        host.log(&out.detail);
        // 不动 apply.json：App 下次启动会认为它是过期垃圾并自己清掉
        return out;
    }

    // ② 暂存产物**再校验一遍**（阶段 1 已校验；这里防「校验后被换文件」）
    //    空摘要 = 崩溃自愈时换回的本地备份（`.old`，没有也不可能有已发布摘要）→ 跳过。
    let staged = Path::new(&plan.staged);
    let digest_ok = plan.staged_sha256.trim().is_empty()
        || fsops::sha256_file_pinned(staged)
            .map(|got| got.eq_ignore_ascii_case(plan.staged_sha256.trim()))
            .unwrap_or(false);
    if !digest_ok {
        out.detail = "staged digest mismatch; aborted".to_string();
        host.log(&out.detail);
        let _ = std::fs::remove_file(apply_path(root));
        write_notice_at(
            root,
            &Notice {
                kind: "apply-failed".into(),
                version: plan.version.clone(),
                reason: "downloaded file failed verification".into(),
                at_ms: host.now_ms(),
            },
        );
        return out;
    }

    // ③ 目标可写 + 余量够（先检查再动文件，避免「改了一半发现不行」）
    let target = Path::new(&plan.target);
    if !target_writable(target) {
        out.detail = "install location is not writable; aborted".to_string();
        host.log(&out.detail);
        let _ = std::fs::remove_file(apply_path(root));
        write_notice_at(
            root,
            &Notice {
                kind: "apply-failed".into(),
                version: plan.version.clone(),
                reason: "install location is read-only".into(),
                at_ms: host.now_ms(),
            },
        );
        let _ = mark_blocked_at(root, &plan.version, "read-only install location");
        return out;
    }
    let need = plan.staged_size.saturating_add(FREE_SPACE_SLACK);
    if let Some(free) = host.free_bytes(target.parent().unwrap_or(root)) {
        if free < need {
            out.detail = format!("not enough disk space ({free} < {need})");
            host.log(&out.detail);
            let _ = std::fs::remove_file(apply_path(root));
            write_notice_at(
                root,
                &Notice {
                    kind: "apply-failed".into(),
                    version: plan.version.clone(),
                    reason: "not enough disk space".into(),
                    at_ms: host.now_ms(),
                },
            );
            let _ = mark_blocked_at(root, &plan.version, "not enough disk space");
            return out;
        }
    }

    // ④ 替换
    if let Err(e) = host.swap(plan, root) {
        out.detail = format!("swap failed [{}]: {}", e.code, e.human);
        host.log(&out.detail);
        // 兜底：确保目标还在（swap_exe 内部已尝试回换，这里再做一次，幂等）
        restore_old(plan);
        let _ = std::fs::remove_file(apply_path(root));
        write_notice_at(
            root,
            &Notice {
                kind: "apply-failed".into(),
                version: plan.version.clone(),
                reason: e.human.clone(),
                at_ms: host.now_ms(),
            },
        );
        let _ = mark_blocked_at(root, &plan.version, &e.code);
        // 目标缺失又不能恢复 → 需要用户手动重装；至少别再自动重试
        if !Path::new(&plan.target).exists() {
            let _ = host.launch(plan);
        }
        return out;
    }
    out.applied = true;

    // ⑤ 记 pending（新版本还没证明自己能起来）
    let pending = json!({
        "version": plan.version,
        "target": plan.target,
        "old": plan.old,
        "staged": plan.staged,
        "previousVersion": plan.previous_version,
        "deferred": !plan.restart,
        "appliedAtMs": host.now_ms(),
        "confirmedAtMs": Value::Null,
    });
    let _ = fsops::write_json_atomic(&pending_path(root), &pending);

    // ⑤' 退出式静默更新：**不重启、不等启动证据**。
    //
    // 用户是主动关掉 AiBOX 的，帮助进程换完必须安静退场；启动证据（`boot-ok.json`）
    // 由新版本下次启动时补写，`confirm_boot_at` 拿它收尾（删 `.old`、清 pending）。
    // 万一新版本起不来，`guard_start_at` 用「连续两次短命启动」判定并换回上一版。
    if !plan.restart {
        let _ = std::fs::remove_file(apply_path(root));
        out.detail = format!(
            "swapped {} at exit (deferred verification on next launch)",
            plan.version
        );
        host.log(&out.detail);
        return out;
    }

    // ⑥ 启动新版本 + 等启动证据
    let pid = match host.launch(plan) {
        Ok(pid) => pid,
        Err(e) => {
            out.detail = format!("launch failed after swap [{}]: {}", e.code, e.human);
            host.log(&out.detail);
            return rollback(
                plan,
                root,
                host,
                &out,
                "new build could not start",
                pid_none(),
            );
        }
    };
    let launched_at = host.now_ms();
    let deadline = launched_at + BOOT_OK_TIMEOUT_MS;
    loop {
        host.sleep_ms(POLL_MS);
        if let Some(ok) = host.boot_ok(root) {
            if boot_ok_is_fresh(&ok, &plan.version, launched_at) {
                out.verified = true;
                break;
            }
        }
        if host.now_ms() >= deadline {
            break;
        }
    }

    if !out.verified {
        return rollback(
            plan,
            root,
            host,
            &out,
            "new build did not confirm startup",
            pid,
        );
    }

    // ⑦' 留住上一版（D1 版本回退的唯一数据来源）：把本来要删的 `.old` 搬进 `versions/`。
    // **必须在写 pending 之前做** —— 新版本 8s 后自己调 `confirm_boot_at`，那边拿不到快照就会
    // 直接 `remove_any(.old)`；先写 pending 等于把 `.old` 交给一个可能先跑到的进程去删
    //（真机实测：帮忙进程走到这里时 `.old` 已经没了，回退入口永远显示「还没有保留可退回的版本」）。
    // 退版流程（downgrade）本身不产生新快照 —— 快照是一次性的，用过即弃。
    if !plan.downgrade && !plan.previous_version.trim().is_empty() {
        match snapshot_previous_at(
            root,
            &plan.previous_version,
            Path::new(&plan.old),
            &plan.version,
        ) {
            Some(snap) => host.log(&format!(
                "kept previous build {} at {} ({} bytes)",
                snap.version, snap.path, snap.size
            )),
            None => host.log(&format!(
                "could not keep previous build {} ({}); rollback will be unavailable",
                plan.previous_version, plan.old
            )),
        }
    }

    // ⑦ 确认：pending 打勾、删备份与暂存、留日志
    // `previousVersion` 要给 `confirm_boot_at`：它负责清 `.old`，只有留了版本号才可能在
    // 帮忙进程没能存下快照时补一份（双保险）。
    let confirmed = json!({
        "version": plan.version,
        "target": plan.target,
        "old": plan.old,
        "previousVersion": plan.previous_version,
        "appliedAtMs": launched_at,
        "confirmedAtMs": host.now_ms(),
    });
    let _ = fsops::write_json_atomic(&pending_path(root), &confirmed);
    let _ = std::fs::remove_file(apply_path(root));
    if plan.downgrade {
        // 挡住「自动更新又把刚退掉的那版装回来」——否则这次回退等于白点（详见该函数注释）
        let quieted = if plan.settings_path.trim().is_empty() {
            let _ = write_pin_at(root, &plan.previous_version);
            false
        } else {
            pin_and_quiet_auto_at(
                root,
                Path::new(&plan.settings_path),
                &plan.previous_version,
            )
        };
        host.log(if quieted {
            "pinned rolled-back version; automatic update lowered to download-only"
        } else {
            "pinned rolled-back version"
        });
        // 用户主动退版成功：说一声（否则重启后只剩版本号变了，没有任何交代）。
        //
        // 但**退回去的旧版不认这个 kind**：它会把未知 kind 归到「安装失败」（默认分支），
        // 于是屏幕上出现一句「更新安裝失敗」——那是假报。所以只在「退回到的版本认识这个
        // 提示」时才写（`DOWNGRADE_NOTICE_SINCE` 是引入它的版本）。
        if selfupdate::version_cmp(&plan.version, DOWNGRADE_NOTICE_SINCE)
            != std::cmp::Ordering::Less
        {
            write_notice_at(
                root,
                &Notice {
                    kind: "downgraded".into(),
                    version: plan.version.clone(),
                    reason: String::new(),
                    at_ms: host.now_ms(),
                },
            );
        }
    }
    if !plan.downgrade {
        // 已经成功升级到新版 → 「刚退掉的那一版」不再有意义
        clear_pin_at(root);
    }
    // 旧版本可以删了（`.old` 可能因多实例占用失败 → 下次启动再清）
    let _ = remove_any(Path::new(&plan.old));
    // 暂存目录里的这版已安装完 → 清掉，避免下次又拿去「更新」
    if let Some(dir) = staged.parent() {
        let _ = remove_any(dir);
    }
    out.detail = format!("updated to {} and verified boot-ok", plan.version);
    host.log(&out.detail);
    out
}

fn pid_none() -> u32 {
    0
}

/// 回滚：杀掉刚起的进程 → `<target>.bad` 存档 → 换回 `.old` → 重启旧版 → 标记 blocked。
fn rollback(
    plan: &ApplyPlan,
    root: &Path,
    host: &mut dyn HelperHost,
    out: &HelperOutcome,
    reason: &str,
    launched_pid: u32,
) -> HelperOutcome {
    if launched_pid != 0 {
        host.kill(launched_pid);
    }
    let target = Path::new(&plan.target);
    let old = Path::new(&plan.old);
    let bad = target.with_file_name(format!(
        "{}.bad",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("AiBOX")
    ));
    let mut detail = format!("rollback: {reason}");
    if old.exists() {
        let _ = remove_any(&bad);
        // 把坏版本挪开（保留一份供取证，下次替换会覆盖）
        let moved = std::fs::rename(target, &bad).is_ok();
        if !moved {
            detail.push_str(" (could not park broken build)");
        }
        if std::fs::rename(old, target).is_err() {
            detail.push_str(" (could not restore previous build)");
        }
    } else {
        detail.push_str(" (no previous build to restore)");
    }
    let _ = fsops::write_json_atomic(
        &pending_path(root),
        &json!({
            "version": plan.version,
            "target": plan.target,
            "old": plan.old,
            "appliedAtMs": host.now_ms(),
            "confirmedAtMs": Value::Null,
            "rolledBackAtMs": host.now_ms(),
        }),
    );
    write_notice_at(
        root,
        &Notice {
            // 退版失败 ≠ 升级回滚：用户点的本来就是「回到旧版」，文案得跟着换
            kind: if plan.downgrade {
                "downgrade-failed".into()
            } else {
                "rollback".into()
            },
            version: plan.version.clone(),
            reason: reason.to_string(),
            at_ms: host.now_ms(),
        },
    );
    let _ = mark_blocked_at(root, &plan.version, reason);
    let _ = std::fs::remove_file(rollback_path(root));
    host.log(&detail);
    // 旧版本重新起来（用户不该面对「点了更新什么都没了」）
    if Path::new(&plan.target).exists() {
        let _ = host.launch(plan);
    }
    let _ = std::fs::remove_file(apply_path(root));
    HelperOutcome {
        applied: out.applied,
        verified: false,
        rolled_back: true,
        detail,
    }
}

/// 帮助进程真实入口（`main` 检测到 [`HELPER_FLAG`] 后调用）。
pub fn run_helper(plan_path: &Path) -> HelperOutcome {
    let Some(plan) = read_json::<ApplyPlan>(plan_path) else {
        return HelperOutcome {
            detail: format!("unreadable plan: {}", plan_path.display()),
            ..Default::default()
        };
    };
    let root = plan_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(root_dir);
    let mut host = RealHost::default();
    // 错误：帮助进程自杀式退出会让「点了更新就没了」，所以这里一定要有兜底 ——
    // swap 失败已内部处理；panic 由 std 默认 hook 打印到 stderr（GUI 下进日志面板无所谓）。
    run_helper_with(&plan, &root, &mut host)
}

// ── App 侧：拉起帮助进程 / 启动清理 / 通知 ────────────────────────────

/// 把当前 exe 复制成帮助进程用的副本（Windows 必须；其他平台不需要）。
fn prepare_helper_copy(root: &Path, exe: &Path) -> CoreResult<PathBuf> {
    #[cfg(windows)]
    {
        let dir = helper_dir(root);
        crate::paths::ensure_dir(&dir)
            .map_err(|e| CoreError::new("SELFUPDATE_IO", format!("mkdir helper: {e}")))?;
        let dst = dir.join("AiBOX-helper.exe");
        let _ = std::fs::remove_file(&dst);
        std::fs::copy(exe, &dst).map_err(|e| {
            CoreError::new(
                "SELFUPDATE_HELPER_COPY",
                format!("copy helper {} -> {}: {e}", exe.display(), dst.display()),
            )
        })?;
        Ok(dst)
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        Ok(exe.to_path_buf())
    }
}

/// 拉起帮助进程（写 plan.json 由调用方负责；这里只负责进程）。
pub fn spawn_helper_at(root: &Path, exe: &Path, plan_path: &Path) -> CoreResult<u32> {
    let helper = prepare_helper_copy(root, exe)?;
    let mut cmd = std::process::Command::new(&helper);
    cmd.arg(HELPER_FLAG)
        .arg(plan_path)
        .arg(HELPER_RELAUNCH)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    cmd.spawn()
        .map(|c| c.id())
        .map_err(|e| CoreError::new("SELFUPDATE_HELPER_SPAWN", format!("spawn helper: {e}")))
}

/// 准备并交接一次替换：写 `apply.json` → 拉起帮助进程 → 返回（调用方随后退出 App）。
pub fn handoff(root: &Path, staged: &StagedRelease, exe: &Path) -> CoreResult<ApplyPlan> {
    handoff_with(root, staged, exe, "", true, false)
}

/// 同 [`handoff`]，但可指定「替换前的版本」与「换完是否重启」。
pub fn handoff_with(
    root: &Path,
    staged: &StagedRelease,
    exe: &Path,
    previous_version: &str,
    restart: bool,
    silent: bool,
) -> CoreResult<ApplyPlan> {
    let mut plan = plan_for(root, staged, exe)?;
    plan.previous_version = previous_version.to_string();
    plan.restart = restart;
    plan.silent = silent_effective(restart, silent);
    let plan_path = apply_path(root);
    write_plan_at(root, &plan)?;
    if let Err(e) = spawn_helper_at(root, exe, &plan_path) {
        let _ = std::fs::remove_file(&plan_path);
        return Err(e);
    }
    Ok(plan)
}

/// 通用预检查：可以自动换文件吗？（启动交接与退出交接共用，差异只在要不要重启）
///
/// 返回 `Some(staged)` = 可以；`None` = 本次不换（**宁可不更新，也不制造「开了就没了」**）。
fn auto_apply_candidate(root: &Path, current_version: &str) -> Option<StagedRelease> {
    // 已有 `apply.json`：上次交接还没走完，不叠加
    if read_plan_at(root).is_some() {
        return None;
    }
    if selfupdate::auto() != selfupdate::AutoMode::Install {
        return None;
    }
    let staged = selfupdate::latest_staged_at(root)?;
    // 没有暂存 / 暂存不比当前新 → 绝不降级
    if !selfupdate::needs_staging(current_version, &staged.version) {
        return None;
    }
    // 上次替换/启动失败过的版本 → 不再自动试
    if is_blocked(&read_blocked_at(root), &staged.version) {
        return None;
    }
    // 用户刚退掉的那一版 → 自动路径不再装回来（手动重试不受影响）
    if pinned_at(root, &staged.version) {
        return None;
    }
    Some(staged)
}

/// `update.auto=install` 时在**启动最开头**尝试交接：有更新版本已暂存 → 拉起帮助进程并
/// 返回 `true`（调用方立刻退出，让帮助进程换文件后重启）。返回 `false` = 本次不交接。
pub fn try_auto_apply_at(root: &Path, current_version: &str) -> bool {
    let Some(staged) = auto_apply_candidate(root, current_version) else {
        return false;
    };
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    match handoff_with(root, &staged, &exe, current_version, true, false) {
        Ok(plan) => {
            let _ = crate::tasklog::append(
                "aibox",
                "selfupdate",
                &format!(
                    "handoff to helper: {} -> {} (adapter={:?})",
                    current_version, plan.version, plan.adapter
                ),
            );
            true
        }
        Err(e) => {
            let _ = crate::tasklog::append(
                "aibox",
                "selfupdate",
                &format!("handoff failed [{}]: {}", e.code, e.human),
            );
            false
        }
    }
}

/// **空闲静默应用**（`update.auto=install`）：用户没关 App，但已经很久没在用 →
/// 换成新版并**静默重启**（新进程带 `--aibox-silent`，不弹窗口，只在托盘）。
///
/// 为什么需要它：AiBOX 是常驻托盘的，很多人几个月不点「退出」，
/// 只在退出时换文件的话，这些人永远拿不到新版。四条拒绝条件与自动交接一致
/// （档位 / 暂存 / 已封禁 / 有 apply.json），另外 `silent` 必须真的能重启。
/// 窗口藏在托盘多久之后允许动手：5 分钟（**系统级**无输入，不是 webview 计时）。
pub const IDLE_HIDDEN_SECS: u64 = 5 * 60;
/// 窗口可见但用户完全不碰键盘鼠标多久之后允许动手：30 分钟。
pub const IDLE_VISIBLE_SECS: u64 = 30 * 60;
/// 暂存完成后至少等这么久（下载刚结束的瞬间不动手，避免和收尾抢磁盘）。
pub const IDLE_STAGED_GRACE_MS: u64 = 10 * 60 * 1000;

/// 空闲静默升级的拒绝理由（纯诊断用，界面不展示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleSkip {
    /// 档位不是 `install`
    Mode,
    /// 没有已就绪的暂存版本
    NoStaged,
    /// 暂存不比当前版本新（绝不降级）
    NotNewer,
    /// 该版本失败过，已封禁
    Blocked,
    /// 用户刚退掉这一版（自动路径不装回来，手动可以）
    Pinned,
    /// 上次交接还没走完（`apply.json` 还在）
    PendingPlan,
    /// 刚下载完，还在宽限期
    Grace,
    /// 用户在动（系统级输入）
    Active,
    /// 有下载/安装任务在跑
    Busy,
}

impl IdleSkip {
    pub fn as_str(self) -> &'static str {
        match self {
            IdleSkip::Mode => "mode",
            IdleSkip::NoStaged => "no-staged",
            IdleSkip::NotNewer => "not-newer",
            IdleSkip::Blocked => "blocked",
            IdleSkip::Pinned => "pinned",
            IdleSkip::PendingPlan => "pending-plan",
            IdleSkip::Grace => "grace",
            IdleSkip::Active => "active",
            IdleSkip::Busy => "busy",
        }
    }
}

/// **该不该现在悄悄换版本**（纯判定，不执行；时间/可见性/空闲全注入）。
///
/// 为什么要有这个函数：原来这套判定住在前端 `setInterval` 里，而窗口藏进托盘后
/// WebView 的定时器会被系统节流甚至冻结 —— 真机上「藏 5 分钟就升级」从来没触发过。
/// 判据搬到 Rust 后不依赖 WebView 是否在跑；「用户空闲」也用**系统级**输入时间
/// （比前端 `pointerdown/keydown` 更准：用户在别的窗口打字也算「在用电脑」）。
pub fn idle_ready_at(
    root: &Path,
    current_version: &str,
    auto: selfupdate::AutoMode,
    visible: bool,
    idle_secs: u64,
    busy: bool,
    now_ms: u64,
) -> Result<StagedRelease, IdleSkip> {
    if busy {
        return Err(IdleSkip::Busy);
    }
    if read_plan_at(root).is_some() {
        return Err(IdleSkip::PendingPlan);
    }
    if auto != selfupdate::AutoMode::Install {
        return Err(IdleSkip::Mode);
    }
    let staged = selfupdate::latest_staged_at(root).ok_or(IdleSkip::NoStaged)?;
    if !selfupdate::needs_staging(current_version, &staged.version) {
        return Err(IdleSkip::NotNewer);
    }
    if is_blocked(&read_blocked_at(root), &staged.version) {
        return Err(IdleSkip::Blocked);
    }
    if pinned_at(root, &staged.version) {
        return Err(IdleSkip::Pinned);
    }
    if now_ms.saturating_sub(staged.staged_at_ms) < IDLE_STAGED_GRACE_MS {
        return Err(IdleSkip::Grace);
    }
    let need = if visible {
        IDLE_VISIBLE_SECS
    } else {
        IDLE_HIDDEN_SECS
    };
    if idle_secs < need {
        return Err(IdleSkip::Active);
    }
    Ok(staged)
}

/// 系统级「用户多久没碰过键盘鼠标」的秒数。
///
/// 取不到就返回 `None` → 调用方**不升级**（宁可不换，也不要在用户打字时把窗口抽走）。
#[cfg(target_os = "macos")]
pub fn system_idle_secs() -> Option<u64> {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
    }
    // kCGEventSourceStateCombinedSessionState = 0；kCGAnyInputEventType = 0xFFFFFFFF
    let secs = unsafe { CGEventSourceSecondsSinceLastEventType(0, 0xFFFF_FFFF) };
    if secs.is_finite() && secs >= 0.0 {
        Some(secs as u64)
    } else {
        None
    }
}

/// 见 [`system_idle_secs`] 的 macOS 版本。
#[cfg(windows)]
pub fn system_idle_secs() -> Option<u64> {
    #[repr(C)]
    struct LastInputInfo {
        cb_size: u32,
        dw_time: u32,
    }
    #[link(name = "user32")]
    extern "system" {
        fn GetLastInputInfo(plii: *mut LastInputInfo) -> i32;
        fn GetTickCount() -> u32;
    }
    let mut info = LastInputInfo {
        cb_size: std::mem::size_of::<LastInputInfo>() as u32,
        dw_time: 0,
    };
    let ok = unsafe { GetLastInputInfo(&mut info) };
    if ok == 0 {
        return None;
    }
    let now = unsafe { GetTickCount() };
    Some(now.wrapping_sub(info.dw_time) as u64 / 1000)
}

/// 没有系统空闲时间可用（Linux 等）→ `None`，空闲静默升级不启用。
#[cfg(not(any(target_os = "macos", windows)))]
pub fn system_idle_secs() -> Option<u64> {
    None
}

pub fn try_idle_apply_at(root: &Path, current_version: &str) -> bool {
    let Some(staged) = auto_apply_candidate(root, current_version) else {
        return false;
    };
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    match handoff_with(root, &staged, &exe, current_version, true, true) {
        Ok(plan) => {
            let _ = crate::tasklog::append(
                "aibox",
                "selfupdate",
                &format!(
                    "idle silent apply: {} -> {} (adapter={:?})",
                    current_version, plan.version, plan.adapter
                ),
            );
            true
        }
        Err(e) => {
            let _ = crate::tasklog::append(
                "aibox",
                "selfupdate",
                &format!("idle apply failed [{}]: {}", e.code, e.human),
            );
            false
        }
    }
}

/// 退出时静默应用（`update.auto=install`）：写计划 → 拉起帮助进程换文件 → 返回 `true`
/// （调用方随后立刻退出）。换完**不重启**，用户下次打开就是新版。
///
/// 与启动交接共用同一套拒绝条件（已有 apply.json / 档位不是 install / 没有更新的暂存 /
/// 该版本被 blocked），另外要求当前进程不是帮助进程。失败只进任务日志，**不给用户任何提示**。
pub fn try_auto_apply_on_exit_at(root: &Path, current_version: &str) -> bool {
    let Some(staged) = auto_apply_candidate(root, current_version) else {
        return false;
    };
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    match handoff_with(root, &staged, &exe, current_version, false, false) {
        Ok(plan) => {
            let _ = crate::tasklog::append(
                "aibox",
                "selfupdate",
                &format!(
                    "deferred apply at exit: {} -> {} (adapter={:?})",
                    current_version, plan.version, plan.adapter
                ),
            );
            true
        }
        Err(e) => {
            let _ = crate::tasklog::append(
                "aibox",
                "selfupdate",
                &format!("deferred apply failed [{}]: {}", e.code, e.human),
            );
            false
        }
    }
}

// ── 用户主动退版（D1 版本回退）──────────────────────────────────────

/// 退回上一版：校验快照可用 → 写 `apply.json`（`downgrade=true`）→ 拉起帮助进程。
///
/// 返回 `Plan` = 已交接（调用方随后退出 App，帮助进程换文件并重启旧版）；
/// 返回 `Err` = 没有任何文件被改动（快照缺失 / 不是更旧的版本 / 已有交接在跑）。
///
/// 帮助进程会给旧版同一个「启动证据」校验：起不来就自动换回当前版本并写
/// `downgrade-failed` 提示 —— 回退不是单行道，但也不允许把用户留在「什么都没有」的状态。
pub fn try_downgrade_at(root: &Path, current_version: &str) -> CoreResult<ApplyPlan> {
    if read_plan_at(root).is_some() {
        return Err(CoreError::new(
            "SELFUPDATE_BUSY",
            "another update handoff is still in progress",
        ));
    }
    let snapshot = latest_snapshot_at(root).ok_or_else(|| {
        CoreError::new(
            "SELFUPDATE_NO_SNAPSHOT",
            "no previous version kept on this machine",
        )
    })?;
    if let Some(reason) = downgrade_block(&snapshot, current_version) {
        return Err(CoreError::new(
            "SELFUPDATE_NO_SNAPSHOT",
            format!("cannot roll back to {}: {reason}", snapshot.version),
        ));
    }
    let exe = std::env::current_exe()
        .map_err(|e| CoreError::new("SELFUPDATE_NO_EXE", format!("current_exe: {e}")))?;
    let mut plan = downgrade_plan_for(&snapshot, &exe, current_version, now_ms())?;
    plan.settings_path = crate::paths::settings_file().to_string_lossy().into_owned();
    let plan_path = apply_path(root);
    write_plan_at(root, &plan)?;
    if let Err(e) = spawn_helper_at(root, &exe, &plan_path) {
        let _ = std::fs::remove_file(&plan_path);
        return Err(e);
    }
    let _ = crate::tasklog::append(
        "aibox",
        "selfupdate",
        &format!(
            "rollback requested by user: {} -> {}",
            current_version, plan.version
        ),
    );
    Ok(plan)
}

// ── 崩溃环路自愈（退出式静默更新的安全网）──────────────────────────────

/// 启动尝试记录（每个版本一份，`count` = 连续未确认的启动次数）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootAttempt {
    pub version: String,
    pub count: u32,
    pub first_start_ms: u64,
    pub last_start_ms: u64,
}

pub fn read_boot_attempts_at(root: &Path) -> Option<BootAttempt> {
    read_json(&root.join(BOOT_ATTEMPTS_FILE))
}

fn write_boot_attempts_at(root: &Path, a: &BootAttempt) -> CoreResult<()> {
    write_json(&root.join(BOOT_ATTEMPTS_FILE), a)
}

/// 启动成功（`boot-ok` 已写）→ 计数归零。
pub fn clear_boot_attempts_at(root: &Path) {
    let _ = std::fs::remove_file(root.join(BOOT_ATTEMPTS_FILE));
}

/// 纯判定：这次启动要不要「换回上一版」？
///
/// 成立条件（缺一不可）：
/// - 有 `pending.json`，且它是一次**未确认的退出式替换**（`deferred`），版本 = 当前正在跑的版本；
/// - 同一版本的 `boot-ok` 还没写过（它从没证明过自己起得来）；
/// - 已连续启动 ≥ 2 次，且上一次启动距现在不到 [`CRASH_LOOP_WINDOW_MS`]（说明是「开了就挂」而不是用完重开）。
pub fn should_recover(
    prev: Option<&BootAttempt>,
    count: u32,
    version: &str,
    pending: Option<&Value>,
    now: u64,
) -> bool {
    let Some(prev) = prev else { return false };
    // `count` = 算上这一次在内的连续启动次数；`prev` 只提供「上一次是什么时候启动的」
    if prev.version != version || count < 2 {
        return false;
    }
    if now.saturating_sub(prev.last_start_ms) > CRASH_LOOP_WINDOW_MS {
        return false;
    }
    let Some(p) = pending else { return false };
    if p.get("deferred").and_then(|v| v.as_bool()) != Some(true) {
        return false;
    }
    p.get("version").and_then(|v| v.as_str()) == Some(version)
}

/// 启动最开头调用：记一次启动尝试，并回答「要不要换回上一版」。`true` → 调用方应立刻
/// [`handoff_restore_at`] 并退出（换回动作由帮助进程完成）。
pub fn guard_start_at(root: &Path, version: &str) -> bool {
    let now = now_ms();
    let prev = read_boot_attempts_at(root);
    let same = prev.as_ref().map(|p| p.version == version).unwrap_or(false);
    let attempt = BootAttempt {
        version: version.to_string(),
        count: if same {
            prev.as_ref()
                .map(|p| p.count)
                .unwrap_or(0)
                .saturating_add(1)
        } else {
            1
        },
        first_start_ms: if same {
            prev.as_ref().map(|p| p.first_start_ms).unwrap_or(now)
        } else {
            now
        },
        last_start_ms: now,
    };
    let recover = should_recover(
        prev.as_ref(),
        attempt.count,
        version,
        read_pending_at(root).as_ref(),
        now,
    );
    // 已确认过一次的版本不必再计数（boot-ok 正常会清，这里兜住异常顺序）
    if !recover {
        let _ = write_boot_attempts_at(root, &attempt);
    }
    recover
}

/// `main` 里 `boot-ok` 写完之后调用：确认这次启动 OK，并给「退出式替换」收尾
/// （pending 打勾 → 删 `.old` 与暂存目录）。
pub fn confirm_boot_at(root: &Path, version: &str) {
    clear_boot_attempts_at(root);
    let Some(pending) = read_pending_at(root) else {
        return;
    };
    if pending.get("deferred").and_then(|v| v.as_bool()) != Some(true) {
        return;
    }
    if pending.get("version").and_then(|v| v.as_str()) != Some(version) {
        return;
    }
    if pending
        .get("confirmedAtMs")
        .map(|v| !v.is_null())
        .unwrap_or(false)
    {
        return;
    }
    let confirmed = json!({
        "version": pending.get("version").cloned().unwrap_or(Value::Null),
        "target": pending.get("target").cloned().unwrap_or(Value::Null),
        "old": pending.get("old").cloned().unwrap_or(Value::Null),
        "staged": pending.get("staged").cloned().unwrap_or(Value::Null),
        "previousVersion": pending.get("previousVersion").cloned().unwrap_or(Value::Null),
        "deferred": true,
        "appliedAtMs": pending.get("appliedAtMs").cloned().unwrap_or(Value::Null),
        "confirmedAtMs": now_ms(),
    });
    let _ = fsops::write_json_atomic(&pending_path(root), &confirmed);
    // 新版本已验证 → 旧备份与已安装的暂存产物都可以清了
    // （先把旧版存一份快照：D1 版本回退只能靠它，删了就真没地方退了）
    let previous_version = confirmed
        .get("previousVersion")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let old_path = confirmed
        .get("old")
        .and_then(|v| v.as_str())
        .map(std::path::PathBuf::from);
    if !previous_version.trim().is_empty() {
        if let Some(old) = old_path.as_deref() {
            let _ = snapshot_previous_at(root, &previous_version, old, version);
        }
    }
    if let Some(old) = confirmed.get("old").and_then(|v| v.as_str()) {
        let _ = remove_any(Path::new(old));
    }
    if let Some(staged) = confirmed.get("staged").and_then(|v| v.as_str()) {
        if let Some(dir) = Path::new(staged).parent() {
            let _ = remove_any(dir);
        }
    }
    let _ = crate::tasklog::append(
        "aibox",
        "selfupdate",
        &format!("deferred apply confirmed: {version} started fine"),
    );
}

/// 崩溃环路自愈：把 `.old`（上一版）换回目标位置并重启。返回 `true` = 已交接，调用方退出。
///
/// 这不是常规路径：只有在「退出式静默更新换上的新版本连续两次都没能写启动证据」时才走。
/// 换回动作照样交给帮助进程（运行中的文件不能自己覆盖），并顺手封禁该坏版本。
pub fn handoff_restore_at(root: &Path, broken_version: &str) -> bool {
    let Some(pending) = read_pending_at(root) else {
        return false;
    };
    let Some(plan) = restore_plan_from(&pending, broken_version, std::process::id(), now_ms())
    else {
        return false;
    };
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let plan_path = apply_path(root);
    if write_plan_at(root, &plan).is_err() {
        return false;
    }
    if spawn_helper_at(root, &exe, &plan_path).is_err() {
        let _ = std::fs::remove_file(&plan_path);
        return false;
    }
    let _ = mark_blocked_at(root, broken_version, "new version could not start");
    write_notice_at(
        root,
        &Notice {
            kind: "rollback".into(),
            version: broken_version.to_string(),
            reason: "new version did not finish starting".into(),
            at_ms: now_ms(),
        },
    );
    let _ = crate::tasklog::append(
        "aibox",
        "selfupdate",
        &format!(
            "recover: {broken_version} never started, restoring {}",
            plan.version
        ),
    );
    true
}

/// 从 `pending.json` 组装「换回上一版」的计划（纯逻辑，可单测）。
///
/// 必要条件：上一版版本号非空、`.old` 与目标都还在。缺一个就返回 `None`
/// （没有可换回的备份时，只能让用户重新下载，绝不把目标挪走留下空位）。
pub fn restore_plan_from(
    pending: &Value,
    broken_version: &str,
    parent_pid: u32,
    now: u64,
) -> Option<ApplyPlan> {
    let field = |k: &str| {
        pending
            .get(k)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    };
    let previous = field("previousVersion")?;
    let target = field("target")?;
    let old = field("old")?;
    if previous.is_empty() || !Path::new(&target).exists() || !Path::new(&old).exists() {
        return None;
    }
    let size = std::fs::metadata(&old).map(|m| m.len()).unwrap_or(0);
    if size == 0 {
        return None;
    }
    let target_path = Path::new(&target);
    let name = target_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("AiBOX");
    let adapter = if target_path.extension().and_then(|e| e.to_str()) == Some("app") {
        Adapter::AppBundle
    } else {
        Adapter::Exe
    };
    Some(ApplyPlan {
        // 换回的是上一版，所以「期望启动证据」的版本号 = 上一版
        version: previous,
        staged: old,
        // 本地备份没有发布摘要可比 —— 空串 = 帮助进程跳过摘要校验
        staged_sha256: String::new(),
        staged_size: size,
        target: target.clone(),
        adapter,
        old: target_path
            .with_file_name(format!("{name}.broken"))
            .to_string_lossy()
            .into_owned(),
        parent_pid,
        created_at_ms: now,
        previous_version: broken_version.to_string(),
        silent: false,
        restart: true,
        settings_path: String::new(),
        downgrade: false,
    })
}

/// App 启动时调用（**Tauri 起来之前**）：写启动证据 + 清理上次残留。
pub fn on_start_at(root: &Path, _version: &str, _pid: u32) {
    // 注意：**这里不写 boot-ok**。启动证据由 `main` 里延迟 [`BOOT_OK_DELAY_MS`] 的线程写，
    // 否则「窗口还没出来就写」= 坏版本崩在初始化也会被判定成启动成功（回滚永远不触发）。
    // 帮助进程副本只在 Windows 需要，且用完即弃：没有 pending/apply 就是垃圾
    if read_pending_at(root).is_none() && read_plan_at(root).is_none() {
        let _ = std::fs::remove_dir_all(helper_dir(root));
    }
    // 过期的 apply.json（帮助进程没起来）→ 清掉，别让它挡住下一次
    if let Some(plan) = read_plan_at(root) {
        if now_ms().saturating_sub(plan.created_at_ms) > STALE_APPLY_MS {
            let _ = std::fs::remove_file(apply_path(root));
        }
    }
    // 上次确认过的更新：把 `.old` / `.bad` 收拾干净
    if let Some(pending) = read_pending_at(root) {
        if pending
            .get("confirmedAtMs")
            .map(|v| !v.is_null())
            .unwrap_or(false)
        {
            for key in ["old"] {
                if let Some(p) = pending.get(key).and_then(|v| v.as_str()) {
                    let _ = remove_any(Path::new(p));
                }
            }
            if let Some(p) = pending.get("target").and_then(|v| v.as_str()) {
                let bad = Path::new(p).with_file_name(format!(
                    "{}.bad",
                    Path::new(p)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("AiBOX")
                ));
                let _ = remove_any(&bad);
            }
            let _ = std::fs::remove_file(pending_path(root));
        }
    }
    // 启动证据留一份即可（每次启动覆盖写）
    let _ = now_ms();
}

/// 是否有「已替换、等确认」的 pending（用于 UI 提示/诊断）。
pub fn has_pending_at(root: &Path) -> bool {
    read_pending_at(root).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!(
            "aibox-apply-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn plan_in(dir: &Path, version: &str, payload: &[u8]) -> ApplyPlan {
        let staged = dir.join(format!("staged-{version}"));
        std::fs::write(&staged, payload).unwrap();
        let target = dir.join("AiBOX");
        let old = dir.join("AiBOX.old");
        ApplyPlan {
            version: version.to_string(),
            staged: staged.to_string_lossy().into_owned(),
            staged_sha256: fsops::sha256_file_pinned(&staged).unwrap(),
            staged_size: payload.len() as u64,
            target: target.to_string_lossy().into_owned(),
            adapter: Adapter::Exe,
            old: old.to_string_lossy().into_owned(),
            parent_pid: std::process::id(),
            created_at_ms: 1_800_000_000_000,
            previous_version: String::new(),
            restart: true,
            silent: false,
            settings_path: String::new(),
            downgrade: false,
        }
    }

    /// 注入式假帮助进程环境：不做真实进程操作，只记录调用。
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Swap {
        /// 真实文件替换（验磁盘结果）
        Real,
        /// 模拟「改名成功、换新失败」：target 已挪走，必须由 restore_old 救回来
        FailAfterRename,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Boot {
        /// 新版本按时写 boot-ok（版本用 plan 里的）
        Ok,
        /// 永远不写（新版本起不来）
        Never,
        /// 写的是**旧版本**的 boot-ok（不该被当成本次成功）
        WrongVersion,
    }

    struct FakeHost {
        free: Option<u64>,
        swap: Swap,
        boot: Boot,
        clock: u64,
        launched_at: u64,
        launched_pid: u32,
        launches: Vec<String>,
        launched_silent: Vec<bool>,
        killed: Vec<u32>,
        logs: Vec<String>,
        /// `Boot::Ok` 时写出的版本号（默认 9.9.9；退版用例要它等于 plan.version）
        boot_version: String,
    }

    impl FakeHost {
        fn new() -> FakeHost {
            FakeHost {
                free: Some(10 * 1024 * 1024 * 1024),
                swap: Swap::Real,
                boot: Boot::Ok,
                clock: 1_000_000,
                launched_at: 0,
                launched_pid: 4242,
                launches: Vec::new(),
                launched_silent: Vec::new(),
                killed: Vec::new(),
                logs: Vec::new(),
                boot_version: "9.9.9".into(),
            }
        }
    }

    impl HelperHost for FakeHost {
        fn log(&mut self, line: &str) {
            self.logs.push(line.to_string());
        }
        fn wait_parent(&mut self, _pid: u32, _timeout: u64) -> bool {
            true
        }
        fn free_bytes(&mut self, _dir: &Path) -> Option<u64> {
            self.free
        }
        fn swap(&mut self, plan: &ApplyPlan, _root: &Path) -> CoreResult<()> {
            match self.swap {
                Swap::Real => swap_exe(plan),
                Swap::FailAfterRename => {
                    std::fs::rename(&plan.target, &plan.old).unwrap();
                    Err(CoreError::new("SELFUPDATE_RENAME_NEW", "simulated failure"))
                }
            }
        }
        fn launch(&mut self, plan: &ApplyPlan) -> CoreResult<u32> {
            self.launches.push(plan.target.clone());
            self.launched_silent.push(plan.silent);
            self.launched_at = self.clock;
            Ok(self.launched_pid)
        }
        fn kill(&mut self, pid: u32) {
            self.killed.push(pid);
        }
        fn sleep_ms(&mut self, ms: u64) {
            self.clock += ms;
        }
        fn boot_ok(&mut self, _root: &Path) -> Option<BootOk> {
            match self.boot {
                Boot::Never => None,
                Boot::Ok => Some(BootOk {
                    version: self.boot_version.clone(),
                    at_ms: self.launched_at + 500,
                    pid: self.launched_pid,
                }),
                Boot::WrongVersion => Some(BootOk {
                    version: "9.9.8".into(),
                    at_ms: self.launched_at + 500,
                    pid: self.launched_pid,
                }),
            }
        }
        fn now_ms(&mut self) -> u64 {
            self.clock
        }
    }

    /// 准备一个「装了旧版本、暂存了新版本」的现场。
    fn ready(root: &Path) -> ApplyPlan {
        let staged_dir = root.join("9.9.9");
        std::fs::create_dir_all(&staged_dir).unwrap();
        let staged = staged_dir.join("AiBOX-v9.9.9");
        std::fs::write(&staged, b"new-build").unwrap();
        let target = root.join("AiBOX.exe");
        std::fs::write(&target, b"old-build").unwrap();
        ApplyPlan {
            version: "9.9.9".into(),
            staged: staged.to_string_lossy().into_owned(),
            staged_sha256: fsops::sha256_file_pinned(&staged).unwrap(),
            staged_size: b"new-build".len() as u64,
            target: target.to_string_lossy().into_owned(),
            adapter: Adapter::Exe,
            old: root.join("AiBOX.exe.old").to_string_lossy().into_owned(),
            parent_pid: 1,
            created_at_ms: 1,
            previous_version: "9.9.8".into(),
            restart: true,
            silent: false,
            settings_path: String::new(),
            downgrade: false,
        }
    }

    /// 造一个「有暂存产物」的 `StagedRelease`（不依赖真实下载目录）。
    fn staged_release(root: &Path, version: &str) -> StagedRelease {
        let plan = ready(root);
        StagedRelease {
            version: version.to_string(),
            file_name: "AiBOX-v9.9.9".to_string(),
            path: plan.staged.clone(),
            sha256: plan.staged_sha256.clone(),
            size: plan.staged_size,
            staged_at_ms: 1,
        }
    }

    #[test]
    fn helper_applies_and_confirms_after_boot_ok() {
        let root = tmpdir("helper-ok");
        let plan = ready(&root);
        write_plan_at(&root, &plan).unwrap();
        let mut host = FakeHost::new();
        let out = run_helper_with(&plan, &root, &mut host);
        assert!(out.applied, "{}", out.detail);
        assert!(out.verified, "{}", out.detail);
        assert!(!out.rolled_back);
        assert_eq!(std::fs::read(&plan.target).unwrap(), b"new-build");
        assert!(!Path::new(&plan.old).exists(), "确认后旧版本备份应清掉");
        assert!(!apply_path(&root).exists(), "apply.json 用完即删");
        assert!(!Path::new(&plan.staged).exists(), "已安装的暂存产物应清掉");
        let pending: Value = read_json(&pending_path(&root)).unwrap();
        assert!(!pending["confirmedAtMs"].is_null(), "pending 应打勾");
        // `previousVersion` 必须落盘：新版本确认启动时靠它补一份快照（双保险）
        assert_eq!(pending["previousVersion"], "9.9.8");
        // 快照要在 `.old` 被删之前存下来 —— 否则「退回上一版」永远没东西可退
        let snap = latest_snapshot_at(&root).expect("升级成功应留住上一版");
        assert_eq!(snap.version, "9.9.8");
        assert_eq!(std::fs::read(&snap.path).unwrap(), b"old-build");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn helper_rolls_back_when_new_build_never_reports() {
        let root = tmpdir("helper-rollback");
        let plan = ready(&root);
        write_plan_at(&root, &plan).unwrap();
        let mut host = FakeHost::new();
        host.boot = Boot::Never;
        let out = run_helper_with(&plan, &root, &mut host);
        assert!(out.applied);
        assert!(!out.verified);
        assert!(out.rolled_back, "{}", out.detail);
        assert_eq!(
            std::fs::read(&plan.target).unwrap(),
            b"old-build",
            "必须换回旧版本"
        );
        assert_eq!(host.killed, vec![4242], "起不来的新进程要被收掉");
        assert_eq!(host.launches.len(), 2, "回滚后要重启旧版本");
        let n = take_notice_at(&root).unwrap();
        assert_eq!(n.kind, "rollback");
        assert!(
            is_blocked(&read_blocked_at(&root), "9.9.9"),
            "失败版本要封禁"
        );
        assert!(!apply_path(&root).exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn helper_rejects_boot_ok_from_another_version() {
        let root = tmpdir("helper-wrongver");
        let plan = ready(&root);
        let mut host = FakeHost::new();
        host.boot = Boot::WrongVersion;
        let out = run_helper_with(&plan, &root, &mut host);
        assert!(out.rolled_back, "版本不符的 boot-ok 不算启动成功");
        assert_eq!(std::fs::read(&plan.target).unwrap(), b"old-build");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn helper_aborts_on_digest_mismatch_without_touching_install() {
        let root = tmpdir("helper-digest");
        let mut plan = ready(&root);
        plan.staged_sha256 = "0".repeat(64);
        write_plan_at(&root, &plan).unwrap();
        let mut host = FakeHost::new();
        let out = run_helper_with(&plan, &root, &mut host);
        assert!(!out.applied);
        assert_eq!(
            std::fs::read(&plan.target).unwrap(),
            b"old-build",
            "安装文件不许动"
        );
        assert_eq!(take_notice_at(&root).unwrap().kind, "apply-failed");
        assert!(!apply_path(&root).exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn helper_aborts_when_disk_is_short() {
        let root = tmpdir("helper-disk");
        let plan = ready(&root);
        let mut host = FakeHost::new();
        host.free = Some(1024);
        let out = run_helper_with(&plan, &root, &mut host);
        assert!(!out.applied);
        assert_eq!(std::fs::read(&plan.target).unwrap(), b"old-build");
        assert!(out.detail.contains("disk space"), "{}", out.detail);
        assert!(is_blocked(&read_blocked_at(&root), "9.9.9"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn helper_restores_target_when_swap_fails_halfway() {
        let root = tmpdir("helper-swapfail");
        let plan = ready(&root);
        let mut host = FakeHost::new();
        host.swap = Swap::FailAfterRename;
        let out = run_helper_with(&plan, &root, &mut host);
        assert!(!out.applied);
        assert_eq!(
            std::fs::read(&plan.target).unwrap(),
            b"old-build",
            "半途失败必须把旧文件换回来"
        );
        assert_eq!(take_notice_at(&root).unwrap().kind, "apply-failed");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn boot_ok_is_written_explicitly_not_by_on_start() {
        let root = tmpdir("on-start");
        let target = root.join("AiBOX.exe");
        std::fs::write(&target, b"new").unwrap();
        let old = root.join("AiBOX.exe.old");
        std::fs::write(&old, b"old").unwrap();
        fsops::write_json_atomic(
            &pending_path(&root),
            &json!({"version":"9.9.9","target":target.to_string_lossy(),"old":old.to_string_lossy(),
                    "appliedAtMs":1,"confirmedAtMs":2}),
        )
        .unwrap();
        on_start_at(&root, "9.9.9", 4242);
        assert!(
            read_boot_ok_at(&root).is_none(),
            "on_start 不许提前写启动证据"
        );
        write_boot_ok_at(&root, "v9.9.9", 4242).unwrap();
        let ok = read_boot_ok_at(&root).unwrap();
        assert_eq!(ok.version, "9.9.9", "版本号带不带 v 都要归一");
        assert_eq!(ok.pid, 4242);
        assert!(!old.exists(), "确认过的备份要清掉");
        assert!(!pending_path(&root).exists(), "确认过的 pending 要清掉");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn on_start_drops_stale_apply_plan() {
        let root = tmpdir("on-start-stale");
        let mut plan = ready(&root);
        plan.created_at_ms = 0; // 很久以前
        write_plan_at(&root, &plan).unwrap();
        on_start_at(&root, "9.9.8", 1);
        assert!(!apply_path(&root).exists(), "过期 apply.json 要自己清掉");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn target_detection_handles_bundles_and_binaries() {
        let (t, a) = target_for(Path::new("/Applications/AiBOX.app/Contents/MacOS/AiBOX"));
        assert_eq!(a, Adapter::AppBundle);
        assert_eq!(t, Path::new("/Applications/AiBOX.app"));
        let (t, a) = target_for(Path::new("/home/u/bin/AiBOX"));
        assert_eq!(a, Adapter::Exe);
        assert_eq!(t, Path::new("/home/u/bin/AiBOX"));
        let (_, a) = target_for(Path::new("C:/Users/u/AiBOX.exe"));
        assert_eq!(a, Adapter::Exe);
    }

    #[test]
    fn old_path_is_sibling_with_old_suffix() {
        assert_eq!(
            old_path_for(Path::new("/Applications/AiBOX.app")).unwrap(),
            Path::new("/Applications/AiBOX.app.old")
        );
        assert_eq!(
            old_path_for(Path::new("/tmp/x/AiBOX.exe")).unwrap(),
            Path::new("/tmp/x/AiBOX.exe.old")
        );
    }

    #[test]
    fn boot_ok_freshness_requires_version_and_time() {
        let ok = BootOk {
            version: "0.1.47".into(),
            at_ms: 10_000,
            pid: 7,
        };
        assert!(boot_ok_is_fresh(&ok, "0.1.47", 9_500));
        assert!(boot_ok_is_fresh(&ok, "v0.1.47", 10_500));
        assert!(!boot_ok_is_fresh(&ok, "0.1.46", 9_500), "版本不符不算");
        assert!(!boot_ok_is_fresh(&ok, "0.1.47", 30_000), "旧证据不算");
    }

    #[test]
    fn swap_exe_replaces_file_and_keeps_backup() {
        let dir = tmpdir("swap");
        let plan = plan_in(&dir, "9.9.9", b"new-build-bytes");
        std::fs::write(&plan.target, b"old-build").unwrap();
        swap_exe(&plan).unwrap();
        assert_eq!(std::fs::read(&plan.target).unwrap(), b"new-build-bytes");
        assert_eq!(std::fs::read(&plan.old).unwrap(), b"old-build");
        assert!(!new_path_for(Path::new(&plan.target)).unwrap().exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_exe_refuses_missing_staged_and_missing_target() {
        let dir = tmpdir("swap-missing");
        let mut plan = plan_in(&dir, "9.9.9", b"x");
        std::fs::write(&plan.target, b"old").unwrap();
        plan.staged = dir.join("nope").to_string_lossy().into_owned();
        assert_eq!(
            swap_exe(&plan).unwrap_err().code,
            "SELFUPDATE_MISSING_STAGED"
        );
        let mut plan = plan_in(&dir, "9.9.9", b"x");
        plan.target = dir.join("no-target").to_string_lossy().into_owned();
        assert_eq!(
            swap_exe(&plan).unwrap_err().code,
            "SELFUPDATE_MISSING_TARGET"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_exe_detects_short_copy() {
        let dir = tmpdir("swap-short");
        let mut plan = plan_in(&dir, "9.9.9", b"12345678");
        std::fs::write(&plan.target, b"old").unwrap();
        plan.staged_size = 999;
        let err = swap_exe(&plan).unwrap_err();
        assert_eq!(err.code, "SELFUPDATE_COPY_SHORT");
        // 失败后旧文件必须还在原位（没有被换掉）
        assert_eq!(std::fs::read(&plan.target).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restore_old_recovers_missing_target() {
        let dir = tmpdir("restore");
        let plan = plan_in(&dir, "9.9.9", b"new");
        std::fs::write(&plan.old, b"old").unwrap();
        assert!(restore_old(&plan));
        assert_eq!(std::fs::read(&plan.target).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocked_versions_round_trip_and_cap() {
        let dir = tmpdir("blocked");
        for i in 0..10 {
            mark_blocked_at(&dir, &format!("0.1.{i}"), "boom").unwrap();
        }
        let b = read_blocked_at(&dir);
        assert_eq!(b.versions.len(), MAX_BLOCKED);
        assert!(is_blocked(&b, "0.1.9"));
        assert!(!is_blocked(&b, "0.1.0"), "最旧的被挤出");
        clear_blocked_at(&dir, "v0.1.9").unwrap();
        assert!(!is_blocked(&read_blocked_at(&dir), "0.1.9"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notice_is_taken_once() {
        let dir = tmpdir("notice");
        write_notice_at(
            &dir,
            &Notice {
                kind: "rollback".into(),
                version: "0.1.47".into(),
                reason: "did not start".into(),
                at_ms: 1,
            },
        );
        let n = take_notice_at(&dir).unwrap();
        assert_eq!(n.kind, "rollback");
        assert!(take_notice_at(&dir).is_none(), "读过即删");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn target_writable_probe_cleans_up() {
        let dir = tmpdir("writable");
        let target = dir.join("AiBOX");
        std::fs::write(&target, b"x").unwrap();
        assert!(target_writable(&target));
        let left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".aibox-w-"))
            .collect();
        assert!(left.is_empty(), "探测文件必须删掉");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── 退出时静默更新（deferred）+ 崩溃环路自愈 ───────────────────────

    /// 老版本写下的 `apply.json` 没有新字段 → 必须照样能读（默认「换完重启」）。
    #[test]
    fn legacy_plan_json_defaults_to_restart() {
        let legacy = json!({
            "version": "9.9.9",
            "staged": "/tmp/x",
            "stagedSha256": "0".repeat(64),
            "stagedSize": 1,
            "target": "/tmp/AiBOX",
            "adapter": "exe",
            "old": "/tmp/AiBOX.old",
            "parentPid": 1,
            "createdAtMs": 1
        });
        let plan: ApplyPlan = serde_json::from_value(legacy).unwrap();
        assert!(plan.restart, "缺字段 → 沿用「换完就重启」的旧语义");
        assert_eq!(plan.previous_version, "");
    }

    #[test]
    fn deferred_plan_roundtrips_through_json() {
        let dir = tmpdir("plan-json");
        let mut plan = ready(&dir);
        plan.restart = false;
        write_plan_at(&dir, &plan).unwrap();
        let back = read_plan_at(&dir).unwrap();
        assert!(!back.restart);
        assert_eq!(back.previous_version, "9.9.8");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 空闲静默升级：`silent` 只在「真的重启」时才有意义（不重启时必须落回 false）。
    #[test]
    fn silent_flag_requires_restart() {
        // 规则本身（不碰文件系统：handoff_with 会真拉帮助进程）
        assert!(silent_effective(true, true));
        assert!(
            !silent_effective(false, true),
            "退出式更新不重启 → 不许带静默标记"
        );
        assert!(!silent_effective(true, false), "手动重启要出窗口");

        let root = tmpdir("plan-silent");
        let staged = staged_release(&root, "9.9.9");
        let plan = plan_for(&root, &staged, Path::new("/tmp/AiBOX")).unwrap();
        assert!(!plan.silent, "默认不是静默重启");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 老 `apply.json`（没有 `silent` 字段）读出来必须是「不静默」——绝不凭空改行为。
    #[test]
    fn legacy_plan_json_defaults_to_not_silent() {
        let legacy = json!({
            "version": "9.9.9",
            "staged": "/tmp/x",
            "stagedSha256": "0".repeat(64),
            "stagedSize": 1,
            "target": "/tmp/AiBOX",
            "adapter": "exe",
            "old": "/tmp/AiBOX.old",
            "parentPid": 1,
            "createdAtMs": 1
        });
        let plan: ApplyPlan = serde_json::from_value(legacy).unwrap();
        assert!(!plan.silent);
    }

    /// 帮助进程重启时把 `silent` 原样传给新进程（新进程据此不弹窗口）。
    #[test]
    fn helper_passes_silent_flag_to_relaunch() {
        let root = tmpdir("helper-silent");
        let mut plan = ready(&root);
        plan.silent = true;
        write_plan_at(&root, &plan).unwrap();
        let mut host = FakeHost::new();
        let out = run_helper_with(&plan, &root, &mut host);
        assert!(out.applied, "{}", out.detail);
        assert_eq!(host.launched_silent, vec![true]);
    }

    /// 退出式更新：换完**不重启**、不等启动证据，但 `.old` 必须留着（自愈要用）。
    #[test]
    fn helper_deferred_swaps_without_launching() {
        let root = tmpdir("helper-deferred");
        let mut plan = ready(&root);
        plan.restart = false;
        write_plan_at(&root, &plan).unwrap();
        let mut host = FakeHost::new();
        let out = run_helper_with(&plan, &root, &mut host);
        assert!(out.applied, "{}", out.detail);
        assert!(!out.verified);
        assert!(!out.rolled_back);
        assert!(host.launches.is_empty(), "退出式更新绝不能把 App 又拉起来");
        assert_eq!(std::fs::read(&plan.target).unwrap(), b"new-build");
        assert!(
            Path::new(&plan.old).exists(),
            "旧版本备份要留到下次启动确认"
        );
        assert!(Path::new(&plan.staged).exists(), "暂存产物也留到确认后再清");
        assert!(!apply_path(&root).exists(), "apply.json 用完即删");
        let pending: Value = read_json(&pending_path(&root)).unwrap();
        assert_eq!(pending["deferred"], Value::Bool(true));
        assert_eq!(pending["previousVersion"], Value::String("9.9.8".into()));
        assert!(pending["confirmedAtMs"].is_null(), "还没确认");
        let _ = std::fs::remove_dir_all(&root);
    }

    fn attempt(version: &str, count: u32, last_start_ms: u64) -> BootAttempt {
        BootAttempt {
            version: version.into(),
            count,
            first_start_ms: last_start_ms,
            last_start_ms,
        }
    }

    #[test]
    fn should_recover_only_on_short_repeat_with_deferred_pending() {
        let now = 1_000_000u64;
        let pending = json!({"version": "0.1.50", "deferred": true});
        // 正常情形：连续两次、间隔很短、同一个版本 → 换回上一版
        assert!(should_recover(
            Some(&attempt("0.1.50", 1, now - 3_000)),
            2,
            "0.1.50",
            Some(&pending),
            now
        ));
        // 只启动过一次 → 不下结论
        assert!(!should_recover(
            Some(&attempt("0.1.50", 1, now - 1_000)),
            1,
            "0.1.50",
            Some(&pending),
            now
        ));
        // 上次启动是很久以前（用户用完了才重开）→ 不算崩溃环路
        assert!(!should_recover(
            Some(&attempt("0.1.50", 1, now - CRASH_LOOP_WINDOW_MS - 1)),
            2,
            "0.1.50",
            Some(&pending),
            now
        ));
        // pending 不是 deferred（正常启动交接，有回滚保护）→ 不自愈
        let normal = json!({"version": "0.1.50", "deferred": false});
        assert!(!should_recover(
            Some(&attempt("0.1.50", 1, now - 1_000)),
            2,
            "0.1.50",
            Some(&normal),
            now
        ));
        // pending 是别的版本 → 不碰
        assert!(!should_recover(
            Some(&attempt("0.1.50", 1, now - 1_000)),
            2,
            "0.1.50",
            Some(&json!({"version": "0.1.49", "deferred": true})),
            now
        ));
        // 没有任何记录 → 不自愈
        assert!(!should_recover(None, 2, "0.1.50", Some(&pending), now));
    }

    #[test]
    fn guard_start_counts_attempts_and_flags_recovery() {
        let root = tmpdir("guard");
        // 现场：退出式更新已换上 0.1.50，但上一轮启动没能写启动证据
        fsops::write_json_atomic(
            &pending_path(&root),
            &json!({"version": "0.1.50", "deferred": true, "previousVersion": "0.1.49",
                    "target": root.join("AiBOX").to_string_lossy(), "old": root.join("AiBOX.old").to_string_lossy(),
                    "appliedAtMs": 1, "confirmedAtMs": Value::Null}),
        )
        .unwrap();
        write_boot_attempts_at(&root, &attempt("0.1.50", 1, now_ms())).unwrap();
        assert!(
            guard_start_at(&root, "0.1.50"),
            "第二次短命启动 → 换回上一版"
        );
        // 换成旧版本启动 → 计数重来、不自愈
        assert!(!guard_start_at(&root, "0.1.49"));
        assert_eq!(read_boot_attempts_at(&root).unwrap().version, "0.1.49");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn confirm_boot_clears_attempts_and_finishes_deferred_pending() {
        let root = tmpdir("confirm");
        let target = root.join("AiBOX");
        let old = root.join("AiBOX.old");
        let staged_dir = root.join("updates").join("0.1.50");
        std::fs::create_dir_all(&staged_dir).unwrap();
        let staged = staged_dir.join("AiBOX-0.1.50");
        std::fs::write(&target, b"new").unwrap();
        std::fs::write(&old, b"old").unwrap();
        std::fs::write(&staged, b"new").unwrap();
        fsops::write_json_atomic(
            &pending_path(&root),
            &json!({"version": "0.1.50", "deferred": true, "previousVersion": "0.1.49",
                    "target": target.to_string_lossy(), "old": old.to_string_lossy(),
                    "staged": staged.to_string_lossy(),
                    "appliedAtMs": 1, "confirmedAtMs": Value::Null}),
        )
        .unwrap();
        write_boot_attempts_at(&root, &attempt("0.1.50", 1, now_ms())).unwrap();
        confirm_boot_at(&root, "0.1.50");
        let pending: Value = read_json(&pending_path(&root)).unwrap();
        assert!(!pending["confirmedAtMs"].is_null(), "确认后要打勾");
        assert!(!old.exists(), "确认后旧备份可以删了");
        assert!(!staged_dir.exists(), "已安装的暂存目录也可以清");
        assert!(read_boot_attempts_at(&root).is_none(), "启动计数归零");
        // 再确认一次是幂等的（不会把已删的 pending 又造出来）
        confirm_boot_at(&root, "0.1.49");
        assert!(read_json::<Value>(&pending_path(&root)).is_some());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_plan_targets_previous_version_and_keeps_broken_build() {
        let root = tmpdir("restore-plan");
        let target = root.join("AiBOX");
        let old = root.join("AiBOX.old");
        std::fs::write(&target, b"new-build").unwrap();
        std::fs::write(&old, b"old-build").unwrap();
        let pending = json!({
            "version": "0.1.50",
            "deferred": true,
            "previousVersion": "0.1.49",
            "target": target.to_string_lossy(),
            "old": old.to_string_lossy(),
            "appliedAtMs": 1,
            "confirmedAtMs": Value::Null
        });
        let plan = restore_plan_from(&pending, "0.1.50", 7, 99).unwrap();
        assert_eq!(plan.version, "0.1.49", "期望的启动证据版本 = 上一版");
        assert_eq!(plan.staged, old.to_string_lossy());
        assert_eq!(plan.staged_size, b"old-build".len() as u64);
        assert!(plan.staged_sha256.is_empty(), "本地备份没有发布摘要");
        assert!(plan.old.ends_with("AiBOX.broken"), "坏版本留证据，不当场删");
        assert!(plan.restart, "自愈换完要重启，用户才能马上用上");
        assert_eq!(plan.previous_version, "0.1.50");
        // 没有备份 / 没有上一版版本号 → 拒绝（绝不挪走目标留下空位）
        assert!(restore_plan_from(&pending, "0.1.50", 7, 99).is_some());
        let no_old = json!({"previousVersion": "0.1.49", "target": target.to_string_lossy(),
                            "old": root.join("nope").to_string_lossy()});
        assert!(restore_plan_from(&no_old, "0.1.50", 7, 99).is_none());
        let no_prev = json!({"previousVersion": "", "target": target.to_string_lossy(),
                             "old": old.to_string_lossy()});
        assert!(restore_plan_from(&no_prev, "0.1.50", 7, 99).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 造一个「根目录下 9.9.9 已就绪」的暂存现场（`latest_staged_at` 读的就是这个布局）。
    fn stage_ready(root: &Path, version: &str, staged_at_ms: u64) {
        let dir = root.join(version);
        std::fs::create_dir_all(&dir).unwrap();
        let plan = ready(root);
        let staged = StagedRelease {
            version: version.to_string(),
            file_name: "AiBOX-v9.9.9".to_string(),
            path: plan.staged.clone(),
            sha256: plan.staged_sha256.clone(),
            size: plan.staged_size,
            staged_at_ms,
        };
        std::fs::write(
            dir.join("ready.json"),
            serde_json::to_string(&staged).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn idle_ready_when_hidden_and_quiet() {
        let root = tmpdir("idle-ok");
        stage_ready(&root, "9.9.9", 1_000);
        let staged = idle_ready_at(
            &root,
            "9.9.8",
            selfupdate::AutoMode::Install,
            false,
            IDLE_HIDDEN_SECS,
            false,
            1_000 + IDLE_STAGED_GRACE_MS + 1,
        )
        .expect("满足全部条件时应放行");
        assert_eq!(staged.version, "9.9.9");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn idle_thresholds_follow_window_visibility() {
        let root = tmpdir("idle-visible");
        stage_ready(&root, "9.9.9", 1_000);
        let now = 1_000 + IDLE_STAGED_GRACE_MS + 1;
        let hidden_short = idle_ready_at(
            &root,
            "9.9.8",
            selfupdate::AutoMode::Install,
            false,
            IDLE_HIDDEN_SECS - 1,
            false,
            now,
        );
        assert_eq!(
            hidden_short.unwrap_err(),
            IdleSkip::Active,
            "隐藏时不足 5 分钟不动手"
        );
        let visible_short = idle_ready_at(
            &root,
            "9.9.8",
            selfupdate::AutoMode::Install,
            true,
            IDLE_HIDDEN_SECS,
            false,
            now,
        );
        assert_eq!(
            visible_short.unwrap_err(),
            IdleSkip::Active,
            "窗口可见要大得多：5 分钟不够"
        );
        assert!(idle_ready_at(
            &root,
            "9.9.8",
            selfupdate::AutoMode::Install,
            true,
            IDLE_VISIBLE_SECS,
            false,
            now,
        )
        .is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn idle_refuses_grace_period_and_stale_staging() {
        let root = tmpdir("idle-grace");
        stage_ready(&root, "9.9.9", 1_000);
        // 刚下载完 10 分钟内：等一等（可能还在收尾）
        let early = idle_ready_at(
            &root,
            "9.9.8",
            selfupdate::AutoMode::Install,
            false,
            IDLE_HIDDEN_SECS,
            false,
            1_000 + IDLE_STAGED_GRACE_MS - 1,
        );
        assert_eq!(early.unwrap_err(), IdleSkip::Grace);
        // 暂存不比当前新 → 绝不降级
        let same = idle_ready_at(
            &root,
            "9.9.9",
            selfupdate::AutoMode::Install,
            false,
            IDLE_HIDDEN_SECS,
            false,
            1_000 + IDLE_STAGED_GRACE_MS + 1,
        );
        assert_eq!(same.unwrap_err(), IdleSkip::NotNewer);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn idle_refuses_busy_mode_and_unfinished_handoff() {
        let root = tmpdir("idle-gates");
        stage_ready(&root, "9.9.9", 1_000);
        let now = 1_000 + IDLE_STAGED_GRACE_MS + 1;
        let busy = idle_ready_at(
            &root,
            "9.9.8",
            selfupdate::AutoMode::Install,
            false,
            IDLE_HIDDEN_SECS,
            true,
            now,
        );
        assert_eq!(
            busy.unwrap_err(),
            IdleSkip::Busy,
            "有任务在跑时换版本会作废下载"
        );
        let notify = idle_ready_at(
            &root,
            "9.9.8",
            selfupdate::AutoMode::Download,
            false,
            IDLE_HIDDEN_SECS,
            false,
            now,
        );
        assert_eq!(notify.unwrap_err(), IdleSkip::Mode);
        let plan = ready(&root);
        write_plan_at(&root, &plan).unwrap();
        let pending = idle_ready_at(
            &root,
            "9.9.8",
            selfupdate::AutoMode::Install,
            false,
            IDLE_HIDDEN_SECS,
            false,
            now,
        );
        assert_eq!(
            pending.unwrap_err(),
            IdleSkip::PendingPlan,
            "交接没走完不叠加"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn idle_without_staging_reports_no_staged() {
        let root = tmpdir("idle-empty");
        let out = idle_ready_at(
            &root,
            "9.9.8",
            selfupdate::AutoMode::Install,
            false,
            IDLE_HIDDEN_SECS,
            false,
            99_999_999,
        );
        assert_eq!(out.unwrap_err(), IdleSkip::NoStaged);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn system_idle_is_available_or_honestly_none() {
        // 能取到就给一个数；取不到必须是 None（调用方据此不升级）——不许用 0 假装「刚动过」。
        match system_idle_secs() {
            Some(s) => assert!(s < 60 * 60 * 24 * 365),
            None => {
                assert!(
                    !cfg!(any(target_os = "macos", windows)),
                    "本平台应拿得到空闲时间"
                )
            }
        }
    }

    // ── D1 版本回退：上一版快照 ─────────────────────────────────────

    #[test]
    fn helper_keeps_previous_build_as_snapshot_after_success() {
        let root = tmpdir("snap-ok");
        let plan = ready(&root);
        let mut host = FakeHost::new();
        let out = run_helper_with(&plan, &root, &mut host);
        assert!(out.verified);
        let snaps = list_snapshots_at(&root);
        assert_eq!(snaps.len(), 1, "写一份且只写一份");
        let snap = &snaps[0];
        assert_eq!(snap.version, "9.9.8", "存的是被换下的那一版");
        assert_eq!(snap.from_version, "9.9.9");
        assert_eq!(snap.adapter, Adapter::Exe);
        assert_eq!(std::fs::read(&snap.path).unwrap(), b"old-build");
        assert!(snap.size >= b"old-build".len() as u64);
        // 原位置的 `.old` 已经搬走（不然会一直占着安装目录）
        assert!(!root.join("AiBOX.exe.old").exists());
        // entry.json 能读回同一条（重启后 UI 就靠它）
        let again = latest_snapshot_at(&root).unwrap();
        assert_eq!(&again, snap);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn snapshot_copies_bundle_dirs_and_keeps_only_one() {
        let root = tmpdir("snap-dir");
        let old = root.join("AiBOX.app");
        std::fs::create_dir_all(old.join("Contents/MacOS")).unwrap();
        std::fs::write(old.join("Contents/MacOS/AiBOX"), vec![7u8; 1024]).unwrap();
        let first = snapshot_previous_at(&root, "0.1.57", &old, "0.1.58").unwrap();
        assert_eq!(first.adapter, Adapter::AppBundle);
        assert_eq!(first.size, 1024);
        assert!(Path::new(&first.path)
            .join("Contents/MacOS/AiBOX")
            .exists());
        // 下一次升级 → 旧快照被换掉（本机只留「上一版」）
        let second = snapshot_previous_at(&root, "0.1.58", &old, "0.1.59").unwrap();
        let all = list_snapshots_at(&root);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].version, "0.1.58");
        assert!(!Path::new(&first.path).exists());
        assert!(second.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn snapshot_refuses_missing_source_and_illegal_version() {
        let root = tmpdir("snap-bad");
        assert!(snapshot_previous_at(&root, "0.1.57", &root.join("nope"), "0.1.58").is_none());
        let f = root.join("build");
        std::fs::write(&f, b"x").unwrap();
        // 非版本号（防路径穿越的同一套字符集）→ 拒绝，且不留空壳目录
        assert!(snapshot_previous_at(&root, "keep-me", &f, "0.1.58").is_none());
        assert!(snapshot_previous_at(&root, "..", &f, "0.1.58").is_none());
        assert!(list_snapshots_at(&root).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn downgrade_block_only_allows_older_existing_snapshot() {
        let root = tmpdir("down-block");
        let f = root.join("build");
        std::fs::write(&f, b"x").unwrap();
        let snap = snapshot_previous_at(&root, "0.1.57", &f, "0.1.58").unwrap();
        assert_eq!(downgrade_block(&snap, "0.1.58"), None);
        assert_eq!(downgrade_block(&snap, "0.1.57"), Some("same-version"));
        assert_eq!(downgrade_block(&snap, "0.1.50"), Some("newer-than-current"));
        // 路径被用户删了 → 不能拿它回退（诚实拒绝，而不是换出个空目录）
        std::fs::remove_file(&snap.path).unwrap();
        assert_eq!(downgrade_block(&snap, "0.1.58"), Some("snapshot-missing"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn downgrade_plan_targets_snapshot_without_published_digest() {
        let root = tmpdir("down-plan");
        let target = root.join("AiBOX.exe");
        std::fs::write(&target, b"current").unwrap();
        let f = root.join("older");
        std::fs::write(&f, b"older-build").unwrap();
        let snap = snapshot_previous_at(&root, "0.1.57", &f, "0.1.58").unwrap();
        let plan = downgrade_plan_for(&snap, &target, "0.1.58", 1_800_000_000_000).unwrap();
        assert!(plan.downgrade);
        assert_eq!(plan.version, "0.1.57");
        assert_eq!(plan.previous_version, "0.1.58", "失败要能换回原来那版");
        assert_eq!(plan.staged, snap.path);
        assert!(plan.staged_sha256.is_empty(), "本地快照没有发布摘要，必须留空让帮助进程跳过校验");
        assert_eq!(plan.staged_size, snap.size);
        assert!(plan.restart, "退完必须把旧版拉起来");
        assert!(
            plan.settings_path.is_empty(),
            "计划构造本身不许碰用户设置（真实路径只在 try_downgrade_at 里填）"
        );
        assert_eq!(plan.old, root.join("AiBOX.exe.old").to_string_lossy());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn downgrade_failure_writes_its_own_notice_and_restores_current() {
        let root = tmpdir("down-fail");
        let target = root.join("AiBOX.exe");
        std::fs::write(&target, b"current").unwrap();
        let f = root.join("older");
        std::fs::write(&f, b"older-build").unwrap();
        let snap = snapshot_previous_at(&root, "0.1.57", &f, "0.1.58").unwrap();
        let plan = downgrade_plan_for(&snap, &target, "0.1.58", 1_800_000_000_000).unwrap();
        // 假帮助进程只认 9.9.9 → 旧版「起不来」→ 必须换回原版本
        let mut host = FakeHost::new();
        let out = run_helper_with(&plan, &root, &mut host);
        assert!(out.rolled_back);
        assert_eq!(std::fs::read(&target).unwrap(), b"current");
        let notice = take_notice_at(&root).unwrap();
        assert_eq!(notice.kind, "downgrade-failed", "文案不能套用「升级回滚」");
        assert_eq!(notice.version, "0.1.57");
        assert!(is_blocked(&read_blocked_at(&root), "0.1.57"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn downgrade_success_consumes_snapshot_and_says_so() {
        let root = tmpdir("down-ok");
        let target = root.join("AiBOX.exe");
        std::fs::write(&target, b"current").unwrap();
        let f = root.join("older");
        std::fs::write(&f, b"older-build").unwrap();
        let snap = snapshot_previous_at(&root, "0.1.59", &f, "0.1.60").unwrap();
        let plan = downgrade_plan_for(&snap, &target, "0.1.60", 1_800_000_000_000).unwrap();
        let mut host = FakeHost::new();
        host.boot_version = "0.1.59".into();
        let out = run_helper_with(&plan, &root, &mut host);
        assert!(out.verified && !out.rolled_back);
        assert_eq!(std::fs::read(&target).unwrap(), b"older-build");
        // 快照是一次性消耗品：退回来以后它就不再是「上一版」了
        assert!(list_snapshots_at(&root).is_empty());
        assert_eq!(take_notice_at(&root).unwrap().kind, "downgraded");
        // 刚退掉的那一版被「钉住」：自动更新不许再把它装回来
        assert_eq!(read_pin_at(&root).unwrap().version, "0.1.60");
        assert!(pinned_at(&root, "v0.1.60"));
        // 退版本身不该再留一份「上一版」快照（否则会在两版之间来回横跳）
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn confirm_boot_snapshots_previous_for_deferred_update() {
        let root = tmpdir("snap-deferred");
        std::fs::write(root.join("AiBOX.exe"), b"new").unwrap();
        std::fs::write(root.join("AiBOX.exe.old"), b"prev").unwrap();
        let pending = json!({
            "version": "0.1.58",
            "target": root.join("AiBOX.exe").to_string_lossy(),
            "old": root.join("AiBOX.exe.old").to_string_lossy(),
            "staged": root.join("0.1.58/AiBOX.exe").to_string_lossy(),
            "previousVersion": "0.1.57",
            "deferred": true,
            "appliedAtMs": 1,
            "confirmedAtMs": Value::Null,
        });
        fsops::write_json_atomic(&pending_path(&root), &pending).unwrap();
        confirm_boot_at(&root, "0.1.58");
        let snap = latest_snapshot_at(&root).unwrap();
        assert_eq!(snap.version, "0.1.57");
        assert_eq!(std::fs::read(&snap.path).unwrap(), b"prev");
        assert!(!root.join("AiBOX.exe.old").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn try_downgrade_refuses_without_snapshot_or_while_handoff_pending() {
        let root = tmpdir("down-refuse");
        let err = try_downgrade_at(&root, "0.1.58").unwrap_err();
        assert_eq!(err.code, "SELFUPDATE_NO_SNAPSHOT");
        // 有快照但版本不比当前旧 → 同样拒绝（绝不是「降级通道」的漏洞）
        let f = root.join("build");
        std::fs::write(&f, b"x").unwrap();
        let _ = snapshot_previous_at(&root, "0.1.58", &f, "0.1.59");
        let err = try_downgrade_at(&root, "0.1.58").unwrap_err();
        assert_eq!(err.code, "SELFUPDATE_NO_SNAPSHOT");
        // 已有交接在跑 → BUSY（避免两次替换叠在一起）
        let pending_plan = plan_in(&root, "0.1.60", b"x");
        write_plan_at(&root, &pending_plan).unwrap();
        let err = try_downgrade_at(&root, "0.1.58").unwrap_err();
        assert_eq!(err.code, "SELFUPDATE_BUSY");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pin_blocks_automatic_idle_apply_but_not_the_pin_itself() {
        let root = tmpdir("pin-idle");
        stage_ready(&root, "9.9.9", 1_000);
        write_pin_at(&root, "v9.9.9").unwrap();
        let now = 1_000 + IDLE_STAGED_GRACE_MS + 1;
        let out = idle_ready_at(
            &root,
            "9.9.8",
            selfupdate::AutoMode::Install,
            false,
            IDLE_HIDDEN_SECS,
            false,
            now,
        );
        assert_eq!(
            out.unwrap_err(),
            IdleSkip::Pinned,
            "用户刚退掉的版本不许被静默装回来"
        );
        // 别的版本不受影响（钉住的只是那一版）
        assert!(!pinned_at(&root, "9.9.10"));
        clear_pin_at(&root);
        assert!(idle_ready_at(
            &root,
            "9.9.8",
            selfupdate::AutoMode::Install,
            false,
            IDLE_HIDDEN_SECS,
            false,
            now,
        )
        .is_ok());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn successful_update_clears_the_pin_of_the_rolled_back_version() {
        let root = tmpdir("pin-clear");
        write_pin_at(&root, "0.1.59").unwrap();
        let plan = ready(&root);
        let mut host = FakeHost::new();
        let out = run_helper_with(&plan, &root, &mut host);
        assert!(out.verified);
        assert!(read_pin_at(&root).is_none(), "升级到新版后钉住记录就该消失");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn downgrade_downgrades_auto_install_to_download_only() {
        // 旧版不认 pin，但它认 settings.json → 退版时必须顺手把档位降下来
        let root = tmpdir("pin-quiet");
        let settings = root.join("settings.json");
        std::fs::write(&settings, r#"{"update":{"auto":"install"},"anonymousId":"x"}"#).unwrap();
        assert!(pin_and_quiet_auto_at(&root, &settings, "0.1.59"));
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(v.pointer("/update/auto").unwrap().as_str(), Some("download"));
        assert_eq!(v.get("anonymousId").unwrap().as_str(), Some("x"), "别的设置不许动");
        assert_eq!(read_pin_at(&root).unwrap().version, "0.1.59");
        // 已经是 download / off → 不再动它（returns false，值也不变）
        assert!(!pin_and_quiet_auto_at(&root, &settings, "0.1.59"));
        std::fs::write(&settings, r#"{"update":{"auto":"off"}}"#).unwrap();
        assert!(!pin_and_quiet_auto_at(&root, &settings, "0.1.60"));
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(v.pointer("/update/auto").unwrap().as_str(), Some("off"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 退回**比提示功能更老的**版本 → 不写提示（老版本会把它显示成「安装失败」= 假报），
    /// 但 pin / 快照消耗 / 设置降档照旧（那些老版本不认识也无害）。
    #[test]
    fn downgrade_to_version_without_the_notice_writes_no_notice() {
        let root = tmpdir("downgrade-old-notice");
        let target = root.join("AiBOX.exe");
        std::fs::write(&target, b"current").unwrap();
        let f = root.join("older");
        std::fs::write(&f, b"older-build").unwrap();
        let snap = snapshot_previous_at(&root, "0.1.58", &f, "0.1.59").unwrap();
        let plan = downgrade_plan_for(&snap, &target, "0.1.59", 1_800_000_000_000).unwrap();
        let mut host = FakeHost::new();
        host.boot_version = "0.1.58".into();
        let out = run_helper_with(&plan, &root, &mut host);
        assert!(out.verified, "0.1.58 起得来就算成功");
        assert!(
            take_notice_at(&root).is_none(),
            "退到不认这个提示的老版本时不许写（否则界面会说成「安装失败」= 假报）"
        );
        assert_eq!(read_pin_at(&root).unwrap().version, "0.1.59", "pin 照写（老版本不认识也无害）");
        assert!(list_snapshots_at(&root).is_empty(), "快照照样消耗掉");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pin_round_trips_and_tolerates_v_prefix() {
        let root = tmpdir("pin-rt");
        write_pin_at(&root, "0.1.59").unwrap();
        let pin = read_pin_at(&root).unwrap();
        assert_eq!(pin.version, "0.1.59");
        assert!(pinned_at(&root, "v0.1.59"));
        assert!(!pinned_at(&root, "0.1.60"));
        clear_pin_at(&root);
        assert!(read_pin_at(&root).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
