//! `import/plan.rs` 单元测试。
//!
//! 用真实临时目录而不是 mock：扫描逻辑的重点就是 `read_dir` /
//! `symlink_metadata` / 扩展名过滤这些**真实文件系统才会暴露**的行为。

use super::*;

struct TmpTree {
    root: PathBuf,
}

impl TmpTree {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "miaopic-plan-test-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Self { root }
    }

    fn write(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let p = self.root.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn s(&self) -> String {
        self.root.to_string_lossy().to_string()
    }
}

impl Drop for TmpTree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn empty_paths_is_rejected() {
    let err = plan_import(&[]).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS);
}

#[test]
fn nonexistent_path_counts_as_unreadable() {
    let plan = plan_import(&["Z:\\definitely-not-here\\x.png".to_string()]).unwrap();
    assert!(plan.files.is_empty());
    assert_eq!(plan.skipped_unreadable, 1);
    assert_eq!(plan.skipped_total(), 1);
}

#[test]
fn single_file_is_collected_with_metadata() {
    let t = TmpTree::new("single");
    let p = t.write("a.png", b"png-bytes");

    let plan = plan_import(&[p.to_string_lossy().to_string()]).unwrap();

    assert_eq!(plan.files.len(), 1, "应收集 1 个文件");
    let f = &plan.files[0];
    assert_eq!(f.ext, "png");
    assert_eq!(f.size, 9);
    assert!(f.mtime_ms > 0, "应读到修改时间");
    assert!(f.path.is_absolute());
}

#[test]
fn directory_is_scanned_recursively() {
    let t = TmpTree::new("recursive");
    t.write("a.png", b"aaa");
    t.write("sub/b.jpg", b"bbb");
    t.write("sub/deep/c.webp", b"ccc");

    let plan = plan_import(&[t.s()]).unwrap();

    assert_eq!(plan.files.len(), 3, "三层目录都应被扫到");
    let exts: Vec<&str> = plan.files.iter().map(|f| f.ext.as_str()).collect();
    assert_eq!(exts, vec!["png", "jpg", "webp"], "结果应按路径排序");
}

#[test]
fn unsupported_extensions_are_skipped_in_dir_scan() {
    let t = TmpTree::new("unsupported");
    t.write("a.png", b"aaa");
    t.write("readme.txt", b"text");
    t.write("archive.zip", b"zip");

    let plan = plan_import(&[t.s()]).unwrap();

    assert_eq!(plan.files.len(), 1, "只收 png");
    assert_eq!(plan.skipped_unsupported, 2);
}

#[test]
fn empty_files_are_skipped() {
    let t = TmpTree::new("empty");
    t.write("zero.png", b"");

    let plan = plan_import(&[t.s()]).unwrap();

    assert!(plan.files.is_empty());
    assert_eq!(plan.skipped_empty, 1);
}

#[test]
fn hidden_and_junk_dirs_are_ignored() {
    let t = TmpTree::new("hidden");
    t.write("keep.png", b"aa");
    t.write(".git/refs/hidden.png", b"bb");
    t.write("__MACOSX/x.png", b"cc");
    t.write("node_modules/pkg/x.png", b"dd");

    let plan = plan_import(&[t.s()]).unwrap();

    assert_eq!(plan.files.len(), 1, "只保留 keep.png");
    assert_eq!(plan.files[0].ext, "png");
    assert!(plan.files[0].path.ends_with("keep.png"));
}

#[test]
fn backup_files_with_tilde_are_skipped() {
    let t = TmpTree::new("tilde");
    t.write("a.psd", b"psd");
    t.write("a.psd~", b"backup");

    let plan = plan_import(&[t.s()]).unwrap();

    assert_eq!(plan.files.len(), 1);
    assert_eq!(plan.files[0].ext, "psd");
    assert_eq!(plan.skipped_unsupported, 1);
}

