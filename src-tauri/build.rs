use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// 发布包只有一个 `mini-card.exe`：release 构建把原生绘制进程嵌进主 exe，
/// 首次运行解到 `%APPDATA%\mini-card\native\<版本>\`。
///
/// 为什么不用「zip 里放两个 exe」：0.1.1 的旧更新器只会抽 `mini-card.exe`，
/// 0.1.1 → 0.1.2 的自动更新会留下一个没有 `minicard-bin.exe` 的目录 → 九张卡全没。
/// 嵌进主 exe 后，旧更新器照常只换主 exe，新主 exe 自己把绘制进程落盘。
///
/// debug 构建不嵌（保持改 native 后 `cargo build` 立即生效）；
/// release 构建必须先在同一个 workspace target 目录里编出 native，再由本脚本校验源码
/// 新鲜度并嵌入。推荐始终通过 `cargo xtask build-release` 产出发布二进制。
fn main() {
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let native_dir = out_dir.join("native");
    fs::create_dir_all(&native_dir).ok();

    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let root = manifest.parent().expect("src-tauri 的父目录").to_path_buf();
    let release = env::var("PROFILE").unwrap_or_default() == "release";

    // OUT_DIR = <target_dir>/<profile>/build/<mini-card-hash>/out。取三级父目录即本次
    // 编译实际使用的 profile 输出目录：根 workspace 默认 target/release，也自动跟随
    // CARGO_TARGET_DIR、--target-dir 与交叉编译目录，不再猜测旧 per-crate target。
    let profile_dir = out_dir
        .ancestors()
        .nth(3)
        .expect("OUT_DIR 应位于 <target>/<profile>/build/<pkg>/out")
        .to_path_buf();
    let bin = profile_dir.join("minicard-bin.exe");

    let mut generated = String::new();

    if release {
        let legacy_config = env::var_os("CARGO_FEATURE_LEGACY_CONFIG").is_some();
        let rebuild = if legacy_config {
            "cargo xtask build-release --legacy-config"
        } else {
            "cargo xtask build-release"
        };
        let native_inputs = native_inputs(&root);
        for input in &native_inputs {
            println!("cargo:rerun-if-changed={}", input.display());
        }
        // 重新编出 native 本身也会改变输入的 mtime，从而触发本脚本重跑并重新内嵌。
        println!("cargo:rerun-if-changed={}", bin.display());

        if !bin.is_file() {
            panic!(
                "release 构建缺少原生绘制进程：{}\n请从仓库根运行（顺序由 xtask 固化）：\n  {rebuild}",
                bin.display(),
            );
        }
        assert_native_is_fresh(&bin, &native_inputs, rebuild);

        // 2026-12-19 canonical v4：主界面只用微软雅黑 400，不请求 500/600/700，
        // 也不内嵌 MiSans；层级靠字号、墨色与间距（docs/typography-system.md）。
        let src = bin;
        let dst = native_dir.join(src.file_name().expect("文件名"));
        fs::copy(&src, &dst).unwrap_or_else(|e| {
            panic!("复制 {} 到 OUT_DIR 失败：{e}", src.display());
        });
        let file = dst.file_name().unwrap().to_string_lossy();
        generated.push_str(&format!(
            "pub const NATIVE_BIN: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/native/{file}\"));\n"
        ));
    } else {
        generated.push_str("pub const NATIVE_BIN: &[u8] = &[];\n");
    }

    fs::write(native_dir.join("assets.rs"), generated).expect("写 native/assets.rs");

    // A1：Tauri 构建器换成本地资源脚本。版本取 Cargo.toml（winres 从 CARGO_PKG_* 生成
    // VERSIONINFO/FILEVERSION），图标取多帧 icon.ico；清单显式声明 PerMonitorV2、Win10/11
    // supportedOS、asInvoker 与 longPathAware。DPI 意识只由这里声明，运行期不再调用
    // SetProcessDpiAwarenessContext（混用会受线程上下文覆盖，所以 DPI 意识只由清单声明）。
    #[cfg(windows)]
    {
        let rc = manifest.join("icons").join("icon.ico");
        let mut res = winres::WindowsResource::new();
        res.set_icon(&rc.to_string_lossy());
        res.set("FileDescription", "Mini Card");
        res.set("ProductName", "Mini Card");
        res.set("OriginalFilename", "mini-card.exe");
        res.set("LegalCopyright", "GPL-3.0-only");
        res.set_manifest(MANIFEST);
        res.compile()
            .unwrap_or_else(|e| panic!("编译 Win32 资源失败（需要 Windows SDK rc.exe）：{e}"));
    }
}

