#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""打发布包 + ed25519 签名（自更新的信任根）。

  python mc_pack_release.py genkey            # 仅首次建钥（已存在则复用）；已有发布私钥时切勿运行
  python mc_pack_release.py pubkey            # 只打印公钥（Rust 常量形态）
  python tools/verify/mc_pack_release.py 0.1.0 [outdir]    # 打 zip + 签名 → 生成 latest.json
  不传 outdir 时默认输出到 <仓库根>/.release/<version>。

产物（两个都要传进同一个 Release）：
  MiniCard-v<ver>-win-x64.zip    绿色包：MiniCard-v<ver>/mini-card.exe + 使用说明.txt + LICENSE
  latest.json                    机器可读清单：版本 / sha256 / ed25519 签名

签名口径（更新端校验的就是这个）：payload = "<version>|<sha256>"，ed25519 签名 → base64。
私钥在 %APPDATA%\\mini-card\\keys\\ —— 丢了它，已装用户就再也不能自动更新（只能手动下载新版一次），务必备份。
"""
import base64
import ctypes
import ctypes.wintypes as wt
import hashlib
import json
import os
import re
import subprocess
import sys
import zipfile
from pathlib import Path

try:
    import mc_paths
except ModuleNotFoundError:
    from tools.verify import mc_paths

# 仓库根随脚本定位（tools/verify -> 仓库根）。产物路径统一由 mc_paths 解析：
# 默认 <repo>/target/release 下两产物；CARGO_TARGET_DIR 可覆盖 target 根（相对路径按仓库根解析）。
ROOT = str(Path(__file__).resolve().parents[2])
NATIVE_EXE, EXE = (str(p) for p in mc_paths.release_paths(repo_root=ROOT))
LICENSE = os.path.join(ROOT, "LICENSE")
KEYDIR = os.path.join(os.environ["APPDATA"], "mini-card", "keys")
KEYFILE = os.path.join(KEYDIR, "minicard-signing.key")

README_TXT = (
    "Mini Card v{ver}  使用说明",
    "==================================",
    "",
    "这是什么",
    "  贴在 Windows 桌面壁纸上的玻璃小卡片：桌面时钟、天气、性能监控、磁盘容量、",
    "  网络速率、番茄钟、音乐、日历、待办、通知。主界面四页（桌面卡片 / Dock / 外观 / 设置）",
    "  统一管理卡片与 Dock；外壳与界面均为原生 Win32 + Direct2D/WUC 自绘。",
    "",
    "运行环境",
    "  Windows 10 1809 及以上 / Windows 11（x64）。纯原生绿色版，不需要 WebView2、.NET 或",
    "  浏览器运行时。Dock 系统状态区（音频 / 网络 / 电量）中，无电池设备会自动隐藏电量格。",
    "",
    "怎么用",
    "  1. 双击 mini-card.exe 运行，无需安装。配置写在 %APPDATA%\\mini-card\\。",
    "  2. 桌面卡片可按住拖动改位置；显隐、开关、刷新频率和外观在主界面调整。",
    "  3. 卡片统一在「桌面卡片」页管理，用「显示在桌面」开关决定哪些卡片出现在桌面上。",
    "  4. 托盘图标：左键单击唤回主界面；右键菜单可「显示主窗口」或「退出 Mini Card」。",
    "     主窗口的关闭按钮 / Alt+F4 默认只是收进托盘（桌面卡片与 Dock 继续运行）；",
    "     需要彻底退出请用托盘菜单。设置里可改为关闭即退出。",
    "  5. 单实例：重复双击不会开出第二个；已有一个实例在运行时，新进程会把它叫回前台后退出。",
    "  6. 全局热键（默认 Ctrl+Alt+W）：显示 / 隐藏全部桌面卡片，设置页可开关并重新录制。",
    "  7. 更新：设置 → 软件更新，检查更新 → 下载并更新：自动下载、ed25519 验签、sha256 校验、",
    "     解压并替换 exe，然后由新版接管单实例。卡片位置、Dock 与各项设置保持不变。",
    "",
    "Dock 与通知卡",
    "  Dock 是原生自绘启动栏，可添加应用、调整尺寸/磁吸、显示系统音频、网络、电量状态格。",
    "  通知卡默认关闭；开启后读取 Windows 通知中心按应用分组显示，正文只在内存中，不写日志、",
    "  不落盘；关闭开关立即停止读取。Windows 11 已验证，Windows 10 属尽力支持。",
    "",
    "配置与数据（P0 起按所有权拆文件）",
    "  %APPDATA%\\mini-card\\settings.toml  壳写：外观、热键、通知、更新设置",
    "                      window.toml    壳写：主窗位置/最大化",
    "                      cards.toml     绘制进程写：卡片位置/尺寸/启用态/待办",
    "                      dock.toml      绘制进程写：Dock 条目与参数",
    "                      runtime.toml   绘制进程写：番茄钟等运行态与消费游标",
    "                      inbox\\         壳 → 绘制进程的意图队列",
    "  从 0.1.6 旧版首次启动会自动迁移旧 config.toml，并保留为 config.toml.v016.bak。",
    "  天气缓存 weather.json、音乐计时 music_clock.json 仍在同目录。",
    "  回退请使用同代的 0.1.7 同格式构建；更旧的官方 v0.1.6 只认旧 config.toml，不能直接覆盖回退。",
    "",
    "数据来源",
    "  天气实况：中国天气网；预报 / 空气质量 / 地理编码：Open-Meteo（CC-BY 4.0）",
    "  城市代码表：ChinaCityList（MIT）；音乐卡：系统 SMTC 媒体会话。",
    "",
    "许可",
    "  本程序以 GPL-3.0 许可发布。完整许可证见压缩包内 LICENSE；项目主页：",
    "  https://github.com/candx233/mini-card",
    "  界面使用 Windows 系统字体（微软雅黑 / Segoe UI），不随包分发字体文件。",
    "",
)
README_TXT = "\r\n".join(README_TXT) + "\r\n"



def load_key(create=False):
    from cryptography.hazmat.primitives import serialization
    from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    if not os.path.exists(KEYFILE):
        if not create:
            raise SystemExit(
                "缺少发布签名私钥 %s；请先从离线备份恢复与 src-tauri/src/update.rs 的 "
                "PUBKEY_B64 配对的既有私钥，再重新打包" % KEYFILE
            )
        os.makedirs(KEYDIR, exist_ok=True)
        k = Ed25519PrivateKey.generate()
        pem = k.private_bytes(
            encoding=serialization.Encoding.PEM,
            format=serialization.PrivateFormat.PKCS8,
            encryption_algorithm=serialization.NoEncryption())
        with open(KEYFILE, "wb") as f:
            f.write(pem)
        try:
            os.chmod(KEYFILE, 0o600)
        except OSError:
            pass
        print("生成私钥:", KEYFILE, "（务必离线备份；丢了就没法给老用户自动更新）")
    with open(KEYFILE, "rb") as f:
        return serialization.load_pem_private_key(f.read(), password=None)


def pubkey_b64(key):
    from cryptography.hazmat.primitives import serialization
    raw = key.public_key().public_bytes(
        encoding=serialization.Encoding.Raw, format=serialization.PublicFormat.Raw)
    return base64.b64encode(raw).decode()


def cargo_version():
    """版本唯一来源：src-tauri/Cargo.toml 的 [package] version（A1 删除 tauri.conf.json）。"""
    src = open(os.path.join(ROOT, "src-tauri", "Cargo.toml"), encoding="utf-8").read()
    m = re.search(r'^version = "([^"]+)"', src, re.M)
    assert m, "src-tauri/Cargo.toml 找不到 package version"
    return m.group(1)


def cargo_pubkey_b64():
    """更新端信任根：src-tauri/src/update.rs 的 PUBKEY_B64；打包前必须与私钥公钥一致。"""
    src = open(os.path.join(ROOT, "src-tauri", "src", "update.rs"), encoding="utf-8").read()
    m = re.search(r'PUBKEY_B64\s*:\s*&str\s*=\s*"([^"]+)"', src)
    assert m, "src-tauri/src/update.rs 找不到 PUBKEY_B64"
    return m.group(1)


def verify_pe_version_and_icon(exe, ver):
    """不能只扫 VERSION_MARK 字节串：实际读取 exe 的 VERSIONINFO 与图标资源。"""
    # VERSIONINFO：PowerShell 的 VersionInfo 直接来自 PE 资源表（winres 写入的 FILEVERSION）。
    esc = exe.replace("'", "''")
    v = subprocess.run(
        ["powershell", "-NoProfile", "-Command",
         "$v=(Get-Item -LiteralPath '%s').VersionInfo; [pscustomobject]@{FileVersion=$v.FileVersion;ProductVersion=$v.ProductVersion;ProductName=$v.ProductName} | ConvertTo-Json -Compress" % esc],
        capture_output=True, text=True, encoding="utf-8", check=True).stdout
    info = json.loads(v)
    want = tuple(int(x) for x in ver.split("."))
    for key in ("FileVersion", "ProductVersion"):
        got = tuple(int(x) for x in re.findall(r"\d+", info.get(key) or ""))
        assert got[:len(want)] == want and all(x == 0 for x in got[len(want):]), (
            "PE %s=%r 与发布版本 %s 不一致（%s）" % (key, info.get(key), ver, exe))
    assert (info.get("ProductName") or "").strip() == "Mini Card", "PE ProductName 不是 Mini Card"
    # 图标资源：ExtractIconExW 真从 exe 抽 HICON，数量 >0 且大小图标至少一个非空。
    sh = ctypes.WinDLL("shell32", use_last_error=True)
    us = ctypes.WinDLL("user32")
    sh.ExtractIconExW.argtypes = [wt.LPCWSTR, ctypes.c_int, ctypes.POINTER(ctypes.c_void_p),
                                  ctypes.POINTER(ctypes.c_void_p), wt.UINT]
    sh.ExtractIconExW.restype = wt.UINT
    us.DestroyIcon.argtypes = [ctypes.c_void_p]
    n = sh.ExtractIconExW(exe, -1, None, None, 0)
    assert n > 0, "exe 没有可提取的图标资源"
    big, small = ctypes.c_void_p(), ctypes.c_void_p()
    got = sh.ExtractIconExW(exe, 0, ctypes.byref(big), ctypes.byref(small), 1)
    assert got > 0 and (big.value or small.value), "RT_GROUP_ICON 为空或无法实例化 HICON"
    if big.value:
        us.DestroyIcon(big)
    if small.value:
        us.DestroyIcon(small)
    return {"FileVersion": info.get("FileVersion"), "ProductVersion": info.get("ProductVersion"), "icon_count": n}


def verify_embedded_native(exe_bytes, native_path):
    """内嵌绘制进程内容校验：release exe 必须逐字节含当前 native release 产物（不只看 mtime）。"""
    nat = open(native_path, "rb").read()
    assert len(nat) > 1024 * 1024, "原生绘制进程体积异常：" + native_path
    off = exe_bytes.find(nat)
    assert off >= 0, "exe 未内嵌当前 release 绘制进程 minicard-bin.exe（内容不一致）：%s" % native_path
    return off


def main():
    args = sys.argv[1:]
    mode = args[0] if args else "0.1.0"

    if mode == "genkey":
        key = load_key(create=True)
        print()
        print("把下面这行填进 src-tauri/src/update.rs 的 PUBKEY_B64：")
        print('const PUBKEY_B64: &str = "%s";' % pubkey_b64(key))
        return

    if mode == "pubkey":
        print('const PUBKEY_B64: &str = "%s";' % pubkey_b64(load_key()))
        return

    ver = mode
    assert ver == cargo_version(), "命令行版本 %s != src-tauri/Cargo.toml %s（版本唯一来源在 Cargo.toml）" % (ver, cargo_version())
    outdir = args[1] if len(args) > 1 else os.path.join(ROOT, ".release", ver)
    os.makedirs(outdir, exist_ok=True)
    key = load_key()
    signer_pubkey = pubkey_b64(key)
    trusted_pubkey = cargo_pubkey_b64()
    assert signer_pubkey == trusted_pubkey, (
        "签名私钥对应公钥 %s 与 src-tauri/src/update.rs 的 PUBKEY_B64 不一致；"
        "拒绝用不配对的密钥打包" % signer_pubkey
    )
    # 签名前先过 release 卫生门禁：误用 --features dev-hooks 构建的产物即使版本/PE 正确也拒绝打包。
    try:
        import mc_release_scan
    except ModuleNotFoundError:
        from tools.verify import mc_release_scan
    scan_rc = mc_release_scan.main(["--native", NATIVE_EXE, "--shell", EXE])
    assert scan_rc == 0, "release 卫生字节白名单门禁未通过，拒绝打包/签名（EXE=%s）" % EXE
    assert os.path.exists(EXE), "找不到 release exe：" + EXE
    assert os.path.exists(NATIVE_EXE), "找不到原生绘制进程：" + NATIVE_EXE
    # 2026-11-19 全栈换系统字体：build.rs 只把原生绘制进程嵌进主 exe，不再内嵌字体，
    # 发布包不含字体文件。主 exe 比原生绘制进程旧 = 嵌的是上一版，必须按 native -> shell 重编。
    assert os.path.getmtime(EXE) >= os.path.getmtime(NATIVE_EXE), (
        "mini-card.exe 比原生绘制进程旧，先用 cargo xtask build-release 重编（否则嵌的是旧版）"
    )
    with open(EXE, "rb") as _f:
        _exe_bytes = _f.read()
    off = verify_embedded_native(_exe_bytes, NATIVE_EXE)
    # 防呆：确认 exe 内编的是本次版本，而非上一版。不能用裸版本号字符串——
    # 旧 exe 里也可能因依赖路径（如 http-range-0.1.5）含有相同裸串而误放行。
    # Tauri 把 APPDATA 路径连同 version 编进 exe，形如 "APPDATAmini-card<ver>"，
    # 用它作精确标记：新版本标记必须在、且不能残留上一版本的旧标记。
    _mark = b"APPDATAmini-card" + ver.encode("ascii")
    assert _mark in _exe_bytes, (
        "exe 内未编进版本标记 %s —— 可能取到了旧产物（当前 EXE=%s）" % (_mark.decode(), EXE)
    )
    _all_vers = set(re.findall(rb"mini-card(\d+\.\d+\.\d+)", _exe_bytes))
    assert _all_vers <= {ver.encode("ascii")}, (
        "exe 内残留其它版本标记 %s —— 可能取到了旧产物（当前 EXE=%s）"
        % ([v.decode() for v in _all_vers], EXE)
    )
    pe = verify_pe_version_and_icon(EXE, ver)
    print("PE 资源：FileVersion=%s ProductVersion=%s icons=%d；内嵌绘制进程偏移=%d" % (
        pe["FileVersion"], pe["ProductVersion"], pe["icon_count"], off))
    assert os.path.exists(LICENSE), "找不到 LICENSE：" + LICENSE
    top = "MiniCard-v%s" % ver
    zip_name = "MiniCard-v%s-win-x64.zip" % ver
    zip_path = os.path.join(outdir, zip_name)
    txt = README_TXT.format(ver=ver)

    with zipfile.ZipFile(zip_path, "w", zipfile.ZIP_DEFLATED) as z:
        z.write(EXE, top + "/mini-card.exe")
        z.write(LICENSE, top + "/LICENSE")
        zi = zipfile.ZipInfo(top + "/使用说明.txt", date_time=(2026, 10, 6, 22, 0, 0))
        zi.flag_bits |= 0x800                      # UTF-8 文件名标志位（中文名不乱码）
        zi.compress_type = zipfile.ZIP_DEFLATED
        z.writestr(zi, ("\ufeff" + txt).encode("utf-8"))   # BOM：老记事本当 UTF-8 读

    with zipfile.ZipFile(zip_path) as zz:
        bad_member = zz.testzip()
        assert bad_member is None, "更新包 zip CRC 校验失败：%s" % bad_member

    data = open(zip_path, "rb").read()
    sha = hashlib.sha256(data).hexdigest()
    payload = ("%s|%s" % (ver, sha)).encode()
    sig = base64.b64encode(key.sign(payload)).decode()
    manifest = {
        "version": ver,
        "tag": "v" + ver,
        "asset": zip_name,
        "size": len(data),
        "sha256": sha,
        "sig": sig,
        "pubkey": signer_pubkey,
        "signed": "ed25519(version|sha256), base64",
    }
    mpath = os.path.join(outdir, "latest.json")
    with open(mpath, "w", encoding="utf-8", newline="\n") as f:
        f.write(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n")

    with zipfile.ZipFile(zip_path) as zz:
        print("->", zip_path, "%.2f MB" % (len(data) / 1048576.0))
        print("   包  sha256:", sha)
        print("   内 exe    :", hashlib.sha256(zz.read(top + "/mini-card.exe")).hexdigest()[:24])
        print("   testzip   : OK")
        print("   内 LICENSE :", hashlib.sha256(zz.read(top + "/LICENSE")).hexdigest()[:24])
    print("->", mpath, "(sig %d 字符)" % len(sig))
    print()
    print("上传这两个文件到 Release（同一个 tag）：")
    print("   ", zip_name)
    print("    latest.json")


if __name__ == "__main__":
    main()
