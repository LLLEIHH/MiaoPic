//! Eagle 解析层单元测试。
//!
//! 全部用手工构造的 JSON 字符串，不依赖真实库 —— 真实库只在
//! `cargo run --example eagle_import` 里验证（见 `examples/`）。

use super::*;
// 扫描/校验已拆到 parse_scan.rs，测试仍需覆盖它们
use super::super::parse_scan::{scan_library, validate_library_dir};

fn item_json(extra: &str) -> String {
    format!(r#"{{"id":"ABC123","name":"测试图","ext":"png","size":1234,"width":800,"height":600{extra}}}"#)
}

fn files(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| s.to_string()).collect()
}

// ---------- 文件夹树 ----------

#[test]
fn parses_flat_folders_at_root() {
    let root: serde_json::Value = serde_json::from_str(
        r#"{"folders":[{"id":"A","name":"人像","children":[]},{"id":"B","name":"场景","children":[]}]}"#,
    )
    .unwrap();

    let out = parse_folder_tree(&root).unwrap();
    assert_eq!(out.len(), 2);
    assert_eq!(out[0].eagle_id, "A");
    assert_eq!(out[0].name, "人像");
    assert_eq!(out[0].parent, None);
    assert_eq!(out[1].eagle_id, "B");
    assert_eq!(out[1].sort_index, 1);
}

#[test]
fn expands_inline_children_recursively() {
    // 这是 Eagle 格式最关键的陷阱：顶层只放一级，后续是内联对象。
    // 不递归只会解析出 1 个，而实际有 3 个。
    let root: serde_json::Value = serde_json::from_str(
        r#"{"folders":[{"id":"A","name":"父","children":[
                {"id":"B","name":"子1","children":[
                    {"id":"C","name":"孙","children":[]}
                ]},
                {"id":"D","name":"子2","children":[]}
            ]}]}"#,
    )
    .unwrap();

    let out = parse_folder_tree(&root).unwrap();
    let ids: Vec<&str> = out.iter().map(|f| f.eagle_id.as_str()).collect();
    // 深度优先、父先于子
    assert_eq!(ids, vec!["A", "B", "C", "D"]);

    // 父子下标关系必须正确
    let by_id = |id: &str| out.iter().find(|f| f.eagle_id == id).unwrap();
    assert_eq!(by_id("A").parent, None);
    let a_idx = out.iter().position(|f| f.eagle_id == "A").unwrap();
    assert_eq!(by_id("B").parent, Some(a_idx));
    let b_idx = out.iter().position(|f| f.eagle_id == "B").unwrap();
    assert_eq!(by_id("C").parent, Some(b_idx));
    // D 的父仍是 A，不是 B（同级关系不能被递归搞混）
    assert_eq!(by_id("D").parent, Some(a_idx));
}

#[test]
fn preserves_sibling_order_via_sort_index() {
    let root: serde_json::Value = serde_json::from_str(
        r#"{"folders":[{"id":"A","name":"父","children":[
                {"id":"X","name":"第一","children":[]},
                {"id":"Y","name":"第二","children":[]},
                {"id":"Z","name":"第三","children":[]}
            ]}]}"#,
    )
    .unwrap();

    let out = parse_folder_tree(&root).unwrap();
    let kids: Vec<(&str, usize)> = out
        .iter()
        .filter(|f| f.parent.is_some())
        .map(|f| (f.eagle_id.as_str(), f.sort_index))
        .collect();
    assert_eq!(kids, vec![("X", 0), ("Y", 1), ("Z", 2)]);
}

#[test]
fn skips_folders_without_id() {
    let root: serde_json::Value =
        serde_json::from_str(r#"{"folders":[{"name":"无 id","children":[]},{"id":"B","name":"有 id"}]}"#)
            .unwrap();
    let out = parse_folder_tree(&root).unwrap();
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].eagle_id, "B");
}

#[test]
fn rejects_metadata_without_folders_array() {
    let root: serde_json::Value = serde_json::from_str(r#"{"images":[]}"#).unwrap();
    let err = parse_folder_tree(&root).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS);
}

