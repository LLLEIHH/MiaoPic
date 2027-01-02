use std::ffi::CString;
use std::path::{Path, PathBuf};

use crate::{
    miaopic_ffi_hdr_image_result_free, miaopic_ffi_image_result_free, miaopic_ffi_rgba16f_vec_free,
    miaopic_ffi_rgba_arc_free, miaopic_ffi_rgba_vec_free, miaopic_media_resolve_hdr_preview,
    miaopic_media_resolve_preview_fast, MiaoFfiErrorCode,
};

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("test-fixtures")
}

fn cstr(p: &Path) -> CString {
    CString::new(p.to_string_lossy().as_ref()).unwrap()
}

fn mean_rgb_diff(a: &[u8], b: &[u8]) -> f64 {
    let mut sum: u64 = 0;
    let mut count: u64 = 0;
    for (pa, pb) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
        // 忽略全透明像素（WebP 有损编码会清零 alpha=0 处的隐藏 RGB）
        if pa[3] == 0 && pb[3] == 0 {
            continue;
        }
        for ch in 0..3 {
            sum += u64::from(pa[ch].abs_diff(pb[ch]));
            count += 1;
        }
    }
    sum as f64 / count.max(1) as f64
}

#[test]
fn resolve_thumb_and_preview_all_fixtures_and_cache_hit() {
    let dir = fixtures_dir();
    let tmp = tempfile::tempdir().expect("创建临时缓存目录失败");
    let cache_c = cstr(tmp.path());

    let samples = [
        "test.png",
        "test.jpg",
        "test.svg",
        "s1_rgb8.psd",
        "s2_cmyk8.psd",
        "s4_rgb16.psd",
        "s5_cmyk16.psd",
    ];

    for name in samples {
        let path = dir.join(name);
        assert!(path.exists(), "测试样本缺失: {}", path.display());
        let src_c = cstr(&path);

        unsafe {
            // 1) 首次高清预览：验证正常解码与像素长度
            let r1 = miaopic_media_resolve_preview_fast(0, src_c.as_ptr(), cache_c.as_ptr(), std::ptr::null(), 0);
            assert_eq!(r1.status.code, MiaoFfiErrorCode::Ok, "预览解码失败: {name}");
            assert!(r1.width > 0 && r1.height > 0);
            assert_eq!(r1.rgba_len, (r1.width * r1.height * 4) as usize);
            assert!(!r1.rgba_ptr.is_null());
            miaopic_ffi_image_result_free(r1);

            // 2) 二次高清预览：模拟 C++ 零拷贝接管像素缓冲（支持 Owned Vec 与 Shared Arc 两种所有权）后独立释放
            let mut r2 = miaopic_media_resolve_preview_fast(0, src_c.as_ptr(), cache_c.as_ptr(), std::ptr::null(), 0);
            assert_eq!(r2.status.code, MiaoFfiErrorCode::Ok);
            let detached_ptr = r2.rgba_ptr;
            let detached_len = r2.rgba_len;
            let detached_cap = r2.rgba_cap;
            let detached_arc = r2.rgba_arc_ctx;
            r2.rgba_ptr = std::ptr::null_mut();
            r2.rgba_len = 0;
            r2.rgba_cap = 0;
            r2.rgba_arc_ctx = std::ptr::null_mut();
            miaopic_ffi_image_result_free(r2);
            if !detached_arc.is_null() {
                miaopic_ffi_rgba_arc_free(detached_arc);
            } else {
                miaopic_ffi_rgba_vec_free(detached_ptr, detached_len, detached_cap);
            }
        }
    }
}

