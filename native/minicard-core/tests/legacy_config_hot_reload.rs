//! 旧单文件回退模式的热载指纹验收（运行期 `MC_LEGACY_CONFIG=1`；编译期 feature 单独由
//! `legacy_config_feature_hot_reload.rs` 在独立进程验证）。
//!
//! 回退模式下 `config.toml` 是壳与绘制进程共同的唯一真源；改设置后 `stamp()` 必须变化，
//! 下一次 `Config::load()` 才能读到新值。单独一个集成测试进程，避免污染其它单测的全局 env。

use minicard_core::config::Config;

#[test]
fn legacy_config_stamp_tracks_reloaded_single_file() {
    let dir = std::env::temp_dir().join(format!(
        "minicard-legacy-stamp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("MC_CONFIG_DIR", &dir);
    std::env::set_var("MC_LEGACY_CONFIG", "1");

    let mut cfg = Config::load();
    cfg.settings.glass_alpha = 31;
    cfg.settings.glass_blur = 19;
    cfg.save().expect("回退模式应写入旧单文件");
    assert!(dir.join("config.toml").exists(), "回退模式必须写 config.toml");
    assert!(!dir.join("settings.toml").exists(), "回退模式不应创建分段文件");

    let before = minicard_core::store::stamp();
    assert_eq!(before, minicard_core::store::stamp(), "未改文件时指纹应稳定");

    std::thread::sleep(std::time::Duration::from_millis(30));
    cfg.settings.glass_alpha = 55;
    cfg.save().expect("回退模式应重写旧单文件");
    let after = minicard_core::store::stamp();
    assert_ne!(before, after, "config.toml 改动后指纹必须变化");

    let reloaded = Config::load();
    assert_eq!(reloaded.settings.glass_alpha, 55);
    assert_eq!(reloaded.settings.glass_blur, 19);

    let _ = std::fs::remove_dir_all(&dir);
}
