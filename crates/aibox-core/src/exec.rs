//! 静默安装执行原语（权限原则：**零提权**——任何步骤要求提权 = 设计缺陷）。
//!
//! - `nsis-silent`：NSIS 静默参数 `/S`（缺省补上）
//! - `npm-prefix`：npm 前缀路线，注入 `npm_config_prefix=~/.aibox/prefix`（不污染系统 PATH）
//! - `script`：脚本/任意命令直跑
//!
//! 约束：超时可配（默认 15min，`AIBOX_EXEC_TIMEOUT_MS` 覆盖）；输出合并截断 4KB；
//! Windows 下 `CREATE_NO_WINDOW`（「0 终端」红线）；
//! 提权失败 → 结构化错误 `EXEC_ELEVATION_REQUIRED`（**绝不自动提权**）。

use std::io::Read;
use std::sync::atomic::Ordering;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::err::{io_err, CoreError, CoreResult};
use crate::paths;

/// 输出截断上限（stdout/stderr 摘要截断 4KB/任务）。
pub const MAX_OUT_BYTES: usize = 4096;

/// 任务类型（ExecTask.kind）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecKind {
    NsisSilent,
    NpmPrefix,
    Script,
}

impl ExecKind {
    pub fn parse(s: &str) -> CoreResult<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "nsis-silent" => Ok(ExecKind::NsisSilent),
            "npm-prefix" => Ok(ExecKind::NpmPrefix),
            "script" => Ok(ExecKind::Script),
            other => Err(CoreError::new(
                "EXEC_BAD_KIND",
                format!("Unknown exec kind: {other} (expected nsis-silent|npm-prefix|script)"),
            )),
        }
    }
}

/// 执行参数（ExecTask；probe 字段由 `probe_run` 阶段消费，此处不执行）。
pub struct ExecSpec {
    pub id: String,
    pub kind: ExecKind,
    pub exe: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    /// 本包 `requires.python`（registry 原文）——安装子进程 PATH 按约束选 python 目录；
    /// None/空/无法识别 → 取最高可跑（现状语义）。
    pub requires_python: Option<String>,
    /// 本包 `requires.node`（同上，选 node 目录）。
    pub requires_node: Option<String>,
}

/// 执行结果（`{code, out}`；`timed_out` 供日志/事件区分）。
#[derive(Debug, Clone, Serialize)]
pub struct ExecOutcome {
    pub code: i32,
    pub out: String,
    pub timed_out: bool,
    /// **被用户取消**（安装进程已被杀掉，不是自己退出的）
    pub cancelled: bool,
}

/// login shell 判定（`bash -lc` / `zsh -l -c` / `--login`）：脚本文本是最后一个参数，
/// shell 开关在它之前。
fn is_login_shell(program: &str, args: &[String]) -> bool {
    if args.len() < 2 {
        return false;
    }
    let shell = std::path::Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if !matches!(shell, "bash" | "sh" | "zsh" | "dash" | "ksh") {
        return false;
    }
    args[..args.len() - 1].iter().any(|a| {
        (a.starts_with('-') && !a.starts_with("--") && a.contains('l')) || a == "--login"
    })
}

