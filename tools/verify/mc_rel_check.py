#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""发布前最终核对：本地构建 ↔ draft Release 一致性（一把梭，全 PASS 才算达标）。

用法（必须用带 cryptography 的 Python312 跑）：
    GH_TOK=<token> python tools/verify/mc_rel_check.py [release_id] [tag]

期望值全部现场推导，不手抄：
  - zip / latest.json 优先取 .release/<version>/dist（mc_pack_release.py 传入 outdir）；
    该目录没有产物时回退 .release/<version>（mc_pack_release.py 省略 outdir 的默认输出）
  - exe 取 CARGO_TARGET_DIR/release 或 src-tauri/target/release、版本取 src-tauri/Cargo.toml、
    commit 取本地 tag 指向的提交（A1 起去 Tauri，版本单一来源 = Cargo.toml）
  - 公钥从 src-tauri/src/update.rs 的 PUBKEY_B64 抽取（信任根口径）
校验项：
  ① draft 的 tag_name / target_commitish 指向最终提交
  ② 资产恰为 [zip, latest.json]，远端 zip sha256/大小 == 本地
  ③ 包内 exe sha256 == 本地 release exe（资产新鲜度的硬判据）
  ④ latest.json 的 version/tag/size/sha256/pubkey 自洽
  ⑤ ed25519 签名可用 exe 内公钥验过（自更新信任根）
