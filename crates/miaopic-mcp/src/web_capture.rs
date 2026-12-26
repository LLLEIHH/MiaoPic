//! 浏览器扩展本机 HTTP 采集处理器（`GET /ingest/ping` + `GET/POST /ingest/folders` + `POST /ingest/web-capture`，E4）。
//!
//! 安全边界：
//! 1. 仅使用独立签发的 `ingest_token`（与高权 MCP Token 严格隔离，仅限入库与目录写权限）；
//! 2. 若携带 `Origin`，仅放行 `chrome-extension://`、`edge-extension://`、`moz-extension://` 或回环地址；
//! 3. 只读素材库硬拦截返回 403，绝不覆盖任何已有原图。

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, ToSocketAddrs};
use std::path::PathBuf;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};

use miaopic_ai::http::{send_request_public_pinned, HttpRequest, PinnedPublicTarget};
use miaopic_core::agent_tools::MutationNotice;
use miaopic_core::db::ai_meta::{self, AssetAiMetadata, LoraRef, ProvenanceType};
use miaopic_core::db::asset_detail::{self, AssetMetaPatch};
use miaopic_core::db::folders;
use miaopic_core::db::indexed_fs;
use miaopic_core::db::migrate::now_ms;
use miaopic_core::db::pool;
use miaopic_core::db::roots::{self, RootMode};
use miaopic_core::db::taxonomy::TaxonomyGuard;
use miaopic_core::error::{MiaoError, MiaoResult};
use miaopic_core::import::clipboard::{
    attach_existing_asset_to_folder, commit_prepared_clipboard_asset, precheck_clipboard_target,
    prepare_clipboard_media, write_clipboard_file_to_disk, ClipboardImportOutcome,
};
use miaopic_core::ingest_meta;

use crate::protocol::{McpRuntimeState, MCP_SERVER_VERSION};

