//! 全量 command 实现（签名冻结）。
//!
//! 薄封装原则：参数解组 → `aibox-core` 原语（可单测）→ 结果/事件。
//! 重活一律 `spawn_blocking`（async command 内不得阻塞 async runtime）。

use std::panic::AssertUnwindSafe;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};

use aibox_core::appsig;
use aibox_core::config::{self, ConfigWriteInput, ConfigWriteResult};
use aibox_core::diagzip;
use aibox_core::download::{self, DownloadSpec};
use aibox_core::exec::{self, ExecKind, ExecSpec};
use aibox_core::license;
use aibox_core::manage::{self, BackupOutcome, ManifestEntry, RemoveOutcome};
use aibox_core::manage_policy::MaintenancePolicy;
use aibox_core::matrix::{self, ProbeTarget};
use aibox_core::prefetch::{self, PrefetchStatus};
use aibox_core::probe::{self, ProbeSpec};
use aibox_core::restore::{self, BackupRecord, RestoreOutcome, RestorePlan};
use aibox_core::scan::{self, ScanReport};
use aibox_core::selfupdate;
use aibox_core::telemetry;
use aibox_core::update::{self, UpdateInfo};
use aibox_core::verify_send::{self, VerifyInput, VerifyResult};
use aibox_core::{paths, registry};
use aibox_core::{CoreError, CoreResult};

use crate::error::CommandError;
use crate::state::{self, JobHandle};

type Cmd<T> = Result<T, CommandError>;

/// 把 core 的同步原语丢进阻塞线程池。
async fn blocking<T, F>(f: F) -> Cmd<T>
where
    T: Send + 'static,
    F: FnOnce() -> CoreResult<T> + Send + 'static,
{
    let inner = tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| CommandError::new("INTERNAL", format!("background task failed: {e}")))?;
    inner.map_err(CommandError::from)
}

// ── 系统与注册表 ─────────────────────────────────────────────────────

#[tauri::command]
pub async fn scan_system() -> Cmd<ScanReport> {
    blocking(|| Ok(scan::scan_system())).await
}

#[tauri::command]
pub async fn registry_index(force: Option<bool>) -> Cmd<Value> {
    let (mut doc, src) = blocking(move || registry::fetch_index(force.unwrap_or(false))).await?;
    if src == "snapshot" {
        // 网络+缓存全挂 → 构建时嵌入快照兑底；标记给前端渲染「离线目录（快照）」徽章
        doc["offlineSnapshot"] = json!(true);
    }
    enrich_installed(&mut doc);
    Ok(doc)
}

/// 给 index.apps[] 注入 installedVersion（来自 ~/.aibox/install-manifest.json，尽力而为）。
fn enrich_installed(doc: &mut Value) {
    let manifest = std::fs::read_to_string(paths::install_manifest_file())
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let Some(manifest) = manifest else {
        return;
    };
    let Some(apps) = doc.get_mut("apps").and_then(|a| a.as_array_mut()) else {
        return;
    };
    for app in apps.iter_mut() {
        let Some(id) = app.get("id").and_then(|i| i.as_str()) else {
            continue;
        };
        let version = manifest
            .get("apps")
            .and_then(|a| a.as_array())
            .and_then(|arr| {
                arr.iter()
                    .find(|x| x.get("id").and_then(|i| i.as_str()) == Some(id))
                    .and_then(|x| x.get("version"))
                    .and_then(|v| v.as_str())
                    .map(String::from)
            })
            .or_else(|| {
                manifest
                    .get(id)
                    .and_then(|x| x.get("version"))
                    .and_then(|v| v.as_str())
                    .map(String::from)
            });
        if let Some(v) = version {
            app["installedVersion"] = json!(v);
        }
    }
}

#[tauri::command]
pub async fn registry_app(id: String) -> Cmd<Value> {
    let (doc, _) = blocking(move || registry::fetch_app(&id, false)).await?;
    Ok(doc)
}

// ── 打开目录（让用户看见「东西装到哪了」）─────────────────────────────

/// 打开一个目录（系统默认文件管理器）。路径里的 `~` 会展开。
///
/// **为什么需要**：装完后小白最想知道「装到哪了、怎么打开」。
/// 旧版完成页只列名字+版本，什么都不说 → 用户自己去网上搜「XXX 怎么启动」。
/// 这里给出**真实可点的入口**：点一下就打开那个文件夹。
///
/// 安全：
/// - 只开目录（不执行任何东西）；路径来自 registry 声明或安装前缀；
/// - **只允许打开 home 之内的目录**（审计 P2-6）：前端传什么就开什么 = 前端被注入 /
///   被改就能让系统打开任意目录（快捷方式、网络位置 → 信息泄露 / 钓鱼）。
///   Rust 侧兜底：展开 `~` → canonicalize（解析软链）→ 必须落在 canonical home 之内，
///   否则 `REVEAL_FORBIDDEN`。
/// 路径是否存在（升级后自检用：只回答是/否，不读内容、不打开任何东西）。
///
/// 为什么需要它：升级是「删目录 + 重新解包」，最坏情况是数据目录被删掉而用户不知道。
/// 自检卡要能说「你声明的 3 个数据目录都还在」，而不是让用户自己去 Finder 里数。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PathStatus {
    pub path: String,
    pub exists: bool,
}

#[tauri::command]
pub async fn path_exists(paths: Vec<String>) -> Cmd<Vec<PathStatus>> {
    blocking(move || {
        Ok(paths
            .into_iter()
            .map(|raw| {
                let expanded = paths::expand(&raw);
                PathStatus {
                    path: raw,
                    exists: expanded.exists(),
                }
            })
            .collect())
    })
    .await
}

#[tauri::command]
pub async fn reveal_dir(path: String) -> Cmd<()> {
    let p = paths::expand(&path);
    // 解析软链后的真实路径（不解析就挡不住「home 里的软链指向别处」）
    let real = std::fs::canonicalize(&p).map_err(|e| {
        CommandError::new(
            "REVEAL_NOT_FOUND",
            format!("not a directory: {} ({e})", p.display()),
        )
    })?;
    // 必须落在 home 之内（两边都 canonicalize → Windows 的 `\\?\` 前缀一致 → 可直接比）
    //（**先判范围再判类型**：范围外的路径一律报「不允许」，不泄露它的细节）
    if !paths::is_within_home(&p, &paths::home_dir()) {
        return Err(CommandError::new(
            "REVEAL_FORBIDDEN",
            format!(
                "{} is outside the home directory; refusing to open it",
                p.display()
            ),
        ));
    }
    if !real.is_dir() {
        return Err(CommandError::new(
            "REVEAL_NOT_FOUND",
            format!("not a directory: {}", p.display()),
        ));
    }
    // 用**展开后的原始路径**去打开（Windows 的 `\\?\` 前缀 explorer 处理不了）
    let dir = p.to_string_lossy().into_owned();
    let (prog, args): (&str, Vec<String>) = if cfg!(target_os = "windows") {
        ("explorer", vec![dir])
    } else if cfg!(target_os = "macos") {
        ("open", vec![dir])
    } else {
        ("xdg-open", vec![dir])
    };
    let mut cmd = std::process::Command::new(prog);
    cmd.args(&args);
    cmd.spawn()
        .map_err(|e| CommandError::new("REVEAL_FAILED", format!("open folder failed: {e}")))?;
    Ok(())
}

// ── 网络（net 层）─────────────────────────────────────────────────────

#[tauri::command]
pub async fn net_region() -> Cmd<aibox_net::RegionState> {
    blocking(|| Ok(aibox_core::region::region_state())).await
}

#[tauri::command]
pub async fn net_region_set(v: String) -> Cmd<()> {
    blocking(move || aibox_core::region::set_region(&v).map(|_| ())).await
}

/// UI 语言（`~/.aibox/settings.json` → `ui.lang`；未设置 → `None`）。
#[tauri::command]
pub fn ui_lang_get() -> Cmd<Option<String>> {
    Ok(aibox_core::uiprefs::ui_lang())
}

/// 写 UI 语言（合并写 + 回读校验；13 语种 id 之外 → `UI_LANG_BAD_VALUE`）。
#[tauri::command]
pub fn ui_lang_set(lang: String) -> Cmd<()> {
    aibox_core::uiprefs::set_ui_lang(&lang).map_err(CommandError::from)
}

/// 系统首选 UI 语言（原始串，如 `zh-CN` / `en-US`；读不到 → 空串）。
///
/// 前端在「用户没显式选过语言」时用它定首屏语言：WebView 的 `navigator.languages`
/// 是浏览器进程的语言（中文 Windows 上实测恒 `en-US`），不能当系统语言用。
#[tauri::command]
pub fn ui_lang_system() -> Cmd<String> {
    Ok(aibox_core::uiprefs::system_ui_locale())
}

/// net_probe 行（ProbeResult 超集：D4 同源测速表）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetProbeRow {
    pub resource: String,
    pub channel: String,
    pub name: String,
    pub url: String,
    pub ok: bool,
    pub ttfb_ms: u64,
    pub status: Option<u16>,
    pub error: Option<String>,
    pub rank: usize,
}

fn to_channel_targets(targets: &[ProbeTarget]) -> Vec<aibox_netdoctor::ChannelTarget> {
    targets
        .iter()
        .map(|t| aibox_netdoctor::ChannelTarget {
            resource: t.resource.clone(),
            channel: t.channel,
            name: t.name.clone(),
            url: t.url.clone(),
        })
        .collect()
}

#[tauri::command]
pub async fn net_probe() -> Cmd<Vec<NetProbeRow>> {
    blocking(|| {
        let targets = matrix::build_targets(false);
        let deps = aibox_netdoctor::DoctorDeps::default();
        let rows = aibox_netdoctor::probe_matrix(&to_channel_targets(&targets), &deps);
        Ok(rows
            .into_iter()
            .map(|r| NetProbeRow {
                resource: r.resource,
                channel: r.channel.as_str().to_string(),
                name: r.name,
                url: r.url,
                ok: r.ok,
                ttfb_ms: r.ttfb_ms,
                status: r.status,
                error: r.error,
                rank: r.rank,
            })
            .collect())
    })
    .await
}