#[test]
fn preview_cmyk_and_16bit_psd_color_matches_v1_baseline() {
    let dir = fixtures_dir();
    let tmp = tempfile::tempdir().expect("创建临时缓存目录失败");
    let cache_c = cstr(tmp.path());

    // 1) 全部 4 类 PSD（8/16-bit × RGB/CMYK）通过 FFI 输出的像素必须与 v1 miaopic_core::media::psd 基准一致
    let psd_cases = [
        ("s1_rgb8.psd", Some("s1_rgb8.ref.png"), false),
        ("s2_cmyk8.psd", None, true),
        ("s4_rgb16.psd", Some("s4_rgb16.ref.png"), false),
        ("s5_cmyk16.psd", None, true),
    ];

    for (psd_name, rgb_ref, is_cmyk) in psd_cases {
        let psd_path = dir.join(psd_name);
        let psd_bytes = std::fs::read(&psd_path).unwrap();
        let v1_baseline = miaopic_core::media::psd::decode(&psd_bytes)
            .expect("v1 PSD 基准解码不应失败")
            .image;

        let src_c = cstr(&psd_path);
        unsafe {
            let res = miaopic_media_resolve_preview_fast(0, src_c.as_ptr(), cache_c.as_ptr(), std::ptr::null(), 0);
            assert_eq!(res.status.code, MiaoFfiErrorCode::Ok, "预览解码失败: {psd_name}");
            assert_eq!(res.width, v1_baseline.width);
            assert_eq!(res.height, v1_baseline.height);

            let actual = std::slice::from_raw_parts(res.rgba_ptr, res.rgba_len);
            // 与 v1 原生解码逐像素对比（仅允许 WebP q=82 轻微压缩误差）
            let diff_vs_v1 = mean_rgb_diff(actual, &v1_baseline.rgba);
            assert!(
                diff_vs_v1 <= 4.0,
                "{psd_name} 与 v1 基准偏差过大: mean={diff_vs_v1:.2}"
            );

            // RGB PSD 额外与 ImageMagick sRGB 参考图逐像素比对
            if let Some(ref_name) = rgb_ref {
                let ref_path = dir.join(ref_name);
                let ref_bytes = std::fs::read(&ref_path).unwrap();
                let (_, ref_img) =
                    miaopic_core::Router::decode_bytes(&ref_path, &ref_bytes).unwrap();
                let diff_vs_ref = mean_rgb_diff(actual, &ref_img.rgba);
                assert!(
                    diff_vs_ref <= 6.0,
                    "{psd_name} 与参考图 {ref_name} 偏差过大: mean={diff_vs_ref:.2}"
                );
            }

            // CMYK PSD 额外验证印刷色域物理合理性（排除未做 ICC 色彩管理的朴素反相荧光偏色）
            if is_cmyk {
                let mut extreme_count = 0usize;
                let mut sampled = 0usize;
                for gy in 0..5u32 {
                    for gx in 0..5u32 {
                        let x = (res.width * gx / 4).min(res.width - 1);
                        let y = (res.height * gy / 4).min(res.height - 1);
                        let off = ((y * res.width + x) * 4) as usize;
                        let rgb = [actual[off], actual[off + 1], actual[off + 2]];
                        sampled += 1;
                        if rgb.iter().filter(|&&v| !(5..=250).contains(&v)).count() >= 2 {
                            extreme_count += 1;
                        }
                    }
                }
                assert!(
                    (extreme_count as f64 / sampled as f64) <= 0.5,
                    "{psd_name} 疑似未走 ICC 色彩管理：{extreme_count}/{sampled} 采样点落入极值"
                );
            }

            miaopic_ffi_image_result_free(res);
        }
    }
}

#[test]
fn corrupt_and_missing_files_return_stable_error_codes() {
    let tmp = tempfile::tempdir().unwrap();
    let cache_c = cstr(tmp.path());

    // 1) 损坏文件
    let bad_file = tmp.path().join("broken.png");
    std::fs::write(&bad_file, b"\x89PNG\r\n\x1a\nCORRUPTED_BYTES").unwrap();
    let bad_c = cstr(&bad_file);

    unsafe {
        let r = miaopic_media_resolve_preview_fast(0, bad_c.as_ptr(), cache_c.as_ptr(), std::ptr::null(), 0);
        assert_eq!(r.status.code, MiaoFfiErrorCode::DecodeFailed);
        assert!(r.rgba_ptr.is_null());
        miaopic_ffi_image_result_free(r);

        // 2) 不存在的文件（存在的卷）
        let missing = tmp.path().join("not_exists.png");
        let missing_c = cstr(&missing);
        let r2 = miaopic_media_resolve_preview_fast(0, missing_c.as_ptr(), cache_c.as_ptr(), std::ptr::null(), 0);
        assert_eq!(r2.status.code, MiaoFfiErrorCode::AssetNotFound);
        miaopic_ffi_image_result_free(r2);
    }
}

fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) & 1) as u32;
    let exp = ((bits >> 10) & 0x1F) as i32;
    let frac = (bits & 0x3FF) as u32;
    let val = if exp == 0 {
        (frac as f32) * 2.0_f32.powi(-24)
    } else if exp == 31 {
        if frac == 0 { f32::INFINITY } else { f32::NAN }
    } else {
        (1.0 + (frac as f32) / 1024.0) * 2.0_f32.powi(exp - 15)
    };
    if sign != 0 { -val } else { val }
}

/// 构造最小合法 Radiance HDR (RGBE) 文件（无 RLE 压缩，16x12，像素约为 (4.0, 1.0, 0.25)）。
fn build_minimal_rgbe(w: u32, h: u32) -> Vec<u8> {
    // RGBE 编码：(4.0, 1.0, 0.25) -> max=4.0 = 0.5 * 2^3 -> e = 3 + 128 = 131
    // R = 4.0 / 2^(3-8) = 4.0 * 32 = 128, G = 1.0 * 32 = 32, B = 0.25 * 32 = 8
    let mut out = format!("#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y {h} +X {w}\n").into_bytes();
    for _ in 0..(w * h) {
        out.extend_from_slice(&[128u8, 32u8, 8u8, 131u8]);
    }
    out
}

#[test]
fn resolve_hdr_preview_returns_linear_rgba16f_with_extended_highlights() {
    let tmp = tempfile::tempdir().unwrap();

    // 构造真实 Radiance HDR 文件，包含 >1.0 线性高亮像素 (R≈4.0, G≈1.0, B≈0.25)
    let hdr_path = tmp.path().join("sun_hdr.hdr");
    std::fs::write(&hdr_path, build_minimal_rgbe(16, 12)).unwrap();
    let src_c = cstr(&hdr_path);

    unsafe {
        let mut res = miaopic_media_resolve_hdr_preview(src_c.as_ptr(), 2048, false);
        assert_eq!(res.status.code, MiaoFfiErrorCode::Ok);
        assert_eq!(res.width, 16);
        assert_eq!(res.height, 12);
        assert_eq!(res.rgba16f_len, 16 * 12 * 4);
        assert!(!res.rgba16f_ptr.is_null());
        assert!(res.is_hdr);
        assert!(res.max_nits > 400.0, "应保留高亮峰值亮度: {}", res.max_nits);

        let hdr_kind = std::ffi::CStr::from_ptr(res.hdr_kind).to_str().unwrap();
        assert_eq!(hdr_kind, "scene_linear");

        // 模拟 C++ 零拷贝接管 RGBA16F 缓冲区后独立释放
        let slice = std::slice::from_raw_parts(res.rgba16f_ptr, res.rgba16f_len);
        let r0 = f16_bits_to_f32(slice[0]);
        let g0 = f16_bits_to_f32(slice[1]);
        let a0 = f16_bits_to_f32(slice[3]);
        assert!(r0 > 3.5 && r0 < 4.5, "R 通道线性值异常: {r0}");
        assert!(g0 > 0.8 && g0 < 1.2, "G 通道线性值异常: {g0}");
        assert!((a0 - 1.0).abs() < 0.01);

        let ptr = res.rgba16f_ptr;
        let len = res.rgba16f_len;
        let cap = res.rgba16f_cap;
        res.rgba16f_ptr = std::ptr::null_mut();
        res.rgba16f_len = 0;
        res.rgba16f_cap = 0;
        miaopic_ffi_hdr_image_result_free(res);
        miaopic_ffi_rgba16f_vec_free(ptr, len, cap);
    }

    // 若外部提供了真实 HDR 样本目录，端到端验证缩略图 + RGBA16F 预览
    if let Ok(dir_str) = std::env::var("MIAOPIC_HDR_E2E_DIR") {
        let e2e_dir = PathBuf::from(dir_str);
        let cache_c = cstr(tmp.path());
        for entry in std::fs::read_dir(&e2e_dir).unwrap().flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            let p_c = cstr(&p);
            unsafe {
                let thumb = miaopic_media_resolve_preview_fast(0, p_c.as_ptr(), cache_c.as_ptr(), std::ptr::null(), 0);
                assert_eq!(
                    thumb.status.code,
                    MiaoFfiErrorCode::Ok,
                    "真实样本缩略图失败: {name}"
                );
                assert!(thumb.width > 0 && thumb.height > 0, "{name} 缩略图尺寸异常");
                miaopic_ffi_image_result_free(thumb);

                let hdr = miaopic_media_resolve_hdr_preview(p_c.as_ptr(), 2048, false);
                assert_eq!(
                    hdr.status.code,
                    MiaoFfiErrorCode::Ok,
                    "真实样本 HDR RGBA16F 解码失败: {name}"
                );
                assert!(hdr.width > 0 && hdr.height > 0 && !hdr.rgba16f_ptr.is_null());
                let kind = if hdr.hdr_kind.is_null() {
                    "none"
                } else {
                    std::ffi::CStr::from_ptr(hdr.hdr_kind).to_str().unwrap_or("none")
                };
                eprintln!(
                    "[HDR-E2E] {name}: {}x{}, bitDepth={}, isHdr={}, kind={kind}, maxNits={:.1}",
                    hdr.width, hdr.height, hdr.bit_depth, hdr.is_hdr, hdr.max_nits
                );
                miaopic_ffi_hdr_image_result_free(hdr);
            }
        }
    }
}

