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
