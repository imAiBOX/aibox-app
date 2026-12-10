//! probe 原语（V2 不变量）：运行探测命令 + regex expect → **真实版本字符串**。
//!
//! - 跨平台 shell：unix `sh -c <cmd>`，windows `cmd /C <cmd>`（覆盖 `npm`/`openclaw` 等 .cmd 包装）
//! - 超时默认 15s（`AIBOX_PROBE_TIMEOUT_MS` 覆盖）
//! - expect 命中才返回版本；未命中 → `PROBE_MISMATCH` 结构化错误（附输出摘要）
//! - 版本提取：要求完整版本串与 expect 命中重叠，且候选唯一；存在性探针（`installed`/`True`/`present`）单独处理。

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::err::{CoreError, CoreResult};
use crate::exec::{run_command_with_cap, truncate_utf8, CommandSpec};
use crate::redact::scan_and_mask;

/// 版本探针的输出上限（见 `run_command_with_cap` 的注释）。
const PROBE_OUT_CAP: usize = 1 << 20;

/// 探测参数（ProbeSpec）。`requires_*` = 本包 registry requires 原文：探测子进程的
/// PATH 注入与 exec 同口径按约束选目录；None/空/无法识别 → 取最高可跑（现状）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeSpec {
    pub cmd: String,
    pub expect: String,
    #[serde(default)]
    pub requires_python: Option<String>,
    #[serde(default)]
    pub requires_node: Option<String>,
}

/// `probe_run` 返回（`{version}`）。
#[derive(Debug, Clone, Serialize)]
pub struct ProbeResult {
    pub version: Option<String>,
}

