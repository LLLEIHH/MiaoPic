//! `media.exportImage` 宿主 RPC 薄包装：权限/只读校验后委托 [`crate::media::convert::convert_single_image`]。

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::db::pool;
use crate::media::convert::{
    convert_single_image, paths_refer_to_same_file, ConvertSingleParams,
};

use super::protocol::{RpcRequest, RpcResponse, RPC_ERR_INVALID_PARAMS, RPC_ERR_READ_ONLY};
use super::rpc_dispatch::{miao_err_to_rpc, parse_params, require_perm, run_rpc, HostRpcContext};
use super::rpc_handlers::resolve_media_source;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportImageParams {
    #[serde(default)]
    asset_id: Option<String>,
    #[serde(default)]
    source_path: Option<String>,
    output_path: String,
    #[serde(default = "default_export_format")]
    format: String,
    #[serde(default = "default_export_quality")]
    quality: u8,
    #[serde(default)]
    lossless: bool,
    #[serde(default)]
    max_edge: u32,
    #[serde(default = "default_true")]
    hdr_to_sdr: bool,
    #[serde(default = "default_tone_map")]
    tone_map: String,
    #[serde(default)]
    exposure_ev: f32,
    #[serde(default)]
    background_hex: Option<String>,
    #[serde(default)]
    overwrite_original: bool,
    #[serde(default)]
    overwrite_confirmed: bool,
    #[serde(default)]
    color_space: String,
    #[serde(default = "default_true")]
    strip_metadata: bool,
    #[serde(default)]
    rotate_degrees: i32,
}

fn default_export_format() -> String { "webp".to_string() }
fn default_export_quality() -> u8 { 88 }
fn default_true() -> bool { true }
fn default_tone_map() -> String { "auto".to_string() }

pub(super) fn handle_media_export_image(ctx: &HostRpcContext<'_>, req: &RpcRequest) -> RpcResponse {
    run_rpc(req.id, || {
        require_perm(ctx, req.id, "media:process")?;
        require_perm(ctx, req.id, "fs:write")?;
        let p: ExportImageParams = parse_params(req)?;

        // 覆盖原图确认必须同时经宿主侧核验（ctx.overwrite_confirmed），禁止插件进程自报伪造
        let host_overwrite_confirmed = ctx.overwrite_confirmed && p.overwrite_confirmed;

        if p.overwrite_original {
            if ctx.read_only {
                return Err(RpcResponse::err(req.id, RPC_ERR_READ_ONLY, "当前素材库处于只读模式，禁止覆盖原图"));
            }
            if p.asset_id.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                require_perm(ctx, req.id, "library:write")?;
            }
        }

        let src_path = resolve_media_source(ctx, req.id, p.asset_id.as_deref(), p.source_path.as_deref())?;
        let output_path = resolve_export_path(Path::new(p.output_path.trim()))
            .map_err(|msg| RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, msg))?;

        // 禁止绕过 overwriteOriginal/overwriteConfirmed 直接原地覆写源文件
        if !p.overwrite_original
            && (paths_refer_to_same_file(&src_path, &output_path)
                || normalize_path_for_prefix(&src_path) == normalize_path_for_prefix(&output_path))
        {
            return Err(RpcResponse::err(
                req.id,
                RPC_ERR_INVALID_PARAMS,
                "非覆盖模式下输出路径不得指向源文件，如需覆盖请传 overwriteOriginal=true 且经宿主完成用户二次确认",
            ));
        }

        // 数据库与素材库根目录写保护：禁止覆写 library.db(-wal/-shm) 与同级 .miaopic-lock，且任何修改库内原图均受只读与 library:write 门控
        if let Some(db_path) = ctx.db_path {
            if is_db_or_sidecar_file(&output_path, db_path) {
                return Err(RpcResponse::err(req.id, RPC_ERR_INVALID_PARAMS, "禁止向素材库数据库或锁文件写入导出图像"));
            }
            let roots = list_library_root_paths(db_path);
            let output_in_library = is_path_within_any_root(&output_path, &roots);
            let touches_existing_library_asset =
                (output_in_library && output_path.exists())
                    || (p.overwrite_original && is_path_within_any_root(&src_path, &roots));
            if output_in_library || touches_existing_library_asset {
                if ctx.read_only {
                    return Err(RpcResponse::err(req.id, RPC_ERR_READ_ONLY, "当前素材库处于只读模式，禁止向库目录写入或修改原图文件"));
                }
                require_perm(ctx, req.id, "library:write")?;
                if !touches_existing_library_asset {
                    return Err(RpcResponse::err(
                        req.id,
                        RPC_ERR_INVALID_PARAMS,
                        "禁止通过导出在素材库根目录内新建未追踪文件，请导出至库外路径",
                    ));
                }
                if !(p.overwrite_original && host_overwrite_confirmed) {
                    return Err(RpcResponse::err(
                        req.id,
                        RPC_ERR_INVALID_PARAMS,
                        "覆盖素材库内已有文件必须声明 overwriteOriginal=true 且经宿主完成用户二次确认",
                    ));
                }
            }
        }

        if p.overwrite_original && !host_overwrite_confirmed {
            return Err(RpcResponse::err(
                req.id,
                RPC_ERR_INVALID_PARAMS,
                "覆盖原图属于不可撤销操作，必须先经宿主完成用户二次确认（overwriteConfirmed=true）",
            ));
        }

        let req_single = ConvertSingleParams {
            src_path,
            output_path,
            asset_id: p.asset_id,
            format: p.format,
            quality: p.quality,
            lossless: p.lossless,
            max_edge: p.max_edge,
            hdr_to_sdr: p.hdr_to_sdr,
            tone_map: p.tone_map,
            exposure_ev: p.exposure_ev,
            background_hex: p.background_hex,
            overwrite_original: p.overwrite_original,
            overwrite_confirmed: host_overwrite_confirmed,
            color_space: p.color_space,
            strip_metadata: p.strip_metadata,
            rotate_degrees: p.rotate_degrees,
        };
        let res = convert_single_image(&req_single, ctx.db_path, ctx.read_only)
            .map_err(|e| miao_err_to_rpc(req.id, e))?;
        if res.mutated_library {
            ctx.mutated_library.set(true);
        }
        Ok(res)
    })
}

