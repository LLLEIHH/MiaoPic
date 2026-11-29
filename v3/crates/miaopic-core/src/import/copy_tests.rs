//! `import/copy.rs` 单元测试。
//!
//! 重点是**路径穿越防御**与**原子写入**：这两件事出错的后果
//! 远比「复制慢一点」严重。

use super::*;

struct TmpRoot {
    root: PathBuf,
}

impl TmpRoot {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "miaopic-copy-test-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self { root }
    }
}

impl Drop for TmpRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn h64() -> String {
    // 64 位十六进制，模拟 BLAKE3 输出
    "a".repeat(64)
}

#[test]
fn managed_path_uses_two_level_sharding() {
    let r = TmpRoot::new("shard");
    let hash = format!("ab{}", "c".repeat(62));

    let p = managed_path(&r.root, &hash, "png").unwrap();

    let s = p.to_string_lossy().replace('\\', "/");
    assert!(s.contains("/images/ab/"), "应分片到 images/ab/: {s}");
    assert!(s.ends_with(".png"), "扩展名应保留: {s}");
    // 文件名只取哈希前 16 位，便于人眼核对
    let stem = p.file_stem().unwrap().to_string_lossy().to_string();
    assert_eq!(stem.len(), 16, "文件名应为哈希前 16 位: {stem}");
    assert!(hash.starts_with(&stem));
}

#[test]
fn managed_path_rejects_short_hash() {
    let r = TmpRoot::new("short-hash");
    let err = managed_path(&r.root, "a", "png").unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS);
}

#[test]
fn managed_path_rejects_hash_with_traversal() {
    let r = TmpRoot::new("traversal-hash");
    // 哈希里出现 .. 或分隔符 → 必须拒绝，否则能写出库目录之外
    for bad in ["../evil", "a/b", "a\\b", "a b"] {
        let err = managed_path(&r.root, bad, "png").unwrap_err();
        assert_eq!(
            err.code(),
            crate::error::ERR_INVALID_ARGS,
            "应拒绝 {bad:?}"
        );
    }
}

#[test]
fn sanitize_ext_normalizes_and_rejects() {
    assert_eq!(sanitize_ext("PNG").unwrap(), "png");
    assert_eq!(sanitize_ext(".jpg").unwrap(), "jpg");
    assert_eq!(sanitize_ext("  webp  ").unwrap(), "webp");

    assert!(sanitize_ext("").is_err());
    assert!(sanitize_ext("..").is_err());
    assert!(sanitize_ext("p/ng").is_err());
    assert!(sanitize_ext("p.ng").is_err());
}

#[test]
fn copy_writes_file_and_returns_target() {
    let r = TmpRoot::new("copy");
    let hash = h64();
    let data = b"hello-image-bytes";

    let target = copy_into_library(&r.root, &hash, "png", data).unwrap();

    assert!(target.is_file(), "目标文件应存在");
    assert_eq!(std::fs::read(&target).unwrap(), data);
}

#[test]
fn copy_is_idempotent_and_skips_when_same_size() {
    let r = TmpRoot::new("idempotent");
    let hash = h64();
    let data = b"12345";

    let first = copy_into_library(&r.root, &hash, "png", data).unwrap();
    let mtime1 = std::fs::metadata(&first).unwrap().modified().unwrap();

    let second = copy_into_library(&r.root, &hash, "png", data).unwrap();
    let mtime2 = std::fs::metadata(&second).unwrap().modified().unwrap();

    assert_eq!(first, second);
    assert_eq!(mtime1, mtime2, "同大小同哈希应直接跳过，不重写");
}

#[test]
fn different_hashes_get_different_paths() {
    let r = TmpRoot::new("distinct");
    let a = format!("aa{}", "1".repeat(62));
    let b = format!("bb{}", "2".repeat(62));

    let pa = copy_into_library(&r.root, &a, "png", b"one").unwrap();
    let pb = copy_into_library(&r.root, &b, "png", b"two").unwrap();

    assert_ne!(pa, pb);
    assert!(pa.is_file() && pb.is_file());
}

#[test]
fn copy_rejects_empty_data() {
    let r = TmpRoot::new("empty");
    let err = copy_into_library(&r.root, &h64(), "png", b"").unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS);
}

#[test]
fn no_part_file_left_behind_after_success() {
    let r = TmpRoot::new("part-clean");
    let hash = format!("cd{}", "e".repeat(62));
    copy_into_library(&r.root, &hash, "png", b"data").unwrap();

    // 遍历 images 子树，确认没有残留 .part
    let images = r.root.join(IMAGES_DIR);
    let mut stack = vec![images];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.filter_map(Result::ok) {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                assert!(
                    !p.to_string_lossy().contains(".part"),
                    "不应残留临时文件: {}",
                    p.display()
                );
            }
        }
    }
}

#[test]
fn ensure_images_dir_creates_nested() {
    let r = TmpRoot::new("ensure");
    let nested = r.root.join("deep/nested/lib");
    crate::import::ensure_images_dir(&nested).unwrap();
    assert!(nested.join(IMAGES_DIR).is_dir());
}
