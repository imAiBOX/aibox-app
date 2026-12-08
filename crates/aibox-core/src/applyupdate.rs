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
//! | `apply.json` | App | 本次替换的**完整计划**（目标、暂存产物、摘要、父进程 pid） |
//! | `pending.json` | 帮助进程 | 已替换、等待新版本「启动成功」证据 |
//! | `boot-ok.json` | 新版本 App | 启动约 8s 后写：`{version, atMs, pid}` —— 唯一的启动成功证据 |
//! | `rollback.json` → `notice.json` | 帮助进程 | 回滚发生（给用户看的一句话） |
//! | `blocked.json` | 帮助进程 | 该版本替换/启动失败过 → 不再自动重试（手动可重试） |
//!
//! ## 回滚判据（不依赖「坏版本自己报告失败」）
//!
//! 坏版本可能**根本起不来**，因此判据由**帮助进程**掌握：
//! 替换并启动新版本后，在 [`BOOT_OK_TIMEOUT_MS`] 内必须看到 `boot-ok.json`（版本匹配 + 时间戳晚于本次启动）。
//! 看不到 → 杀掉刚起的进程 → 用 `<target>.old` 换回 → 重启旧版本 → 标记该版本 blocked。
//!
//! ## 不做的（本阶段明确边界）
//!
//! - 不做「退出时静默安装」（会让托盘常驻程序在用户退出后又自己冒出来）；改为
//!   `update.auto=install` 时**下次启动先装后进**（用户看到的就是新界面），或用户点「重启并更新」。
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

pub const APPLY_FILE: &str = "apply.json";
pub const PENDING_FILE: &str = "pending.json";
pub const BOOT_OK_FILE: &str = "boot-ok.json";
pub const ROLLBACK_FILE: &str = "rollback.json";
pub const NOTICE_FILE: &str = "notice.json";
pub const BLOCKED_FILE: &str = "blocked.json";
pub const HELPER_DIR: &str = "helper";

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

