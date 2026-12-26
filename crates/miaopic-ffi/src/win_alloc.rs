//! Windows 平台专用 Rust 隔离全局分配器（零外部依赖）：
//! - `>= 256 KiB`（`align <= 64 KiB`）的大像素缓冲直走 `VirtualAlloc` / `VirtualFree(MEM_RELEASE)`，
//!   释放瞬间将物理页与提交内存 100% 归还操作系统，彻底消除缩略图/原图解码缓冲导致的 NT Heap 碎片；
//! - `< 256 KiB` 的中小对象落入独立私有 LFH NT Heap（与 Qt / QML / D3D11 共用的进程默认 `Heap[0]` 物理隔离），
//!   并在内存收缩时调用 `HeapCompact` 归还空闲段。

use std::alloc::{GlobalAlloc, Layout};
use std::ffi::c_void;
use std::ptr::{self, null_mut};
use std::sync::atomic::{AtomicPtr, Ordering};

const LARGE_ALLOC_THRESHOLD: usize = 256 * 1024;
const VIRTUAL_ALLOC_MAX_ALIGN: usize = 64 * 1024;
const NT_HEAP_GUARANTEED_ALIGN: usize = 16;

const MEM_COMMIT: u32 = 0x0000_1000;
const MEM_RESERVE: u32 = 0x0000_2000;
const MEM_RELEASE: u32 = 0x0000_8000;
const PAGE_READWRITE: u32 = 0x04;
const HEAP_ZERO_MEMORY: u32 = 0x0000_0008;
const HEAP_COMPATIBILITY_INFORMATION: i32 = 0;

#[link(name = "kernel32")]
extern "system" {
    fn HeapCreate(fl_options: u32, dw_initial_size: usize, dw_maximum_size: usize) -> *mut c_void;
    fn HeapDestroy(h_heap: *mut c_void) -> i32;
    fn HeapSetInformation(
        heap_handle: *mut c_void,
        heap_info_class: i32,
        heap_info: *const c_void,
        heap_info_length: usize,
    ) -> i32;
    fn HeapAlloc(h_heap: *mut c_void, dw_flags: u32, dw_bytes: usize) -> *mut c_void;
    fn HeapReAlloc(
        h_heap: *mut c_void,
        dw_flags: u32,
        lp_mem: *mut c_void,
        dw_bytes: usize,
    ) -> *mut c_void;
    fn HeapFree(h_heap: *mut c_void, dw_flags: u32, lp_mem: *mut c_void) -> i32;
    fn HeapCompact(h_heap: *mut c_void, dw_flags: u32) -> usize;
    fn GetProcessHeap() -> *mut c_void;
    fn VirtualAlloc(
        lp_address: *mut c_void,
        dw_size: usize,
        fl_allocation_type: u32,
        fl_protect: u32,
    ) -> *mut c_void;
    fn VirtualFree(lp_address: *mut c_void, dw_size: usize, dw_free_type: u32) -> i32;
}

static RUST_PRIVATE_HEAP: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

#[cold]
#[inline(never)]
fn init_private_heap_slow() -> *mut c_void {
    unsafe {
        let created = HeapCreate(0, 0, 0);
        if created.is_null() {
            return GetProcessHeap();
        }
        // 开启 Windows 低碎片堆（LFH = 2），降低中小块碎片并提升多线程并发性能
        let lfh: u32 = 2;
        let _ = HeapSetInformation(
            created,
            HEAP_COMPATIBILITY_INFORMATION,
            (&lfh as *const u32).cast::<c_void>(),
            std::mem::size_of::<u32>(),
        );
        match RUST_PRIVATE_HEAP.compare_exchange(
            null_mut(),
            created,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => created,
            Err(winner) => {
                let _ = HeapDestroy(created);
                winner
            }
        }
    }
}

#[inline]
fn get_or_init_private_heap() -> *mut c_void {
    let existing = RUST_PRIVATE_HEAP.load(Ordering::Acquire);
    if !existing.is_null() {
        return existing;
    }
    init_private_heap_slow()
}

#[inline]
fn is_large_virtual(layout: Layout) -> bool {
    layout.size() >= LARGE_ALLOC_THRESHOLD && layout.align() <= VIRTUAL_ALLOC_MAX_ALIGN
}

#[inline(never)]
unsafe fn alloc_small_heap(heap: *mut c_void, layout: Layout, zeroed: bool) -> *mut u8 {
    let flags = if zeroed { HEAP_ZERO_MEMORY } else { 0 };
    if layout.align() <= NT_HEAP_GUARANTEED_ALIGN {
        return HeapAlloc(heap, flags, layout.size()).cast::<u8>();
    }
    // 过对齐分配（如 AVX 32/64B）：前置保存原始 HeapAlloc 指针，保证返回地址严格对齐且安全释放
    let Some(total) = layout.size().checked_add(layout.align()) else {
        return null_mut();
    };
    let raw = HeapAlloc(heap, flags, total).cast::<u8>();
    if raw.is_null() {
        return null_mut();
    }
    let align_mask = layout.align() - 1;
    let aligned_addr = ((raw as usize) + layout.align()) & !align_mask;
    let aligned = aligned_addr as *mut u8;
    // aligned - raw >= 16 >= size_of::<*mut u8>()，安全写入原始指针
    (aligned as *mut *mut u8).sub(1).write(raw);
    aligned
}

