use super::*;
use crate::color_core::BUILTIN_FREE_CMYK_ICC;
use crate::media::psd::testpsd::PsdBuilder;

// ---------- 路由决策 ----------

#[test]
fn rgb8_uses_crate_fast_path() {
    let meta = PsdMeta {
        is_psb: false,
        width: 10,
        height: 10,
        channels: 3,
        depth: 8,
        mode: PsdMode::Rgb,
        has_alpha: false,
        layer_count: 0,
        has_real_merged_data: None,
        embedded_icc: None,
        embedded_exif: None,
        image_data_offset: 0,
        compression: 0,
    };
    assert!(!needs_native_path(&meta), "8-bit RGB 应走 psd crate 快路径");
}

#[test]
fn cmyk_always_uses_native_path() {
    for depth in [8u16, 16] {
        let meta = PsdMeta {
            is_psb: false,
            width: 10,
            height: 10,
            channels: 4,
            depth,
            mode: PsdMode::Cmyk,
            has_alpha: false,
            layer_count: 0,
            has_real_merged_data: None,
            embedded_icc: None,
            embedded_exif: None,
            image_data_offset: 0,
            compression: 0,
        };
        assert!(needs_native_path(&meta), "CMYK {depth}-bit 必须走原生路径");
    }
}

#[test]
fn sixteen_bit_always_uses_native_path() {
    for mode in [PsdMode::Rgb, PsdMode::Grayscale, PsdMode::Cmyk] {
        let meta = PsdMeta {
            is_psb: false,
            width: 10,
            height: 10,
            channels: mode.base_channels(),
            depth: 16,
            mode,
            has_alpha: false,
            layer_count: 0,
            has_real_merged_data: None,
            embedded_icc: None,
            embedded_exif: None,
            image_data_offset: 0,
            compression: 0,
        };
        assert!(
            needs_native_path(&meta),
            "{mode:?} 16-bit 必须走原生路径（psd crate 会 panic）"
        );
    }
}

// ---------- 端到端解码 ----------

/// 8-bit RGB 走 `psd` crate 快路径。
///
/// 注意：`psd` crate 需要结构完整的 PSD（完整 layer 段），
/// 程序化构造的最小文件无法满足。这里改为**仅验证路由决策**，
/// 真实解码由 `tests/psd_real_files.rs` 用 ImageMagick 生成的样本验证。
#[test]
fn rgb8_is_routed_to_crate() {
    let psd = PsdBuilder::rgb8(8, 4).solid(200).build();
    // 扫描应成功，并确认走快路径
    let mut cur = std::io::Cursor::new(&psd);
    let meta = header::scan(&mut cur).expect("头部扫描应成功");
    assert_eq!(meta.mode, PsdMode::Rgb);
    assert_eq!(meta.depth, 8);
    assert!(!needs_native_path(&meta), "8-bit RGB 应走 crate 快路径");
}
#[test]
fn decodes_cmyk8_via_native() {
    let psd = PsdBuilder::cmyk8(8, 4).solid(255).build();
    let out = decode(&psd).expect("CMYK8 应通过原生路径解码");
    assert_eq!((out.info.width, out.info.height), (8, 4));
    assert_eq!(out.info.color_mode, "CMYK");
    assert_eq!(out.info.bit_depth, 8);
    assert_eq!(out.image.rgba.len(), 8 * 4 * 4);
    // PSD 中全 255 表示 0% 油墨 = 白（反相后仍为白）
    assert!(
        out.image.rgba[0] > 240,
        "PSD CMYK 全 255 应为白色，实际 R={}",
        out.image.rgba[0]
    );
}

/// **核心验收**：16-bit PSD 走原生路径，而不是让 psd crate panic。
#[test]
fn decodes_rgb16_via_native_without_panic() {
    let psd = PsdBuilder::rgb8(8, 4).depth(16).solid(0xFFFF).build();
    let out = decode(&psd).expect("16-bit RGB 应通过原生路径解码（绝不能让 psd crate panic）");
    assert_eq!(out.info.bit_depth, 16);
    assert_eq!(out.image.rgba.len(), 8 * 4 * 4);
    // 0xFFFF 应接近纯白
    assert!(out.image.rgba[0] > 240, "0xFFFF 应接近纯白");
}

#[test]
fn gray8_is_routed_to_crate() {
    let psd = PsdBuilder::gray8(4, 4).solid(128).build();
    let mut cur = std::io::Cursor::new(&psd);
    let meta = header::scan(&mut cur).expect("头部扫描应成功");
    assert_eq!(meta.mode, PsdMode::Grayscale);
    assert!(!needs_native_path(&meta));
}
/// PackBits 解压正确性由 `rle::tests` 覆盖；
/// 这里验证 PSD 扫描能识别压缩方式。
#[test]
fn packbits_compression_is_detected() {
    let psd = PsdBuilder::rgb8(16, 8).solid(180).compression(1).build();
    let mut cur = std::io::Cursor::new(&psd);
    let meta = header::scan(&mut cur).expect("头部扫描应成功");
    assert_eq!(meta.compression, 1, "应识别为 PackBits");
}
#[test]
fn embedded_icc_is_used_when_present() {
    let psd = PsdBuilder::cmyk8(4, 4)
        .solid(0)
        .with_icc(BUILTIN_FREE_CMYK_ICC.to_vec())
        .build();
    let out = decode(&psd).expect("带内嵌 ICC 的 CMYK 应解码成功");
    assert!(out.info.used_embedded_icc, "应记录使用了内嵌 ICC");
}

#[test]
fn default_icc_used_when_not_embedded() {
    let psd = PsdBuilder::cmyk8(4, 4).solid(255).build();
    let out = decode(&psd).expect("无内嵌 ICC 时应使用内置默认");
    assert!(!out.info.used_embedded_icc);
}