/// netdoctor 报告 → DiagReport 形状（summary {en, zh-CN} / timestampMs / fixes 字符串数组）。
fn diag_report_to_contract(r: &aibox_netdoctor::DiagReport) -> Value {
    let items: Vec<Value> = r
        .items
        .iter()
        .map(|c| {
            json!({
                "item": c.item.as_str(),
                "status": c.status,
                "summary": { "en": c.summary.en, "zh-CN": c.summary.zh },
                // detail：内部是 JSON 对象；契约定为 string → 序列化后下发（TS 按 string 渲染）
                "detail": c.detail.to_string(),
                "timestampMs": c.timestamp_ms,
                "fixes": c.fixes.iter().map(|f| json!(f.level)).collect::<Vec<Value>>(),
            })
        })
        .collect();
    json!({
        "schema": r.schema,
        "generatedAtMs": r.generated_at_ms,
        "items": items,
    })
}

#[tauri::command]
pub async fn netdoctor_run(items: Option<Vec<String>>) -> Cmd<Value> {
    blocking(move || {
        let targets = matrix::build_targets(false);
        let deps = aibox_netdoctor::DoctorDeps::default();
        let report = aibox_netdoctor::run_names_with_matrix(
            items.as_deref(),
            &deps,
            &to_channel_targets(&targets),
        )
        .map_err(|e| CoreError::new("NETDOCTOR_FAIL", e))?;
        Ok(diag_report_to_contract(&report))
    })
    .await
}

// ── 执行任务（EXECUTE 四阶段；进度经事件）─────────────────────────────

/// 下载节流：≥100ms 或 ≥4MB 或完成时 emit 一次。
const EMIT_INTERVAL: Duration = Duration::from_millis(100);
const EMIT_BYTES: u64 = 4 * 1024 * 1024;

const CANCEL_PANIC: &str = "aibox-download-cancelled";

#[tauri::command]
pub async fn download_start(
    app: AppHandle,
    id: String,
    channels: Vec<Value>,
    sha256: String,
    // 校验方式："bytes"（默认）| "content"（gzip 内层内容摘要；源码归档用）
    hash_mode: Option<String>,
    dest_name: String,
    app_id: Option<String>,
    size_bytes: Option<u64>,
    skip_channels: Option<Vec<String>>,
) -> Cmd<String> {
    require_license().map_err(CommandError::from)?;
    if id.trim().is_empty() {
        return Err(CommandError::new(
            "DOWNLOAD_BAD_ID",
            "Download task id is empty",
        ));
    }
    // 提前校验通道与落点（快速失败，不进 job 表）
    let channel_urls = download::parse_channels(&channels).map_err(CommandError::from)?;
    download::dest_for(&dest_name).map_err(CommandError::from)?;
    let skip = match &skip_channels {
        Some(list) => download::parse_skip_channels(list).map_err(CommandError::from)?,
        None => Vec::new(),
    };

    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let mut jobs = state::jobs();
        if jobs.contains_key(&id) {
            return Err(CommandError::new(
                "DOWNLOAD_BUSY",
                format!("Download job already running: {id}"),
            ));
        }
        jobs.insert(
            id.clone(),
            JobHandle {
                cancel: cancel.clone(),
            },
        );
    }

    let job_id = id.clone();
    let log_app = app_id.unwrap_or_else(|| "aibox".to_string());
    let spec = DownloadSpec {
        channels: channel_urls,
        sha256,
        hash_mode: hash_mode.clone(),
        dest_name,
        size_bytes,
        skip_channels: skip.clone(),
        app_id: Some(log_app.clone()),
    };

    std::thread::spawn(move || {
        // 安装下载开跑前：取消在途后台预下载并等它退出（≤15s）——
        // 避免同一内容寻址文件 / `.part` 被并发写（预下载是 best-effort，让路安装）
        cancel_running_prefetch();
        let app_progress = app.clone();
        let app_log = app.clone();
        let cancel_flag = cancel.clone();
        let job_for_progress = job_id.clone();
        let log_app_progress = log_app.clone();
        let job_for_log = job_id.clone();

        // 任务日志：通道序 / 跳过源 / 期望大小 / sha 起点（dest = 内容寻址文件名）
        let sha_head: String = spec.sha256.chars().take(16).collect();
        let _ = aibox_core::tasklog::append(
            &log_app,
            &job_for_log,
            &format!(
                "download start: dest={} channels=[{}] skip=[{}] sizeBytes={} sha256={}…",
                download::content_name(&spec.dest_name, &spec.sha256),
                spec.channels
                    .iter()
                    .map(|c| c.channel.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
                spec.skip_channels
                    .iter()
                    .map(|c| c.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
                spec.size_bytes
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "unknown".into()),
                sha_head,
            ),
        );

        let mut last_emit = Instant::now()
            .checked_sub(EMIT_INTERVAL)
            .unwrap_or_else(Instant::now);
        let mut last_done: u64 = 0;
        let mut last_channel: Option<String> = None;

        let mut progress = |p: aibox_net::DownloadProgress| {
            if cancel_flag.load(Ordering::Relaxed) {
                panic!("{CANCEL_PANIC}");
            }
            let channel = p.channel.as_str().to_string();
            let channel_changed = last_channel.as_deref() != Some(channel.as_str());
            if channel_changed {
                if let Some(prev) = last_channel.replace(channel.clone()) {
                    // 换源原因：**不再写死**「download-fallback」——
                    // 网络层会把「本次是因为线路太慢被放弃」还是「线路真坏了」带上来，
                    // UI 据此给用户不同的人话提示（慢 → 继续等；坏 → 换网络/代理）。
                    // 原因缺失时回落旧值，保持向后兼容。
                    let reason = p
                        .switch_reason
                        .as_ref()
                        .map(|k| k.reason_code())
                        .unwrap_or("download-fallback");
                    let _ = app_progress.emit(
                        "channel_switched",
                        json!({"from": prev, "to": channel, "reason": reason}),
                    );
                    let _ = aibox_core::tasklog::append(
                        &log_app_progress,
                        &job_for_log,
                        &format!("channel switch: {prev} → {channel} (reason: {reason})"),
                    );
                }
            }
            let due = channel_changed
                || p.downloaded >= p.total
                || last_emit.elapsed() >= EMIT_INTERVAL
                || p.downloaded.saturating_sub(last_done) >= EMIT_BYTES;
            if due {
                let _ = app_progress.emit(
                    "download_progress",
                    json!({
                        "jobId": job_for_progress.as_str(),
                        "done": p.downloaded,
                        "total": p.total,
                        "channel": channel,
                    }),
                );
                last_emit = Instant::now();
                last_done = p.downloaded;
            }
        };

        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
            download::download_to_cache(&spec, &mut progress)
        }));

        let (note, terminal, fin) = match outcome {
            Ok(Ok(receipt)) => {
                let n = format!(
                    "download ok: {} bytes via {} ({})",
                    receipt.bytes,
                    receipt.channel.as_str(),
                    spec_log_name(&spec)
                );
                let t = format!("{n}, sha256={}", receipt.sha256);
                let f = json!({ "ok": true, "jobId": job_id, "bytes": receipt.bytes,
                                "channel": receipt.channel.as_str(), "sha256": receipt.sha256 });
                (n, t, f)
            }
            Ok(Err(e)) => {
                let n = format!("download failed [{}]: {}", e.code, e.human);
                let t = n.clone();
                // 带 human：界面要能显示「真实原因」（如「这个软件需要管理员权限」），
                // 只给 code 的话用户只能看到一句笼统的「安装失败」。
                let f = json!({ "ok": false, "jobId": job_id, "code": e.code, "human": e.human });
                (n, t, f)
            }
            Err(payload) => {
                let cancelled = payload
                    .downcast_ref::<&'static str>()
                    .map(|s| *s == CANCEL_PANIC)
                    .or_else(|| payload.downcast_ref::<String>().map(|s| s == CANCEL_PANIC))
                    .unwrap_or(false);
                let n = if cancelled {
                    "download cancelled (partial kept for resume)".to_string()
                } else {
                    "download panicked".to_string()
                };
                let t = n.clone();
                let code = if cancelled { "USER_CANCELLED" } else { "DOWNLOAD_PANIC" };
                let f = json!({ "ok": false, "jobId": job_id, "code": code });
                (n, t, f)
            }
        };
        // 任务日志终态（含 sha 结果；与事件文本独立，不改冻结的 log_line 格式）
        let _ = aibox_core::tasklog::append(&log_app, &job_for_log, &terminal);
        let _ = app_log.emit("log_line", json!({ "text": note }));
        // 结构化下载终态（契约事件 download_finished；log_line 文本保留为兼容回退）
        let _ = app_log.emit("download_finished", fin);
        state::jobs().remove(&job_id);
    });

    Ok(id)
}

fn spec_log_name(spec: &DownloadSpec) -> String {
    // 内容寻址文件名（与实际落盘一致，日志/诊断一眼对上）
    download::content_name(&spec.dest_name, &spec.sha256)
}

