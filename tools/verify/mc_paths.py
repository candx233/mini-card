#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""Mini Card 发版校验工具的 Cargo 产物路径解析（仅标准库，无副作用）。

仓库已收敛为仓库根 Cargo workspace：Cargo 默认输出目录是 <repo>/target，因此
  release 绘制进程  <repo>/target/release/minicard-bin.exe
  release 壳        <repo>/target/release/mini-card.exe
  debug 壳          <repo>/target/debug/mini-card.exe

环境变量 CARGO_TARGET_DIR 非空时覆盖 target 根：
  * 绝对路径：直接采用（仅做词法规范化）；
  * 相对路径：按仓库根解析，结果不随调用者 cwd 改变；
  * 未设置、空串或仅空白：回退到 <repo>/target。
本模块只计算路径，不读取产物、私钥或联网；各脚本复用同一口径。
"""
import os
from pathlib import Path

# tools/verify/mc_paths.py -> 仓库根（tools/verify 上两级）
ROOT = Path(__file__).resolve().parents[2]


def _repo_root(repo_root):
    return Path(os.path.abspath(os.fspath(ROOT if repo_root is None else repo_root)))


def target_root(repo_root=None, env=None):
    """返回规范化后的 Cargo target 根（绝对路径）。

    env 默认读 os.environ；单测可传入映射，不修改进程环境。
    """
    root = _repo_root(repo_root)
    environ = os.environ if env is None else env
    raw = str(environ.get("CARGO_TARGET_DIR", "") or "").strip()
    if not raw:
        return Path(os.path.normpath(os.fspath(root / "target")))
    path = Path(raw)
    if not path.is_absolute():
        path = root / path
    return Path(os.path.normpath(os.fspath(path)))


def release_dir(repo_root=None, env=None):
    """<target>/release。"""
    return target_root(repo_root, env) / "release"


def debug_dir(repo_root=None, env=None):
    """<target>/debug。"""
    return target_root(repo_root, env) / "debug"


def release_paths(repo_root=None, env=None):
    """返回 (native_release_exe, shell_release_exe) 两个 release 产物路径。"""
    rel = release_dir(repo_root, env)
    return rel / "minicard-bin.exe", rel / "mini-card.exe"


def native_release_exe(repo_root=None, env=None):
    return release_dir(repo_root, env) / "minicard-bin.exe"


def shell_release_exe(repo_root=None, env=None):
    return release_dir(repo_root, env) / "mini-card.exe"


def shell_debug_exe(repo_root=None, env=None):
    return debug_dir(repo_root, env) / "mini-card.exe"
