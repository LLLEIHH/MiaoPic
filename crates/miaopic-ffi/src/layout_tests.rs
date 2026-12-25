use std::slice;

use crate::{
    miaopic_ffi_result_free, miaopic_layout_compute, miaopic_layout_compute_adaptive,
    miaopic_layout_compute_grid, miaopic_layout_compute_mock, miaopic_layout_destroy,
    MiaoFfiErrorCode, MiaoFfiLayoutConfig, MiaoLayoutHandle,
};

fn default_cfg() -> MiaoFfiLayoutConfig {
    MiaoFfiLayoutConfig {
        container_width: 1200.0,
        column_count: 5,
        gap: 12.0,
        footer_height: 44.0,
        sub_folders_offset_y: 0.0,
    }
}

#[test]
fn compute_layout_returns_zero_copy_20b_stride_buffer() {
    let ratios = [1.5_f64, f64::NAN, 0.5, 2.0, 1.0, 0.25];
    unsafe {
        let view = miaopic_layout_compute(default_cfg(), ratios.as_ptr(), ratios.len());
        assert_eq!(view.status.code, MiaoFfiErrorCode::Ok);
        assert!(!view.handle.is_null());
        assert!(!view.data_ptr.is_null());
        assert_eq!(view.total_count, ratios.len() as u32);
        assert_eq!(view.byte_len, ratios.len() * 20);
        assert!(view.logical_height > 0.0);

        // 校验零拷贝指针内容与 20B 契约完全一致
        let bytes = slice::from_raw_parts(view.data_ptr, view.byte_len);
        for (i, chunk) in bytes.chunks_exact(20).enumerate() {
            let idx = u32::from_le_bytes(chunk[0..4].try_into().unwrap());
            let x = f32::from_le_bytes(chunk[4..8].try_into().unwrap());
            let y = f32::from_le_bytes(chunk[8..12].try_into().unwrap());
            let w = f32::from_le_bytes(chunk[12..16].try_into().unwrap());
            let h = f32::from_le_bytes(chunk[16..20].try_into().unwrap());
            assert_eq!(idx, i as u32);
            assert!(x.is_finite() && x >= 0.0);
            assert!(y.is_finite() && y >= 0.0);
            assert!(w > 200.0);
            assert!(h > 44.0);
        }

        miaopic_ffi_result_free(view.status);
        miaopic_layout_destroy(view.handle);
    }
}

#[test]
fn compute_mock_100k_is_deterministic_and_fast() {
    unsafe {
        let v1 = miaopic_layout_compute_mock(default_cfg(), 100_000, 2026);
        let v2 = miaopic_layout_compute_mock(default_cfg(), 100_000, 2026);
        assert_eq!(v1.status.code, MiaoFfiErrorCode::Ok);
        assert_eq!(v2.status.code, MiaoFfiErrorCode::Ok);
        assert_eq!(v1.byte_len, 100_000 * 20);
        assert_eq!(v1.logical_height, v2.logical_height);

        let b1 = slice::from_raw_parts(v1.data_ptr, v1.byte_len);
        let b2 = slice::from_raw_parts(v2.data_ptr, v2.byte_len);
        assert_eq!(b1, b2, "相同 seed 的 10 万卡布局必须位级完全一致");

        miaopic_ffi_result_free(v1.status);
        miaopic_ffi_result_free(v2.status);
        miaopic_layout_destroy(v1.handle);
        miaopic_layout_destroy(v2.handle);
    }
}

#[test]
fn invalid_config_and_null_input_return_invalid_args() {
    unsafe {
        let bad_cfg = MiaoFfiLayoutConfig {
            container_width: 0.0,
            column_count: 5,
            gap: 12.0,
            footer_height: 44.0,
            sub_folders_offset_y: 0.0,
        };
        let v = miaopic_layout_compute_mock(bad_cfg, 10, 1);
        assert_eq!(v.status.code, MiaoFfiErrorCode::InvalidArgs);
        assert!(v.handle.is_null());
        miaopic_ffi_result_free(v.status);

        let v2 = miaopic_layout_compute(default_cfg(), std::ptr::null(), 5);
        assert_eq!(v2.status.code, MiaoFfiErrorCode::InvalidArgs);
        assert!(v2.handle.is_null());
        miaopic_ffi_result_free(v2.status);
    }
}

