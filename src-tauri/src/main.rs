#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! AiBOX 壳（全量 command + 事件 + 插件注册）。
//!
//! 业务编排在 TS 侧；Rust 只做稳定原语的薄封装（`aibox-core` 可脱离 Tauri 单测）。
//! tauri-plugin-updater 不装（黄条方案：只做 `update_check`）。

mod autostart;
mod commands;
mod error;
mod idle;
mod state;
mod tray;

/// 启动前清掉本应用的 Cocoa savedState（best-effort，失败不阻断启动）。
/// 标识符与 `tauri.conf.json` 的 `identifier` 同步维护。
#[cfg(target_os = "macos")]
fn clear_macos_saved_state() {
    const IDENTIFIER: &str = "im.aibox.app";
    let p = aibox_core::paths::home_dir()
        .join("Library/Saved Application State")
        .join(format!("{IDENTIFIER}.savedState"));
    if !p.exists() {
        return;
    }
    // 正常是目录；个别状态下可能是残留文件，两种都清
    if std::fs::remove_dir_all(&p).is_err() {
        let _ = std::fs::remove_file(&p);
    }
}

fn main() {
    // ── 本体更新帮助进程（阶段 2）───────────────────────────────────
    // 必须**最先**处理：此时不进 Tauri、不建窗口，只做「等父进程退出 → 替换自身 →
    // 重启 → 校验启动证据 → 必要时回滚」。详见 `aibox_core::applyupdate`。
    let argv: Vec<String> = std::env::args().collect();
    if argv
        .iter()
        .any(|a| a == aibox_core::applyupdate::HELPER_FLAG)
    {
        if let Some(idx) = argv
            .iter()
            .position(|a| a == aibox_core::applyupdate::HELPER_FLAG)
        {
            if let Some(plan) = argv.get(idx + 1) {
                let out = aibox_core::applyupdate::run_helper(std::path::Path::new(plan));
                // 没控制台可打印（windows_subsystem="windows"）→ 结果靠任务日志
                let _ = aibox_core::tasklog::append(
                    "aibox",
                    "selfupdate",
                    &format!(
                        "helper done: applied={} verified={} rolled_back={} ({})",
                        out.applied, out.verified, out.rolled_back, out.detail
                    ),
                );
            }
        }
        std::process::exit(0);
    }

    // ── 崩溃环路自愈：退出式静默更新换上的新版本，连续两次都没能写启动证据 → 换回上一版
    // （换文件还是交给帮助进程：自己正在运行的文件盖不了；换完它会重启上一版）
    let boot_root = aibox_core::applyupdate::root_dir();
    let running_version = env!("CARGO_PKG_VERSION");
    if aibox_core::applyupdate::guard_start_at(&boot_root, running_version)
        && aibox_core::applyupdate::handoff_restore_at(&boot_root, running_version)
    {
        std::process::exit(0);
    }

    // ── 更新交接：档位=自动安装 + 已有暂存的新版本 → 先换再进 ────────
    // 常规路径其实是「退出时静默更新」（`app_quit`），这里只是兜底：上次退出没走完
    // （强杀 / 断电 / 关机）或者关闭时还在装应用。用户看到的同样是「打开就是新版」。
    if aibox_core::applyupdate::try_auto_apply_at(&boot_root, running_version) {
        std::process::exit(0);
    }

    // 启动证据 + 上次更新残留清理（帮助进程靠 `boot-ok.json` 判定新版本起没起来）
    aibox_core::applyupdate::on_start_at(&boot_root, running_version, std::process::id());
    // 延迟写启动证据：太早写等于「窗口还没出来就算成功」，坏版本崩在初始化就蒙混过关
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(
            aibox_core::applyupdate::BOOT_OK_DELAY_MS,
        ));
        let _ = aibox_core::applyupdate::write_boot_ok_at(
            &boot_root,
            running_version,
            std::process::id(),
        );
        // 退出式静默更新的收尾：确认这版起得来 → 删旧备份、清 pending
        aibox_core::applyupdate::confirm_boot_at(&boot_root, running_version);
    });

    // macOS「Saved Application State」自愈（2026-12-03 批4 实锤：损坏的
    // `~/Library/Saved Application State/im.aibox.app.savedState` 会让重启后**永远没有窗口**，
    // 唯一恢复法是手动 rm 它）。
    // 裁决：本产品不用 Cocoa 窗口状态恢复（没有 tauri-plugin-window-state，
    // 窗口每次按 tauri.conf 居中 + 默认尺寸新建；关窗 = 隐藏到托盘），
    // 每次启动前丢弃 savedState → 已中招的机器自动痊愈，代价只是
    // 「重开时恢复上次窗口位置」（本来就没做）。放在 main 最前 = 早于 NSApplication 启动序列，
    // Cocoa 还来不及读它。
    #[cfg(target_os = "macos")]
    clear_macos_saved_state();

    // 下载取消走 panic 短路（见 commands::download_start）：静默该标记的 panic
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let msg = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        if msg.contains("aibox-download-cancelled") {
            return;
        }
        default_hook(info);
    }));

    // 空闲静默升级换完文件后的重启：带 `--aibox-silent` → **不弹主窗口**，只留托盘。
    // 真机实测（v0.1.52）：只在 `setup` 里 hide 不够 —— Tauri 随后仍会把窗口显示出来，
    // 所以 `Ready` 里再藏一次（`Ready` 一定晚于「窗口已创建」）。
    let silent_boot = argv
        .iter()
        .any(|a| a == aibox_core::applyupdate::SILENT_FLAG);

    tauri::Builder::default()
        // SQLite（断点续装）：只注册，表结构与读写在 TS 侧
        .plugin(tauri_plugin_sql::Builder::default().build())
        .plugin(tauri_plugin_opener::init())
        // 系统通知：托盘常驻时也能把「有升级 / 有上新」推到桌面通知中心
        // （窗口关着时用户在界面上看不到任何提示 → 必须有系统通知这一层）
        .plugin(tauri_plugin_notification::init())
        // 开机自启（官方插件；Windows = HKCU Run 键，免提权）
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        // 窗口 X = 隐藏到托盘（不退出）；退出只走托盘菜单
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            // 系统与注册表
            commands::scan_system,
            commands::registry_index,
            commands::registry_app,
            // 网络（net 层）
            commands::reveal_dir,
            commands::path_exists,
            commands::net_region,
            commands::net_region_set,
            commands::net_use_system_proxy_get,
            commands::net_use_system_proxy_set,
            // UI 偏好（语言进 settings.json → 跟着备份/诊断走）
            commands::ui_lang_get,
            commands::ui_lang_set,
            commands::ui_lang_system,
            commands::net_probe,
            commands::netdoctor_run,
            // 执行任务（EXECUTE 四阶段）
            commands::download_start,
            commands::download_cancel,
            commands::verify_sha256,
            commands::verify_gz_inner_sha256,
            commands::exec_install,
            commands::exec_cancel,
            commands::probe_run,
            commands::app_signature,
            // CONFIG / VERIFY
            commands::config_write,
            commands::verify_send,
            // 诊断与更新
            commands::save_plan,
            commands::diag_export,
            commands::update_check,
            // 本体自动更新（阶段 1：安全下载 + 校验 + 暂存）
            commands::selfupdate_status,
            commands::selfupdate_auto_set,
            commands::selfupdate_check,
            commands::selfupdate_stage,
            commands::selfupdate_apply,
            commands::selfupdate_rollback,
            commands::selfupdate_idle_apply,
            commands::selfupdate_notice,
            commands::selfupdate_source_set,
            // 邀请码 / 激活码（本地闸门；写操作入口在 commands::require_license）
            commands::license_state,
            commands::license_activate,
            commands::license_restore,
            commands::license_refresh,
            commands::license_gate_refresh,
            // 线上购买（aipay.im；未激活页的第三条路）
            commands::license_purchase_config,
            commands::license_purchase_start,
            commands::license_order_status,
            commands::license_adopt_token,
            // 匿名使用遥测（默认开，可一键关；只发设备画像 + 事件类型）
            commands::telemetry_status,
            commands::telemetry_enabled_set,
            commands::telemetry_install_id_reset,
            commands::locales_load,
            // 任务日志（「查看日志」面板 = 磁盘日志真源）
            commands::task_log_read,
            // 旧版统计 IPC 兼容（无 I/O）
            commands::stats_fetch,
            commands::track_install,
            // 托盘 / 自启 / 应用更新
            commands::check_app_updates,
            commands::install_record,
            // MANAGE 维护模式
            commands::manage_backup,
            commands::manage_backup_list,
            commands::manage_preserved_list,
            commands::manage_preserved_reveal,
            commands::manage_remove,
            commands::manage_restore,
            commands::manage_restore_preview,
            commands::manage_manifest_list,
            commands::tray_sync,
            commands::app_quit,
            commands::board_cache_get,
            commands::board_cache_set,
            commands::autostart_get,
            commands::autostart_set,
            // 后台预下载（空闲资源榨干）
            commands::prefetch_start,
            commands::prefetch_get,
            commands::prefetch_set,
            // 保留
            commands::channel_types,
        ])
        .setup(move |app| {
            // 窗口在配置里就是 `visible: false`（见 `tauri.conf.json`）：
            // 真机实测过两轮，「创建出来再 hide」压不住 —— setup 里 hide 之后 Tauri 仍会
            // 把窗口显示出来，Ready 里再 hide 一次也不行（带 `--aibox-silent` 的进程
            // 最终 still frontmost）。所以反过来：创建即不可见，**非静默启动才显示**。
            //
            // 只有「空闲静默升级换完文件后的重启」才带 `--aibox-silent`：那时是我们
            // 趁用户不用时换成新版，再把窗口推到他脸上就是打扰。
            let win = tauri::Manager::get_webview_window(app, "main");
            if !silent_boot {
                if let Some(w) = win.as_ref() {
                    // 显示失败也不能吞掉：窗口不出现 = 用户以为没启动
                    if let Err(e) = w.show() {
                        eprintln!("[aibox] main window show failed: {e}");
                        let _ = aibox_core::tasklog::append(
                            "aibox",
                            "boot",
                            &format!("main window show failed: {e}"),
                        );
                    }
                    let _ = w.set_focus();
                }
            }
            let _ = aibox_core::tasklog::append(
                "aibox",
                "boot",
                &format!(
                    "setup: silent={silent_boot} window={} visible={:?}",
                    win.is_some(),
                    win.as_ref().and_then(|w| w.is_visible().ok())
                ),
            );
            // 托盘/自启失败不阻塞启动（仅记日志；自启失败可在设置页重试）
            if let Err(e) = tray::init(app.handle()) {
                eprintln!("[aibox] tray init failed: {e}");
            }
            autostart::ensure_default(app.handle());
            // 匿名遥测后台循环：30s 后发 start，之后每 6h 看一眼该不该发 daily（24h 闸门在内部）。
            // 全程后台线程 + 失败静默：绝不阻塞启动、绝不在界面上制造噪音。
            aibox_core::telemetry::spawn_background();
            // 空闲静默升级看门狗（Rust 侧 30s 循环，不依赖 WebView 定时器）
            idle::spawn_watch(app.handle().clone());
            // 邀请码静默校验：20s 后跑一次（最多 7 天一次），**绝不阻塞首屏**；
            // 断网/失败静默，只有服务端明确回 revoked 才降级为只读。
            aibox_core::license::spawn_verify();
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building AiBOX")
        .run(move |app, event| match event {
            // 兜底：窗口创建时机若晚于 `setup`，这里按同一口径再定一次可见性。
            tauri::RunEvent::Ready => {
                if let Some(w) = tauri::Manager::get_webview_window(app, "main") {
                    if silent_boot {
                        let _ = w.hide();
                        // 光藏窗口不够：真机实测（v0.1.53 built 2026-12-10）静默重启后
                        // `lsappinfo front` 仍是 AiBOX —— 用户在别的软件打字会被抢走前台。
                        // `hide()`（macOS = Cmd+H）把整个 App 隐掉并把焦点还给上一个 App。
                        #[cfg(target_os = "macos")]
                        let _ = app.hide();
                    } else if !w.is_visible().unwrap_or(false) {
                        let _ = w.show();
                    }
                    let _ = aibox_core::tasklog::append(
                        "aibox",
                        "boot",
                        &format!(
                            "ready: silent={silent_boot} visible={:?}",
                            w.is_visible().ok()
                        ),
                    );
                }
            }
            // **应用被系统重新唤起**（macOS dock 点击 / 再次双击 exe）→ 把主窗口叫出来。
            // 常驻托盘的应用窗口是藏着的：用户点了却什么都没看到 = 白点了一次。
            // Reopen 只在 macOS 存在（dock 点击）→ 用 cfg 隔离，其他平台编译不受影响
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => tray::show_main(app),
            // 窗口拿到焦点（任务栏点图标等）→ 确保它是可见的
            tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::Focused(true),
                ..
            } if label == "main" => tray::show_main(app),
            _ => {}
        });
}
