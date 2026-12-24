//! 自更新（绿色单 exe 形态）：查 Release → 取 latest.json → ed25519 验签 → 下载 zip →
//! sha256 校验 → 解压 → 改名让位 + 覆盖 exe → 启动新版 → 本进程退出。
//!
//! 信任根 = 本文件硬编码的 ed25519 公钥（私钥在打包机 %APPDATA%\mini-card\keys\，
//! 打包脚本 tools/verify/mc_pack_release.py）。签名口径：payload = "<version>|<sha256>"。
//! **先验签、再按清单里的 sha256 校验下载到的 zip**，两条都过才允许动 exe —— 只靠 HTTPS 不够：
//! 这一步替换的是可执行文件。
//!
//! 替换的时序（本机实测过）：Windows 允许**改名**正在运行的 exe、也允许把新 exe 写到原路径，
//! 但不允许删除还在跑的旧文件 → 旧 exe 改名成 mini-card.old*.exe，下次启动时清理。
//! 不需要临时脚本、不需要管理员权限。

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// 进度回调：`(phase, text, got, total)`。A1 起不再经 Tauri 事件总线；更新工作线程把
/// 进度写进 `native_main` 的共享 `UpdateUi` 并 PostMessage 给主窗重绘。
pub type ProgressSink<'a> = &'a (dyn Fn(&str, &str, u64, u64) + Send + Sync);

const RELEASES_API: &str = "https://api.github.com/repos/candx233/mini-card/releases/latest";
const REPO_API: &str = "https://api.github.com/repos/candx233/mini-card";
/// 与打包脚本里的私钥配对（ed25519，32 字节 base64）
const PUBKEY_B64: &str = "BrG25loJP5MVch7Y/KPYp1ADx8L5jGbvkQ+VsrVOwdY=";
const UA: &str = "mini-card";
/// 换新版的重启参数：带它启动时会在拿单实例锁上多等一会儿（老进程正在退出）
pub const ARG_AFTER_UPDATE: &str = "--after-update";

/// 更新源。debug 构建允许用环境变量指到本地假服务做端到端测试；release 里忽略环境变量。
#[cfg(debug_assertions)]
fn releases_api() -> String {
    std::env::var("MC_UPDATE_API").unwrap_or_else(|_| RELEASES_API.to_owned())
}
#[cfg(not(debug_assertions))]
fn releases_api() -> String {
    RELEASES_API.to_owned()
}

fn agent(timeout_secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(timeout_secs)))
        .build()
        .new_agent()
}

fn str_field(v: &serde_json::Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_owned()
}

pub fn ver_tuple(s: &str) -> Vec<u32> {
    s.trim_start_matches(['v', 'V'])
        .split(|c: char| !c.is_ascii_digit())
        .filter(|x| !x.is_empty())
        .filter_map(|x| x.parse::<u32>().ok())
        .collect()
}

/// 仓库是否已公开（区分「没发过 Release」和「还没公开」两种 404）
fn repo_public() -> bool {
    agent(10)
        .get(REPO_API)
        .header("User-Agent", UA)
        .call()
        .is_ok()
}

pub fn fetch_latest_release() -> Result<serde_json::Value, String> {
    match agent(15)
        .get(releases_api())
        .header("User-Agent", UA)
        .header("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(mut r) => {
            let text = r
                .body_mut()
                .read_to_string()
                .map_err(|e| format!("读取响应失败：{e}"))?;
            serde_json::from_str(&text).map_err(|e| format!("解析响应失败：{e}"))
        }
        Err(ureq::Error::StatusCode(404)) => {
            if repo_public() {
                Err("仓库已公开，但还没发布过 Release".to_owned())
            } else {
                Err("拿不到发布信息：仓库尚未公开（或不存在）".to_owned())
            }
        }
        Err(ureq::Error::StatusCode(code)) => Err(format!("GitHub 返回 {code}")),
        Err(e) => Err(format!("网络请求失败：{e}")),
    }
}

/// 查一次：有新版回 has_new=true（界面用）
pub fn check(current: &str) -> Result<serde_json::Value, String> {
    let v = fetch_latest_release()?;
    Ok(summarize_release(current, &v))
}

/// 把 GitHub Release JSON 收敛成界面需要的字段（纯函数，不联网，便于单测）。
fn summarize_release(current: &str, v: &serde_json::Value) -> serde_json::Value {
    let tag = str_field(&v, "tag_name");
    let url = str_field(&v, "html_url");
    let notes = str_field(&v, "body")
        .lines()
        .next()
        .unwrap_or("")
        .to_owned();
    let assets = v
        .get("assets")
        .and_then(|a| a.as_array())
        .cloned()
        .unwrap_or_default();
    let zip_name = assets
        .iter()
        .filter_map(|a| a.get("name").and_then(|n| n.as_str()))
        .find(|n| n.to_ascii_lowercase().ends_with(".zip"))
        .unwrap_or("")
        .to_owned();
    let zip_size = assets
        .iter()
        .find(|a| str_field(a, "name") == zip_name)
        .and_then(|a| a.get("size").and_then(|s| s.as_u64()))
        .unwrap_or(0);
    let has_manifest = assets.iter().any(|a| str_field(a, "name") == "latest.json");
    let has_new = !tag.is_empty() && ver_tuple(&tag) > ver_tuple(current);
    serde_json::json!({
        "current": current,
        "latest": tag,
        "url": url,
        "notes": notes,
        "has_new": has_new,
        "zip_name": zip_name,
        "zip_size": zip_size,
        "can_update": has_new && has_manifest,
    })
}