#[test]
fn thumb_engine_ffi_async_zero_copy_premultiplied_and_mem_hit() {
    use std::ffi::c_void;
    use std::sync::mpsc;
    use std::time::Duration;

    use crate::{
        miaopic_ffi_result_free, miaopic_ffi_rgba_arc_free, miaopic_thumb_clear_all,
        miaopic_thumb_configure, miaopic_thumb_stats, miaopic_thumb_submit_async,
        miaopic_thumb_try_mem_hit, MiaoFfiImageResult, MiaoFfiThumbRequest,
    };

    struct SendImageResult(MiaoFfiImageResult);
    // SAFETY: 测试内单次回调发送 FFI 结果回主测试线程立即消费
    unsafe impl Send for SendImageResult {}
    struct BoxedTx(mpsc::Sender<SendImageResult>);

    extern "C" fn on_thumb(_task_id: u64, res: MiaoFfiImageResult, ud: *mut c_void) {
        let boxed = unsafe { Box::from_raw(ud.cast::<BoxedTx>()) };
        let _ = boxed.0.send(SendImageResult(res));
    }

    let tmp = tempfile::tempdir().unwrap();
    let cache_c = cstr(tmp.path());
    let src_path = fixtures_dir().join("s1_rgb8.psd");
    let src_c = cstr(&src_path);
    let aid_c = CString::new("fixture/s1_rgb8.psd").unwrap();

    unsafe {
        let cfg_res = miaopic_thumb_configure(cache_c.as_ptr(), 1, 2, 768, 4096, std::ptr::null());
        assert_eq!(cfg_res.code, MiaoFfiErrorCode::Ok);
        miaopic_ffi_result_free(cfg_res);

        let req = MiaoFfiThumbRequest {
            asset_id: aid_c.as_ptr(),
            source_path: src_c.as_ptr(),
            cache_root: cache_c.as_ptr(),
            known_file_hash: std::ptr::null(),
            bucket: 512,
            tier: 1,
            display_tier: 2,
            priority: 0,
            lod_max_edge: 0,
            requested_edge: 0,
            cache_only: false,
        };

        // 1) 首次内存探测未命中
        let miss = miaopic_thumb_try_mem_hit(req);
        assert_eq!(miss.status.code, MiaoFfiErrorCode::Ok);
        assert!(miss.rgba_ptr.is_null());
        miaopic_ffi_image_result_free(miss);

        // 2) 异步 LIFO 提交并接收零拷贝预乘结果
        let (tx, rx) = mpsc::channel();
        let ud = Box::into_raw(Box::new(BoxedTx(tx))).cast::<c_void>();
        let req2 = MiaoFfiThumbRequest {
            asset_id: aid_c.as_ptr(),
            source_path: src_c.as_ptr(),
            cache_root: cache_c.as_ptr(),
            known_file_hash: std::ptr::null(),
            bucket: 512,
            tier: 1,
            display_tier: 2,
            priority: 0,
            lod_max_edge: 0,
            requested_edge: 0,
            cache_only: false,
        };
        let tid = miaopic_thumb_submit_async(req2, Some(on_thumb), ud);
        assert!(tid > 0);

        let mut got = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("应收到异步缩略图回调")
            .0;
        assert_eq!(got.status.code, MiaoFfiErrorCode::Ok);
        assert!(got.premultiplied);
        assert!(!got.rgba_ptr.is_null());
        assert!(!got.rgba_arc_ctx.is_null());
        let arc_ctx = got.rgba_arc_ctx;
        got.rgba_ptr = std::ptr::null_mut();
        got.rgba_len = 0;
        got.rgba_arc_ctx = std::ptr::null_mut();
        miaopic_ffi_image_result_free(got);
        miaopic_ffi_rgba_arc_free(arc_ctx);

        // 3) 二次同步探测应 0ms 命中内存 LRU
        let req3 = MiaoFfiThumbRequest {
            asset_id: aid_c.as_ptr(),
            source_path: src_c.as_ptr(),
            cache_root: cache_c.as_ptr(),
            known_file_hash: std::ptr::null(),
            bucket: 512,
            tier: 1,
            display_tier: 2,
            priority: 0,
            lod_max_edge: 0,
            requested_edge: 0,
            cache_only: false,
        };
        let hit = miaopic_thumb_try_mem_hit(req3);
        assert_eq!(hit.status.code, MiaoFfiErrorCode::Ok);
        assert!(hit.from_cache);
        assert!(hit.premultiplied);
        assert!(!hit.rgba_ptr.is_null());
        miaopic_ffi_image_result_free(hit);

        // 4) 统计 & 清理
        let st = miaopic_thumb_stats(cache_c.as_ptr());
        assert_eq!(st.code, MiaoFfiErrorCode::Ok);
        miaopic_ffi_result_free(st);

        let clr = miaopic_thumb_clear_all(cache_c.as_ptr());
        assert_eq!(clr.code, MiaoFfiErrorCode::Ok);
        miaopic_ffi_result_free(clr);
    }
}

