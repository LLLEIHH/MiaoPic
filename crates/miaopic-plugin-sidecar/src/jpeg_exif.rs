//! JPEG APP1 EXIF TIFF IFD 轻量二进制解析器。

use crate::exif_ai::MetaEntry;

pub fn parse_jpeg_exif(buf: &[u8]) -> Vec<MetaEntry> {
    let mut entries = Vec::new();
    if buf.len() < 16 || buf[0] != 0xff || buf[1] != 0xd8 {
        return entries;
    }
    let mut offset = 2usize;
    while offset < buf.len() {
        if buf[offset] != 0xff {
            break;
        }
        // 跳过任意数量的 0xFF 填充字节
        while offset < buf.len() && buf[offset] == 0xff {
            offset += 1;
        }
        if offset >= buf.len() {
            break;
        }
        let marker = buf[offset];
        offset += 1;
        // SOS (0xDA)、EOI (0xD9) 或无效填充字节 0x00：停止头部扫描
        if marker == 0xda || marker == 0xd9 || marker == 0x00 {
            break;
        }
        // 独立无长度字段标记：TEM (0x01)、RST0..RST7 (0xD0..=0xD7)
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        if offset + 2 > buf.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([buf[offset], buf[offset + 1]]) as usize;
        if seg_len < 2 || offset + seg_len > buf.len() {
            break;
        }
        if marker == 0xe1 && seg_len > 8 {
            let seg = &buf[offset + 2..offset + seg_len];
            if let Some(tiff) = seg.strip_prefix(b"Exif\0\0") {
                parse_tiff_ifd(tiff, &mut entries);
                break;
            }
        }
        offset += seg_len;
    }
    entries
}

fn parse_tiff_ifd(tiff: &[u8], entries: &mut Vec<MetaEntry>) {
    if tiff.len() < 8 {
        return;
    }
    let le = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return,
    };
    let ru16 = |o: usize| {
        let b = [tiff[o], tiff[o + 1]];
        if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) }
    };
    if ru16(2) != 42 {
        return;
    }
    let ru32 = |o: usize| {
        let b = [tiff[o], tiff[o + 1], tiff[o + 2], tiff[o + 3]];
        if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) }
    };

    let read_ifd = |ifd_off: usize, tags: &[(u16, &str)], out: &mut Vec<MetaEntry>| -> Option<usize> {
        if ifd_off + 2 > tiff.len() {
            return None;
        }
        let mut sub_ifd = None;
        for i in 0..ru16(ifd_off) as usize {
            let e = ifd_off + 2 + i * 12;
            if e + 12 > tiff.len() {
                break;
            }
            let (tag, typ, num, val_off) = (ru16(e), ru16(e + 2), ru32(e + 4) as usize, e + 8);
            if tag == 0x8769 {
                sub_ifd = Some(ru32(val_off) as usize);
                continue;
            }
            let Some(&(_, key)) = tags.iter().find(|&&(t, _)| t == tag) else {
                continue;
            };
            match (typ, num) {
                (2, n) if n > 0 => {
                    let ptr = if n <= 4 { val_off } else { ru32(val_off) as usize };
                    if let Some(slice) = tiff.get(ptr..ptr.saturating_add(n)) {
                        let s = String::from_utf8_lossy(slice).trim_end_matches('\0').trim().to_string();
                        if !s.is_empty() {
                            out.push(MetaEntry::text(key, s));
                        }
                    }
                }
                (3, 1) => {
                    let v = ru16(val_off);
                    out.push(MetaEntry::number(key, v.to_string(), f64::from(v)));
                }
                (5, 1) => {
                    let ptr = ru32(val_off) as usize;
                    if ptr.saturating_add(8) <= tiff.len() {
                        let (n, d) = (f64::from(ru32(ptr)), f64::from(ru32(ptr + 4)));
                        if d > 0.0 {
                            let val = n / d;
                            let label = if key == "exif.exposure" && val > 0.0 && val < 1.0 {
                                format!("1/{}s", (1.0 / val).round() as u64)
                            } else {
                                format!("{val:.2}").trim_end_matches('0').trim_end_matches('.').to_string()
                            };
                            out.push(MetaEntry::number(key, label, val));
                        }
                    }
                }
                _ => {}
            }
        }
        sub_ifd
    };

    let exif_ptr = read_ifd(
        ru32(4) as usize,
        &[(0x010f, "exif.make"), (0x0110, "exif.model"), (0x0131, "exif.software")],
        entries,
    );
    if let Some(sub) = exif_ptr {
        read_ifd(
            sub,
            &[
                (0x8827, "exif.iso"),
                (0x829a, "exif.exposure"),
                (0x829d, "exif.fnumber"),
                (0x920a, "exif.focal_length"),
            ],
            entries,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_tiff_with_make(magic_bytes: [u8; 2], magic_42: u16) -> Vec<u8> {
        let mut tiff = Vec::new();
        tiff.extend_from_slice(&magic_bytes);
        tiff.extend_from_slice(&magic_42.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes()); // IFD0 offset = 8
        tiff.extend_from_slice(&1u16.to_le_bytes()); // 1 entry
        // Tag 0x010F (Make), type ASCII (2), count 4, inline "Cat\0"
        tiff.extend_from_slice(&0x010Fu16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&4u32.to_le_bytes());
        tiff.extend_from_slice(b"Cat\0");
        tiff.extend_from_slice(&0u32.to_le_bytes()); // next IFD
        tiff
    }

    #[test]
    fn parse_jpeg_exif_handles_ff_padding_standalone_markers_and_validates_tiff_magic() {
        let tiff = build_tiff_with_make(*b"II", 42);
        let mut payload = b"Exif\0\0".to_vec();
        payload.extend_from_slice(&tiff);
        let seg_len = (payload.len() + 2) as u16;

        // SOI + TEM(0x01) + RST0(0xD0) + 多个 0xFF 填充 + APP1
        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0x01, 0xFF, 0xD0, 0xFF, 0xFF, 0xFF, 0xE1];
        jpeg.extend_from_slice(&seg_len.to_be_bytes());
        jpeg.extend_from_slice(&payload);
        jpeg.extend_from_slice(&[0xFF, 0xD9]);

        let parsed = parse_jpeg_exif(&jpeg);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].meta_key, "exif.make");
        assert_eq!(parsed[0].meta_value, "Cat");

        // 非法 TIFF 字节序 / 非 42 魔数必须被拒绝
        for bad_tiff in [build_tiff_with_make(*b"XX", 42), build_tiff_with_make(*b"II", 43)] {
            let mut bad_payload = b"Exif\0\0".to_vec();
            bad_payload.extend_from_slice(&bad_tiff);
            let bad_len = (bad_payload.len() + 2) as u16;
            let mut bad_jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
            bad_jpeg.extend_from_slice(&bad_len.to_be_bytes());
            bad_jpeg.extend_from_slice(&bad_payload);
            bad_jpeg.extend_from_slice(&[0xFF, 0xD9]);
            assert!(parse_jpeg_exif(&bad_jpeg).is_empty());
        }
    }
}
