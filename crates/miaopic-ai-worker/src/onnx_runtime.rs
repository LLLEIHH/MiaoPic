//! ONNX Runtime 动态加载探测与完整 C API 推理封装（支持 DirectML GPU 与 CPU 自动回退）。
//!
//! - 通过 `libloading` 动态加载 `%LOCALAPPDATA%/MiaoPic/models/runtime/onnxruntime.dll`（零静态重型依赖）；
//! - 严格对齐官方 `onnxruntime_c_api.h` vtable 偏移量，请求稳定的 `ORT_API_VERSION = 17`（兼容 ORT 1.17–1.24+）；
//! - 优先尝试 DirectML GPU 执行提供程序（按官方规范关闭 MemPattern 并启用顺序执行），
//!   若某模型算子不被 DirectML 支持则自动无感回退至 CPU Session。

#![allow(clippy::too_many_arguments)]

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::fmt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::Arc;

use libloading::{Library, Symbol};

const ORT_API_VERSION_REQUESTED: u32 = 17;
const ORT_LOGGING_LEVEL_ERROR: c_int = 3;
const ORT_GRAPH_OPT_ALL: c_int = 99;
const ORT_EXECUTION_MODE_SEQUENTIAL: c_int = 0;
const ORT_ALLOCATOR_ARENA: c_int = 1;
const ORT_MEM_TYPE_DEFAULT: c_int = 0;

const ONNX_TENSOR_FLOAT: c_int = 1;
const ONNX_TENSOR_INT64: c_int = 7;
const ONNX_TENSOR_FLOAT16: c_int = 10;

// 官方 struct OrtApi 函数指针表索引（已在 onnxruntime_c_api.h 1.24.4 逐槽核验）
const SLOT_GET_ERROR_MESSAGE: usize = 2;
const SLOT_CREATE_ENV: usize = 3;
const SLOT_CREATE_SESSION: usize = 7;
const SLOT_RUN: usize = 9;
const SLOT_CREATE_SESSION_OPTIONS: usize = 10;
const SLOT_SET_SESSION_EXECUTION_MODE: usize = 13;
const SLOT_DISABLE_MEM_PATTERN: usize = 17;
const SLOT_SET_GRAPH_OPT_LEVEL: usize = 23;
const SLOT_SET_INTRA_OP_THREADS: usize = 24;
const SLOT_SESSION_GET_INPUT_COUNT: usize = 30;
const SLOT_SESSION_GET_OUTPUT_COUNT: usize = 31;
const SLOT_SESSION_GET_INPUT_NAME: usize = 36;
const SLOT_SESSION_GET_OUTPUT_NAME: usize = 37;
const SLOT_CREATE_TENSOR_WITH_DATA: usize = 49;
const SLOT_GET_TENSOR_MUTABLE_DATA: usize = 51;
const SLOT_GET_TENSOR_ELEMENT_TYPE: usize = 60;
const SLOT_GET_DIMENSIONS_COUNT: usize = 61;
const SLOT_GET_DIMENSIONS: usize = 62;
const SLOT_GET_TENSOR_TYPE_AND_SHAPE: usize = 65;
const SLOT_CREATE_CPU_MEMORY_INFO: usize = 69;
const SLOT_ALLOCATOR_FREE: usize = 76;
const SLOT_GET_ALLOCATOR_DEFAULT: usize = 78;
const SLOT_RELEASE_ENV: usize = 92;
const SLOT_RELEASE_STATUS: usize = 93;
const SLOT_RELEASE_MEMORY_INFO: usize = 94;
const SLOT_RELEASE_SESSION: usize = 95;
const SLOT_RELEASE_VALUE: usize = 96;
const SLOT_RELEASE_TENSOR_SHAPE_INFO: usize = 99;
const SLOT_RELEASE_SESSION_OPTIONS: usize = 100;

#[repr(C)]
struct OrtApiBase {
    get_api: unsafe extern "system" fn(version: u32) -> *const *const c_void,
    get_version_string: unsafe extern "system" fn() -> *const c_char,
}