const MAX_REMOTE_IMAGE_BYTES: usize = 20 * 1024 * 1024;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebCaptureAiMeta {
    #[serde(default)]
    pub generator: String,
    #[serde(default)]
    pub positive_prompt: String,
    #[serde(default)]
    pub negative_prompt: String,
    #[serde(default)]
    pub seed: String,
    #[serde(default)]
    pub sampler: String,
    #[serde(default)]
    pub steps: Option<i64>,
    #[serde(default)]
    pub cfg_scale: Option<f64>,
    #[serde(default)]
    pub base_model: String,
    #[serde(default)]
    pub loras: Vec<LoraRef>,
    #[serde(default)]
    pub provenance_type: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateFolderPayload {
    pub name: String,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub reuse_if_exists: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebCapturePayload {
    #[serde(default)]
    pub image_base64: Option<String>,
    #[serde(default)]
    pub image_url: Option<String>,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub target_folder_id: Option<String>,
    #[serde(default)]
    pub target_folder_ids: Vec<String>,
    #[serde(default)]
    pub quiet: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub ai_metadata: Option<WebCaptureAiMeta>,
}

/// 校验 `/ingest/*` 的 `Origin` 头（仅允许合法浏览器扩展或严格本机回环源；拒绝 `null` 与前缀绕过）。
pub fn is_allowed_ingest_origin(origin: &str) -> bool {
    let o = origin.trim();
    if o.is_empty() || o.eq_ignore_ascii_case("null") || o.contains('\r') || o.contains('\n') {
        return false;
    }
    let lower = o.to_ascii_lowercase();
    for prefix in ["chrome-extension://", "edge-extension://", "moz-extension://"] {
        if let Some(ext_id) = lower.strip_prefix(prefix) {
            return !ext_id.is_empty()
                && !ext_id.contains('/')
                && !ext_id.contains('@')
                && !ext_id.contains(char::is_whitespace);
        }
    }
    crate::http_server::is_loopback_origin(o)
}

/// 归一化桌面端主题快照为前端安全 JSON（兼容空字符串默认值）。
fn build_theme_json(ui: &miaopic_core::agent_tools::UiContextSnapshot) -> Value {
    let raw_mode = ui.theme_mode.trim().to_ascii_lowercase();
    let mode = match raw_mode.as_str() {
        "dark" => "dark",
        "system" => "system",
        _ => "light",
    };
    let raw_accent = ui.accent_preset.trim().to_ascii_lowercase();
    let accent = match raw_accent.as_str() {
        "cobalt" => "cobalt",
        "emerald" => "emerald",
        "mono" => "mono",
        _ => "orange",
    };
    let is_dark = if mode == "dark" {
        true
    } else if raw_mode.is_empty() || mode == "system" {
        ui.is_dark_theme
    } else {
        false
    };
    json!({
        "themeMode": mode,
        "isDark": is_dark,
        "accentPreset": accent,
    })
}

/// 构造 `GET /ingest/ping` 响应（不暴露敏感路径或令牌；可选反映当前携带的 Ingest Token 是否有效）。
pub fn build_ping_response(state: &McpRuntimeState, paired: bool) -> Value {
    let snap = state.snapshot();
    let ui = state.ui_context.read().clone();
    let theme = build_theme_json(&ui);
    let auto_pair_supported = state.pair_hook.read().is_some();
    json!({
        "ok": true,
        "service": "miaopic-ingest",
        "version": MCP_SERVER_VERSION,
        "desktopOnline": ui.desktop_online,
        "libraryOpen": snap.db_path.is_some(),
        "libraryName": ui.library_name.unwrap_or_default(),
        "readOnly": snap.read_only,
        "paired": paired,
        "autoPairSupported": auto_pair_supported,
        "theme": theme,
    })
}

fn folder_to_json(f: &folders::Folder, asset_count: i64) -> Value {
    json!({
        "id": f.id,
        "parentId": f.parent_id,
        "name": f.name,
        "path": f.path,
        "sortOrder": f.sort_order,
        "color": f.color,
        "icon": f.icon,
        "assetCount": asset_count,
    })
}

/// 执行 `GET /ingest/folders`：返回当前素材库完整文件夹树及直属非回收站素材数。
pub fn handle_list_folders(state: &McpRuntimeState) -> MiaoResult<Value> {
    let snap = state.snapshot();
    let Some(db_path) = snap.db_path else {
        return Err(MiaoError::InvalidArgs("桌面端当前未打开任何素材库".into()));
    };
    let ui = state.ui_context.read().clone();
    let folder_list = pool::with_ro(&db_path, |db| {
        let mut all = folders::list_all(db.conn())?;
        all.sort_by(|a, b| a.sort_order.cmp(&b.sort_order).then_with(|| a.created_at.cmp(&b.created_at)));
        let mut counts: HashMap<String, i64> = HashMap::new();
        {
            let mut stmt = db.conn().prepare(
                "SELECT af.folder_id, COUNT(*)
                 FROM asset_folders af
                 JOIN assets a ON a.id = af.asset_id
                 WHERE a.is_trashed = 0
                 GROUP BY af.folder_id",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let fid: String = row.get(0)?;
                let cnt: i64 = row.get(1)?;
                counts.insert(fid, cnt);
            }
        }
        let mut out = Vec::with_capacity(all.len());
        for f in &all {
            let count = counts.get(&f.id).copied().unwrap_or(0);
            out.push(folder_to_json(f, count));
        }
        Ok(out)
    })?;

    let theme = build_theme_json(&ui);
    Ok(json!({
        "ok": true,
        "libraryOpen": true,
        "libraryName": ui.library_name.unwrap_or_default(),
        "readOnly": snap.read_only,
        "folders": folder_list,
        "theme": theme,
    }))
}

/// 执行 `POST /ingest/folders`：新建根级/同级/子级文件夹，支持按名称复用已有目录并通知桌面端刷新。
pub fn handle_create_folder(
    state: &McpRuntimeState,
    payload: CreateFolderPayload,
) -> MiaoResult<Value> {
    let snap = state.snapshot();
    if snap.read_only {
        return Err(MiaoError::InvalidArgs("只读素材库禁止浏览器扩展写入".into()));
    }
    let Some(db_path) = snap.db_path else {
        return Err(MiaoError::InvalidArgs("桌面端当前未打开任何素材库".into()));
    };

    let clean_name = payload.name.trim();
    if clean_name.is_empty() {
        return Err(MiaoError::InvalidArgs("文件夹名称不得为空".into()));
    }
    if clean_name.contains('/') || clean_name.contains('\\') {
        return Err(MiaoError::InvalidArgs("文件夹名称不得包含路径分隔符".into()));
    }
    let parent_id = payload
        .parent_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if payload.reuse_if_exists {
        let target_lower = clean_name.to_lowercase();
        let existing = pool::with_ro(&db_path, |db| {
            let mut siblings = folders::list_children(db.conn(), parent_id)?;
            siblings.sort_by(|a, b| a.sort_order.cmp(&b.sort_order).then_with(|| a.created_at.cmp(&b.created_at)));
            if let Some(found) = siblings.into_iter().find(|f| f.name.trim().to_lowercase() == target_lower) {
                let count = folders::asset_count(db.conn(), &found.id)?;
                return Ok(Some(folder_to_json(&found, count)));
            }
            Ok(None)
        })?;
        if let Some(folder) = existing {
            return Ok(json!({
                "ok": true,
                "created": false,
                "folder": folder,
            }));
        }
    }

    let created = pool::with_rw(&db_path, |db| {
        let f = folders::create(db.conn(), parent_id, clean_name)?;
        let _ = indexed_fs::sync_folder_create_disk(db.conn(), &db_path, &f.id);
        Ok(f)
    })?;

    if let Some(hook) = state.mutation_hook.read().as_ref() {
        hook(&MutationNotice {
            batch_id: String::new(),
            scopes: vec!["folders".into()],
            board_id: None,
            asset_ids: vec![],
        });
    }

    Ok(json!({
        "ok": true,
        "created": true,
        "folder": folder_to_json(&created, 0),
    }))
}

fn collect_target_folder_ids(payload: &WebCapturePayload) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |raw: &str| {
        let s = raw.trim();
        if !s.is_empty() && !out.iter().any(|existing: &String| existing == s) {
            out.push(s.to_string());
        }
    };
    if let Some(fid) = payload.target_folder_id.as_deref() {
        push_unique(fid);
    }
    for fid in &payload.target_folder_ids {
        push_unique(fid);
    }
    out
}

/// 执行 `POST /ingest/web-capture`：解码/拉取图片 → 安全入库 → 合并 AI 元数据与来源 → 触发 UI 刷新。
pub fn handle_web_capture(state: &McpRuntimeState, payload: WebCapturePayload) -> MiaoResult<Value> {
    let snap = state.snapshot();
    if snap.read_only {
        return Err(MiaoError::InvalidArgs("只读素材库禁止浏览器扩展写入".into()));
    }
    let Some(db_path) = snap.db_path.clone() else {
        return Err(MiaoError::InvalidArgs("桌面端当前未打开任何素材库".into()));
    };
    let write_guard = state.make_write_guard(&snap);

    let bytes = resolve_image_bytes(&payload)?;
    write_guard(None)?;
    let file_name = payload
        .file_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| derive_file_name(&payload, &bytes));
    let folder_ids = collect_target_folder_ids(&payload);

    // Stage 1（完全零 DB 锁）：解码位图、计算 BLAKE3、8 色主色调与 64-bit dHash
    let prep = prepare_clipboard_media(&bytes, Some(&file_name))?;

    // Stage 2（短 RO 预检）：定位在线根目录并检查去重/路径占用
    let (primary_root, root_path, precheck) = pool::with_ro(&db_path, |db| {
        let all = roots::list(db.conn())?;
        let primary = all
            .into_iter()
            .find(|r| !r.is_offline)
            .ok_or_else(|| MiaoError::VolumeOffline("当前素材库没有可用的在线根目录".into()))?;
        let rp = PathBuf::from(&primary.root_path);
        let is_idx = primary.mode == RootMode::Indexed;
        let pre = precheck_clipboard_target(
            db.conn(),
            &primary.id,
            &rp,
            is_idx,
            folder_ids.first().map(String::as_str),
            &prep,
        )?;
        Ok((primary, rp, pre))
    })?;

    let (outcome, parsed_full) = if let Some((dup_id, _dup_abs, dup_hash)) = precheck.existing_dup {
        if !folder_ids.is_empty() {
            write_guard(None)?;
            pool::with_rw(&db_path, |db| {
                for fid in &folder_ids {
                    attach_existing_asset_to_folder(db.conn(), &dup_id, fid, prep.now_ms)?;
                }
                Ok(())
            })?;
        }
        let parsed = ingest_meta::inspect_bytes_metadata(
            &dup_id,
            &bytes,
            prep.analysis.meta.format.ext(),
            &dup_hash,
        );
        (
            ClipboardImportOutcome {
                asset_id: dup_id,
                root_id: primary_root.id,
                file_name: prep.final_name,
                width: prep.analysis.meta.width,
                height: prep.analysis.meta.height,
                duplicate: true,
            },
            parsed,
        )
    } else {
        // Stage 3（完全零 DB 锁）：落盘原图文件并预解析嵌入 EXIF/AI 元数据与 FTS 分词
        write_guard(None)?;
        let asset_id = miaopic_core::db::ids::new_id();
        let written = write_clipboard_file_to_disk(
            &root_path,
            precheck.indexed_target_dir.as_deref(),
            precheck.managed_rel_occupied,
            &asset_id,
            &prep,
            &bytes,
        )?;

        if let Err(e) = write_guard(None) {
            if let Some(ref p) = written.cleanup_path {
                let _ = std::fs::remove_file(p);
            }
            return Err(e);
        }

        // Stage 4（极短 RW 事务）：仅写元数据行；若提交失败则回滚清理新建磁盘文件
        let commit_res = pool::with_rw(&db_path, |db| {
            let out = commit_prepared_clipboard_asset(
                db.conn(),
                &primary_root.id,
                &asset_id,
                folder_ids.first().map(String::as_str),
                &prep,
                &written,
                bytes.len(),
            )?;
            if folder_ids.len() > 1 {
                for fid in &folder_ids[1..] {
                    folders::assign_assets(db.conn(), fid, std::slice::from_ref(&out.asset_id))?;
                }
            }
            Ok(out)
        });
        let out = match commit_res {
            Ok(o) => o,
            Err(e) => {
                if let Some(ref p) = written.cleanup_path {
                    let _ = std::fs::remove_file(p);
                }
                return Err(e);
            }
        };
        let parsed = if out.duplicate {
            if let Some(ref p) = written.cleanup_path {
                let _ = std::fs::remove_file(p);
            }
            ingest_meta::inspect_bytes_metadata(
                &out.asset_id,
                &bytes,
                &prep.resolved_ext,
                &prep.hash,
            )
        } else {
            written.parsed_meta
        };
        (out, parsed)
    };
    let mut merged_ai = parsed_full
        .as_ref()
        .map(|p| p.ai.clone())
        .unwrap_or_else(|| AssetAiMetadata {
            asset_id: outcome.asset_id.clone(),
            ..Default::default()
        });
    let parsed_exif = parsed_full.map(|p| p.exif);
    merged_ai.asset_id = outcome.asset_id.clone();

    if let Some(ext_ai) = &payload.ai_metadata {
        if !ext_ai.generator.trim().is_empty() {
            merged_ai.generator = ext_ai.generator.trim().to_string();
        }
        if !ext_ai.positive_prompt.trim().is_empty() {
            merged_ai.positive_prompt = ext_ai.positive_prompt.trim().to_string();
        }
        if !ext_ai.negative_prompt.trim().is_empty() {
            merged_ai.negative_prompt = ext_ai.negative_prompt.trim().to_string();
        }
        if !ext_ai.seed.trim().is_empty() {
            merged_ai.seed = ext_ai.seed.trim().to_string();
        }
        if !ext_ai.sampler.trim().is_empty() {
            merged_ai.sampler = ext_ai.sampler.trim().to_string();
        }
        if ext_ai.steps.is_some() {
            merged_ai.steps = ext_ai.steps;
        }
        if ext_ai.cfg_scale.is_some() {
            merged_ai.cfg_scale = ext_ai.cfg_scale;
        }
        if !ext_ai.base_model.trim().is_empty() {
            merged_ai.base_model = ext_ai.base_model.trim().to_string();
        }
        if !ext_ai.loras.is_empty() {
            merged_ai.loras = ext_ai.loras.clone();
        }
        if let Some(pt) = ext_ai.provenance_type.as_deref() {
            if let Ok(parsed) = ProvenanceType::parse(pt) {
                merged_ai.provenance_type = parsed;
            }
        }
    }

    let has_ai_hint = !merged_ai.generator.is_empty()
        || !merged_ai.positive_prompt.is_empty()
        || !merged_ai.base_model.is_empty();
    if merged_ai.provenance_type == ProvenanceType::Unknown {
        merged_ai.provenance_type = if has_ai_hint {
            ProvenanceType::AiGenerated
        } else {
            ProvenanceType::ReferenceOnly
        };
    }
    merged_ai.updated_at = now_ms();

    let source_url = payload
        .source_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let note = payload
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    write_guard(None)?;
    let (applied_tags, queued_suggested) = pool::with_rw(&db_path, |db| {
        // 浏览器扩展用户手选/规则标签尊重词表规范（别名自动归一；若开启受控词表且不认识则入建议池）
        let mut add_tags = Vec::new();
        let mut suggested = Vec::new();
        if !payload.tags.is_empty() {
            let guard = TaxonomyGuard::load(db.conn())?;
            let eval = guard.filter_tags(&payload.tags);
            add_tags = eval.allowed;
            if !eval.blocked.is_empty() {
                suggested = eval.blocked.iter().map(|b| b.name.clone()).collect();
                let _ = miaopic_core::db::proposals::record_suggested_tags(
                    db.conn(),
                    &outcome.asset_id,
                    &eval.blocked,
                );
            }
        }

        if source_url.is_some() || note.is_some() || !add_tags.is_empty() {
            let patch = AssetMetaPatch {
                source_url: source_url.clone(),
                note: note.clone(),
                add_tags: add_tags.clone(),
                ..Default::default()
            };
            asset_detail::update_meta(db.conn_mut(), std::slice::from_ref(&outcome.asset_id), &patch)?;
        }

        ai_meta::upsert_ai_metadata(db.conn(), &merged_ai, true)?;
        if let Some(ref exif) = parsed_exif {
            let _ = miaopic_core::db::exif_meta::upsert_exif_metadata(db.conn(), exif);
        }
        Ok((add_tags, suggested))
    })?;

    if let Some(hook) = state.mutation_hook.read().as_ref() {
        let mut scopes = vec!["assets".into(), "tags".into()];
        if !payload.quiet {
            scopes.push("web_capture".into());
        }
        hook(&MutationNotice {
            batch_id: String::new(),
            scopes,
            board_id: None,
            asset_ids: vec![outcome.asset_id.clone()],
        });
    }

    Ok(json!({
        "ok": true,
        "assetId": outcome.asset_id,
        "fileName": outcome.file_name,
        "width": outcome.width,
        "height": outcome.height,
        "duplicate": outcome.duplicate,
        "provenanceType": merged_ai.provenance_type.as_str(),
        "generator": merged_ai.generator,
        "appliedTags": applied_tags,
        "suggestedTagsQueued": queued_suggested,
    }))
}