fn emit_progress(progress: ProgressSink<'_>, phase: &str, text: &str, got: u64, total: u64) {
    progress(phase, text, got, total);
}

// ─── 校验 ───

#[derive(serde::Deserialize)]
struct Manifest {
    version: String,
    #[serde(default)]
    asset: String,
    #[serde(default)]
    size: u64,
    sha256: String,
    sig: String,
    #[serde(default)]
    pubkey: String,
}

fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(s.trim())
        .map_err(|e| format!("base64 解码失败：{e}"))
}

/// 验签：payload = "<version>|<sha256>"
fn verify_manifest(man: &Manifest) -> Result<(), String> {
    verify_manifest_with_key(man, PUBKEY_B64)
}

/// 与 `verify_manifest` 同口径，但信任根由参数注入（单测用固定夹具公钥，不碰生产私钥）。
fn verify_manifest_with_key(man: &Manifest, trusted_pubkey_b64: &str) -> Result<(), String> {
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    if !man.pubkey.is_empty() && man.pubkey != trusted_pubkey_b64 {
        return Err("更新清单用的公钥与内置公钥不一致".to_owned());
    }
    let pk = b64_decode(trusted_pubkey_b64)?;
    let pk: [u8; 32] = pk
        .as_slice()
        .try_into()
        .map_err(|_| "内置公钥长度不对".to_owned())?;
    let vk = VerifyingKey::from_bytes(&pk).map_err(|e| format!("内置公钥无效：{e}"))?;
    let sig_bytes = b64_decode(&man.sig)?;
    let sig = Signature::from_slice(&sig_bytes).map_err(|e| format!("签名格式不对：{e}"))?;
    let payload = format!("{}|{}", man.version, man.sha256);
    vk.verify(payload.as_bytes(), &sig)
        .map_err(|_| "签名校验失败：更新包不是官方签名（可能被篡改）".to_owned())
}

fn sha256_file(p: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(p).map_err(|e| format!("打开下载文件失败：{e}"))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("读取失败：{e}"))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}

/// 目标目录可写？（更新要往 exe 所在目录写文件；Program Files 之类会失败，提前给明确提示）
fn dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".mc-write-test-{}", std::process::id()));
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

// ─── 下载 / 解压 ───

fn http_get_string(url: &str) -> Result<String, String> {
    agent(20)
        .get(url)
        .header("User-Agent", UA)
        .call()
        .map_err(|e| format!("请求失败：{e}"))?
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("读取响应失败：{e}"))
}

fn download(
    url: &str,
    dest: &Path,
    expect: u64,
    progress: ProgressSink<'_>,
) -> Result<u64, String> {
    let mut resp = agent(120)
        .get(url)
        .header("User-Agent", UA)
        .call()
        .map_err(|e| format!("下载失败：{e}"))?;
    let total = resp.body().content_length().unwrap_or(expect);
    let mut reader = resp.body_mut().as_reader();
    let mut f = std::fs::File::create(dest).map_err(|e| format!("写临时文件失败：{e}"))?;
    let mut buf = vec![0u8; 128 * 1024];
    let mut got: u64 = 0;
    let mut last = 0u64;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("下载中断：{e}"))?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n])
            .map_err(|e| format!("写盘失败：{e}"))?;
        got += n as u64;
        if got - last >= 512 * 1024 {
            last = got;
            emit_progress(progress, "download", "正在下载更新包…", got, total);
        }
    }
    f.flush().ok();
    if expect > 0 && got != expect {
        return Err(format!("下载不完整：拿到 {got} 字节，清单写的是 {expect}"));
    }
    Ok(got)
}

