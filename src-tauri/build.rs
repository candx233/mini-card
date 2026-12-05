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
    println!("cargo:rerun-if-changed=../web");
    println!("cargo:rerun-if-changed=../native/assets/fonts");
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
        // 2026-12-05：设置页改用 MiSans 真 Medium/Semibold（雅黑 500/600 会塌成
        // Regular/Bold，字形不统一）。只内嵌三档界面字面（约 5 MiB），
        // 不是 0.1.4 那 49 MiB 全量字体；卡片与其余页面仍用系统雅黑。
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

    // 设置页用 MiSans 的真 Medium/Semibold 字面（雅黑只有 400/700，500/600 会塌成
    // Regular/Bold，同一个「片」在两处字形不一致）。三份 TTF 随主 exe 内嵌，
    // 首次运行由 `native_embed::ensure_fonts()` 解到 `%APPDATA%\mini-card\native\<版本>\fonts`。
    // 文件缺失时 FONTS 为空，设置页自动回落雅黑（不会阻断构建）。
    let font_names = [
        "MiSans-Regular.ttf",
        "MiSans-Medium.ttf",
        "MiSans-Semibold.ttf",
    ];
    let mut font_consts = String::new();
    let mut font_entries = String::new();
    for (i, name) in font_names.iter().enumerate() {
        let src = root.join("native/assets/fonts").join(name);
        let dst = native_dir.join(name);
        if src.exists() {
            fs::copy(&src, &dst).unwrap_or_else(|e| {
                panic!("复制 {} 到 OUT_DIR 失败：{e}", src.display());
            });
            font_consts.push_str(&format!(
                "pub const FONT_{i}: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/native/{name}\"));\n"
            ));
        } else {
            font_consts.push_str(&format!("pub const FONT_{i}: &[u8] = &[];\n"));
        }
        font_entries.push_str(&format!("(\"{name}\", FONT_{i}),\n"));
    }
    generated.push_str(&font_consts);
    generated.push_str(&format!(
        "pub const FONTS: &[(&str, &[u8])] = &[{font_entries}];\n"
    ));

    fs::write(native_dir.join("assets.rs"), generated).expect("写 native/assets.rs");

    tauri_build::build()
}