/// 安装下载开跑前取消在途预下载并等它退出（≤15s）。
/// 预下载 job 以 `prefetch:` 前缀登记；取消位置位后其进度闭包中断（保留 `.part` 断点），
/// 线程退出才移除 job → 等到 job 消失即保证不会并发写同一文件。
fn cancel_running_prefetch() {
    const WAIT_MS: u64 = 15_000;
    let ids: Vec<String> = {
        let jobs = state::jobs();
        jobs.keys()
            .filter(|k| k.starts_with("prefetch:"))
            .cloned()
            .collect()
    };
    for id in &ids {
        if let Some(job) = state::jobs().get(id) {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
    let mut waited: u64 = 0;
    loop {
        let running = {
            let jobs = state::jobs();
            jobs.keys().any(|k| k.starts_with("prefetch:"))
        };
        if !running || waited >= WAIT_MS {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
        waited += 50;
    }
}

#[tauri::command]
pub async fn download_cancel(job_id: String) -> Cmd<()> {
    let jobs = state::jobs();
    if let Some(job) = jobs.get(&job_id) {
        job.cancel.store(true, Ordering::Relaxed);
    }
    // job 不存在也返回成功（幂等；TS 可能对已完成任务补点取消）
    Ok(())
}

/// 取消正在运行的安装进程（后端杀掉子进程；幂等：任务已结束也返回成功）。
#[tauri::command]
pub fn exec_cancel(task_id: String) -> Cmd<()> {
    let execs = state::execs();
    if let Some(h) = execs.get(&task_id) {
        h.cancel.store(true, Ordering::Relaxed);
    }
    Ok(())
}

/// **gzip 内层内容摘要校验**（源码归档用）。
///
/// 字节 sha256 对 GitHub 自动生成的源码包**必然漂移**（每次 fetch 重新 gzip），
/// 而内层 tar 内容稳定 → 用它做完整性校验，既不漂移又不丢完整性保证。
#[tauri::command]
pub async fn verify_gz_inner_sha256(path: String, expected: String) -> Cmd<bool> {
    blocking(move || {
        let p = paths::expand(&path);
        match aibox_core::content_digest::gz_inner_sha256(&p) {
            Ok(actual) => Ok(actual.eq_ignore_ascii_case(expected.trim())),
            Err(_) => Ok(false),
        }
    })
    .await
}

#[tauri::command]
pub async fn verify_sha256(path: String, expected: String) -> Cmd<bool> {
    blocking(move || {
        let p = paths::expand(&path);
        aibox_core::verify::verify_sha256(&p, &expected)
    })
    .await
}

#[tauri::command]
pub async fn exec_install(
    app: AppHandle,
    id: String,
    kind: String,
    exe: String,
    args: Vec<String>,
    cwd: Option<String>,
    probe: Option<ProbeSpec>,
    app_id: Option<String>,
    requires_python: Option<String>,
    requires_node: Option<String>,
) -> Cmd<Value> {
    require_license().map_err(CommandError::from)?;
    let _ = probe; // probe 阶段由 TS 调 probe_run（四阶段之一，不在 install 内联执行）
    let kind = ExecKind::parse(&kind).map_err(CommandError::from)?;
    let spec = ExecSpec {
        id: id.clone(),
        kind,
        exe,
        args,
        cwd,
        requires_python,
        requires_node,
    };
    let log_app = app_id.unwrap_or_else(|| "aibox".to_string());
    let log_task = id.clone();
    let log_cmd = format!("{} {}", spec.exe, spec.args.join(" "));

    let _ = app.emit("task_phase", json!({"taskId": id, "phase": "install"}));

    // 取消标志：用户点「取消」→ 后端杀掉安装进程（前端停编排 ≠ 进程退出）
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let mut execs = state::execs();
        execs.insert(id.clone(), state::ExecHandle { cancel: cancel.clone() });
    }

    let task_id = id.clone();
    let outcome = blocking(move || exec::run_cancellable(&spec, exec::timeout_from_env(), Some(&cancel))).await;
    {
        let mut execs = state::execs();
        execs.remove(&task_id);
    }

    // 任务日志：命令 / 退出码 / stdout+stderr 摘要（上游已截 4KB）
    let exec_log = match &outcome {
        Ok(o) => format!(
            "exec install: cmd={} → exit {}{}\nout:\n{}",
            log_cmd,
            o.code,
            if o.timed_out { " (timeout)" } else { "" },
            o.out
        ),
        Err(e) => format!("exec install: cmd={} → error[{}]: {}", log_cmd, e.code, e.human),
    };
    let _ = aibox_core::tasklog::append(&log_app, &log_task, &exec_log);

    match outcome {
        Ok(o) => {
            let phase = if o.code == 0 {
                "installed"
            } else {
                "install-failed"
            };
            let _ = app.emit(
                "task_phase",
                json!({"taskId": task_id.as_str(), "phase": phase}),
            );
            let _ = app.emit(
                "log_line",
                json!({ "text": format!("exec {} exit {}{}", task_id, o.code, if o.timed_out { " (timeout)" } else { "" }) }),
            );
            Ok(json!({ "code": o.code, "out": o.out }))
        }
        Err(e) => {
            let _ = app.emit(
                "task_phase",
                json!({"taskId": task_id.as_str(), "phase": "install-failed"}),
            );
            let _ = app.emit(
                "log_line",
                json!({ "text": format!("exec {} failed [{}]: {}", task_id, e.code, e.human) }),
            );
            Err(e)
        }
    }
}

#[tauri::command]
pub async fn probe_run(
    cmd: String,
    expect: String,
    requires_python: Option<String>,
    requires_node: Option<String>,
) -> Cmd<probe::ProbeResult> {
    blocking(move || {
        probe::run_probe(&ProbeSpec {
            cmd,
            expect,
            requires_python,
            requires_node,
        })
    })
    .await
}

/// 应用签名 / 公证状态（macOS）。
///
/// 入参是**探测命令**（registry `install.probe.cmd`）：Rust 从里面取出 `.app` 包路径再问
/// `spctl` / `codesign`。前端只在 macOS 的完成页调用一次，用于「这个应用没签名，
/// 第一次打开被拦怎么办」的提示；非 macOS / 取不到 bundle → state=unknown（不提示）。
#[tauri::command]
pub async fn app_signature(cmd: Option<String>) -> Cmd<Option<appsig::SignatureInfo>> {
    let Some(cmd) = cmd else { return Ok(None) };
    let info = blocking(move || Ok(appsig::check_probe_cmd(&cmd))).await?;
    // unknown 不返回（前端少一个分支，且避免「查不出来」被当成结论）
    if info.state == appsig::SignState::Unknown {
        return Ok(None);
    }
    Ok(Some(info))
}

// ── CONFIG / VERIFY ──────────────────────────────────────────────────

#[tauri::command]
pub async fn config_write(
    app: AppHandle,
    app_id: String,
    provider: String,
    api_key: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    // Consume the legacy camelCase argument explicitly; Tauri ignores unknown arguments.
    #[allow(non_snake_case)]
    targetPath: Option<String>,
) -> Cmd<ConfigWriteResult> {
    require_license().map_err(CommandError::from)?;
    config::reject_legacy_target(targetPath.as_deref()).map_err(CommandError::from)?;
    let input = ConfigWriteInput {
        app_id,
        provider,
        api_key,
        base_url,
        model,
    };
    let result = blocking(move || config::config_write(&input)).await;
    let result = result?;
    // 日志只记键路径，绝不记 key 值
    let _ = app.emit(
        "log_line",
        json!({ "text": format!(
            "config written: {} keys → {}",
            result.merged_keys.join(", "),
            if result.backup_path.is_empty() { "(first write)" } else { "backed up" }
        ) }),
    );
    Ok(result)
}

#[tauri::command]
pub async fn verify_send(
    provider: String,
    api_key: Option<String>,
    model: Option<String>,
    base_url: Option<String>,
) -> Cmd<VerifyResult> {
    let input = VerifyInput {
        provider,
        api_key,
        model,
        base_url,
    };
    // 网络失败在 core 内转成 {ok:false, error:"VERIFY_*: ..."}，不抛异常（契约返回体）
    blocking(move || Ok(verify_send::verify_send(&input))).await
}

// ── 诊断与更新 ───────────────────────────────────────────────────────

/// TS 侧在 PLAN_READY/CONFIRM 时写入最后计划 → `~/.aibox/cache/last-plan.json`
/// （diagzip::default_inputs 已收录该文件，诊断包无需额外接线）。
#[tauri::command]
pub async fn save_plan(plan: Value) -> Cmd<String> {
    blocking(move || {
        let dir = paths::aibox_root().join("cache");
        std::fs::create_dir_all(&dir)
            .map_err(|e| CoreError::new("SAVE_PLAN", format!("create cache dir: {e}")))?;
        let file = dir.join("last-plan.json");
        let text = serde_json::to_string_pretty(&plan)
            .map_err(|e| CoreError::new("SAVE_PLAN", format!("serialize plan: {e}")))?;
        std::fs::write(&file, text)
            .map_err(|e| CoreError::new("SAVE_PLAN", format!("write last-plan: {e}")))?;
        Ok(file.to_string_lossy().into_owned())
    })
    .await
}

#[tauri::command]
pub async fn diag_export(app: AppHandle) -> Cmd<String> {
    let outcome = blocking(move || {
        let inputs = diagzip::default_inputs(&aibox_core::fsops::today_date());
        diagzip::build_diag_zip(&inputs)
    })
    .await?;
    let _ = app.emit(
        "log_line",
        json!({ "text": format!(
            "diagnostic export: {} entries, {} redactions → {}",
            outcome.entries, outcome.redactions, outcome.path.display()
        ) }),
    );
    Ok(outcome.path.to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn update_check() -> Cmd<UpdateInfo> {
    // 5min 内存缓存
    {
        let cache = state::update_cache();
        if let Some((at, info)) = cache.as_ref() {
            if at.elapsed() < Duration::from_secs(5 * 60) {
                return Ok(info.clone());
            }
        }
    }
    let current = env!("CARGO_PKG_VERSION").to_string();
    let info = blocking(move || update::check_update(&current)).await?;
    // 成功与「无新版」都缓存 5min（避免每次启动都打 GitHub）；失败不缓存（下次重试）
    let mut cache = state::update_cache();
    *cache = Some((Instant::now(), info.clone()));
    Ok(info)
}

#[tauri::command]
pub async fn locales_load(lang: String) -> Cmd<std::collections::BTreeMap<String, String>> {
    blocking(move || {
        let (doc, _) = registry::fetch_locales(&lang, false)?;
        Ok(registry::flatten(&doc))
    })
    .await
}

// ── 任务日志（GUI「查看日志」面板的数据源 = 磁盘日志）──────────

/// 面板日志读取结果。`path` 为空 = 没有日志（面板显示空态，不报错）。
#[derive(Serialize)]
pub struct TaskLogRead {
    pub path: String,
    pub lines: Vec<String>,
}

/// 读 `~/.aibox/logs/<app>/<date>-<task>.log` 尾部（4KB 展示窗口，掠头去尾）。
///
/// 数据源契约：面板显示**磁盘任务日志**（真源，落盘于 tasklog），
/// `log_line` 事件缓冲只是叠加层；无匹配日志 → 空结果而非错误。
#[tauri::command]
pub async fn task_log_read(app_id: Option<String>, task: Option<String>) -> Cmd<TaskLogRead> {
    blocking(move || {
        let app = app_id.unwrap_or_default();
        let out = match aibox_core::tasklog::read_tail(&app, task.as_deref()) {
            Some((path, text)) => TaskLogRead {
                path: path.to_string_lossy().into_owned(),
                lines: text.lines().map(|l| l.to_string()).collect(),
            },
            None => TaskLogRead {
                path: String::new(),
                lines: Vec::new(),
            },
        };
        Ok(out)
    })
    .await
}

// ── 旧版统计 IPC 兼容（无 I/O）───────────────────────────────

#[tauri::command]
pub fn stats_fetch() -> Cmd<aibox_core::stats::StatsData> {
    Ok(aibox_core::stats::fetch_stats()?)
}

#[tauri::command]
pub fn track_install(app_id: String) -> Cmd<()> {
    Ok(aibox_core::stats::track_install(&app_id)?)
}

// ── 保留：壳 ↔ net 最小链路 ──────────────────────────────────

#[tauri::command]
pub fn channel_types() -> Vec<&'static str> {
    aibox_net::ChannelType::all()
        .iter()
        .map(|c| c.as_str())
        .collect()
}

// ── 托盘 / 开机自启 / 应用更新 ─────────────────────────────

/// 已装应用更新检查：读 install-manifest → 并行拉 registry app.json（12h 缓存）
/// → 比对上游 latest version → `[{appId, installed?, latest?, hasUpdate}]`。
/// 结果缓存（4h）由前端 kv 时间戳门控；本命令只做拉取+比对。
#[tauri::command]
pub async fn check_app_updates() -> Cmd<Vec<update::AppUpdateRow>> {
    blocking(|| {
        let installed = aibox_core::scan::installed_apps();
        if installed.is_empty() {
            return Ok(Vec::new());
        }
        let latest: Vec<(String, Option<String>)> = std::thread::scope(|s| {
            let handles: Vec<_> = installed
                .iter()
                .map(|a| {
                    let id = a.id.clone();
                    s.spawn(move || {
                        let v = match registry::fetch_app(&id, false) {
                            Ok((doc, _)) => doc
                                .get("version")
                                .and_then(|x| x.as_str())
                                .map(String::from),
                            Err(e) if !registry::is_availability_err(&e) => {
                                // 拒绝类错误（含完整性失败）显式留痕，不伪装成"版本未知"
                                eprintln!(
                                    "[aibox] registry rejected for {id}: {} ({})",
                                    e.code, e.human
                                );
                                None
                            }
                            Err(_) => None, // 可用性失败：版本未知属正常降级
                        };
                        (id, v)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_else(|_| (String::new(), None)))
                .collect()
        });
        Ok(update::app_update_rows(&installed, &latest))
    })
    .await
}

/// 安装完成登记：upsert `~/.aibox/install-manifest.json`（前端在任务全部完成后调用）。
///
/// 与登记**同一时机**发一条匿名 `install` 事件（后台线程，失败静默、不阻塞安装流程）。
#[tauri::command]
pub async fn install_record(app_id: String, version: Option<String>) -> Cmd<String> {
    require_license().map_err(CommandError::from)?;
    let out = blocking(move || aibox_core::scan::record_install(&app_id, version.as_deref())).await?;
    aibox_core::telemetry::spawn_send(aibox_core::telemetry::TelemetryEvent::Install);
    Ok(out)
}

// ── MANAGE 维护模式（已装应用 升级复用安装链 / 卸载 / 备份 / 清单）──────

/// 数据备份：dataPaths（展开 ~、只读存在的）→ `~/.aibox/backup/<ts>/<appId>/`
/// （原相对路径树 + `manifest.json` 还原清单：条目↔原路径映射 + 每文件 sha256 + home 指纹）。
/// 只碰声明路径，绝不越界。
#[tauri::command]
pub async fn manage_backup(app_id: String, data_paths: Vec<String>) -> Cmd<BackupOutcome> {
    require_license().map_err(CommandError::from)?;
    blocking(move || {
        let policy = MaintenancePolicy::fetch(&app_id)?;
        policy.confirm_backup(&data_paths)?;
        let root = manage::default_backup_root();
        let outcome = manage::backup_app(&app_id, &policy.data_paths, &root)?;
        // 备份成功后清理旧备份：每个应用只留最近 2 份（失败静默，绝不影响升级）
        if !outcome.backup_dir.is_empty() {
            let _ = manage::prune_backups_in(&root, &app_id, manage::BACKUP_KEEP_PER_APP);
        }
        Ok(outcome)
    })
    .await
}

/// 备份列表（本机备份库；含旧格式标记）。
///
/// `restorable` = v1 清单 + appId 与目录名一致 + home 指纹一致 + 创建时间已知 + 未超龄。
/// 这里用**Rust 硬上限** [`restore::MAX_RESTORE_AGE_HOURS`]（24h）判定——与真正还原时
/// 同一口径（registry 只能往小里收，不能放宽）。
#[tauri::command]
pub async fn manage_backup_list() -> Cmd<Vec<BackupRecord>> {
    blocking(|| {
        let home = paths::home_dir();
        restore::list_backups_in(
            &manage::default_backup_root(),
            &home,
            restore::MAX_RESTORE_AGE_HOURS,
        )
    })
    .await
}

/// 自动还原暂停，独立于 registry 灰度。保留 IPC 签名供旧 UI 接收明确错误。
#[tauri::command]
pub async fn manage_restore_preview(backup_dir: String, app_id: String) -> Cmd<RestorePreview> {
    let _ = backup_dir;
    automatic_restore_paused(&app_id)
}

fn automatic_restore_paused<T>(app_id: &str) -> Cmd<T> {
    registry::validate_id(app_id)?;
    aibox_core::restore_diagnostics::record_paused();
    Err(CoreError::new(
        aibox_core::restore_diagnostics::PAUSED_CODE,
        "Automatic restore is paused. Open the backup folder to recover files manually",
    ).into())
}

/// 还原预览（命令层结构体；camelCase 序列化）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestorePreview {
    /// 应用 id
    pub app_id: String,
    /// 还原计划（逐条路径 + 摘要）
    pub plan: RestorePlan,
    /// registry 来源（网络来源名：github-api / raw / jsdelivr / aibox-im）
    pub registry_source: String,
    /// registry 声明的白名单（人话展示）
    pub data_paths: Vec<String>,
    /// 允许的最大可还原时长（小时）
    pub max_age_hours: u32,
}

/// 自动还原执行与预览共用本地停用闸门，旧预览摘要或旧 registry 也不能开启。
#[tauri::command]
pub async fn manage_restore(
    backup_dir: String,
    app_id: String,
    plan_digest: String,
) -> Cmd<RestoreOutcome> {
    let _ = (backup_dir, plan_digest);
    automatic_restore_paused(&app_id)
}

/// Read-only list of preserved-data folder names from the local backup root.
#[tauri::command]
pub async fn manage_preserved_list() -> Cmd<Vec<String>> {
    blocking(|| aibox_core::preserved::list_in_home(&paths::home_dir())).await
}

/// Select one preserved-data folder in the OS file manager for manual review.
#[tauri::command]
pub async fn manage_preserved_reveal(dir_name: String) -> Cmd<()> {
    blocking(move || {
        let folder = aibox_core::preserved::folder_to_reveal(&paths::home_dir(), &dir_name)?;
        tauri_plugin_opener::reveal_item_in_dir(folder).map_err(|_| {
            CoreError::new("PRESERVED_REVEAL_FAILED", "Could not reveal the preserved-data folder")
        })
    })
    .await
}

/// Destructive uninstall is paused for the protection release, independent of registry policy.
#[tauri::command]
pub async fn manage_remove(
    app_id: String,
    residual_paths: Vec<String>,
    data_paths: Vec<String>,
    steps: Vec<String>,
    backup: Option<bool>,
) -> Cmd<RemoveOutcome> {
    // Keep the existing IPC arguments so older callers receive a stable error.
    let _ = (app_id, residual_paths, data_paths, steps, backup);
    Err(CoreError::new(
        "MANAGE_REMOVE_PAUSED",
        "Automatic uninstall is paused. See the manual uninstall guide",
    )
    .into())
}

#[cfg(test)]
mod maintenance_pause_tests {
    use super::{manage_preserved_reveal, manage_remove, manage_restore, manage_restore_preview};

    #[test]
    fn restore_preview_and_execution_stay_paused() {
        let preview = tauri::async_runtime::block_on(manage_restore_preview(
            "not-a-backup".into(),
            "openclaw".into(),
        ))
        .unwrap_err();
        let execute = tauri::async_runtime::block_on(manage_restore(
            "not-a-backup".into(),
            "openclaw".into(),
            "not-a-plan".into(),
        ))
        .unwrap_err();
        assert_eq!(preview.code, aibox_core::restore_diagnostics::PAUSED_CODE);
        assert_eq!(execute.code, aibox_core::restore_diagnostics::PAUSED_CODE);
    }

    #[test]
    fn preserved_reveal_rejects_path_arguments_before_launch() {
        let err = tauri::async_runtime::block_on(manage_preserved_reveal(
            "../pre-restore-20261123000000".into(),
        ))
        .unwrap_err();
        assert_eq!(err.code, "PRESERVED_NOT_FOUND");
    }

    #[test]
    fn remove_is_paused_for_all_backup_values_and_manifest_inputs() {
        for backup in [None, Some(true), Some(false)] {
            let err = tauri::async_runtime::block_on(manage_remove(
                "openclaw".into(),
                vec!["~/example-program".into()],
                vec!["~/example-data".into()],
                vec!["Quit the app".into()],
                backup,
            ))
            .expect_err("uninstall must always be paused");
            assert_eq!(err.code, "MANAGE_REMOVE_PAUSED");
        }
        let err = tauri::async_runtime::block_on(manage_remove(
            "openclaw".into(),
            vec![],
            vec![],
            vec![],
            None,
        ))
        .expect_err("uninstall must also be paused without registry data");
        assert_eq!(err.code, "MANAGE_REMOVE_PAUSED");
    }
}

/// 已装清单：`[{appId, version?, installedAt?}]`（读 install-manifest；MANAGE 屏数据源）。
#[tauri::command]
pub async fn manage_manifest_list() -> Cmd<Vec<ManifestEntry>> {
    blocking(|| Ok(manage::manifest_list())).await
}

/// 托盘文案同步（前端 i18n 后下发；tooltip + 菜单项 + 首项动作）。
#[tauri::command]
pub fn tray_sync(ui: crate::tray::TrayUi) -> Cmd<()> {
    let mut ui = ui;
    if ui.first_action != "download" {
        ui.first_action = "open".to_string();
    }
    crate::tray::apply_ui(&ui);
    *state::tray_ui() = ui;
    Ok(())
}

/// 退出（真正结束进程；托盘「退出」经前端确认后调用）。
///
/// `busy` = 正在装应用。此时**不做**退出式静默更新：安装队列本就会被杀，换文件只会把
/// 「半装状态」留给下次启动；这种情形交给下次启动的兜底交接。
///
/// 否则（档位 `update.auto=install` + 已有校验通过的暂存版本）→ 写计划、拉起帮助进程，
/// 由它在进程退净后换文件；换完**不重启**，用户下次打开就是新版。全程无提示、无操作。
#[tauri::command]
pub fn app_quit(app: AppHandle, busy: Option<bool>) {
    if !busy.unwrap_or(false) {
        let root = aibox_core::applyupdate::root_dir();
        if aibox_core::applyupdate::try_auto_apply_on_exit_at(&root, env!("CARGO_PKG_VERSION")) {
            tasklog_append_selfupdate("quit: deferred update handed off, exiting now");
        }
    }
    app.exit(0);
}

/// 读公告/广告本地缓存（原始 JSON 文本；没有 / 坏文件 → null）。
///
/// 右栏内容位是可选装饰：读不到就什么都不显示，绝不让空闲页出现错误态。
#[tauri::command]
pub async fn board_cache_get() -> Cmd<Option<String>> {
    blocking(|| {
        Ok(aibox_core::board::read_cache_at(&aibox_core::paths::aibox_root())
            .map(|v| v.to_string()))
    })
    .await
}

/// 写公告/广告本地缓存（形状/体积不合法 → 报错，前端静默忽略即可）。
#[tauri::command]
pub async fn board_cache_set(text: String) -> Cmd<()> {
    blocking(move || aibox_core::board::write_cache_at(&aibox_core::paths::aibox_root(), &text))
        .await
}

/// 「使用系统代理」开关状态（默认开 = 自动跟随 Windows 系统代理）。
#[tauri::command]
pub fn net_use_system_proxy_get() -> Cmd<bool> {
    Ok(aibox_core::region::use_system_proxy())
}

/// 写「使用系统代理」开关（合并写 + 回读校验）。
#[tauri::command]
pub fn net_use_system_proxy_set(enabled: bool) -> Cmd<bool> {
    aibox_core::region::set_use_system_proxy(enabled).map_err(CommandError::from)
}

/// 开机自启状态（enabled = OS 真相；error = 最近一次注册失败）。
#[tauri::command]
pub fn autostart_get(app: AppHandle) -> crate::autostart::AutostartState {
    crate::autostart::status(&app)
}

/// 设置开机自启（即时生效；失败返回 error，设置页人话提示）。
#[tauri::command]
pub fn autostart_set(app: AppHandle, enabled: bool) -> crate::autostart::AutostartState {
    crate::autostart::set(&app, enabled)
}

// ── 后台预下载（空闲资源榨干；设置-通用页开关 `prefetch.enabled` 默认开）────

/// 预下载开关状态（`prefetch_get` / `prefetch_set` 返回）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrefetchState {
    pub enabled: bool,
}

/// 预下载结果（`prefetch_start` 返回；全程静默：不发进度事件，只写任务日志）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrefetchOutcome {
    pub app_id: String,
    /// downloaded | cached | busy | disabled | no-package | failed | cancelled
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

fn pf_outcome(app_id: &str, status: &str, detail: Option<String>) -> PrefetchOutcome {
    PrefetchOutcome {
        app_id: app_id.to_string(),
        status: status.to_string(),
        detail,
    }
}

/// 读预下载开关（settings.json `prefetch.enabled`；缺省 = 默认开）。
#[tauri::command]
pub async fn prefetch_get() -> Cmd<PrefetchState> {
    blocking(|| Ok(PrefetchState {
        enabled: prefetch::enabled(),
    }))
    .await
}

/// 写预下载开关（合并保键；关 = 不再触发新预下载，已有缓存保留）。
#[tauri::command]
pub async fn prefetch_set(enabled: bool) -> Cmd<PrefetchState> {
    blocking(move || {
        prefetch::set_enabled(enabled)?;
        Ok(PrefetchState { enabled })
    })
    .await
}

/// 空闲预下载主安装包（TS 在 check_app_updates 发现新版 + IDLE 时顺序调用）：
/// - 单飞 + 不抢带宽：job 表非空（安装中/另一路预下载）→ `busy`
/// - 幂等：内容寻址缓存已命中 → `cached`（零网络）
/// - 全程 best-effort：失败/取消 → 静默状态码，下轮 4h 再试；不 emit 任何事件
#[tauri::command]
pub async fn prefetch_start(app_id: String) -> Cmd<PrefetchOutcome> {
    require_license().map_err(CommandError::from)?;
    blocking(move || {
        let id = app_id.trim().to_string();
        if id.is_empty() {
            return Err(CoreError::new("PREFETCH_BAD_APP", "App id is empty"));
        }
        if !prefetch::enabled() {
            return Ok(pf_outcome(&id, "disabled", None));
        }
        let job_id = format!("prefetch:{id}");
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let mut jobs = state::jobs();
            if !jobs.is_empty() {
                return Ok(pf_outcome(&id, "busy", None));
            }
            // job 先登记（覆盖拉 manifest 阶段）→ download_start 能取消/等待它
            jobs.insert(job_id.clone(), JobHandle { cancel: cancel.clone() });
        }
        // 选主安装包（routes 当前序；manifest 12h 缓存，检查更新刚拉过通常直接命中）
        let plan = match prefetch::plan_for_app(&id) {
            Ok(p) => p,
            Err(e) => {
                state::jobs().remove(&job_id);
                let status = if e.code == "PREFETCH_NO_PACKAGE" {
                    "no-package"
                } else {
                    "failed"
                };
                return Ok(pf_outcome(&id, status, Some(e.human)));
            }
        };
        if cancel.load(Ordering::Relaxed) {
            state::jobs().remove(&job_id);
            return Ok(pf_outcome(&id, "cancelled", None));
        }
        let target = prefetch::target_path(&plan);
        let _ = aibox_core::tasklog::append(
            &id,
            &job_id,
            &format!(
                "prefetch start: pkg={} dest={} size={}",
                plan.pkg_id,
                target.display(),
                plan.size_bytes
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "unknown".into()),
            ),
        );
        let outcome = prefetch::run(&plan, &cancel);
        state::jobs().remove(&job_id);
        let out = match outcome {
            Ok(PrefetchStatus::Cached) => {
                let _ = aibox_core::tasklog::append(
                    &id,
                    &job_id,
                    &format!("prefetch ok: cache hit ({})", target.display()),
                );
                pf_outcome(&id, "cached", None)
            }
            Ok(PrefetchStatus::Downloaded { bytes, channel }) => {
                let _ = aibox_core::tasklog::append(
                    &id,
                    &job_id,
                    &format!(
                        "prefetch ok: {bytes} bytes via {channel} ({})",
                        target.display()
                    ),
                );
                pf_outcome(&id, "downloaded", None)
            }
            Err(e) if e.code == "PREFETCH_CANCELLED" => {
                let _ = aibox_core::tasklog::append(
                    &id,
                    &job_id,
                    "prefetch cancelled (partial kept for resume)",
                );
                pf_outcome(&id, "cancelled", None)
            }
            Err(e) => {
                let _ = aibox_core::tasklog::append(
                    &id,
                    &job_id,
                    &format!("prefetch failed [{}]: {}", e.code, e.human),
                );
                pf_outcome(&id, "failed", Some(e.human))
            }
        };
        Ok(out)
    })
    .await
}

// ── 本体自动更新（阶段 1：安全下载 + 校验 + 暂存；**不自我替换**）──────────

/// 自动更新面板状态（`selfupdate_status` 返回；纯本地读，无网络）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfUpdateState {
    /// 当前运行版本（编译期常量）
    pub current_version: String,
    /// `install` | `download` | `off`（settings.json `update.auto`）
    pub auto: String,
    /// 最近一个**已就绪**的暂存版本（有 = 新版本已下好、校验通过）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub staged: Option<selfupdate::StagedRelease>,
    /// 暂存目录（人话展示「在哪」+ 手动清理入口）
    pub staging_dir: String,
    /// 下载源顺序：`auto`（GitHub 优先）| `mirror`（镜像优先）| `github`（只走直连）
    pub source: String,
    /// 暂存版本被「替换/启动失败」封禁时的原因（有值 → UI 说明「这版自动安装已暂停，可手动重试」）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub staged_blocked: Option<String>,
    /// 上次更新留下的提示（回滚/替换失败），读完即删
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<aibox_core::applyupdate::Notice>,
    /// 本机保留的上一版（D1 一键回退的数据来源；没有 → 从来没在本机升级过）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rollback: Option<aibox_core::applyupdate::Snapshot>,
    /// 用户刚退掉的那一版（只挡自动安装；手动「重启并更新」仍可重试）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned: Option<aibox_core::applyupdate::Pin>,
}

/// 一次检查的结果（`selfupdate_check` 返回；带 5min 缓存）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfUpdateCheck {
    pub current_version: String,
    pub latest_version: String,
    /// 只有更高版本才算（绝不降级）
    pub has_update: bool,
    /// 本平台/架构对应安装包（无匹配 → 缺省）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset: Option<selfupdate::Asset>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_url: Option<String>,
}

