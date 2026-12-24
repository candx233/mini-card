//! 存储路径与 legacy 回退模式开关。

use std::path::PathBuf;
use std::sync::OnceLock;

/// 旧单文件配置在主目录里的名字（迁移源 / 回退开关下的真源）
pub const LEGACY_FILE: &str = "config.toml";
/// 迁移后旧文件的留档名
pub const LEGACY_BAK: &str = "config.toml.v016.bak";
/// 意图队列目录
pub const INBOX_DIR: &str = "inbox";

/// 配置目录（与旧实现同口径：`%APPDATA%\mini-card`，`MC_CONFIG_DIR` 可覆盖）。
pub fn store_dir() -> PathBuf {
    crate::config::dir()
}

/// 旧单文件路径（迁移源；`MC_LEGACY_CONFIG` 下仍是真源）。
pub fn legacy_path() -> PathBuf {
    store_dir().join(LEGACY_FILE)
}

pub(super) fn legacy_mode() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        if cfg!(feature = "legacy_config") {
            return true;
        }
        match std::env::var_os("MC_LEGACY_CONFIG") {
            Some(v) => v != "0" && !v.is_empty(),
            None => false,
        }
    })
}