/// 当前时间（epoch ms；复用 registry 的时钟，行为一致）。
fn now_ms() -> u64 {
    crate::registry::now_ms() as u64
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
    if !staged.is_file() {
        return Err(CoreError::new(
            "SELFUPDATE_MISSING_STAGED",
            format!("staged dmg missing: {}", staged.display()),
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
    std::fs::create_dir_all(&mount).map_err(|e| {
        CoreError::new("SELFUPDATE_IO", format!("mkdir {}: {e}", mount.display()))
    })?;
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
            format!("hdiutil attach failed: {}", String::from_utf8_lossy(&attach.stderr).trim()),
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
                format!("ditto failed: {}", String::from_utf8_lossy(&ditto.stderr).trim()),
            ));
        }
        remove_any(old)?;
        std::fs::rename(target, old).map_err(|e| {
            CoreError::new(
                "SELFUPDATE_RENAME_OLD",
                format!("rename bundle {} -> {}: {e}", target.display(), old.display()),
            )
        })?;
        if let Err(e) = std::fs::rename(&new, target) {
            let _ = std::fs::rename(old, target);
            return Err(CoreError::new(
                "SELFUPDATE_RENAME_NEW",
                format!("rename bundle {} -> {}: {e}", new.display(), target.display()),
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
    #[cfg(target_os = "macos")]
    {
        use std::process::Command;
        // bundle → `open`；裸二进制（非 bundle 安装）→ 直接 exec
        let child = if target.extension().and_then(|e| e.to_str()) == Some("app") {
            Command::new("open").arg("-n").arg(target).spawn()
        } else {
            Command::new(target).spawn()
        };
        return child
            .map(|c| c.id())
            .map_err(|e| CoreError::new("SELFUPDATE_LAUNCH", format!("launch: {e}")));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut cmd = std::process::Command::new(target);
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
        launch_detached(Path::new(&plan.target))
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
    let staged = Path::new(&plan.staged);
    let digest_ok = fsops::sha256_file_pinned(staged)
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
        "appliedAtMs": host.now_ms(),
        "confirmedAtMs": Value::Null,
    });
    let _ = fsops::write_json_atomic(&pending_path(root), &pending);

    // ⑥ 启动新版本 + 等启动证据
    let pid = match host.launch(plan) {
        Ok(pid) => pid,
        Err(e) => {
            out.detail = format!("launch failed after swap [{}]: {}", e.code, e.human);
            host.log(&out.detail);
            return rollback(plan, root, host, &out, "new build could not start", pid_none());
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
        return rollback(plan, root, host, &out, "new build did not confirm startup", pid);
    }

    // ⑦ 确认：pending 打勾、删备份与暂存、留日志
    let confirmed = json!({
        "version": plan.version,
        "target": plan.target,
        "old": plan.old,
        "appliedAtMs": launched_at,
        "confirmedAtMs": host.now_ms(),
    });
    let _ = fsops::write_json_atomic(&pending_path(root), &confirmed);
    let _ = std::fs::remove_file(apply_path(root));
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
            kind: "rollback".into(),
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
    let plan = plan_for(root, staged, exe)?;
    let plan_path = apply_path(root);
    write_plan_at(root, &plan)?;
    if let Err(e) = spawn_helper_at(root, exe, &plan_path) {
        let _ = std::fs::remove_file(&plan_path);
        return Err(e);
    }
    Ok(plan)
}

/// `update.auto=install` 时在**启动最开头**尝试交接：有更新版本已暂存 → 拉起帮助进程并
/// 返回 `true`（调用方立刻退出，让帮助进程换文件后重启）。返回 `false` = 本次不交接。
///
/// 拒绝条件（全部 fail-safe：宁可不更新，也不制造「开了就没了」）：
/// - 已有 `apply.json`（上次交接还没走完，不叠加）
/// - 档位不是 `install`
/// - 没有暂存 / 暂存不比当前新（绝不降级）
/// - 该版本被标记 blocked（上次替换或启动失败过）
pub fn try_auto_apply_at(root: &Path, current_version: &str) -> bool {
    if read_plan_at(root).is_some() {
        return false;
    }
    if selfupdate::auto() != selfupdate::AutoMode::Install {
        return false;
    }
    let Some(staged) = selfupdate::latest_staged_at(root) else {
        return false;
    };
    if !selfupdate::needs_staging(current_version, &staged.version) {
        return false;
    }
    if is_blocked(&read_blocked_at(root), &staged.version) {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    match handoff(root, &staged, &exe) {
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
        if pending.get("confirmedAtMs").map(|v| !v.is_null()).unwrap_or(false) {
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
        killed: Vec<u32>,
        logs: Vec<String>,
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
                killed: Vec::new(),
                logs: Vec::new(),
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
                    version: "9.9.9".into(),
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
        assert_eq!(std::fs::read(&plan.target).unwrap(), b"old-build", "必须换回旧版本");
        assert_eq!(host.killed, vec![4242], "起不来的新进程要被收掉");
        assert_eq!(host.launches.len(), 2, "回滚后要重启旧版本");
        let n = take_notice_at(&root).unwrap();
        assert_eq!(n.kind, "rollback");
        assert!(is_blocked(&read_blocked_at(&root), "9.9.9"), "失败版本要封禁");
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
        assert_eq!(std::fs::read(&plan.target).unwrap(), b"old-build", "安装文件不许动");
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
        assert_eq!(std::fs::read(&plan.target).unwrap(), b"old-build", "半途失败必须把旧文件换回来");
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
        assert!(read_boot_ok_at(&root).is_none(), "on_start 不许提前写启动证据");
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
        assert_eq!(swap_exe(&plan).unwrap_err().code, "SELFUPDATE_MISSING_STAGED");
        let mut plan = plan_in(&dir, "9.9.9", b"x");
        plan.target = dir.join("no-target").to_string_lossy().into_owned();
        assert_eq!(swap_exe(&plan).unwrap_err().code, "SELFUPDATE_MISSING_TARGET");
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
}
