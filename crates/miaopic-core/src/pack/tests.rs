use std::fs;
use std::path::PathBuf;

use rusqlite::params;

use super::export::{export_pack, PackExportScope};
use super::import::import_pack;
use super::zip_io::{ZipReader, ZipWriter};
use super::{PackManifest, MANIFEST_ENTRY_NAME};
use crate::db::{annotations, folders, indexed_fs, migrate, roots, tags, Db, OpenMode};
use crate::import::types::NoopSink;

fn make_temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("miaopic_pack_test_{tag}_{nanos}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_tiny_png(rgb: [u8; 3]) -> Vec<u8> {
    let mut img = image::RgbImage::new(4, 4);
    for p in img.pixels_mut() {
        *p = image::Rgb(rgb);
    }
    let mut bytes = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut bytes);
    img.write_to(&mut cursor, image::ImageFormat::Png).unwrap();
    bytes
}

#[allow(clippy::too_many_arguments)]
fn insert_asset_full(
    conn: &rusqlite::Connection,
    id: &str,
    root_id: &str,
    rel_path: &str,
    file_name: &str,
    ext: &str,
    bytes: &[u8],
    rating: i64,
    note: &str,
    source_url: &str,
    is_trashed: i32,
) {
    let hash = blake3::hash(bytes).to_hex().to_string();
    conn.execute(
        "INSERT INTO assets
         (id, root_id, rel_path, file_name, ext, file_size, file_hash, natural_width, natural_height,
          aspect_ratio, color_mode, bit_depth, rating, note, source_url, is_offline, is_trashed,
          mtime_ms, imported_at, updated_at, hlc_ts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 4, 4, 1.0, 'RGB', 8, ?8, ?9, ?10, 0, ?11, 1000, 1, 1, '')",
        params![
            id,
            root_id,
            rel_path,
            file_name,
            ext,
            bytes.len() as i64,
            hash,
            rating,
            note,
            source_url,
            is_trashed
        ],
    )
    .unwrap();
}

