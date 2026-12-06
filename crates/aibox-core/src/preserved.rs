//! Read-only review of folders left by previous restores. The OS file manager
//! receives one validated folder to reveal. AiBOX never traverses its contents.
//!
//! Do not add path-based permanent deletion here. A canonical-path or metadata
//! check cannot bind a later recursive delete to the same directory tree. The
//! operation would need platform-specific handle-relative traversal, including
//! Windows reparse-point handling and protection against directory replacement.
//!
//! Audit record (preserved-directory deletion boundary, re-run 2026-12-06):
//!
//! 1. Callers may name a folder only by a validated `pre-restore-*` leaf name,
//!    never by a path ([`folder_to_reveal`]); absolute paths, `..`, separators
//!    and any other name are rejected before any filesystem access.
//! 2. The backup root is re-derived from the OS home on every call, and both
//!    app-owned components below it must be real directories ([`backup_root`]).
//! 3. No reparse-point escape: linked or junctioned candidates, and a link
//!    anywhere on the `.aibox`/`backup` chain, are rejected; the leaf must also
//!    canonicalize to itself.
//! 4. Repeated and concurrent requests are safe because nothing is mutated —
//!    the folder is only selected in the OS file manager, and a vanished folder
//!    reports `PRESERVED_NOT_FOUND` instead of failing.
//!
//! Cleanup is therefore manual, in the OS file manager (Trash / Recycle Bin).
//! Re-opening in-app deletion requires all of: exclusive handle-relative traversal
//! (no re-parse following), provenance from the restore journal, a confirmed
//! single-target request, and structured partial-failure results. Keep the
//! read-only contract below intact until that exists; `read_only_boundary` in the
//! tests fails if permanent deletion is added here.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::{manage_paths, CoreError, CoreResult};

const PREFIX: &str = "pre-restore-";

// Preserver uses a 14-digit UTC timestamp, optionally followed by a numeric
// collision counter or an 8-digit hexadecimal fallback.
fn valid_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(PREFIX) else {
        return false;
    };
    let (stamp, suffix) = rest
        .split_once('-')
        .map_or((rest, None), |(a, b)| (a, Some(b)));
    stamp.len() == 14
        && stamp.bytes().all(|b| b.is_ascii_digit())
        && suffix.is_none_or(|s| {
            ((1..=3).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
                || (s.len() == 8 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        })
}

fn unavailable() -> CoreError {
    CoreError::new(
        "PRESERVED_UNAVAILABLE",
        "The preserved-data folders could not be checked",
    )
}

fn not_found() -> CoreError {
    CoreError::new(
        "PRESERVED_NOT_FOUND",
        "That preserved-data folder is no longer available",
    )
}

fn backup_root(home: &Path) -> CoreResult<Option<PathBuf>> {
    // Canonicalize the OS-provided home anchor, then reject links and Windows
    // reparse points on both app-owned components below it.
    if !home.is_absolute() {
        return Err(unavailable());
    }
    let home = fs::canonicalize(home).map_err(|_| unavailable())?;
    let app_root = home.join(crate::AIBOX_DIR);
    let backup = app_root.join("backup");
    for path in [&app_root, &backup] {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() && !manage_paths::is_link_or_reparse(&meta) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            _ => return Err(unavailable()),
        }
    }
    if fs::canonicalize(&backup).map_err(|_| unavailable())? != backup {
        return Err(unavailable());
    }
    Ok(Some(backup))
}

/// List names only. Matching names are candidates for review, not a provenance
/// claim. Old folders may lack a journal and inspecting journals could read paths.
pub fn list_in_home(home: &Path) -> CoreResult<Vec<String>> {
    let Some(root) = backup_root(home)? else {
        return Ok(Vec::new());
    };
    let mut names = Vec::new();
    for item in fs::read_dir(root).map_err(|_| unavailable())? {
        let item = item.map_err(|_| unavailable())?;
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        if !valid_name(&name) {
            continue;
        }
        let meta = match fs::symlink_metadata(item.path()) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return Err(unavailable()),
        };
        if meta.is_dir() && !manage_paths::is_link_or_reparse(&meta) {
            names.push(name);
        }
    }
    names.sort_unstable_by(|a, b| b.cmp(a));
    Ok(names)
}

