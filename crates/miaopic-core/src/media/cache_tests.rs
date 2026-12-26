use super::*;
use std::path::PathBuf;

fn store() -> (tempfile::TempDir, CacheStore) {
    let tmp = tempfile::TempDir::new().unwrap();
    let s = CacheStore::new(tmp.path().join("cache"));
    (tmp, s)
}

fn hash(n: u8) -> String {
    // 构造合法的 64 字符十六进制哈希
    blake3::hash(&[n]).to_hex().to_string()
}

// ---------- 分片 ----------

#[test]
fn shard_dirs_takes_first_four_chars() {
    let h = "a3f9e2c1bb";
    let (d1, d2) = shard_dirs(h).unwrap();
    assert_eq!(d1, "a3");
    assert_eq!(d2, "f9");
}

#[test]
fn shard_dirs_rejects_short_hash() {
    for bad in ["", "a", "ab", "abc"] {
        assert_eq!(
            shard_dirs(bad).unwrap_err().code(),
            crate::error::ERR_INVALID_ARGS,
            "{bad:?} 应被拒绝"
        );
    }
    // 恰好 4 个字符可以
    assert!(shard_dirs("abcd").is_ok());
}

#[test]
fn shard_dirs_rejects_path_traversal() {
    for bad in ["../etc/passwd", "..\\x", "a/b/cd", "a3f9.."] {
        assert_eq!(
            shard_dirs(bad).unwrap_err().code(),
            crate::error::ERR_INVALID_ARGS,
            "{bad:?} 是路径穿越攻击，必须拒绝"
        );
    }
}

#[test]
fn path_layout_matches_contract() {
    // docs/contracts.md: cache/<h0:2>/<h2:4>/<fileHash>.webp
    let (_tmp, s) = store();
    let h = hash(7);
    let p = s.path_for(CacheKind::Thumb, &h).unwrap();

    let expected_suffix = PathBuf::from("thumbs")
        .join(&h[0..2])
        .join(&h[2..4])
        .join(format!("{h}.webp"));
    assert!(
        p.ends_with(&expected_suffix),
        "路径布局不符: {}",
        p.display()
    );
}

#[test]
fn thumb_and_preview_have_separate_dirs() {
    let (_tmp, s) = store();
    let h = hash(1);
    let t = s.path_for(CacheKind::Thumb, &h).unwrap();
    let p = s.path_for(CacheKind::Preview, &h).unwrap();
    assert_ne!(t, p);
    assert!(t.to_string_lossy().contains("thumbs"));
    assert!(p.to_string_lossy().contains("previews"));
}

// ---------- 读写 ----------

#[test]
fn write_then_read_roundtrip() {
    let (_tmp, s) = store();
    let h = hash(2);
    let data = b"fake webp content";

    assert!(!s.contains(CacheKind::Thumb, &h));
    assert!(s.read(CacheKind::Thumb, &h).is_none());

    let written = s.write(CacheKind::Thumb, &h, data).unwrap();
    assert!(written.exists());

    assert!(s.contains(CacheKind::Thumb, &h));
    assert_eq!(s.read(CacheKind::Thumb, &h).unwrap(), data);
}

#[test]
fn write_creates_nested_directories() {
    let (_tmp, s) = store();
    let h = hash(3);
    let p = s.write(CacheKind::Thumb, &h, b"x").unwrap();
    assert!(p.parent().unwrap().exists(), "两级分片目录应被创建");
    assert!(p.parent().unwrap().parent().unwrap().exists());
}

#[test]
fn write_rejects_empty_data() {
    let (_tmp, s) = store();
    let err = s.write(CacheKind::Thumb, &hash(4), b"").unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS);
}

#[test]
fn write_is_idempotent() {
    let (_tmp, s) = store();
    let h = hash(5);
    let p1 = s.write(CacheKind::Thumb, &h, b"first").unwrap();
    let p2 = s.write(CacheKind::Thumb, &h, b"second").unwrap();

    assert_eq!(p1, p2, "同一哈希应映射到同一路径");
    // 已存在时不应覆盖（避免并发写入互相踩踏）
    assert_eq!(s.read(CacheKind::Thumb, &h).unwrap(), b"first");
}

