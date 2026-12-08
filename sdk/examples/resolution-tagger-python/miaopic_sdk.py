"""
MiaoPic v3 Official Python Plugin SDK (zero external dependencies, Python 3.8+).

Sidecar stdio NDJSON JSON-RPC 2.0 SDK for writing MiaoPic plugins in Python.
Copy this single file alongside your plugin's `plugin.py`, or add `v3/sdk/python`
to `sys.path`.

Quickstart:
    from miaopic_sdk import MiaoPlugin, ActionOutcome, MetaEntry

    plugin = MiaoPlugin()

    @plugin.action("analyze")
    def on_analyze(ctx):
        assets = ctx.host.get_asset_details(ctx.asset_ids)
        for asset in assets:
            ctx.host.set_asset_meta(asset["id"], [
                MetaEntry.text("demo.info", f"{asset['naturalWidth']}x{asset['naturalHeight']}")
            ])
        return ActionOutcome.ok(f"已处理 {len(assets)} 项素材").refresh_inspector()

    if __name__ == "__main__":
        plugin.run()
"""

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
        return {
            "metaKey": self.meta_key,
            "metaValue": self.meta_value,
            "numValue": self.num_value,
        }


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
            "ok": self.ok,
            "summary": self.summary,
            "details": self.details,
            "refreshInspector": self.refresh_inspector_flag,
            "refreshLibrary": self.refresh_library_flag,
        }
        if self.toast_tone:
            out["toastTone"] = self.toast_tone
        return out


