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

/// 基于调用方传入的宽高比数组计算确定性瀑布流布局。
///
/// # Safety
/// 当 `count > 0` 时，`aspect_ratios` 必须指向至少包含 `count` 个 `f64` 的有效只读内存。
pub(crate) unsafe fn compute_layout_impl(
    config: MiaoFfiLayoutConfig,
    aspect_ratios: *const f64,
    count: usize,
) -> MiaoFfiLayoutView {
    catch_layout_unwind(|| {
        if count > 0 && aspect_ratios.is_null() {
            return MiaoFfiLayoutView::from_error(MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                "count > 0 时 aspect_ratios 不能为空",
            ));
        }

        let ratios: &[f64] = if count == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(aspect_ratios, count)
        };

        let cfg = LayoutConfig::from(config);
        match layout::compute(&cfg, ratios) {
            Ok(res) => MiaoFfiLayoutView::from_result(res),
            Err(err) => MiaoFfiLayoutView::from_error(MiaoFfiResult::from_core_error(&err)),
        }
    })
}

/// 生成确定性 PoC 模拟宽高比并直接计算瀑布流布局（Step 0.3 压测专用）。
pub(crate) fn compute_mock_layout_impl(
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

/// 计算确定性等宽等高网格（1:1 方形图区 + 固定底栏）布局。
pub(crate) fn compute_grid_layout_impl(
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

/// 基于宽高比数组计算确定性自适应行排（保比例铺满画布宽度）布局。
///
/// # Safety
/// 当 `count > 0` 时，`aspect_ratios` 必须指向至少包含 `count` 个 `f64` 的有效只读内存。
pub(crate) unsafe fn compute_adaptive_layout_impl(
    config: MiaoFfiLayoutConfig,
    aspect_ratios: *const f64,
    count: usize,
) -> MiaoFfiLayoutView {
    catch_layout_unwind(|| {
        if count > 0 && aspect_ratios.is_null() {
            return MiaoFfiLayoutView::from_error(MiaoFfiResult::err(
                MiaoFfiErrorCode::InvalidArgs,
                "count > 0 时 aspect_ratios 不能为空",
            ));
        }

        let ratios: &[f64] = if count == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(aspect_ratios, count)
        };

        let cfg = LayoutConfig::from(config);
        match layout::compute_adaptive(&cfg, ratios) {
            Ok(res) => MiaoFfiLayoutView::from_result(res),
            Err(err) => MiaoFfiLayoutView::from_error(MiaoFfiResult::from_core_error(&err)),
        }
    })
}

/// 销毁 [`MiaoLayoutHandle`] 并释放内部 20B/项缓冲区。
///
/// # Safety
/// `handle` 必须为空或由本库返回且尚未释放的指针。
pub(crate) unsafe fn destroy_layout_impl(handle: *mut MiaoLayoutHandle) {
    if !handle.is_null() {
        drop(Box::from_raw(handle));
    }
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