#[test]
fn tga_and_dds_extensions_are_collected_for_import() {
    let t = TmpTree::new("tga-dds");
    t.write("a.png", b"aa");
    t.write("b.tga", b"tga");
    t.write("c.dds", b"dds");

    let plan = plan_import(&[t.s()]).unwrap();

    assert_eq!(plan.files.len(), 3, "内置 TGA/DDS 应随 PNG 一并纳入导入计划");
    assert_eq!(plan.skipped_tier2, 0);
}

#[test]
fn hdr_and_raw_extensions_are_collected_for_import() {
    let t = TmpTree::new("hdr-plan");
    for name in [
        "a.exr", "b.hdr", "c.avif", "d.heic", "e.heif", "f.jxl", "g.dng", "h.cr3", "i.nef",
        "j.arw", "k.raf",
    ] {
        t.write(name, b"hdr-bytes");
    }

    let plan = plan_import(&[t.s()]).unwrap();
    assert_eq!(plan.files.len(), 11, "全部 9 类 HDR/RAW 扩展名都应被导入计划收集");
    assert_eq!(plan.skipped_tier2, 0);
}

#[test]
fn directly_selected_unknown_ext_is_attempted() {
    // 用户明确点选的文件：扩展名不认识也试一次（魔数可能识别出来）
    let t = TmpTree::new("direct-unknown");
    let p = t.write("weird.xyz", b"\x89PNG\r\n\x1a\nfake");

    let plan = plan_import(&[p.to_string_lossy().to_string()]).unwrap();

    assert_eq!(plan.files.len(), 1, "直接指定的文件应被尝试");
    assert_eq!(plan.files[0].ext, "xyz");
}

#[test]
fn multiple_paths_are_merged_and_sorted() {
    let t = TmpTree::new("multi");
    let a = t.write("z-last.png", b"aa");
    let b = t.write("a-first.png", b"bb");

    let plan = plan_import(&[
        a.to_string_lossy().to_string(),
        b.to_string_lossy().to_string(),
    ])
    .unwrap();

    assert_eq!(plan.files.len(), 2);
    assert!(
        plan.files[0].path.to_string_lossy().contains("a-first"),
        "排序应按路径，与传入顺序无关"
    );
}

#[test]
fn extension_is_lowercased() {
    let t = TmpTree::new("case");
    t.write("PHOTO.PNG", b"aa");

    let plan = plan_import(&[t.s()]).unwrap();

    assert_eq!(plan.files.len(), 1);
    assert_eq!(plan.files[0].ext, "png", "扩展名应规范化为小写");
}

#[test]
fn import_mode_roundtrip() {
    assert_eq!(ImportMode::parse("managed").unwrap(), ImportMode::Managed);
    assert_eq!(ImportMode::parse("indexed").unwrap(), ImportMode::Indexed);
    assert_eq!(ImportMode::Managed.as_str(), "managed");
    assert!(ImportMode::parse("bogus").is_err());
}

#[test]
fn plan_skipped_total_sums_all_buckets() {
    let plan = ImportPlan {
        files: Vec::new(),
        discovered_dirs: Vec::new(),
        skipped_unsupported: 1,
        skipped_empty: 2,
        skipped_tier2: 3,
        skipped_unreadable: 4,
    };
    assert_eq!(plan.skipped_total(), 10);
}

#[cfg(windows)]
#[test]
fn symlinked_dir_is_skipped_to_avoid_loops() {
    // Windows 上创建目录符号链接需要开发者模式或管理员权限，
    // 权限不足时静默跳过（不是失败 —— 环境限制，不是代码缺陷）。
    let t = TmpTree::new("symlink");
    t.write("real/a.png", b"aa");
    let link = t.root.join("loop");
    if std::os::windows::fs::symlink_dir(&t.root, &link).is_err() {
        return;
    }

    let plan = plan_import(&[t.s()]).unwrap();

    // 符号链接被跳过，且不会因为自引用而死循环
    assert!(plan.files.len() <= 1, "符号链接不应引入额外文件");
    assert_eq!(plan.skipped_unreadable, 1, "符号链接计入 unreadable");
}