#[test]
fn zip_io_roundtrip_crc_and_security_checks() {
    let base = make_temp_dir("zip_io");
    let src_file = base.join("sample.bin");
    let payload = b"hello miaopack binary payload 0123456789".repeat(2048);
    fs::write(&src_file, &payload).unwrap();

    let zip_path = base.join("test.miaopack");
    {
        let f = fs::File::create(&zip_path).unwrap();
        let mut zw = ZipWriter::create(f);
        let (len, hash) = zw.add_stored_file("blobs/中文测试.bin", &src_file).unwrap();
        assert_eq!(len, payload.len() as u64);
        assert_eq!(hash, blake3::hash(&payload).to_hex().to_string());
        zw.add_deflated_bytes("manifest.json", br#"{"hello":"world","repeat":"aaaaaaaaaaaaaaa"}"#)
            .unwrap();
        assert!(zw.add_deflated_bytes("../evil.txt", b"x").is_err());
        zw.finish().unwrap();
    }

    let mut zr = ZipReader::open(&zip_path).unwrap();
    assert!(zr.contains("blobs/中文测试.bin"));
    let manifest_raw = zr.read_entry_bytes("manifest.json", 1024 * 1024).unwrap();
    assert!(String::from_utf8(manifest_raw).unwrap().contains("hello"));

    let mut extracted = Vec::new();
    let (ext_len, ext_hash) = zr
        .extract_entry_to_writer("blobs/中文测试.bin", &mut extracted)
        .unwrap();
    assert_eq!(ext_len, payload.len() as u64);
    assert_eq!(extracted, payload);
    assert_eq!(ext_hash, blake3::hash(&payload).to_hex().to_string());

    // 破坏其中一个字节验证 CRC-32 必定拦截
    let mut corrupted = fs::read(&zip_path).unwrap();
    corrupted[80] ^= 0xFF;
    let bad_path = base.join("corrupted.miaopack");
    fs::write(&bad_path, &corrupted).unwrap();
    let mut bad_zr = ZipReader::open(&bad_path).unwrap();
    let mut sink = Vec::new();
    assert!(bad_zr.extract_entry_to_writer("blobs/中文测试.bin", &mut sink).is_err());

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn full_library_pack_roundtrip_into_managed_root_and_subfolder() {
    let base = make_temp_dir("lib_roundtrip");
    let src_lib = base.join("src_lib");
    let dst_lib = base.join("dst_lib");
    fs::create_dir_all(&src_lib).unwrap();
    fs::create_dir_all(&dst_lib).unwrap();

    let png_a = make_tiny_png([240, 40, 40]);
    let png_b = make_tiny_png([40, 180, 90]);
    let png_c = make_tiny_png([50, 90, 230]);
    fs::write(src_lib.join("a.png"), &png_a).unwrap();
    fs::write(src_lib.join("b.png"), &png_b).unwrap();
    fs::write(src_lib.join("c.png"), &png_c).unwrap();

    // 1) 构建源库（含嵌套文件夹、空文件夹、未分类素材、多分组素材、标签、星级、备注、URL、主色、图钉批注、离线与回收站）
    let src_db_path = src_lib.join("library.db");
    let mut src_db = Db::open(&src_db_path, OpenMode::ReadWrite).unwrap();
    migrate(src_db.conn_mut()).unwrap();
    let root = roots::create(
        src_db.conn(),
        roots::NewLibraryRoot {
            name: "源素材库",
            root_path: &src_lib.to_string_lossy(),
            volume_id: None,
            mode: roots::RootMode::Managed,
        },
    )
    .unwrap();

    let f_char = folders::create(src_db.conn(), None, "角色参考").unwrap();
    folders::set_color(src_db.conn(), &f_char.id, Some("#FF6B6B")).unwrap();
    let f_sub = folders::create(src_db.conn(), Some(&f_char.id), "立绘").unwrap();
    let _f_empty = folders::create(src_db.conn(), None, "空分类").unwrap();

    insert_asset_full(
        src_db.conn(),
        "a1",
        &root.id,
        "a.png",
        "hero.png",
        "png",
        &png_a,
        5,
        "主角设定图",
        "https://example.com/hero",
        0,
    );
    insert_asset_full(
        src_db.conn(),
        "a2",
        &root.id,
        "b.png",
        "orphan.png",
        "png",
        &png_b,
        3,
        "未分类参考",
        "",
        0,
    );
    insert_asset_full(
        src_db.conn(),
        "a3",
        &root.id,
        "missing.png",
        "missing.png",
        "png",
        &png_c,
        1,
        "",
        "",
        0,
    );
    insert_asset_full(
        src_db.conn(),
        "a4",
        &root.id,
        "c.png",
        "trashed.png",
        "png",
        &png_c,
        4,
        "",
        "",
        1,
    );

    // a1 同时在 角色参考 与 立绘 两个文件夹（验证包内 blob 去重 + 多分组还原）
    src_db
        .conn()
        .execute(
            "INSERT INTO asset_folders (asset_id, folder_id, added_at) VALUES ('a1', ?1, 1), ('a1', ?2, 2)",
            params![f_char.id, f_sub.id],
        )
        .unwrap();

    let tid = tags::find_or_create(src_db.conn(), "赛博朋克").unwrap();
    src_db
        .conn()
        .execute(
            "UPDATE tags SET group_name = '风格', color = '#38BDF8' WHERE id = ?1",
            [&tid],
        )
        .unwrap();
    src_db
        .conn()
        .execute(
            "INSERT INTO asset_tags (asset_id, tag_id, added_at) VALUES ('a1', ?1, 1)",
            [&tid],
        )
        .unwrap();
    src_db
        .conn()
        .execute(
            "INSERT INTO asset_colors (asset_id, rank, hex, lab_l, lab_a, lab_b, ratio)
             VALUES ('a1', 0, '#F02828', 54.0, 68.0, 50.0, 1.0)",
            [],
        )
        .unwrap();
    annotations::add_annotation(src_db.conn(), "a1", 0.25, 0.75, "高光细节", Some("#FFAA00")).unwrap();

    let pack_path = base.join("精选合集.miaopack");
    let exp = export_pack(
        src_db.conn(),
        &PackExportScope::Library,
        Some("源素材库"),
        &pack_path,
    )
    .unwrap();
    assert_eq!(exp.exported_folders, 3);
    assert_eq!(exp.exported_assets, 2);
    assert_eq!(exp.unique_blobs, 2);
    assert_eq!(exp.missing_files, 1);
    assert_eq!(exp.failed_files, 0);

    // 2) 导入到全新托管库根目录
    let dst_db_path = dst_lib.join("library.db");
    let mut dst_db = Db::open(&dst_db_path, OpenMode::ReadWrite).unwrap();
    migrate(dst_db.conn_mut()).unwrap();

    let imp = import_pack(
        dst_db.conn_mut(),
        &dst_db_path,
        &pack_path,
        None,
        None,
        &NoopSink,
        "t1",
    )
    .unwrap();
    assert_eq!(imp.root_folder_name, "精选合集");
    assert_eq!(imp.folders_created, 4); // 精选合集 + 角色参考 + 立绘 + 空分类
    assert_eq!(imp.assets_created, 2);
    assert_eq!(imp.duplicates_linked, 0);
    assert_eq!(imp.annotations_created, 1);
    assert_eq!(imp.tags_applied, 1);

    // 验证层级：精选合集 -> {角色参考 (color=#FF6B6B) -> 立绘, 空分类}
    let children = folders::list_children(dst_db.conn(), Some(&imp.root_folder_id)).unwrap();
    let names: Vec<&str> = children.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, vec!["角色参考", "空分类"]);
    assert_eq!(children[0].color.as_deref(), Some("#FF6B6B"));
    let grand = folders::list_children(dst_db.conn(), Some(&children[0].id)).unwrap();
    assert_eq!(grand.len(), 1);
    assert_eq!(grand[0].name, "立绘");

    // 验证未分类素材进入包根文件夹「精选合集」，hero.png 同时归属 角色参考 与 立绘
    assert_eq!(folders::asset_count(dst_db.conn(), &imp.root_folder_id).unwrap(), 1);
    assert_eq!(folders::asset_count(dst_db.conn(), &children[0].id).unwrap(), 1);
    assert_eq!(folders::asset_count(dst_db.conn(), &grand[0].id).unwrap(), 1);

    // 验证元数据、标签分组/颜色、主色与批注完整恢复
    let (aid, rating, note, url): (String, i64, String, String) = dst_db
        .conn()
        .query_row(
            "SELECT id, rating, note, source_url FROM assets WHERE file_name = 'hero.png'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(rating, 5);
    assert_eq!(note, "主角设定图");
    assert_eq!(url, "https://example.com/hero");
    let tag_list = tags::list_tags(dst_db.conn()).unwrap();
    assert_eq!(tag_list.len(), 1);
    assert_eq!(tag_list[0].name, "赛博朋克");
    assert_eq!(tag_list[0].group_name, "风格");
    assert_eq!(tag_list[0].color.as_deref(), Some("#38BDF8"));
    let anns = annotations::list_annotations(dst_db.conn(), &aid).unwrap();
    assert_eq!(anns.len(), 1);
    assert_eq!(anns[0].content, "高光细节");

    // 3) 再次导入到某文件夹下（作为子文件夹）并验证重复导入关联与防重名
    let container = folders::create(dst_db.conn(), None, "项目区").unwrap();
    let imp2 = import_pack(
        dst_db.conn_mut(),
        &dst_db_path,
        &pack_path,
        Some(&container.id),
        None,
        &NoopSink,
        "t2",
    )
    .unwrap();
    assert_eq!(imp2.root_folder_name, "精选合集");
    assert_eq!(imp2.assets_created, 0);
    assert_eq!(imp2.duplicates_linked, 2);
    let sub_of_proj = folders::list_children(dst_db.conn(), Some(&container.id)).unwrap();
    assert_eq!(sub_of_proj.len(), 1);
    assert_eq!(sub_of_proj[0].id, imp2.root_folder_id);
    assert_eq!(folders::asset_count_recursive(dst_db.conn(), &imp2.root_folder_id).unwrap(), 2);

    // 同一父级下再次导入同一包应自动生成「精选合集 (2)」
    let imp3 = import_pack(
        dst_db.conn_mut(),
        &dst_db_path,
        &pack_path,
        Some(&container.id),
        None,
        &NoopSink,
        "t3",
    )
    .unwrap();
    assert_eq!(imp3.root_folder_name, "精选合集 (2)");

    let _ = src_db.close();
    let _ = dst_db.close();
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn folder_pack_export_and_import_into_indexed_library_without_double_nesting() {
    let base = make_temp_dir("folder_indexed");
    let src_lib = base.join("src");
    let idx_lib = base.join("idx");
    fs::create_dir_all(&src_lib).unwrap();
    fs::create_dir_all(&idx_lib).unwrap();

    let png_root = make_tiny_png([10, 200, 120]);
    let png_child = make_tiny_png([120, 80, 220]);
    fs::write(src_lib.join("top.png"), &png_root).unwrap();
    fs::write(src_lib.join("sub.png"), &png_child).unwrap();

    let src_db_path = src_lib.join("library.db");
    let mut src_db = Db::open(&src_db_path, OpenMode::ReadWrite).unwrap();
    migrate(src_db.conn_mut()).unwrap();
    let src_root = roots::create(
        src_db.conn(),
        roots::NewLibraryRoot {
            name: "源库",
            root_path: &src_lib.to_string_lossy(),
            volume_id: None,
            mode: roots::RootMode::Managed,
        },
    )
    .unwrap();

    let f_top = folders::create(src_db.conn(), None, "场景参考").unwrap();
    folders::set_color(src_db.conn(), &f_top.id, Some("#22C55E")).unwrap();
    let f_child = folders::create(src_db.conn(), Some(&f_top.id), "森林").unwrap();
    let _f_other = folders::create(src_db.conn(), None, "无关目录").unwrap();

    insert_asset_full(src_db.conn(), "r1", &src_root.id, "top.png", "top.png", "png", &png_root, 4, "", "", 0);
    insert_asset_full(src_db.conn(), "r2", &src_root.id, "sub.png", "sub.png", "png", &png_child, 2, "", "", 0);
    src_db
        .conn()
        .execute(
            "INSERT INTO asset_folders (asset_id, folder_id, added_at) VALUES ('r1', ?1, 1), ('r2', ?2, 2)",
            params![f_top.id, f_child.id],
        )
        .unwrap();

    // 导出文件夹（含子文件夹）为 .miaopack
    let pack_path = base.join("场景参考"); // 验证自动补齐 .miaopack 后缀
    let exp = export_pack(
        src_db.conn(),
        &PackExportScope::Folder(f_top.id.clone()),
        None,
        &pack_path,
    )
    .unwrap();
    let real_pack = PathBuf::from(&exp.pack_path);
    assert!(real_pack.to_string_lossy().ends_with(".miaopack"));
    assert_eq!(exp.exported_folders, 2); // 场景参考 + 森林
    assert_eq!(exp.exported_assets, 2);

    // 验证 manifest 中不重复嵌套“场景参考”自身
    let mut zr = ZipReader::open(&real_pack).unwrap();
    let m: PackManifest = serde_json::from_slice(&zr.read_entry_bytes(MANIFEST_ENTRY_NAME, 1024 * 1024).unwrap()).unwrap();
    assert_eq!(m.folders.len(), 1);
    assert_eq!(m.folders[0].name, "森林");
    assert_eq!(m.pack_color.as_deref(), Some("#22C55E"));

    // 导入到索引素材库某子文件夹下，验证真实磁盘目录层级与文件落地
    let idx_db_path = idx_lib.join("library.db");
    let mut idx_db = Db::open(&idx_db_path, OpenMode::ReadWrite).unwrap();
    migrate(idx_db.conn_mut()).unwrap();
    let _idx_root = roots::create(
        idx_db.conn(),
        roots::NewLibraryRoot {
            name: "索引库",
            root_path: &idx_lib.to_string_lossy(),
            volume_id: None,
            mode: roots::RootMode::Indexed,
        },
    )
    .unwrap();
    let host_dir = folders::create(idx_db.conn(), None, "工作区").unwrap();
    indexed_fs::sync_folder_create_disk(idx_db.conn(), &idx_db_path, &host_dir.id).unwrap();

    let imp = import_pack(
        idx_db.conn_mut(),
        &idx_db_path,
        &real_pack,
        Some(&host_dir.id),
        None,
        &NoopSink,
        "t_idx",
    )
    .unwrap();
    assert_eq!(imp.root_folder_name, "场景参考");
    assert_eq!(imp.folders_created, 2);
    assert_eq!(imp.assets_created, 2);

    // 真实磁盘路径应严格为 idx/工作区/场景参考/top.png 与 idx/工作区/场景参考/森林/sub.png
    assert_eq!(fs::read(idx_lib.join("工作区").join("场景参考").join("top.png")).unwrap(), png_root);
    assert_eq!(
        fs::read(idx_lib.join("工作区").join("场景参考").join("森林").join("sub.png")).unwrap(),
        png_child
    );

    let _ = src_db.close();
    let _ = idx_db.close();
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn zip_writer_rolls_back_and_truncates_on_mid_file_read_error() {
    struct FailMidRead {
        emitted: bool,
    }
    impl std::io::Read for FailMidRead {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if !self.emitted {
                self.emitted = true;
                let n = buf.len().min(4096);
                buf[..n].fill(0xAB);
                Ok(n)
            } else {
                Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "simulated mid-file read failure",
                ))
            }
        }
    }

    let base = make_temp_dir("zip_mid_err");
    let ok_src = base.join("ok.bin");
    let ok_payload = b"valid entry payload 1234567890".repeat(64);
    fs::write(&ok_src, &ok_payload).unwrap();

    let zip_path = base.join("rollback.miaopack");
    {
        let f = fs::File::create(&zip_path).unwrap();
        let mut zw = ZipWriter::create(f);
        zw.add_stored_file("blobs/ok.bin", &ok_src).unwrap();
        let mut bad_reader = FailMidRead { emitted: false };
        let err = zw.add_stored_reader("blobs/bad.bin", &mut bad_reader, 16384, "bad.bin");
        assert!(err.is_err(), "中途读盘失败必须返回错误");
        zw.add_deflated_bytes("manifest.json", br#"{"ok":true}"#).unwrap();
        zw.finish().unwrap();
    }

    let mut zr = ZipReader::open(&zip_path).unwrap();
    assert!(zr.contains("blobs/ok.bin"));
    assert!(zr.contains("manifest.json"));
    assert!(!zr.contains("blobs/bad.bin"), "失败条目不得写入中央目录或损坏归档");
    let mut out = Vec::new();
    zr.extract_entry_to_writer("blobs/ok.bin", &mut out).unwrap();
    assert_eq!(out, ok_payload);
    assert_eq!(
        zr.read_entry_bytes("manifest.json", 1024).unwrap(),
        br#"{"ok":true}"#
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn zip_reader_rejects_zip64_locator_u64_overflow_and_enforces_extract_budgets() {
    let base = make_temp_dir("zip64_overflow_and_bomb");

    // 1) 构造 100 字节含 ZIP64 Locator 且 z64_off = u64::MAX 的畸形包：Debug/Release 均须安全报错，绝不溢出 panic 或回绕
    let overflow_zip = base.join("z64_overflow.miaopack");
    let mut raw = vec![0u8; 100];
    raw[58..62].copy_from_slice(&0x0706_4b50u32.to_le_bytes());
    raw[66..74].copy_from_slice(&u64::MAX.to_le_bytes());
    raw[78..82].copy_from_slice(&0x0605_4b50u32.to_le_bytes());
    fs::write(&overflow_zip, &raw).unwrap();
    let err = match ZipReader::open(&overflow_zip) {
        Ok(_) => panic!("ZIP64 偏移溢出包必须报错拒绝"),
        Err(e) => e,
    };
    assert_eq!(err.code(), crate::error::ERR_INVALID_ARGS);

    // 2) 验证 read_entry_bytes 的 64 MiB JSON 硬上限以及 extract_entry_to_writer 单条目与整包累计预算拦截
    let budget_zip = base.join("budget.miaopack");
    let payload_a = vec![b'A'; 4096];
    let payload_b = vec![b'B'; 4096];
    {
        let f = fs::File::create(&budget_zip).unwrap();
        let mut zw = ZipWriter::create(f);
        zw.add_deflated_bytes("blobs/a.bin", &payload_a).unwrap();
        zw.add_deflated_bytes("blobs/b.bin", &payload_b).unwrap();
        zw.add_deflated_bytes("manifest.json", br#"{"v":1}"#).unwrap();
        zw.finish().unwrap();
    }

    let mut zr = ZipReader::open(&budget_zip).unwrap();
    // 单条目上限 2048 < 4096：立即拒绝解压
    zr.set_extract_limits(2048, 65536);
    assert!(zr
        .extract_entry_to_writer("blobs/a.bin", &mut Vec::new())
        .is_err());

    // 单条目允许 4096，但整包累计预算 6000：第 1 个成功，第 2 个累计超预算被拦截
    zr.set_extract_limits(4096, 6000);
    let mut out_a = Vec::new();
    zr.extract_entry_to_writer("blobs/a.bin", &mut out_a).unwrap();
    assert_eq!(out_a.len(), 4096);
    assert!(
        zr.extract_entry_to_writer("blobs/b.bin", &mut Vec::new())
            .is_err(),
        "第 2 个条目超出整包累计解压预算时必须被拦截"
    );

    let _ = fs::remove_dir_all(&base);
}
