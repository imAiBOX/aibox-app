//! 任务日志落盘（`~/.aibox/logs/<app>/<date>-<task>.log`）。
//!
//! - INFO 级默认：一行一条，`[UTC 时间戳] 内容`；
//! - exec：命令 / 退出码 / stdout+stderr 摘要（调用方保证 ≤4KB）；
//! - download：通道 / 进度终态 / sha 结果；
//! - 诊断包（`diagzip::default_inputs`）walk `logs/**` 收录本目录；
//! - 落盘 best-effort：失败绝不阻断主流程（日志只是可观测性）；
//! - **读取侧（GUI「查看日志」面板的数据源）**：[`read_tail`] ——
//!   面板展示的是磁盘日志（真源），`log_line` 事件缓冲只是叠加层。

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::fsops;
use crate::paths;

/// 单条日志行上限（截断保护，避免异常输出撑爆日志）。
const MAX_LINE_BYTES: usize = 8 * 1024;

/// 文件名/目录名清洗：仅保留 `[A-Za-z0-9._-]`，其余替换为 `-`；
/// 清洗后为空或全是点（`.`/`..`）→ `unknown`（防路径穿越）。
pub fn sanitize(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() || trimmed.trim_matches('.').is_empty() {
        "unknown".to_string()
    } else {
        trimmed
    }
}

/// 日志文件路径（根目录可注入，单测离线）：`<root>/<app>/<date>-<task>.log`。
pub fn log_file_at(root: &Path, app: &str, date: &str, task: &str) -> PathBuf {
    root.join(sanitize(app))
        .join(format!("{}-{}.log", sanitize(date), sanitize(task)))
}

/// UTC 时间戳 `YYYY-MM-DDTHH:MM:SSZ`（与日期同源，均按 UTC）。
pub fn utc_stamp() -> String {
    let ms = crate::registry::now_ms();
    let secs = (ms / 1000) as u64;
    let tod = secs % 86_400;
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        fsops::today_date(),
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}

/// 追加一行到任务日志（根/日期可注入，单测离线）。
/// 返回落盘路径（失败 → `None`，不 panic 不阻断）。
pub fn append_at(root: &Path, date: &str, app: &str, task: &str, line: &str) -> Option<PathBuf> {
    let path = log_file_at(root, app, date, task);
    let parent = path.parent()?;
    let _ = std::fs::create_dir_all(parent);
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok()?;
    let body = truncate_line(line, MAX_LINE_BYTES);
    writeln!(f, "[{}] {}", utc_stamp(), body).ok()?;
    Some(path)
}

/// 追加一行到 `~/.aibox/logs/<app>/<date>-<task>.log`（best-effort）。
pub fn append(app: &str, task: &str, line: &str) -> Option<PathBuf> {
    append_at(&paths::logs_dir(), &fsops::today_date(), app, task, line)
}

/// 单行截断（超长加标记；UTF-8 字符边界安全）：**掠头去尾都保留**——
/// 行尾常是报错结论（exec 行的 out 尾部），与 `exec::truncate_utf8` 同语义。
fn truncate_line(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let marker = format!("...[truncated, {} bytes total]", s.len());
    crate::exec::truncate_head_tail(s, max, &marker)
}

/// 任务名（DownloadTask/ExecTask id）→ 日志安全段。
pub fn task_file_stem(task: &str) -> String {
    sanitize(task)
}

/// 读取窗口（面板展示）：磁盘日志全量落盘，面板只给 4KB 展示窗口，
/// 用 [`crate::exec::truncate_utf8`] 掠头去尾（与 exec 摘要同一语义，不重复实现）。
const PANEL_WINDOW_BYTES: usize = 4096;
/// 读取上限：超大日志只取尾部 256KB 再进展示窗口（防异常日志撑爆 IPC）。
const READ_WINDOW_BYTES: u64 = 256 * 1024;

/// 日期段 `YYYY-MM-DD`（10 字节，第 5/8 位是 `-`，其余为数字）。
fn is_date_prefix(b: &[u8]) -> bool {
    b.len() >= 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
}

/// 文件名是否属于任务 `task`：`<YYYY-MM-DD>-<task>.log`（日期恰 10 字节）。
/// 必须整段匹配 task（`2026-12-03-aider-mac.log` 不算 task=`mac`）。
fn name_matches_task(file_name: &str, task: &str) -> bool {
    let Some(stem) = file_name.strip_suffix(".log") else {
        return false;
    };
    let bytes = stem.as_bytes();
    bytes.len() > 11
        && is_date_prefix(bytes)
        && bytes[10] == b'-'
        && &stem[11..] == task
}

/// 收集目录下所有 `.log` 候选（含 mtime，排序用）。
fn collect_logs(dir: &Path, out: &mut Vec<(SystemTime, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("log") {
            continue;
        }
        let mtime = std::fs::metadata(&p)
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        out.push((mtime, p));
    }
}