fn resolve_export_path(raw: &Path) -> Result<PathBuf, String> {
    use std::path::Component;
    if raw.as_os_str().is_empty() {
        return Err("outputPath 不能为空".into());
    }
    if raw.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("outputPath 禁止包含 `..` 路径穿越段".into());
    }
    let abs = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("获取当前工作目录失败: {e}"))?
            .join(raw)
    };
    let resolved = if abs.exists() {
        std::fs::canonicalize(&abs).map_err(|e| format!("规范化输出路径失败: {e}"))?
    } else {
        // 对尚不存在的目标文件或嵌套子目录，向上定位最深已存在祖先执行真实符号链接规范化
        let mut existing = abs.as_path();
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        while !existing.exists() {
            let Some(name) = existing.file_name() else {
                return Err(format!("outputPath 祖先目录无效: {}", abs.display()));
            };
            tail.push(name.to_os_string());
            let Some(parent) = existing.parent() else {
                return Err(format!("outputPath 祖先目录无效: {}", abs.display()));
            };
            existing = parent;
        }
        let mut base = std::fs::canonicalize(existing)
            .map_err(|e| format!("规范化输出祖先目录失败: {e}"))?;
        for seg in tail.into_iter().rev() {
            base.push(seg);
        }
        base
    };
    Ok(strip_win_verbatim_prefix(resolved))
}

#[cfg(windows)]
fn strip_win_verbatim_prefix(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\").filter(|r| r.len() < 248) {
        return PathBuf::from(rest);
    }
    p
}

#[cfg(not(windows))]
fn strip_win_verbatim_prefix(p: PathBuf) -> PathBuf {
    p
}

fn is_db_or_sidecar_file(target: &Path, db_path: &Path) -> bool {
    let target_norm = normalize_path_for_prefix(target);
    let base = db_path.to_string_lossy();
    if ["", "-wal", "-shm"].iter().any(|suf| {
        let cand = PathBuf::from(format!("{base}{suf}"));
        paths_refer_to_same_file(target, &cand)
            || (!target_norm.is_empty() && target_norm == normalize_path_for_prefix(&cand))
    }) {
        return true;
    }
    if let Some(parent) = db_path.parent() {
        let lock_path = parent.join(".miaopic-lock");
        if paths_refer_to_same_file(target, &lock_path)
            || (!target_norm.is_empty() && target_norm == normalize_path_for_prefix(&lock_path))
        {
            return true;
        }
    }
    false
}

fn list_library_root_paths(db_path: &Path) -> Vec<PathBuf> {
    pool::with_ro(db_path, |db| {
        let mut stmt = db.conn().prepare_cached("SELECT root_path FROM library_roots")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.flatten().map(PathBuf::from).collect())
    })
    .unwrap_or_default()
}

fn canonicalize_deepest_ancestor(p: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(p) {
        return c;
    }
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    };
    if let Ok(c) = std::fs::canonicalize(&abs) {
        return c;
    }
    let mut existing = abs.as_path();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            return abs;
        };
        tail.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            return abs;
        };
        existing = parent;
    }
    let mut resolved = std::fs::canonicalize(existing).unwrap_or_else(|_| existing.to_path_buf());
    for seg in tail.into_iter().rev() {
        resolved.push(seg);
    }
    resolved
}

fn normalize_path_for_prefix(p: &Path) -> String {
    let resolved = canonicalize_deepest_ancestor(p);
    let s = resolved.to_string_lossy().replace('\\', "/");
    let trimmed = s.strip_prefix("//?/").unwrap_or(&s).trim_end_matches('/');
    if cfg!(windows) { trimmed.to_ascii_lowercase() } else { trimmed.to_string() }
}

fn is_path_within_any_root(path: &Path, roots: &[PathBuf]) -> bool {
    let p_norm = normalize_path_for_prefix(path);
    roots.iter().any(|r| {
        let r_norm = normalize_path_for_prefix(r);
        !r_norm.is_empty()
            && (p_norm == r_norm
                || (p_norm.len() > r_norm.len()
                    && p_norm.starts_with(&r_norm)
                    && p_norm.as_bytes().get(r_norm.len()) == Some(&b'/')))
    })
}
