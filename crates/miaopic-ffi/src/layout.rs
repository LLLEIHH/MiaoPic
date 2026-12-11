//! 确定性虚拟瀑布流排版 FFI 桥接（Step 0.3）。
//!
//! 严格复用 `miaopic-core::layout::compute`，以不透明句柄 [`MiaoLayoutHandle`] 持有
//! 20 Bytes/项紧凑坐标数组，并通过只读指针零拷贝暴露给 C++ `LayoutIndex`。

use std::ptr;

use miaopic_core::layout::{self, mock, LayoutConfig, LayoutResult};

use crate::error::{MiaoFfiErrorCode, MiaoFfiResult};

/// 供 C++ 持有的不透明布局句柄，内部持有 20B/项紧凑 `Vec<u32>` 内存。
pub struct MiaoLayoutHandle {
    result: LayoutResult,
}

/// 瀑布流排版参数（与 `miaopic_core::LayoutConfig` 一一对应）。
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct MiaoFfiLayoutConfig {
    pub container_width: f64,
    pub column_count: u32,
    pub gap: f64,
    pub footer_height: f64,
    pub sub_folders_offset_y: f64,
}

impl From<MiaoFfiLayoutConfig> for LayoutConfig {
    fn from(c: MiaoFfiLayoutConfig) -> Self {
        Self {
            container_width: c.container_width,
            column_count: c.column_count,
            gap: c.gap,
            footer_height: c.footer_height,
            sub_folders_offset_y: c.sub_folders_offset_y,
        }
    }
}

/// 零拷贝瀑布流布局视图。
///
/// 内存约定：
/// - `status` 须由调用方用 `miaopic_ffi_result_free(view.status)` 释放；
/// - `handle` 若非空，须在不再读取 `data_ptr` 后调用 `miaopic_layout_destroy(view.handle)` 释放；
/// - `data_ptr` 指向 `handle` 内部只读缓冲区，长度恒为 `total_count * 20` 字节，按 4 字节对齐。
#[repr(C)]
pub struct MiaoFfiLayoutView {
    pub status: MiaoFfiResult,
    pub handle: *mut MiaoLayoutHandle,
    pub data_ptr: *const u8,
    pub byte_len: usize,
    pub total_count: u32,
    pub column_count: u32,
    pub logical_height: f64,
    pub column_width: f64,
    pub footer_height: f64,
    pub sub_folders_offset_y: f64,
}

impl MiaoFfiLayoutView {
    fn from_error(status: MiaoFfiResult) -> Self {
        Self {
            status,
            handle: ptr::null_mut(),
            data_ptr: ptr::null(),
            byte_len: 0,
            total_count: 0,
            column_count: 0,
            logical_height: 0.0,
            column_width: 0.0,
            footer_height: 0.0,
            sub_folders_offset_y: 0.0,
        }
    }

    fn from_result(result: LayoutResult) -> Self {
        let byte_len = result.byte_len();
        let total_count = result.total_count;
        let column_count = result.column_count;
        let logical_height = result.logical_height;
        let column_width = result.column_width;
        let footer_height = result.footer_height;
        let sub_folders_offset_y = result.sub_folders_offset_y;

        let boxed = Box::new(MiaoLayoutHandle { result });
        let data_ptr = if byte_len == 0 {
            ptr::null()
        } else {
            boxed.result.words.as_ptr().cast::<u8>()
        };
        let handle = Box::into_raw(boxed);

        Self {
            status: MiaoFfiResult::ok(),
            handle,
            data_ptr,
            byte_len,
            total_count,
            column_count,
            logical_height,
            column_width,
            footer_height,
            sub_folders_offset_y,
        }
    }
}

/// 单次布局 FFI 允许的最大宽高比数组项数（同时满足对齐与 `<= isize::MAX` 安全前提）。
const MAX_LAYOUT_INPUT_COUNT: usize = 2_000_000;

