use std::ffi::{c_void, CStr, CString};
use std::ptr;

use crate::text::{MiaoFfiAtlasDirtyRect, MiaoFfiTextLayoutRequest};
use crate::{
    miaopic_ffi_result_free, miaopic_text_consume_atlas_updates, miaopic_text_engine_create,
    miaopic_text_engine_destroy, miaopic_text_engine_info, miaopic_text_layout,
    miaopic_text_layout_free, MiaoFfiErrorCode, MiaoTextEngineHandle,
};

struct UploadCapture {
    calls: usize,
    atlas_size: u32,
    dirty_count: usize,
    non_zero_pixels: usize,
}

extern "C" fn capture_upload(
    atlas_size: u32,
    _atlas_generation: u64,
    pixels_ptr: *const u8,
    pixels_len: usize,
    _dirty_rects_ptr: *const MiaoFfiAtlasDirtyRect,
    dirty_rects_len: usize,
    user_data: *mut c_void,
) {
    unsafe {
        let cap = &mut *(user_data as *mut UploadCapture);
        cap.calls += 1;
        cap.atlas_size = atlas_size;
        cap.dirty_count += dirty_rects_len;
        if !pixels_ptr.is_null() && pixels_len > 0 {
            let slice = std::slice::from_raw_parts(pixels_ptr, pixels_len);
            cap.non_zero_pixels = slice.iter().filter(|&&b| b > 0).count();
        }
    }
}

#[test]
fn text_engine_ffi_layout_and_atlas_upload_roundtrip() {
    unsafe {
        let mut handle: *mut MiaoTextEngineHandle = ptr::null_mut();
        let create_res = miaopic_text_engine_create(ptr::null(), 1.5, &mut handle);
        assert_eq!(create_res.code, MiaoFfiErrorCode::Ok);
        assert!(!handle.is_null());
        miaopic_ffi_result_free(create_res);

        let info_res = miaopic_text_engine_info(handle);
        assert_eq!(info_res.code, MiaoFfiErrorCode::Ok);
        let info_json = CStr::from_ptr(info_res.payload_json).to_string_lossy();
        let parsed: serde_json::Value = serde_json::from_str(&info_json).expect("合法 JSON");
        assert_eq!(parsed["atlasSize"], 2048);
        miaopic_ffi_result_free(info_res);

        let sample = CString::new("MiaoPic v2 缩放150%渲染 · 3840×2160").unwrap();
        let req = MiaoFfiTextLayoutRequest {
            text: sample.as_ptr(),
            logical_font_size: 14.0,
            base_weight: 500,
            max_logical_width: 480.0,
            enable_ligatures: false,
            is_dark_theme: true,
            preset: 0,
            dpr: 1.5,
            origin_x_logical: 10.0,
            origin_y_logical: 20.0,
            max_lines: 1,
            elide_right: true,
        };
        let layout = miaopic_text_layout(handle, req);
        assert_eq!(layout.code, MiaoFfiErrorCode::Ok);
        assert!(layout.logical_width > 50.0);
        assert!(layout.vertices_len >= 6 * 10);
        miaopic_text_layout_free(layout);

        let mut cap = UploadCapture {
            calls: 0,
            atlas_size: 0,
            dirty_count: 0,
            non_zero_pixels: 0,
        };
        let up_res = miaopic_text_consume_atlas_updates(
            handle,
            false,
            Some(capture_upload),
            (&mut cap as *mut UploadCapture).cast::<c_void>(),
        );
        assert_eq!(up_res.code, MiaoFfiErrorCode::Ok);
        miaopic_ffi_result_free(up_res);
        assert_eq!(cap.calls, 1);
        assert_eq!(cap.atlas_size, 2048);
        assert!(cap.dirty_count > 0);
        assert!(cap.non_zero_pixels > 0);

        // 再次消费应无脏矩形，不触发回调
        let up_res2 = miaopic_text_consume_atlas_updates(
            handle,
            false,
            Some(capture_upload),
            (&mut cap as *mut UploadCapture).cast::<c_void>(),
        );
        assert_eq!(up_res2.code, MiaoFfiErrorCode::Ok);
        miaopic_ffi_result_free(up_res2);
        assert_eq!(cap.calls, 1);

        let destroy_res = miaopic_text_engine_destroy(handle);
        assert_eq!(destroy_res.code, MiaoFfiErrorCode::Ok);
        miaopic_ffi_result_free(destroy_res);
    }
}
