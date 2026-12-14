"""MiaoPic v3 Official Python Plugin SDK (zero dependencies, Python 3.8+, stdio NDJSON JSON-RPC 2.0)."""

from __future__ import annotations

import json
import math
import os
import sys
from dataclasses import dataclass, field
from typing import Any, Callable, Dict, List, Optional, Sequence, TextIO, Union

JSONRPC_VERSION = "2.0"
RPC_ERR_PARSE = -32700
RPC_ERR_INVALID_REQUEST = -32600
RPC_ERR_METHOD_NOT_FOUND = -32601
RPC_ERR_INVALID_PARAMS = -32602
RPC_ERR_INTERNAL = -32603
RPC_ERR_PERMISSION_DENIED = -32003
RPC_ERR_READ_ONLY = -32004
RPC_ERR_CANCELLED = -32005
RPC_ERR_NOT_FOUND = -32006
RPC_ERR_IO = -32007


class HostRpcError(Exception):
    """Error returned by the MiaoPic host over JSON-RPC."""

    def __init__(self, code: int, message: str) -> None:
        super().__init__(f"Host RPC Error ({code}): {message}")
        self.code = code
        self.message = message


@dataclass
class MetaEntry:
    """Single key-value entry stored in `plugin_asset_meta`."""

    meta_key: str
    meta_value: str
    num_value: Optional[float] = None

    @classmethod
    def text(cls, key: str, value: str) -> "MetaEntry":
        return cls(meta_key=key, meta_value=str(value), num_value=None)

    @classmethod
    def number(cls, key: str, value: float, label: Optional[str] = None) -> "MetaEntry":
        finite = value if math.isfinite(value) else None
        text_val = label if label is not None else (f"{value:g}" if finite is not None else str(value))
        return cls(meta_key=key, meta_value=text_val, num_value=finite)

    def to_rpc_dict(self) -> Dict[str, Any]:
        return {"metaKey": self.meta_key, "metaValue": self.meta_value, "numValue": self.num_value}


@dataclass
class ActionOutcome:
    """Standard return object for plugin action handlers."""

    ok: bool = True
    summary: str = ""
    details: Dict[str, Any] = field(default_factory=dict)
    refresh_inspector_flag: bool = False
    refresh_library_flag: bool = False
    toast_tone: Optional[str] = None

    @classmethod
    def ok(cls, summary: str, details: Optional[Dict[str, Any]] = None) -> "ActionOutcome":
        return cls(ok=True, summary=summary, details=details or {})

    @classmethod
    def warn(cls, summary: str, details: Optional[Dict[str, Any]] = None) -> "ActionOutcome":
        return cls(ok=True, summary=summary, details=details or {}, toast_tone="warning")

    @classmethod
    def info(cls, summary: str, details: Optional[Dict[str, Any]] = None) -> "ActionOutcome":
        return cls(ok=True, summary=summary, details=details or {}, toast_tone="info")

    def refresh_inspector(self, flag: bool = True) -> "ActionOutcome":
        self.refresh_inspector_flag = flag
        return self

    def refresh_library(self, flag: bool = True) -> "ActionOutcome":
        self.refresh_library_flag = flag
        return self

    def with_details(self, details: Dict[str, Any]) -> "ActionOutcome":
        self.details = details
        return self

    def with_tone(self, tone: str) -> "ActionOutcome":
        self.toast_tone = tone
        return self

    def to_rpc_dict(self) -> Dict[str, Any]:
        out: Dict[str, Any] = {
            "ok": self.ok, "summary": self.summary, "details": self.details,
            "refreshInspector": self.refresh_inspector_flag, "refreshLibrary": self.refresh_library_flag,
        }
        if self.toast_tone:
            out["toastTone"] = self.toast_tone
        return out


def _opt(base: Optional[Dict[str, Any]] = None, **opts: Any) -> Dict[str, Any]:
    out = dict(base) if base else {}
    out.update({k: v for k, v in opts.items() if v is not None})
    return out


