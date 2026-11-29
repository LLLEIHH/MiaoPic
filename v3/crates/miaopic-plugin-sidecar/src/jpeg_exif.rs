//! JPEG APP1 EXIF TIFF IFD 轻量二进制解析器（从 `exif_ai.rs` 拆出，严守单文件 ≤ 400 行）。

use crate::exif_ai::MetaEntry;

pub fn parse_jpeg_exif(buf: &[u8]) -> Vec<MetaEntry> {
    let mut entries = Vec::new();
    if buf.len() < 16 || buf[0] != 0xff || buf[1] != 0xd8 {
        return entries;
    }
    let mut offset = 2usize;
    while offset + 4 <= buf.len() {
        if buf[offset] != 0xff {
            break;
        }
        let marker = buf[offset + 1];
        if marker == 0xda || marker == 0xd9 {
            break;
        }
        let seg_len = u16::from_be_bytes([buf[offset + 2], buf[offset + 3]]) as usize;
        if seg_len < 2 || offset + 2 + seg_len > buf.len() {
            break;
        }
        if marker == 0xe1 && seg_len > 8 {
            let seg = &buf[offset + 4..offset + 2 + seg_len];
            if seg.starts_with(b"Exif\0\0") {
                parse_tiff_ifd(&seg[6..], &mut entries);
                break;
            }
        }
        offset += 2 + seg_len;
    }
    entries
}

fn parse_tiff_ifd(tiff: &[u8], entries: &mut Vec<MetaEntry>) {
    if tiff.len() < 8 {
        return;
    }
    let le = &tiff[0..2] == b"II";
    let read_u16 = |o: usize| -> u16 {
        if le {
            u16::from_le_bytes([tiff[o], tiff[o + 1]])
        } else {
            u16::from_be_bytes([tiff[o], tiff[o + 1]])
        }
    };
    let read_u32 = |o: usize| -> u32 {
        if le {
            u32::from_le_bytes([tiff[o], tiff[o + 1], tiff[o + 2], tiff[o + 3]])
        } else {
            u32::from_be_bytes([tiff[o], tiff[o + 1], tiff[o + 2], tiff[o + 3]])
        }
    };

    let read_ifd = |ifd_off: usize, tags: &[(u16, &str)], out: &mut Vec<MetaEntry>| -> Option<usize> {
        if ifd_off + 2 > tiff.len() {
            return None;
        }
        let count = read_u16(ifd_off) as usize;
        let mut sub_ifd = None;
        for i in 0..count {
            let e = ifd_off + 2 + i * 12;
            if e + 12 > tiff.len() {
                break;
            }
            let tag = read_u16(e);
            let typ = read_u16(e + 2);
            let num = read_u32(e + 4) as usize;
            let val_off = e + 8;
            if tag == 0x8769 {
                sub_ifd = Some(read_u32(val_off) as usize);
                continue;
            }
            let Some(&(_, key)) = tags.iter().find(|&&(t, _)| t == tag) else {
                continue;
            };
            if typ == 2 && num > 0 {
                let ptr = if num <= 4 { val_off } else { read_u32(val_off) as usize };
                if ptr.saturating_add(num) <= tiff.len() {
                    let s = String::from_utf8_lossy(&tiff[ptr..ptr + num])
                        .trim_end_matches('\0')
                        .trim()
                        .to_string();
                    if !s.is_empty() {
                        out.push(MetaEntry::text(key, s));
                    }
                }
            } else if typ == 3 && num == 1 {
                let v = read_u16(val_off);
                out.push(MetaEntry::number(key, v.to_string(), v as f64));
            } else if typ == 5 && num == 1 {
                let ptr = read_u32(val_off) as usize;
                if ptr.saturating_add(8) <= tiff.len() {
                    let n = read_u32(ptr) as f64;
                    let d = read_u32(ptr + 4) as f64;
                    if d > 0.0 {
                        let val = n / d;
                        let label = if key == "exif.exposure" && val > 0.0 && val < 1.0 {
                            format!("1/{}s", (1.0 / val).round() as u64)
                        } else {
                            format!("{:.2}", val)
                                .trim_end_matches('0')
                                .trim_end_matches('.')
                                .to_string()
                        };
                        out.push(MetaEntry::number(key, label, val));
                    }
                }
            }
        }
        sub_ifd
    };

    let ifd0 = read_u32(4) as usize;
    let exif_ptr = read_ifd(
        ifd0,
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
