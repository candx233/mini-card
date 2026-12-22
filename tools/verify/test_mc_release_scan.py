#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""mc_release_scan 的纯内存/临时目录回归测试（不读私钥、不碰 release 产物）。"""
import contextlib
import io
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))
from tools.verify import mc_release_scan as scan


class ReleaseScanTests(unittest.TestCase):
    NAMES = sorted(set(scan.RELEASE_ALLOWED_MC) | {"MC_DOCK_RM", "MC_DBG_WEIGHT"})

    def test_adjacent_allowed_entries_pass_and_forbidden_name_fails(self):
        good = b"x\0MC_CONFIG_DIRMC_LIVE_INSTANCE\0MC_LEGACY_CONFIG\0y"
        present, missing, names, markers = scan.inspect_binary(good, self.NAMES)
        self.assertEqual(present, sorted(scan.RELEASE_ALLOWED_MC))
        self.assertEqual((missing, names, markers), ([], [], []))
        present, missing, names, markers = scan.inspect_binary(
            good + b"\0MC_DOCK_RM\0", self.NAMES)
        self.assertEqual(missing, [])
        self.assertEqual(names, ["MC_DOCK_RM"])

    def test_utf16le_env_name_and_marker_are_detected(self):
        good = b"\0".join(n.encode("utf-8") for n in scan.RELEASE_ALLOWED_MC)
        _, missing, names, markers = scan.inspect_binary(
            good + "MC_DBG_WEIGHT".encode("utf-16-le"), self.NAMES)
        self.assertEqual(missing, [])
        self.assertEqual(names, ["MC_DBG_WEIGHT"])
        _, _, _, markers = scan.inspect_binary(
            good + "--probe".encode("utf-16-le"), self.NAMES)
        self.assertEqual(markers, ["--probe"])

    def test_missing_required_entry_is_reported(self):
        _, missing, names, markers = scan.inspect_binary(b"MC_CONFIG_DIR", self.NAMES)
        self.assertEqual(missing, ["MC_LEGACY_CONFIG", "MC_LIVE_INSTANCE"])
        self.assertEqual((names, markers), ([], []))

    def test_source_walk_skips_only_target_below_source_root(self):
        with tempfile.TemporaryDirectory() as td:
            workspace = Path(td) / "target" / "repo"  # 仓库祖先叫 target 不应影响扫描
            for top in ("native", "src-tauri"):
                (workspace / top).mkdir(parents=True)
            (workspace / "native" / "main.rs").write_text(
                "// " + " ".join(sorted(scan.RELEASE_ALLOWED_MC)) + "\n", encoding="utf-8")
            (workspace / "src-tauri" / "lib.rs").write_text("// MC_DOCK_RM\n", encoding="utf-8")
            skipped = workspace / "native" / "build" / "target"
            skipped.mkdir(parents=True)
            (skipped / "skip.rs").write_text("// MC_SHOULD_SKIP\n", encoding="utf-8")
            names = scan.source_mc_names(workspace)
            self.assertTrue(set(scan.RELEASE_ALLOWED_MC) <= set(names))
            self.assertIn("MC_DOCK_RM", names)
            self.assertNotIn("MC_SHOULD_SKIP", names)
            with self.assertRaises(FileNotFoundError):
                scan.source_mc_names(Path(td) / "missing")
            empty = Path(td) / "empty"
            for top in ("native", "src-tauri"):
                (empty / top).mkdir(parents=True)
            with self.assertRaises(RuntimeError):
                scan.source_mc_names(empty)

    def test_cli_rejects_bad_source_root_instead_of_false_pass(self):
        with tempfile.TemporaryDirectory() as td:
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                rc = scan.main(["--source-root", td, "--native", "missing-native",
                                "--shell", "missing-shell"])
            self.assertEqual(rc, 2)
            self.assertIn("RELEASE SCAN FAILED", out.getvalue())


if __name__ == "__main__":
    unittest.main()
