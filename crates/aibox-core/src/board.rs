//! 公告 / 广告的**本地缓存**（`~/.aibox/board.json`）。
//!
//! 为什么需要磁盘缓存：右栏内容位是「可选装饰」，断网 / 官网抖动时**要么显示上次拿到的那条，
//! 要么什么都不显示**——绝不能因为它失败而让空闲页出现错误态或空白盒。
//!
//! 为什么放在 Rust 侧而不是 WebView 的 localStorage：这份缓存要跟着「备份 / 诊断包」走，
//! 并且必须有一个**明确的体积上限**（恶意/异常响应不该能把用户磁盘写爆）。
//!
//! 纪律：
//! - 只存服务端已经过滤好的出片结果，不存任何设备标识（原样就是匿名内容）；
//! - 读写都做形状与体积校验，坏文件当没有（下次拉取覆盖）；
//! - 最大 64 KiB：一条公告正文 + 一个图片 URL 远小于这个数，超了就是异常数据。

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::paths;
use crate::{CoreError, CoreResult};

/// 缓存文件名（在 `~/.aibox/` 下）。
pub const BOARD_CACHE_FILE: &str = "board.json";
/// 序列化后的上限（写与读共用；读超限也当坏文件）。
pub const BOARD_CACHE_MAX_BYTES: usize = 64 * 1024;
/// 最多接受几条（服务端最多给 3 条，留余量）。
pub const BOARD_CACHE_MAX_ITEMS: usize = 8;

pub fn cache_path(root: &Path) -> PathBuf {
    root.join(BOARD_CACHE_FILE)
}

/// 形状校验：`{v:1, fetchedAt:number, items:[{id,kind,...}]}`。
///
/// 只做「够不够安全地渲染」这一层：`items` 必须是数组且不超过上限，每条必须有非空
/// 字符串 `id` 与合法 `kind`。其余字段由 TS 侧再过滤（前端渲染前的最后一道）。
pub fn valid_cache(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    if obj.get("v").and_then(|v| v.as_u64()) != Some(1) {
        return false;
    }
    let Some(items) = obj.get("items").and_then(|v| v.as_array()) else {
        return false;
    };
    if items.len() > BOARD_CACHE_MAX_ITEMS {
        return false;
    }
    items.iter().all(|it| {
        let id_ok = it
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| !s.is_empty() && s.len() <= 64)
            .unwrap_or(false);
        let kind_ok = matches!(
            it.get("kind").and_then(|v| v.as_str()),
            Some("announcement") | Some("ad")
        );
        id_ok && kind_ok
    })
}

/// 读缓存（坏文件 / 超限 / 形状不符 → `None`，调用方当「没有缓存」）。
pub fn read_cache_at(root: &Path) -> Option<Value> {
    let path = cache_path(root);
    let text = std::fs::read_to_string(&path).ok()?;
    if text.len() > BOARD_CACHE_MAX_BYTES {
        return None;
    }
    let value: Value = serde_json::from_str(&text).ok()?;
    if !valid_cache(&value) {
        return None;
    }
    Some(value)
}

/// 写缓存（先校验再落盘；原子写，断电不会留下半截 JSON）。
pub fn write_cache_at(root: &Path, text: &str) -> CoreResult<()> {
    if text.len() > BOARD_CACHE_MAX_BYTES {
        return Err(CoreError::new(
            "BOARD_CACHE_TOO_LARGE",
            format!("board cache is {} bytes (limit {BOARD_CACHE_MAX_BYTES})", text.len()),
        ));
    }
    let value: Value = serde_json::from_str(text)
        .map_err(|e| CoreError::new("BOARD_CACHE_BAD_JSON", format!("parse board cache: {e}")))?;
    if !valid_cache(&value) {
        return Err(CoreError::new(
            "BOARD_CACHE_BAD_SHAPE",
            "board cache does not look like {v:1, items:[...]}".to_string(),
        ));
    }
    paths::ensure_dir(root)
        .map_err(|e| CoreError::new("BOARD_CACHE_IO", format!("mkdir {}: {e}", root.display())))?;
    crate::fsops::write_json_atomic(&cache_path(root), &value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tmpdir(tag: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!(
            "aibox-board-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn payload() -> String {
        json!({
            "v": 1,
            "fetchedAt": 1_800_000_000_000u64,
            "items": [{"id": "a-1", "kind": "announcement", "title": "hello"}]
        })
        .to_string()
    }

    #[test]
    fn round_trip_keeps_items() {
        let d = tmpdir("roundtrip");
        write_cache_at(&d, &payload()).unwrap();
        let got = read_cache_at(&d).unwrap();
        assert_eq!(got["items"][0]["id"], "a-1");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_or_corrupt_cache_reads_as_none() {
        let d = tmpdir("corrupt");
        assert!(read_cache_at(&d).is_none(), "没有文件 → None");
        std::fs::write(cache_path(&d), b"{not json").unwrap();
        assert!(read_cache_at(&d).is_none(), "坏 JSON → None");
        std::fs::write(cache_path(&d), json!({"v": 2, "items": []}).to_string()).unwrap();
        assert!(read_cache_at(&d).is_none(), "版本不认 → None");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn writes_reject_bad_shape_and_oversize() {
        let d = tmpdir("reject");
        let err = write_cache_at(&d, "{\"v\":1}").unwrap_err();
        assert_eq!(err.code, "BOARD_CACHE_BAD_SHAPE", "没有 items 必须拒绝");
        let err = write_cache_at(&d, "not json").unwrap_err();
        assert_eq!(err.code, "BOARD_CACHE_BAD_JSON");
        let big = json!({
            "v": 1,
            "fetchedAt": 1,
            "items": [{"id": "a", "kind": "ad", "body": "x".repeat(BOARD_CACHE_MAX_BYTES)}]
        })
        .to_string();
        let err = write_cache_at(&d, &big).unwrap_err();
        assert_eq!(err.code, "BOARD_CACHE_TOO_LARGE");
        assert!(!cache_path(&d).exists(), "校验失败不许留文件");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn item_shape_is_enforced() {
        let d = tmpdir("shape");
        // kind 不在白名单（客户端只认公告/广告，别的值当作没投放）
        let bad_kind = json!({"v": 1, "items": [{"id": "a", "kind": "sponsored"}]}).to_string();
        assert_eq!(
            write_cache_at(&d, &bad_kind).unwrap_err().code,
            "BOARD_CACHE_BAD_SHAPE"
        );
        // 没有 id
        let no_id = json!({"v": 1, "items": [{"kind": "ad"}]}).to_string();
        assert_eq!(
            write_cache_at(&d, &no_id).unwrap_err().code,
            "BOARD_CACHE_BAD_SHAPE"
        );
        // 条目太多
        let items: Vec<Value> = (0..(BOARD_CACHE_MAX_ITEMS + 1))
            .map(|i| json!({"id": format!("a-{i}"), "kind": "ad"}))
            .collect();
        let many = json!({"v": 1, "items": items}).to_string();
        assert_eq!(
            write_cache_at(&d, &many).unwrap_err().code,
            "BOARD_CACHE_BAD_SHAPE"
        );
        let _ = std::fs::remove_dir_all(&d);
    }
}