#[test]
fn no_part_files_left_behind() {
    let (_tmp, s) = store();
    let h = hash(6);
    s.write(CacheKind::Thumb, &h, b"content").unwrap();

    // 目录里不应残留 .part 临时文件
    let dir = s.path_for(CacheKind::Thumb, &h).unwrap();
    let dir = dir.parent().unwrap();
    let leftovers: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".part"))
        .collect();
    assert!(leftovers.is_empty(), "残留临时文件: {leftovers:?}");
}

#[test]
fn remove_deletes_file() {
    let (_tmp, s) = store();
    let h = hash(8);
    s.write(CacheKind::Thumb, &h, b"x").unwrap();
    assert!(s.contains(CacheKind::Thumb, &h));

    s.remove(CacheKind::Thumb, &h).unwrap();
    assert!(!s.contains(CacheKind::Thumb, &h));
}

#[test]
fn remove_missing_file_is_ok() {
    let (_tmp, s) = store();
    s.remove(CacheKind::Thumb, &hash(9)).unwrap();
}

#[test]
fn zero_length_file_is_treated_as_absent() {
    // 模拟被强杀留下的空文件：contains/read 都应视为不存在，
    // 以便上层重新生成
    let (_tmp, s) = store();
    let h = hash(10);
    let p = s.path_for(CacheKind::Thumb, &h).unwrap();
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, b"").unwrap();

    assert!(!s.contains(CacheKind::Thumb, &h));
    assert!(s.read(CacheKind::Thumb, &h).is_none());
}

// ---------- 统计 ----------

#[test]
fn stats_count_files_and_bytes() {
    let (_tmp, s) = store();
    for i in 0..5u8 {
        s.write(CacheKind::Thumb, &hash(i), &[0u8; 100]).unwrap();
    }
    let st = s.stats(CacheKind::Thumb).unwrap();
    assert_eq!(st.file_count, 5);
    assert_eq!(st.total_bytes, 500);

    // 另一类别应为 0
    let st2 = s.stats(CacheKind::Preview).unwrap();
    assert_eq!(st2.file_count, 0);
}

#[test]
fn stats_on_missing_dir_is_zero() {
    let (_tmp, s) = store();
    let st = s.stats(CacheKind::Thumb).unwrap();
    assert_eq!(st.file_count, 0);
    assert_eq!(st.total_bytes, 0);
    assert!((st.total_mb() - 0.0).abs() < f64::EPSILON);
}

// ---------- 哈希 ----------

#[test]
fn content_hash_is_stable_and_hex() {
    let h1 = content_hash(b"hello");
    let h2 = content_hash(b"hello");
    let h3 = content_hash(b"world");

    assert_eq!(h1, h2, "相同内容必须产生相同哈希");
    assert_ne!(h1, h3, "不同内容必须产生不同哈希");
    assert_eq!(h1.len(), 64, "BLAKE3 十六进制应为 64 字符");
    assert!(h1.bytes().all(|b| b.is_ascii_hexdigit()));
}

#[test]
fn content_hash_fits_shard_dirs() {
    // 真实哈希必须能被分片函数接受
    let h = content_hash(b"miaopic");
    let (d1, d2) = shard_dirs(&h).unwrap();
    assert_eq!(d1.len(), 2);
    assert_eq!(d2.len(), 2);
}

#[test]
fn many_hashes_spread_across_shards() {
    // 分片应均匀，避免所有文件落进同一个目录
    let mut shards = std::collections::HashSet::new();
    for i in 0..200u16 {
        let h = content_hash(&i.to_le_bytes());
        let (d1, _) = shard_dirs(&h).unwrap();
        shards.insert(d1);
    }
    assert!(
        shards.len() > 100,
        "200 个哈希只落到 {} 个一级目录，分片不均匀",
        shards.len()
    );
}

// ---------- 并发 ----------

#[test]
fn concurrent_writes_do_not_corrupt() {
    use std::sync::Arc;
    let (_tmp, s) = store();
    let s = Arc::new(s);
    let h = Arc::new(hash(99));
    let data = Arc::new(vec![7u8; 4096]);

    let mut handles = Vec::new();
    for _ in 0..8 {
        let s = Arc::clone(&s);
        let h = Arc::clone(&h);
        let data = Arc::clone(&data);
        handles.push(std::thread::spawn(move || {
            s.write(CacheKind::Thumb, &h, &data)
        }));
    }

    for hd in handles {
        hd.join().unwrap().unwrap();
    }

    // 最终内容必须完整，不能是半截
    let got = s.read(CacheKind::Thumb, &h).unwrap();
    assert_eq!(got.len(), 4096, "并发写入导致文件损坏");
    assert!(got.iter().all(|&b| b == 7));
}

