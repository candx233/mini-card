#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""Release 字节白名单门禁（纯只读，不读私钥、不访问网络）。

从 native/ 与 src-tauri/ 的 Rust 源码收集全部 `MC_*` 名字，再检查两个 release exe：
  * 只允许 RELEASE_ALLOWED_MC 中的产品入口出现，且必须全部真的保留；
  * 其余源码里出现的名字（probe/demo/dump/验收/仅 debug/仅测试）一个也不得编入；
  * `--probe` 与旧取证 CLI/后门标记在 ASCII/UTF-8 与 UTF-16LE 下都不得出现。

用法（仓库根目录）：
  python tools/verify/mc_release_scan.py
  python tools/verify/mc_release_scan.py --native <minicard-bin.exe> --shell <mini-card.exe>
未显式给路径时取 <target>/release 下两产物；<target> 默认仓库根 target/，
CARGO_TARGET_DIR 非空时覆盖 target 根（相对路径按仓库根解析）。
"""
import argparse
import hashlib
import os
import re
import sys
from pathlib import Path

try:
    import mc_paths
except ModuleNotFoundError:
    from tools.verify import mc_paths

ROOT = Path(__file__).resolve().parents[2]

# 产品保留入口：MC_CONFIG_DIR / MC_LIVE_INSTANCE 是 E2E 隔离依赖；
# MC_LEGACY_CONFIG 是 Batch 1 决定保留并修好的旧单文件回退开关（见 store::legacy_mode/stamp）。
RELEASE_ALLOWED_MC = frozenset({
    "MC_CONFIG_DIR",
    "MC_LIVE_INSTANCE",
    "MC_LEGACY_CONFIG",
})
REQUIRED_RELEASE_MC = RELEASE_ALLOWED_MC

# 不依赖环境变量名也必须消失的旧 probe/取证入口标记（脚本会同时查 UTF-8 与 UTF-16LE）。
FORBIDDEN_MARKERS = (
    "--probe",
    "--app",
    "--aumid",
    "--hwnd",
    "--hold-ms",
    "--cover",
    "--desktop",
    "--animate",
    "--glass",
    "--no-glass",
    "--ss",
    "--roll-ms",
    "--mon",
    "--wall-raw",
    "--wall-w",
    "--wall-h",
    "--dump",
    "--dump-seq",
    "--debug-layout",
    "--debug-alpha",
    "--viewer",
    "--snap-text",
    "--freeze",
    "--pomo-remain",
    "--gamma",
    "--contrast",
    "--rmode",
    "--theme-light",
    "--glass-dark",
    "--glass-light",
    "--text-dx",
    "--text-dy",
    "MiniCardDebugClick",
    "读回失败",
    "序列读回失败",
    "MC_TEST_DRAW_ERR 注入的绘制错误",
)

MC_NAME_RE = re.compile(r"MC_[A-Z0-9]+(?:_[A-Z0-9]+)*")


def source_mc_names(root=ROOT):
    """扫描 native/ 与 src-tauri/ 的全部 .rs 文本；只跳过各源码根内的构建目录 target/。

    源码根缺失、为空、收集不到任何名字或读取失败都抛异常，避免错误 --source-root 静默通过。
    """
    names = set()
    errors = []
    for top in ("native", "src-tauri"):
        base = Path(root) / top
        if not base.is_dir():
            raise FileNotFoundError("源码根不存在或不是目录：%s" % base)
        for dirpath, dirnames, filenames in os.walk(base):
            dirnames[:] = sorted(d for d in dirnames if d != "target")
            for filename in sorted(filenames):
                if not filename.endswith(".rs"):
                    continue
                p = Path(dirpath) / filename
                try:
                    text = p.read_text(encoding="utf-8")
                except (OSError, UnicodeError) as exc:
                    errors.append("%s: %s" % (p, exc))
                    continue
                names.update(MC_NAME_RE.findall(text))
    if errors:
        raise RuntimeError("读取 Rust 源码失败：\n" + "\n".join(errors))
    if not names:
        raise RuntimeError("源码 MC_* 名字为空，拒绝在未收集到清单时放行：%s" % root)
    return sorted(names)


def _encoded_forms(text):
    return (text.encode("utf-8"), text.encode("utf-16-le"))


def _contains(text, data):
    return any(form in data for form in _encoded_forms(text))


def inspect_binary(data, source_names, required=None):
    """返回 (present_allowed, missing_required, forbidden_source_hits, marker_hits)。"""
    allowed = sorted(RELEASE_ALLOWED_MC)
    present = [n for n in allowed if _contains(n, data)]
    required_names = REQUIRED_RELEASE_MC if required is None else frozenset(required)
    missing = sorted(required_names.difference(present))
    forbidden_names = sorted(set(source_names).difference(RELEASE_ALLOWED_MC))
    name_hits = [n for n in forbidden_names if _contains(n, data)]
    marker_hits = [m for m in FORBIDDEN_MARKERS if _contains(m, data)]
    return present, missing, name_hits, marker_hits


def default_paths():
    native, shell = mc_paths.release_paths(repo_root=ROOT)
    return native, shell


def main(argv=None):
    try:
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    except Exception:
        pass
    dn, ds = default_paths()
    ap = argparse.ArgumentParser(description="Mini Card release 字节白名单门禁（只读）")
    ap.add_argument("--native", default=str(dn), help="release minicard-bin.exe")
    ap.add_argument("--shell", default=str(ds), help="release mini-card.exe")
    ap.add_argument("--source-root", default=str(ROOT), help="仓库根（默认本脚本上两级）")
    args = ap.parse_args(argv)

    try:
        source_names = source_mc_names(args.source_root)
    except (OSError, RuntimeError, UnicodeError) as exc:
        print("[FAIL] 无法建立 release 源码清单：%s" % exc)
        print("RELEASE SCAN FAILED")
        return 2
    missing_from_source = sorted(RELEASE_ALLOWED_MC.difference(source_names))
    if missing_from_source:
        print("[FAIL] 白名单入口未在源码中找到（白名单与源码漂移）：%s" % ", ".join(missing_from_source))
        print("RELEASE SCAN FAILED")
        return 2
    non_allowed = [n for n in source_names if n not in RELEASE_ALLOWED_MC]
    print("源码 MC_* 名字：%d 个（白名单 %d，禁止进入 release %d）" % (
        len(source_names), len(RELEASE_ALLOWED_MC), len(non_allowed)))
    print("白名单：%s" % ", ".join(sorted(RELEASE_ALLOWED_MC)))

    failed = False
    # shell 自己只读 CONFIG_DIR 与 LEGACY_CONFIG；LIVE_INSTANCE 属于内嵌的 native 子进程。
    required_by_kind = {
        "native": REQUIRED_RELEASE_MC,
        "shell": frozenset({"MC_CONFIG_DIR", "MC_LEGACY_CONFIG"}),
    }
    for label, path_s in (("native", args.native), ("shell", args.shell)):
        p = Path(path_s)
        if not p.is_file():
            print("[FAIL] %s 不存在：%s" % (label, p))
            failed = True
            continue
        data = p.read_bytes()
        present, missing, name_hits, marker_hits = inspect_binary(
            data, source_names, required=required_by_kind[label])
        print("[%s] %s  size=%d sha256=%s" % (
            label, p.resolve(), len(data), hashlib.sha256(data).hexdigest()))
        print("  允许项命中：%s" % ", ".join(present))
        if missing:
            print("  [FAIL] 缺失保留入口：%s" % ", ".join(missing))
            failed = True
        if name_hits:
            print("  [FAIL] 混入未白名单 MC_*：%s" % ", ".join(name_hits))
            failed = True
        if marker_hits:
            print("  [FAIL] 混入旧 probe/取证标记：%s" % ", ".join(marker_hits))
            failed = True
        if not (missing or name_hits or marker_hits):
            print("  [OK] 无禁止 MC_* / probe / dump / 验收后门标记")

    if failed:
        print("RELEASE SCAN FAILED")
        return 1
    print("ALL RELEASE SCAN CHECKS PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