/// 默认 release 不编译、只在 debug / `dev-hooks` 台架里存在的原生源码。
/// 它们的变化不会改变普通 release native，不能计入新鲜度（否则改 probe 注释也会永久误报）。
/// `minicard-bin/src/main.rs` 与 `minicard-draw/src/lib.rs` 的 cfg 门控是这里的真源。
const DEV_ONLY_NATIVE_SOURCES: &[&str] = &[
    "native/minicard-bin/src/anim.rs",
    "native/minicard-bin/src/probe.rs",
    "native/minicard-draw/src/glass.rs",
];

/// 能改变默认 release native 二进制的输入：`minicard-bin` 及其依赖的 5 个 native crate
/// 的清单、构建脚本与 `src/` 下参与 release 编译的源码/资源（含 `include_str!` 文本），
/// 再加大局清单。排除上面三个 dev-only 模块；不把 examples/tests、未参与 native 链接的
/// ui/mainui 或旧 per-crate 锁算进来，避免改无关文件后要求无意义的重编。
/// 若未来新增 native 依赖或 dev-only 模块，需同步此表（`target/release/minicard-bin.d`
/// 可直接核对实际参与链接的本地输入）。
fn native_inputs(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let entries = fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("读取原生源码目录 {} 失败：{e}", dir.display()));
        for entry in entries {
            let entry = entry.unwrap_or_else(|e| panic!("枚举 {} 失败：{e}", dir.display()));
            let path = entry.path();
            let file_type = entry
                .file_type()
                .unwrap_or_else(|e| panic!("读取 {} 类型失败：{e}", path.display()));
            if file_type.is_dir() {
                walk(&path, out);
            } else if file_type.is_file() {
                out.push(path);
            }
        }
    }

    let mut inputs = Vec::new();
    for crate_name in [
        "minicard-bin",
        "minicard-cards",
        "minicard-core",
        "minicard-draw",
        "minicard-menu",
        "minicard-shell",
    ] {
        let crate_dir = root.join("native").join(crate_name);
        for file in ["Cargo.toml", "build.rs"] {
            let path = crate_dir.join(file);
            if path.is_file() {
                inputs.push(path);
            }
        }
        walk(&crate_dir.join("src"), &mut inputs);
    }
    inputs.retain(|path| {
        !DEV_ONLY_NATIVE_SOURCES
            .iter()
            .any(|relative| path == &root.join(relative))
    });
    for relative in ["Cargo.toml", "Cargo.lock"] {
        let path = root.join(relative);
        if path.is_file() {
            inputs.push(path);
        }
    }
    inputs.sort();
    inputs
}

fn modified(path: &Path) -> SystemTime {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .unwrap_or_else(|e| panic!("读取 {} 修改时间失败：{e}", path.display()))
}

/// 拒绝把旧 native 静默嵌进新壳：只要任一 native 输入或根清单比 native 产物新，
/// 就说明当前 native 不是由现有源码/统一配置构建的，直接失败并给出固定重建命令。
fn assert_native_is_fresh(bin: &Path, inputs: &[PathBuf], rebuild: &str) {
    let native_time = modified(bin);
    let newer: Vec<&PathBuf> = inputs
        .iter()
        .filter(|input| modified(input) > native_time)
        .collect();
    if newer.is_empty() {
        return;
    }
    let mut detail = String::new();
    for path in newer.iter().take(8) {
        detail.push_str(&format!("\n  {}", path.display()));
    }
    if newer.len() > 8 {
        detail.push_str(&format!("\n  ……另有 {} 个", newer.len() - 8));
    }
    panic!(
        "release 构建拒绝嵌入陈旧的原生绘制进程：{}\n\
         以下 {} 个原生输入比 native 产物新：{detail}\n\
         请从仓库根按固定顺序重建（先 native，再壳，再自检）：\n  {rebuild}",
        bin.display(),
        newer.len(),
    );
}

/// 等价于旧 Tauri 生成的 Windows 清单，保留原生 EDIT 控件需要的 Common Controls 6。
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="MiniCard.Shell" version="1.0.0.0" processorArchitecture="*"/>
  <description>Mini Card</description>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
      <supportedOS Id="{1f676c76-80e1-4239-95bb-83d0f6d0da78}"/>
      <supportedOS Id="{4a2f28e3-53b9-4441-ba9c-d69d4a4a6e38}"/>
      <supportedOS Id="{35138b9a-5d96-4fbd-8e2d-a2440225f93a}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#;