// ---------- previews/ 独立 LRU 配额淘汰 ----------

#[test]
fn previews_eviction_removes_oldest_mtime_down_to_watermark() {
    use std::time::{Duration, SystemTime};

    let (_tmp, s) = store();
    // 写入 1 个 thumb 文件，确保 previews 淘汰不会波及 thumbs/
    let thumb_h = hash(200);
    s.write(CacheKind::Thumb, &thumb_h, &[9u8; 500]).unwrap();

    let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let mut hashes = Vec::new();
    for i in 0..5u8 {
        let h = hash(100 + i);
        let p = s.write(CacheKind::Preview, &h, &[i; 300]).unwrap();
        let mtime = base + Duration::from_secs(u64::from(i) * 60);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        hashes.push(h);
    }
    assert_eq!(s.stats(CacheKind::Preview).unwrap().total_bytes, 1500);

    // 未超配额时不淘汰
    let (ev0, freed0) = s.evict_previews_to_quota(2000, 1200).unwrap();
    assert_eq!((ev0, freed0), (0, 0));

    // 配额 1000B，水位 600B -> 应按最旧 mtime 顺序淘汰前 3 个（900B），保留最新 2 个（600B）
    let (evicted, freed) = s.evict_previews_to_quota(1000, 600).unwrap();
    assert_eq!(evicted, 3);
    assert_eq!(freed, 900);
    for h in &hashes[..3] {
        assert!(!s.contains(CacheKind::Preview, h), "最旧的 preview 应已被淘汰");
    }
    for h in &hashes[3..] {
        assert!(s.contains(CacheKind::Preview, h), "较新的 preview 应保留");
    }
    assert_eq!(s.stats(CacheKind::Preview).unwrap().total_bytes, 600);
    assert!(s.contains(CacheKind::Thumb, &thumb_h), "thumbs/ 目录不得受 previews 淘汰影响");
}

#[test]
fn cache_store_evict_counters_are_isolated_per_instance() {
    let (_t1, s1) = store();
    let (_t2, s2) = store();

    // 在 s1 上累积 10 次写入不应污染 s2 的独立计数
    for _ in 0..10 {
        s1.maybe_evict_previews(1024);
    }
    assert_eq!(s1.evict_state.writes_since_check.load(Ordering::Relaxed), 10);
    assert_eq!(s2.evict_state.writes_since_check.load(Ordering::Relaxed), 0);

    // 同一 CacheStore 的 clone 及同目录新建实例均共享同一份计数状态（避免临时 Router::new 使淘汰失效）
    let s1_clone = s1.clone();
    s1_clone.maybe_evict_previews(2048);
    assert_eq!(s1.evict_state.writes_since_check.load(Ordering::Relaxed), 11);

    let s1_reopened = CacheStore::new(s1.root());
    s1_reopened.maybe_evict_previews(4096);
    assert_eq!(s1.evict_state.writes_since_check.load(Ordering::Relaxed), 12);
}

#[test]
fn header_precheck_estimates_raw_and_legacy_design_ext_recovers() {
    use crate::media::format::{detect_format, ImageFormat};
    use crate::media::mem_budget::precheck_image_header_bytes;
    use std::path::Path;

    let raw_pre = precheck_image_header_bytes(ImageFormat::CameraRaw, &[0u8; 64]);
    assert!(
        raw_pre.estimated_decode_bytes >= 256 * 1024 * 1024,
        "CameraRaw 预检应申请至少 256 MiB 预算，实测 {}",
        raw_pre.estimated_decode_bytes
    );

    // 历史收件箱误写为 .design 的 ZIP 工程容器应被 detect_format 兼容恢复为 DesignContainer
    let zip_head = b"PK\x03\x04\x14\x00\x00\x00\x08\x00fake_sketch_header";
    assert_eq!(
        detect_format(Path::new("ab12cd34.design"), zip_head).unwrap(),
        ImageFormat::DesignContainer
    );
}
