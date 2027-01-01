//! 构建期把液态玻璃 HLSL 编译为嵌入用 `.cso`（输出到 `OUT_DIR`）。
//!
//! 源码只提交 `.hlsl`，不再提交编译产物；运行时仍用 `include_bytes!` 嵌入字节码，
//! 不依赖运行时 fxc。可用 `FXC` 环境变量指定 `fxc.exe`，否则在 Windows SDK 目录里查找。

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let src = manifest_dir.join("src").join("liquid");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let fxc = find_fxc().expect("找不到 fxc.exe：请安装 Windows SDK 或设置 FXC 环境变量");

    for name in [
        "fullscreen_vs.hlsl",
        "blur_ps.hlsl",
        "probe_ps.hlsl",
        "surface_ps.hlsl",
    ] {
        println!("cargo:rerun-if-changed={}", src.join(name).display());
    }
    println!("cargo:rerun-if-env-changed=FXC");

    let jobs: [(&str, &str, &[&str]); 6] = [
        ("fullscreen_vs.cso", "fullscreen_vs.hlsl", &["/T", "vs_5_0", "/E", "main"]),
        (
            "blur_ps_decode.cso",
            "blur_ps.hlsl",
            &["/T", "ps_5_0", "/E", "main", "/D", "LIQUID_BLUR_DECODE=1"],
        ),
        ("blur_ps_linear.cso", "blur_ps.hlsl", &["/T", "ps_5_0", "/E", "main"]),
        ("probe_ps.cso", "probe_ps.hlsl", &["/T", "ps_5_0", "/E", "main"]),
        ("surface_ps_rgba.cso", "surface_ps.hlsl", &["/T", "ps_5_0", "/E", "main"]),
        (
            "surface_ps_bgra.cso",
            "surface_ps.hlsl",
            &["/T", "ps_5_0", "/E", "main", "/D", "LIQUID_OUTPUT_BGRA=1"],
        ),
    ];

    for (dst, hlsl, flags) in jobs {
        let out_path = out.join(dst);
        let mut cmd = Command::new(&fxc);
        cmd.arg("/nologo")
            .args(flags)
            .arg("/O3")
            .arg("/Fo")
            .arg(&out_path)
            .arg(src.join(hlsl));
        let output = cmd
            .output()
            .unwrap_or_else(|e| panic!("启动 fxc 失败（{}）：{e}", fxc.display()));
        if !output.status.success() {
            panic!(
                "编译 {} 失败：\n{}{}",
                hlsl,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

fn find_fxc() -> Option<PathBuf> {
    if let Some(p) = env::var_os("FXC").map(PathBuf::from) {
        if p.is_file() {
            return Some(p);
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    for base in [
        r"C:\Program Files (x86)\Windows Kits\10\bin",
        r"C:\Program Files\Windows Kits\10\bin",
    ] {
        let Ok(entries) = fs::read_dir(base) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path().join("x64").join("fxc.exe");
            if p.is_file() {
                candidates.push(p);
            }
        }
    }
    candidates.sort();
    candidates.pop()
}