/// 一次暂存的结果（`selfupdate_stage` 返回）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StageOutcome {
    /// staged | cached | disabled | busy | no-update | no-asset | failed
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

fn stage_outcome(status: &str, version: Option<String>, path: Option<String>, detail: Option<String>) -> StageOutcome {
    StageOutcome {
        status: status.to_string(),
        version,
        path,
        detail,
    }
}

fn selfupdate_state() -> CoreResult<SelfUpdateState> {
    let root = selfupdate::staging_root();
    let staged = selfupdate::latest_staged_at(&root);
    // 封禁原因：只报「当前暂存版本」的，别的版本的历史记录不打扰用户
    let staged_blocked = staged.as_ref().and_then(|s| {
        aibox_core::applyupdate::read_blocked_at(&root)
            .versions
            .into_iter()
            .find(|e| e.version == s.version.trim_start_matches('v'))
            .map(|e| e.reason)
    });
    Ok(SelfUpdateState {
        current_version: env!("CARGO_PKG_VERSION").to_string(),
        auto: selfupdate::auto().as_str().to_string(),
        staged,
        staging_dir: root.to_string_lossy().into_owned(),
        source: selfupdate::source().as_str().to_string(),
        staged_blocked,
        notice: aibox_core::applyupdate::take_notice_at(&root),
        rollback: aibox_core::applyupdate::latest_snapshot_at(&root),
        pinned: aibox_core::applyupdate::read_pin_at(&root),
    })
}

