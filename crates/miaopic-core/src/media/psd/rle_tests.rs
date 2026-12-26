use super::*;
use crate::media::psd::testpsd::packbits_encode;

#[test]
fn decodes_literal_run() {
    // 0x02 = 字面量 3 字节
    let src = [0x02u8, b'A', b'B', b'C'];
    let mut dst = [0u8; 3];
    let n = decode_row(&src, &mut dst).unwrap();
    assert_eq!(n, 3);
    assert_eq!(&dst, b"ABC");
}

#[test]
fn decodes_repeat_run() {
    // 0xFE = -2 → 重复 3 次
    let src = [0xFEu8, 0x7F];
    let mut dst = [0u8; 3];
    let n = decode_row(&src, &mut dst).unwrap();
    assert_eq!(n, 3);
    assert_eq!(dst, [0x7F; 3]);
}

#[test]
fn decodes_mixed_runs() {
    // 字面量 2 字节（X Y）+ 重复 3 个 0x00（0xFD = -3 → 4 次？不，-3 表示重复 1-(-3)=4 次）
    // PackBits: n = -3 → count = 1 - (-3) = 4
    let src = [0x01u8, b'X', b'Y', 0xFD, 0x00];
    let mut dst = [0u8; 6];
    let n = decode_row(&src, &mut dst).unwrap();
    assert_eq!(n, 6);
    assert_eq!(&dst, b"XY\x00\x00\x00\x00");
}
#[test]
fn noop_byte_is_skipped() {
    // 0x80 = -128 → 空操作
    let src = [0x80u8, 0x01, b'A', b'B'];
    let mut dst = [0u8; 2];
    let n = decode_row(&src, &mut dst).unwrap();
    assert_eq!(n, 2);
    assert_eq!(&dst, b"AB");
}

#[test]
fn handles_empty_source() {
    let mut dst = [0u8; 4];
    let n = decode_row(&[], &mut dst).unwrap();
    assert_eq!(n, 0);
    assert_eq!(dst, [0u8; 4]);
}

#[test]
fn handles_empty_destination() {
    let mut dst: [u8; 0] = [];
    let n = decode_row(&[0x01, b'A', b'B'], &mut dst).unwrap();
    assert_eq!(n, 0);
}

#[test]
fn stops_at_destination_end() {
    // 目标只有 2 字节，但源能解出更多
    let src = [0x05u8, b'A', b'B', b'C', b'D', b'E', b'F'];
    let mut dst = [0u8; 2];
    // 字面量 6 字节 > 目标 2 字节 → 应报错而非溢出
    let err = decode_row(&src, &mut dst).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
}

#[test]
fn rejects_literal_overflow() {
    // 声称 5 字节字面量，但源只剩 2 字节
    let src = [0x04u8, b'A', b'B'];
    let mut dst = [0u8; 5];
    let err = decode_row(&src, &mut dst).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
    assert!(err.to_string().contains("越界") || err.to_string().contains("超出"));
}

#[test]
fn rejects_repeat_without_data_byte() {
    let src = [0xFEu8]; // 声称重复 3 次，但没有数据字节
    let mut dst = [0u8; 3];
    let err = decode_row(&src, &mut dst).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
}

#[test]
fn rejects_repeat_overflow() {
    // 重复 128 次但目标只有 4 字节
    let src = [0x81u8, 0xAA];
    let mut dst = [0u8; 4];
    let err = decode_row(&src, &mut dst).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
}

#[test]
fn max_literal_run_is_128() {
    // 0x7F = 字面量 128 字节
    let mut src = vec![0x7Fu8];
    let data: Vec<u8> = (0..128).map(|i| i as u8).collect();
    src.extend_from_slice(&data);
    let mut dst = vec![0u8; 128];
    let n = decode_row(&src, &mut dst).unwrap();
    assert_eq!(n, 128);
    assert_eq!(dst, data);
}

#[test]
fn max_repeat_run_is_128() {
    // 0x81 = -127 → 重复 128 次
    let src = [0x81u8, 0x42];
    let mut dst = [0u8; 128];
    let n = decode_row(&src, &mut dst).unwrap();
    assert_eq!(n, 128);
    assert!(dst.iter().all(|&b| b == 0x42));
}

#[test]
fn arbitrary_bytes_never_panic() {
    // 随机/畸形输入只允许返回错误
    let samples: Vec<Vec<u8>> = vec![
        vec![0xFF],
        vec![0x80],
        vec![0x7F],
        vec![0x00],
        (0..=255u8).collect(),
        vec![0xFF; 100],
        vec![0x00; 100],
    ];
    for s in samples {
        for dst_len in [0usize, 1, 16, 256] {
            let mut dst = vec![0u8; dst_len];
            let _ = decode_row(&s, &mut dst);
        }
    }
}

// ---------- decode_planes ----------

