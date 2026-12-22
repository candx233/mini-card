//! 仓库级构建入口。只编排 Cargo 与 Python 发版检查，不引入任何第三方依赖。

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const USAGE: &str = "\
用法：cargo xtask <命令>

命令：
  test                       运行整个 workspace 的全部测试（cargo test --workspace --locked）
  check                      检查 workspace 全部 target（含测试、示例）
  build-release [--legacy-config]
                             按 native → shell → 自检 的顺序构建 release
                             --legacy-config 同时为两进程开启旧单文件配置回退 feature
  verify                     test + build-release + Python 发版工具静态检查/单测/字节扫描

通用环境变量：
  CARGO_TARGET_DIR           自定义目标目录（相对路径按仓库根解析）；默认 <repo>/target
";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("[xtask] 错误：{message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let Some(command) = args.first().and_then(|arg| arg.to_str()) else {
        print!("{USAGE}");
        return Err("缺少子命令".to_string());
    };
    let extra = &args[1..];
    match command {
        "-h" | "--help" | "help" => {
            no_extra(extra)?;
            print!("{USAGE}");
            Ok(())
        }
        "test" => {
            no_extra(extra)?;
            let root = repo_root();
            let target = target_dir(&root);
            run_cargo(&root, &target, &["test", "--workspace", "--locked"])
        }
        "check" => {
            no_extra(extra)?;
            let root = repo_root();
            let target = target_dir(&root);
            run_cargo(
                &root,
                &target,
                &["check", "--workspace", "--all-targets", "--locked"],
            )
        }
        "build-release" => {
            let legacy_config = parse_release_args(extra)?;
            let root = repo_root();
            let target = target_dir(&root);
            build_release(&root, &target, legacy_config)
        }
        "verify" => {
            no_extra(extra)?;
            verify()
        }
        other => Err(format!("未知子命令 `{other}`。\n\n{USAGE}")),
    }
}

fn no_extra(extra: &[OsString]) -> Result<(), String> {
    if let Some(arg) = extra.first() {
        return Err(format!(
            "该子命令不接受额外参数：{}\n\n{USAGE}",
            arg.to_string_lossy()
        ));
    }
    Ok(())
}

fn parse_release_args(extra: &[OsString]) -> Result<bool, String> {
    let mut legacy_config = false;
    for arg in extra {
        match arg.to_str() {
            Some("--legacy-config") if !legacy_config => legacy_config = true,
            _ => {
                return Err(format!(
                    "build-release 不认识的参数：{}\n\n{USAGE}",
                    arg.to_string_lossy()
                ));
            }
        }
    }
    Ok(legacy_config)
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask 必须位于仓库根目录的 xtask/ 下")
        .to_path_buf()
}

fn target_dir(root: &Path) -> PathBuf {
    if let Some(dir) = env::var_os("CARGO_TARGET_DIR") {
        let raw = dir.to_string_lossy();
        let raw = raw.trim();
        if !raw.is_empty() {
            let path = PathBuf::from(raw);
            if path.is_absolute() {
                path
            } else {
                root.join(path)
            }
        } else {
            root.join("target")
        }
    } else {
        root.join("target")
    }
}

fn cargo_program() -> OsString {
    env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"))
}

fn run_cargo(root: &Path, target: &Path, args: &[&str]) -> Result<(), String> {
    let cargo = cargo_program();
    let mut command = Command::new(&cargo);
    command
        .current_dir(root)
        .args(args)
        .arg("--target-dir")
        .arg(target);
    eprintln!(
        "[xtask] $ cargo {} --target-dir {}",
        args.join(" "),
        target.display()
    );
    let status = command
        .status()
        .map_err(|e| format!("无法启动 Cargo（{}）：{e}", cargo.to_string_lossy()))?;
    if !status.success() {
        return Err(format!("`cargo {}` 失败（{status}）", args.join(" ")));
    }
    Ok(())
}

fn run_external(root: &Path, program: &OsStr, args: &[OsString]) -> Result<(), String> {
    let label = format!("{program:?}");
    let mut command = Command::new(program);
    command.current_dir(root).args(args);
    eprintln!("[xtask] $ {label} {}", format_args(args));
    let status = command
        .status()
        .map_err(|e| format!("无法启动 {label}：{e}"))?;
    if !status.success() {
        return Err(format!("{label} 失败（{status}）"));
    }
    Ok(())
}

