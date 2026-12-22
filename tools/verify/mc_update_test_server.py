#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""假 GitHub API：给自己跑自更新的端到端测试（绕过真实网络/仓库）。

  python mc_update_test_server.py <port> <zip> <mode> [reqlog]
    mode: good    —— 正常（真私钥签名、sha256 正确）
          badsig  —— 签名被改坏（期望更新端在下载前就拒绝）
          badsha  —— 清单 sha256 改坏后用同一把真钥重签（验签通过；期望下载后 sha256 比对失败）
          badzip  —— 清单 sha/签名都对，但服务出去的字节被改坏（测下载后的校验）
          nosig   —— latest.json 资产缺失
  端口上的路由（与 GitHub Release 同构）：
    GET /releases/latest   资产列表（latest.json + MiniCard-v<ver>-win-x64.zip）
    GET /latest.json       清单（version/sha256/sig/pubkey）
    GET /pkg.zip           更新包本体
"""
import base64
import hashlib
import json
import os
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(sys.argv[1])
ZIP = sys.argv[2]
MODE = sys.argv[3] if len(sys.argv) > 3 else "good"
REQLOG = sys.argv[4] if len(sys.argv) > 4 else None

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from mc_pack_release import cargo_version, load_key, pubkey_b64  # noqa: E402


def _next_version(ver):
    a, b, c = (int(x) for x in ver.split("."))
    return "%d.%d.%d" % (a, b, c + 1)


VER = os.environ.get("MC_TEST_VER") or _next_version(cargo_version())

data = open(ZIP, "rb").read()
sha = hashlib.sha256(data).hexdigest()
key = load_key()
sig = base64.b64encode(key.sign(("%s|%s" % (VER, sha)).encode())).decode()
if MODE == "badsig":
    raw = bytearray(base64.b64decode(sig))
    raw[0] ^= 0xFF
    sig = base64.b64encode(bytes(raw)).decode()
if MODE == "badsha":
    # A1 补洞：只改 sha 会先被原有签名挡住，永远测不到「下载后的 sha256 比对」。
    # 这里改 sha 后再用同一把真钥重签 → 验签通过、下载发生、最后必须由 sha256 校验拒绝。
    sha = "0" * 64
    sig = base64.b64encode(key.sign(("%s|%s" % (VER, sha)).encode())).decode()

MANIFEST = {
    "version": VER, "tag": "v" + VER, "asset": "MiniCard-v%s-win-x64.zip" % VER,
    "size": len(data), "sha256": sha, "sig": sig, "pubkey": pubkey_b64(key),
    "signed": "ed25519(version|sha256), base64",
}
BASE = "http://127.0.0.1:%d" % PORT
ASSETS = [{"name": "MiniCard-v%s-win-x64.zip" % VER, "size": len(data),
           "browser_download_url": BASE + "/pkg.zip"}]
if MODE != "nosig":
    ASSETS.insert(0, {"name": "latest.json", "size": len(json.dumps(MANIFEST)),
                      "browser_download_url": BASE + "/latest.json"})
RELEASE = {"tag_name": "v" + VER, "name": "Mini Card v" + VER, "draft": False,
           "html_url": BASE + "/release-page",
           "body": "%s 测试版本（本地假 API）" % VER, "assets": ASSETS}


# badzip：清单里的 sha/签名都是对的，但服务出去的字节被改坏（测下载后的 sha256 校验）
SERVED = data
if MODE == "badzip":
    # 只翻一个字节（长度不变）→ 只有 sha256 能抓住；若改成插入字节，会被"大小不符"提前挡下
    _i = len(data) // 2
    SERVED = data[:_i] + bytes([data[_i] ^ 0xFF]) + data[_i + 1:]


class H(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def _send(self, body: bytes, ctype: str, code: int = 200):
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if REQLOG:
            with open(REQLOG, "a", encoding="utf-8") as f:
                f.write(self.path + "\n")
        if self.path.startswith("/releases/latest"):
            self._send(json.dumps(RELEASE).encode(), "application/json")
        elif self.path.startswith("/latest.json"):
            self._send(json.dumps(MANIFEST).encode(), "application/json")
        elif self.path.startswith("/pkg.zip"):
            self._send(SERVED, "application/zip")
        else:
            self._send(b"Not Found", "text/plain", 404)


if __name__ == "__main__":
    if REQLOG and os.path.exists(REQLOG):
        os.remove(REQLOG)
    print("fake api on %s mode=%s sha=%s" % (BASE, MODE, sha[:16]))
    ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
