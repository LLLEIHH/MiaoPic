#!/usr/bin/env python3
"""Unit tests for MiaoPic Plugin Developer CLI & manifest.schema.json (API v1.0 / v1.1)."""

from __future__ import annotations

import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path

SDK_DIR = Path(__file__).resolve().parent
CLI_PATH = SDK_DIR / "tools" / "miaopic_plugin_cli.py"
SCHEMA_PATH = SDK_DIR / "schema" / "manifest.schema.json"

_spec = importlib.util.spec_from_file_location("miaopic_plugin_cli", CLI_PATH)
assert _spec is not None and _spec.loader is not None
cli = importlib.util.module_from_spec(_spec)
sys.modules["miaopic_plugin_cli"] = cli
_spec.loader.exec_module(cli)


def _base_manifest(**overrides: object) -> dict:
    m = {
        "id": "acme.v11-test",
        "name": "Acme V1.1 Test",
        "version": "1.0.0",
        "apiVersion": "1.1",
        "minAppVersion": ">=1.0.0",
        "runtime": "python",
        "main": "plugin.py",
        "permissions": [
            "library:read",
            "ai:invoke",
            "ai:generate",
            "board:read",
            "board:write",
            "annotation:write",
        ],
        "activationEvents": ["onAction:run"],
        "contributes": {
            "actions": [
                {
                    "id": "run",
                    "title": "Run",
                    "placements": ["inspector"],
                }
            ]
        },
    }
    m.update(overrides)
    return m


class PluginCliV11ContractTests(unittest.TestCase):
    def test_schema_and_cli_match_host_18_permissions_and_api_versions(self) -> None:
        schema = json.loads(SCHEMA_PATH.read_text(encoding="utf-8"))
        api_enum = set(schema["properties"]["apiVersion"]["enum"])
        perm_enum = set(schema["properties"]["permissions"]["items"]["enum"])

        expected_perms = {
            "library:read",
            "library:write",
            "metadata:write",
            "meta:write",
            "kv:write",
            "media:process",
            "search:extend",
            "ui:panel",
            "ui:previewer",
            "fs:read",
            "fs:write",
            "network",
            "clipboard",
            "ai:invoke",
            "ai:generate",
            "board:read",
            "board:write",
            "annotation:write",
        }
        expected_reserved = {
            "W", "H", "R", "S", "F", "T", "C", "D", "HDR", "META",
            "MODEL", "LORA", "SRC", "OCR", "GEN", "STEPS", "CFG", "SAMPLER", "SEED",
            "ISO", "CAMERA", "LENS", "FOCAL", "APERTURE", "SHUTTER",
        }

        self.assertEqual(api_enum, {"1.0", "1.1"})
        self.assertEqual(cli.SUPPORTED_API_VERSIONS, {"1.0", "1.1"})
        self.assertEqual(len(expected_perms), 18)
        self.assertEqual(perm_enum, expected_perms)
        self.assertEqual(cli.KNOWN_PERMISSIONS, expected_perms)
        self.assertEqual(len(expected_reserved), 25)
        self.assertEqual(cli.RESERVED_SEARCH_FIELDS, expected_reserved)

    def test_validate_accepts_v11_and_new_permissions_and_rejects_bad_version(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            pdir = Path(tmp)
            (pdir / "plugin.py").write_text("print('ok')\n", encoding="utf-8")
            (pdir / "manifest.json").write_text(
                json.dumps(_base_manifest(), ensure_ascii=False),
                encoding="utf-8",
            )
            _, errors, _ = cli.validate_manifest_dir(pdir)
            self.assertEqual(errors, [])

            (pdir / "manifest.json").write_text(
                json.dumps(_base_manifest(apiVersion="2.0"), ensure_ascii=False),
                encoding="utf-8",
            )
            _, errors_bad, _ = cli.validate_manifest_dir(pdir)
            self.assertTrue(any("apiVersion" in e for e in errors_bad))

    def test_validate_rejects_all_25_reserved_omni_search_fields(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            pdir = Path(tmp)
            (pdir / "plugin.py").write_text("print('ok')\n", encoding="utf-8")
            for reserved_key in ["OCR", "model", "Lora", "SHUTTER", "FOCAL", "SEED"]:
                manifest = _base_manifest(
                    permissions=["library:read", "search:extend"],
                    contributes={
                        "searchFields": [
                            {
                                "fieldKey": reserved_key,
                                "label": "Test",
                                "metaKey": "acme.test",
                                "valueType": "string",
                                "supportedOps": ["="],
                            }
                        ]
                    },
                )
                (pdir / "manifest.json").write_text(
                    json.dumps(manifest, ensure_ascii=False),
                    encoding="utf-8",
                )
                _, errors, _ = cli.validate_manifest_dir(pdir)
                self.assertTrue(
                    any("内置 Omni-Bar 字段冲突" in e for e in errors),
                    f"expected reserved searchField {reserved_key!r} to be rejected, got {errors}",
                )


if __name__ == "__main__":
    unittest.main()