/// 读自动更新状态（设置页「更新」区块首次渲染用）。
#[tauri::command]
pub async fn selfupdate_status() -> Cmd<SelfUpdateState> {
    blocking(selfupdate_state).await
}

/// 写自动更新档位（`install` / `download` / `off`；未知值拒绝，不静默猜测）。
#[tauri::command]
pub async fn selfupdate_auto_set(mode: String) -> Cmd<SelfUpdateState> {
    blocking(move || {
        let parsed = selfupdate::AutoMode::parse(&mode).ok_or_else(|| {
            CoreError::new(
                "SELFUPDATE_BAD_MODE",
                format!("Unknown auto update mode: {mode}"),
            )
        })?;
        selfupdate::set_auto(parsed)?;
        selfupdate_state()
    })
    .await
}

/// 写下载源顺序（`auto` / `mirror` / `github`；未知值拒绝，不静默猜测）。
#[tauri::command]
pub async fn selfupdate_source_set(source: String) -> Cmd<SelfUpdateState> {
    blocking(move || {
        let parsed = selfupdate::SourcePref::parse(&source).ok_or_else(|| {
            CoreError::new(
                "SELFUPDATE_BAD_SOURCE_PREF",
                format!("Unknown download source: {source}"),
            )
        })?;
        selfupdate::set_source(parsed)?;
        selfupdate_state()
    })
    .await
}