#[derive(Clone)]
pub struct OnnxRuntimeProbe {
    pub dll_path: Option<PathBuf>,
    pub ort_version: Option<String>,
    pub directml_available: bool,
    pub vision_model_ready: bool,
    pub text_model_ready: bool,
    pub tokenizer_ready: bool,
    pub ocr_model_ready: bool,
    pub active_engine: String,
    /// 保留探测阶段已加载的 DLL 句柄，避免 `probe()` 卸载后再由 `OrtRuntime::load()` 二次 `LoadLibrary`
    probed_lib: Option<Arc<Library>>,
}

impl fmt::Debug for OnnxRuntimeProbe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OnnxRuntimeProbe")
            .field("dll_path", &self.dll_path)
            .field("ort_version", &self.ort_version)
            .field("directml_available", &self.directml_available)
            .field("vision_model_ready", &self.vision_model_ready)
            .field("text_model_ready", &self.text_model_ready)
            .field("tokenizer_ready", &self.tokenizer_ready)
            .field("ocr_model_ready", &self.ocr_model_ready)
            .field("active_engine", &self.active_engine)
            .field("dll_cached", &self.probed_lib.is_some())
            .finish()
    }
}

impl OnnxRuntimeProbe {
    pub fn probed_library(&self) -> Option<Arc<Library>> {
        self.probed_lib.as_ref().map(Arc::clone)
    }

    pub fn probe(models_dir: &Path, tier: &str, requested_backend: &str) -> Self {
        let abs_models_dir = if models_dir.is_absolute() {
            models_dir.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(models_dir))
                .unwrap_or_else(|_| models_dir.to_path_buf())
        };
        let tier_dir = abs_models_dir.join(tier);
        let vision_model_ready = tier_dir.join("vision.onnx").is_file();
        let text_model_ready = tier_dir.join("text.onnx").is_file();
        let tokenizer_ready =
            tier_dir.join("tokenizer.model").is_file() || tier_dir.join("tokenizer.json").is_file();
        let ocr_dict_ready =
            tier_dir.join("ocr_dict.yml").is_file() || tier_dir.join("dict.txt").is_file();
        let ocr_model_ready = tier_dir.join("ocr_det.onnx").is_file()
            && tier_dir.join("ocr_rec.onnx").is_file()
            && ocr_dict_ready;

        // 仅允许从受控锚定绝对路径加载 onnxruntime.dll，严禁回退裸文件名 "onnxruntime.dll" 触发 CWD/PATH DLL 劫持
        let mut dll_candidates = vec![
            abs_models_dir.join("runtime").join("onnxruntime.dll"),
            tier_dir.join("onnxruntime.dll"),
        ];
        if let Some(exe_dir) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .filter(|p| p.is_absolute())
        {
            dll_candidates.push(exe_dir.join("onnxruntime.dll"));
        }

        let mut dll_path = None;
        let mut ort_version = None;
        let mut directml_available = false;
        let mut probed_lib = None;

        for cand in dll_candidates {
            if !cand.is_absolute() || !cand.is_file() {
                continue;
            }
            if let Ok(lib) = load_ort_library(&cand) {
                let ver = probe_ort_version(&lib);
                let has_dml = unsafe {
                    lib.get::<*const c_void>(b"OrtSessionOptionsAppendExecutionProvider_DML\0")
                        .is_ok()
                };
                dll_path = Some(cand);
                ort_version = ver;
                directml_available = has_dml;
                probed_lib = Some(Arc::new(lib));
                break;
            }
        }

        let active_engine = if dll_path.is_some() && (vision_model_ready || ocr_model_ready) {
            if requested_backend.eq_ignore_ascii_case("cpu") || !directml_available {
                "onnx-cpu".to_string()
            } else {
                "onnx-directml".to_string()
            }
        } else {
            "builtin-visual-fallback".to_string()
        };

        Self {
            dll_path,
            ort_version,
            directml_available,
            vision_model_ready,
            text_model_ready,
            tokenizer_ready,
            ocr_model_ready,
            active_engine,
            probed_lib,
        }
    }
}