#[test]
fn decodes_raw_planes() {
    let width = 4usize;
    let height = 2usize;
    let channels = 3usize;
    let row_bytes = width; // 8-bit
    let mut data = Vec::new();
    for c in 0..channels {
        for _ in 0..(row_bytes * height) {
            data.push(c as u8 + 1);
        }
    }
    let mut cur = std::io::Cursor::new(&data);
    let planes = decode_planes(&mut cur, width, height, channels, channels, 1, 0).unwrap();

    assert_eq!(planes.len(), 3);
    assert!(planes[0].iter().all(|&b| b == 1));
    assert!(planes[1].iter().all(|&b| b == 2));
    assert!(planes[2].iter().all(|&b| b == 3));
}

#[test]
fn decodes_packbits_planes() {
    let width = 8usize;
    let height = 2usize;
    let channels = 2usize;

    // 构造：每个通道每行都是 [c, c*2, ..., 递增]
    let mut rows: Vec<Vec<u8>> = Vec::new();
    for c in 0..channels {
        for y in 0..height {
            let row: Vec<u8> = (0..width).map(|x| (c * 10 + y + x) as u8).collect();
            rows.push(row);
        }
    }

    let mut data = Vec::new();
    // 行长度表
    let encoded: Vec<Vec<u8>> = rows.iter().map(|r| packbits_encode(r)).collect();
    for e in &encoded {
        data.extend_from_slice(&(e.len() as u16).to_be_bytes());
    }
    // 行数据
    for e in &encoded {
        data.extend_from_slice(e);
    }

    let mut cur = std::io::Cursor::new(&data);
    let planes = decode_planes(&mut cur, width, height, channels, channels, 1, 1).unwrap();

    assert_eq!(planes.len(), 2);
    for (c, plane) in planes.iter().enumerate() {
        for y in 0..height {
            let start = y * width;
            let expected: Vec<u8> = (0..width).map(|x| (c * 10 + y + x) as u8).collect();
            assert_eq!(
                &plane[start..start + width],
                &expected[..],
                "通道 {c} 行 {y} 解压结果不符"
            );
        }
    }
}

#[test]
fn only_decodes_needed_channels() {
    // 文件有 4 个通道，但只解前 3 个（RGB + 无 alpha）
    let width = 2usize;
    let height = 1usize;
    let total_channels = 4usize;
    let needed = 3usize;

    let mut data = Vec::new();
    for c in 0..total_channels {
        // 用 vec! 而非 [_; n]，后者的数组长度必须是编译期常量
        data.extend_from_slice(&vec![c as u8; width * height]);
    }

    let mut cur = std::io::Cursor::new(&data);
    let planes = decode_planes(&mut cur, width, height, total_channels, needed, 1, 0).unwrap();
    assert_eq!(planes.len(), 3, "只应返回需要的 3 个通道");
}

#[test]
fn raw_truncated_data_is_rejected() {
    let mut cur = std::io::Cursor::new(vec![0u8; 4]);
    let err = decode_planes(&mut cur, 10, 10, 3, 3, 1, 0).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
}

#[test]
fn unsupported_compression_is_rejected() {
    let mut cur = std::io::Cursor::new(vec![0u8; 100]);
    let err = decode_planes(&mut cur, 4, 4, 3, 3, 1, 7).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_UNSUPPORTED_FORMAT);
}

#[test]
fn abnormal_rle_row_length_is_rejected() {
    // 行长度表声称 10000 字节，远超合理范围
    let mut data = Vec::new();
    data.extend_from_slice(&10000u16.to_be_bytes());
    let mut cur = std::io::Cursor::new(&data);
    let err = decode_planes(&mut cur, 4, 1, 3, 3, 1, 1).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
}

#[test]
fn short_packbits_row_is_rejected_instead_of_zero_padded() {
    // 场景 A：行长度表 rle_len = 0（0 字节产出 < row_bytes=8）
    let mut zero_len_stream = Vec::new();
    zero_len_stream.extend_from_slice(&0u16.to_be_bytes());
    let mut cur0 = std::io::Cursor::new(&zero_len_stream);
    let err0 = decode_planes(&mut cur0, 8, 1, 1, 1, 1, 1).unwrap_err();
    assert_eq!(err0.code(), crate::error::ERR_DECODE_FAILED);
    assert!(err0.to_string().contains("字节数不足"), "unexpected err: {err0}");

    // 场景 B：行内含 0x80 空指令 + 仅 3 字节字面量（实际产出 3 < row_bytes=8）
    let partial_row = [0x80u8, 0x02, b'A', b'B', b'C'];
    let mut partial_stream = Vec::new();
    partial_stream.extend_from_slice(&(partial_row.len() as u16).to_be_bytes());
    partial_stream.extend_from_slice(&partial_row);
    let mut cur1 = std::io::Cursor::new(&partial_stream);
    let err1 = decode_planes(&mut cur1, 8, 1, 1, 1, 1, 1).unwrap_err();
    assert_eq!(err1.code(), crate::error::ERR_DECODE_FAILED);
    assert!(err1.to_string().contains("字节数不足"), "unexpected err: {err1}");
}