/// 检查是否有更新（双源：aibox.im 代理优先 → GitHub 直连；5min 缓存）。
#[tauri::command]
pub async fn selfupdate_check(force: Option<bool>) -> Cmd<SelfUpdateCheck> {
    {
        let cache = state::selfupdate_cache();
        if let Some((at, check)) = cache.as_ref() {
            if !force.unwrap_or(false) && at.elapsed() < Duration::from_secs(5 * 60) {
                return Ok(check.clone());
            }
        }
    }
    let current = env!("CARGO_PKG_VERSION").to_string();
    let platform = selfupdate::current_platform().to_string();
    let arch = selfupdate::current_arch();
    let check = blocking(move || {
        let rel = selfupdate::check_latest(selfupdate::Channel::Stable)?;
        let asset = selfupdate::pick_asset(&rel, &platform, &arch).cloned();
        Ok(SelfUpdateCheck {
            has_update: selfupdate::needs_staging(&current, &rel.version),
            current_version: current.clone(),
            latest_version: rel.version.clone(),
            asset,
            release_url: rel.html_url.clone(),
        })
    })
    .await?;
    *state::selfupdate_cache() = Some((Instant::now(), check.clone()));
    Ok(check)
}

/// 下载并校验新版本到 `~/.aibox/updates/<version>/`（**校验 size+sha256，不过即丢弃**）。
///
/// 只做「准备好」：不替换当前安装、不降级、失败不留半成品。
/// 进度经 `selfupdate_progress{downloaded,total}` 事件上抛（窗口关着也无害）。
#[tauri::command]
pub async fn selfupdate_stage(app: AppHandle) -> Cmd<StageOutcome> {
    require_license().map_err(CommandError::from)?;
    // ① 档位（关 = 明确拒绝，连检查都不做）
    let mode = selfupdate::auto();
    if mode == selfupdate::AutoMode::Off {
        return Ok(stage_outcome("disabled", None, None, None));
    }
    // ② 不抢带宽/磁盘：安装或预下载在跑 → 让路（下轮 6h 再来）
    if !state::jobs().is_empty() {
        return Ok(stage_outcome("busy", None, None, None));
    }
    let current = env!("CARGO_PKG_VERSION").to_string();
    let platform = selfupdate::current_platform().to_string();
    let arch = selfupdate::current_arch();
    let root = selfupdate::staging_root();

    let app_progress = app.clone();
    let outcome = blocking(move || {
        let rel = selfupdate::check_latest(selfupdate::Channel::Stable)?;
        // ③ 绝不降级：同版本/旧版本一律不动
        if !selfupdate::needs_staging(&current, &rel.version) {
            return Ok(stage_outcome("no-update", Some(rel.version.clone()), None, None));
        }
        // ④ 这版以前「替换/启动失败」过 → 不重复下载（用户可在设置里手动重试）
        if aibox_core::applyupdate::is_blocked(
            &aibox_core::applyupdate::read_blocked_at(&root),
            &rel.version,
        ) {
            return Ok(stage_outcome(
                "blocked",
                Some(rel.version.clone()),
                None,
                Some("previous attempt failed to start".into()),
            ));
        }
        // ⑤ 已下好同一版本（ready.json 在 + 文件还在）→ 幂等
        if let Some(staged) = selfupdate::latest_staged_at(&root) {
            if staged.version == rel.version && std::path::Path::new(&staged.path).is_file() {
                return Ok(stage_outcome(
                    "cached",
                    Some(staged.version.clone()),
                    Some(staged.path.clone()),
                    None,
                ));
            }
        }
        let asset = selfupdate::pick_asset(&rel, &platform, &arch).cloned();
        let dir = selfupdate::staging_dir_at(&root, &rel.version)?;
        let last_emit = std::sync::atomic::AtomicU64::new(0);
        let staged = selfupdate::download_and_verify(&rel, &dir, &platform, &arch, |done, total| {
            // 每 512KB 一次事件（19MB 包 ≈ 40 次），避免刷爆 IPC
            let prev = last_emit.load(Ordering::Relaxed);
            if done.saturating_sub(prev) >= 512 * 1024 {
                last_emit.store(done, Ordering::Relaxed);
                let _ = app_progress.emit(
                    "selfupdate_progress",
                    json!({ "downloaded": done, "total": total }),
                );
            }
        })?;
        selfupdate::prune_old_staging_at(&root, 1);
        let _ = app_progress.emit(
            "selfupdate_progress",
            json!({ "downloaded": staged.size, "total": staged.size }),
        );
        tasklog_append_selfupdate(&format!(
            "staged {} -> {} ({} bytes, sha256={}...)",
            staged.version,
            staged.path,
            staged.size,
            staged.sha256.chars().take(16).collect::<String>()
        ));
        Ok(stage_outcome(
            "staged",
            Some(staged.version.clone()),
            Some(staged.path.clone()),
            asset.map(|a| a.name),
        ))
    })
    .await;
    match outcome {
        Ok(o) => Ok(o),
        Err(e) => {
            // 失败静默：写任务日志（人话错误码 + 原因），不发通知打扰用户
            tasklog_append_selfupdate(&format!("stage failed [{}]: {}", e.code, e.human));
            Ok(stage_outcome("failed", None, None, Some(e.human)))
        }
    }
}