/// 探测超时（毫秒）。
fn probe_timeout() -> Duration {
    let ms = std::env::var("AIBOX_PROBE_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(15_000);
    Duration::from_millis(ms)
}

/// 提取版本串（纯函数，单测锁语义）。
pub fn extract_version(output: &str, expect: &regex::Regex) -> Option<String> {
    let re =
        regex::Regex::new(r"\bv?[0-9]+(?:\.[0-9]+)+(?:[-+][0-9A-Za-z][0-9A-Za-z.+-]*)?\b").ok()?;
    let mut versions = re.find_iter(output).filter(|version| {
        expect.find_iter(output).any(|matched| {
            // Patterns like `^v26\.` or `2026\.11\.3` may match only a prefix.
            // Take the full version token, never the substring matched by expect.
            matched.start() < version.end() && version.start() < matched.end()
        })
    });
    let version = versions.next()?;
    if versions.next().is_some() {
        return None;
    }
    Some(version.as_str().to_owned())
}

// Recognize the existence probe forms and inspect the named path directly.
// Shell output such as a bare `echo installed` is not evidence of presence.
// `installed`/`True` cover GUI bundles; `present` is the third form — a CLI /
// non-bundle app (e.g. `~/.local/bin/hermes`) whose only honest evidence is the
// executable file itself. Only the literal `bash -lc "test -x <PATH>"` shape
// parses ($HOME/ expands to the real home); any other cmd yields None → Err, so
// `printf present` can never fake presence (no shell fallback).
fn presence_path(spec: &ProbeSpec) -> Option<std::path::PathBuf> {
    let cmd = spec.cmd.trim();
    match spec.expect.trim() {
        "True" if cfg!(windows) => {
            let path = cmd
                .strip_prefix("powershell -NoProfile -Command \"Test-Path ")?
                .strip_suffix('"')?;
            let path = if let Some(rel) = path.strip_prefix("$env:LOCALAPPDATA\\") {
                std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(rel)
            } else {
                std::path::PathBuf::from(path.strip_prefix('\'')?.strip_suffix('\'')?)
            };
            path.is_absolute().then_some(path)
        }
        "installed" if cfg!(unix) => {
            let path = cmd
                .strip_prefix("bash -lc \"ls -d ")?
                .strip_suffix(" >/dev/null 2>&1 && echo installed\"")?;
            let path = std::path::PathBuf::from(path);
            (path.starts_with("/Applications") && path.extension().is_some_and(|ext| ext == "app"))
                .then_some(path)
        }
        "present" if cfg!(unix) => {
            let path = cmd
                .strip_prefix("bash -lc \"test -x ")?
                .strip_suffix('"')?;
            let path = if let Some(rel) = path.strip_prefix("$HOME/") {
                std::path::PathBuf::from(std::env::var_os("HOME")?).join(rel)
            } else {
                std::path::PathBuf::from(path)
            };
            path.is_absolute().then_some(path)
        }
        _ => None,
    }
}

fn probe_presence(
    spec: &ProbeSpec,
    exists: impl FnOnce(&std::path::Path) -> bool,
) -> CoreResult<ProbeResult> {
    if presence_path(spec).is_some_and(|path| exists(&path)) {
        return Ok(ProbeResult { version: None });
    }
    Err(CoreError::new(
        "PROBE_MISMATCH",
        "Unable to confirm the installed application path",
    ))
}

/// 执行探测并返回版本（同步；调用方放入 spawn_blocking）。
pub fn run_probe(spec: &ProbeSpec) -> CoreResult<ProbeResult> {
    let expect_src = spec.expect.trim();
    if expect_src.is_empty() {
        return Err(CoreError::new(
            "PROBE_BAD_EXPECT",
            "Probe expect pattern must not be empty",
        ));
    }
    let expect = regex::Regex::new(expect_src)
        .map_err(|e| CoreError::new("PROBE_BAD_EXPECT", format!("Invalid expect regex: {e}")))?;

    match expect_src {
        "True" => {
            return probe_presence(spec, |path| {
                if path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
                {
                    return path.is_file();
                }
                // Some older manifests named only the installation directory.
                // Require an executable in it before reporting presence.
                std::fs::read_dir(path).is_ok_and(|entries| {
                    entries.filter_map(Result::ok).any(|entry| {
                        entry
                            .path()
                            .extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
                            && entry.path().is_file()
                    })
                })
            })
        }
        "installed" => {
            return probe_presence(spec, |path| {
                path.join("Contents/Info.plist").is_file()
                    && std::fs::read_dir(path.join("Contents/MacOS")).is_ok_and(|entries| {
                        entries
                            .filter_map(Result::ok)
                            .any(|entry| entry.path().is_file())
                    })
            })
        }
        // Third existence form: `present` — presence evidence for CLI / non-bundle
        // apps installed outside /Applications (parallel to `installed`). The file
        // must exist and carry any execute bit; no shell runs, so a fake output
        // like `printf present` can never satisfy it (unparsable cmd → Err).
        // Verification loop: fresh install passes on presence alone; upgrade
        // passes on presence + installer success; actualVersion recorded as None
        // keeps the app out of the upgrade list (known boundary).
        "present" => {
            #[cfg(unix)]
            {
                return probe_presence(spec, |path| {
                    use std::os::unix::fs::PermissionsExt;
                    path.metadata().is_ok_and(|meta| {
                        meta.is_file() && meta.permissions().mode() & 0o111 != 0
                    })
                });
            }
            #[cfg(not(unix))]
            {
                return Err(CoreError::new(
                    "PROBE_MISMATCH",
                    "Present probes are only supported on unix targets",
                ));
            }
        }
        _ => {}
    }

    let program;
    let args: Vec<String>;
    #[cfg(windows)]
    {
        program = "cmd".to_string();
        args = vec!["/C".to_string(), spec.cmd.clone()];
    }
    #[cfg(not(windows))]
    {
        program = "sh".to_string();
        args = vec!["-c".to_string(), spec.cmd.clone()];
    }

    // 按任务 requires 约束挑 python/node 目录前置进 PATH（probe 走 `sh -c`，非 login shell → env 原样生效）
    let py_req = spec
        .requires_python
        .as_deref()
        .and_then(crate::scan::VersionReq::parse);
    let node_req = spec
        .requires_node
        .as_deref()
        .and_then(crate::scan::VersionReq::parse);
    let env = crate::scan::exec_path_env(py_req.as_ref(), node_req.as_ref());

    let outcome = run_command_with_cap(
        &CommandSpec {
            program: &program,
            args: &args,
            cwd: None,
            env: &env,
            timeout: probe_timeout(),
            elevation_guard: false,
        },
        None,
        // 版本探针的输出要**完整**参与正则匹配（读到一半 = 假失败）。1MB 对任何
        // 版本探针都远远够用；真超了说明这条 probe 写错了，值得报出来而不是猜。
        PROBE_OUT_CAP,
    )?;

    if outcome.code != 0 {
        return Err(CoreError::new(
            "PROBE_EXIT",
            format!("Probe command exited with code {}", outcome.code),
        ));
    }
    let version = extract_version(&outcome.out, &expect).ok_or_else(|| {
        let (safe, _) = scan_and_mask(&outcome.out);
        CoreError::new(
            "PROBE_MISMATCH",
            format!(
                "Command ran (exit {}) but output did not match `{}`. Output: {}",
                outcome.code,
                expect_src,
                truncate_utf8(&safe, 500).replace('\n', " ")
            ),
        )
    })?;

    Ok(ProbeResult {
        version: Some(version),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(cmd: &str, expect: &str) -> ProbeSpec {
        ProbeSpec {
            cmd: cmd.into(),
            expect: expect.into(),
            requires_python: None,
            requires_node: None,
        }
    }

    /// 输出超过 4KB 且版本号落在中段时，仍然要能匹配成功。
    ///
    /// 真机现场（mac, 2026-12-10）：SillyTavern 的 `package.json` 约 12KB，
    /// `"version"` 在第 118 行。之前 probe 复用了「给人看的 4KB 截断输出」
    /// 做正则匹配，头尾保留、中段丢掉 → 每次升级都 `PROBE_MISMATCH`。
    #[test]
    fn probe_matches_version_in_middle_of_long_output() {
        if !cfg!(unix) {
            return; // 用 sh 造长输出，Windows 上跳过（同一逻辑由 exec 单测覆盖）
        }
        let filler = "x".repeat(8000);
        let cmd = format!(
            "printf '%s' '{filler}'; printf '%s' '{{\"version\": \"1.19.1\"}}'; printf '%s' '{filler}'"
        );
        let out = run_probe(&spec(&cmd, r#""version":\s*"\d+\.\d+\.\d+""#))
            .expect("长输出中段的版本号必须能被匹配到");
        assert_eq!(out.version.as_deref(), Some("1.19.1"));
    }

    #[test]
    fn extract_version_prefers_capture_group() {
        let re = regex::Regex::new(r"v(\d+\.\d+\.\d+)").unwrap();
        assert_eq!(
            extract_version("node v26.13.0 (x64)", &re).as_deref(),
            Some("v26.13.0")
        );
    }

    #[test]
    fn extract_version_full_match_when_version_like() {
        let re = regex::Regex::new(r"v\d+\.\d+\.\d+").unwrap();
        assert_eq!(
            extract_version("git version 2.56.0 / v1.2.3", &re).as_deref(),
            Some("v1.2.3")
        );
    }

    #[test]
    fn extract_version_scans_output_when_match_is_bare() {
        let re = regex::Regex::new(r"2026\.").unwrap();
        assert_eq!(
            extract_version("openclaw 2026.11.2", &re).as_deref(),
            Some("2026.11.2")
        );
    }

    #[test]
    fn no_match_returns_none() {
        let re = regex::Regex::new(r"^v26\.").unwrap();
        assert_eq!(extract_version("nothing", &re), None);
    }

    #[cfg(unix)]
    #[test]
    fn probe_local_script_returns_version() {
        let r = run_probe(&spec("echo 'openclaw 2026.11.2'", r"\d{4}\.")).unwrap();
        assert_eq!(r.version.as_deref(), Some("2026.11.2"));
    }

    #[cfg(unix)]
    #[test]
    fn probe_rejects_fake_presence_and_nonzero_exit() {
        let fake_presence = run_probe(&spec("printf installed", "installed")).unwrap_err();
        assert_eq!(fake_presence.code, "PROBE_MISMATCH");
        let nonzero = run_probe(&spec("printf '1.2.3'; exit 7", r"1\.2\.3")).unwrap_err();
        assert_eq!(nonzero.code, "PROBE_EXIT");
    }

    #[cfg(unix)]
    #[test]
    fn gui_presence_requires_local_path_evidence() {
        let gui = spec(
            r#"bash -lc "ls -d /Applications/Zed.app >/dev/null 2>&1 && echo installed""#,
            "installed",
        );
        assert!(probe_presence(&gui, |_| false).is_err());
        let result = probe_presence(&gui, |path| {
            path == std::path::Path::new("/Applications/Zed.app")
        })
        .unwrap();
        assert_eq!(result.version, None);
    }

    #[cfg(unix)]
    #[test]
    fn present_probe_accepts_executable_file() {
        let r = run_probe(&spec(r#"bash -lc "test -x /bin/sh""#, "present")).unwrap();
        assert!(r.version.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn present_probe_rejects_missing_file() {
        let e = run_probe(&spec(
            r#"bash -lc "test -x /nonexistent/aibox-hermes""#,
            "present",
        ))
        .unwrap_err();
        assert_eq!(e.code, "PROBE_MISMATCH");
    }

    #[cfg(unix)]
    #[test]
    fn present_probe_ignores_shell_output_forgery() {
        // No shell fallback: `printf present` must not satisfy the expectation.
        let e = run_probe(&spec(r#"bash -lc "printf present""#, "present")).unwrap_err();
        assert_eq!(e.code, "PROBE_MISMATCH");
    }

    #[cfg(unix)]
    #[test]
    fn present_probe_rejects_non_test_cmd_shape() {
        let e = run_probe(&spec(r#"bash -lc "ls -d /usr""#, "present")).unwrap_err();
        assert_eq!(e.code, "PROBE_MISMATCH");
    }

    #[cfg(unix)]
    #[test]
    fn present_probe_expands_home_prefix() {
        use std::os::unix::fs::PermissionsExt;
        // Parsed path must be absolute after `$HOME/` expansion.
        let parsed = presence_path(&spec(
            r#"bash -lc "test -x $HOME/.local/bin/hermes""#,
            "present",
        ))
        .unwrap();
        assert!(parsed.is_absolute());
        assert!(parsed.starts_with(std::env::var_os("HOME").unwrap()));
        // End-to-end: a real executable under $HOME passes.
        let file_name = format!(".aibox-present-probe-{}", std::process::id());
        let home = std::env::var_os("HOME").unwrap();
        let path = std::path::PathBuf::from(&home).join(&file_name);
        std::fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cmd = format!("bash -lc \"test -x $HOME/{file_name}\"");
        let r = run_probe(&spec(&cmd, "present"));
        let _ = std::fs::remove_file(&path);
        assert!(r.unwrap().version.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn probe_mismatch_is_structured_error() {
        let e = run_probe(&spec("echo hello", r"^v\d+\.")).unwrap_err();
        assert_eq!(e.code, "PROBE_MISMATCH");
        assert!(e.human.contains("hello"));
    }

    #[cfg(unix)]
    #[test]
    fn probe_invalid_regex_is_structured() {
        let e = run_probe(&spec("echo x", "([unclosed")).unwrap_err();
        assert_eq!(e.code, "PROBE_BAD_EXPECT");
    }

    #[cfg(unix)]
    #[test]
    fn probe_captures_real_binary_version() {
        // 真实本机命令：git --version → "git version 2.x.y"
        let r = run_probe(&spec("git --version", r"git version \d+\.\d+\.\d+")).unwrap();
        assert!(r.version.unwrap().starts_with("2."));
    }
}
