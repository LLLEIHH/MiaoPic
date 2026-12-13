//! 纯 Rust Windows WIC COM 接口直调 JPEG XR (`windowscodecs.dll`) 解码后端（直写对齐缓冲，零中间拷贝）。

use std::ffi::c_void;
use std::ptr;

use crate::error::{MiaoError, MiaoResult};

type Hresult = i32;

const S_OK: Hresult = 0;
const S_FALSE: Hresult = 1;
const RPC_E_CHANGED_MODE: Hresult = 0x8001_0106_u32 as i32;
const COINIT_MULTITHREADED: u32 = 0x0;
const CLSCTX_INPROC_SERVER: u32 = 0x1;

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const fn guid(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> Guid {
    Guid { data1, data2, data3, data4 }
}

const CLSID_WIC_FACTORY2: Guid = guid(0x317D_06E8, 0x5F24, 0x433D, [0xBD, 0xF7, 0x79, 0xCE, 0x68, 0xD8, 0xAB, 0xC2]);
const CLSID_WIC_FACTORY: Guid = guid(0xCACA_F262, 0x9370, 0x4615, [0xA1, 0x3B, 0x9F, 0x55, 0x39, 0xDA, 0x4C, 0x0A]);
const IID_IWIC_FACTORY: Guid = guid(0xEC5E_C8A9, 0xC395, 0x4314, [0x9C, 0x77, 0x54, 0xD7, 0xA9, 0x35, 0xFF, 0x70]);
const FMT_128BPP_RGBA_FLOAT: Guid = guid(0x6FDD_C324, 0x4E03, 0x4BFE, [0xB1, 0x85, 0x3D, 0x77, 0x76, 0x8D, 0xC9, 0x19]);
const FMT_64BPP_RGBA: Guid = guid(0x6FDD_C324, 0x4E03, 0x4BFE, [0xB1, 0x85, 0x3D, 0x77, 0x76, 0x8D, 0xC9, 0x16]);
const FMT_32BPP_RGBA: Guid = guid(0xF5C7_AD2D, 0x6A8D, 0x43DD, [0xA7, 0xA8, 0xA2, 0x99, 0x35, 0x26, 0x1A, 0xE9]);

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> Hresult;
    fn CoUninitialize();
    fn CoCreateInstance(
        rclsid: *const Guid,
        p_unk_outer: *mut c_void,
        dw_cls_context: u32,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> Hresult;
}

struct ComGuard(bool);

impl ComGuard {
    fn init() -> MiaoResult<Self> {
        let hr = unsafe { CoInitializeEx(ptr::null_mut(), COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self(true))
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self(false))
        } else {
            Err(MiaoError::DecodeFailed(format!("Windows COM 初始化失败 (HRESULT=0x{:08X})", hr as u32)))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct ComPtr(*mut c_void);

impl ComPtr {
    fn new(ptr: *mut c_void) -> Option<Self> {
        (!ptr.is_null()).then_some(Self(ptr))
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    unsafe fn vtable_fn(&self, slot: usize) -> *const c_void {
        let vtable = *(self.0 as *const *const *const c_void);
        *vtable.add(slot)
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let release: extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(self.vtable_fn(2));
                release(self.0);
            }
            self.0 = ptr::null_mut();
        }
    }
}

fn check_hr(hr: Hresult, ctx: &str) -> MiaoResult<()> {
    if hr >= 0 {
        Ok(())
    } else {
        Err(MiaoError::DecodeFailed(format!("JXR WIC {ctx} 失败 (HRESULT=0x{:08X})", hr as u32)))
    }
}

fn out_com(ctx: &str, f: impl FnOnce(*mut *mut c_void) -> Hresult) -> MiaoResult<ComPtr> {
    let mut raw: *mut c_void = ptr::null_mut();
    check_hr(f(&mut raw), ctx)?;
    ComPtr::new(raw).ok_or_else(|| MiaoError::DecodeFailed(format!("WIC {ctx} 返回空指针")))
}

fn create_wic_factory() -> MiaoResult<ComPtr> {
    out_com("IWICImagingFactory2", |out| unsafe {
        CoCreateInstance(&CLSID_WIC_FACTORY2, ptr::null_mut(), CLSCTX_INPROC_SERVER, &IID_IWIC_FACTORY, out)
    })
    .or_else(|_| {
        out_com("IWICImagingFactory", |out| unsafe {
            CoCreateInstance(&CLSID_WIC_FACTORY, ptr::null_mut(), CLSCTX_INPROC_SERVER, &IID_IWIC_FACTORY, out)
        })
    })
}

/// 通过 WIC COM vtable 直接将 JXR 解入调用方对齐缓冲（vtable 槽位对齐 Windows SDK `wincodec.h`）。
fn decode_jxr_into_buffer(
    bytes: &[u8],
    target_format: &Guid,
    bytes_per_pixel: usize,
    alloc_and_copy: impl FnOnce(u32, u32, u32, u32, &ComPtr) -> MiaoResult<()>,
) -> MiaoResult<(u32, u32)> {
    let len_u32 = u32::try_from(bytes.len())
        .ok()
        .filter(|&n| n > 0)
        .ok_or_else(|| MiaoError::DecodeFailed("JXR 字节流长度非法".into()))?;
    let _com = ComGuard::init()?;
    let factory = create_wic_factory()?;

    // IWICImagingFactory::CreateStream (slot 14) & IWICStream::InitializeFromMemory (slot 16)
    let stream = out_com("CreateStream", |out| unsafe {
        let f: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult = std::mem::transmute(factory.vtable_fn(14));
        f(factory.as_ptr(), out)
    })?;
    unsafe {
        let init: extern "system" fn(*mut c_void, *const u8, u32) -> Hresult = std::mem::transmute(stream.vtable_fn(16));
        check_hr(init(stream.as_ptr(), bytes.as_ptr(), len_u32), "InitializeFromMemory")?;
    }

    // CreateDecoderFromStream (slot 4) & IWICBitmapDecoder::GetFrame (slot 13)
    let decoder = out_com("CreateDecoderFromStream(JXR)", |out| unsafe {
        let f: extern "system" fn(*mut c_void, *mut c_void, *const Guid, u32, *mut *mut c_void) -> Hresult =
            std::mem::transmute(factory.vtable_fn(4));
        f(factory.as_ptr(), stream.as_ptr(), ptr::null(), 0, out)
    })?;
    let frame = out_com("GetFrame(0)", |out| unsafe {
        let f: extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> Hresult = std::mem::transmute(decoder.vtable_fn(13));
        f(decoder.as_ptr(), 0, out)
    })?;

    // IWICBitmapSource::GetSize (slot 3)
    let (mut width, mut height) = (0u32, 0u32);
    unsafe {
        let f: extern "system" fn(*mut c_void, *mut u32, *mut u32) -> Hresult = std::mem::transmute(frame.vtable_fn(3));
        check_hr(f(frame.as_ptr(), &mut width, &mut height), "GetSize")?;
    }
    crate::media::decode::validate_decode_dims(width, height, "JXR")?;

    // CreateFormatConverter (slot 10) & IWICFormatConverter::Initialize (slot 8)
    let converter = out_com("CreateFormatConverter", |out| unsafe {
        let f: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult = std::mem::transmute(factory.vtable_fn(10));
        f(factory.as_ptr(), out)
    })?;
    unsafe {
        let f: extern "system" fn(*mut c_void, *mut c_void, *const Guid, u32, *mut c_void, f64, u32) -> Hresult =
            std::mem::transmute(converter.vtable_fn(8));
        check_hr(f(converter.as_ptr(), frame.as_ptr(), target_format, 0, ptr::null_mut(), 0.0, 0), "FormatConverter::Initialize")?;
    }

    let stride = (width as usize)
        .checked_mul(bytes_per_pixel)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| MiaoError::DecodeFailed("JXR 行步长溢出".into()))?;
    let total_bytes = (stride as usize)
        .checked_mul(height as usize)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| MiaoError::DecodeFailed("JXR 像素缓冲大小溢出".into()))?;
    if (total_bytes as usize) > crate::media::decode::MAX_DECODE_ALLOC_BYTES {
        return Err(MiaoError::DecodeFailed(format!(
            "WIC 像素缓冲超限：{total_bytes} > {}（{width}×{height} × {bytes_per_pixel}B）",
            crate::media::decode::MAX_DECODE_ALLOC_BYTES
        )));
    }

    alloc_and_copy(width, height, stride, total_bytes, &converter)?;
    Ok((width, height))
}