/// 一次「立即重启并更新」的结果（`selfupdate_apply` 返回）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyOutcome {
    /// handed-off（已交给帮助进程，App 会退出）| no-staged | failed
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// 立即重启并更新：把暂存版本交给帮助进程 → **App 退出**（帮助进程换完文件会重新拉起）。
///
/// 用户主动点时不受「该版本被自动封禁」限制（手动重试一次是合理的），
/// 但会先清掉封禁记录，失败的话帮助进程会重新封禁。
#[tauri::command]
pub async fn selfupdate_apply(app: AppHandle) -> Cmd<ApplyOutcome> {
    require_license().map_err(CommandError::from)?;
    let root = selfupdate::staging_root();
    let Some(staged) = selfupdate::latest_staged_at(&root) else {
        return Ok(ApplyOutcome {
            status: "no-staged".into(),
            version: None,
            detail: None,
        });
    };
    let current = env!("CARGO_PKG_VERSION").to_string();
    if !selfupdate::needs_staging(&current, &staged.version) {
        return Ok(ApplyOutcome {
            status: "no-staged".into(),
            version: Some(staged.version.clone()),
            detail: Some("already on this version".into()),
        });
    }
    let version = staged.version.clone();
    let handoff = blocking(move || {
        aibox_core::applyupdate::clear_blocked_at(&root, &version)?;
        // 用户显式点「重启并更新」= 愿意再试一次刚退掉的版本 → 解除钉住
        aibox_core::applyupdate::clear_pin_at(&root);
        // 安装/预下载在跑时不动文件（换成新版本后这些任务本来就白做了）
        if !state::jobs().is_empty() {
            return Err(CoreError::new(
                "SELFUPDATE_BUSY",
                "A task is running; update after it finishes",
            ));
        }
        let exe = std::env::current_exe()
            .map_err(|e| CoreError::new("SELFUPDATE_NO_EXE", format!("current_exe: {e}")))?;
        // previous_version 必须带：升级成功后要靠它把「被换下的那一版」存成快照，
        // 否则手动升级过的机器永远没有可回退的版本。
        aibox_core::applyupdate::handoff_with(&root, &staged, &exe, &current, true, false)
    })
    .await;
    match handoff {
        Ok(plan) => {
            tasklog_append_selfupdate(&format!(
                "apply requested by user: {} (parent pid {})",
                plan.version,
                plan.parent_pid
            ));
            // 帮助进程正等我们退出；给 IPC 回包留一点时间再退出
            let handle = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(400));
                handle.exit(0);
            });
            Ok(ApplyOutcome {
                status: "handed-off".into(),
                version: Some(plan.version),
                detail: None,
            })
        }
        Err(e) => {
            tasklog_append_selfupdate(&format!("apply failed [{}]: {}", e.code, e.human));
            Ok(ApplyOutcome {
                status: "failed".into(),
                version: Some(e.code),
                detail: Some(e.human),
            })
        }
    }
}

/// 一键退回上一版（D1 版本回退）：把本机保留的上一版交给帮助进程 → **App 退出**。
///
/// 与「重启并更新」共用同一条替换通道（`applyupdate`），差别只有三点：
/// 数据来源是本机快照（不联网）、目标版本更旧（`downgrade=true`）、换完照样要
/// 通过「启动证据」验证 —— 旧版起不来会自动换回当前版本并写 `downgrade-failed` 提示。
///
/// 拒绝条件：没有快照 / 快照不比当前旧 / 有任务在跑 / 上次交接还没走完。
#[tauri::command]
pub async fn selfupdate_rollback(app: AppHandle) -> Cmd<ApplyOutcome> {
    require_license().map_err(CommandError::from)?;
    let root = aibox_core::applyupdate::root_dir();
    let current = env!("CARGO_PKG_VERSION").to_string();
    let probe = current.clone();
    let outcome = blocking(move || {
        if !state::jobs().is_empty() {
            return Err(CoreError::new(
                "SELFUPDATE_BUSY",
                "A task is running; roll back after it finishes",
            ));
        }
        aibox_core::applyupdate::try_downgrade_at(&root, &probe)
    })
    .await;
    match outcome {
        Ok(plan) => {
            tasklog_append_selfupdate(&format!(
                "rollback requested by user: {} -> {} (parent pid {})",
                current, plan.version, plan.parent_pid
            ));
            // 帮助进程正等我们退出；给 IPC 回包留一点时间（同 selfupdate_apply）
            let handle = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(400));
                handle.exit(0);
            });
            Ok(ApplyOutcome {
                status: "handed-off".into(),
                version: Some(plan.version),
                detail: None,
            })
        }
        Err(e) => {
            tasklog_append_selfupdate(&format!("rollback refused [{}]: {}", e.code, e.human));
            Ok(ApplyOutcome {
                status: "failed".into(),
                version: None,
                detail: Some(e.human),
            })
        }
    }
}

/// 空闲静默升级：用户长时间没用 AiBOX（窗口在托盘、没有任务在跑）时，
/// 悄悄换成新版并**静默重启**（新进程带 `--aibox-silent`，不弹窗口）。
///
/// 拒绝条件全在 Rust 侧再判一遍（前端只是提议）：
/// 档位必须是 `install`、必须有比当前新的暂存版本、该版本没被自动封禁、没有未走完的交接。
/// 有任务在跑直接拒绝——换版本会把正在下载/安装的东西全作废。
#[tauri::command]
pub async fn selfupdate_idle_apply(app: AppHandle) -> Cmd<ApplyOutcome> {
    require_license().map_err(CommandError::from)?;
    let root = selfupdate::staging_root();
    let current = env!("CARGO_PKG_VERSION").to_string();
    let outcome = blocking(move || {
        if !state::jobs().is_empty() {
            return Ok(ApplyOutcome {
                status: "busy".into(),
                version: None,
                detail: None,
            });
        }
        if !aibox_core::applyupdate::try_idle_apply_at(&root, &current) {
            return Ok(ApplyOutcome {
                status: "skipped".into(),
                version: None,
                detail: None,
            });
        }
        Ok(ApplyOutcome {
            status: "handed-off".into(),
            version: None,
            detail: None,
        })
    })
    .await?;
    if outcome.status == "handed-off" {
        // 帮助进程正等我们退出；给 IPC 回包留一点时间
        let handle = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(400));
            handle.exit(0);
        });
    }
    Ok(outcome)
}

/// 取走「上次更新留下的提示」（回滚 / 替换失败）；无 → null。
#[tauri::command]
pub async fn selfupdate_notice() -> Cmd<Option<aibox_core::applyupdate::Notice>> {
    blocking(|| Ok(aibox_core::applyupdate::take_notice_at(&selfupdate::staging_root()))).await
}

/// 自动更新自己的任务日志（`~/.aibox/logs/aibox/`；诊断包收录）。
/// 落盘 best-effort：日志失败绝不改变更新流程的结果。
fn tasklog_append_selfupdate(line: &str) {
    let _ = aibox_core::tasklog::append("aibox", "selfupdate", line);
}

// ── 匿名使用遥测（默认静默采集；设置里可一键关 + 重置标识）────────────────

/// 遥测设置状态（`telemetry_status` / `telemetry_enabled_set` 返回）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryState {
    /// 总开关（settings.json `telemetry.enabled`，默认 true）
    pub enabled: bool,
    /// 匿名标识前 8 位（只够用户确认「是这一个」，不展示全量）
    pub install_id_preview: String,
}

fn telemetry_state() -> CoreResult<TelemetryState> {
    let id = aibox_core::telemetry::ensure_install_id()?;
    Ok(TelemetryState {
        enabled: aibox_core::telemetry::enabled(),
        install_id_preview: aibox_core::telemetry::preview_install_id(&id),
    })
}

/// 读遥测开关 + 标识预览（设置页「隐私与数据」首屏）。
#[tauri::command]
pub async fn telemetry_status() -> Cmd<TelemetryState> {
    blocking(telemetry_state).await
}

/// 写遥测开关（关 = 一条都不再上报；已发出的不追回，这是本地开关不是撤回）。
#[tauri::command]
pub async fn telemetry_enabled_set(enabled: bool) -> Cmd<TelemetryState> {
    blocking(move || {
        aibox_core::telemetry::set_enabled(enabled)?;
        telemetry_state()
    })
    .await
}

/// 重置匿名标识（旧标识的后续上报全部断开 → 后台统计连续性会断一次，属用户主动行为）。
#[tauri::command]
pub async fn telemetry_install_id_reset() -> Cmd<TelemetryState> {
    blocking(move || {
        aibox_core::telemetry::reset_identity()?;
        telemetry_state()
    })
    .await
}

// ── 激活闸门（邀请码 / 激活码；规格 docs/internal/LICENSE-INVITE-CODES-20261211.md §5）──