#[test]
fn folder_name_defaults_when_missing() {
    let root: serde_json::Value =
        serde_json::from_str(r#"{"folders":[{"id":"A","children":[]}]}"#).unwrap();
    let out = parse_folder_tree(&root).unwrap();
    assert_eq!(out[0].name, "未命名");
}

#[test]
fn deeply_nested_folders_are_capped_without_stack_overflow() {
    // 构造 200 层嵌套。注意 serde_json 自身有 ~128 层递归上限会先报错，
    // 所以这里验证的是「要么被 serde 拒绝，要么被我们的深度上限截断」——
    // 两种情况都必须是**可控失败**而不是崩栈。
    let mut inner = String::from(r#"{"id":"L200","name":"底","children":[]}"#);
    for i in (0..200).rev() {
        inner = format!(r#"{{"id":"L{i}","name":"第{i}层","children":[{inner}]}}"#);
    }
    let root_json = format!(r#"{{"folders":[{inner}]}}"#);

    match serde_json::from_str::<serde_json::Value>(&root_json) {
        Ok(root) => {
            // serde 能解析（说明上限更高）：我们的深度上限要拦住它
            let out = parse_folder_tree(&root).unwrap();
            assert!(!out.is_empty());
            assert!(out.len() <= 200, "深度上限未生效: {}", out.len());
        }
        Err(e) => {
            // serde 先拒绝 —— 同样安全，且错误信息应可读
            assert!(
                e.to_string().contains("recursion"),
                "意外错误: {e}"
            );
        }
    }
}

#[test]
fn nested_depth_of_60_is_fully_parsed() {
    // 我们的上限是 64 层，Eagle 实测最大 4 层 —— 60 层必须完整解析，不能被误截断
    let mut inner = String::from(r#"{"id":"L59","name":"底","children":[]}"#);
    for i in (0..59).rev() {
        inner = format!(r#"{{"id":"L{i}","name":"第{i}层","children":[{inner}]}}"#);
    }
    let root: serde_json::Value =
        serde_json::from_str(&format!(r#"{{"folders":[{inner}]}}"#)).unwrap();
    let out = parse_folder_tree(&root).unwrap();
    assert_eq!(out.len(), 60, "60 层必须全解析，实际 {}", out.len());
}

// ---------- 素材元信息 ----------

#[test]
fn parses_full_item_metadata() {
    let raw = item_json(
        r#","tags":["卧室","暖色"],"folders":["F1","F2"],"url":"https://example.com",
        "annotation":"备注内容","isDeleted":false,"mtime":1700000000000,
        "palettes":[{"color":[234,232,230],"ratio":60},{"color":[209,182,141],"ratio":9}]"#,
    );
    let dir = std::path::Path::new("X:/lib/images/ABC123.info");
    let item = parse_item_metadata(&raw, dir, &files(&["测试图.png", "测试图_thumbnail.png"])).unwrap();

    assert_eq!(item.eagle_id, "ABC123");
    assert_eq!(item.name, "测试图");
    assert_eq!(item.ext, "png");
    assert_eq!(item.file_size, 1234);
    assert_eq!((item.width, item.height), (800, 600));
    assert_eq!(item.tags, vec!["卧室", "暖色"]);
    assert_eq!(item.folder_ids, vec!["F1", "F2"]);
    assert_eq!(item.source_url, "https://example.com");
    assert_eq!(item.annotation, "备注内容");
    assert!(!item.is_deleted);
    assert_eq!(item.mtime_ms, 1_700_000_000_000);
    assert_eq!(item.palettes.len(), 2);
    assert_eq!(item.palettes[0].r, 234);
    assert_eq!(item.palettes[0].ratio, 60.0);
    // 必须选中原图，不能选缩略图
    assert_eq!(item.file_path.file_name().unwrap(), "测试图.png");
}

#[test]
fn selects_original_not_thumbnail() {
    let raw = item_json("");
    let dir = std::path::Path::new("X:/lib/images/ABC123.info");
    let item = parse_item_metadata(
        &raw,
        dir,
        &files(&["测试图_thumbnail.png", "测试图.png"]),
    )
    .unwrap();
    assert_eq!(item.file_path.file_name().unwrap(), "测试图.png");
}

#[test]
fn falls_back_to_same_extension_when_name_mismatches() {
    // Eagle 会 sanitize 文件名（去非法字符/截断），name 拼不出真实文件名
    let raw = item_json("");
    let dir = std::path::Path::new("X:/lib/images/ABC123.info");
    let item = parse_item_metadata(
        &raw,
        dir,
        &files(&["sanitized_filename.png", "测试图_thumbnail.png"]),
    )
    .unwrap();
    assert_eq!(item.file_path.file_name().unwrap(), "sanitized_filename.png");
}

#[test]
fn case_insensitive_filename_match() {
    let raw = item_json("");
    let dir = std::path::Path::new("X:/lib/images/ABC123.info");
    let item =
        parse_item_metadata(&raw, dir, &files(&["测试图.PNG"])).unwrap();
    assert_eq!(item.file_path.file_name().unwrap(), "测试图.PNG");
}

#[test]
fn refuses_thumbnail_when_only_thumbnail_exists() {
    // 仅剩缩略图时宁可报缺失，也不能把 400px 缩略图当原图入库
    let raw = item_json("");
    let dir = std::path::Path::new("X:/lib/images/ABC123.info");
    let err = parse_item_metadata(&raw, dir, &files(&["测试图_thumbnail.png"])).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_ASSET_NOT_FOUND);
}

#[test]
fn is_thumbnail_recognizes_suffix() {
    assert!(is_thumbnail("a_thumbnail.png"));
    assert!(is_thumbnail("a_Thumbnail.PNG"));
    assert!(is_thumbnail("a_thumbnail"));
    // 不是缩略图
    assert!(!is_thumbnail("a.png"));
    assert!(!is_thumbnail("thumbnail.png"));
    assert!(!is_thumbnail("a_thumbnailx.png"));
}

#[test]
fn missing_optional_fields_use_safe_defaults() {
    let raw = r#"{"id":"X","name":"n","ext":"jpg"}"#;
    let dir = std::path::Path::new("X:/lib/images/X.info");
    let item = parse_item_metadata(raw, dir, &files(&["n.jpg"])).unwrap();
    assert_eq!((item.width, item.height), (0, 0));
    assert_eq!(item.file_size, 0);
    assert!(item.tags.is_empty());
    assert!(item.folder_ids.is_empty());
    assert!(item.palettes.is_empty());
    assert!(item.source_url.is_empty());
    assert!(!item.is_deleted);
}

#[test]
fn negative_dimensions_are_clamped_to_zero() {
    // 恶意/损坏的元数据可能给负数，落库前必须归一化
    let raw = r#"{"id":"X","name":"n","ext":"jpg","width":-5,"height":-1}"#;
    let dir = std::path::Path::new("X:/lib/images/X.info");
    let item = parse_item_metadata(raw, dir, &files(&["n.jpg"])).unwrap();
    assert_eq!((item.width, item.height), (0, 0));
}

#[test]
fn rejects_metadata_without_id() {
    let err = parse_item_metadata("{}", std::path::Path::new("X"), &files(&[])).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
}

#[test]
fn rejects_truncated_json() {
    // 实测库里有 1 个"Unexpected non-whitespace character after JSON"
    let err = parse_item_metadata(
        r#"{"id":"A","name":"n"}{"id":"B"}"#,
        std::path::Path::new("X"),
        &files(&["n.png"]),
    )
    .unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
}

#[test]
fn infers_ext_from_filename_when_metadata_omits_it() {
    let raw = r#"{"id":"X","name":"n"}"#;
    let dir = std::path::Path::new("X:/lib/images/X.info");
    let item = parse_item_metadata(raw, dir, &files(&["n.webp"])).unwrap();
    assert_eq!(item.ext, "webp");
}

// ---------- palettes ----------

#[test]
fn skips_malformed_palettes_individually() {
    let raw = item_json(
        r#","palettes":[
            {"color":[1,2,3],"ratio":10},
            {"color":[1,2],"ratio":5},
            {"color":[300,0,0],"ratio":5},
            {"color":[4,5,6],"ratio":7}
        ]"#,
    );
    let dir = std::path::Path::new("X:/lib/images/X.info");
    let item = parse_item_metadata(&raw, dir, &files(&["测试图.png"])).unwrap();
    // 第 2 条颜色不足 3 个、第 3 条越界，都应被跳过
    assert_eq!(item.palettes.len(), 2);
    assert_eq!(item.palettes[0].r, 1);
    assert_eq!(item.palettes[1].r, 4);
}

#[test]
fn palette_ratio_missing_defaults_to_zero() {
    let raw = item_json(r#","palettes":[{"color":[1,2,3]}]"#);
    let dir = std::path::Path::new("X:/lib/images/X.info");
    let item = parse_item_metadata(&raw, dir, &files(&["测试图.png"])).unwrap();
    assert_eq!(item.palettes[0].ratio, 0.0);
}

// ---------- 库校验 ----------

#[test]
fn validate_rejects_missing_dir() {
    let err = validate_library_dir(std::path::Path::new("Z:/definitely/not/here")).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_ASSET_NOT_FOUND);
}

#[test]
fn scan_rejects_non_eagle_dir() {
    // 用一个真实存在但不是 Eagle 库的目录
    let tmp = std::env::temp_dir();
    let err = scan_library(&tmp).unwrap_err();
    assert!(
        err.code() == crate::error::ERR_INVALID_ARGS
            || err.code() == crate::error::ERR_ASSET_NOT_FOUND,
        "实际错误码 {}",
        err.code()
    );
}

#[test]
fn importable_count_excludes_deleted() {
    let mut scan = EagleLibraryScan::default();
    let dir = std::path::Path::new("X");
    let mk = |id: &str, deleted: bool| {
        let raw = format!(
            r#"{{"id":"{id}","name":"n","ext":"png","isDeleted":{deleted}}}"#
        );
        parse_item_metadata(&raw, dir, &files(&["n.png"])).unwrap()
    };
    scan.items.push(mk("A", false));
    scan.items.push(mk("B", true));
    scan.items.push(mk("C", false));
    assert_eq!(scan.importable_count(), 2);
}