fn is_blocked_ipv4(ip: Ipv4Addr) -> bool {
    miaopic_ai::http::is_blocked_ipv4(ip)
}

fn is_blocked_ipv6(ip: Ipv6Addr) -> bool {
    miaopic_ai::http::is_blocked_ipv6(ip)
}

/// 严格校验远程采集图片 URL 并返回已通过校验的首个公网目标 IP 与原始 `Host` 头（禁止访问本机回环、私网、云元数据 IP 及 DNS Rebinding）。
pub(crate) fn validate_and_resolve_public_image_url(
    raw_url: &str,
) -> MiaoResult<PinnedPublicTarget> {
    let trimmed = raw_url.trim();
    let (https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(MiaoError::InvalidArgs("imageUrl 仅允许 http:// 或 https:// 协议".into()));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(MiaoError::InvalidArgs("imageUrl 主机格式非法".into()));
    }
    let (host, port, is_v6_literal) = if authority.starts_with('[') {
        let Some(end) = authority.find(']') else {
            return Err(MiaoError::InvalidArgs("imageUrl IPv6 主机缺少闭合括号".into()));
        };
        let h = &authority[1..end];
        let tail = &authority[end + 1..];
        let p = if let Some(ps) = tail.strip_prefix(':') {
            ps.parse::<u16>().map_err(|_| MiaoError::InvalidArgs("imageUrl 端口非法".into()))?
        } else if tail.is_empty() {
            if https { 443 } else { 80 }
        } else {
            return Err(MiaoError::InvalidArgs("imageUrl 主机格式非法".into()));
        };
        (h, p, true)
    } else if let Some((h, ps)) = authority.rsplit_once(':') {
        let p = ps.parse::<u16>().map_err(|_| MiaoError::InvalidArgs("imageUrl 端口非法".into()))?;
        (h, p, false)
    } else {
        (authority, if https { 443 } else { 80 }, false)
    };
    if port == 0 {
        return Err(MiaoError::InvalidArgs("imageUrl 端口非法".into()));
    }

    let host_low = host.trim_end_matches('.').to_ascii_lowercase();
    if host_low.is_empty()
        || host_low == "localhost"
        || host_low.ends_with(".localhost")
        || host_low.ends_with(".local")
        || host_low.ends_with(".internal")
    {
        return Err(MiaoError::InvalidArgs("SSRF 防护：禁止从本机或内网域名拉取图片".into()));
    }

    let default_port = if https { 443 } else { 80 };
    let host_for_hdr = if is_v6_literal {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    let host_header = if port == default_port {
        host_for_hdr
    } else {
        format!("{host_for_hdr}:{port}")
    };

    if let Ok(ip) = host_low.parse::<IpAddr>() {
        let blocked = match ip {
            IpAddr::V4(v4) => is_blocked_ipv4(v4),
            IpAddr::V6(v6) => is_blocked_ipv6(v6),
        };
        if blocked {
            return Err(MiaoError::InvalidArgs("SSRF 防护：禁止从回环、私网或元数据 IP 拉取图片".into()));
        }
        return Ok(PinnedPublicTarget {
            connect_ip: ip,
            host_header,
        });
    }

    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| MiaoError::IoPermission(format!("解析远程图片域名失败: {e}")))?
        .collect();
    if addrs.is_empty() {
        return Err(MiaoError::IoPermission("远程图片域名未解析到有效地址".into()));
    }
    for sock in &addrs {
        let blocked = match sock.ip() {
            IpAddr::V4(v4) => is_blocked_ipv4(v4),
            IpAddr::V6(v6) => is_blocked_ipv6(v6),
        };
        if blocked {
            return Err(MiaoError::InvalidArgs(
                "SSRF 防护：目标域名解析到回环或内网地址，已拦截".into(),
            ));
        }
    }
    let chosen_ip = addrs
        .iter()
        .find(|s| s.is_ipv4())
        .or_else(|| addrs.first())
        .map(|s| s.ip())
        .ok_or_else(|| MiaoError::IoPermission("远程图片域名未解析到有效地址".into()))?;

    Ok(PinnedPublicTarget {
        connect_ip: chosen_ip,
        host_header,
    })
}

