use super::*;
use std::fs::OpenOptions;
use std::sync::atomic::AtomicBool;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_test_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("miaopic_installer_test_{tag}_{nanos}"));
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

#[test]
fn read_trailer_handles_plain_stub_and_authenticode_signed_exe() {
    let root = temp_test_dir("signed");
    let stub = root.join("stub.exe");
    let src = root.join("src");
    let out = root.join("MiaoPic-Setup.exe");
    let dst = root.join("extracted");

    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("hello.txt"), b"hello miaopic installer").unwrap();

    // Stub itself contains TRAILER_MAGIC literal (simulating .rdata constant).
    let mut stub_data = vec![0x90u8; 4096];
    stub_data.extend_from_slice(TRAILER_MAGIC);
    stub_data.extend_from_slice(&[0x55u8; 256]);
    fs::write(&stub, &stub_data).unwrap();

    // Plain stub without payload must return Ok(None).
    assert_eq!(read_trailer(&stub).unwrap(), None);

    // Unsigned packed installer works.
    let stats = pack_installer(&stub, &src, &out).unwrap();
    let t_unsigned = read_trailer(&out).unwrap().expect("unsigned trailer");
    assert_eq!(t_unsigned.payload_offset, stats.stub_bytes);
    assert_eq!(t_unsigned.payload_len, stats.payload_bytes);

    // Simulate Windows Authenticode signature appended at EOF (7B align + 1400B PKCS#7).
    let mut f = OpenOptions::new().append(true).open(&out).unwrap();
    f.write_all(&[0u8; 7]).unwrap();
    f.write_all(&[0x30u8; 1400]).unwrap();
    f.flush().unwrap();

    let t_signed = read_trailer(&out).unwrap().expect("signed trailer");
    assert_eq!(t_signed, t_unsigned);

    let cancel = AtomicBool::new(false);
    verify_payload_crc(&out, &t_signed, &cancel, |_| {}).unwrap();
    extract_payload(&out, &t_signed, &dst, &cancel, |_| {}).unwrap();
    assert_eq!(
        fs::read_to_string(dst.join("hello.txt")).unwrap(),
        "hello miaopic installer"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn manifest_uninstall_removes_only_installed_files_and_preserves_user_data() {
    let root = temp_test_dir("manifest_uninstall");
    let stub = root.join("stub.exe");
    let src = root.join("src");
    let out = root.join("MiaoPic-Setup.exe");
    let dst = root.join("install_dir");

    fs::create_dir_all(src.join("plugins").join("builtin")).unwrap();
    fs::write(src.join("MiaoPic.exe"), b"fake-app").unwrap();
    fs::write(src.join("plugins").join("builtin").join("a.dll"), b"dll").unwrap();
    fs::write(&stub, vec![0x90u8; 1024]).unwrap();

    pack_installer(&stub, &src, &out).unwrap();
    let trailer = read_trailer(&out).unwrap().unwrap();
    let cancel = AtomicBool::new(false);
    extract_payload(&out, &trailer, &dst, &cancel, |_| {}).unwrap();

    assert!(dst.join(INSTALL_MANIFEST_NAME).is_file(), "应生成 install-manifest.json");
    assert!(dst.join(UNINSTALLER_EXE_NAME).is_file());

    // 模拟用户在安装目录中放置了自己的素材库和文档
    let user_file = dst.join("my_important_notes.txt");
    let user_lib_dir = dst.join("MyPhotoLibrary");
    fs::create_dir_all(&user_lib_dir).unwrap();
    fs::write(&user_file, b"do-not-delete").unwrap();
    fs::write(user_lib_dir.join("cat.png"), b"png-bytes").unwrap();

    let removed = uninstall_by_manifest(&dst).unwrap();
    assert_eq!(removed, 2, "应精准删除清单中的 2 个已安装文件");
    assert!(!dst.join("MiaoPic.exe").exists());
    assert!(!dst.join("plugins").join("builtin").exists(), "变空的已安装子目录应被清理");
    assert!(!dst.join("plugins").exists(), "变空的父级已安装子目录应被清理");
    assert!(user_file.is_file(), "严禁删除同目录下的用户个人文件");
    assert!(
        user_lib_dir.join("cat.png").is_file(),
        "严禁递归删除同目录下的用户素材库目录"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn upgrade_install_prunes_obsolete_and_retired_files_while_preserving_user_data() {
    let root = temp_test_dir("upgrade_prune");
    let stub = root.join("stub.exe");
    let src_v1 = root.join("src_v1");
    let src_v2 = root.join("src_v2");
    let pkg_v1 = root.join("MiaoPic-Setup-v1.exe");
    let pkg_v2 = root.join("MiaoPic-Setup-v2.exe");
    let dst = root.join("install_dir");

    fs::create_dir_all(src_v1.join("plugins-official").join("miaopic.exif-ai-inspector")).unwrap();
    fs::create_dir_all(src_v1.join("plugins-official").join("miaopic.format-imagemagick")).unwrap();
    fs::create_dir_all(src_v1.join("assets").join("imagemagick")).unwrap();
    fs::write(src_v1.join("MiaoPic.exe"), b"v1-app").unwrap();
    fs::write(src_v1.join("miaopic-plugin-sidecar.exe"), b"v1-sidecar").unwrap();
    fs::write(
        src_v1.join("plugins-official").join("miaopic.exif-ai-inspector").join("manifest.json"),
        b"{\"id\":\"miaopic.exif-ai-inspector\"}",
    )
    .unwrap();
    fs::write(
        src_v1.join("plugins-official").join("miaopic.format-imagemagick").join("manifest.json"),
        b"{\"id\":\"miaopic.format-imagemagick\"}",
    )
    .unwrap();
    fs::write(src_v1.join("assets").join("imagemagick").join("policy.xml"), b"<policymap/>").unwrap();
    fs::write(src_v1.join("old_helper.dll"), b"old-dll").unwrap();
    fs::write(&stub, vec![0x90u8; 1024]).unwrap();

    fs::create_dir_all(src_v2.join("plugins-official").join("third.keep")).unwrap();
    fs::write(src_v2.join("MiaoPic.exe"), b"v2-app").unwrap();
    fs::write(
        src_v2.join("plugins-official").join("third.keep").join("manifest.json"),
        b"{\"id\":\"third.keep\",\"v\":2}",
    )
    .unwrap();

    pack_installer(&stub, &src_v1, &pkg_v1).unwrap();
    pack_installer(&stub, &src_v2, &pkg_v2).unwrap();
    let t1 = read_trailer(&pkg_v1).unwrap().unwrap();
    let t2 = read_trailer(&pkg_v2).unwrap().unwrap();
    let cancel = AtomicBool::new(false);

    // 安装旧版
    extract_payload(&pkg_v1, &t1, &dst, &cancel, |_| {}).unwrap();
    let user_note = dst.join("user_keep.txt");
    fs::write(&user_note, b"keep-me").unwrap();

    // 覆盖升级安装新版
    extract_payload(&pkg_v2, &t2, &dst, &cancel, |_| {}).unwrap();
    assert_eq!(fs::read(dst.join("MiaoPic.exe")).unwrap(), b"v2-app");
    assert!(dst.join("plugins-official").join("third.keep").join("manifest.json").is_file());
    assert!(!dst.join("old_helper.dll").exists(), "旧清单中已下线的文件必须被清理");
    assert!(!dst.join("miaopic-plugin-sidecar.exe").exists(), "已退役的官方 sidecar 必须被清理");
    assert!(!dst.join("plugins-official").join("miaopic.exif-ai-inspector").exists(), "已退役的 EXIF/AI 官方插件目录应清理");
    assert!(!dst.join("plugins-official").join("miaopic.format-imagemagick").exists(), "已移除官方插件目录应清理");
    assert!(!dst.join("assets").join("imagemagick").exists(), "已移除 ImageMagick 策略目录应清理");
    assert!(user_note.is_file(), "覆盖升级不得误删用户个人文件");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn clear_pe_security_directory_zeroes_pe32_plus_authenticode_entry() {
    // 构造最小 PE32+ (x64) 头部，填充 Security Directory (DataDirectory[4]) 与 CheckSum
    let mut pe = vec![0u8; 512];
    pe[0..2].copy_from_slice(b"MZ");
    let pe_off: u32 = 0x80;
    pe[0x3C..0x40].copy_from_slice(&pe_off.to_le_bytes());
    pe[0x80..0x84].copy_from_slice(b"PE\0\0");

    let opt_off = 0x80 + 24;
    pe[opt_off..opt_off + 2].copy_from_slice(&0x020Bu16.to_le_bytes()); // PE32+
    pe[opt_off + 64..opt_off + 68].copy_from_slice(&0x1234_5678u32.to_le_bytes()); // CheckSum
    pe[opt_off + 108..opt_off + 112].copy_from_slice(&16u32.to_le_bytes()); // NumberOfRvaAndSizes
    let sec_off = opt_off + 112 + 4 * 8;
    pe[sec_off..sec_off + 4].copy_from_slice(&0x0010_0000u32.to_le_bytes()); // Cert table file offset
    pe[sec_off + 4..sec_off + 8].copy_from_slice(&0x0000_2000u32.to_le_bytes()); // Cert table size

    assert!(clear_pe_security_directory(&mut pe), "应识别并清零 Security Directory");
    assert_eq!(&pe[sec_off..sec_off + 8], &[0u8; 8]);
    assert_eq!(&pe[opt_off + 64..opt_off + 68], &[0u8; 4]);
    assert!(!clear_pe_security_directory(&mut pe), "已清零后再次调用应返回 false");
}

#[cfg(windows)]
#[test]
fn uninstall_by_manifest_reports_error_when_file_is_locked() {
    use std::os::windows::fs::OpenOptionsExt;

    let root = temp_test_dir("locked_uninstall");
    let dst = root.join("install_dir");
    fs::create_dir_all(&dst).unwrap();
    let exe = dst.join("MiaoPic.exe");
    fs::write(&exe, b"running-app").unwrap();
    write_install_manifest(&dst, "3.0.0", &["MiaoPic.exe".to_string()]).unwrap();

    // 以无共享删除标志打开文件，模拟 MiaoPic.exe 正在运行导致删除失败
    let _lock = OpenOptions::new().read(true).share_mode(0).open(&exe).unwrap();
    let err = uninstall_by_manifest(&dst).expect_err("锁定文件无法删除时不得静默报告卸载成功");
    assert!(err.contains("MiaoPic.exe"), "错误提示应列出被占用的文件名，实际: {err}");
    drop(_lock);

    // 解锁后重试卸载应成功
    assert_eq!(uninstall_by_manifest(&dst).unwrap(), 1);
    let _ = fs::remove_dir_all(&root);
}