#[test]
fn compute_grid_returns_uniform_aligned_rows() {
    unsafe {
        let v = miaopic_layout_compute_grid(default_cfg(), 12);
        assert_eq!(v.status.code, MiaoFfiErrorCode::Ok);
        assert!(!v.handle.is_null());
        assert_eq!(v.total_count, 12);
        assert_eq!(v.byte_len, 12 * 20);

        let bytes = slice::from_raw_parts(v.data_ptr, v.byte_len);
        let expected_h = (v.column_width + 44.0) as f32;
        for (i, chunk) in bytes.chunks_exact(20).enumerate() {
            let idx = u32::from_le_bytes(chunk[0..4].try_into().unwrap());
            let y = f32::from_le_bytes(chunk[8..12].try_into().unwrap());
            let w = f32::from_le_bytes(chunk[12..16].try_into().unwrap());
            let h = f32::from_le_bytes(chunk[16..20].try_into().unwrap());
            assert_eq!(idx, i as u32);
            assert!((w - v.column_width as f32).abs() < 1e-2);
            assert!((h - expected_h).abs() < 1e-2);
            if i < 5 {
                assert!(y.abs() < 1e-3, "首行卡片 y 应为 0");
            }
        }

        miaopic_ffi_result_free(v.status);
        miaopic_layout_destroy(v.handle);
    }
}

#[test]
fn compute_adaptive_justifies_rows_and_preserves_aspect_ratios() {
    let ratios = [1.5_f64, 0.75, 1.3333, 1.7778, 1.0, 0.8];
    unsafe {
        let v = miaopic_layout_compute_adaptive(default_cfg(), ratios.as_ptr(), ratios.len());
        assert_eq!(v.status.code, MiaoFfiErrorCode::Ok);
        assert!(!v.handle.is_null());
        assert_eq!(v.total_count, ratios.len() as u32);
        assert_eq!(v.byte_len, ratios.len() * 20);
        assert!(v.logical_height > 44.0);

        let bytes = slice::from_raw_parts(v.data_ptr, v.byte_len);
        let mut row0_right = 0.0_f32;
        let first_y = f32::from_le_bytes(bytes[8..12].try_into().unwrap());
        for (i, chunk) in bytes.chunks_exact(20).enumerate() {
            let x = f32::from_le_bytes(chunk[4..8].try_into().unwrap());
            let y = f32::from_le_bytes(chunk[8..12].try_into().unwrap());
            let w = f32::from_le_bytes(chunk[12..16].try_into().unwrap());
            let h = f32::from_le_bytes(chunk[16..20].try_into().unwrap());
            let ratio = f64::from(w) / (f64::from(h) - 44.0);
            assert!((ratio - ratios[i]).abs() < 0.02);
            if (y - first_y).abs() < 0.5 {
                row0_right = row0_right.max(x + w);
            }
        }
        assert!((row0_right - 1200.0).abs() < 1.0);

        miaopic_ffi_result_free(v.status);
        miaopic_layout_destroy(v.handle);
    }
}

#[test]
fn layout_handle_table_handles_double_destroy_and_stale_lookup_safely() {
    let ratios = [1.0_f64, 1.5, 0.75];
    unsafe {
        let view = miaopic_layout_compute(default_cfg(), ratios.as_ptr(), ratios.len());
        assert_eq!(view.status.code, MiaoFfiErrorCode::Ok);
        assert!(!view.handle.is_null());
        assert!(MiaoLayoutHandle::lookup(view.handle).is_ok());

        // 首次销毁后，句柄必须立即从代际句柄表失效
        miaopic_layout_destroy(view.handle);
        let stale_err = MiaoLayoutHandle::lookup(view.handle)
            .err()
            .expect("已销毁句柄查询必须返回错误");
        assert_eq!(stale_err.code, MiaoFfiErrorCode::InvalidArgs);
        miaopic_ffi_result_free(stale_err);

        // 重复销毁、空指针与伪造野指针必须安全空操作（不触发 Double-Free 或崩溃）
        miaopic_layout_destroy(view.handle);
        miaopic_layout_destroy(std::ptr::null_mut());
        let forged = 0xDEAD_BEE8usize as *mut MiaoLayoutHandle;
        assert!(!MiaoLayoutHandle::destroy_raw(forged));
        miaopic_layout_destroy(forged);

        let null_err = MiaoLayoutHandle::lookup(std::ptr::null())
            .err()
            .expect("空句柄查询必须返回错误");
        assert_eq!(null_err.code, MiaoFfiErrorCode::InvalidArgs);
        miaopic_ffi_result_free(null_err);

        let forged_err = MiaoLayoutHandle::lookup(forged)
            .err()
            .expect("伪造句柄查询必须返回错误");
        assert_eq!(forged_err.code, MiaoFfiErrorCode::InvalidArgs);
        miaopic_ffi_result_free(forged_err);

        miaopic_ffi_result_free(view.status);
    }
}