/// 从 zip 里抽出 mini-card.exe 和 使用说明.txt（条目名形如 MiniCard-v0.1.0/xxx）
fn extract(zip_path: &Path, out_dir: &Path) -> Result<(PathBuf, PathBuf), String> {
    let f = std::fs::File::open(zip_path).map_err(|e| format!("打开 zip 失败：{e}"))?;
    let mut ar = zip::ZipArchive::new(f).map_err(|e| format!("解析 zip 失败：{e}"))?;
    let mut exe: Option<PathBuf> = None;
    let mut txt: Option<PathBuf> = None;
    for i in 0..ar.len() {
        let mut e = ar
            .by_index(i)
            .map_err(|e| format!("读取 zip 条目失败：{e}"))?;
        if e.is_dir() {
            continue;
        }
        let name = e.name().to_owned();
        let base = name.rsplit('/').next().unwrap_or(&name).to_owned();
        let target = if base.eq_ignore_ascii_case("mini-card.exe") {
            Some(out_dir.join("mini-card.exe"))
        } else if base.to_ascii_lowercase().ends_with(".txt") {
            Some(out_dir.join(base))
        } else {
            None
        };
        let Some(tp) = target else { continue };
        let mut out = std::fs::File::create(&tp).map_err(|e| format!("解压写文件失败：{e}"))?;
        std::io::copy(&mut e, &mut out).map_err(|e| format!("解压失败：{e}"))?;
        if tp
            .file_name()
            .map(|n| n.eq_ignore_ascii_case("mini-card.exe"))
            .unwrap_or(false)
        {
            exe = Some(tp);
        } else {
            txt = Some(tp);
        }
    }
    let exe = exe.ok_or("更新包里没有 mini-card.exe")?;
    let txt = txt.unwrap_or_else(|| out_dir.join("使用说明.txt"));
    // 粗校验：PE 文件头
    let head = std::fs::read(&exe).map_err(|e| format!("读解压出来的 exe 失败：{e}"))?;
    if head.len() < 1024 || &head[..2] != b"MZ" {
        return Err("更新包里的 exe 不是可执行文件".to_owned());
    }
    if head.len() < 1024 * 1024 {
        return Err("更新包里的 exe 体积异常（小于 1MB）".to_owned());
    }
    Ok((exe, txt))
}

// ─── 替换 + 重启 ───

/// 把当前 exe 改名让位（运行中也允许改名）；返回备份路径
fn park_current_exe(exe: &Path) -> Result<PathBuf, String> {
    let dir = exe.parent().ok_or("拿不到程序目录")?;
    let mut last_err = String::new();
    for i in 0..8 {
        let name = if i == 0 {
            "mini-card.old.exe".to_owned()
        } else {
            format!("mini-card.old{i}.exe")
        };
        let p = dir.join(&name);
        if p.exists() {
            // 上一轮留下的、可能还被别的进程锁着 → 删不掉就换个名字
            let _ = std::fs::remove_file(&p);
            if p.exists() {
                continue;
            }
        }
        match std::fs::rename(exe, &p) {
            Ok(_) => return Ok(p),
            Err(e) => last_err = e.to_string(),
        }
    }
    Err(format!("无法给当前程序让位（{last_err}）"))
}

fn swap_and_restart(exe: &Path, tmp: &Path) -> Result<(), String> {
    let dir = exe.parent().ok_or("拿不到程序目录")?.to_path_buf();
    let _parked = replace_exe_files(exe, tmp)?;
    // 启动新版（带 --after-update：它在拿单实例锁时会多等一会儿，等本进程退出）
    let started = std::process::Command::new(exe)
        .arg(ARG_AFTER_UPDATE)
        .current_dir(&dir)
        .spawn();
    match started {
        Ok(_) => Ok(()),
        Err(e) => Err(format!("更新已就位，但启动新版失败（手动双击即可）：{e}")),
    }
}

/// 替换文件本身（不启动新进程，便于用临时目录单测正常/回滚路径）：备份旧 exe → 写入新 exe →
/// 仅当目标目录本来就有说明书时覆盖它。返回被改名的旧 exe 备份路径。
fn replace_exe_files(exe: &Path, tmp: &Path) -> Result<PathBuf, String> {
    let dir = exe.parent().ok_or("拿不到程序目录")?.to_path_buf();
    let new_exe = tmp.join("mini-card.exe");
    let parked = park_current_exe(exe)?;
    // 复制新 exe 到原路径；失败要回滚
    if let Err(e) = std::fs::copy(&new_exe, exe) {
        let _ = std::fs::rename(&parked, exe);
        return Err(format!("写入新程序失败（已回滚）：{e}"));
    }
    // 说明书：目标目录里本来有才覆盖（用户没解压它就别硬塞一份）
    let dst_txt = dir.join("使用说明.txt");
    let src_txt = tmp.join("使用说明.txt");
    if dst_txt.exists() && src_txt.exists() {
        let _ = std::fs::copy(&src_txt, &dst_txt);
    }
    Ok(parked)
}

// ─── 主流程 ───

