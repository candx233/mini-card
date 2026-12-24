//! 读取：五段文件聚合成 `Config`，缺段回退只读旧单文件；legacy 模式走 `load_legacy`。

use std::fs;
use std::path::Path;

use crate::config::{sanitize_main_window, Config};

use super::fs::backup_broken;
use super::migrate::run_version_migrations;
use super::paths::{legacy_mode, legacy_path, store_dir};
use super::role::{Role, Section};
use super::save::save_legacy;
use super::schema::{apply_section, section_table, take_from_legacy, Bases, Versions};

fn read_table(p: &Path) -> Option<toml::Table> {
    let text = fs::read_to_string(p).ok()?;
    match toml::from_str::<toml::Table>(&text) {
        Ok(t) => Some(t),
        Err(_) => {
            // 坏文件：留一份取证副本（下一次 save 才会覆盖它）
            backup_broken(p);
            None
        }
    }
}

/// 旧单文件载入。`migrate` = 是否就地跑一次性迁移并落盘（回退模式下要，只读回退时不要）。
pub(super) fn load_legacy(migrate: bool) -> Config {
    let p = legacy_path();
    let text = fs::read_to_string(&p).ok();
    let mut cfg = match text.as_deref() {
        Some(t) => match toml::from_str::<Config>(t) {
            Ok(c) => c,
            Err(_) => {
                backup_broken(&p);
                Config::default()
            }
        },
        None => Config::default(),
    };
    sanitize_main_window(&mut cfg.main_window);
    // 回退路径的三方合并靠它（见 save_legacy）
    cfg.base_text = text;
    if migrate {
        let changed = run_version_migrations(&mut cfg, Role::Standalone);
        if changed {
            let _ = save_legacy(&cfg);
        }
    }
    cfg
}

/// 聚合载入：5 个段文件 → 一个 `Config`；缺段回退读旧单文件（只读）。
///
/// **纯读**：不写任何文件、不跑迁移。落盘型动作都在 [`ensure_migrated`]。
pub fn load() -> Config {
    if legacy_mode() {
        return load_legacy(true);
    }
    let dir = store_dir();
    let mut cfg = Config::default();
    let mut bases = Bases::default();
    let mut missing = Vec::new();

    for sec in Section::ALL {
        match read_table(&dir.join(sec.file())) {
            Some(t) => {
                apply_section(&mut cfg, sec, &t);
                bases.set_table(sec, t);
            }
            None => missing.push(sec),
        }
    }
    if !missing.is_empty() {
        // 只在「真的缺段」时才去读旧文件（正常情况下 0 次 IO）
        let legacy = load_legacy(false);
        for sec in missing {
            take_from_legacy(&mut cfg, sec, &legacy);
            if let Ok(t) = section_table(&legacy, sec) {
                bases.set_table(sec, t);
            }
        }
    }

    // 基线要在清洗/迁移之前抓：清洗只动 window（壳自己的段），但基线必须与盘上一致。
    bases.settings = cfg.settings.clone();
    bases.versions = Versions {
        size: cfg.size_version,
        ui: cfg.ui_version,
        notify_size: cfg.notify_size_version,
        notify_dock: cfg.notify_dock_version,
        dock_item_ids: cfg.dock_item_ids_version,
    };
    bases.window = cfg.main_window;
    bases.window_maxed = cfg.main_maxed;
    bases.cards = cfg.cards.clone();
    bases.dock = cfg.dock.clone();
    bases.pomodoro = cfg.pomodoro.clone();

    sanitize_main_window(&mut cfg.main_window);
    cfg.bases = bases;
    cfg
}
