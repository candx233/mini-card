#!/usr/bin/env python
# -*- coding: utf-8 -*-
"""自更新端到端测试（假 API + 沙箱 exe，不动用户装的那份）。F0 Part B 原生重写版。

触发改原生（旧版等 WebView2 CDP 9334 + window.__TAURI__.core.invoke，本仓产品已零 WebView2）：
沙箱 debug exe 启动时带 env 钩子（仅 debug 构建生效，release 完全忽略，见 native_main.rs）：
  MC_UPDATE_API=http://127.0.0.1:<port>/releases/latest  （update.rs 仅 debug 读）
  MC_UPDATE_AUTO_INSTALL=1      主窗建好后自动调一次 begin_update_install()（等价点设置页更新按钮）
  MC_UPDATE_RESULT_FILE=<path>  自动触发写 STARTED、最终 Err 写错误原文、Ok 写 OK
                                （Ok 与 update_install 内的 quit() 竞速，可能来不及写，只作辅助）
  MC_ALLOW_MULTI=1              允许与正式实例并存启动沙箱
等待信号全部轮询：结果文件、reqlog、沙箱进程存活/退出、沙箱 exe sha256（带总超时），不再需要 node/CDP。

五个场景（假包/TEST_VER+1/沙箱位置/26s 判据沿用；A1 起假 API 的 badsha 与 good 隔离断言更新）：
  1 good     —— 正常替换：沙箱 exe 应变成「假更新包」里的 exe、26s 后新版进程仍存活
  2 badsig   —— 签名被改坏：应在**下载之前**就拒绝（服务器不该收到 /pkg.zip）
  3 badsha   —— 清单 sha 改成 0 后用同一把真钥**重签**（A1 补洞）：验签通过、实际下载，
                最终由下载后的 sha256 比对拒绝，exe 不动（真正覆盖 sha 分支）
  4 badzip   —— 清单 sha/签名都对，但服务出去的字节被改坏：下载后 sha256 校验失败、exe 不动
  5 readonly —— 程序（沙箱）目录只读：提前报「程序目录不可写」
结果文本判据读不到时（结果文件缺失/只有 STARTED）的回退组合判据（写明在此）：
  - badsig：reqlog 收到 /latest.json、没收到 /pkg.zip 且 exe 未变
    （该阶段的失败只可能来自版本/公钥/签名校验，清单本身是测试服务器现生成的合法结构）
  - badsha/badzip：reqlog 收到 /pkg.zip 且 exe 未变（下载已发生、替换没发生 → 卡在下载后 sha256 校验）
  - readonly：reqlog 收到 /latest.json、没收到 /pkg.zip 且 exe 未变
    （update.rs 在下载前查目录可写；此阶段只剩该检查能让它停下且不下载）

前提处理（旧脚本 kill_all 口径的原生版）：开跑前若检测到非沙箱的 mini-card.exe 在跑
（正式 release 实例，属预期占用），默认模式打印日志后停机它与其 minicard-bin 子进程（按 pid 树杀，
只动被检测到的 pid），全部场景结束（含异常 finally）时用 release exe 路径拉回正式实例并核验列进程在。
--no-restore 关闭这对停机/拉回。最终候选做发版门禁时，应先让它走正常退出握手落盘退出，再跑默认完整
五场景；不要用默认模式强停正式实例，也不要用 --no-restore 在正式实例仍持锁时期待 good 通过。

注意：沙箱子进程环境会被 good 场景拉起的新版 release 实例继承（MC_ALLOW_MULTI 等），
release 构建忽略全部 MC_UPDATE_* 钩子，不会二次自动安装；release 同样忽略仅 debug 的 MC_ALLOW_MULTI，
新版 release 按正常单实例规则等待全局互斥锁（--after-update 最多等 20s 后自行退出）。因此若跑前有正式
release 实例在运行，good 会在替换后因看不到仍存活的沙箱新版而 FAIL（2026-12-19 实测 4/5）；完整五场景
要求正式实例不在运行时执行默认模式（运行细节见 tools/verify/README.md）。

用法（在仓库根目录）：python tools/verify/mc_update_e2e.py [good|badsig|badsha|badzip|readonly ...] [--no-restore]
不带场景默认全跑五场景。隔离工作目录为 .release/<version>/e2e（本地忽略）；
调试 exe 与正式 release exe 都按本仓库相对定位，不再引用本机固定路径。
"""
import ctypes
import ctypes.wintypes as wt
import getpass
import hashlib
import os
import re
import shutil
import subprocess
import sys
import time
import zipfile
from pathlib import Path

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = str(Path(__file__).resolve().parents[2])