#[test]
fn thumb_try_mem_hit_does_not_initialize_engine() {
    use crate::{miaopic_thumb_try_mem_hit, MiaoFfiThumbRequest};

    let tmp = tempfile::tempdir().unwrap();
    let cache_c = cstr(tmp.path());
    let src_path = fixtures_dir().join("s1_rgb8.psd");
    let src_c = cstr(&src_path);
    let aid_c = CString::new("fixture/uninit_probe").unwrap();

    unsafe {
        let req = MiaoFfiThumbRequest {
            asset_id: aid_c.as_ptr(),
            source_path: src_c.as_ptr(),
            cache_root: cache_c.as_ptr(),
            known_file_hash: std::ptr::null(),
            bucket: 512,
            tier: 1,
            display_tier: 2,
            priority: 0,
            lod_max_edge: 0,
            requested_edge: 0,
            cache_only: false,
        };
        let miss = miaopic_thumb_try_mem_hit(req);
        assert_eq!(miss.status.code, MiaoFfiErrorCode::Ok);
        assert!(miss.rgba_ptr.is_null());
        miaopic_ffi_image_result_free(miss);
    }

    assert!(
        !tmp.path().join("thumb_cache.db").exists(),
        "未初始化引擎时 try_mem_hit 严禁在 GUI 线程创建 thumb_cache.db 或启动线程池"
    );
}

#[test]
fn thumb_stats_is_read_only_and_does_not_initialize_engine() {
    use crate::{miaopic_ffi_result_free, miaopic_thumb_stats};

    let tmp = tempfile::tempdir().unwrap();
    let cache_c = cstr(tmp.path());

    let payload = unsafe {
        let st = miaopic_thumb_stats(cache_c.as_ptr());
        assert_eq!(st.code, MiaoFfiErrorCode::Ok);
        assert!(!st.payload_json.is_null());
        let json_str = std::ffi::CStr::from_ptr(st.payload_json)
            .to_str()
            .unwrap()
            .to_string();
        miaopic_ffi_result_free(st);
        json_str
    };

    let v: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(v["fileCount"], 0);
    assert_eq!(v["totalBytes"], 0);
    assert_eq!(v["workerCount"], 0);
    assert_eq!(v["pregenActive"], false);
    assert!(
        !tmp.path().join("thumb_cache.db").exists(),
        "miaopic_thumb_stats 必须保持严格只读，未初始化引擎时不得懒创建 thumb_cache.db 或线程池"
    );
}

fn f32_to_f16_bits(v: f32) -> u16 {
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32 - 127 + 15;
    let mant = (bits >> 13) & 0x3FF;
    if exp <= 0 {
        sign
    } else if exp >= 31 {
        sign | 0x7C00
    } else {
        sign | ((exp as u16) << 10) | (mant as u16)
    }
}