/// Recheck the name and current filesystem on each open request. No IPC caller
/// can supply a path or select a normal backup via this entry point.
pub fn folder_to_reveal(home: &Path, name: &str) -> CoreResult<PathBuf> {
    if !valid_name(name) {
        return Err(not_found());
    }
    let root = backup_root(home)?.ok_or_else(not_found)?;
    let path = root.join(name);
    let meta = fs::symlink_metadata(&path).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            not_found()
        } else {
            unavailable()
        }
    })?;
    if !meta.is_dir() || manage_paths::is_link_or_reparse(&meta) {
        return Err(not_found());
    }
    let real = fs::canonicalize(&path).map_err(|_| not_found())?;
    if real != path {
        return Err(not_found());
    }
    Ok(real)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "pre-restore-20261123000000";
    const NEW: &str = "pre-restore-20261124000000-12";

    struct Fixture(PathBuf);

    impl Fixture {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "aibox-preserved-{label}-{}-{:?}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn backup(&self) -> PathBuf {
            self.0.join(crate::AIBOX_DIR).join("backup")
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn lists_only_preserved_directories_and_does_not_change_data() {
        let home = Fixture::new("list");
        let backup = home.backup();
        assert!(list_in_home(&home.0).unwrap().is_empty());
        let preserved = backup.join(OLD).join("old.json");
        let real_backup = backup.join("20261123000000/app/data.json");
        let live = home.0.join("data.json");
        for path in [&preserved, &real_backup, &live] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"untouched").unwrap();
        }
        fs::create_dir(backup.join(NEW)).unwrap();
        fs::create_dir(backup.join("pre-restore-unrelated")).unwrap();
        fs::write(backup.join("pre-restore-20261125000000"), b"not a folder").unwrap();
        assert_eq!(list_in_home(&home.0).unwrap(), [NEW, OLD]);
        assert_eq!(
            folder_to_reveal(&home.0, OLD).unwrap(),
            fs::canonicalize(backup.join(OLD)).unwrap()
        );
        for path in [&preserved, &real_backup, &live] {
            assert_eq!(fs::read(path).unwrap(), b"untouched");
        }
        fs::remove_dir(backup.join(NEW)).unwrap();
        assert_eq!(
            folder_to_reveal(&home.0, NEW).unwrap_err().code,
            "PRESERVED_NOT_FOUND"
        );
        assert_eq!(list_in_home(&home.0).unwrap(), [OLD]);
    }

    #[test]
    fn rejects_path_arguments_and_validates_collision_names() {
        let home = Fixture::new("names");
        for bad in [
            "20261123000000",
            "pre-restore-",
            "../pre-restore-20261123000000",
            "pre-restore-20261123000000/..",
            "pre-restore-20261123000000\\abc",
            "pre-restore-20261123000000-",
            "pre-restore-20261123000000. ",
        ] {
            assert!(!valid_name(bad));
            assert_eq!(
                folder_to_reveal(&home.0, bad).unwrap_err().code,
                "PRESERVED_NOT_FOUND"
            );
        }
        assert!(valid_name("pre-restore-20261123000000-00c0ffee"));
    }

    #[test]
    fn invalid_backup_root_is_an_error_not_an_empty_list() {
        let home = Fixture::new("bad-root");
        fs::create_dir_all(home.backup().parent().unwrap()).unwrap();
        fs::write(home.backup(), b"not a folder").unwrap();
        assert_eq!(
            list_in_home(&home.0).unwrap_err().code,
            "PRESERVED_UNAVAILABLE"
        );
    }

    #[test]
    fn rejects_absolute_traversal_and_foreign_names() {
        let home = Fixture::new("foreign");
        fs::create_dir_all(home.backup().join(OLD)).unwrap();
        for bad in [
            "",
            ".",
            "..",
            "/",
            "/etc",
            "/tmp/pre-restore-20261123000000",
            "/etc/pre-restore-20261123000000",
            "~/pre-restore-20261123000000",
            "..\\pre-restore-20261123000000",
            "C:\\Windows",
            "\\\\server\\share\\pre-restore-20261123000000",
            "pre-restore-20261123000000/",
            "./pre-restore-20261123000000",
            " pre-restore-20261123000000",
            "pre-restore-20261123000000 ",
            "pre-restore-2026112300000",
            "pre-restore-202611230000000",
            "pre-restore-20261123000000-1234",
            "PRE-RESTORE-20261123000000",
            "20261123000000",
            "pre-restore-unrelated",
        ] {
            assert!(!valid_name(bad), "unexpectedly valid: {bad:?}");
            assert_eq!(
                folder_to_reveal(&home.0, bad).unwrap_err().code,
                "PRESERVED_NOT_FOUND",
                "{bad:?} must be rejected as an unknown name"
            );
        }
        // 合法名仍可用：拒绝集合不得过宽。
        assert_eq!(
            folder_to_reveal(&home.0, OLD).unwrap(),
            fs::canonicalize(home.backup().join(OLD)).unwrap()
        );
    }

    #[cfg(unix)]
    #[test]
    fn never_traverses_or_mutates_folder_contents() {
        use std::os::unix::fs::symlink;

        let home = Fixture::new("contents");
        let outside = Fixture::new("contents-outside");
        fs::write(outside.0.join("secret.txt"), b"outside").unwrap();
        let folder = home.backup().join(OLD);
        fs::create_dir_all(folder.join("appdata")).unwrap();
        fs::write(folder.join("appdata/cfg.json"), b"preserved").unwrap();
        // 目录内软链逃逸：指向备份根之外。
        symlink(&outside.0, folder.join("appdata/escape")).unwrap();

        let revealed = folder_to_reveal(&home.0, OLD).unwrap();
        assert_eq!(revealed, fs::canonicalize(&folder).unwrap());
        assert_eq!(list_in_home(&home.0).unwrap(), [OLD]);

        // 内容与链接原样保留（只选中，不读取、不跟随、不删除）。
        assert_eq!(
            fs::read_to_string(folder.join("appdata/cfg.json")).unwrap(),
            "preserved"
        );
        assert_eq!(
            fs::read_to_string(outside.0.join("secret.txt")).unwrap(),
            "outside"
        );
        assert!(fs::symlink_metadata(folder.join("appdata/escape"))
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            fs::read_dir(&outside.0)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect::<Vec<_>>(),
            [std::ffi::OsString::from("secret.txt")]
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolves_home_reached_through_a_link() {
        use std::os::unix::fs::symlink;

        let base = Fixture::new("linked-home");
        let real = base.0.join("real");
        let folder = real.join(crate::AIBOX_DIR).join("backup").join(OLD);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("appdata.json"), b"kept").unwrap();
        let linked = base.0.join("home");
        symlink(&real, &linked).unwrap();

        assert_eq!(list_in_home(&linked).unwrap(), [OLD]);
        assert_eq!(
            folder_to_reveal(&linked, OLD).unwrap(),
            fs::canonicalize(&folder).unwrap()
        );
        assert_eq!(
            fs::read_to_string(folder.join("appdata.json")).unwrap(),
            "kept"
        );
    }

    #[test]
    fn repeated_requests_are_idempotent_and_report_vanished_folders() {
        let home = Fixture::new("idempotent");
        let folder = home.backup().join(OLD);
        fs::create_dir_all(&folder).unwrap();
        let expected = fs::canonicalize(&folder).unwrap();
        for _ in 0..3 {
            assert_eq!(folder_to_reveal(&home.0, OLD).unwrap(), expected);
            assert_eq!(list_in_home(&home.0).unwrap(), [OLD]);
        }

        fs::remove_dir(&folder).unwrap();
        for _ in 0..3 {
            assert_eq!(
                folder_to_reveal(&home.0, OLD).unwrap_err().code,
                "PRESERVED_NOT_FOUND"
            );
            assert!(list_in_home(&home.0).unwrap().is_empty());
        }
    }

    #[test]
    fn skips_files_and_non_utf8_names_in_the_listing() {
        let home = Fixture::new("listing");
        let backup = home.backup();
        fs::create_dir_all(backup.join(OLD)).unwrap();
        fs::write(backup.join(NEW), b"a file, not a folder").unwrap();
        #[cfg(unix)]
        {
            use std::ffi::OsString;
            use std::os::unix::ffi::OsStringExt;
            let name = OsString::from_vec(
                b"pre-restore-20261126000000-\xff".to_vec(),
            );
            fs::create_dir(backup.join(name)).unwrap();
        }
        assert_eq!(list_in_home(&home.0).unwrap(), [OLD]);
        assert_eq!(
            folder_to_reveal(&home.0, NEW).unwrap_err().code,
            "PRESERVED_NOT_FOUND"
        );
    }

    /// 策略钉子：本模块**只读**。任何永久删除原语一旦进入生产代码，这个
    /// 测试即失败，逼作者先补齐模块文档里列出的安全前提（句柄相对遍历 /
    /// 来源校验 / 幂等 / 结构化部分失败）。
    #[test]
    fn read_only_boundary() {
        let source = include_str!("preserved.rs");
        let production = source
            .split("#[cfg(test)]")
            .next()
            .expect("module source must contain a test section marker");
        for banned in [
            "remove_dir_all",
            "remove_dir(",
            "remove_file(",
            "DeleteFile",
            "std::process::Command",
        ] {
            assert!(
                !production.contains(banned),
                "preserved.rs must stay read-only: found {banned}"
            );
        }
        assert!(
            production.contains("Do not add path-based permanent deletion here"),
            "the read-only contract note must stay in the module docs"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_linked_candidates_and_linked_backup_ancestors() {
        use std::os::unix::fs::symlink;

        let home = Fixture::new("links");
        let outside = Fixture::new("outside");
        let backup = home.backup();
        fs::create_dir_all(&backup).unwrap();
        symlink(&outside.0, backup.join(OLD)).unwrap();
        assert!(list_in_home(&home.0).unwrap().is_empty());
        assert_eq!(
            folder_to_reveal(&home.0, OLD).unwrap_err().code,
            "PRESERVED_NOT_FOUND"
        );
        fs::remove_file(backup.join(OLD)).unwrap();
        fs::remove_dir(&backup).unwrap();
        symlink(&outside.0, &backup).unwrap();
        assert_eq!(
            list_in_home(&home.0).unwrap_err().code,
            "PRESERVED_UNAVAILABLE"
        );
        fs::remove_file(&backup).unwrap();
        let app_root = backup.parent().unwrap();
        fs::remove_dir(app_root).unwrap();
        symlink(&outside.0, app_root).unwrap();
        assert_eq!(
            folder_to_reveal(&home.0, OLD).unwrap_err().code,
            "PRESERVED_UNAVAILABLE"
        );
    }
}
