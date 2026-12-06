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