fn probe_ort_version(lib: &Library) -> Option<String> {
    unsafe {
        let get_base: Symbol<unsafe extern "system" fn() -> *const OrtApiBase> =
            lib.get(b"OrtGetApiBase\0").ok()?;
        let base = get_base();
        if base.is_null() {
            return None;
        }
        let ver_ptr = ((*base).get_version_string)();
        if ver_ptr.is_null() {
            return None;
        }
        Some(CStr::from_ptr(ver_ptr).to_string_lossy().into_owned())
    }
}

/// 单个 ONNX 输出张量（统一转换为 `f32`）。
#[derive(Debug, Clone)]
pub struct OrtOutputTensor {
    pub name: String,
    pub shape: Vec<i64>,
    pub data: Vec<f32>,
}

/// 已加载的 ONNX Runtime 全局环境。
pub struct OrtRuntime {
    _lib: Arc<Library>,
    api: *const *const c_void,
    env: *mut c_void,
    mem_info: *mut c_void,
    allocator: *mut c_void,
    dml_append_fn: Option<unsafe extern "system" fn(*mut c_void, c_int) -> *mut c_void>,
}

fn load_ort_library(dll_path: &Path) -> Result<Library, libloading::Error> {
    #[cfg(windows)]
    {
        // Windows 强制要求绝对路径并固定搜索目录（DLL 所在目录 + 宿主程序目录 + System32），
        // 严禁回退默认 Library::new 搜索当前工作目录（CWD）与用户 PATH 造成 DLL 劫持。
        const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x0000_0100;
        const LOAD_LIBRARY_SEARCH_APPLICATION_DIR: u32 = 0x0000_0200;
        const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
        let abs = if dll_path.is_absolute() {
            dll_path.to_path_buf()
        } else if let Ok(canon) = std::fs::canonicalize(dll_path) {
            canon
        } else {
            PathBuf::new()
        };
        let win_lib = unsafe {
            libloading::os::windows::Library::load_with_flags(
                &abs,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
                    | LOAD_LIBRARY_SEARCH_APPLICATION_DIR
                    | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )?
        };
        Ok(Library::from(win_lib))
    }
    #[cfg(not(windows))]
    {
        unsafe { Library::new(dll_path) }
    }
}

impl OrtRuntime {
    pub fn load(dll_path: &Path) -> Result<Self, String> {
        Self::load_with_library(dll_path, None)
    }

    /// 复用探测阶段已加载的 `Library` 句柄初始化 ORT 运行时（若未传入则按路径加载）。
    pub fn load_with_library(
        dll_path: &Path,
        existing_lib: Option<Arc<Library>>,
    ) -> Result<Self, String> {
        let lib = match existing_lib {
            Some(l) => l,
            None => Arc::new(
                load_ort_library(dll_path)
                    .map_err(|e| format!("加载 onnxruntime.dll 失败: {e}"))?,
            ),
        };

        let api = unsafe {
            let get_base: Symbol<unsafe extern "system" fn() -> *const OrtApiBase> = lib
                .get(b"OrtGetApiBase\0")
                .map_err(|e| format!("onnxruntime.dll 缺少 OrtGetApiBase: {e}"))?;
            let base = get_base();
            if base.is_null() {
                return Err("OrtGetApiBase 返回空指针".into());
            }
            let ver_ptr = ((*base).get_version_string)();
            let ver = if ver_ptr.is_null() {
                "unknown".to_string()
            } else {
                CStr::from_ptr(ver_ptr).to_string_lossy().into_owned()
            };
            let api_ptr = ((*base).get_api)(ORT_API_VERSION_REQUESTED);
            if api_ptr.is_null() {
                return Err(format!(
                    "onnxruntime 版本过低（{ver}），需要支持 ORT API >= {ORT_API_VERSION_REQUESTED}"
                ));
            }
            api_ptr
        };

        let dml_append_fn = unsafe {
            lib.get::<unsafe extern "system" fn(*mut c_void, c_int) -> *mut c_void>(
                b"OrtSessionOptionsAppendExecutionProvider_DML\0",
            )
            .ok()
            .map(|s| *s)
        };

        let log_id = CString::new("MiaoPicWorker").unwrap();
        let mut env: *mut c_void = ptr::null_mut();
        unsafe {
            let create_env: unsafe extern "system" fn(
                c_int,
                *const c_char,
                *mut *mut c_void,
            ) -> *mut c_void = std::mem::transmute(*api.add(SLOT_CREATE_ENV));
            check_status(api, create_env(ORT_LOGGING_LEVEL_ERROR, log_id.as_ptr(), &mut env))?;
        }

        let mut mem_info: *mut c_void = ptr::null_mut();
        unsafe {
            let create_mem: unsafe extern "system" fn(
                c_int,
                c_int,
                *mut *mut c_void,
            ) -> *mut c_void = std::mem::transmute(*api.add(SLOT_CREATE_CPU_MEMORY_INFO));
            if let Err(e) = check_status(
                api,
                create_mem(ORT_ALLOCATOR_ARENA, ORT_MEM_TYPE_DEFAULT, &mut mem_info),
            ) {
                release_handle(api, SLOT_RELEASE_ENV, env);
                return Err(e);
            }
        }

        let mut allocator: *mut c_void = ptr::null_mut();
        unsafe {
            let get_alloc: unsafe extern "system" fn(*mut *mut c_void) -> *mut c_void =
                std::mem::transmute(*api.add(SLOT_GET_ALLOCATOR_DEFAULT));
            if let Err(e) = check_status(api, get_alloc(&mut allocator)) {
                release_handle(api, SLOT_RELEASE_MEMORY_INFO, mem_info);
                release_handle(api, SLOT_RELEASE_ENV, env);
                return Err(e);
            }
        }

        Ok(Self {
            _lib: lib,
            api,
            env,
            mem_info,
            allocator,
            dml_append_fn,
        })
    }