/// 写操作闸门：本机没有有效激活状态 → `LICENSE_REQUIRED`。
///
/// **诚实定位**（与 `aibox_core::license` 顶部注释同一口径）：这是「引导付费」不是 DRM。
/// 闸门放在**命令层**而不是前端：光改 UI 绕不过去；但改本地 JSON 能绕过——这是刻意接受的。
///
/// ## 拦了哪些（会写本机 或 拉起外部进程）
/// - `download_start` —— 下载安装包（写 `~/.aibox/cache`，安装链第一步）
/// - `exec_install` —— 执行安装器（**拉起外部进程**）
/// - `config_write` —— 写第三方应用配置文件（写本机 + 可能写用户 key）
/// - `install_record` —— 写 `~/.aibox/install-manifest.json`
/// - `prefetch_start` —— 空闲预下载主安装包（为安装做准备）
/// - `manage_backup` —— 备份 dataPaths（写 `~/.aibox/backup`）
/// - `selfupdate_stage` —— 下载新版本（写 `~/.aibox/updates`）
/// - `selfupdate_apply` —— 换文件升级自身
/// - `selfupdate_rollback` —— 换文件退回旧版
/// - `selfupdate_idle_apply` —— 空闲静默升级（同上）
///
/// ## 放了哪些（只读 / 无副作用 / 必须永远可用）
/// - 列表与详情：`registry_index` / `registry_app` / `scan_system` / `path_exists` / `app_signature`
/// - 诊断与自检：`net_probe` / `netdoctor_run` / `diag_export` / `task_log_read` / `probe_run`
///   （`probe_run` 只跑版本探测命令，属「自检」，不装不写）
/// - 看更新状态：`update_check` / `check_app_updates` / `selfupdate_status` / `selfupdate_check` /
///   `selfupdate_notice`
/// - 看邀请码状态与激活本身：`license_state` / `license_activate` / `license_restore` / `license_refresh`
/// - 用户偏好（**不是产品价值**，锁了只会让人连退路都没有）：
///   `ui_lang_*` / `net_region_set` / `net_use_system_proxy_set` / `autostart_*` /
///   `selfupdate_auto_set` / `selfupdate_source_set` / `prefetch_get` / `prefetch_set` /
///   `telemetry_*` / `tray_sync` / `reveal_dir`
/// - 取消与退出：`download_cancel` / `exec_cancel` / `app_quit`（**永远不许把人卡住**）
/// - 恒暂停的写操作：`manage_remove` / `manage_restore` / `manage_restore_preview`
///   另由 `MANAGE_REMOVE_PAUSED` / `RESTORE_AUTOMATIC_PAUSED` 拒绝，天然不写任何东西。
///
/// 注释里的这份清单就是**唯一真源**：加新命令时按「会写本机 or 拉起外部进程」这一条判断。
fn require_license() -> CoreResult<()> {
    // 总闸默认关（下载即用）。只有服务端明确要求激活时才拦——这是产品定位，
    // 不是安全边界：真正的凭证校验在本地令牌验签（`license::active()`）。
    if !license::gate_required() {
        return Ok(());
    }
    if license::active() {
        return Ok(());
    }
    Err(CoreError::new(
        license::LICENSE_REQUIRED,
        "This action needs an activated invite code",
    ))
}

/// 激活状态视图（**只回末 4 位码 + 指紋前 8 位**，不回完整码与完整指紋）。
///
/// 完整 deviceHash 对用户没有意义（他也核对不了），回全文只是给了旁人一个可抄的标识；
/// 码是用户自己的，但屏幕上显示全文没有必要 —— 末 4 位够他自己确认「是这一张」。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LicenseView {
    /// 本地票据**验签通过**（= 命令层闸门放行）
    pub active: bool,
    /// 码末 4 位（未激活 → 缺省）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_tail: Option<String>,
    /// 设备指紋前 8 位（用于「同一台机器」的自证；未激活也给，界面可展示）
    pub device_hash_prefix: String,
    /// 拿到这张令牌的本地时间（epoch ms；v2 里叫 `obtainedAt`）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activated_at: Option<u64>,
    /// 指紋是回落值（取不到硬件 UUID）→ 界面提示「换主板/重装可能要重新启用」
    pub weak_fingerprint: bool,
    /// 最近一次静默校验成功时间（epoch ms）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_verified_at_ms: Option<u64>,
    /// 令牌快到期（`exp - now < 5 天`）→ 界面提示「請聯網以延長授權」
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_soon: Option<bool>,
    /// 令牌过期时间（epoch ms；只在已激活时给）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    /// 这条码的附加文本（抽奖号之类；没有内容时不给字段，界面就不渲染那一块）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<String>,
    /// 这台机器的 ID（完整 deviceHash，64 位 hex）——**用户要把它复制给客服**。
    ///
    /// 为什么破例回全文（其余字段都只回片段）：这是用户求助时唯一的身份凭证，
    /// 只给前 8 位，客服就没法定位到具体那台机器、也就没法给它定点发码。
    /// 它是本地算出的哈希，不含原始硬件信息；能拿到它的人本来就能看到这台机器。
    pub device_id: String,
    /// 码的有效期（epoch ms；0/缺省 = 不限期）。服务端说了算，客户端只展示。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code_expires_at: Option<u64>,
    /// 服务端总闸：现在是否「没有激活码就不能用」（默认 false = 下载即用）
    pub gate_required: bool,
}

/// 读激活状态（**只读**；启动首屏与设置页都用它）。
fn license_view() -> CoreResult<LicenseView> {
    let state = license::state();
    // 票据存在≠激活：只有当令牌**验签通过**时才算（改一位就立即降未激活）。
    let payload = state.as_ref().and_then(|s| s.payload());
    let active = payload.is_some();
    // 已激活时直接用落盘的那份指紋：`device_id()` 在 macOS 要 spawn 一次 `ioreg`，
    // 而界面会周期性回读（吊销后一分钟内要能自己变诚实的「未启用」），没必要每分钟起子进程。
    let (hash, weak) = match state.as_ref() {
        Some(s) => (s.device_hash.clone(), s.weak()),
        None => {
            let d = license::device_id()?;
            (d.hash, d.weak)
        }
    };
    let code_tail = if active {
        state.as_ref().map(|s| license::code_tail(&s.code))
    } else {
        None
    };
    let activated_at = if active {
        state.as_ref().map(|s| s.obtained_at)
    } else {
        None
    };
    Ok(LicenseView {
        active,
        code_tail,
        device_hash_prefix: hash.chars().take(8).collect(),
        activated_at,
        weak_fingerprint: weak,
        last_verified_at_ms: state
            .as_ref()
            .and_then(|s| s.last_verified_at_ms)
            .filter(|_| active),
        expires_soon: payload.as_ref().map(|p| p.expires_soon(now_secs_u64())),
        expires_at: payload.as_ref().map(|p| p.expires_at_ms()),
        // 未激活时不给内容（否则「已吊销但还显示抽奖号」会让人以为码还能用）
        payload: state
            .as_ref()
            .filter(|_| active)
            .map(|s| s.payload.trim().to_string())
            .filter(|p| !p.is_empty()),
        device_id: hash.clone(),
        code_expires_at: state.as_ref().and_then(|s| s.code_expires_at).filter(|_| active),
        gate_required: license::gate_required(),
    })
}

fn now_secs_u64() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 激活状态（只读命令；**闸门本身也依赖它**，所以绝不能拦它）。
#[tauri::command]
pub async fn license_state() -> Cmd<LicenseView> {
    blocking(license_view).await
}

/// 用邀请码激活（必须联网成功一次；失败 → `LICENSE_*` 机器码，TS 翻人话）。
#[tauri::command]
pub async fn license_activate(code: String, os: String, app_version: String) -> Cmd<LicenseView> {
    let os = telemetry::sanitize_text(&os, 32);
    let app_version = telemetry::sanitize_text(&app_version, 32);
    blocking(move || {
        license::activate(&code, &os, &app_version)?;
        license_view()
    })
    .await
}

/// 「這台機器以前啟用過」：按设备指紋找回已绑定的码（重装免码）。
#[tauri::command]
pub async fn license_restore() -> Cmd<LicenseView> {
    blocking(|| {
        license::restore()?;
        license_view()
    })
    .await
}

/// 回读状态 / 手动刷新（**只读**：不发校验请求，避免用户连点把限速打满）。
#[tauri::command]
pub async fn license_refresh() -> Cmd<LicenseView> {
    blocking(license_view).await
}

/// 拉一次「要不要激活才能用」的服务端总闸，落盘后回状态。
///
/// 为什么单独一个命令：这跟授权凭证无关（总闸默认关），但**必须每次启动都问一次**——
/// 运营打开开关后，已经在用的老用户下一次启动就该被要求激活，不能等 6 小时的静默校验。
/// 网络失败保留旧缓存（`LICENSE_GATE_OFFLINE`），界面照旧按缓存值走，不打扰用户。
#[tauri::command]
pub async fn license_gate_refresh() -> Cmd<LicenseView> {
    blocking(|| {
        if let Err(e) = license::refresh_gate() {
            // 问不到 = 保持旧结论。这里只记日志，不弹窗：总闸关的时候用户不该看见任何错误。
            eprintln!("[license] gate refresh failed [{}]: {}", e.code, e.human);
        }
        license_view()
    })
    .await
}

// ── 线上购买（aipay.im；未激活页的第三条路）──────────────────────────
//
// 三个接口都是**只读/建单**，不进 `require_license` 名单（没激活的人才要用它们）。
// 建单只拿收银台链接；真正的「启用」发生在付完款拿到令牌之后（`license_adopt_token`）。

/// 「线上购买开不开卖」（公开只读；界面据此决定按钮能不能点）。
#[tauri::command]
pub async fn license_purchase_config() -> Cmd<license::PurchaseConfig> {
    blocking(license::purchase_config).await
}

/// 建一张支付单（返回收银台链接给界面渲染二维码）。
#[tauri::command]
pub async fn license_purchase_start(os: String, app_version: String) -> Cmd<license::PurchaseOrder> {
    let os = telemetry::sanitize_text(&os, 32);
    let app_version = telemetry::sanitize_text(&app_version, 32);
    blocking(move || license::purchase_start(&os, &app_version)).await
}

/// 查单（界面每 3 秒轮一次；`paid` 时带回邀请码）。
#[tauri::command]
pub async fn license_order_status(reference: String) -> Cmd<license::OrderStatus> {
    blocking(move || license::order_status(&reference)).await
}

/// 用服务端发的令牌完成本机启用（付完款后的最后一步；验签不过就报错）。
#[tauri::command]
pub async fn license_adopt_token(
    code: String,
    token: String,
    payload: Option<String>,
) -> Cmd<LicenseView> {
    // 上限在 core 里再清一次（前端/服务端都不可信）；这里只防一次超大字符串进内存
    let payload = telemetry::sanitize_text(payload.as_deref().unwrap_or(""), 400);
    blocking(move || {
        license::adopt_token(&code, &token, &payload)?;
        license_view()
    })
    .await
}