pub fn install(progress: ProgressSink<'_>) -> Result<(), String> {
    // 版本单一来源：src-tauri/Cargo.toml（编译期 CARGO_PKG_VERSION），不再读 Tauri package_info。
    let cur = env!("CARGO_PKG_VERSION").to_owned();
    emit_progress(progress, "check", "正在查询新版本…", 0, 0);
    let rel = fetch_latest_release()?;
    let tag = str_field(&rel, "tag_name");
    let ver = tag.trim_start_matches(['v', 'V']).to_owned();
    if ver.is_empty() {
        return Err("拿不到最新版本号".to_owned());
    }
    if !(ver_tuple(&ver) > ver_tuple(&cur)) {
        return Err(format!("当前已是最新版本（v{cur}）"));
    }

    let assets = rel
        .get("assets")
        .and_then(|a| a.as_array())
        .cloned()
        .unwrap_or_default();
    let find = |name: &str| -> Option<String> {
        assets
            .iter()
            .find(|a| str_field(a, "name") == name)
            .map(|a| str_field(a, "browser_download_url"))
            .filter(|u| !u.is_empty())
    };
    let man_url = find("latest.json")
        .ok_or("这个版本没发布更新清单（latest.json），请到 Release 页手动下载")?;

    emit_progress(progress, "manifest", "正在校验更新包签名…", 0, 0);
    let man_text = http_get_string(&man_url)?;
    let man: Manifest =
        serde_json::from_str(&man_text).map_err(|e| format!("更新清单解析失败：{e}"))?;
    if man.version != ver {
        return Err(format!(
            "清单版本（{}）与 Release（{ver}）不一致",
            man.version
        ));
    }
    verify_manifest(&man)?;

    let zip_name = if !man.asset.is_empty() {
        man.asset.clone()
    } else {
        assets
            .iter()
            .filter_map(|a| a.get("name").and_then(|n| n.as_str()))
            .find(|n| n.to_ascii_lowercase().ends_with(".zip"))
            .ok_or("这个版本没发布 zip 包，请到 Release 页手动下载")?
            .to_owned()
    };
    let zip_url = find(&zip_name).ok_or_else(|| format!("Release 里找不到资产 {zip_name}"))?;

    let exe = std::env::current_exe().map_err(|e| format!("拿不到当前程序路径：{e}"))?;
    let dir = exe.parent().ok_or("拿不到程序目录")?.to_path_buf();
    if !dir_writable(&dir) {
        return Err(format!(
            "程序目录不可写（{}），请到 Release 页手动下载",
            dir.display()
        ));
    }

    let tmp = std::env::temp_dir().join("mini-card-update");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| format!("建临时目录失败：{e}"))?;
    let zip_path = tmp.join("pkg.zip");

    emit_progress(progress, "download", "正在下载更新包…", 0, man.size);
    let got = download(&zip_url, &zip_path, man.size, progress)?;

    emit_progress(progress, "verify", "正在校验下载的文件…", got, got.max(1));
    let sha = sha256_file(&zip_path)?;
    if sha.to_lowercase() != man.sha256.to_lowercase() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err("校验失败：下载到的文件与清单的 sha256 不一致".to_owned());
    }

    emit_progress(progress, "extract", "正在解压…", 0, 0);
    let (_new_exe, _txt) = extract(&zip_path, &tmp)?;

    emit_progress(progress, "swap", "正在替换并重启…", 0, 0);
    swap_and_restart(&exe, &tmp)?;
    let _ = std::fs::remove_file(&zip_path);
    Ok(())
}

/// 启动时清理上一轮更新留下的 mini-card.old*.exe（旧进程刚退出的那会儿还锁着，删不掉就留着）
fn is_old_exe_name(name: &str) -> bool {
    let name = name.to_lowercase();
    name.starts_with("mini-card.old") && name.ends_with(".exe")
}