    /// 加载 ONNX 模型会话；若开启 DirectML 且创建失败则自动回退到 CPU。
    pub fn create_session(
        &self,
        model_path: &Path,
        prefer_dml: bool,
    ) -> Result<OrtSessionHandle, String> {
        if prefer_dml && self.dml_append_fn.is_some() {
            match self.create_session_inner(model_path, true) {
                Ok(s) => return Ok(s),
                Err(dml_err) => {
                    eprintln!(
                        "[miaopic-ai-worker] DirectML 加载 {} 失败，自动回退 CPU: {dml_err}",
                        model_path.display()
                    );
                }
            }
        }
        self.create_session_inner(model_path, false)
    }

    fn create_session_inner(
        &self,
        model_path: &Path,
        use_dml: bool,
    ) -> Result<OrtSessionHandle, String> {
        let mut opts: *mut c_void = ptr::null_mut();
        unsafe {
            let create_opts: unsafe extern "system" fn(*mut *mut c_void) -> *mut c_void =
                std::mem::transmute(*self.api.add(SLOT_CREATE_SESSION_OPTIONS));
            check_status(self.api, create_opts(&mut opts))?;

            let set_opt: unsafe extern "system" fn(*mut c_void, c_int) -> *mut c_void =
                std::mem::transmute(*self.api.add(SLOT_SET_GRAPH_OPT_LEVEL));
            let _ = check_status(self.api, set_opt(opts, ORT_GRAPH_OPT_ALL));

            let threads = std::thread::available_parallelism()
                .map(|n| n.get().clamp(1, 6) as c_int)
                .unwrap_or(4);
            let set_threads: unsafe extern "system" fn(*mut c_void, c_int) -> *mut c_void =
                std::mem::transmute(*self.api.add(SLOT_SET_INTRA_OP_THREADS));
            let _ = check_status(self.api, set_threads(opts, threads));

            if use_dml {
                let disable_mp: unsafe extern "system" fn(*mut c_void) -> *mut c_void =
                    std::mem::transmute(*self.api.add(SLOT_DISABLE_MEM_PATTERN));
                let _ = check_status(self.api, disable_mp(opts));

                let set_exec: unsafe extern "system" fn(*mut c_void, c_int) -> *mut c_void =
                    std::mem::transmute(*self.api.add(SLOT_SET_SESSION_EXECUTION_MODE));
                let _ = check_status(self.api, set_exec(opts, ORT_EXECUTION_MODE_SEQUENTIAL));

                if let Some(append_dml) = self.dml_append_fn {
                    if let Err(e) = check_status(self.api, append_dml(opts, 0)) {
                        release_handle(self.api, SLOT_RELEASE_SESSION_OPTIONS, opts);
                        return Err(e);
                    }
                }
            }
        }

        let mut session: *mut c_void = ptr::null_mut();
        let create_res = create_session_from_path(self.api, self.env, model_path, opts, &mut session);
        release_handle(self.api, SLOT_RELEASE_SESSION_OPTIONS, opts);
        create_res?;

        let input_names = match query_io_names(
            self.api,
            session,
            self.allocator,
            SLOT_SESSION_GET_INPUT_COUNT,
            SLOT_SESSION_GET_INPUT_NAME,
        ) {
            Ok(v) => v,
            Err(e) => {
                release_handle(self.api, SLOT_RELEASE_SESSION, session);
                return Err(e);
            }
        };
        let output_names = match query_io_names(
            self.api,
            session,
            self.allocator,
            SLOT_SESSION_GET_OUTPUT_COUNT,
            SLOT_SESSION_GET_OUTPUT_NAME,
        ) {
            Ok(v) => v,
            Err(e) => {
                release_handle(self.api, SLOT_RELEASE_SESSION, session);
                return Err(e);
            }
        };

        Ok(OrtSessionHandle {
            api: self.api,
            mem_info: self.mem_info,
            session,
            input_names,
            output_names,
            used_directml: use_dml,
        })
    }
}