unsafe fn wic_copy_pixels(converter: &ComPtr, stride: u32, total_bytes: u32, dst: *mut u8) -> MiaoResult<()> {
    let f: extern "system" fn(*mut c_void, *const c_void, u32, u32, *mut u8) -> Hresult =
        std::mem::transmute(converter.vtable_fn(7));
    check_hr(f(converter.as_ptr(), ptr::null(), stride, total_bytes, dst), "CopyPixels")
}

/// 解码 JXR 为 `128bppRGBAFloat`（WIC 直写小端 `Vec<f32>`，零中间字节拷贝）。
pub(super) fn decode_jxr_rgba_f32(bytes: &[u8]) -> MiaoResult<(u32, u32, Vec<f32>)> {
    let mut floats = Vec::<f32>::new();
    let (w, h) = decode_jxr_into_buffer(bytes, &FMT_128BPP_RGBA_FLOAT, 16, |_, _, stride, total, conv| {
        floats = vec![0.0f32; (total as usize) / 4];
        unsafe { wic_copy_pixels(conv, stride, total, floats.as_mut_ptr().cast::<u8>()) }
    })?;
    Ok((w, h, floats))
}

/// 解码 SDR JXR 为 8-bit sRGB `32bppRGBA`。
pub(super) fn decode_jxr_rgba8(bytes: &[u8]) -> MiaoResult<(u32, u32, Vec<u8>)> {
    let mut buffer = Vec::<u8>::new();
    let (w, h) = decode_jxr_into_buffer(bytes, &FMT_32BPP_RGBA, 4, |_, _, stride, total, conv| {
        buffer = vec![0u8; total as usize];
        unsafe { wic_copy_pixels(conv, stride, total, buffer.as_mut_ptr()) }
    })?;
    Ok((w, h, buffer))
}

/// 供 Windows 下网格拼贴（grid）AVIF 回退使用的 WIC `64bppRGBA`（16-bit/通道）解码。
pub(in super::super) fn decode_wic_rgba16(bytes: &[u8]) -> MiaoResult<(u32, u32, Vec<u16>)> {
    let mut samples = Vec::<u16>::new();
    let (w, h) = decode_jxr_into_buffer(bytes, &FMT_64BPP_RGBA, 8, |_, _, stride, total, conv| {
        samples = vec![0u16; (total as usize) / 2];
        unsafe { wic_copy_pixels(conv, stride, total, samples.as_mut_ptr().cast::<u8>()) }
    })?;
    Ok((w, h, samples))
}

/// 供 Windows 下网格拼贴（grid）AVIF 回退使用的 WIC `32bppRGBA`（8-bit/通道）解码。
pub(in super::super) fn decode_wic_rgba8(bytes: &[u8]) -> MiaoResult<(u32, u32, Vec<u8>)> {
    decode_jxr_rgba8(bytes)
}