unsafe fn validated_ratio_slice<'a>(
    aspect_ratios: *const f64,
    count: usize,
) -> Result<&'a [f64], MiaoFfiLayoutView> {
    if count == 0 {
        return Ok(&[]);
    }
    if aspect_ratios.is_null() {
        return Err(MiaoFfiLayoutView::from_error(MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            "count > 0 时 aspect_ratios 不能为空",
        )));
    }
    if count > MAX_LAYOUT_INPUT_COUNT
        || count
            .checked_mul(std::mem::size_of::<f64>())
            .is_none_or(|bytes| bytes > isize::MAX as usize)
    {
        return Err(MiaoFfiLayoutView::from_error(MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            format!("layout count={count} 超出安全上限 {MAX_LAYOUT_INPUT_COUNT}"),
        )));
    }
    if !(aspect_ratios as usize).is_multiple_of(std::mem::align_of::<f64>()) {
        return Err(MiaoFfiLayoutView::from_error(MiaoFfiResult::err(
            MiaoFfiErrorCode::InvalidArgs,
            "aspect_ratios 指针未按 8 字节对齐",
        )));
    }
    Ok(std::slice::from_raw_parts(aspect_ratios, count))
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_layout_compute(
    config: MiaoFfiLayoutConfig,
    aspect_ratios: *const f64,
    count: usize,
) -> MiaoFfiLayoutView {
    catch_layout_unwind(|| {
        let ratios = match validated_ratio_slice(aspect_ratios, count) {
            Ok(s) => s,
            Err(view) => return view,
        };

        let cfg = LayoutConfig::from(config);
        match layout::compute(&cfg, ratios) {
            Ok(res) => MiaoFfiLayoutView::from_result(res),
            Err(err) => MiaoFfiLayoutView::from_error(MiaoFfiResult::from_core_error(&err)),
        }
    })
}

#[no_mangle]
pub extern "C" fn miaopic_layout_compute_mock(
    config: MiaoFfiLayoutConfig,
    count: u32,
    seed: u64,
) -> MiaoFfiLayoutView {
    catch_layout_unwind(|| {
        if count > mock::MAX_MOCK_COUNT {
            return MiaoFfiLayoutView::from_error(MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!(
                    "mock count={} 超出上限 {}",
                    count,
                    mock::MAX_MOCK_COUNT
                ),
            ));
        }

        let cfg = LayoutConfig::from(config);
        let ratios = mock::generate_aspect_ratios(count, seed);
        match layout::compute(&cfg, &ratios) {
            Ok(res) => MiaoFfiLayoutView::from_result(res),
            Err(err) => MiaoFfiLayoutView::from_error(MiaoFfiResult::from_core_error(&err)),
        }
    })
}

#[no_mangle]
pub extern "C" fn miaopic_layout_compute_grid(
    config: MiaoFfiLayoutConfig,
    count: u32,
) -> MiaoFfiLayoutView {
    catch_layout_unwind(|| {
        if count > mock::MAX_MOCK_COUNT {
            return MiaoFfiLayoutView::from_error(MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                format!("grid count={} 超出上限 {}", count, mock::MAX_MOCK_COUNT),
            ));
        }

        let cfg = LayoutConfig::from(config);
        match layout::compute_grid(&cfg, count as usize) {
            Ok(res) => MiaoFfiLayoutView::from_result(res),
            Err(err) => MiaoFfiLayoutView::from_error(MiaoFfiResult::from_core_error(&err)),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_layout_compute_adaptive(
    config: MiaoFfiLayoutConfig,
    aspect_ratios: *const f64,
    count: usize,
) -> MiaoFfiLayoutView {
    catch_layout_unwind(|| {
        let ratios = match validated_ratio_slice(aspect_ratios, count) {
            Ok(s) => s,
            Err(view) => return view,
        };

        let cfg = LayoutConfig::from(config);
        match layout::compute_adaptive(&cfg, ratios) {
            Ok(res) => MiaoFfiLayoutView::from_result(res),
            Err(err) => MiaoFfiLayoutView::from_error(MiaoFfiResult::from_core_error(&err)),
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn miaopic_layout_destroy(handle: *mut MiaoLayoutHandle) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if !handle.is_null() {
            drop(Box::from_raw(handle));
        }
    }));
}

fn catch_layout_unwind<F>(f: F) -> MiaoFfiLayoutView
where
    F: FnOnce() -> MiaoFfiLayoutView,
{
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(view) => view,
        Err(payload) => {
            let detail = if let Some(s) = payload.downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                "Rust 布局计算发生未知 panic".to_string()
            };
            MiaoFfiLayoutView::from_error(MiaoFfiResult::err(
                MiaoFfiErrorCode::Unknown,
                format!("panic: {detail}"),
            ))
        }
    }
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