def _cargo_version_tuple():
    src = open(os.path.join(ROOT, "src-tauri", "Cargo.toml"), encoding="utf-8").read()
    m = re.search(r'^version = "(\d+)\.(\d+)\.(\d+)"', src, re.M)
    assert m, "src-tauri/Cargo.toml 找不到 package version"
    return tuple(int(x) for x in m.groups())


VERSION_TUPLE = _cargo_version_tuple()
VERSION = "%d.%d.%d" % VERSION_TUPLE
SCRATCH = os.path.join(ROOT, ".release", VERSION)
WORK = os.path.join(SCRATCH, "e2e")
SANDBOX = os.path.join(WORK, "sandbox")
DEBUG_EXE = os.path.join(ROOT, "src-tauri", "target", "debug", "mini-card.exe")
RELEASE_EXE = os.path.join(ROOT, "src-tauri", "target", "release", "mini-card.exe")
PY = sys.executable
_USER = os.environ.get("USERNAME") or getpass.getuser()
PORT = 8700 + (os.getpid() % 200)   # 每次跑换个端口，避免上一轮孤儿服务器占着


# 假 API 报的版本 = 应用版本 +1（应用侧要求 ver > cur 才肯更新；
# 版本号一涨、这里不跟着涨，good 场景就会在「当前已是最新版本」早早退出）。
def _next_ver():
    a, b, c = VERSION_TUPLE
    return "%d.%d.%d" % (a, b, c + 1)


TEST_VER = _next_ver()


def sh(cmd, **kw):
    return subprocess.run(cmd, shell=True, capture_output=True, text=True, **kw)


def sha256(p):
    return hashlib.sha256(open(p, "rb").read()).hexdigest()


def procs_parsed():
    """[(pid, exe_path)]：路径过滤靠它，绝不按名无差别杀（会误杀正式实例）。"""
    out = sh('powershell -NoProfile -Command "Get-CimInstance Win32_Process -Filter \\"Name=\'mini-card.exe\'\\" | '
             'ForEach-Object { $_.ProcessId.ToString() + \' | \' + $_.ExecutablePath }"').stdout
    res = []
    for l in out.splitlines():
        l = l.strip()
        if " | " in l:
            pid_s, path = l.split(" | ", 1)
            try:
                res.append((int(pid_s), path.strip()))
            except ValueError:
                pass
    return res


def procs():
    return ["%d | %s" % (pid, path) for pid, path in procs_parsed()]


def _is_sandbox_path(path):
    return path.lower().startswith(SANDBOX.lower())


def kill_pid_tree(pid):
    subprocess.run(["taskkill", "/PID", str(pid), "/T", "/F"], capture_output=True, text=True)


def kill_sandbox():
    """只杀沙箱路径的 mini-card.exe 及其子树（它拉起的 minicard-bin）；返回杀掉的 pid 列表。"""
    killed = []
    for pid, path in procs_parsed():
        if _is_sandbox_path(path):
            kill_pid_tree(pid)
            killed.append(pid)
    if killed:
        time.sleep(1.5)
    return killed


def formal_procs():
    return [(pid, path) for pid, path in procs_parsed() if not _is_sandbox_path(path)]


def stop_formal():
    """停掉非沙箱的正式实例（pid 树：壳 + 其 minicard-bin 子进程）。跑台架前日志打印。"""
    stopped = []
    for pid, path in formal_procs():
        print("检测到正式实例 pid=%d path=%s，将停机跑台架、结束拉回" % (pid, path))
        kill_pid_tree(pid)
        stopped.append(pid)
    if stopped:
        time.sleep(2)
    return stopped


def restore_formal(stopped_pids):
    """用 release exe 路径拉回正式实例并核验它在进程列表里。"""
    if not stopped_pids:
        return None
    if not os.path.exists(RELEASE_EXE):
        print("⚠️ 无法拉回正式实例：release exe 不存在 %s" % RELEASE_EXE)
        return None
    sh('powershell -NoProfile -Command "Start-Process -FilePath \'%s\'"' % RELEASE_EXE)
    for _ in range(30):
        time.sleep(0.5)
        for pid, path in procs_parsed():
            if path.lower() == RELEASE_EXE.lower():
                print("正式实例已拉回 pid=%d path=%s" % (pid, path))
                return pid
    print("⚠️ 拉回后 15s 内正式实例不在进程列表里（再手动双击 release exe）:", procs())
    return None