impl Drop for OrtRuntime {
    fn drop(&mut self) {
        release_handle(self.api, SLOT_RELEASE_MEMORY_INFO, self.mem_info);
        release_handle(self.api, SLOT_RELEASE_ENV, self.env);
    }
}

/// 单个 ONNX 推理会话句柄（需在所属 `OrtRuntime` 释放前销毁）。
pub struct OrtSessionHandle {
    api: *const *const c_void,
    mem_info: *mut c_void,
    session: *mut c_void,
    pub input_names: Vec<String>,
    pub output_names: Vec<String>,
    pub used_directml: bool,
}

impl OrtSessionHandle {
    /// 执行单 `f32` 张量输入推理（适用于视觉编码器、OCR 检测/识别模型）。
    pub fn run_f32(
        &self,
        preferred_input: Option<&str>,
        data: &[f32],
        shape: &[i64],
    ) -> Result<Vec<OrtOutputTensor>, String> {
        let input_name = pick_input_name(&self.input_names, preferred_input)?;
        // ORT CreateTensorWithDataAsOrtValue 对输入张量严格只读，零拷贝直接借用调用方切片避免每帧 11MB 克隆
        let mut in_val: *mut c_void = ptr::null_mut();
        unsafe {
            let create_tensor: unsafe extern "system" fn(
                *const c_void,
                *mut c_void,
                usize,
                *const i64,
                usize,
                c_int,
                *mut *mut c_void,
            ) -> *mut c_void = std::mem::transmute(*self.api.add(SLOT_CREATE_TENSOR_WITH_DATA));
            check_status(
                self.api,
                create_tensor(
                    self.mem_info,
                    data.as_ptr() as *mut c_void,
                    std::mem::size_of_val(data),
                    shape.as_ptr(),
                    shape.len(),
                    ONNX_TENSOR_FLOAT,
                    &mut in_val,
                ),
            )?;
        }
        let res = self.run_single_input_value(&input_name, in_val);
        release_handle(self.api, SLOT_RELEASE_VALUE, in_val);
        res
    }