/// 找任务日志文件（面板数据源选择规则，可单测）：
///
/// 1. 优先**精确匹配 task** 的文件（跨日期取 mtime 最新）；
/// 2. 没有 → 该应用目录里**最新的 `.log`**（下载 job 与 exec 同名规则、
///    但任务名对不上时也能看到最近一次运行）；
/// 3. `app` 为空 → 在 `logs/` 全部子目录里找最新（无应用上下文时的兑底）；
/// 4. 都没有 → `None`。
///
/// `app` / `task` 都过 [`sanitize`]（路径穿越防抦：`../evil` 只会落到 `..-evil` 目录名）。
pub fn find_log_at(root: &Path, app: &str, task: Option<&str>) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if app.trim().is_empty() {
        // 无应用上下文：logs/ 下一层子目录里的日志（不递归更深，防扫到意外内容）
        if let Ok(rd) = std::fs::read_dir(root) {
            for entry in rd.flatten() {
                if entry.path().is_dir() {
                    collect_logs(&entry.path(), &mut candidates);
                }
            }
        }
    } else {
        collect_logs(&root.join(sanitize(app)), &mut candidates);
    }
    if candidates.is_empty() {
        return None;
    }
    // mtime 新者优先；同刻按文件名（日期前缀 → 时间序）兜底，保证确定性
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    if let Some(t) = task.map(task_file_stem) {
        if let Some((_, p)) = candidates
            .iter()
            .find(|(_, p)| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| name_matches_task(n, &t)))
        {
            return Some(p.clone());
        }
    }
    candidates.into_iter().next().map(|(_, p)| p)
}