class HostClient:
    """Strongly-typed bidirectional stdio JSON-RPC 2.0 client to MiaoPic Host."""

    def __init__(self, reader: TextIO, writer: TextIO) -> None:
        self._reader = reader
        self._writer = writer
        self._next_id = 100

    def _write_frame(self, payload: Dict[str, Any]) -> None:
        line = json.dumps(payload, ensure_ascii=False, separators=(",", ":"), allow_nan=False)
        self._writer.write(line + "\n")
        self._writer.flush()

    def call(self, method: str, params: Optional[Dict[str, Any]] = None) -> Any:
        req_id = self._next_id
        self._next_id += 1
        self._write_frame(
            {
                "jsonrpc": JSONRPC_VERSION,
                "id": req_id,
                "method": method,
                "params": params if params is not None else {},
            }
        )
        raw = self._reader.readline()
        if not raw:
            raise HostRpcError(RPC_ERR_INTERNAL, "宿主管道在等待响应时提前关闭")
        resp = json.loads(raw.strip())
        if resp.get("id") != req_id:
            raise HostRpcError(
                RPC_ERR_INTERNAL, f"宿主响应 id 不匹配: expected {req_id}, got {resp.get('id')}"
            )
        if "error" in resp and resp["error"] is not None:
            err = resp["error"]
            raise HostRpcError(int(err.get("code", RPC_ERR_INTERNAL)), str(err.get("message", "")))
        return resp.get("result")

    def notify(self, method: str, params: Optional[Dict[str, Any]] = None) -> None:
        self._write_frame(
            {
                "jsonrpc": JSONRPC_VERSION,
                "method": method,
                "params": params if params is not None else {},
            }
        )

    # ---- Host & Notifications ----

    def host_info(self) -> Dict[str, Any]:
        return self.call("host.info", {})

    def report_progress(self, message: str, percent: Optional[float] = None) -> None:
        params: Dict[str, Any] = {"message": message}
        if percent is not None:
            pct = float(percent)
            if math.isfinite(pct):
                params["percent"] = max(0.0, min(100.0, pct))
        self.notify("host.progress", params)

    def log(self, level: str, message: str) -> None:
        self.notify("host.log", {"level": level, "message": message})

    # ---- Library Read (requires `library:read`) ----

    def get_asset_details(self, asset_ids: Sequence[str]) -> List[Dict[str, Any]]:
        if not asset_ids:
            return []
        res = self.call("library.getAssetDetails", {"assetIds": list(asset_ids)})
        return list(res) if isinstance(res, list) else []

    def query_assets(
        self,
        *,
        query_text: Optional[str] = None,
        folder_id: Optional[str] = None,
        tag_ids: Optional[Sequence[str]] = None,
        min_rating: Optional[int] = None,
        limit: int = 100,
        offset: int = 0,
    ) -> Dict[str, Any]:
        params: Dict[str, Any] = {"limit": limit, "offset": offset}
        if query_text:
            params["queryText"] = query_text
        if folder_id:
            params["folderId"] = folder_id
        if tag_ids:
            params["tagIds"] = list(tag_ids)
        if min_rating is not None:
            params["minRating"] = min_rating
        return self.call("library.queryAssets", params)

    def list_folders(self) -> List[Dict[str, Any]]:
        res = self.call("library.listFolders", {})
        return list(res) if isinstance(res, list) else []

    def list_tags(self) -> List[Dict[str, Any]]:
        res = self.call("library.listTags", {})
        return list(res) if isinstance(res, list) else []

    # ---- Library Write (requires `library:write`) ----

    def update_asset_meta(
        self,
        asset_ids: Sequence[str],
        *,
        rating: Optional[int] = None,
        note: Optional[str] = None,
        source_url: Optional[str] = None,
        add_tags: Optional[Sequence[str]] = None,
        remove_tags: Optional[Sequence[str]] = None,
    ) -> int:
        params: Dict[str, Any] = {"assetIds": list(asset_ids)}
        if rating is not None:
            params["rating"] = rating
        if note is not None:
            params["note"] = note
        if source_url is not None:
            params["sourceUrl"] = source_url
        if add_tags:
            params["addTags"] = list(add_tags)
        if remove_tags:
            params["removeTags"] = list(remove_tags)
        res = self.call("library.updateAssetMeta", params)
        return int(res.get("updated", 0)) if isinstance(res, dict) else 0

    def assign_folders(
        self,
        asset_ids: Sequence[str],
        folder_ids: Sequence[str],
        mode: str = "add",
    ) -> int:
        res = self.call(
            "library.assignFolders",
            {"assetIds": list(asset_ids), "folderIds": list(folder_ids), "mode": mode},
        )
        return int(res.get("affected", 0)) if isinstance(res, dict) else 0

    def create_folder(self, name: str, parent_id: Optional[str] = None) -> Dict[str, Any]:
        params: Dict[str, Any] = {"name": name}
        if parent_id:
            params["parentId"] = parent_id
        return self.call("library.createFolder", params)

    # ---- Plugin Asset Metadata (requires `meta:write` / `library:read`) ----

    def set_asset_meta(
        self, asset_id: str, entries: Sequence[Union[MetaEntry, Dict[str, Any]]]
    ) -> int:
        payload_entries = [
            e.to_rpc_dict() if isinstance(e, MetaEntry) else e for e in entries
        ]
        res = self.call("meta.setAssetMeta", {"assetId": asset_id, "entries": payload_entries})
        return int(res.get("written", 0)) if isinstance(res, dict) else 0

    def list_asset_meta(self, asset_id: str) -> List[Dict[str, Any]]:
        res = self.call("meta.listAssetMeta", {"assetId": asset_id})
        return list(res) if isinstance(res, list) else []

    def delete_asset_meta(
        self, asset_id: str, meta_keys: Optional[Sequence[str]] = None
    ) -> int:
        params: Dict[str, Any] = {"assetId": asset_id}
        if meta_keys is not None:
            params["metaKeys"] = list(meta_keys)
        res = self.call("meta.deleteAssetMeta", params)
        return int(res.get("deleted", 0)) if isinstance(res, dict) else 0

    # ---- Isolated Plugin KV Storage (requires `kv:write` / `library:read`) ----

    def kv_get(self, key: str, default: Any = None) -> Any:
        val = self.call("kv.get", {"key": key})
        return default if val is None else val

    def kv_set(self, key: str, value: Any) -> bool:
        res = self.call("kv.set", {"key": key, "value": value})
        return bool(res.get("ok", True)) if isinstance(res, dict) else True

    def kv_delete(self, key: str) -> bool:
        res = self.call("kv.delete", {"key": key})
        return bool(res.get("deleted", False)) if isinstance(res, dict) else False

    def kv_list(self) -> List[Dict[str, Any]]:
        res = self.call("kv.list", {})
        return list(res) if isinstance(res, list) else []

    # ---- Host Rust Media Pipeline (requires `media:process`) ----

    def magick_status(self) -> Dict[str, Any]:
        return self.call("media.magickStatus", {})

    def configure_magick(
        self, user_path: Optional[str] = None, max_concurrency: Optional[int] = None
    ) -> Dict[str, Any]:
        params: Dict[str, Any] = {}
        if user_path is not None:
            params["userPath"] = user_path
        if max_concurrency is not None:
            params["maxConcurrency"] = max_concurrency
        return self.call("media.configureMagick", params)

    def media_probe(
        self, *, asset_id: Optional[str] = None, source_path: Optional[str] = None
    ) -> Dict[str, Any]:
        params: Dict[str, Any] = {}
        if asset_id:
            params["assetId"] = asset_id
        if source_path:
            params["sourcePath"] = source_path
        return self.call("media.probe", params)

    def media_extract_colors(
        self, *, asset_id: Optional[str] = None, source_path: Optional[str] = None
    ) -> List[Dict[str, Any]]:
        params: Dict[str, Any] = {}
        if asset_id:
            params["assetId"] = asset_id
        if source_path:
            params["sourcePath"] = source_path
        res = self.call("media.extractColors", params)
        return list(res) if isinstance(res, list) else []

    def media_export_image(
        self,
        output_path: str,
        *,
        asset_id: Optional[str] = None,
        source_path: Optional[str] = None,
        format: str = "webp",
        quality: int = 88,
        lossless: bool = False,
        max_edge: int = 0,
        hdr_to_sdr: bool = True,
        tone_map: str = "auto",
        exposure_ev: float = 0.0,
        background_hex: Optional[str] = None,
        overwrite_original: bool = False,
        overwrite_confirmed: bool = False,
    ) -> Dict[str, Any]:
        params: Dict[str, Any] = {
            "outputPath": output_path,
            "format": format,
            "quality": quality,
            "lossless": lossless,
            "maxEdge": max_edge,
            "hdrToSdr": hdr_to_sdr,
            "toneMap": tone_map,
            "exposureEv": exposure_ev,
            "overwriteOriginal": overwrite_original,
            "overwriteConfirmed": overwrite_confirmed,
        }
        if asset_id:
            params["assetId"] = asset_id
        if source_path:
            params["sourcePath"] = source_path
        if background_hex:
            params["backgroundHex"] = background_hex
        return self.call("media.exportImage", params)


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
    def plugin_dir(self) -> str:
        return os.environ.get("MIAOPIC_PLUGIN_DIR", os.getcwd())

    @property
    def data_dir(self) -> Optional[str]:
        return os.environ.get("MIAOPIC_PLUGIN_DATA_DIR")

    @property
    def read_only(self) -> bool:
        return os.environ.get("MIAOPIC_READ_ONLY") == "1"

    def setting(self, key: str, default: Any = None) -> Any:
        return self.settings.get(key, default)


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

        req_id = req.get("id", 1)
        method = req.get("method", "")
        if method != "action.run":
            client._write_frame(
                {
                    "jsonrpc": JSONRPC_VERSION,
                    "id": req_id,
                    "error": {"code": RPC_ERR_METHOD_NOT_FOUND, "message": f"不支持的方法: {method}"},
                }
            )
            return

        params = req.get("params") or {}
        action_id = str(params.get("actionId", ""))
        handler = self._handlers.get(action_id) or self._fallback
        if handler is None:
            client._write_frame(
                {
                    "jsonrpc": JSONRPC_VERSION,
                    "id": req_id,
                    "error": {"code": RPC_ERR_METHOD_NOT_FOUND, "message": f"未注册动作: {action_id}"},
                }
            )
            return

        settings = params.get("settings")
        options = params.get("options")
        ctx = ActionContext(
            plugin_id=str(params.get("pluginId", os.environ.get("MIAOPIC_PLUGIN_ID", ""))),
            action_id=action_id,
            asset_ids=[str(a) for a in (params.get("assetIds") or [])],
            placement=params.get("placement"),
            current_folder_id=params.get("currentFolderId"),
            settings=settings if isinstance(settings, dict) else {},
            options=options if isinstance(options, dict) else {},
            host=client,
        )

        try:
            res = handler(ctx)
            if isinstance(res, ActionOutcome):
                payload = res.to_rpc_dict()
            elif isinstance(res, str):
                payload = ActionOutcome.ok(res).to_rpc_dict()
            elif isinstance(res, dict):
                payload = res
            else:
                payload = ActionOutcome.ok("动作执行完成").to_rpc_dict()
            client._write_frame({"jsonrpc": JSONRPC_VERSION, "id": req_id, "result": payload})
        except HostRpcError as rpc_err:
            client._write_frame(
                {
                    "jsonrpc": JSONRPC_VERSION,
                    "id": req_id,
                    "error": {"code": rpc_err.code, "message": rpc_err.message},
                }
            )
        except Exception as exc:
            client._write_frame(
                {
                    "jsonrpc": JSONRPC_VERSION,
                    "id": req_id,
                    "error": {"code": -32000, "message": str(exc)},
                }
            )
