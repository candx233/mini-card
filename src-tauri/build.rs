use std::env;
use std::fs;
use std::path::PathBuf;

/// 发布包只有一个 `mini-card.exe`：把原生绘制进程和字体嵌进主 exe，
/// 首次运行解到 `%APPDATA%\mini-card\native\<版本>\`。
///
/// 为什么不用「zip 里放两个 exe」：0.1.1 的旧更新器只会抽 `mini-card.exe`，
/// 0.1.1 → 0.1.2 的自动更新会留下一个没有 `minicard-bin.exe` 的目录 → 九张卡全没。
/// 嵌进主 exe 后，旧更新器照常只换主 exe，新主 exe 自己把绘制进程落盘。
///
/// debug 构建不嵌（保持改 native 后 `cargo build` 立即生效）；
/// release 构建必须先把 `native/minicard-bin` 编出来，否则直接 panic。
fn main() {
    println!("cargo:rerun-if-env-changed=CARGO_TARGET_DIR");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let native_dir = out_dir.join("native");
    fs::create_dir_all(&native_dir).ok();

    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let root = manifest.parent().expect("src-tauri 的父目录").to_path_buf();
    let release = env::var("PROFILE").unwrap_or_default() == "release";

    // 绘制进程优先从 CARGO_TARGET_DIR/release 取（cargo 被重定向时产物在那里），
    // 否则回退仓库内 native/minicard-bin/target/release。两者必须与实际构建产物一致，
    // 否则会把旧版绘制进程嵌进新 exe（曾发生过：换环境后嵌入旧 native，native 层改动全失效）。
    let bin = match env::var_os("CARGO_TARGET_DIR") {
        Some(d) if !d.is_empty() => PathBuf::from(d).join("release/minicard-bin.exe"),
        _ => root.join("native/minicard-bin/target/release/minicard-bin.exe"),
    };

    let mut generated = String::new();

    if release {
        if !bin.exists() {
            panic!(
                "release 构建缺少原生绘制进程：{}\n先构建 native/minicard-bin：\n  cd native/minicard-bin && cargo build --release",
                bin.display()
            );
        }
        // 2026-12-05：设置页只用雅黑真实存在的 400/700 两档（不再请求 500/600，
        // 也不再内嵌 MiSans）。层级靠字号/颜色，正文同角色始终同一字面。
        let src = bin;
        println!("cargo:rerun-if-changed={}", src.display());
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
    // SetProcessDpiAwarenessContext（二者混用会受线程上下文覆盖，见 shell-plan-v1 §4.1 #13）。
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