fn format_args(args: &[OsString]) -> String {
    args.iter()
        .map(|arg| {
            let text = arg.to_string_lossy();
            if text.contains(' ') {
                format!("\"{text}\"")
            } else {
                text.into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn build_release(root: &Path, target: &Path, legacy_config: bool) -> Result<(), String> {
    if legacy_config {
        eprintln!("[xtask] legacy_config：两进程都将编译旧单文件配置回退分支");
    }
    let mut native_args = vec![
        "build",
        "--release",
        "--locked",
        "--package",
        "minicard-bin",
        "--bin",
        "minicard-bin",
    ];
    if legacy_config {
        native_args.extend(["--features", "legacy_config"]);
    }
    run_cargo(root, target, &native_args)?;

    let release = target.join("release");
    let native = release.join("minicard-bin.exe");
    if !native.is_file() {
        return Err(format!(
            "native release 构建成功但找不到产物：{}",
            native.display()
        ));
    }

    // 必须等 native 产物落盘后再启动壳；壳的 build.rs 还会对源码 mtime 与内嵌内容做独立断言。
    let mut shell_args = vec![
        "build",
        "--release",
        "--locked",
        "--package",
        "mini-card",
        "--bin",
        "mini-card",
    ];
    if legacy_config {
        shell_args.extend(["--features", "legacy_config"]);
    }
    run_cargo(root, target, &shell_args)?;

    let shell = release.join("mini-card.exe");
    self_check(&native, &shell)
}

fn self_check(native: &Path, shell: &Path) -> Result<(), String> {
    let native_bytes =
        fs::read(native).map_err(|e| format!("读取 {} 失败：{e}", native.display()))?;
    let shell_bytes = fs::read(shell).map_err(|e| format!("读取 {} 失败：{e}", shell.display()))?;
    if native_bytes.is_empty() {
        return Err(format!("native 产物为空：{}", native.display()));
    }
    let offset = find_subslice(&shell_bytes, &native_bytes).ok_or_else(|| {
        format!(
            "自检失败：{} 未逐字节内嵌当前 {}",
            shell.display(),
            native.display()
        )
    })?;

    let native_time = fs::metadata(native)
        .and_then(|m| m.modified())
        .map_err(|e| format!("读取 {} 修改时间失败：{e}", native.display()))?;
    let shell_time = fs::metadata(shell)
        .and_then(|m| m.modified())
        .map_err(|e| format!("读取 {} 修改时间失败：{e}", shell.display()))?;
    if shell_time < native_time {
        return Err(format!(
            "自检失败：{} 比 {} 旧，请重新运行 cargo xtask build-release",
            shell.display(),
            native.display()
        ));
    }

    eprintln!(
        "[xtask] 自检通过：native {} 字节 → shell {} 字节（内嵌偏移 {offset}，shell 不早于 native）",
        native_bytes.len(),
        shell_bytes.len()
    );
    Ok(())
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn verify() -> Result<(), String> {
    let root = repo_root();
    let target = target_dir(&root);
    run_cargo(&root, &target, &["test", "--workspace", "--locked"])?;
    build_release(&root, &target, false)?;

    let python = env::var_os("PYTHON").unwrap_or_else(|| OsString::from("python"));
    let tools = root.join("tools").join("verify");
    let mut python_files: Vec<PathBuf> = fs::read_dir(&tools)
        .map_err(|e| format!("读取 {} 失败：{e}", tools.display()))?
        .filter_map(|entry| entry.ok().map(|item| item.path()))
        .filter(|path| path.extension().and_then(OsStr::to_str) == Some("py"))
        .collect();
    python_files.sort();
    if python_files.is_empty() {
        return Err(format!("{} 下没有 Python 工具可检查", tools.display()));
    }

    let mut compile_args: Vec<OsString> = vec![OsString::from("-m"), OsString::from("py_compile")];
    compile_args.extend(python_files.into_iter().map(PathBuf::into_os_string));
    run_external(&root, &python, &compile_args)?;

    let unittest_args: Vec<OsString> = [
        "-m",
        "unittest",
        "discover",
        "-s",
        "tools/verify",
        "-p",
        "test_*.py",
        "-v",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    run_external(&root, &python, &unittest_args)?;

    let release = target.join("release");
    let scan_args: Vec<OsString> = vec![
        OsString::from("tools/verify/mc_release_scan.py"),
        OsString::from("--native"),
        release.join("minicard-bin.exe").into_os_string(),
        OsString::from("--shell"),
        release.join("mini-card.exe").into_os_string(),
    ];
    run_external(&root, &python, &scan_args)?;
    eprintln!("[xtask] verify 全部通过");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_only_complete_embedded_slices() {
        assert_eq!(find_subslice(b"xx-native-yy", b"native"), Some(3));
        assert_eq!(find_subslice(b"xx-native", b"native-xx"), None);
        assert_eq!(find_subslice(b"abc", b""), None);
        assert_eq!(find_subslice(b"", b"a"), None);
    }

    #[test]
    fn release_args_accept_legacy_flag_once() {
        assert!(!parse_release_args(&[]).unwrap());
        assert!(parse_release_args(&[OsString::from("--legacy-config")]).unwrap());
        assert!(parse_release_args(&[
            OsString::from("--legacy-config"),
            OsString::from("--legacy-config"),
        ])
        .is_err());
        assert!(parse_release_args(&[OsString::from("--release")]).is_err());
    }
}