pub fn cleanup_old_exes() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else { return };
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let raw_name = e.file_name();
        let name = raw_name.to_string_lossy();
        if is_old_exe_name(&name) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use ed25519_dalek::{Signer, SigningKey, VerifyingKey};

    use super::*;

    /// 单测临时目录：`%TEMP%` 下按进程 + 序号隔离，Drop 时清理；不碰用户配置/程序目录。
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "mini-card-update-test-{}-{tag}-{seq}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("创建单测临时目录");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 固定测试夹具私钥（仅单测；与发布私钥/内置公钥无关）。
    fn fixture_signing_key() -> SigningKey {
        SigningKey::from_bytes(&[0x42u8; 32])
    }

    fn fixture_pubkey_b64(sk: &SigningKey) -> String {
        STANDARD.encode(sk.verifying_key().to_bytes())
    }

    fn fixture_manifest(version: &str, sha256: &str, sk: &SigningKey, pubkey: &str) -> Manifest {
        let payload = format!("{version}|{sha256}");
        Manifest {
            version: version.to_owned(),
            asset: String::new(),
            size: 0,
            sha256: sha256.to_owned(),
            sig: STANDARD.encode(sk.sign(payload.as_bytes()).to_bytes()),
            pubkey: pubkey.to_owned(),
        }
    }

    fn sha_fixture() -> String {
        "ab".repeat(32)
    }

    fn fake_exe(len: usize) -> Vec<u8> {
        let mut bytes = vec![0u8; len];
        assert!(len >= 2);
        bytes[..2].copy_from_slice(b"MZ");
        bytes
    }

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = std::fs::File::create(path).expect("创建 zip 夹具");
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, data) in entries {
            writer.start_file(*name, options).expect("写入 zip 条目");
            writer.write_all(data).expect("写入 zip 数据");
        }
        writer.finish().expect("完成 zip 夹具");
    }

    #[test]
    fn version_tuple_orders_tags_like_semver() {
        assert_eq!(ver_tuple("v0.1.7"), vec![0, 1, 7]);
        assert_eq!(ver_tuple("V1.2.10"), vec![1, 2, 10]);
        assert_eq!(ver_tuple("0.2.0"), vec![0, 2, 0]);
        assert_eq!(ver_tuple("v1.2.3-beta.4"), vec![1, 2, 3, 4]);
        assert_eq!(ver_tuple("v1..2"), vec![1, 2]);
        assert!(ver_tuple("v").is_empty());
        assert!(ver_tuple("").is_empty());
        assert!(ver_tuple("v0.1.10") > ver_tuple("0.1.9"));
        assert!(ver_tuple("v0.2.0") > ver_tuple("v0.1.7"));
        assert!(!(ver_tuple("v0.1.7") > ver_tuple("0.1.7")));
    }

    #[test]
    fn base64_decode_trims_whitespace_and_rejects_garbage() {
        assert_eq!(b64_decode(" aGVsbG8=\n").unwrap(), b"hello");
        assert!(b64_decode("").unwrap().is_empty());
        let err = b64_decode("not base64!!").unwrap_err();
        assert!(err.contains("base64 解码失败"), "unexpected error: {err}");
    }

    #[test]
    fn str_field_returns_empty_for_missing_or_non_string() {
        let v = serde_json::json!({"s": "x", "n": 7, "null": null, "arr": []});
        assert_eq!(str_field(&v, "s"), "x");
        assert_eq!(str_field(&v, "missing"), "");
        assert_eq!(str_field(&v, "n"), "");
        assert_eq!(str_field(&v, "null"), "");
        assert_eq!(str_field(&v, "arr"), "");
    }

    #[test]
    fn embedded_release_pubkey_is_a_valid_32_byte_ed25519_key() {
        let raw = b64_decode(PUBKEY_B64).expect("内置公钥必须是合法 base64");
        let bytes: [u8; 32] = raw.as_slice().try_into().expect("内置公钥必须是 32 字节");
        VerifyingKey::from_bytes(&bytes).expect("内置公钥必须是合法 ed25519 公钥");
    }

    #[test]
    fn manifest_signature_accepts_fixture_signed_payload() {
        let sk = fixture_signing_key();
        let pk = fixture_pubkey_b64(&sk);
        let sha = sha_fixture();
        // 显式声明公钥与留空（旧清单）都接受；信任根始终是参数传入的 pubkey。
        let explicit = fixture_manifest("0.2.0", &sha, &sk, &pk);
        verify_manifest_with_key(&explicit, &pk).expect("夹具签名应通过");
        let mut legacy = fixture_manifest("0.2.0", &sha, &sk, "");
        legacy.pubkey.clear();
        verify_manifest_with_key(&legacy, &pk).expect("空 pubkey 字段沿用内置信任根");
    }

    #[test]
    fn manifest_signature_rejects_tampered_payload_and_wrong_key() {
        let sk = fixture_signing_key();
        let pk = fixture_pubkey_b64(&sk);
        let sha = sha_fixture();

        let mut tampered_sha = fixture_manifest("0.2.0", &sha, &sk, "");
        tampered_sha.sha256 = "cd".repeat(32);
        assert_eq!(
            verify_manifest_with_key(&tampered_sha, &pk).unwrap_err(),
            "签名校验失败：更新包不是官方签名（可能被篡改）"
        );

        let mut tampered_version = fixture_manifest("0.2.0", &sha, &sk, "");
        tampered_version.version = "0.2.1".into();
        assert_eq!(
            verify_manifest_with_key(&tampered_version, &pk).unwrap_err(),
            "签名校验失败：更新包不是官方签名（可能被篡改）"
        );

        let other_sk = SigningKey::from_bytes(&[0x24u8; 32]);
        let forged = fixture_manifest("0.2.0", &sha, &other_sk, "");
        assert_eq!(
            verify_manifest_with_key(&forged, &pk).unwrap_err(),
            "签名校验失败：更新包不是官方签名（可能被篡改）"
        );
    }

    #[test]
    fn manifest_validation_rejects_pubkey_mismatch_and_malformed_fields() {
        let sk = fixture_signing_key();
        let pk = fixture_pubkey_b64(&sk);
        let sha = sha_fixture();

        let mut mismatch = fixture_manifest("0.2.0", &sha, &sk, "AAAA");
        assert_eq!(
            verify_manifest_with_key(&mismatch, &pk).unwrap_err(),
            "更新清单用的公钥与内置公钥不一致"
        );
        mismatch.pubkey = pk.clone();
        assert!(verify_manifest_with_key(&mismatch, &pk).is_ok());

        let mut bad_b64 = fixture_manifest("0.2.0", &sha, &sk, &pk);
        bad_b64.sig = "%%% not base64 %%%".into();
        assert!(verify_manifest_with_key(&bad_b64, &pk)
            .unwrap_err()
            .contains("base64 解码失败"));

        let mut short_sig = fixture_manifest("0.2.0", &sha, &sk, &pk);
        short_sig.sig = STANDARD.encode([0u8; 10]);
        assert!(
            verify_manifest_with_key(&short_sig, &pk)
                .unwrap_err()
                .starts_with("签名格式不对："),
            "短签名应被拒绝为格式不对"
        );

        let good = fixture_manifest("0.2.0", &sha, &sk, "");
        assert!(verify_manifest_with_key(&good, "AAAA")
            .unwrap_err()
            .contains("内置公钥长度不对"));
    }

    #[test]
    fn production_verify_manifest_uses_embedded_key_not_fixture_key() {
        let sk = fixture_signing_key();
        let fixture_pk = fixture_pubkey_b64(&sk);
        // 声明为夹具公钥会被内置公钥一致性检查拦住；留空则栽在验签上。
        let declares_fixture = fixture_manifest("0.2.0", &sha_fixture(), &sk, &fixture_pk);
        assert_eq!(
            verify_manifest(&declares_fixture).unwrap_err(),
            "更新清单用的公钥与内置公钥不一致"
        );
        let silent = fixture_manifest("0.2.0", &sha_fixture(), &sk, "");
        assert_eq!(
            verify_manifest(&silent).unwrap_err(),
            "签名校验失败：更新包不是官方签名（可能被篡改）"
        );
    }

    #[test]
    fn summarize_release_picks_zip_and_requires_manifest_for_update() {
        let release = serde_json::json!({
            "tag_name": "v0.2.0",
            "html_url": "https://example.invalid/releases/v0.2.0",
            "body": "第一行更新说明\n第二行不显示",
            "assets": [
                {"name": "MiniCard-v0.2.0.zip", "size": 12345},
                {"name": "latest.json", "size": 999},
                {"name": "other.zip", "size": 1}
            ]
        });
        let info = summarize_release("0.1.7", &release);
        assert_eq!(info["current"], "0.1.7");
        assert_eq!(info["latest"], "v0.2.0");
        assert_eq!(info["url"], "https://example.invalid/releases/v0.2.0");
        assert_eq!(info["notes"], "第一行更新说明");
        assert_eq!(info["zip_name"], "MiniCard-v0.2.0.zip");
        assert_eq!(info["zip_size"], 12345);
        assert_eq!(info["has_new"], true);
        assert_eq!(info["can_update"], true);

        // 已是最新 / 旧 tag：没有新版，也不能更新。
        for current in ["0.2.0", "v0.2.0", "0.2.0-beta", "0.3.0"] {
            let info = summarize_release(current, &release);
            assert_eq!(info["has_new"], false, "current={current}");
            assert_eq!(info["can_update"], false, "current={current}");
        }

        // zip 匹配大小写不敏感但保留原名；缺 latest.json 时只能提示有新版、不可自动更新。
        let no_manifest = serde_json::json!({
            "tag_name": "v0.2.0",
            "assets": [{"name": "MiniCard.ZIP", "size": 42}]
        });
        let info = summarize_release("0.1.7", &no_manifest);
        assert_eq!(info["zip_name"], "MiniCard.ZIP");
        assert_eq!(info["zip_size"], 42);
        assert_eq!(info["has_new"], true);
        assert_eq!(info["can_update"], false);
        assert_eq!(info["notes"], "");
        assert_eq!(info["url"], "");
    }

    #[test]
    fn summarize_release_handles_missing_or_malformed_metadata() {
        let empty = summarize_release("0.1.7", &serde_json::json!({}));
        assert_eq!(empty["latest"], "");
        assert_eq!(empty["zip_name"], "");
        assert_eq!(empty["zip_size"], 0);
        assert_eq!(empty["has_new"], false);
        assert_eq!(empty["can_update"], false);

        let malformed = summarize_release(
            "0.1.7",
            &serde_json::json!({
                "tag_name": 200,
                "body": ["not", "a", "string"],
                "assets": "not-an-array"
            }),
        );
        assert_eq!(malformed["latest"], "");
        assert_eq!(malformed["notes"], "");
        assert_eq!(malformed["has_new"], false);
        assert_eq!(malformed["can_update"], false);
    }

    #[test]
    fn sha256_file_matches_known_digest_and_handles_chunks() {
        let dir = TempDir::new("sha");
        let abc = dir.path().join("abc.bin");
        std::fs::write(&abc, b"abc").unwrap();
        assert_eq!(
            sha256_file(&abc).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        // 超过 256KiB 读缓冲：验证分块循环拼出的摘要与整块 SHA-256 相同。
        let data: Vec<u8> = (0..(256 * 1024 + 17)).map(|i| (i % 251) as u8).collect();
        let big = dir.path().join("big.bin");
        std::fs::write(&big, &data).unwrap();
        use sha2::{Digest, Sha256};
        let expected = format!("{:x}", Sha256::digest(&data));
        assert_eq!(sha256_file(&big).unwrap(), expected);

        let err = sha256_file(&dir.path().join("missing.bin")).unwrap_err();
        assert!(err.contains("打开下载文件失败"), "unexpected error: {err}");
    }

    #[test]
    fn dir_writable_accepts_temp_dir_and_rejects_missing_or_file_paths() {
        let dir = TempDir::new("writable");
        assert!(dir_writable(dir.path()));
        // 探测文件必须被清掉，不在用户目录留垃圾。
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".mc-write-test-"))
            .collect();
        assert!(leftovers.is_empty(), "残留探测文件：{leftovers:?}");
        assert!(!dir_writable(&dir.path().join("does-not-exist")));
        let file = dir.path().join("plain-file");
        std::fs::write(&file, b"x").unwrap();
        assert!(!dir_writable(&file));
    }

    #[test]
    fn old_exe_name_matches_only_backup_executables() {
        for name in ["mini-card.old.exe", "mini-card.old1.exe", "MINI-CARD.OLD2.EXE"] {
            assert!(is_old_exe_name(name), "{name} 应识别为旧版备份");
        }
        for name in [
            "mini-card.exe",
            "mini-card.old.exe.bak",
            "mini-card.old.txt",
            "other.old.exe",
            "",
        ] {
            assert!(!is_old_exe_name(name), "{name} 不应被当作旧版备份");
        }
    }

    #[test]
    fn park_current_exe_backs_up_and_skips_locked_or_blocked_names() {
        let dir = TempDir::new("park");
        let exe = dir.path().join("mini-card.exe");
        std::fs::write(&exe, b"old-binary").unwrap();
        let stale = dir.path().join("mini-card.old.exe");
        std::fs::write(&stale, b"stale").unwrap();
        let parked = park_current_exe(&exe).unwrap();
        assert_eq!(parked, stale);
        assert!(!exe.exists());
        assert_eq!(std::fs::read(&parked).unwrap(), b"old-binary");

        // 首选名被目录占住（remove_file 删不掉）时，退到 mini-card.old1.exe。
        let dir2 = TempDir::new("park-blocked");
        let exe2 = dir2.path().join("mini-card.exe");
        std::fs::write(&exe2, b"old-binary-2").unwrap();
        let blocked = dir2.path().join("mini-card.old.exe");
        std::fs::create_dir(&blocked).unwrap();
        std::fs::write(blocked.join("keep"), b"x").unwrap();
        let parked2 = park_current_exe(&exe2).unwrap();
        assert_eq!(parked2, dir2.path().join("mini-card.old1.exe"));
        assert_eq!(std::fs::read(&parked2).unwrap(), b"old-binary-2");

        // 当前 exe 不存在：8 个候选都失败后返回带原因的错误。
        let missing = dir2.path().join("missing.exe");
        let err = park_current_exe(&missing).unwrap_err();
        assert!(err.starts_with("无法给当前程序让位（"), "unexpected error: {err}");
    }

    #[test]
    fn replace_exe_files_swaps_binary_and_only_overwrites_existing_manual() {
        let dir = TempDir::new("replace");
        let install = dir.path().join("install");
        let tmp = dir.path().join("tmp");
        std::fs::create_dir_all(&install).unwrap();
        std::fs::create_dir_all(&tmp).unwrap();
        let exe = install.join("mini-card.exe");
        std::fs::write(&exe, b"old-binary").unwrap();
        std::fs::write(install.join("使用说明.txt"), b"old-manual").unwrap();
        std::fs::write(tmp.join("mini-card.exe"), b"new-binary").unwrap();
        std::fs::write(tmp.join("使用说明.txt"), b"new-manual").unwrap();

        let parked = replace_exe_files(&exe, &tmp).unwrap();
        assert_eq!(parked, install.join("mini-card.old.exe"));
        assert_eq!(std::fs::read(&exe).unwrap(), b"new-binary");
        assert_eq!(std::fs::read(&parked).unwrap(), b"old-binary");
        assert_eq!(std::fs::read(install.join("使用说明.txt")).unwrap(), b"new-manual");

        // 目标目录本来没有说明书：不硬塞一份。
        let dir2 = TempDir::new("replace-no-manual");
        let exe2 = dir2.path().join("mini-card.exe");
        let tmp2 = dir2.path().join("tmp");
        std::fs::create_dir_all(&tmp2).unwrap();
        std::fs::write(&exe2, b"old").unwrap();
        std::fs::write(tmp2.join("mini-card.exe"), b"new").unwrap();
        std::fs::write(tmp2.join("使用说明.txt"), b"new-manual").unwrap();
        replace_exe_files(&exe2, &tmp2).unwrap();
        assert!(!dir2.path().join("使用说明.txt").exists());

        // 新包没带说明书：已有的目标说明书保持原样（复制失败被忽略是有意的）。
        let dir3 = TempDir::new("replace-old-manual");
        let exe3 = dir3.path().join("mini-card.exe");
        let tmp3 = dir3.path().join("tmp");
        std::fs::create_dir_all(&tmp3).unwrap();
        std::fs::write(&exe3, b"old").unwrap();
        std::fs::write(dir3.path().join("使用说明.txt"), b"keep-manual").unwrap();
        std::fs::write(tmp3.join("mini-card.exe"), b"new").unwrap();
        replace_exe_files(&exe3, &tmp3).unwrap();
        assert_eq!(std::fs::read(dir3.path().join("使用说明.txt")).unwrap(), b"keep-manual");
        assert_eq!(std::fs::read(&exe3).unwrap(), b"new");
    }

    #[test]
    fn replace_exe_files_rolls_back_when_new_binary_is_missing() {
        let dir = TempDir::new("replace-fail");
        let exe = dir.path().join("mini-card.exe");
        let tmp = dir.path().join("tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(&exe, b"old-binary").unwrap();
        let err = replace_exe_files(&exe, &tmp).unwrap_err();
        assert!(err.starts_with("写入新程序失败（已回滚）："), "unexpected error: {err}");
        assert_eq!(std::fs::read(&exe).unwrap(), b"old-binary");
        assert!(!dir.path().join("mini-card.old.exe").exists());
    }

    #[test]
    fn replace_exe_files_reports_park_failure_without_consuming_payload() {
        let dir = TempDir::new("replace-park-fail");
        let tmp = dir.path().join("tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("mini-card.exe"), b"new-binary").unwrap();
        let err = replace_exe_files(&dir.path().join("missing.exe"), &tmp).unwrap_err();
        assert!(err.starts_with("无法给当前程序让位（"), "unexpected error: {err}");
        assert_eq!(std::fs::read(tmp.join("mini-card.exe")).unwrap(), b"new-binary");
    }

    #[test]
    fn extract_unpacks_exe_and_manual_and_ignores_other_entries() {
        let dir = TempDir::new("extract-ok");
        let zip = dir.path().join("pkg.zip");
        let out = dir.path().join("out");
        std::fs::create_dir_all(&out).unwrap();
        let exe_bytes = fake_exe(1024 * 1024);
        write_zip(
            &zip,
            &[
                ("MiniCard-v0.2.0/", b""),
                ("MiniCard-v0.2.0/other.bin", b"ignored"),
                ("MiniCard-v0.2.0/mini-card.exe", &exe_bytes),
                ("MiniCard-v0.2.0/使用说明.txt", b"manual-text"),
            ],
        );
        let (exe, txt) = extract(&zip, &out).unwrap();
        assert_eq!(exe, out.join("mini-card.exe"));
        assert_eq!(txt, out.join("使用说明.txt"));
        assert_eq!(std::fs::read(&exe).unwrap(), exe_bytes);
        assert_eq!(std::fs::read(&txt).unwrap(), b"manual-text");
        assert!(!out.join("other.bin").exists());
    }

    #[test]
    fn extract_matches_names_case_insensitively_and_defaults_missing_manual() {
        let dir = TempDir::new("extract-case");
        let zip = dir.path().join("pkg.zip");
        let out = dir.path().join("out");
        std::fs::create_dir_all(&out).unwrap();
        let exe_bytes = fake_exe(1024 * 1024);
        write_zip(
            &zip,
            &[
                ("Release/MINI-CARD.EXE", &exe_bytes),
                ("Release/README.TXT", b"readme"),
            ],
        );
        let (exe, txt) = extract(&zip, &out).unwrap();
        assert_eq!(exe, out.join("mini-card.exe"));
        assert_eq!(txt, out.join("README.TXT"));
        assert_eq!(std::fs::read(&exe).unwrap(), exe_bytes);
        assert_eq!(std::fs::read(&txt).unwrap(), b"readme");

        // 没有说明书：返回默认路径但不要求文件存在。
        let dir2 = TempDir::new("extract-no-txt");
        let zip2 = dir2.path().join("pkg.zip");
        let out2 = dir2.path().join("out");
        std::fs::create_dir_all(&out2).unwrap();
        write_zip(&zip2, &[("MiniCard/mini-card.exe", &fake_exe(1024 * 1024))]);
        let (exe2, txt2) = extract(&zip2, &out2).unwrap();
        assert_eq!(exe2, out2.join("mini-card.exe"));
        assert_eq!(txt2, out2.join("使用说明.txt"));
        assert!(!txt2.exists());
    }

    #[test]
    fn extract_rejects_missing_and_invalid_payloads() {
        let dir = TempDir::new("extract-bad");
        let out = dir.path().join("out");
        std::fs::create_dir_all(&out).unwrap();

        let no_exe = dir.path().join("no-exe.zip");
        write_zip(&no_exe, &[("MiniCard/使用说明.txt", b"manual")]);
        assert_eq!(extract(&no_exe, &out).unwrap_err(), "更新包里没有 mini-card.exe");

        // 小于 1024 字节或非 MZ：伪装成可执行文件。
        let tiny = dir.path().join("tiny.zip");
        write_zip(&tiny, &[("MiniCard/mini-card.exe", &fake_exe(10))]);
        assert_eq!(extract(&tiny, &out).unwrap_err(), "更新包里的 exe 不是可执行文件");

        let not_mz = dir.path().join("not-mz.zip");
        write_zip(&not_mz, &[("MiniCard/mini-card.exe", &vec![0x7fu8; 1024 * 1024])]);
        assert_eq!(extract(&not_mz, &out).unwrap_err(), "更新包里的 exe 不是可执行文件");

        // 1024 字节 ≤ 体积 < 1MB：MZ 头合法但体积异常。
        let small = dir.path().join("small.zip");
        write_zip(&small, &[("MiniCard/mini-card.exe", &fake_exe(1024))]);
        assert_eq!(
            extract(&small, &out).unwrap_err(),
            "更新包里的 exe 体积异常（小于 1MB）"
        );
        let just_under = dir.path().join("just-under.zip");
        write_zip(
            &just_under,
            &[("MiniCard/mini-card.exe", &fake_exe(1024 * 1024 - 1))],
        );
        assert_eq!(
            extract(&just_under, &out).unwrap_err(),
            "更新包里的 exe 体积异常（小于 1MB）"
        );

        let corrupt = dir.path().join("corrupt.zip");
        std::fs::write(&corrupt, b"not a zip file").unwrap();
        assert!(extract(&corrupt, &out)
            .unwrap_err()
            .contains("解析 zip 失败"));
    }
}
