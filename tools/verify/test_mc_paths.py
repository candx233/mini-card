#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""mc_paths 与各发版脚本默认产物定位的轻量单测（纯路径，不碰真实产物/私钥/网络）。"""
import importlib.util
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))
from tools.verify import mc_paths
from tools.verify import mc_rel_check
from tools.verify import mc_release_scan as scan

HERE = Path(__file__).resolve().parent


def _load_fresh(module_name, filename, env):
    """按指定环境加载脚本模块；只执行顶层定义（不调用 main、不读私钥/产物）。"""
    spec = importlib.util.spec_from_file_location(module_name, HERE / filename)
    module = importlib.util.module_from_spec(spec)
    with mock.patch.dict(os.environ, env, clear=True):
        spec.loader.exec_module(module)
    return module


def _import_env(extra=None, fallback_dir=None):
    env = {k: os.environ[k] for k in ("APPDATA", "USERNAME") if k in os.environ}
    if "APPDATA" not in env and fallback_dir is not None:
        env["APPDATA"] = os.path.join(fallback_dir, "appdata")
    if extra:
        env.update(extra)
    return env


class TargetPathTests(unittest.TestCase):
    def test_default_is_workspace_root_target(self):
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td) / "repo"
            expected = repo / "target"
            self.assertEqual(mc_paths.target_root(repo, {}), expected)
            self.assertEqual(mc_paths.release_dir(repo, {}), expected / "release")
            self.assertEqual(mc_paths.debug_dir(repo, {}), expected / "debug")
            self.assertEqual(
                mc_paths.release_paths(repo, {}),
                (expected / "release" / "minicard-bin.exe",
                 expected / "release" / "mini-card.exe"),
            )
            self.assertEqual(
                mc_paths.native_release_exe(repo, {}),
                expected / "release" / "minicard-bin.exe",
            )
            self.assertEqual(
                mc_paths.shell_release_exe(repo, {}),
                expected / "release" / "mini-card.exe",
            )
            self.assertEqual(
                mc_paths.shell_debug_exe(repo, {}),
                expected / "debug" / "mini-card.exe",
            )

    def test_blank_or_missing_override_falls_back_to_default(self):
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td) / "repo"
            expected = repo / "target"
            for env in ({}, {"CARGO_TARGET_DIR": ""}, {"CARGO_TARGET_DIR": "   "},
                        {"CARGO_TARGET_DIR": None}):
                with self.subTest(env=env):
                    self.assertEqual(mc_paths.target_root(repo, env), expected)

    def test_relative_override_is_resolved_against_repo_root_not_cwd(self):
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td) / "repo"
            elsewhere = Path(td) / "elsewhere"
            elsewhere.mkdir()
            raw = os.path.join("build", "cargo-target")
            expected = repo / "build" / "cargo-target"
            old_cwd = os.getcwd()
            try:
                os.chdir(elsewhere)
                native, shell = mc_paths.release_paths(
                    repo, {"CARGO_TARGET_DIR": raw})
                self.assertEqual(native, expected / "release" / "minicard-bin.exe")
                self.assertEqual(shell, expected / "release" / "mini-card.exe")
                self.assertEqual(
                    mc_paths.shell_debug_exe(repo, {"CARGO_TARGET_DIR": raw}),
                    expected / "debug" / "mini-card.exe",
                )
                # 默认 repo_root 同样不随调用者 cwd 漂移
                self.assertEqual(
                    mc_paths.target_root(env={"CARGO_TARGET_DIR": "rel-target"}),
                    mc_paths.ROOT / "rel-target",
                )
                self.assertEqual(
                    mc_paths.target_root(env={}), mc_paths.ROOT / "target")
            finally:
                os.chdir(old_cwd)

    def test_absolute_override_is_used_directly_and_normalized(self):
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td) / "repo"
            external = Path(td) / "external-target"
            raw = "  %s  " % os.path.join(str(external), "nested", "..")
            native, shell = mc_paths.release_paths(
                repo, {"CARGO_TARGET_DIR": raw})
            self.assertEqual(native, external / "release" / "minicard-bin.exe")
            self.assertEqual(shell, external / "release" / "mini-card.exe")
            self.assertEqual(
                mc_paths.shell_debug_exe(repo, {"CARGO_TARGET_DIR": raw}),
                external / "debug" / "mini-card.exe",
            )
            self.assertFalse(str(native).startswith(str(repo)))

    def test_os_environ_is_the_default_source(self):
        self.assertEqual(mc_paths.ROOT, ROOT)
        with mock.patch.dict(os.environ, {}, clear=True):
            self.assertEqual(mc_paths.release_paths(),
                             (ROOT / "target" / "release" / "minicard-bin.exe",
                              ROOT / "target" / "release" / "mini-card.exe"))
        with mock.patch.dict(os.environ, {"CARGO_TARGET_DIR": "from-env"}, clear=True):
            self.assertEqual(mc_paths.shell_debug_exe(),
                             ROOT / "from-env" / "debug" / "mini-card.exe")


class ScriptDefaultPathTests(unittest.TestCase):
    def _cases(self, external):
        return (
            ("default", None, ROOT / "target"),
            ("relative", os.path.join("build", "rel-target"), ROOT / "build" / "rel-target"),
            ("absolute", str(external), external),
        )

    def test_scan_and_rel_check_follow_shared_resolution(self):
        with tempfile.TemporaryDirectory() as td:
            external = Path(td) / "abs-target"
            for label, value, target in self._cases(external):
                env = {} if value is None else {"CARGO_TARGET_DIR": value}
                with self.subTest(label=label), mock.patch.dict(os.environ, env, clear=True):
                    self.assertEqual(
                        scan.default_paths(),
                        (target / "release" / "minicard-bin.exe",
                         target / "release" / "mini-card.exe"),
                    )
                    self.assertEqual(
                        Path(mc_rel_check.release_exe()),
                        target / "release" / "mini-card.exe",
                    )

    def test_pack_and_e2e_globals_follow_shared_resolution(self):
        with tempfile.TemporaryDirectory() as td:
            external = Path(td) / "abs-target"
            for label, value, target in self._cases(external):
                extra = {} if value is None else {"CARGO_TARGET_DIR": value}
                env = _import_env(extra=extra, fallback_dir=td)
                with self.subTest(label=label):
                    pack = _load_fresh("_mc_pack_release_paths_" + label,
                                       "mc_pack_release.py", env)
                    e2e = _load_fresh("_mc_update_e2e_paths_" + label,
                                      "mc_update_e2e.py", env)
                self.assertEqual(Path(pack.NATIVE_EXE),
                                 target / "release" / "minicard-bin.exe")
                self.assertEqual(Path(pack.EXE),
                                 target / "release" / "mini-card.exe")
                self.assertEqual(Path(e2e.DEBUG_EXE),
                                 target / "debug" / "mini-card.exe")
                self.assertEqual(Path(e2e.RELEASE_EXE),
                                 target / "release" / "mini-card.exe")


if __name__ == "__main__":
    unittest.main()