#[inline(never)]
unsafe fn free_small_heap(heap: *mut c_void, ptr: *mut u8, layout: Layout) {
    if layout.align() <= NT_HEAP_GUARANTEED_ALIGN {
        let _ = HeapFree(heap, 0, ptr.cast::<c_void>());
    } else {
        let raw = (ptr as *mut *mut u8).sub(1).read();
        let _ = HeapFree(heap, 0, raw.cast::<c_void>());
    }
}

/// 收缩 Rust 私有堆并将连续空闲段归还给 Windows。
#[inline(never)]
pub fn compact_rust_heap() {
    let heap = RUST_PRIVATE_HEAP.load(Ordering::Acquire);
    if !heap.is_null() {
        unsafe {
            let _ = HeapCompact(heap, 0);
        }
    }
}

pub struct MiaoWinAllocator;

// 禁止在 fat LTO 下内联到数万个分配调用点，避免 `.text` 膨胀 ~3 MB 同时改善指令缓存局部性。
unsafe impl GlobalAlloc for MiaoWinAllocator {
    #[inline(never)]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.size() == 0 {
            return layout.align() as *mut u8;
        }
        if is_large_virtual(layout) {
            return VirtualAlloc(null_mut(), layout.size(), MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE)
                .cast::<u8>();
        }
        alloc_small_heap(get_or_init_private_heap(), layout, false)
    }

    #[inline(never)]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if layout.size() == 0 {
            return layout.align() as *mut u8;
        }
        if is_large_virtual(layout) {
            // VirtualAlloc 新提交页面由 Windows 内核保证全零初始化
            return VirtualAlloc(null_mut(), layout.size(), MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE)
                .cast::<u8>();
        }
        alloc_small_heap(get_or_init_private_heap(), layout, true)
    }

    #[inline(never)]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if layout.size() == 0 || ptr.is_null() {
            return;
        }
        if is_large_virtual(layout) {
            let _ = VirtualFree(ptr.cast::<c_void>(), 0, MEM_RELEASE);
            return;
        }
        free_small_heap(get_or_init_private_heap(), ptr, layout);
    }

    #[inline(never)]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if new_size == 0 {
            self.dealloc(ptr, layout);
            return layout.align() as *mut u8;
        }
        let Ok(new_layout) = Layout::from_size_align(new_size, layout.align()) else {
            return null_mut();
        };
        if !is_large_virtual(layout)
            && !is_large_virtual(new_layout)
            && layout.align() <= NT_HEAP_GUARANTEED_ALIGN
        {
            return HeapReAlloc(get_or_init_private_heap(), 0, ptr.cast::<c_void>(), new_size)
                .cast::<u8>();
        }
        let new_ptr = self.alloc(new_layout);
        if !new_ptr.is_null() {
            ptr::copy_nonoverlapping(ptr, new_ptr, layout.size().min(new_size));
            self.dealloc(ptr, layout);
        }
        new_ptr
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocator_handles_small_overaligned_large_and_cross_threshold_realloc() {
        let alloc = MiaoWinAllocator;
        unsafe {
            // 1) 小块常规与零初始化
            let l_small = Layout::from_size_align(128, 8).unwrap();
            let p_zero = alloc.alloc_zeroed(l_small);
            assert!(!p_zero.is_null());
            assert!(std::slice::from_raw_parts(p_zero, 128).iter().all(|&b| b == 0));
            alloc.dealloc(p_zero, l_small);

            // 2) 小块过对齐（32B / 64B / 4096B AVX/页对齐场景）
            for align in [32usize, 64, 4096] {
                let lay = Layout::from_size_align(4096, align).unwrap();
                let p = alloc.alloc_zeroed(lay);
                assert!(!p.is_null());
                assert_eq!((p as usize) % align, 0, "align={align} 未满足对齐");
                assert!(std::slice::from_raw_parts(p, 4096).iter().all(|&b| b == 0));
                std::slice::from_raw_parts_mut(p, 4096).fill(0x5A);
                alloc.dealloc(p, lay);
            }

            // 3) 大块 VirtualAlloc (>= 256 KiB) + 跨阈值 realloc（小 -> 大 -> 小）
            let l1 = Layout::from_size_align(1024, 16).unwrap();
            let p1 = alloc.alloc(l1);
            assert!(!p1.is_null());
            std::slice::from_raw_parts_mut(p1, 1024).fill(0xA5);

            let p2 = alloc.realloc(p1, l1, 512 * 1024);
            assert!(!p2.is_null());
            assert_eq!((p2 as usize) % 4096, 0);
            assert!(std::slice::from_raw_parts(p2, 1024).iter().all(|&b| b == 0xA5));

            let l2 = Layout::from_size_align(512 * 1024, 16).unwrap();
            let p3 = alloc.realloc(p2, l2, 2048);
            assert!(!p3.is_null());
            assert!(std::slice::from_raw_parts(p3, 1024).iter().all(|&b| b == 0xA5));
            alloc.dealloc(p3, Layout::from_size_align(2048, 16).unwrap());

            compact_rust_heap();
        }
    }
}
