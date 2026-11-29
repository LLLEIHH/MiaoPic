//! 纯 Rust Windows WIC COM 接口直调 JPEG XR (`windowscodecs.dll`) 解码后端。
//!
//! 零 C/C++ 外部库、零 ImageMagick、零额外 Cargo 依赖：
//! 直接通过标准 COM vtable 调用 Windows 系统内置 `IWICImagingFactory` + `WICWmpDecoder`，
//! 输出无截断的 `128bppRGBAFloat`（保留 HDR `>1.0` 高光与广色域负值）或 `32bppRGBA`。

use std::ffi::c_void;
use std::ptr;

use crate::error::{MiaoError, MiaoResult};

type Hresult = i32;

const S_OK: Hresult = 0;
const S_FALSE: Hresult = 1;
const RPC_E_CHANGED_MODE: Hresult = 0x8001_0106_u32 as i32;
const COINIT_MULTITHREADED: u32 = 0x0;
const CLSCTX_INPROC_SERVER: u32 = 0x1;
const GENERIC_READ: u32 = 0x8000_0000;
const WIC_DECODE_METADATA_CACHE_ON_DEMAND: u32 = 0x0;
const WIC_BITMAP_DITHER_TYPE_NONE: u32 = 0x0;
const WIC_BITMAP_PALETTE_TYPE_CUSTOM: u32 = 0x0;

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

// CLSID_WICImagingFactory2 = {317D06E8-5F24-433D-BDF7-79CE68D8ABC2}
const CLSID_WIC_IMAGING_FACTORY2: Guid = Guid {
    data1: 0x317D_06E8,
    data2: 0x5F24,
    data3: 0x433D,
    data4: [0xBD, 0xF7, 0x79, 0xCE, 0x68, 0xD8, 0xAB, 0xC2],
};

// CLSID_WICImagingFactory = {CACAF262-9370-4615-A13B-9F5539DA4C0A}
const CLSID_WIC_IMAGING_FACTORY: Guid = Guid {
    data1: 0xCACA_F262,
    data2: 0x9370,
    data3: 0x4615,
    data4: [0xA1, 0x3B, 0x9F, 0x55, 0x39, 0xDA, 0x4C, 0x0A],
};

// IID_IWICImagingFactory = {EC5EC8A9-C395-4314-9C77-54D7A935FF70}
const IID_IWIC_IMAGING_FACTORY: Guid = Guid {
    data1: 0xEC5E_C8A9,
    data2: 0xC395,
    data3: 0x4314,
    data4: [0x9C, 0x77, 0x54, 0xD7, 0xA9, 0x35, 0xFF, 0x70],
};

// GUID_WICPixelFormat128bppRGBAFloat = {6FDDC324-4E03-4BFE-B185-3D77768DC919}
const GUID_WIC_PIXEL_FORMAT_128BPP_RGBA_FLOAT: Guid = Guid {
    data1: 0x6FDD_C324,
    data2: 0x4E03,
    data3: 0x4BFE,
    data4: [0xB1, 0x85, 0x3D, 0x77, 0x76, 0x8D, 0xC9, 0x19],
};

// GUID_WICPixelFormat32bppRGBA = {F5C7AD2D-6A8D-43DD-A7A8-A29935261AE9}
const GUID_WIC_PIXEL_FORMAT_32BPP_RGBA: Guid = Guid {
    data1: 0xF5C7_AD2D,
    data2: 0x6A8D,
    data3: 0x43DD,
    data4: [0xA7, 0xA8, 0xA2, 0x99, 0x35, 0x26, 0x1A, 0xE9],
};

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

/// 线程内 COM RAII 守卫（兼容已初始化 STA/MTA 的线程）。
struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init() -> MiaoResult<Self> {
        let hr = unsafe { CoInitializeEx(ptr::null_mut(), COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self { should_uninit: true })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self { should_uninit: false })
        } else {
            Err(MiaoError::DecodeFailed(format!(
                "Windows COM 初始化失败 (HRESULT=0x{:08X})",
                hr as u32
            )))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

/// 轻量 COM 接口指针 RAII 封装（退出作用域自动调用 `IUnknown::Release`）。
struct ComPtr(*mut c_void);

impl ComPtr {
    fn new(ptr: *mut c_void) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }

    fn as_ptr(&self) -> *mut c_void {
        self.0
    }

    /// 读取 COM vtable 中第 `slot` 项函数指针。
    unsafe fn vtable_fn(&self, slot: usize) -> *const c_void {
        let vtable = *(self.0 as *const *const *const c_void);
        *vtable.add(slot)
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let release: extern "system" fn(*mut c_void) -> u32 =
                    std::mem::transmute(self.vtable_fn(2));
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
        Err(MiaoError::DecodeFailed(format!(
            "JXR WIC {ctx} 失败 (HRESULT=0x{:08X})",
            hr as u32
        )))
    }
}