"""
import base64
import hashlib
import io
import json
import os
import re
import subprocess
import sys
import urllib.parse
import urllib.request
import zipfile
from pathlib import Path

ROOT = str(Path(__file__).resolve().parents[2])
API = "https://api.github.com/repos/candx233/mini-card"
TOK = os.environ.get("GH_TOK", "")


def req(method, url, data=None, ctype="application/json", raw=False):
    r = urllib.request.Request(url, data=data, method=method)
    r.add_header("Authorization", "Bearer " + TOK)
    r.add_header("Accept", "application/octet-stream" if raw else "application/vnd.github+json")
    r.add_header("User-Agent", "mini-card")
    if data is not None:
        r.add_header("Content-Type", ctype)
    with urllib.request.urlopen(r, timeout=120) as resp:
        body = resp.read()
    return body if raw else json.loads(body)


def sha256_bytes(b):
    return hashlib.sha256(b).hexdigest()


def sha256_file(p):
    h = hashlib.sha256()
    with open(p, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def cargo_version():
    src = open(os.path.join(ROOT, "src-tauri", "Cargo.toml"), encoding="utf-8").read()
    m = re.search(r'^version = "([^"]+)"', src, re.M)
    assert m, "src-tauri/Cargo.toml 找不到 package version"
    return m.group(1)


def release_exe():
    target = os.environ.get("CARGO_TARGET_DIR", "").strip()
    rel = os.path.join(target, "release") if target else os.path.join(ROOT, "src-tauri", "target", "release")
    return os.path.join(rel, "mini-card.exe")


def local_artifact_dir(ver, zip_name):
    """本地候选目录：优先 .release/<ver>/dist，其次 .release/<ver>（保留时须含 zip 与 latest.json）。"""
    base = os.path.join(ROOT, ".release", ver)
    for d in (os.path.join(base, "dist"), base):
        if os.path.isfile(os.path.join(d, zip_name)) and os.path.isfile(os.path.join(d, "latest.json")):
            return d
    return None


def target_matches_commit(raw, commit):
    """target_commitish 可以是提交 SHA、短 SHA 或分支名；只有解析结果等于 tag 指向的提交才算匹配。"""
    raw = (raw or "").strip()
    if not raw:
        return False
    if raw == commit:
        return True
    r = subprocess.run(["git", "-C", ROOT, "rev-parse", "--verify", "--quiet", "%s^{commit}" % raw],
                       capture_output=True, text=True)
    if r.returncode == 0:
        return r.stdout.strip() == commit
    # 只在本地无法解析时（如仅远端存在的分支/短 SHA）用 GitHub commits API 只读解析；任何失败按不匹配处理。
    try:
        info = req("GET", "%s/commits/%s" % (API, urllib.parse.quote(raw, safe="")))
        return info.get("sha") == commit
    except Exception as e:
        print("target_commitish 无法解析为提交：%r（%s）" % (raw, type(e).__name__))
        return False


def main():
    assert TOK, "缺 GH_TOK"
    args = sys.argv[1:]
    rel_id = int(args[0]) if args else None

    # ---- 本地期望值（现场推导）----
    ver = cargo_version()
    tag = args[1] if len(args) > 1 else "v" + ver
    # 本地 tag 缺失要明确报错，不能让 rev-parse 的 stderr 只留在后台；支持 --tag 覆盖仍走同一校验。
    rtag = subprocess.run(["git", "-C", ROOT, "rev-parse", "--verify", "%s^{commit}" % tag],
                          capture_output=True, text=True)
    assert rtag.returncode == 0, "本地缺少 tag %s（或尚未推送到本地仓库）：%s" % (tag, rtag.stderr.strip())
    commit = rtag.stdout.strip()
    # 资产的对应提交 = tag 指向的提交（之后若有 docs-only 提交，HEAD 会领先，别拿 HEAD 比）
    exe_path = release_exe()
    assert os.path.exists(exe_path), "找不到 release exe：%s（检查 CARGO_TARGET_DIR / 是否已 release 构建）" % exe_path
    exe_sha = sha256_file(exe_path)
    zip_name = "MiniCard-v%s-win-x64.zip" % ver
    local_dir = local_artifact_dir(ver, zip_name)
    assert local_dir, (
        "先跑 mc_pack_release.py：在 .release/%s/dist 或 .release/%s 找不到 %s 与 latest.json" % (ver, ver, zip_name))
    zip_path = os.path.join(local_dir, zip_name)
    man_path = os.path.join(local_dir, "latest.json")
    zip_sha = sha256_file(zip_path)
    zip_size = os.path.getsize(zip_path)
    man = json.load(open(man_path, encoding="utf-8"))
    src = open(os.path.join(ROOT, "src-tauri", "src", "update.rs"), encoding="utf-8").read()
    m = re.search(r'PUBKEY_B64: &str = "([^"]+)"', src)
    assert m, "update.rs 里找不到 PUBKEY_B64"
    pubkey = m.group(1)
    print("本地: ver=%s tag=%s commit=%s" % (ver, tag, commit[:9]))
    print("      zip=%s (%d B) 内 exe=%s" % (zip_sha[:16], zip_size, exe_sha[:16]))

    # ---- 找 draft release ----
    if rel_id is None:
        rels = req("GET", "%s/releases?per_page=20" % API)
        drafts = [r for r in rels if r["draft"] and r["tag_name"] == tag]
        assert drafts, "没找到 tag=%s 的 draft release" % tag
        rel_id = drafts[0]["id"]
    rel = req("GET", "%s/releases/%d" % (API, rel_id))
    print("release %d | tag_name=%s | draft=%s | target=%s" % (
        rel["id"], rel["tag_name"], rel["draft"], rel["target_commitish"][:9]))
    assert rel["tag_name"] == tag, "tag_name 不是 %s（force 移 tag 后要 PATCH 绑回）" % tag
    assert target_matches_commit(rel.get("target_commitish"), commit), (
        "target_commitish=%r 未指向本地 tag %s 的提交 %s" % (rel.get("target_commitish"), tag, commit))

    assets = {a["name"]: a for a in rel["assets"]}
    assert set(assets) == {zip_name, "latest.json"}, "资产清单不是 [zip, latest.json]: %s" % sorted(assets)
    for n in assets:
        assert assets[n]["size"] == os.path.getsize(os.path.join(local_dir, n)), "%s 大小不一致" % n

    # ---- 远端 zip 逐字节 ----
    z = req("GET", assets[zip_name]["url"], raw=True)
    assert sha256_bytes(z) == zip_sha == man["sha256"], "远端 zip sha != 本地"
    zz = zipfile.ZipFile(io.BytesIO(z))
    assert zz.testzip() is None, "远端 zip 损坏"
    inner = sha256_bytes(zz.read("MiniCard-v%s/mini-card.exe" % ver))
    assert inner == exe_sha, "包内 exe 不是当前构建！"
    print("远端 zip: sha/大小一致，包内 exe == 本地 release exe")

    # ---- latest.json 自洽 + 签名 ----
    rman = json.loads(req("GET", assets["latest.json"]["url"], raw=True))
    assert rman == man, "远端 latest.json 与本地不同"
    assert rman["version"] == ver and rman["tag"] == tag and rman["size"] == zip_size
    assert rman["pubkey"] == pubkey, "latest.json 公钥 != update.rs 内公钥"
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey
    pk = Ed25519PublicKey.from_public_bytes(base64.b64decode(rman["pubkey"]))
    pk.verify(base64.b64decode(rman["sig"]), ("%s|%s" % (ver, rman["sha256"])).encode())
    print("latest.json: 自洽，ed25519 签名验证 OK（公钥与 exe 内一致）")
    print()
    print("ALL RELEASE CHECKS PASS")
    print("html_url:", rel["html_url"], "（draft 态 untagged-* 属正常，Publish 后变为 /releases/tag/%s）" % tag)


if __name__ == "__main__":
    main()
