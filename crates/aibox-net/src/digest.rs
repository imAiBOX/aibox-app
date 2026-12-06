//! Shared digest policy for downloads, cache hits and post-download verification.
use sha2::{Digest, Sha256};
use std::io::{self, Read};
use std::path::Path;

// Source archives only: bound both work/input and expansion (including all members).
//
// 用途：content 模式（源码归档）对**压缩后的 gzip 输入体积**的硬顶。超过它的归档
// 客户端拒绝校验（`gzip input limit exceeded`），因此这也是一条*可发布性*上限：
// 归档大于它就没法被已发布客户端验证。
//
// 为什么是 64 MiB（2026-12 从 32 MiB 抬升）：上游源码归档（如 sillytavern 36.3 MiB）
// 会超 32 MiB 而只能退化成 bytes 模式，导致「归档每次重新 gzip → 字节摘要漂移 →
// 反复出 drift issue」；64 MiB 让这类归档能真正走 content 模式（内层摘要稳定），
// 同时给未来 32–64 MiB 的归档留余量。
//
// 内存代价：最坏瞬时约 2× 上限（64 MiB 输入缓冲 + 流式解压输出），且输出侧另有
// [`MAX_CONTENT_BYTES`] 兜底；桌面端可接受（远低于备份的 8 GiB 上限）。
//
// parity 关系：必须与 registry 的 `INSTALLER_MAX_GZIP_BYTES`
// （aibox-registry/scripts/lib/package-digest.mjs，被 scripts/auto-bump.mjs 复用）
// 保持一致，且**客户端先改、先发版**——老客户端遇到 32–64 MiB 的 content 包会直接
// 拒装，只有新客户端发布后 registry 才能把这类包翻成 content 模式。
//
// 抬上限不改变校验语义：仍是逐 member `MultiGzDecoder` 解压 + 拼接后整体 hash，
// 尾部垃圾/CRC/ISIZE 不一致照样拒绝。
pub const MAX_GZIP_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_CONTENT_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DigestMode {
    #[default]
    Bytes,
    Content,
}

impl DigestMode {
    pub fn parse(mode: Option<&str>) -> Result<Self, &'static str> {
        match mode {
            None => Ok(Self::Bytes),
            Some(s) if s.eq_ignore_ascii_case("bytes") => Ok(Self::Bytes),
            Some(s) if s.eq_ignore_ascii_case("content") => Ok(Self::Content),
            _ => Err("Unknown download hash mode"),
        }
    }

    pub fn digest(self, path: &Path) -> io::Result<String> {
        match self {
            Self::Bytes => crate::download::sha256_file(path),
            Self::Content => gzip_content_sha256(path),
        }
    }

    pub fn expected_size(self, size: Option<u64>) -> Option<u64> {
        if self == Self::Content {
            None
        } else {
            size
        }
    }
}

pub fn gzip_content_sha256(path: &Path) -> io::Result<String> {
    gzip_content_sha256_within(path, MAX_GZIP_BYTES)
}

/// 与 [`gzip_content_sha256`] 相同，但输入体积上限可注入（单测用：无需造 GB 级 fixture）。
fn gzip_content_sha256_within(path: &Path, max_gzip_bytes: u64) -> io::Result<String> {
    let file = std::fs::File::open(path)?;
    if file.metadata()?.len() > max_gzip_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "gzip input limit exceeded",
        ));
    }
    // MultiGzDecoder checks CRC/ISIZE and consumes every member, rejecting trailing junk.
    let decoder = flate2::read::MultiGzDecoder::new(file.take(max_gzip_bytes + 1));
    hash_content(decoder, MAX_CONTENT_BYTES)
}