// ---------- 安全与边界 ----------

#[test]
fn empty_input_is_rejected() {
    let err = decode(&[]).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_DECODE_FAILED);
}

#[test]
fn psb_native_decode_succeeds_and_unknown_version_is_rejected() {
    let psb = PsdBuilder::rgb8(4, 4).psb(true).solid(180).build();
    let out = decode(&psb).expect("PSB v2 应由原生通道解码成功");
    assert_eq!((out.image.width, out.image.height), (4, 4));
    assert_eq!(out.image.rgba[0], 180);

    let mut bad = PsdBuilder::rgb8(4, 4).build();
    bad[4..6].copy_from_slice(&3u16.to_be_bytes());
    let err = decode(&bad).unwrap_err();
    assert_eq!(err.code(), crate::error::ERR_UNSUPPORTED_FORMAT);
}

#[test]
fn cmyk_16bit_works() {
    let psd = PsdBuilder::cmyk8(4, 4).depth(16).solid(0xFFFF).build();
    let out = decode(&psd).expect("16-bit CMYK 应解码成功");
    assert_eq!(out.info.bit_depth, 16);
    assert_eq!(out.info.color_mode, "CMYK");
}

#[test]
fn truncated_file_returns_error_not_panic() {
    let full = PsdBuilder::cmyk8(16, 16).build();
    for cut in [30, 50, 80, full.len() - 10] {
        if cut < full.len() {
            let r = decode(&full[..cut]);
            if let Err(e) = r {
                assert!(
                    matches!(
                        e.code(),
                        crate::error::ERR_DECODE_FAILED | crate::error::ERR_UNSUPPORTED_FORMAT
                    ),
                    "非预期错误码: {}",
                    e.code()
                );
            }
        }
    }
}

#[test]
fn arbitrary_bytes_never_panic() {
    let samples: Vec<Vec<u8>> = vec![
        vec![],
        vec![0u8; 26],
        vec![0xFFu8; 100],
        b"8BPS".to_vec(),
        (0..200u8).collect(),
    ];
    for s in samples {
        let _ = decode(&s);
    }
}

#[test]
fn alpha_detection_works_for_rgb() {
    let psd = PsdBuilder::rgb8(4, 2)
        .solid(200)
        .with_alpha(true)
        .negative_layer_count(true)
        .build();
    let mut cur = std::io::Cursor::new(&psd);
    let meta = header::scan(&mut cur).expect("头部扫描应成功");
    assert!(meta.has_alpha, "layer_count < 0 应判为有 alpha");
    assert_eq!(meta.needed_channels(), 4);
}

// ---------- 真流式 seek 验证 ----------

struct CountingReader<R> {
    inner: R,
    bytes_read: usize,
    seek_calls: usize,
}

impl<R> CountingReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            bytes_read: 0,
            seek_calls: 0,
        }
    }
}

impl<R: std::io::Read> std::io::Read for CountingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.bytes_read += n;
        Ok(n)
    }
}

impl<R: std::io::Seek> std::io::Seek for CountingReader<R> {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        self.seek_calls += 1;
        self.inner.seek(pos)
    }
}

#[test]
fn decode_reader_skips_multi_megabyte_layer_section_via_seek() {
    let dummy_layer_bytes = 4 * 1024 * 1024; // 4 MB 模拟多图层数据
    let psd_bytes = PsdBuilder::cmyk8(16, 8)
        .solid(255)
        .with_extra_layer_padding(dummy_layer_bytes)
        .build();
    assert!(psd_bytes.len() > dummy_layer_bytes);

    let mut reader = CountingReader::new(std::io::Cursor::new(&psd_bytes));
    let out = decode_reader(&mut reader).expect("真流式 decode_reader 应解码成功");
    assert_eq!((out.info.width, out.info.height), (16, 8));
    assert_eq!(out.info.color_mode, "CMYK");
    assert!(out.image.rgba[0] > 240);
    assert!(reader.seek_calls >= 1, "必须使用 seek 跳过图层区");
    assert!(
        reader.bytes_read < 8 * 1024,
        "decode_reader 应通过 seek 跳过 4 MB 图层区，实际读取了 {} 字节",
        reader.bytes_read
    );
}

#[test]
fn decode_file_streams_rgb8_and_cmyk16_from_disk() {
    let dir = tempfile::tempdir().expect("创建临时目录失败");

    let rgb_path = dir.path().join("stream_rgb8.psd");
    let rgb_bytes = PsdBuilder::rgb8(12, 6)
        .solid(180)
        .with_extra_layer_padding(256 * 1024)
        .build();
    std::fs::write(&rgb_path, &rgb_bytes).expect("写入 RGB8 PSD 失败");
    let out_rgb = decode_file(&rgb_path).expect("decode_file 应流式解码 RGB8 PSD");
    assert_eq!((out_rgb.info.width, out_rgb.info.height), (12, 6));
    assert_eq!(&out_rgb.image.rgba[0..4], &[180, 180, 180, 255]);

    let cmyk_path = dir.path().join("stream_cmyk16.psd");
    let cmyk_bytes = PsdBuilder::cmyk8(8, 4)
        .depth(16)
        .solid(0xFFFF)
        .with_extra_layer_padding(256 * 1024)
        .build();
    std::fs::write(&cmyk_path, &cmyk_bytes).expect("写入 CMYK16 PSD 失败");
    let out_cmyk = decode_file(&cmyk_path).expect("decode_file 应流式解码 CMYK16 PSD");
    assert_eq!((out_cmyk.info.width, out_cmyk.info.height), (8, 4));
    assert_eq!(out_cmyk.info.bit_depth, 16);
    assert!(out_cmyk.image.rgba[0] > 240);
}