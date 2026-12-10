//! 空闲静默升级的看门狗（Rust 侧每 30 秒看一次）。
//!
//! ## 为什么搬到这里
//!
//! 原来这套判定住在前端 `useIdleApply` 的 `setInterval` 里，靠 `document.visibilityState`
//! 区分「窗口可见 / 藏在托盘」。真机实测（2026-12-10，v0.1.51 → v0.1.52）：**藏进托盘
//! 等了 30 分钟也没触发** —— WebView 的定时器在窗口隐藏后被系统节流甚至冻结，
//! 判定根本没机会跑。而「常驻托盘的用户几个月不点退出」正是这条路径存在的理由，
//! 所以前提必须是「不依赖 WebView 是否在跑」。
//!
//! 判据因此搬到 Rust：
//! - 窗口可见性 → `WebviewWindow::is_visible()`（壳自己知道，不需要前端上报）
//! - 用户是否在动 → **系统级**输入空闲时间（macOS `CGEventSourceSecondsSinceLastEventType`，
//!   Windows `GetLastInputInfo`）。比前端的 `pointerdown/keydown` 更准：用户在**别的**窗口
//!   打字也算「在用电脑」，此时绝不能把 AiBOX 抽走重启。
//!
//! 取不到系统空闲时间（Linux 等）→ `None` → **不升级**：宁可不换，也不要打断用户。
//!
//! 判定本身是纯函数（`aibox_core::applyupdate::idle_ready_at`），有单测；这里只做计时与执行。

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::Manager;

/// 检查周期：30 秒（判定本身很便宜；30s 也保证命中后 5 分钟内一定动手）。
const TICK: Duration = Duration::from_secs(30);

static STARTED: AtomicBool = AtomicBool::new(false);

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 起一个后台线程盯着「什么时候可以悄悄换版本」。重复调用只生效一次。
pub fn spawn_watch(app: tauri::AppHandle) {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || loop {
        std::thread::sleep(TICK);

        let Some(idle_secs) = aibox_core::applyupdate::system_idle_secs() else {
            // 平台拿不到空闲时间：这条路径不启用，绝不猜。
            continue;
        };
        let root = aibox_core::selfupdate::staging_root();
        let current = env!("CARGO_PKG_VERSION");
        let visible = app
            .get_webview_window("main")
            .and_then(|w| w.is_visible().ok())
            // 拿不到就当「可见」（更保守：要求 30 分钟空闲而不是 5 分钟）
            .unwrap_or(true);
        let busy = !crate::state::jobs().is_empty();

        let ready = aibox_core::applyupdate::idle_ready_at(
            &root,
            current,
            aibox_core::selfupdate::auto(),
            visible,
            idle_secs,
            busy,
            now_ms(),
        );
        let Ok(staged) = ready else {
            continue; // 拒绝理由只用于诊断，不写日志（30s 一条会刷屏）
        };

        let _ = aibox_core::tasklog::append(
            "aibox",
            "selfupdate",
            &format!(
                "idle watch: quiet {idle_secs}s (visible={visible}) -> apply {}",
                staged.version
            ),
        );
        if aibox_core::applyupdate::try_idle_apply_at(&root, current) {
            // 帮助进程正等我们退出；留一点时间让日志落盘
            std::thread::sleep(Duration::from_millis(400));
            let handle = app.clone();
            std::thread::spawn(move || handle.exit(0));
            return;
        }
    });
}