    /// 执行单 `i64` 张量输入推理（适用于文本编码器 `input_ids`）。
    pub fn run_i64(
        &self,
        preferred_input: Option<&str>,
        data: &[i64],
        shape: &[i64],
    ) -> Result<Vec<OrtOutputTensor>, String> {
        let input_name = pick_input_name(&self.input_names, preferred_input)?;
        let mut buf = data.to_vec();
        let mut in_val: *mut c_void = ptr::null_mut();
        unsafe {
            let create_tensor: unsafe extern "system" fn(
                *const c_void,
                *mut c_void,
                usize,
                *const i64,
                usize,
                c_int,
                *mut *mut c_void,
            ) -> *mut c_void = std::mem::transmute(*self.api.add(SLOT_CREATE_TENSOR_WITH_DATA));
            check_status(
                self.api,
                create_tensor(
                    self.mem_info,
                    buf.as_mut_ptr().cast(),
                    std::mem::size_of_val(buf.as_slice()),
                    shape.as_ptr(),
                    shape.len(),
                    ONNX_TENSOR_INT64,
                    &mut in_val,
                ),
            )?;
        }
        let res = self.run_single_input_value(&input_name, in_val);
        release_handle(self.api, SLOT_RELEASE_VALUE, in_val);
        drop(buf);
        res
    }

    fn run_single_input_value(
        &self,
        input_name: &str,
        in_val: *mut c_void,
    ) -> Result<Vec<OrtOutputTensor>, String> {
        if self.output_names.is_empty() {
            return Err("ONNX 模型缺少输出节点".into());
        }
        let in_c = CString::new(input_name).map_err(|_| "输入节点名含非法 NUL".to_string())?;
        let out_cs: Vec<CString> = self
            .output_names
            .iter()
            .map(|n| CString::new(n.as_str()).map_err(|_| "输出节点名含非法 NUL".to_string()))
            .collect::<Result<Vec<_>, _>>()?;

        let in_name_ptrs = [in_c.as_ptr()];
        let in_val_ptrs = [in_val as *const c_void];
        let out_name_ptrs: Vec<*const c_char> = out_cs.iter().map(|c| c.as_ptr()).collect();
        let mut out_vals: Vec<*mut c_void> = vec![ptr::null_mut(); out_name_ptrs.len()];

        unsafe {
            let run_fn: unsafe extern "system" fn(
                *mut c_void,
                *const c_void,
                *const *const c_char,
                *const *const c_void,
                usize,
                *const *const c_char,
                usize,
                *mut *mut c_void,
            ) -> *mut c_void = std::mem::transmute(*self.api.add(SLOT_RUN));

            let status = run_fn(
                self.session,
                ptr::null(),
                in_name_ptrs.as_ptr(),
                in_val_ptrs.as_ptr(),
                1,
                out_name_ptrs.as_ptr(),
                out_name_ptrs.len(),
                out_vals.as_mut_ptr(),
            );
            if let Err(e) = check_status(self.api, status) {
                for v in out_vals {
                    release_handle(self.api, SLOT_RELEASE_VALUE, v);
                }
                return Err(e);
            }
        }

        let mut tensors = Vec::with_capacity(out_vals.len());
        for (idx, val) in out_vals.iter().enumerate() {
            if val.is_null() {
                continue;
            }
            let parsed = read_tensor_f32(self.api, *val, &self.output_names[idx]);
            release_handle(self.api, SLOT_RELEASE_VALUE, *val);
            match parsed {
                Ok(t) => tensors.push(t),
                Err(e) => {
                    for rem in &out_vals[idx + 1..] {
                        release_handle(self.api, SLOT_RELEASE_VALUE, *rem);
                    }
                    return Err(e);
                }
            }
        }
        Ok(tensors)
    }
}

impl Drop for OrtSessionHandle {
    fn drop(&mut self) {
        release_handle(self.api, SLOT_RELEASE_SESSION, self.session);
    }
}

fn pick_input_name(names: &[String], preferred: Option<&str>) -> Result<String, String> {
    if let Some(pref) = preferred {
        if let Some(found) = names.iter().find(|n| n.eq_ignore_ascii_case(pref)) {
            return Ok(found.clone());
        }
    }
    names
        .first()
        .cloned()
        .ok_or_else(|| "ONNX 模型缺少输入节点".to_string())
}