/// 严格校验远程采集图片 URL：禁止访问本机回环、私网、云元数据 IP 及非法主机名（防 SSRF）。
pub(crate) fn validate_public_image_url(raw_url: &str) -> MiaoResult<()> {
    validate_and_resolve_public_image_url(raw_url).map(|_| ())
}

fn resolve_image_bytes(payload: &WebCapturePayload) -> MiaoResult<Vec<u8>> {
    if let Some(b64_raw) = payload.image_base64.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        // 兼容 data:image/png;base64,... 与纯 base64
        let stripped = match b64_raw.split_once(";base64,") {
            Some((_, rest)) => rest,
            None => b64_raw,
        };
        let bytes = if stripped.bytes().any(|b| b.is_ascii_whitespace()) {
            let cleaned: Vec<u8> = stripped
                .bytes()
                .filter(|b| !b.is_ascii_whitespace())
                .collect();
            BASE64.decode(&cleaned)
        } else {
            BASE64.decode(stripped.as_bytes())
        }
        .map_err(|e| MiaoError::InvalidArgs(format!("imageBase64 解码失败: {e}")))?;
        if bytes.is_empty() {
            return Err(MiaoError::InvalidArgs("imageBase64 图像数据为空".into()));
        }
        return Ok(bytes);
    }

    if let Some(url) = payload.image_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let resp = send_request_public_pinned(
            &HttpRequest {
                method: "GET".into(),
                url: url.to_string(),
                headers: vec![("Accept".into(), "image/*,*/*;q=0.8".into())],
                body: None,
                timeout_ms: 15_000,
            },
            3,
            MAX_REMOTE_IMAGE_BYTES,
            validate_and_resolve_public_image_url,
        )?;
        if !(200..300).contains(&resp.status) {
            return Err(MiaoError::IoPermission(format!(
                "拉取远程图片失败 HTTP {}",
                resp.status
            )));
        }
        if resp.body.is_empty() {
            return Err(MiaoError::InvalidArgs("远程图片响应为空".into()));
        }
        if resp.body.len() > MAX_REMOTE_IMAGE_BYTES {
            return Err(MiaoError::InvalidArgs("远程图片超过 20MB 采集上限".into()));
        }
        return Ok(resp.body);
    }

    Err(MiaoError::InvalidArgs(
        "必须提供 imageBase64 或 imageUrl 之一".into(),
    ))
}