/// 读文件尾部字节（超限只取尾部；起点推进到行首，不切半行）。
fn read_tail_bytes(path: &Path) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(READ_WINDOW_BYTES);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    f.read_to_end(&mut buf).ok()?;
    if start > 0 {
        // 丢掉可能被切开的首行（从下一个换行开始）
        if let Some(pos) = buf.iter().position(|b| *b == b'\n') {
            buf.drain(..=pos);
        }
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// 读任务日志尾部（GUI「查看日志」面板数据源）：选择规则见 [`find_log_at`]，
/// 展示窗口 4KB 掠头去尾。没有日志 → `None`。
pub fn read_tail_at(root: &Path, app: &str, task: Option<&str>) -> Option<(PathBuf, String)> {
    let path = find_log_at(root, app, task)?;
    let raw = read_tail_bytes(&path)?;
    Some((path, crate::exec::truncate_utf8(&raw, PANEL_WINDOW_BYTES)))
}

/// 读 `~/.aibox/logs/` 下的任务日志尾部（生产入口）。
pub fn read_tail(app: &str, task: Option<&str>) -> Option<(PathBuf, String)> {
    read_tail_at(&paths::logs_dir(), app, task)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "aibox-tasklog-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn sanitize_strips_path_separators() {
        assert_eq!(sanitize("openclaw-hub-win-x64"), "openclaw-hub-win-x64");
        assert_eq!(sanitize("../evil"), "..-evil", "分隔符被替换，不构成穿越");
        assert_eq!(sanitize("a/b\\c"), "a-b-c");
        assert_eq!(sanitize(".."), "unknown", "纯点目录名拒绝");
        assert_eq!(sanitize("."), "unknown");
        assert_eq!(sanitize(""), "unknown");
        assert_eq!(sanitize("中文"), "unknown");
    }

    #[test]
    fn log_path_matches_convention() {
        let root = Path::new("/data/logs");
        let p = log_file_at(root, "openclaw", "2026-11-11", "openclaw-hub-win-x64");
        assert_eq!(
            p,
            Path::new("/data/logs/openclaw/2026-11-11-openclaw-hub-win-x64.log")
        );
    }

    #[test]
    fn append_at_creates_file_with_timestamped_line() {
        let root = tmp_dir("append");
        let path = append_at(&root, "2026-11-11", "openclaw", "task-1", "download ok: 123 bytes")
            .expect("append should succeed");
        assert!(path.is_file());
        assert_eq!(
            path.file_name().unwrap().to_str().unwrap(),
            "2026-11-11-task-1.log"
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("download ok: 123 bytes"), "{text}");
        assert!(text.contains(']'), "带时间戳前缀: {text}");

        // 追加（append 语义，不覆盖）
        append_at(&root, "2026-11-11", "openclaw", "task-1", "second line").unwrap();
        let text2 = std::fs::read_to_string(&path).unwrap();
        assert!(text2.contains("second line"));
        assert!(text2.contains("download ok: 123 bytes"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn truncate_line_respects_limit() {
        let long = "x".repeat(20_000);
        let t = truncate_line(&long, 1024);
        assert!(t.len() <= 1024);
        assert!(t.contains("[truncated"));
        assert_eq!(truncate_line("short", 1024), "short");
        // 尾部保留：行尾的报错结论不能被截掉
        let mut s = "head ".to_string();
        s.push_str(&"y".repeat(9_000));
        s.push_str(" TAIL_ERROR_CONCLUSION");
        let t2 = truncate_line(&s, 1024);
        assert!(t2.len() <= 1024);
        assert!(t2.contains("TAIL_ERROR_CONCLUSION"), "尾部必须保留");
        assert!(t2.starts_with("head "), "头部必须保留");
    }

    #[test]
    fn diagzip_includes_written_task_log() {
        use crate::diagzip;
        let root = tmp_dir("diag");
        let logs = root.join("logs");
        append_at(&logs, "2026-11-11", "openclaw", "openclaw-hub-win-x64", "download ok: 1 bytes via DIRECT, sha256=ab")
            .expect("write log");
        let out = root.join("out").join("aibox-diagnostic-2026-11-11.zip");
        let inputs = diagzip::DiagInputs {
            out_path: out.clone(),
            logs_dir: logs,
            extra_files: vec![],
            generated: vec![("version.json".into(), "{}".into())],
        };
        let outcome = diagzip::build_diag_zip(&inputs).unwrap();
        assert!(outcome.entries >= 3, "generated + report + log");
        let names = diagzip::zip_entry_names(&out).unwrap();
        assert!(
            names.iter().any(|n| n
                == "logs/openclaw/2026-11-11-openclaw-hub-win-x64.log"),
            "诊断包必须收录任务日志: {names:?}"
        );
        let log = diagzip::read_zip_entry(&out, "logs/openclaw/2026-11-11-openclaw-hub-win-x64.log")
            .unwrap();
        assert!(log.contains("sha256=ab"));
        let _ = std::fs::remove_dir_all(&root);
    }

    // ── 面板数据源（GUI「查看日志」）──────────────────────────────────

    #[test]
    fn find_prefers_exact_task_match_over_name_suffix() {
        let root = tmp_dir("find-exact");
        // 同一天三个文件：task=`mac` 绝不能被 `aider-mac` 的后缀骗走
        append_at(&root, "2026-12-03", "aider", "mac", "mac log").unwrap();
        append_at(&root, "2026-12-03", "aider", "aider-mac", "aider-mac log").unwrap();
        append_at(&root, "2026-12-01", "aider", "old", "old log").unwrap();
        let hit = find_log_at(&root, "aider", Some("mac")).expect("must find");
        assert_eq!(hit.file_name().unwrap(), "2026-12-03-mac.log");
        let hit2 = find_log_at(&root, "aider", Some("aider-mac")).expect("must find");
        assert_eq!(hit2.file_name().unwrap(), "2026-12-03-aider-mac.log");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn find_falls_back_to_latest_log_of_app() {
        let root = tmp_dir("find-fallback");
        append_at(&root, "2026-12-01", "aider", "task-a", "first").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        append_at(&root, "2026-12-03", "aider", "task-b", "second").unwrap();
        // 未知 task / 无 task → 最新那份（面板总得有东西可显示）
        assert_eq!(
            find_log_at(&root, "aider", Some("never-run")).unwrap().file_name().unwrap(),
            "2026-12-03-task-b.log"
        );
        assert_eq!(
            find_log_at(&root, "aider", None).unwrap().file_name().unwrap(),
            "2026-12-03-task-b.log"
        );
        // 没有该应用的日志 → None（不跨应用乱读）
        assert!(find_log_at(&root, "nope", None).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn find_sanitizes_app_and_task_against_traversal() {
        let root = tmp_dir("find-traversal");
        // 根目录直接放一份日志（若 app 清洗失效就会被读到）
        std::fs::write(root.join("2026-12-03-planted.log"), "planted").unwrap();
        append_at(&root, "2026-12-03", "aider", "t1", "mine").unwrap();
        // `../evil` 清洗成 `..-evil` 目录 → 读不到根目录的文件，更读不到 root 之外
        assert!(find_log_at(&root, "../evil", None).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn read_tail_returns_windowed_text_and_none_when_missing() {
        let root = tmp_dir("read-tail");
        let path = append_at(&root, "2026-12-03", "aider", "t1", "HEAD_MARKER line")
            .unwrap();
        // 补充超长内容（远超 4KB 窗口）+ 尾部独有标记
        let mut big = std::fs::read_to_string(&path).unwrap();
        big.push_str(&"x".repeat(20_000));
        big.push_str("\nTAIL_MARKER_ERROR_CONCLUSION\n");
        std::fs::write(&path, big).unwrap();

        let (p, text) = read_tail_at(&root, "aider", Some("t1")).expect("must read");
        assert_eq!(p, path);
        assert!(text.len() <= 4096, "展示窗口 4KB: {}", text.len());
        assert!(text.contains("HEAD_MARKER"), "掠头保留: {text}");
        assert!(text.contains("TAIL_MARKER_ERROR_CONCLUSION"), "去尾保留结论");
        assert!(text.contains("[truncated"), "超窗必须带截断标记");
        // 不存在的应用 → None（面板显示空，而不是报错）
        assert!(read_tail_at(&root, "ghost", None).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