/// 把最优 python/node 目录写进 login shell 脚本的**首行**（纯参数变换，单测锁语义）。
///
/// 为什么不能只靠 env PATH：macOS `/etc/profile` 的 path_helper 与用户 profile（uv 的
/// `~/.local/bin/env`）会**重排** PATH —— 实测注入目录被挤到末尾，`python3` 仍解析到
/// `~/.local/bin` 的坏软链（rc=137）。首行 export 在 profile 之后执行 → 仍然最前；
/// 非 login shell 不需要（env PATH 原样生效，见 `scan::tool_path_env_with`）。
pub fn inject_login_shell_prefix(args: &mut [String], program: &str, dirs: &[std::path::PathBuf]) {
    if dirs.is_empty() || !is_login_shell(program, args) {
        return;
    }
    let sep = if cfg!(windows) { ';' } else { ':' };
    let prefix = dirs
        .iter()
        .map(|d| d.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(&sep.to_string());
    if let Some(script) = args.last_mut() {
        *script = format!("export PATH=\"{prefix}:$PATH\"\n{script}");
    }
}

/// 按 kind 计算最终参数（纯函数，单测锁语义）。
/// - nsis-silent：确保含 `/S`（NSIS 静默安装，不弹 UI）
/// - npm-prefix：保留原参数（`--prefix` 注入在 env 层，避免与显式参数冲突）
/// - script：原样
pub fn build_args(kind: ExecKind, args: &[String]) -> Vec<String> {
    let mut out = args.to_vec();
    if kind == ExecKind::NsisSilent {
        let has_silent = out
            .iter()
            .any(|a| a == "/S" || a == "-S" || a.eq_ignore_ascii_case("/silent"));
        if !has_silent {
            out.push("/S".to_string());
        }
    }
    out
}

/// 超时毫秒（`AIBOX_EXEC_TIMEOUT_MS` 覆盖，默认 15 分钟）。
pub fn timeout_from_env() -> Duration {
    let ms = std::env::var("AIBOX_EXEC_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(900_000);
    Duration::from_millis(ms)
}

/// 截断到 ≤ `max` 字节（UTF-8 字符边界安全）：**掠头去尾都保留**——
/// pip/编译器的报错常在输出尾部（如 `requires a different Python`），
/// 只留头部会让前端的人话兜底（`pythonGuidanceOf`）失配。头尾对半 +
/// 中间插截断标记；上限极小（放不下标记）时退化为纯头部截断。
pub fn truncate_utf8(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let marker = format!("\n...[truncated, {} bytes total]\n", s.len());
    truncate_head_tail(s, max, &marker)
}

/// 掠头去尾式截断核心：头尾对半 + 中间插 `marker`，总长 ≤ `max`，
/// UTF-8 字符边界安全（头向下取整、尾向上取整，只缩不超）。
pub(crate) fn truncate_head_tail(s: &str, max: usize, marker: &str) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let budget = max.saturating_sub(marker.len());
    if budget < 2 {
        // 上限放不下「头 + 标记 + 尾」→ 退化为纯头部截断（仍 ≤ max、边界安全）
        let mut end = max;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        return s[..end].to_string();
    }
    let head_len = budget / 2;
    let tail_len = budget - head_len;
    let mut head_end = head_len;
    while head_end > 0 && !s.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = s.len() - tail_len;
    while tail_start < s.len() && !s.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    format!("{}{}{}", &s[..head_end], marker, &s[tail_start..])
}

/// npm 前缀路线的默认 cwd：`~/.aibox/prefix`（隔离原则，不写系统目录）。
pub fn npm_prefix_dir() -> std::path::PathBuf {
    paths::aibox_root().join("prefix")
}

/// 通用子进程执行（带超时/输出收集/4KB 截断；`elevation_guard` 仅安装路径启用）。
pub struct CommandSpec<'a> {
    pub program: &'a str,
    pub args: &'a [String],
    pub cwd: Option<std::path::PathBuf>,
    pub env: &'a [(String, String)],
    pub timeout: Duration,
    /// 零提权红线：识别提权类失败 → `EXEC_ELEVATION_REQUIRED`
    pub elevation_guard: bool,
}

/// 执行安装（同步；调用方负责放入 spawn_blocking）。
pub fn run(spec: &ExecSpec) -> CoreResult<ExecOutcome> {
    run_with_timeout(spec, timeout_from_env())
}