fn hash_content(reader: impl Read, limit: u64) -> io::Result<String> {
    let mut reader = reader.take(limit + 1);
    let mut hasher = Sha256::new();
    let mut total = 0;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "gzip expansion limit exceeded",
            ));
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("aibox-digest-{}-{tag}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 造「存储型」（不压缩）gzip fixture：压缩后体积 ≈ 输入体积，便于精确控制
    /// **压缩后**体积——即上限真正作用的对象。
    fn stored_gzip(dir: &Path, name: &str, payload: &[u8]) -> std::path::PathBuf {
        use flate2::write::GzEncoder;
        use flate2::Compression;
        use std::io::Write;
        let p = dir.join(name);
        let mut enc = GzEncoder::new(std::fs::File::create(&p).unwrap(), Compression::none());
        enc.write_all(payload).unwrap();
        enc.finish().unwrap();
        p
    }

    #[test]
    fn expansion_is_bounded() {
        assert!(hash_content(&b"12345"[..], 4).is_err());
        assert_eq!(
            hash_content(&b"12345"[..], 5).unwrap(),
            crate::sha256_hex(b"12345")
        );
    }
    #[test]
    fn modes_fail_closed() {
        assert!(DigestMode::parse(Some("typo")).is_err());
        assert_eq!(DigestMode::parse(None).unwrap(), DigestMode::Bytes);
        assert_eq!(DigestMode::Content.expected_size(Some(123)), None);
    }

    /// 旧上限（32 MiB）之上、新上限（64 MiB）之下的归档现在必须能走 content 模式
    /// （此前会 `gzip input limit exceeded`）——这正是本次抬上限的直接目的；
    /// 同时钉住与 registry `INSTALLER_MAX_GZIP_BYTES` 对齐的 parity 值。
    #[test]
    fn content_accepts_archive_above_the_old_32_mib_ceiling() {
        const OLD_CEILING: u64 = 32 * MIB;
        assert_eq!(MAX_GZIP_BYTES, 64 * MIB, "须与 registry 侧 parity 值一致");
        let dir = tmp_dir("above-old-ceiling");
        // 存储型 gzip → 压缩后体积 ≈ 33 MiB，恰好落在 (32 MiB, 64 MiB] 区间
        let payload = vec![0x5au8; (33 * MIB) as usize];
        let path = stored_gzip(&dir, "big.gz", &payload);
        let gz_len = std::fs::metadata(&path).unwrap().len();
        assert!(gz_len > OLD_CEILING, "fixture 须大于旧上限: {gz_len}");
        assert!(gz_len <= MAX_GZIP_BYTES, "fixture 须在新上限内: {gz_len}");
        assert_eq!(
            gzip_content_sha256(&path).unwrap(),
            crate::sha256_hex(&payload),
            "超过旧上限的归档仍按「解压后内容」哈希（语义不变）"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 上限判定是「≤ 通过、> 拒绝」；注入小上限即可覆盖边界，不必造大 fixture。
    #[test]
    fn input_ceiling_boundary_is_inclusive() {
        let dir = tmp_dir("input-ceiling");
        let payload = vec![0xa5u8; 4096];
        let path = stored_gzip(&dir, "small.gz", &payload);
        let gz_len = std::fs::metadata(&path).unwrap().len();
        assert!(gz_len > payload.len() as u64 - 1, "存储型 gzip 带固定开销");
        assert_eq!(
            gzip_content_sha256_within(&path, gz_len).unwrap(),
            crate::sha256_hex(&payload),
            "恰好等于上限 → 通过"
        );
        let err = gzip_content_sha256_within(&path, gz_len - 1).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(
            err.to_string().contains("gzip input limit exceeded"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 真超新上限（> 64 MiB 压缩体积）仍必须拒绝——大 fixture，默认忽略：
    /// `cargo test -p aibox-net -- --ignored content_rejects_archive_above`
    #[test]
    #[ignore = "writes a 65 MiB fixture; run with --ignored"]
    fn content_rejects_archive_above_the_new_64_mib_ceiling() {
        let dir = tmp_dir("above-new-ceiling");
        let payload = vec![0u8; (65 * MIB) as usize];
        let path = stored_gzip(&dir, "too-big.gz", &payload);
        let gz_len = std::fs::metadata(&path).unwrap().len();
        assert!(gz_len > MAX_GZIP_BYTES, "fixture 须超过新上限: {gz_len}");
        let err = gzip_content_sha256(&path).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(
            err.to_string().contains("gzip input limit exceeded"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
