//! 仅编译期 feature `legacy_config`（不设 `MC_LEGACY_CONFIG` 环境变量）时的热载指纹验收。
//!
//! 与 `legacy_config_hot_reload.rs` 分成两个集成测试进程：`legacy_mode()` 进程内只取一次，
//! 不能在同一进程里先测运行期 env 再测 feature 分支。

#![cfg(feature = "legacy_config")]

use minicard_core::config::Config;

#[test]
fn legacy_feature_alone_enables_single_file_and_stamp_tracks_it() {
    let dir = std::env::temp_dir().join(format!(
        "minicard-legacy-feature-stamp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("MC_CONFIG_DIR", &dir);
    std::env::remove_var("MC_LEGACY_CONFIG");

    let mut cfg = Config::load();
    cfg.settings.glass_alpha = 37;
    cfg.save().expect("feature 单独开启时应写旧单文件");
    assert!(dir.join("config.toml").exists(), "feature 模式必须写 config.toml");
    assert!(!dir.join("settings.toml").exists(), "feature 模式不应创建分段文件");

    let before = minicard_core::store::stamp();
    assert_eq!(before, minicard_core::store::stamp(), "未改文件时指纹应稳定");

    std::thread::sleep(std::time::Duration::from_millis(30));
    cfg.settings.glass_alpha = 63;
    cfg.save().expect("feature 模式应重写旧单文件");
    let after = minicard_core::store::stamp();
    assert_ne!(before, after, "feature 模式下 config.toml 改动后指纹必须变化");

    let reloaded = Config::load();
    assert_eq!(reloaded.settings.glass_alpha, 63);

    let _ = std::fs::remove_dir_all(&dir);
}