#[test]
fn encode_hdr_frame_ffi_supports_ultrahdr_exr_png_and_rejects_invalid_inputs() {
    use crate::{miaopic_ffi_bytes_result_free, miaopic_media_encode_hdr_frame};

    let (w, h) = (32u32, 24u32);
    let mid = f32_to_f16_bits(0.5);
    let peak = f32_to_f16_bits(4.0);
    let one = f32_to_f16_bits(1.0);
    let mut rgba16f = Vec::with_capacity((w * h * 4) as usize);
    for _y in 0..h {
        for x in 0..w {
            let v = if x < w / 2 { mid } else { peak };
            rgba16f.extend_from_slice(&[v, v, v, one]);
        }
    }

    unsafe {
        // 1) UltraHDR JPEG
        let fmt_uhdr = CString::new("ultrahdr").unwrap();
        let r_uhdr = miaopic_media_encode_hdr_frame(
            rgba16f.as_ptr(),
            rgba16f.len(),
            w,
            h,
            1000.0,
            fmt_uhdr.as_ptr(),
            95,
            0.0,
            0,
        );
        assert_eq!(r_uhdr.status.code, MiaoFfiErrorCode::Ok);
        assert!(!r_uhdr.data_ptr.is_null() && r_uhdr.data_len > 0);
        let uhdr_slice = std::slice::from_raw_parts(r_uhdr.data_ptr, r_uhdr.data_len);
        assert!(uhdr_slice.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert!(miaopic_core::media::hdr::ultrahdr::probe_ultrahdr(uhdr_slice).is_some());
        miaopic_ffi_bytes_result_free(r_uhdr);

        // 2) OpenEXR
        let fmt_exr = CString::new("exr").unwrap();
        let r_exr = miaopic_media_encode_hdr_frame(
            rgba16f.as_ptr(),
            rgba16f.len(),
            w,
            h,
            1000.0,
            fmt_exr.as_ptr(),
            95,
            0.0,
            0,
        );
        assert_eq!(r_exr.status.code, MiaoFfiErrorCode::Ok);
        assert!(!r_exr.data_ptr.is_null() && r_exr.data_len > 0);
        let exr_slice = std::slice::from_raw_parts(r_exr.data_ptr, r_exr.data_len);
        assert!(exr_slice.starts_with(&[0x76, 0x2F, 0x31, 0x01]));
        assert!(miaopic_core::media::hdr::exr::probe_exr_metadata(exr_slice).is_some());
        miaopic_ffi_bytes_result_free(r_exr);

        // 3) SDR PNG
        let fmt_png = CString::new("png").unwrap();
        let r_png = miaopic_media_encode_hdr_frame(
            rgba16f.as_ptr(),
            rgba16f.len(),
            w,
            h,
            1000.0,
            fmt_png.as_ptr(),
            95,
            0.0,
            1,
        );
        assert_eq!(r_png.status.code, MiaoFfiErrorCode::Ok);
        assert!(!r_png.data_ptr.is_null() && r_png.data_len > 0);
        let png_slice = std::slice::from_raw_parts(r_png.data_ptr, r_png.data_len);
        assert!(png_slice.starts_with(b"\x89PNG\r\n\x1a\n"));
        miaopic_ffi_bytes_result_free(r_png);

        // 4) 错误处理：空指针 / 零尺寸 / 缓冲过短
        let r_null = miaopic_media_encode_hdr_frame(
            std::ptr::null(),
            rgba16f.len(),
            w,
            h,
            1000.0,
            fmt_uhdr.as_ptr(),
            95,
            0.0,
            0,
        );
        assert_eq!(r_null.status.code, MiaoFfiErrorCode::InvalidArgs);
        assert!(r_null.data_ptr.is_null());
        miaopic_ffi_bytes_result_free(r_null);

        let r_zero = miaopic_media_encode_hdr_frame(
            rgba16f.as_ptr(),
            rgba16f.len(),
            0,
            h,
            1000.0,
            fmt_uhdr.as_ptr(),
            95,
            0.0,
            0,
        );
        assert_eq!(r_zero.status.code, MiaoFfiErrorCode::InvalidArgs);
        assert!(r_zero.data_ptr.is_null());
        miaopic_ffi_bytes_result_free(r_zero);

        let r_short = miaopic_media_encode_hdr_frame(
            rgba16f.as_ptr(),
            16,
            w,
            h,
            1000.0,
            fmt_uhdr.as_ptr(),
            95,
            0.0,
            0,
        );
        assert_eq!(r_short.status.code, MiaoFfiErrorCode::InvalidArgs);
        assert!(r_short.data_ptr.is_null());
        miaopic_ffi_bytes_result_free(r_short);
    }
}

#[test]
fn video_frame_import_ffi_preserves_ultrahdr_gainmap_and_lineage() {
    use crate::clipboard_import::import_video_frame_bytes_sync;
    use crate::{miaopic_ffi_bytes_result_free, miaopic_ffi_result_free, miaopic_media_encode_hdr_frame};

    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("lib.db");
    let mut db = miaopic_core::db::Db::open(&db_path, miaopic_core::db::OpenMode::ReadWrite).unwrap();
    miaopic_core::db::migrate::migrate(db.conn_mut()).unwrap();
    let root = miaopic_core::db::roots::create(
        db.conn(),
        miaopic_core::db::roots::NewLibraryRoot {
            name: "视频测试库",
            root_path: &tmp.path().to_string_lossy().replace('\\', "/"),
            volume_id: None,
            mode: miaopic_core::db::roots::RootMode::Managed,
        },
    )
    .unwrap();
    db.conn()
        .execute(
            "INSERT INTO assets (id, root_id, rel_path, file_name, ext, file_size, file_hash,
                                 natural_width, natural_height, aspect_ratio, color_mode, bit_depth,
                                 hdr_type, media_kind, duration_ms, rating, note, source_url,
                                 is_offline, is_trashed, mtime_ms, imported_at, updated_at, hlc_ts)
             VALUES ('src_hdr_vid', ?1, 'videos/hdr.mp4', 'hdr.mp4', 'mp4', 8192, 'hdrvidhash',
                     3840, 2160, 1.777, 'HDR', 10, 'pq', 'video', 6000, 0, '', '', 0, 0, 1, 1, 1, '')",
            [&root.id],
        )
        .unwrap();
    drop(db);

    let (w, h) = (32u32, 24u32);
    let mid = f32_to_f16_bits(0.5);
    let peak = f32_to_f16_bits(4.0);
    let one = f32_to_f16_bits(1.0);
    let mut rgba16f = Vec::with_capacity((w * h * 4) as usize);
    for _y in 0..h {
        for x in 0..w {
            let v = if x < w / 2 { mid } else { peak };
            rgba16f.extend_from_slice(&[v, v, v, one]);
        }
    }

    let uhdr_bytes = unsafe {
        let fmt = CString::new("ultrahdr").unwrap();
        let enc = miaopic_media_encode_hdr_frame(
            rgba16f.as_ptr(),
            rgba16f.len(),
            w,
            h,
            1000.0,
            fmt.as_ptr(),
            95,
            0.0,
            0,
        );
        assert_eq!(enc.status.code, MiaoFfiErrorCode::Ok);
        let bytes = std::slice::from_raw_parts(enc.data_ptr, enc.data_len).to_vec();
        miaopic_ffi_bytes_result_free(enc);
        bytes
    };

    let res = import_video_frame_bytes_sync(
        &db_path,
        &uhdr_bytes,
        Some("hdr_frame_001.jpg".into()),
        None,
        Some("src_hdr_vid".into()),
        2500,
        75,
    );
    assert_eq!(res.code, MiaoFfiErrorCode::Ok);
    let payload: serde_json::Value = unsafe {
        let s = std::ffi::CStr::from_ptr(res.payload_json).to_str().unwrap().to_string();
        miaopic_ffi_result_free(res);
        serde_json::from_str(&s).unwrap()
    };
    let child_id = payload["assetId"].as_str().unwrap().to_string();

    let ro = miaopic_core::db::Db::open(&db_path, miaopic_core::db::OpenMode::ReadOnly).unwrap();
    let detail = miaopic_core::db::asset_detail::asset_detail(ro.conn(), &child_id)
        .unwrap()
        .unwrap();
    assert_eq!(detail.ext, "jpg");
    assert_eq!(detail.hdr_type, "gain_map");
    assert!(detail.is_hdr);
    assert_eq!(detail.bit_depth, 10);

    let parents = miaopic_core::db::lineage::list_parents(ro.conn(), &child_id).unwrap();
    assert_eq!(parents.len(), 1);
    assert_eq!(parents[0].parent_asset_id, "src_hdr_vid");
    assert_eq!(parents[0].relation_type, "video_frame");
}