/// 带**取消标志**的执行：用户点「取消」时，置位标志 → 轮询循环杀掉子进程 → 返回 `cancelled: true`。
///
/// 为什么需要：前端停止编排 ≠ 安装进程退出。没有这一步，用户点完取消立刻重试，
/// 第二个安装器会和第一个并发跑（互相覆盖同一批文件）。
pub fn run_cancellable(
    spec: &ExecSpec,
    timeout: Duration,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> CoreResult<ExecOutcome> {
    let mut args = build_args(spec.kind, &spec.args);
    let cwd = match &spec.cwd {
        Some(c) => Some(paths::expand(c)),
        None if spec.kind == ExecKind::NpmPrefix => {
            let p = npm_prefix_dir();
            let _ = paths::ensure_dir(&p);
            Some(p)
        }
        None => std::env::current_dir().ok(),
    };
    // 按任务 requires 约束挑 python/node 目录：前置进子进程 PATH；login shell 另需写进脚本首行
    let py_req = spec.requires_python.as_deref().and_then(crate::scan::VersionReq::parse);
    let node_req = spec.requires_node.as_deref().and_then(crate::scan::VersionReq::parse);
    let tool_dirs = crate::scan::exec_tool_dirs(py_req.as_ref(), node_req.as_ref());
    let mut env = crate::scan::tool_path_env_with(&tool_dirs, &std::env::var("PATH").unwrap_or_default());
    if spec.kind == ExecKind::NpmPrefix && !args.iter().any(|a| a.starts_with("--prefix")) {
        env.push((
            "npm_config_prefix".into(),
            npm_prefix_dir().to_string_lossy().into_owned(),
        ));
    }
    inject_login_shell_prefix(&mut args, &spec.exe, &tool_dirs);
    run_command_cancellable(
        &CommandSpec {
            program: &spec.exe,
            args: &args,
            cwd,
            env: &env,
            timeout,
            elevation_guard: true,
        },
        cancel,
    )
}

/// 带显式超时的执行（单测用短超时，避免进程级 env 竞态）。
pub fn run_with_timeout(spec: &ExecSpec, timeout: Duration) -> CoreResult<ExecOutcome> {
    let args = build_args(spec.kind, &spec.args);

    // cwd：显式优先；npm-prefix 默认落本地前缀目录
    let cwd = match &spec.cwd {
        Some(c) => Some(paths::expand(c)),
        None if spec.kind == ExecKind::NpmPrefix => {
            let p = npm_prefix_dir();
            let _ = paths::ensure_dir(&p);
            Some(p)
        }
        None => std::env::current_dir().ok(),
    };

    // 按任务 requires 约束挑工具目录；npm 前缀注入（仅当调用方没显式给 --prefix）+ PATH 前置
    let py_req = spec.requires_python.as_deref().and_then(crate::scan::VersionReq::parse);
    let node_req = spec.requires_node.as_deref().and_then(crate::scan::VersionReq::parse);
    let tool_dirs = crate::scan::exec_tool_dirs(py_req.as_ref(), node_req.as_ref());
    let mut env = crate::scan::tool_path_env_with(&tool_dirs, &std::env::var("PATH").unwrap_or_default());
    if spec.kind == ExecKind::NpmPrefix && !args.iter().any(|a| a.starts_with("--prefix")) {
        env.push((
            "npm_config_prefix".into(),
            npm_prefix_dir().to_string_lossy().into_owned(),
        ));
    }
    let mut args = args;
    inject_login_shell_prefix(&mut args, &spec.exe, &tool_dirs);

    let outcome = run_command(&CommandSpec {
        program: &spec.exe,
        args: &args,
        cwd,
        env: &env,
        timeout,
        elevation_guard: true,
    })?;

    Ok(outcome)
}

/// 跑一个命令：spawn → 收集 stdout/stderr → 超时杀 → 截断 4KB。
pub fn run_command(cs: &CommandSpec<'_>) -> CoreResult<ExecOutcome> {
    run_command_cancellable(cs, None)
}

/// 跑一个命令（可取消）：轮询时同时看取消标志 → 置位则**杀掉子进程**并回报 `cancelled`。
///
/// 注意：`child.kill()` 只杀直接子进程；安装器自己再派的孙进程（如 msiexec 的服务）
/// 未必随之退出 —— 已知边界，Windows 上要彻底断进程树需要 Job Object（成本高，暂不做）。
pub fn run_command_cancellable(
    cs: &CommandSpec<'_>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> CoreResult<ExecOutcome> {
    run_command_with_cap(cs, cancel, MAX_OUT_BYTES)
}

/// 跑一个命令，输出上限由调用方给（版本探针要读到整份 JSON 才能匹配）。
///
/// 为什么需要：`MAX_OUT_BYTES`（4KB）是为「展示给用户看的安装器输出」定的，
/// 截断时**保留头尾**，中段丢掉。拿它去做 `expect` 正则匹配就等于「内容一长，
/// 中间那行版本号就没了」。真机现场（mac, 2026-12-10）：SillyTavern 的
/// `package.json` 约 12KB，`"version"` 在第 118 行（正中段）→ 每次升级都
/// `PROBE_MISMATCH`，界面却显示「網路好像有問題」，用户被指去切地区。
pub fn run_command_with_cap(
    cs: &CommandSpec<'_>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    out_cap: usize,
) -> CoreResult<ExecOutcome> {
    let mut cmd = Command::new(cs.program);
    cmd.args(cs.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = &cs.cwd {
        cmd.current_dir(cwd);
    }
    for (k, v) in cs.env {
        cmd.env(k, v);
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // 0x08000000 = CREATE_NO_WINDOW：不弹终端窗口（0 终端红线）
        cmd.creation_flags(0x0800_0000);
    }

    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => CoreError::new(
            "EXEC_NOT_FOUND",
            format!("Program not found: {} ({})", cs.program, e),
        ),
        std::io::ErrorKind::PermissionDenied => CoreError::new(
            "EXEC_SPAWN_FAILED",
            format!("Not allowed to run {}: {}", cs.program, e),
        ),
        _ => io_err(format!("spawn {}", cs.program), e),
    })?;

    let mut out_buf: Vec<u8> = Vec::new();
    let (tx_o, rx_o) = std::sync::mpsc::channel::<Vec<u8>>();
    let (tx_e, rx_e) = std::sync::mpsc::channel::<Vec<u8>>();

    if let Some(mut so) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = so.read_to_end(&mut b);
            let _ = tx_o.send(b);
        });
    }
    if let Some(mut se) = child.stderr.take() {
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = se.read_to_end(&mut b);
            let _ = tx_e.send(b);
        });
    }

    let deadline = Instant::now() + cs.timeout;
    let mut timed_out = false;
    let mut cancelled = false;
    let status_opt = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                // 用户取消 → 立刻杀掉安装进程（前端不能只停编排）
                if let Some(flag) = cancel {
                    if flag.load(Ordering::Relaxed) {
                        cancelled = true;
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                }
                if Instant::now() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(io_err("wait for installer", e)),
        }
    };

    // 收集输出（读线程随子进程退出 EOF）
    // 取消时只等很短：被杀进程的输出没价值，且孙进程可能仍持有管道（等满 5+5 秒会让「取消」感觉很慢）
    let out_wait = if cancelled {
        Duration::from_millis(500)
    } else {
        Duration::from_secs(5)
    };
    if let Ok(b) = rx_o.recv_timeout(out_wait) {
        out_buf.extend_from_slice(&b);
    }
    if let Ok(b) = rx_e.recv_timeout(out_wait) {
        out_buf.extend_from_slice(&b);
    }

    let raw = String::from_utf8_lossy(&out_buf);
    let out = truncate_utf8(&raw, out_cap);

    if cancelled {
        return Ok(ExecOutcome {
            code: -1,
            out: format!("{out}\n...[cancelled by user]"),
            timed_out: false,
            cancelled: true,
        });
    }

    if timed_out {
        return Ok(ExecOutcome {
            code: -1,
            out: format!("{out}\n...[timed out after {:?}]", cs.timeout),
            timed_out: true,
            cancelled: false,
        });
    }

    let status = status_opt.expect("exit status present when not timed out");
    let code = status.code().unwrap_or(-1);

    // 零提权红线：识别「需要管理员」类失败 → 结构化错误（绝不自动提权）
    if cs.elevation_guard && code != 0 {
        let lower = raw.to_ascii_lowercase();
        if code == 740
            || lower.contains("requires elevation")
            || lower.contains("require administrator")
            || lower.contains("requested operation requires elevation")
            || lower.contains("access is denied")
        {
            return Err(CoreError::new(
                "EXEC_ELEVATION_REQUIRED",
                format!(
                    "This step needs administrator rights, but AiBOX never runs elevated. Exit code {code}. Output: {}",
                    truncate_utf8(&raw, 512).replace('\n', " ")
                ),
            ));
        }
    }

    Ok(ExecOutcome {
        code,
        out,
        timed_out: false,
        cancelled: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(kind: ExecKind, exe: &str, args: &[&str]) -> ExecSpec {
        ExecSpec {
            id: "t1".into(),
            kind,
            exe: exe.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
            cwd: None,
            requires_python: None,
            requires_node: None,
        }
    }

    #[test]
    fn nsis_adds_capital_s_once() {
        let args = vec!["/D=C:\\App".to_string()];
        assert_eq!(
            build_args(ExecKind::NsisSilent, &args),
            vec!["/D=C:\\App", "/S"]
        );
        let args2 = vec!["/S".to_string()];
        assert_eq!(build_args(ExecKind::NsisSilent, &args2), vec!["/S"]);
        // script 不动参数
        assert_eq!(
            build_args(ExecKind::Script, &["a".to_string()]),
            vec!["a".to_string()]
        );
    }

    #[test]
    fn kind_parse_and_reject() {
        assert_eq!(
            ExecKind::parse("nsis-silent").unwrap(),
            ExecKind::NsisSilent
        );
        assert_eq!(ExecKind::parse("NPM-Prefix").unwrap(), ExecKind::NpmPrefix);
        assert!(ExecKind::parse("msi").is_err());
    }

    #[test]
    fn truncate_utf8_respects_boundary() {
        assert_eq!(truncate_utf8("hello", 100), "hello");
        let long = "中".repeat(100); // 300 bytes
        let t = truncate_utf8(&long, 50);
        assert!(t.len() <= 50, "len={}", t.len());
        assert!(t.contains("[truncated"));
        // 不 panic = 字符边界处理正确（头尾切点都在字符边界上）
    }

    #[test]
    fn truncate_utf8_keeps_tail_for_guidance() {
        // pip 报错常在长输出尾部：截断后尾部目标串必须存活，
        // 否则前端 pythonGuidanceOf 匹配不到 → 人话兑底失配
        let tail = "ERROR: Package 'nanobot-ai' requires a different Python: 3.9.6 not in '>=3.11'";
        let mut s = "head-line\n".to_string();
        s.push_str(&"x".repeat(10_000));
        s.push('\n');
        s.push_str(tail);
        let t = truncate_utf8(&s, 4096);
        assert!(t.len() <= 4096, "len={}", t.len());
        assert!(t.starts_with("head-line"), "头部保留");
        assert!(t.contains(tail), "尾部目标串保留: {}", &t[t.len().saturating_sub(120)..]);
        assert!(t.contains("[truncated"));
    }

    #[test]
    fn truncate_utf8_tiny_max_degrades_to_head() {
        // 上限连标记都放不下 → 纯头部截断，仍 ≤ max 且不切字符边界
        let s = "中".repeat(100);
        let t = truncate_utf8(&s, 10);
        assert!(t.len() <= 10, "len={}", t.len());
    }

    #[cfg(unix)]
    #[test]
    fn script_runs_and_captures_exit_code() {
        let out = run(&spec(
            ExecKind::Script,
            "sh",
            &["-c", "echo out; echo err 1>&2; exit 3"],
        ))
        .unwrap();
        assert_eq!(out.code, 3);
        assert!(out.out.contains("out"));
        assert!(out.out.contains("err"));
        assert!(!out.timed_out);
    }

    #[cfg(unix)]
    #[test]
    fn npm_prefix_injects_env() {
        let out = run(&spec(
            ExecKind::NpmPrefix,
            "sh",
            &["-c", "echo $npm_config_prefix"],
        ))
        .unwrap();
        assert!(out.out.contains(".aibox/prefix"), "got: {}", out.out);
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_and_marks() {
        let out = run_with_timeout(
            &spec(ExecKind::Script, "sh", &["-c", "sleep 10"]),
            Duration::from_millis(400),
        )
        .unwrap();
        assert!(out.timed_out);
        assert_eq!(out.code, -1);
        assert!(out.out.contains("timed out"));
    }

    #[cfg(unix)]
    #[test]
    fn output_is_truncated_to_4kb() {
        // ~24KB 输出 + 尾部独有标记（尾部必须存活）
        let out = run(&spec(
            ExecKind::Script,
            "sh",
            &[
                "-c",
                "i=0; while [ $i -lt 3000 ]; do echo aaaaaaaa; i=$((i+1)); done; echo TAIL_UNIQUE_MARKER",
            ],
        ))
        .unwrap();
        assert!(out.out.len() <= MAX_OUT_BYTES, "len={}", out.out.len());
        assert!(out.out.contains("[truncated"));
        assert!(out.out.contains("TAIL_UNIQUE_MARKER"), "尾部必须保留");
        assert!(out.out.starts_with("aaaaaaaa"), "头部必须保留");
    }

    #[cfg(unix)]
    #[test]
    fn missing_exe_is_structured_error() {
        let e = run(&spec(ExecKind::Script, "/no/such/binary-xyz", &[])).unwrap_err();
        assert_eq!(e.code, "EXEC_NOT_FOUND");
        assert!(!e.human.is_empty());
    }
}

#[cfg(test)]
mod cancel_tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    /// 跨平台「可取消的长命令」：Windows 没有 `sh`；`ping.exe` 系统自带且**直接就是子进程**
    /// （`child.kill()` 直达，不会像 `cmd /C ping` 那样留下挂 30 秒的孙进程）。
    /// unix 沿用 `sh -c 'exec sleep 30'`（exec 让 sh 自己变成 sleep，同样是直接子进程）。
    fn long_sleep_spec() -> ExecSpec {
        #[cfg(windows)]
        let (exe, args) = (
            "ping",
            vec!["-n".to_string(), "30".to_string(), "127.0.0.1".to_string()],
        );
        #[cfg(not(windows))]
        let (exe, args) = ("sh", vec!["-c".to_string(), "exec sleep 30".to_string()]);
        ExecSpec {
            id: "t".into(),
            kind: ExecKind::Script,
            exe: exe.to_string(),
            args,
            cwd: None,
            requires_python: None,
            requires_node: None,
        }
    }

    /// 跨平台「立刻成功退出（code 0）」的命令（unix `sh -c 'exit 0'`；windows `cmd /C exit 0`，
    /// `exit` 是 cmd 内建 → 不派生孙进程）。
    fn instant_ok_spec() -> ExecSpec {
        #[cfg(windows)]
        let (exe, args) = (
            "cmd",
            vec!["/C".to_string(), "exit".to_string(), "0".to_string()],
        );
        #[cfg(not(windows))]
        let (exe, args) = ("sh", vec!["-c".to_string(), "exit 0".to_string()]);
        ExecSpec {
            id: "t".into(),
            kind: ExecKind::Script,
            exe: exe.to_string(),
            args,
            cwd: None,
            requires_python: None,
            requires_node: None,
        }
    }

    /// 用户取消 → 子进程被杀、如实回报 cancelled（而不是当成失败）。
    #[test]
    fn cancel_kills_child_and_reports_cancelled() {
        let flag = Arc::new(AtomicBool::new(false));
        let f2 = flag.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            f2.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();
        let out = run_cancellable(&long_sleep_spec(), Duration::from_secs(30), Some(&flag)).unwrap();
        assert!(out.cancelled, "应报告 cancelled");
        assert!(!out.timed_out);
        assert!(started.elapsed() < Duration::from_secs(10), "应很快返回");
    }

    /// 不取消 → 正常跑完，cancelled=false。
    #[test]
    fn normal_run_is_not_cancelled() {
        let flag = AtomicBool::new(false);
        let out =
            run_cancellable(&instant_ok_spec(), Duration::from_secs(10), Some(&flag)).unwrap();
        assert!(!out.cancelled);
        assert_eq!(out.code, 0);
    }
}

/// 用户工具发现 → 子进程 PATH 注入（exec 侧）。
#[cfg(test)]
mod tool_path_tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aibox-exectool-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    fn write_exe(dir: &PathBuf, name: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// login shell 判定：`bash -lc` 认，`sh -c` 不认，非 shell 不认，没目录不注入。
    #[test]
    fn login_shell_prefix_only_for_login_shells() {
        let dirs = vec![PathBuf::from("/opt/tools/bin")];

        let mut a = vec!["-lc".to_string(), "echo hi".to_string()];
        inject_login_shell_prefix(&mut a, "bash", &dirs);
        assert_eq!(
            a[1],
            "export PATH=\"/opt/tools/bin:$PATH\"\necho hi",
            "login shell 脚本首行注入"
        );

        let mut b = vec!["-c".to_string(), "echo hi".to_string()];
        inject_login_shell_prefix(&mut b, "sh", &dirs);
        assert_eq!(b[1], "echo hi", "非 login shell 走 env PATH，不动脚本");

        let mut c = vec!["-l".to_string(), "-c".to_string(), "echo hi".to_string()];
        inject_login_shell_prefix(&mut c, "/bin/zsh", &dirs);
        assert!(c[2].starts_with("export PATH="), "`zsh -l -c` 也算 login shell");

        let mut d = vec!["/S".to_string()];
        inject_login_shell_prefix(&mut d, "setup.exe", &dirs);
        assert_eq!(d[0], "/S", "非 shell 不动");

        let mut e = vec!["-lc".to_string(), "echo hi".to_string()];
        inject_login_shell_prefix(&mut e, "bash", &[]);
        assert_eq!(e[1], "echo hi", "没发现工具目录就不注入");
    }

    /// 注入的目录必须**在 profile 之后仍然最前**：mac `bash -lc` 会经 path_helper 重排 PATH，
    /// 只靠 env 会被挤到末尾（实测 `python3` 仍解析到 `~/.local/bin` 的坏软链）。
    #[cfg(unix)]
    #[test]
    fn login_shell_prefix_survives_profile_reorder() {
        let dir = tmp_dir("loginsh");
        write_exe(&dir, "aibox-fake-tool", "#!/bin/sh\necho injected\n");
        let mut args = vec![
            "-lc".to_string(),
            "command -v aibox-fake-tool || echo missing".to_string(),
        ];
        inject_login_shell_prefix(&mut args, "bash", &[dir.clone()]);
        let out = run_command(&CommandSpec {
            program: "bash",
            args: &args,
            cwd: None,
            env: &crate::scan::tool_path_env_with(
                &[dir.clone()],
                &std::env::var("PATH").unwrap_or_default(),
            ),
            timeout: Duration::from_secs(10),
            elevation_guard: false,
        })
        .unwrap();
        assert_eq!(out.code, 0, "{}", out.out);
        assert!(out.out.contains("aibox-fake-tool"), "login shell 要用上注入目录: {}", out.out);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 非 login shell：env PATH 前置直接生效（子进程能解析到注入目录里的程序）。
    #[cfg(unix)]
    #[test]
    fn env_injection_reaches_subprocess() {
        let dir = tmp_dir("envinj");
        write_exe(&dir, "aibox-fake-py", "#!/bin/sh\necho ok\n");
        let env = crate::scan::tool_path_env_with(
            &[dir.clone()],
            &std::env::var("PATH").unwrap_or_default(),
        );
        let out = run_command(&CommandSpec {
            program: "sh",
            args: &["-c".to_string(), "command -v aibox-fake-py".to_string()],
            cwd: None,
            env: &env,
            timeout: Duration::from_secs(10),
            elevation_guard: false,
        })
        .unwrap();
        assert_eq!(out.code, 0, "{}", out.out);
        assert!(out.out.contains("aibox-fake-py"), "{}", out.out);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 真实安装路径端到端：注入 PATH 后，子进程里的 `python3` **解析到注入目录**（且真能跑）。
    ///
    /// 断言用 `shutil.which`（PATH 解析结果）而不是 `sys.executable`——后者可能是
    /// 符号链接指向的真实路径（`/usr/local/bin/python3` → toolcache 里的 `python3.12`），
    /// 那不是我们注入的目录，拿它断言会在不同机器上假失败。
    #[cfg(unix)]
    #[test]
    fn injected_python_is_usable_by_subprocess() {
        let dirs = crate::scan::exec_tool_dirs(None, None);
        if dirs.is_empty() {
            return; // 本机一个 python 都没发现（不臆造）
        }
        let out = run_command(&CommandSpec {
            program: "sh",
            args: &[
                "-c".to_string(),
                "python3 -c 'import shutil; print(shutil.which(\"python3\"))'".to_string(),
            ],
            cwd: None,
            env: &crate::scan::tool_path_env_with(
                &dirs,
                &std::env::var("PATH").unwrap_or_default(),
            ),
            timeout: Duration::from_secs(10),
            elevation_guard: false,
        })
        .unwrap();
        assert_eq!(out.code, 0, "注入后 python3 必须能跑: {}", out.out);
        let resolved = out.out.trim().lines().last().unwrap_or_default().trim();
        assert!(resolved.starts_with('/'), "which(python3): {resolved}");
        // 解析到的必须住在我们注入的某个目录里
        let parent = std::path::Path::new(resolved)
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_default();
        assert!(
            dirs.contains(&parent),
            "python3 来自注入目录 {parent:?}（候选 {dirs:?}）"
        );
    }
}