fn create_wic_factory() -> MiaoResult<ComPtr> {
    let mut raw: *mut c_void = ptr::null_mut();
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_WIC_IMAGING_FACTORY2,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_IWIC_IMAGING_FACTORY,
            &mut raw,
        )
    };
    if hr >= 0 {
        if let Some(p) = ComPtr::new(raw) {
            return Ok(p);
        }
    }
    let hr2 = unsafe {
        CoCreateInstance(
            &CLSID_WIC_IMAGING_FACTORY,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_IWIC_IMAGING_FACTORY,
            &mut raw,
        )
    };
    check_hr(hr2, "创建 IWICImagingFactory")?;
    ComPtr::new(raw).ok_or_else(|| MiaoError::DecodeFailed("IWICImagingFactory 返回空指针".into()))
}

/// 通过 WIC 将 JXR 字节流解码为指定 `target_format` 的字节缓冲。
///
/// vtable 槽位对齐 Windows SDK `wincodec.h`：
/// - `IWICImagingFactory`:
///   - slot 4: `CreateDecoderFromStream(pIStream, pguidVendor, metadataOptions, ppIDecoder)`
///   - slot 10: `CreateFormatConverter(ppIFormatConverter)`
///   - slot 14: `CreateStream(ppIWICStream)`
/// - `IWICStream` (inherits `IStream`, 14 methods total before WIC methods):
///   - slot 16: `InitializeFromMemory(pbBuffer, cbBufferSize)`
/// - `IWICBitmapDecoder`:
///   - slot 13: `GetFrame(index, ppIBitmapFrame)`
/// - `IWICBitmapSource` (base of `IWICBitmapFrameDecode` and `IWICFormatConverter`):
///   - slot 3: `GetSize(puiWidth, puiHeight)`
///   - slot 7: `CopyPixels(prc, cbStride, cbBufferSize, pbBuffer)`
/// - `IWICFormatConverter`:
///   - slot 8: `Initialize(pISource, dstFormat, dither, pIPalette, alphaThresholdPercent, paletteTranslate)`
fn decode_jxr_to_format(
    bytes: &[u8],
    target_format: &Guid,
    bytes_per_pixel: usize,
) -> MiaoResult<(u32, u32, Vec<u8>)> {
    if bytes.is_empty() || bytes.len() > u32::MAX as usize {
        return Err(MiaoError::DecodeFailed("JXR 字节流长度非法".into()));
    }
    let _com = ComGuard::init()?;
    let factory = create_wic_factory()?;

    // 1. 创建并绑定内存 IWICStream（slot 14）
    let mut stream_raw: *mut c_void = ptr::null_mut();
    unsafe {
        let create_stream: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult =
            std::mem::transmute(factory.vtable_fn(14));
        check_hr(create_stream(factory.as_ptr(), &mut stream_raw), "CreateStream")?;
    }
    let stream = ComPtr::new(stream_raw)
        .ok_or_else(|| MiaoError::DecodeFailed("WIC Stream 为空".into()))?;

    unsafe {
        let init_mem: extern "system" fn(*mut c_void, *const u8, u32) -> Hresult =
            std::mem::transmute(stream.vtable_fn(16));
        check_hr(
            init_mem(stream.as_ptr(), bytes.as_ptr(), bytes.len() as u32),
            "InitializeFromMemory",
        )?;
    }

    // 2. 创建解码器（slot 4: CreateDecoderFromStream）
    let mut decoder_raw: *mut c_void = ptr::null_mut();
    unsafe {
        let create_dec: extern "system" fn(
            *mut c_void,
            *mut c_void,
            *const Guid,
            u32,
            *mut *mut c_void,
        ) -> Hresult = std::mem::transmute(factory.vtable_fn(4));
        let _ = GENERIC_READ;
        check_hr(
            create_dec(
                factory.as_ptr(),
                stream.as_ptr(),
                ptr::null(),
                WIC_DECODE_METADATA_CACHE_ON_DEMAND,
                &mut decoder_raw,
            ),
            "CreateDecoderFromStream",
        )?;
    }
    let decoder = ComPtr::new(decoder_raw)
        .ok_or_else(|| MiaoError::DecodeFailed("WIC Decoder 为空".into()))?;

    // 3. 取第 0 帧（slot 13: GetFrame）
    let mut frame_raw: *mut c_void = ptr::null_mut();
    unsafe {
        let get_frame: extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> Hresult =
            std::mem::transmute(decoder.vtable_fn(13));
        check_hr(get_frame(decoder.as_ptr(), 0, &mut frame_raw), "GetFrame(0)")?;
    }
    let frame = ComPtr::new(frame_raw)
        .ok_or_else(|| MiaoError::DecodeFailed("WIC Frame 为空".into()))?;

    // 4. 读取帧尺寸（slot 3: GetSize）
    let mut width = 0u32;
    let mut height = 0u32;
    unsafe {
        let get_size: extern "system" fn(*mut c_void, *mut u32, *mut u32) -> Hresult =
            std::mem::transmute(frame.vtable_fn(3));
        check_hr(get_size(frame.as_ptr(), &mut width, &mut height), "GetSize")?;
    }
    if width == 0 || height == 0 || width > 32_768 || height > 32_768 {
        return Err(MiaoError::DecodeFailed(format!(
            "JXR 解码尺寸非法: {width}x{height}"
        )));
    }

    // 5. 创建格式转换器（slot 10: CreateFormatConverter）
    let mut conv_raw: *mut c_void = ptr::null_mut();
    unsafe {
        let create_conv: extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult =
            std::mem::transmute(factory.vtable_fn(10));
        check_hr(create_conv(factory.as_ptr(), &mut conv_raw), "CreateFormatConverter")?;
    }
    let converter = ComPtr::new(conv_raw)
        .ok_or_else(|| MiaoError::DecodeFailed("WIC FormatConverter 为空".into()))?;

    // 6. 初始化格式转换器（slot 8: Initialize）
    unsafe {
        let init_conv: extern "system" fn(
            *mut c_void,
            *mut c_void,
            *const Guid,
            u32,
            *mut c_void,
            f64,
            u32,
        ) -> Hresult = std::mem::transmute(converter.vtable_fn(8));
        check_hr(
            init_conv(
                converter.as_ptr(),
                frame.as_ptr(),
                target_format,
                WIC_BITMAP_DITHER_TYPE_NONE,
                ptr::null_mut(),
                0.0,
                WIC_BITMAP_PALETTE_TYPE_CUSTOM,
            ),
            "FormatConverter::Initialize",
        )?;
    }

    // 7. 拷贝转换后的像素（slot 7: CopyPixels）
    let stride = (width as usize)
        .checked_mul(bytes_per_pixel)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| MiaoError::DecodeFailed("JXR 行步长溢出".into()))?;
    let total_bytes = (stride as usize)
        .checked_mul(height as usize)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| MiaoError::DecodeFailed("JXR 像素缓冲大小溢出".into()))?;

    let mut buffer = vec![0u8; total_bytes as usize];
    unsafe {
        let copy_pixels: extern "system" fn(
            *mut c_void,
            *const c_void,
            u32,
            u32,
            *mut u8,
        ) -> Hresult = std::mem::transmute(converter.vtable_fn(7));
        check_hr(
            copy_pixels(
                converter.as_ptr(),
                ptr::null(),
                stride,
                total_bytes,
                buffer.as_mut_ptr(),
            ),
            "CopyPixels",
        )?;
    }

    Ok((width, height, buffer))
}

/// 解码 JXR 为 `128bppRGBAFloat`（`Vec<f32>`，长度 = `w * h * 4`），完整保留 `>1.0` 高光与负色域值。
pub(super) fn decode_jxr_rgba_f32(bytes: &[u8]) -> MiaoResult<(u32, u32, Vec<f32>)> {
    let (w, h, raw) = decode_jxr_to_format(bytes, &GUID_WIC_PIXEL_FORMAT_128BPP_RGBA_FLOAT, 16)?;
    let floats: Vec<f32> = raw
        .chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect();
    Ok((w, h, floats))
}

/// 解码 SDR JXR 为 8-bit sRGB `32bppRGBA`（`Vec<u8>`，长度 = `w * h * 4`）。
pub(super) fn decode_jxr_rgba8(bytes: &[u8]) -> MiaoResult<(u32, u32, Vec<u8>)> {
    decode_jxr_to_format(bytes, &GUID_WIC_PIXEL_FORMAT_32BPP_RGBA, 4)
}