def make_pkg(path, exe_source):
    """假更新包：MiniCard-v0.1.1/mini-card.exe（= 指定 exe）+ 使用说明.txt"""
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        z.write(exe_source, "MiniCard-v0.1.1/mini-card.exe")
        zi = zipfile.ZipInfo("MiniCard-v0.1.1/使用说明.txt")
        zi.flag_bits |= 0x800
        z.writestr(zi, "\ufeffMini Card v0.1.1 测试说明书\r\n".encode("utf-8"))


def kill_orphan_servers():
    # 上一轮崩掉可能遗留孤儿服务器占端口（真踩过：整轮测的都是旧包）；端口随机之外再按命令行特征清一遍
    script = ("Get-CimInstance Win32_Process | Where-Object { $_.Name -eq 'python.exe' -and "
              "$_.CommandLine -like '*mc_update_test_server*' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }")
    subprocess.run(["powershell", "-NoProfile", "-Command", script], capture_output=True)


def start_server(mode, reqlog):
    kill_orphan_servers()   # 上一轮崩了可能留下孤儿服务器占端口（本轮真踩过：整轮测的都是旧包）
    p = subprocess.Popen([PY, os.path.join(HERE, "mc_update_test_server.py"), str(PORT),
                          os.path.join(WORK, "pkg.zip"), mode, reqlog],
                         stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                         env=dict(os.environ, MC_TEST_VER=TEST_VER))
    for _ in range(20):
        time.sleep(0.4)
        if "200" in sh('curl -s -o NUL -w "%%{http_code}" http://127.0.0.1:%d/releases/latest' % PORT).stdout:
            return p
    print("      ⚠️ 假 API 没起来：", p.stdout.read()[:200] if p.stdout else "")
    return p


def reset_sandbox():
    # 上一轮的沙箱实例可能还在跑（exe 被锁）→ 先杀干净再重建
    subprocess.run(["icacls", SANDBOX, "/reset"], capture_output=True)   # 清掉上一轮可能残留的 deny
    for _ in range(5):
        kill_sandbox()
        shutil.rmtree(SANDBOX, ignore_errors=True)
        if not os.path.exists(SANDBOX):
            break
        time.sleep(1.5)
    os.makedirs(SANDBOX, exist_ok=True)
    shutil.copyfile(DEBUG_EXE, os.path.join(SANDBOX, "mini-card.exe"))
    got = sha256(os.path.join(SANDBOX, "mini-card.exe"))
    assert got == sha256(DEBUG_EXE), "沙箱没恢复成 debug exe（可能还有进程占着）"
    return got


def read_result(path):
    try:
        return open(path, encoding="utf-8").read().strip()
    except OSError:
        return ""


GOOD_CARD_POS = ("333.5", "221.25")
GOOD_DOCK_ID = "a1-update-probe"


def _quit_shell_pid(pid):
    """向指定 pid 的 A1 壳隐藏窗投 WM_APP_QUIT（0x8223），走统一退出落盘。"""
    u = ctypes.WinDLL("user32", use_last_error=True)
    u.FindWindowW.argtypes = [wt.LPCWSTR, wt.LPCWSTR]
    u.FindWindowW.restype = wt.HWND
    u.GetWindowThreadProcessId.argtypes = [wt.HWND, ctypes.POINTER(wt.DWORD)]
    u.PostMessageW.argtypes = [wt.HWND, wt.UINT, wt.WPARAM, wt.LPARAM]
    h = u.FindWindowW("MiniCardShellMailbox", "Mini Card Shell")
    if not h:
        return False
    wpid = wt.DWORD()
    u.GetWindowThreadProcessId(h, ctypes.byref(wpid))
    if wpid.value != pid:
        return False
    return bool(u.PostMessageW(h, 0x8000 + 0x223, 0, 0))