fn read_tensor_f32(
    api: *const *const c_void,
    val: *mut c_void,
    name: &str,
) -> Result<OrtOutputTensor, String> {
    let mut info: *mut c_void = ptr::null_mut();
    unsafe {
        let get_info: unsafe extern "system" fn(*const c_void, *mut *mut c_void) -> *mut c_void =
            std::mem::transmute(*api.add(SLOT_GET_TENSOR_TYPE_AND_SHAPE));
        check_status(api, get_info(val, &mut info))?;
    }

    let result = (|| -> Result<OrtOutputTensor, String> {
        let mut elem_type: c_int = 0;
        let mut dim_count: usize = 0;
        unsafe {
            let get_type: unsafe extern "system" fn(*const c_void, *mut c_int) -> *mut c_void =
                std::mem::transmute(*api.add(SLOT_GET_TENSOR_ELEMENT_TYPE));
            check_status(api, get_type(info, &mut elem_type))?;

            let get_dc: unsafe extern "system" fn(*const c_void, *mut usize) -> *mut c_void =
                std::mem::transmute(*api.add(SLOT_GET_DIMENSIONS_COUNT));
            check_status(api, get_dc(info, &mut dim_count))?;
        }

        let mut dims = vec![0i64; dim_count];
        if dim_count > 0 {
            unsafe {
                let get_dims: unsafe extern "system" fn(
                    *const c_void,
                    *mut i64,
                    usize,
                ) -> *mut c_void = std::mem::transmute(*api.add(SLOT_GET_DIMENSIONS));
                check_status(api, get_dims(info, dims.as_mut_ptr(), dim_count))?;
            }
        }

        let mut total_elems: usize = 1;
        for &d in &dims {
            if d < 0 {
                return Err(format!("输出张量 {name} 包含非法负维度 {d}"));
            }
            if d == 0 {
                total_elems = 0;
                break;
            }
            total_elems = total_elems
                .checked_mul(d as usize)
                .ok_or_else(|| format!("输出张量 {name} 元素数溢出"))?;
        }

        let data = if total_elems == 0 {
            Vec::new()
        } else {
            let mut data_ptr: *mut c_void = ptr::null_mut();
            unsafe {
                let get_data: unsafe extern "system" fn(
                    *mut c_void,
                    *mut *mut c_void,
                ) -> *mut c_void = std::mem::transmute(*api.add(SLOT_GET_TENSOR_MUTABLE_DATA));
                check_status(api, get_data(val, &mut data_ptr))?;
            }
            if data_ptr.is_null() {
                return Err(format!("输出张量 {name} 数据指针为空"));
            }

            match elem_type {
                ONNX_TENSOR_FLOAT => {
                    let slice = unsafe { std::slice::from_raw_parts(data_ptr as *const f32, total_elems) };
                    slice.to_vec()
                }
                ONNX_TENSOR_FLOAT16 => {
                    let slice = unsafe { std::slice::from_raw_parts(data_ptr as *const u16, total_elems) };
                    slice.iter().map(|&h| f16_bits_to_f32(h)).collect()
                }
                other => {
                    return Err(format!("输出张量 {name} 类型不受支持（enum={other}）"));
                }
            }
        };

        Ok(OrtOutputTensor {
            name: name.to_string(),
            shape: dims,
            data,
        })
    })();

    release_handle(api, SLOT_RELEASE_TENSOR_SHAPE_INFO, info);
    result
}

fn query_io_names(
    api: *const *const c_void,
    session: *mut c_void,
    allocator: *mut c_void,
    count_slot: usize,
    name_slot: usize,
) -> Result<Vec<String>, String> {
    let mut count: usize = 0;
    unsafe {
        let get_cnt: unsafe extern "system" fn(*const c_void, *mut usize) -> *mut c_void =
            std::mem::transmute(*api.add(count_slot));
        check_status(api, get_cnt(session, &mut count))?;
    }
    let mut out = Vec::with_capacity(count);
    unsafe {
        let get_name: unsafe extern "system" fn(
            *const c_void,
            usize,
            *mut c_void,
            *mut *mut c_char,
        ) -> *mut c_void = std::mem::transmute(*api.add(name_slot));
        let alloc_free: unsafe extern "system" fn(*mut c_void, *mut c_void) -> *mut c_void =
            std::mem::transmute(*api.add(SLOT_ALLOCATOR_FREE));

        for idx in 0..count {
            let mut raw_ptr: *mut c_char = ptr::null_mut();
            check_status(api, get_name(session, idx, allocator, &mut raw_ptr))?;
            if !raw_ptr.is_null() {
                let s = CStr::from_ptr(raw_ptr).to_string_lossy().into_owned();
                let _ = check_status(api, alloc_free(allocator, raw_ptr.cast()));
                out.push(s);
            }
        }
    }
    Ok(out)
}

