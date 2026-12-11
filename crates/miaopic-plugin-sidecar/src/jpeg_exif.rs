//! JPEG APP1 EXIF TIFF IFD 轻量二进制解析器。

use crate::exif_ai::MetaEntry;

pub fn parse_jpeg_exif(buf: &[u8]) -> Vec<MetaEntry> {
    let mut entries = Vec::new();
    if buf.len() < 16 || buf[0] != 0xff || buf[1] != 0xd8 {
        return entries;
    }
    let mut offset = 2usize;
    while offset + 4 <= buf.len() && buf[offset] == 0xff {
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
            if let Some(tiff) = seg.strip_prefix(b"Exif\0\0") {
                parse_tiff_ifd(tiff, &mut entries);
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
    let ru16 = |o: usize| {
        let b = [tiff[o], tiff[o + 1]];
        if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) }
    };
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