def seed_good_cfg(cfg_dir):
    """good 场景隔离配置先正常起停一次 debug 壳生成五段文件，再写入可辨认的卡片位置与 Dock 条目。"""
    shutil.rmtree(cfg_dir, ignore_errors=True)
    os.makedirs(cfg_dir, exist_ok=True)
    env = dict(os.environ)
    for k in ("MC_UPDATE_API", "MC_UPDATE_AUTO_INSTALL", "MC_UPDATE_RESULT_FILE"):
        env.pop(k, None)
    env.update({"MC_ALLOW_MULTI": "1", "MC_CONFIG_DIR": cfg_dir, "MC_LIVE_INSTANCE": "e2e_seed"})
    proc = subprocess.Popen([DEBUG_EXE], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        need = ("settings.toml", "cards.toml", "dock.toml", "runtime.toml", "window.toml")
        for _ in range(80):
            if proc.poll() is not None:
                raise RuntimeError("seed shell exited early rc=%s" % proc.returncode)
            if all(os.path.exists(os.path.join(cfg_dir, n)) for n in need):
                break
            time.sleep(0.1)
        else:
            raise RuntimeError("seed shell 未在 8s 内生成五段配置")
        time.sleep(0.8)  # 让绘制进程完成首轮写回稳定再退出
        assert _quit_shell_pid(proc.pid), "seed shell 隐藏窗未找到"
        proc.wait(timeout=8)
    finally:
        if proc.poll() is None:
            kill_pid_tree(proc.pid)
    cards_p = os.path.join(cfg_dir, "cards.toml")
    txt = open(cards_p, encoding="utf-8").read()
    old = "pos = [\n    80.0,\n    80.0,\n]"
    assert old in txt, "seed cards.toml 不含预期默认位置"
    txt = txt.replace(old, "pos = [\n    %s,\n    %s,\n]" % GOOD_CARD_POS, 1)
    open(cards_p, "w", encoding="utf-8", newline="\n").write(txt)
    dock_p = os.path.join(cfg_dir, "dock.toml")
    dtxt = open(dock_p, encoding="utf-8").read()
    dtxt += (
        '\n[[dock.items]]\nargs = ""\ndivider_before = false\nicon = ""\nid = "%s"\n'
        'name = "A1 更新保留探针"\npath = "C:\\\\Windows\\\\System32\\\\notepad.exe"\n' % GOOD_DOCK_ID
    )
    open(dock_p, "w", encoding="utf-8", newline="\n").write(dtxt)


def start_sandbox(result_file, cfg_dir, live_suffix):
    """原生启动沙箱：env 钩子触发自动安装（每场景独立 MC_CONFIG_DIR / live 锁后缀）。"""
    exe = os.path.join(SANDBOX, "mini-card.exe")
    env = dict(os.environ)
    env.update({
        "MC_UPDATE_API": "http://127.0.0.1:%d/releases/latest" % PORT,
        "MC_UPDATE_AUTO_INSTALL": "1",
        "MC_UPDATE_RESULT_FILE": result_file,
        "MC_ALLOW_MULTI": "1",
        "MC_CONFIG_DIR": cfg_dir,
        "MC_LIVE_INSTANCE": live_suffix,
    })
    env.pop("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", None)
    try:
        os.remove(result_file)
    except OSError:
        pass
    proc = subprocess.Popen([exe], env=env, cwd=SANDBOX,
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    # 等自动触发信号（结果文件出现 STARTED/终值）或进程异常退出，总超时 30s
    for _ in range(120):
        time.sleep(0.25)
        if read_result(result_file):
            return proc
        if proc.poll() is not None:
            print("      沙箱进程在触发前退出，exit=%s；进程列表: %s" % (proc.returncode, procs()))
            return None
    print("      30s 内结果文件无信号（自动触发钩子没生效？）；进程列表: %s" % procs())
    return None


def scenario(mode, expect_kw, readonly=False):
    reqlog = os.path.join(WORK, "req_%s.log" % mode)
    result_file = os.path.join(WORK, "result_%s.txt" % mode)
    cfg_dir = os.path.join(WORK, "cfg_%s" % mode)
    shutil.rmtree(cfg_dir, ignore_errors=True)
    os.makedirs(cfg_dir, exist_ok=True)
    kill_sandbox()
    before = reset_sandbox()
    if mode == "good":
        seed_good_cfg(cfg_dir)
    if readonly:
        subprocess.run(["icacls", SANDBOX, "/deny", _USER + ":(W)"], capture_output=True)
    srv = start_server(mode, reqlog)
    proc = start_sandbox(result_file, cfg_dir, "e2e_%s_%d" % (mode, os.getpid()))
    if proc is None:
        srv.kill()
        if readonly:
            subprocess.run(["icacls", SANDBOX, "/remove:d", _USER], capture_output=True)
            subprocess.run(["icacls", SANDBOX, "/reset"], capture_output=True)
        return {"mode": mode, "ok": False, "detail": "沙箱没起来（30s 内结果文件无信号或进程早退）"}
    t_start = time.time()
    # 等终局信号：非 good 等结果文件出现 Err 原文（ != STARTED ）；good 等旧进程退出/结果 OK/总超时。
    # 「good」要等过单实例锁的等待上限（20s）：只等 9s 会漏掉「新实例等锁等死」这类 bug
    # （2026-10-13 就是这么漏的：9s 时新实例还活着，20s 才自杀）—— 沿用旧脚本 26s 判据。
    deadline_s = 120 if mode == "good" else 75
    while time.time() - t_start < deadline_s:
        res_now = read_result(result_file)
        if mode == "good":
            if res_now == "OK" or proc.poll() is not None:
                break
        else:
            if res_now and res_now != "STARTED":
                break
            if proc.poll() is not None:
                break
        time.sleep(0.25)
    if mode == "good":
        remain = 26 - (time.time() - t_start)
        if remain > 0:
            time.sleep(remain)
    res = read_result(result_file)
    # STARTED 只是「已触发」中间态，不作终局文本；Err 原文/OK 才是终局（OK 可能因 quit 竞速缺席）。
    res_text = res if res not in ("", "STARTED") else ""

    def _safe(fn, dflt):
        try:
            return fn()
        except Exception as e:
            return dflt % type(e).__name__

    after = _safe(lambda: sha256(os.path.join(SANDBOX, "mini-card.exe"))
                  if os.path.exists(os.path.join(SANDBOX, "mini-card.exe")) else "缺失", "%s")
    pkg_hash = sha256(os.path.join(WORK, "pkg.zip"))
    # 包内 exe 的 sha256（断言比这个，不是比 zip 的 sha）
    with zipfile.ZipFile(os.path.join(WORK, "pkg.zip")) as _z:
        pkg_exe = hashlib.sha256(_z.read("MiniCard-v0.1.1/mini-card.exe")).hexdigest()
    reqs = open(reqlog, encoding="utf-8").read() if os.path.exists(reqlog) else ""
    olds = _safe(lambda: [f for f in os.listdir(SANDBOX) if f.lower().startswith("mini-card.old")], "%s")
    live = procs()
    live_sandbox_alive = any(_is_sandbox_path(p) for _, p in procs_parsed())
    # good：新版从隔离 cfg 重新读取后，卡片位置与自定义 Dock 条目必须仍逐项可见（不只是 exe sha）。
    persist_ok, persist_detail = True, ""
    if mode == "good":
        try:
            cards_txt = open(os.path.join(cfg_dir, "cards.toml"), encoding="utf-8").read()
            dock_txt = open(os.path.join(cfg_dir, "dock.toml"), encoding="utf-8").read()
            persist_ok = all(v in cards_txt for v in GOOD_CARD_POS) and ('id = "%s"' % GOOD_DOCK_ID) in dock_txt
            persist_detail = "cards.pos=%s/%s dock.id=%s env.cfg=%s" % (
                GOOD_CARD_POS[0] in cards_txt, GOOD_CARD_POS[1] in cards_txt,
                GOOD_DOCK_ID in dock_txt, cfg_dir)
        except OSError as e:
            persist_ok = False
            persist_detail = "读取落盘配置失败：%s" % e
    srv.kill()
    kill_sandbox()
    if readonly:
        subprocess.run(["icacls", SANDBOX, "/remove:d", _USER], capture_output=True)
        subprocess.run(["icacls", SANDBOX, "/reset"], capture_output=True)
    # 回退组合判据（结果文本缺失时用，见文件头注释）
    combo_before_download = ("/latest.json" in reqs and "/pkg.zip" not in reqs and after == before)
    combo_downloaded = ("/pkg.zip" in reqs and after == before)
    verify = {
        # 注意：old 备份不是判据 —— 新版启动时会跑 cleanup_old_exes 把它清掉（旧进程锁着才留得下），
        # 留没留取决于时序。真正的判据 = 包内 exe 就位 + 26s 后新实例仍存活（见上面注释）。
        "good": lambda: (after == pkg_exe, "沙箱 exe 应等于包内 exe",
                         True, "old 备份（会被新版清掉，不作判据）: %s" % (olds,),
                         live_sandbox_alive, "应从沙箱路径拉起新版且 26s 后仍存活",
                         persist_ok, "新版重启后 cards.toml 卡片位置与 dock.toml 自定义条目均保留（%s）" % persist_detail),
        "badsig": lambda: ((("签名" in res_text) or ("篡改" in res_text) or combo_before_download),
                          "应报签名问题（结果文件原文；缺失时 reqlog+exe未变组合判据）",
                          "/pkg.zip" not in reqs, "不该下载包", after == before, "exe 不该动"),
        # A1 补洞：fake server 对「改坏的 sha」用同一把真钥重新签名 → 清单验签通过、必须下载，
        # 最后由下载后的 sha256 比对拒绝（不再被签名层提前挡下，真正覆盖 sha 分支）。
        "badsha": lambda: (("sha256" in res_text or ("校验失败" in res_text and "/pkg.zip" in reqs)),
                           "应报 sha256 校验失败（验签通过后下载，由内容哈希拒绝）",
                           "/pkg.zip" in reqs, "应已下载更新包（走到 sha 比对）", after == before, "exe 不该动"),
        "badzip": lambda: (("sha256" in res_text or combo_downloaded), "应报下载文件与清单不一致（结果文件原文；缺失时组合判据）",
                           "/pkg.zip" in reqs, "应该下载了包", after == before, "exe 不该动"),
        "readonly": lambda: (("不可写" in res_text or combo_before_download), "应报目录不可写（结果文件原文；缺失时组合判据）",
                             after == before, "exe 不该动"),
    }[mode]()
    checks = []
    for i in range(0, len(verify), 2):
        checks.append((bool(verify[i]), verify[i + 1]))
    ok = all(c[0] for c in checks)
    return {"mode": mode, "ok": ok, "result": (res or res_text)[:200], "reqs": reqs.replace("\n", " ").strip()[:160],
            "old_files": olds, "live": [l for l in live][:3], "checks": checks,
            "after": after[:16], "pkg": pkg_hash[:16], "pkg_exe": pkg_exe[:16]}


def main():
    try:
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    except Exception:
        pass
    argv = sys.argv[1:]
    no_restore = "--no-restore" in argv
    only = [a for a in argv if a in ("good", "badsig", "badsha", "badzip", "readonly")]
    modes = only or ["good", "badsig", "badsha", "badzip", "readonly"]
    os.makedirs(WORK, exist_ok=True)
    stopped_formal = []
    report = []
    try:
        if no_restore:
            if formal_procs():
                print("--no-restore：不会停机/拉回正式实例，正式实例留着跑（沙箱靠 MC_ALLOW_MULTI 并存）:",
                      procs())
        else:
            stopped_formal = stop_formal()
        make_pkg(os.path.join(WORK, "pkg.zip"), RELEASE_EXE)
        for mode in modes:
            r = scenario(mode, "", readonly=(mode == "readonly"))
            report.append(r)
            print("[%s] %s  result=%s" % ("PASS" if r["ok"] else "FAIL", r["mode"],
                                         r.get("result", r.get("detail", ""))[:120]))
    finally:
        kill_sandbox()
        kill_orphan_servers()
        if stopped_formal and not no_restore:
            restore_formal(stopped_formal)

    print("=" * 78)
    for r in report:
        print("[%s] %s" % ("PASS" if r["ok"] else "FAIL", r["mode"]))
        if "detail" in r:
            print("     ", r["detail"])
            continue
        print("      结果文件 →", r["result"] or "(空：STARTED 后无终局文本，OK 与 quit 竞速属预期)")
        print("      服务器收到:", r["reqs"] or "(无)")
        print("      old 备份:", r["old_files"], " 进程:", r["live"])
        print("      exe %s → 包内 exe %s" % (r["after"], r.get("pkg_exe", "")))
        for c, name in r["checks"]:
            print("        %s %s" % ("✓" if c else "✗", name))
    print("=" * 78)
    print("总计：%d/%d 场景通过" % (sum(1 for r in report if r["ok"]), len(report)))
    return 0 if all(r["ok"] for r in report) else 1


if __name__ == "__main__":
    sys.exit(main())