fn derive_file_name(payload: &WebCapturePayload, bytes: &[u8]) -> String {
    let ext = if bytes.starts_with(b"\x89PNG") {
        "png"
    } else if bytes.starts_with(b"RIFF") && bytes.len() > 12 && &bytes[8..12] == b"WEBP" {
        "webp"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "jpg"
    } else {
        "png"
    };
    let prefix = payload
        .ai_metadata
        .as_ref()
        .map(|m| m.generator.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("web_capture");
    format!("{prefix}_{}.{ext}", now_ms())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::Arc;

    use miaopic_core::db::ai_audit::ActionSource;
    use miaopic_core::db::roots::NewLibraryRoot;
    use miaopic_core::db::{migrate, Db, OpenMode};
    use tempfile::TempDir;

    use crate::http_server::McpHttpServerHandle;

    #[test]
    fn ingest_origin_allows_extensions_and_blocks_random_web() {
        assert!(is_allowed_ingest_origin("chrome-extension://abcdefghijklmnop"));
        assert!(is_allowed_ingest_origin("edge-extension://1234567890"));
        assert!(is_allowed_ingest_origin("moz-extension://12345678-1234-1234-1234-123456789abc"));
        assert!(is_allowed_ingest_origin("http://127.0.0.1:47821"));
        assert!(!is_allowed_ingest_origin("https://evil.example.com"));
        assert!(!is_allowed_ingest_origin("http://midjourney.com"));
    }

    #[test]
    fn validate_public_image_url_blocks_transition_ipv6_ssrf_vectors() {
        for bad in [
            "http://[2002:7f00:0001::1]/internal.png",
            "http://[2002:a9fe:a9fe::1]/meta.png",
            "http://[64:ff9b::a9fe:a9fe]/latest/meta-data",
            "http://[64:ff9b:1::1]/a.png",
            "http://[::ffff:0:127.0.0.1]/a.png",
            "http://[2001::1]/a.png",
            "http://[::127.0.0.1]/a.png",
        ] {
            assert!(validate_public_image_url(bad).is_err(), "must reject {bad}");
        }
        let ok = validate_and_resolve_public_image_url("https://[2606:4700:4700::1111]:8443/a.png")
            .unwrap();
        assert_eq!(ok.host_header, "[2606:4700:4700::1111]:8443");
    }

    #[test]
    fn http_ingest_folders_supports_list_create_reuse_and_auth() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("folders.db");
        let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        roots::create(
            db.conn(),
            NewLibraryRoot {
                name: "目录库",
                root_path: &tmp.path().to_string_lossy().replace('\\', "/"),
                volume_id: None,
                mode: RootMode::Managed,
            },
        )
        .unwrap();
        drop(db);

        let notices = Arc::new(parking_lot::Mutex::new(Vec::<Vec<String>>::new()));
        let notices_cb = Arc::clone(&notices);
        let state = Arc::new(McpRuntimeState::new(ActionSource::McpHttp));
        state.set_library(Some(db_path.clone()), false);
        state.set_ingest_token(Some("mp_ing_folders_tok".into()));
        state.set_mutation_hook(Some(Arc::new(move |n| {
            notices_cb.lock().push(n.scopes.clone());
        })));

        let mut srv = McpHttpServerHandle::start(
            0,
            "mp_mcp_high_priv_999".into(),
            Arc::clone(&state),
            None,
        )
        .unwrap();
        let port = srv.port();

        // 1. Reject MCP high-privilege token on GET /ingest/folders
        let bad_get = send_raw_http(
            port,
            "GET /ingest/folders HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: moz-extension://ext-1\r\nAuthorization: Bearer mp_mcp_high_priv_999\r\nConnection: close\r\n\r\n",
        );
        assert!(bad_get.starts_with("HTTP/1.1 401"), "{bad_get}");

        // 2. Create root folder
        let create_body = serde_json::to_string(&json!({
            "name": "灵感画板",
            "reuseIfExists": true
        }))
        .unwrap();
        let create_resp = send_raw_http(
            port,
            &format!(
                "POST /ingest/folders HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: moz-extension://ext-1\r\nAuthorization: Bearer mp_ing_folders_tok\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                create_body.len(),
                create_body
            ),
        );
        assert!(create_resp.starts_with("HTTP/1.1 200 OK"), "{create_resp}");
        assert!(create_resp.contains("Access-Control-Allow-Origin: moz-extension://ext-1"));
        let created_json: Value = serde_json::from_str(create_resp.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(created_json["created"], true);
        let root_id = created_json["folder"]["id"].as_str().unwrap().to_string();

        // 3. Reuse existing folder (case-insensitive)
        let reuse_body = serde_json::to_string(&json!({
            "name": " 灵感画板 ",
            "reuseIfExists": true
        }))
        .unwrap();
        let reuse_resp = send_raw_http(
            port,
            &format!(
                "POST /ingest/folders HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: edge-extension://ext-2\r\nAuthorization: Bearer mp_ing_folders_tok\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                reuse_body.len(),
                reuse_body
            ),
        );
        assert!(reuse_resp.starts_with("HTTP/1.1 200 OK"), "{reuse_resp}");
        let reused_json: Value = serde_json::from_str(reuse_resp.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(reused_json["created"], false);
        assert_eq!(reused_json["folder"]["id"], root_id);

        // 4. Create duplicate without reuseIfExists creates a new folder
        let dup_body = serde_json::to_string(&json!({
            "name": "灵感画板",
            "reuseIfExists": false
        }))
        .unwrap();
        let dup_resp = send_raw_http(
            port,
            &format!(
                "POST /ingest/folders HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: chrome-extension://ext-3\r\nAuthorization: Bearer mp_ing_folders_tok\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                dup_body.len(),
                dup_body
            ),
        );
        assert!(dup_resp.starts_with("HTTP/1.1 200 OK"), "{dup_resp}");
        let dup_json: Value = serde_json::from_str(dup_resp.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(dup_json["created"], true);
        let second_id = dup_json["folder"]["id"].as_str().unwrap().to_string();
        assert_ne!(second_id, root_id);

        // 5. Create child folder
        let child_body = serde_json::to_string(&json!({
            "name": "角色参考",
            "parentId": root_id,
        }))
        .unwrap();
        let child_resp = send_raw_http(
            port,
            &format!(
                "POST /ingest/folders HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: chrome-extension://ext-3\r\nAuthorization: Bearer mp_ing_folders_tok\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                child_body.len(),
                child_body
            ),
        );
        assert!(child_resp.starts_with("HTTP/1.1 200 OK"), "{child_resp}");
        let child_json: Value = serde_json::from_str(child_resp.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        let child_id = child_json["folder"]["id"].as_str().unwrap().to_string();
        assert_eq!(child_json["folder"]["parentId"], root_id);

        // 6. Invalid folder name returns 400
        let bad_name_body = serde_json::to_string(&json!({ "name": "a/b" })).unwrap();
        let bad_name_resp = send_raw_http(
            port,
            &format!(
                "POST /ingest/folders HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer mp_ing_folders_tok\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                bad_name_body.len(),
                bad_name_body
            ),
        );
        assert!(bad_name_resp.starts_with("HTTP/1.1 400"), "{bad_name_resp}");

        // 7. Capture image into multiple folders with quiet=true (and verify dedup assigns extra folders)
        let png = tiny_png();
        let cap_body = serde_json::to_string(&json!({
            "imageBase64": format!("data:image/webp;base64,{}", BASE64.encode(&png)),
            "fileName": "multi_folder.webp",
            "targetFolderIds": [root_id, child_id],
            "quiet": true,
        }))
        .unwrap();
        let cap_resp = send_raw_http(
            port,
            &format!(
                "POST /ingest/web-capture HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer mp_ing_folders_tok\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                cap_body.len(),
                cap_body
            ),
        );
        assert!(cap_resp.starts_with("HTTP/1.1 200 OK"), "{cap_resp}");
        let last_scopes = notices.lock().last().cloned().unwrap();
        assert!(!last_scopes.contains(&"web_capture".to_string()), "quiet capture must omit web_capture scope: {last_scopes:?}");

        // Dedup capture assigning a third folder
        let cap_dup_body = serde_json::to_string(&json!({
            "imageBase64": format!("data:image/webp;base64,{}", BASE64.encode(&png)),
            "fileName": "multi_folder.webp",
            "targetFolderIds": [root_id, second_id],
            "quiet": true,
        }))
        .unwrap();
        let cap_dup_resp = send_raw_http(
            port,
            &format!(
                "POST /ingest/web-capture HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer mp_ing_folders_tok\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                cap_dup_body.len(),
                cap_dup_body
            ),
        );
        assert!(cap_dup_resp.starts_with("HTTP/1.1 200 OK"), "{cap_dup_resp}");
        let cap_dup_json: Value = serde_json::from_str(cap_dup_resp.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(cap_dup_json["duplicate"], true);

        // 8. List folders reflects hierarchy and assetCount
        let list_resp = send_raw_http(
            port,
            "GET /ingest/folders HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: chrome-extension://ext-3\r\nAuthorization: Bearer mp_ing_folders_tok\r\nConnection: close\r\n\r\n",
        );
        assert!(list_resp.starts_with("HTTP/1.1 200 OK"), "{list_resp}");
        let list_json: Value = serde_json::from_str(list_resp.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        let list = list_json["folders"].as_array().unwrap();
        assert_eq!(list.len(), 3);
        for item in list {
            assert_eq!(item["assetCount"], 1, "folder should hold 1 asset: {item}");
        }

        // 9. Read-only library returns 403
        state.set_library(Some(db_path.clone()), true);
        let ro_resp = send_raw_http(
            port,
            &format!(
                "POST /ingest/folders HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer mp_ing_folders_tok\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                child_body.len(),
                child_body
            ),
        );
        assert!(ro_resp.starts_with("HTTP/1.1 403"), "{ro_resp}");

        srv.stop();
    }

    #[test]
    fn http_web_capture_enforces_ingest_token_and_imports_asset_with_ai_meta() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("cap.db");
        let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        roots::create(
            db.conn(),
            NewLibraryRoot {
                name: "采集库",
                root_path: &tmp.path().to_string_lossy().replace('\\', "/"),
                volume_id: None,
                mode: RootMode::Managed,
            },
        )
        .unwrap();
        // 允许自由标签以便验证采集打标
        miaopic_core::db::taxonomy::set_allow_ai_free_tags(db.conn(), true).unwrap();
        drop(db);

        let state = Arc::new(McpRuntimeState::new(ActionSource::McpHttp));
        state.set_library(Some(db_path.clone()), false);
        state.set_ingest_token(Some("mp_ing_test_token_123".into()));

        let mut srv = McpHttpServerHandle::start(
            0,
            "mp_mcp_high_priv_999".into(),
            Arc::clone(&state),
            None,
        )
        .unwrap();
        let port = srv.port();

        // 1. Ping should work with chrome-extension origin
        let ping_resp = send_raw_http(
            port,
            "GET /ingest/ping HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: chrome-extension://abc\r\nConnection: close\r\n\r\n",
        );
        assert!(ping_resp.starts_with("HTTP/1.1 200 OK"), "{ping_resp}");
        assert!(ping_resp.contains("Access-Control-Allow-Origin: chrome-extension://abc"));

        // 2. Using MCP token on /ingest/web-capture must be rejected with 401
        let png = tiny_png();
        let body = serde_json::to_string(&json!({
            "imageBase64": format!("data:image/png;base64,{}", BASE64.encode(&png)),
            "fileName": "mj_sample.png",
            "sourceUrl": "https://www.midjourney.com/jobs/demo-1",
            "tags": ["赛博参考"],
            "aiMetadata": {
                "generator": "midjourney",
                "positivePrompt": "neon samurai in rain --v 6.1",
                "seed": "778899",
                "baseModel": "v6.1"
            }
        }))
        .unwrap();

        let bad_req = format!(
            "POST /ingest/web-capture HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: chrome-extension://abc\r\nAuthorization: Bearer mp_mcp_high_priv_999\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let bad_resp = send_raw_http(port, &bad_req);
        assert!(bad_resp.starts_with("HTTP/1.1 401"), "{bad_resp}");

        // 3. Valid ingest token + chrome-extension origin succeeds
        let ok_req = format!(
            "POST /ingest/web-capture HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: chrome-extension://abc\r\nAuthorization: Bearer mp_ing_test_token_123\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let ok_resp = send_raw_http(port, &ok_req);
        assert!(ok_resp.starts_with("HTTP/1.1 200 OK"), "{ok_resp}");
        let json_body: Value = serde_json::from_str(ok_resp.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        let aid = json_body["assetId"].as_str().unwrap();

        let db = Db::open(&db_path, OpenMode::ReadOnly).unwrap();
        let ai = ai_meta::get_ai_metadata(db.conn(), aid).unwrap().unwrap();
        assert_eq!(ai.generator, "midjourney");
        assert_eq!(ai.base_model, "v6.1");
        assert_eq!(ai.provenance_type, ProvenanceType::AiGenerated);
        let det = asset_detail::asset_detail(db.conn(), aid).unwrap().unwrap();
        assert_eq!(det.source_url, "https://www.midjourney.com/jobs/demo-1");
        assert!(det.tags.iter().any(|t| t.name == "赛博参考"));

        srv.stop();
    }

    fn send_raw_http(port: u16, req: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    fn tiny_png() -> Vec<u8> {
        let img = miaopic_core::media::DecodedImage {
            width: 4,
            height: 4,
            rgba: [90, 150, 220, 255].repeat(16),
            has_alpha: false,
        };
        miaopic_core::media::resize::encode_webp(&img, 80)
    }

    #[test]
    fn ingest_ping_and_folders_expose_desktop_theme() {
        let tmp = TempDir::new().unwrap();
        let db_path = tmp.path().join("theme.db");
        let mut db = Db::open(&db_path, OpenMode::ReadWrite).unwrap();
        migrate(db.conn_mut()).unwrap();
        drop(db);

        let state = Arc::new(McpRuntimeState::new(ActionSource::McpHttp));
        state.set_library(Some(db_path), false);
        state.set_ingest_token(Some("mp_ing_theme_tok".into()));

        // Default theme: light / orange / isDark=false
        let ping_default = build_ping_response(&state, false);
        assert_eq!(
            ping_default["theme"],
            json!({ "themeMode": "light", "isDark": false, "accentPreset": "orange" })
        );
        let folders_default = handle_list_folders(&state).unwrap();
        assert_eq!(
            folders_default["theme"],
            json!({ "themeMode": "light", "isDark": false, "accentPreset": "orange" })
        );

        // Updated dark / cobalt theme
        state.set_ui_context(miaopic_core::agent_tools::UiContextSnapshot {
            desktop_online: true,
            theme_mode: "dark".into(),
            is_dark_theme: true,
            accent_preset: "cobalt".into(),
            ..Default::default()
        });
        assert_eq!(
            build_ping_response(&state, true)["theme"],
            json!({ "themeMode": "dark", "isDark": true, "accentPreset": "cobalt" })
        );
        assert_eq!(
            handle_list_folders(&state).unwrap()["theme"],
            json!({ "themeMode": "dark", "isDark": true, "accentPreset": "cobalt" })
        );

        // System / emerald with resolved dark=true
        state.set_ui_context(miaopic_core::agent_tools::UiContextSnapshot {
            desktop_online: true,
            theme_mode: "system".into(),
            is_dark_theme: true,
            accent_preset: "emerald".into(),
            ..Default::default()
        });
        assert_eq!(
            build_ping_response(&state, true)["theme"],
            json!({ "themeMode": "system", "isDark": true, "accentPreset": "emerald" })
        );
        assert_eq!(
            handle_list_folders(&state).unwrap()["theme"],
            json!({ "themeMode": "system", "isDark": true, "accentPreset": "emerald" })
        );
    }

    #[test]
    fn validate_public_image_url_blocks_loopback_private_and_ipv4_mapped_ssrf() {
        for blocked in [
            "http://127.0.0.1:8080/secret.png",
            "http://localhost/internal.png",
            "http://169.254.169.254/latest/meta-data/",
            "http://10.0.0.1/lan.png",
            "http://192.168.1.5/nas.png",
            "http://172.16.0.9/corp.png",
            "http://[::1]:8080/a.png",
            "http://[::ffff:127.0.0.1]/a.png",
            "http://[::ffff:169.254.169.254]/a.png",
            "file:///C:/Windows/win.ini",
        ] {
            assert!(
                validate_public_image_url(blocked).is_err(),
                "SSRF URL must be blocked: {blocked}"
            );
        }
    }
}