#[cfg(windows)]
fn create_session_from_path(
    api: *const *const c_void,
    env: *const c_void,
    model_path: &Path,
    opts: *const c_void,
    out_session: &mut *mut c_void,
) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = model_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let create_sess: unsafe extern "system" fn(
            *const c_void,
            *const u16,
            *const c_void,
            *mut *mut c_void,
        ) -> *mut c_void = std::mem::transmute(*api.add(SLOT_CREATE_SESSION));
        check_status(api, create_sess(env, wide.as_ptr(), opts, out_session))
    }
}

#[cfg(not(windows))]
fn create_session_from_path(
    api: *const *const c_void,
    env: *const c_void,
    model_path: &Path,
    opts: *const c_void,
    out_session: &mut *mut c_void,
) -> Result<(), String> {
    let c_path = CString::new(model_path.to_string_lossy().as_bytes())
        .map_err(|_| "模型路径包含非法字符".to_string())?;
    unsafe {
        let create_sess: unsafe extern "system" fn(
            *const c_void,
            *const c_char,
            *const c_void,
            *mut *mut c_void,
        ) -> *mut c_void = std::mem::transmute(*api.add(SLOT_CREATE_SESSION));
        check_status(api, create_sess(env, c_path.as_ptr(), opts, out_session))
    }
}

fn check_status(api: *const *const c_void, status: *mut c_void) -> Result<(), String> {
    if status.is_null() {
        return Ok(());
    }
    let msg = unsafe {
        let get_msg: unsafe extern "system" fn(*const c_void) -> *const c_char =
            std::mem::transmute(*api.add(SLOT_GET_ERROR_MESSAGE));
        let ptr = get_msg(status);
        if ptr.is_null() {
            "ONNX Runtime 未知错误".to_string()
        } else {
            CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    };
    release_handle(api, SLOT_RELEASE_STATUS, status);
    Err(msg)
}

fn release_handle(api: *const *const c_void, slot: usize, handle: *mut c_void) {
    if api.is_null() || handle.is_null() {
        return;
    }
    unsafe {
        let rel: unsafe extern "system" fn(*mut c_void) = std::mem::transmute(*api.add(slot));
        rel(handle);
    }
}

/// IEEE 754 binary16 -> binary32 转换（纯 Rust 零依赖）。
pub fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let frac = (bits & 0x03FF) as u32;
    let out = if exp == 0 {
        if frac == 0 {
            sign
        } else {
            let mut f = frac;
            let mut e = 127 - 14;
            while (f & 0x0400) == 0 {
                f <<= 1;
                e -= 1;
            }
            f &= 0x03FF;
            sign | (e << 23) | (f << 13)
        }
    } else if exp == 31 {
        sign | 0x7F80_0000 | (frac << 13)
    } else {
        sign | ((exp + (127 - 15)) << 23) | (frac << 13)
    };
    f32::from_bits(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_ignores_untrusted_cwd_dll_when_models_dir_has_no_runtime() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("miaopic_ort_probe_test_{nonce}"));
        let empty_models = dir.join("models");
        let fake_cwd = dir.join("cwd");
        std::fs::create_dir_all(&empty_models).unwrap();
        std::fs::create_dir_all(&fake_cwd).unwrap();
        std::fs::write(fake_cwd.join("onnxruntime.dll"), b"MZ_untrusted_cwd_dll").unwrap();

        let probe = OnnxRuntimeProbe::probe(&empty_models, "lite", "auto");
        // 不得回退拼接裸相对路径 PathBuf::from("onnxruntime.dll")
        assert!(
            probe
                .dll_path
                .as_ref()
                .is_none_or(|p| p.is_absolute() && !p.starts_with(&fake_cwd))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