class HostClient:
    """Strongly-typed bidirectional stdio JSON-RPC 2.0 client to MiaoPic Host."""

    def __init__(self, reader: TextIO, writer: TextIO) -> None:
        self._reader, self._writer, self._next_id = reader, writer, 100

    def _write_frame(self, payload: Dict[str, Any]) -> None:
        self._writer.write(json.dumps(payload, ensure_ascii=False, separators=(",", ":"), allow_nan=False) + "\n")
        self._writer.flush()

    def _write_error(self, req_id: Any, code: int, message: str) -> None:
        self._write_frame({"jsonrpc": JSONRPC_VERSION, "id": req_id, "error": {"code": code, "message": message}})

    def call(self, method: str, params: Optional[Dict[str, Any]] = None) -> Any:
        req_id = self._next_id
        self._next_id += 1
        self._write_frame({"jsonrpc": JSONRPC_VERSION, "id": req_id, "method": method, "params": params or {}})
        raw = self._reader.readline()
        if not raw:
            raise HostRpcError(RPC_ERR_INTERNAL, "宿主管道在等待响应时提前关闭")
        resp = json.loads(raw.strip())
        if resp.get("id") != req_id:
            raise HostRpcError(RPC_ERR_INTERNAL, f"宿主响应 id 不匹配: expected {req_id}, got {resp.get('id')}")
        if resp.get("error") is not None:
            err = resp["error"]
            raise HostRpcError(int(err.get("code", RPC_ERR_INTERNAL)), str(err.get("message", "")))
        return resp.get("result")

    def notify(self, method: str, params: Optional[Dict[str, Any]] = None) -> None:
        self._write_frame({"jsonrpc": JSONRPC_VERSION, "method": method, "params": params or {}})

    def _call_list(self, method: str, params: Optional[Dict[str, Any]] = None) -> List[Dict[str, Any]]:
        res = self.call(method, params)
        return list(res) if isinstance(res, list) else []

    def _call_field(self, method: str, params: Dict[str, Any], key: str, cast: type, default: Any) -> Any:
        res = self.call(method, params)
        return cast(res.get(key, default)) if isinstance(res, dict) else default

    def host_info(self) -> Dict[str, Any]: return self.call("host.info")
    def list_folders(self) -> List[Dict[str, Any]]: return self._call_list("library.listFolders")
    def list_tags(self) -> List[Dict[str, Any]]: return self._call_list("library.listTags")
    def kv_list(self) -> List[Dict[str, Any]]: return self._call_list("kv.list")

    def report_progress(self, message: str, percent: Optional[float] = None) -> None:
        params: Dict[str, Any] = {"message": message}
        if percent is not None and math.isfinite(float(percent)):
            params["percent"] = max(0.0, min(100.0, float(percent)))
        self.notify("host.progress", params)

    def log(self, level: str, message: str) -> None:
        self.notify("host.log", {"level": level, "message": message})

    def get_asset_details(self, asset_ids: Sequence[str]) -> List[Dict[str, Any]]:
        return self._call_list("library.getAssetDetails", {"assetIds": list(asset_ids)}) if asset_ids else []

    def query_assets(
        self, *, query_text: Optional[str] = None, folder_id: Optional[str] = None,
        tag_ids: Optional[Sequence[str]] = None, min_rating: Optional[int] = None,
        limit: int = 100, offset: int = 0,
    ) -> Dict[str, Any]:
        return self.call("library.queryAssets", _opt(
            {"limit": limit, "offset": offset},
            queryText=query_text or None, folderId=folder_id or None,
            tagIds=list(tag_ids) if tag_ids else None, minRating=min_rating,
        ))

    def update_asset_meta(
        self, asset_ids: Sequence[str], *, rating: Optional[int] = None, note: Optional[str] = None,
        source_url: Optional[str] = None, add_tags: Optional[Sequence[str]] = None,
        remove_tags: Optional[Sequence[str]] = None,
    ) -> int:
        return self._call_field("library.updateAssetMeta", _opt(
            {"assetIds": list(asset_ids)},
            rating=rating, note=note, sourceUrl=source_url,
            addTags=list(add_tags) if add_tags else None, removeTags=list(remove_tags) if remove_tags else None,
        ), "updated", int, 0)

    def assign_folders(self, asset_ids: Sequence[str], folder_ids: Sequence[str], mode: str = "add") -> int:
        return self._call_field(
            "library.assignFolders",
            {"assetIds": list(asset_ids), "folderIds": list(folder_ids), "mode": mode},
            "affected", int, 0,
        )

    def create_folder(self, name: str, parent_id: Optional[str] = None) -> Dict[str, Any]:
        return self.call("library.createFolder", _opt({"name": name}, parentId=parent_id or None))

    def set_asset_meta(self, asset_id: str, entries: Sequence[Union[MetaEntry, Dict[str, Any]]]) -> int:
        payload = [e.to_rpc_dict() if isinstance(e, MetaEntry) else e for e in entries]
        return self._call_field("meta.setAssetMeta", {"assetId": asset_id, "entries": payload}, "written", int, 0)

    def list_asset_meta(self, asset_id: str) -> List[Dict[str, Any]]:
        return self._call_list("meta.listAssetMeta", {"assetId": asset_id})

    def delete_asset_meta(self, asset_id: str, meta_keys: Optional[Sequence[str]] = None) -> int:
        params = _opt({"assetId": asset_id}, metaKeys=list(meta_keys) if meta_keys is not None else None)
        return self._call_field("meta.deleteAssetMeta", params, "deleted", int, 0)

    def kv_get(self, key: str, default: Any = None) -> Any:
        val = self.call("kv.get", {"key": key})
        return default if val is None else val

    def kv_set(self, key: str, value: Any) -> bool:
        return self._call_field("kv.set", {"key": key, "value": value}, "ok", bool, True)

    def kv_delete(self, key: str) -> bool:
        return self._call_field("kv.delete", {"key": key}, "deleted", bool, False)

    def media_probe(self, *, asset_id: Optional[str] = None, source_path: Optional[str] = None) -> Dict[str, Any]:
        return self.call("media.probe", _opt(assetId=asset_id or None, sourcePath=source_path or None))

    def media_extract_colors(self, *, asset_id: Optional[str] = None, source_path: Optional[str] = None) -> List[Dict[str, Any]]:
        return self._call_list("media.extractColors", _opt(assetId=asset_id or None, sourcePath=source_path or None))

    def media_export_image(
        self, output_path: str, *, asset_id: Optional[str] = None, source_path: Optional[str] = None,
        format: str = "webp", quality: int = 88, lossless: bool = False, max_edge: int = 0,
        hdr_to_sdr: bool = True, tone_map: str = "auto", exposure_ev: float = 0.0,
        background_hex: Optional[str] = None, overwrite_original: bool = False, overwrite_confirmed: bool = False,
        color_space: str = "", strip_metadata: bool = True, rotate_degrees: int = 0,
    ) -> Dict[str, Any]:
        return self.call("media.exportImage", _opt(
            {
                "outputPath": output_path, "format": format, "quality": quality, "lossless": lossless,
                "maxEdge": max_edge, "hdrToSdr": hdr_to_sdr, "toneMap": tone_map,
                "exposureEv": exposure_ev, "overwriteOriginal": overwrite_original,
                "overwriteConfirmed": overwrite_confirmed,
                "colorSpace": color_space, "stripMetadata": strip_metadata, "rotateDegrees": rotate_degrees,
            },
            assetId=asset_id or None, sourcePath=source_path or None, backgroundHex=background_hex or None,
        ))

    # --- apiVersion 1.1: AI / Board / Annotation / SmartFolder Host RPC ---
    def ai_capabilities(self) -> Dict[str, Any]:
        return self.call("ai.capabilities", {})

    def ai_complete(
        self, prompt: str, *, slot: str = "vlm", system_prompt: Optional[str] = None,
        asset_ids: Optional[Sequence[str]] = None,
    ) -> Dict[str, Any]:
        return self.call("ai.complete", _opt(
            {"prompt": prompt, "slot": slot},
            systemPrompt=system_prompt or None,
            assetIds=list(asset_ids) if asset_ids else None,
        ))

    def board_list(self, folder_id: Optional[str] = None) -> Dict[str, Any]:
        return self.call("board.list", _opt(folderId=folder_id or None))

    def board_get(self, board_id: str) -> Dict[str, Any]:
        return self.call("board.get", {"boardId": board_id})

    def board_create(self, name: str, *, folder_id: Optional[str] = None, bg_style: str = "dots") -> Dict[str, Any]:
        return self.call("board.create", _opt({"name": name, "bgStyle": bg_style}, folderId=folder_id or None))

    def board_mutate_nodes(self, board_id: str, upserts: Sequence[Dict[str, Any]], delete_ids: Optional[Sequence[str]] = None) -> Dict[str, Any]:
        return self.call("board.mutateNodes", _opt({"boardId": board_id, "upserts": list(upserts)}, deleteIds=list(delete_ids) if delete_ids else None))

    def annotation_list(self, asset_id: str) -> Dict[str, Any]:
        return self.call("annotation.list", {"assetId": asset_id})

    def annotation_add(self, asset_id: str, pins: Sequence[Dict[str, Any]]) -> Dict[str, Any]:
        return self.call("annotation.add", {"assetId": asset_id, "pins": list(pins)})

    def smart_folder_list(self) -> Dict[str, Any]:
        return self.call("smartFolder.list", {})

    def smart_folder_upsert(self, name: str, query_text: str, folder_id: Optional[str] = None) -> Dict[str, Any]:
        return self.call("smartFolder.upsert", _opt({"name": name, "queryText": query_text}, id=folder_id or None))


