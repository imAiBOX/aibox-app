//! 壳侧进程内状态：下载/安装 job 注册表、update_check 5min 缓存、托盘文案。

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Instant;

use aibox_core::update::UpdateInfo;

use crate::commands::SelfUpdateCheck;

use crate::tray::TrayUi;

/// 下载 job：取消标志（进度闭包里轮询；置位 → 中断下载，保留 .part 断点）。
#[derive(Clone)]
pub struct JobHandle {
    pub cancel: Arc<AtomicBool>,
}

static JOBS: LazyLock<Mutex<HashMap<String, JobHandle>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 锁（毒化时取内层继续，避免一处 panic 拖死全部 job）。
pub fn jobs() -> MutexGuard<'static, HashMap<String, JobHandle>> {
    JOBS.lock().unwrap_or_else(|p| p.into_inner())
}

/// 安装 job：取消标志（安装进程轮询；置位 → 杀掉安装进程并如实回报「已取消」）。
///
/// 为什么要有：前端「取消」只是停止编排，**后台安装进程可能还在跑**。
/// 没有这张表，用户点完取消马上重试 → 第二个安装器与第一个并发跑（互相覆盖文件）。
#[derive(Clone)]
pub struct ExecHandle {
    pub cancel: Arc<AtomicBool>,
}

static EXECS: LazyLock<Mutex<HashMap<String, ExecHandle>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 执行 job 表（锁；毒化时取内层继续）。
pub fn execs() -> MutexGuard<'static, HashMap<String, ExecHandle>> {
    EXECS.lock().unwrap_or_else(|p| p.into_inner())
}

/// update_check 5min 缓存。
static UPDATE_CACHE: LazyLock<Mutex<Option<(Instant, UpdateInfo)>>> =
    LazyLock::new(|| Mutex::new(None));

pub fn update_cache() -> MutexGuard<'static, Option<(Instant, UpdateInfo)>> {
    UPDATE_CACHE.lock().unwrap_or_else(|p| p.into_inner())
}

/// 自动更新检查 5min 缓存（`selfupdate_check`；与黄条缓存分开：两者载荷不同）。
static SELFUPDATE_CACHE: LazyLock<Mutex<Option<(Instant, SelfUpdateCheck)>>> =
    LazyLock::new(|| Mutex::new(None));

pub fn selfupdate_cache() -> MutexGuard<'static, Option<(Instant, SelfUpdateCheck)>> {
    SELFUPDATE_CACHE.lock().unwrap_or_else(|p| p.into_inner())
}

/// 托盘文案状态（前端 tray_sync 下发；首项动作在点击时读取）。
static TRAY_UI: LazyLock<Mutex<TrayUi>> = LazyLock::new(|| Mutex::new(TrayUi::default()));

pub fn tray_ui() -> MutexGuard<'static, TrayUi> {
    TRAY_UI.lock().unwrap_or_else(|p| p.into_inner())
}
