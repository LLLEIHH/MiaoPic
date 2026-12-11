//! 超大图虚拟瓦片 FFI 桥接（`> 8192 px` 鸟瞰底图 + `2048×2048` 按需切片，零拷贝 `ManuallyDrop` 移交）。

use std::ffi::c_char;
use std::ptr;

use miaopic_core::media::tile_engine::{self, DecodedTile};

use crate::error::{into_c_string, MiaoFfiErrorCode, MiaoFfiResult};
use crate::ffi_util::{check_volume_offline, ffi_try, json_ok, req_path};
use crate::media::{into_raw_vec_u8, MiaoFfiImageResult, PreviewCancelGuard};

/// 零解码探测超大图自然尺寸与虚拟瓦片网格（`needsTiling` / `tileSize` / `cols` / `rows`）。
#[no_mangle]
pub unsafe extern "C" fn miaopic_media_probe_tile_info(source_path: *const c_char) -> MiaoFfiResult {
    ffi_try(|| {
        let src = req_path(source_path, "source_path")?;
        if let Some(offline_err) = check_volume_offline(&src) {
            return Err(MiaoFfiResult::from_core_error(&offline_err));
        }
        let info = tile_engine::probe_tile_info(&src)
            .map_err(|e| MiaoFfiResult::from_core_error(&e))?;
        Ok(json_ok(&info))
    })
}

/// 解码超大图鸟瞰底图（默认 `<= 2048 px`，预乘 `RGBA8888` 零拷贝移交）。
#[no_mangle]
pub unsafe extern "C" fn miaopic_media_decode_overview(
    task_id: u64,
    source_path: *const c_char,
    max_edge: u32,
) -> MiaoFfiImageResult {
    let inner = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let src = match req_path(source_path, "source_path") {
            Ok(p) => p,
            Err(err) => return MiaoFfiImageResult::from_error(err),
        };
        if let Some(offline_err) = check_volume_offline(&src) {
            return MiaoFfiImageResult::from_error(MiaoFfiResult::from_core_error(&offline_err));
        }
        let _cancel_guard = PreviewCancelGuard::register(task_id);
        let cancel_ref = _cancel_guard.as_ref().map(|g| g.flag());
        match tile_engine::decode_overview_file(&src, max_edge, cancel_ref) {
            Ok(tile) => pack_tile_result(tile),
            Err(err) => MiaoFfiImageResult::from_error(MiaoFfiResult::from_core_error(&err)),
        }
    }));
    inner.unwrap_or_else(|_| {
        MiaoFfiImageResult::from_error(MiaoFfiResult::err(
            MiaoFfiErrorCode::Unknown,
            "解码超大图鸟瞰底图时发生异常",
        ))
    })
}

/// 解码指定网格 `(tile_x, tile_y)` 的 `tile_size × tile_size` 虚拟瓦片（预乘 `RGBA8888` 零拷贝移交）。
#[no_mangle]
pub unsafe extern "C" fn miaopic_media_decode_tile(
    task_id: u64,
    source_path: *const c_char,
    tile_x: u32,
    tile_y: u32,
    tile_size: u32,
) -> MiaoFfiImageResult {
    let inner = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let src = match req_path(source_path, "source_path") {
            Ok(p) => p,
            Err(err) => return MiaoFfiImageResult::from_error(err),
        };
        if let Some(offline_err) = check_volume_offline(&src) {
            return MiaoFfiImageResult::from_error(MiaoFfiResult::from_core_error(&offline_err));
        }
        let _cancel_guard = PreviewCancelGuard::register(task_id);
        let cancel_ref = _cancel_guard.as_ref().map(|g| g.flag());
        match tile_engine::decode_tile_file(&src, tile_x, tile_y, tile_size, cancel_ref) {
            Ok(tile) => pack_tile_result(tile),
            Err(err) => MiaoFfiImageResult::from_error(MiaoFfiResult::from_core_error(&err)),
        }
    }));
    inner.unwrap_or_else(|_| {
        MiaoFfiImageResult::from_error(MiaoFfiResult::err(
            MiaoFfiErrorCode::Unknown,
            "解码虚拟瓦片时发生异常",
        ))
    })
}

/// 立即释放 Rust 虚拟瓦片单槽源图会话缓存（关闭 Lightbox 或切图时调用）。
#[no_mangle]
pub extern "C" fn miaopic_media_clear_tile_cache() {
    let _ = std::panic::catch_unwind(tile_engine::clear_tile_session_cache);
}

fn pack_tile_result(tile: DecodedTile) -> MiaoFfiImageResult {
    let (width, height) = (tile.image.width, tile.image.height);
    let (rgba_ptr, rgba_len, rgba_cap) = into_raw_vec_u8(tile.image.rgba);
    MiaoFfiImageResult {
        status: MiaoFfiResult::ok(),
        width,
        height,
        natural_width: tile.natural_width,
        natural_height: tile.natural_height,
        bit_depth: 8,
        from_cache: false,
        premultiplied: tile.premultiplied,
        is_cropped: true,
        thumb_bucket: 0,
        thumb_tier: 1,
        upgrade_pending: false,
        color_mode: into_c_string("RGB"),
        cache_path: ptr::null_mut(),
        source_hash: ptr::null_mut(),
        rgba_ptr,
        rgba_len,
        rgba_cap,
        rgba_arc_ctx: ptr::null_mut(),
    }
}