@dataclass
class ActionContext:
    """Context passed to each registered action handler."""

    plugin_id: str
    action_id: str
    asset_ids: List[str]
    placement: Optional[str]
    current_folder_id: Optional[str]
    settings: Dict[str, Any]
    options: Dict[str, Any]
    host: HostClient

    @property
    def plugin_dir(self) -> str: return os.environ.get("MIAOPIC_PLUGIN_DIR", os.getcwd())
    @property
    def data_dir(self) -> Optional[str]: return os.environ.get("MIAOPIC_PLUGIN_DATA_DIR")
    @property
    def read_only(self) -> bool: return os.environ.get("MIAOPIC_READ_ONLY") == "1"
    def setting(self, key: str, default: Any = None) -> Any: return self.settings.get(key, default)


ActionHandler = Callable[[ActionContext], Union[ActionOutcome, Dict[str, Any], str]]


class MiaoPlugin:
    """Ergonomic MiaoPic v3 Python plugin router."""

    def __init__(self) -> None:
        self._handlers: Dict[str, ActionHandler] = {}
        self._fallback: Optional[ActionHandler] = None

    def action(self, action_id: str) -> Callable[[ActionHandler], ActionHandler]:
        def decorator(fn: ActionHandler) -> ActionHandler:
            self._handlers[action_id] = fn
            return fn
        return decorator

    def default_action(self, fn: ActionHandler) -> ActionHandler:
        self._fallback = fn
        return fn

    def run(self, reader: Optional[TextIO] = None, writer: Optional[TextIO] = None) -> None:
        if reader is None:
            if hasattr(sys.stdin, "reconfigure"):
                sys.stdin.reconfigure(encoding="utf-8")
            reader = sys.stdin
        if writer is None:
            if hasattr(sys.stdout, "reconfigure"):
                sys.stdout.reconfigure(encoding="utf-8")
            writer = sys.stdout

        client = HostClient(reader, writer)
        raw = reader.readline()
        if not raw:
            return
        try:
            req = json.loads(raw.strip())
        except Exception as exc:
            sys.stderr.write(f"解析宿主 JSON-RPC 请求失败: {exc}\n")
            sys.exit(2)

        req_id, method = req.get("id", 1), req.get("method", "")
        if method != "action.run":
            client._write_error(req_id, RPC_ERR_METHOD_NOT_FOUND, f"不支持的方法: {method}")
            return

        params = req.get("params") or {}
        action_id = str(params.get("actionId", ""))
        handler = self._handlers.get(action_id) or self._fallback
        if handler is None:
            client._write_error(req_id, RPC_ERR_METHOD_NOT_FOUND, f"未注册动作: {action_id}")
            return

        ctx = ActionContext(
            plugin_id=str(params.get("pluginId", os.environ.get("MIAOPIC_PLUGIN_ID", ""))),
            action_id=action_id,
            asset_ids=[str(a) for a in (params.get("assetIds") or [])],
            placement=params.get("placement"),
            current_folder_id=params.get("currentFolderId"),
            settings=params.get("settings") if isinstance(params.get("settings"), dict) else {},
            options=params.get("options") if isinstance(params.get("options"), dict) else {},
            host=client,
        )
        try:
            res = handler(ctx)
            payload = (
                res.to_rpc_dict() if isinstance(res, ActionOutcome)
                else ActionOutcome.ok(res).to_rpc_dict() if isinstance(res, str)
                else res if isinstance(res, dict)
                else ActionOutcome.ok("动作执行完成").to_rpc_dict()
            )
            client._write_frame({"jsonrpc": JSONRPC_VERSION, "id": req_id, "result": payload})
        except HostRpcError as rpc_err:
            client._write_error(req_id, rpc_err.code, rpc_err.message)
        except Exception as exc:
            client._write_error(req_id, -32000, str(exc))
