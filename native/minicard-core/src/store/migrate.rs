//! 一次性版本迁移与启动时 `ensure_migrated`（拆旧单文件 / 建默认段 / 按角色补版本位）。

use std::fs;

use crate::config::{
    CardKind, Config, DOCK_ITEM_IDS_VERSION, MAIN_H_LEGACY, MAIN_W_LEGACY, NOTIFY_DOCK_VERSION,
    NOTIFY_SIZE_VERSION, SIZE_VERSION, UI_VERSION,
};

use super::dock_ids::heal_dock_item_ids;
use super::fs::CfgLock;
use super::load::{load, load_legacy};
use super::paths::{legacy_mode, store_dir, LEGACY_BAK, LEGACY_FILE};
use super::role::{owns, role, Role, Section};
use super::save::{save_locked, write_section};

/// 跑一次性版本迁移（只改内存，不动盘）。返回是否有改动。
///
/// 只做**自己角色拥有**的段：壳不会去改卡片尺寸，绘制进程不会去改主窗几何；
/// 版本位本身归壳所有，绘制进程改到它时走 `settings.update` 意图。
pub fn run_version_migrations(cfg: &mut Config, role: Role) -> bool {
    let mut changed = false;
    // 界面几何：主窗按字号比例放大一档（window 段，壳）
    if owns(role, Section::Window) && cfg.ui_version < UI_VERSION {
        let (w0, h0) = (cfg.main_window[2], cfg.main_window[3]);
        let w = (w0 * crate::config::MAIN_W / MAIN_W_LEGACY).round();
        let h = (h0 * crate::config::MAIN_H / MAIN_H_LEGACY).round();
        cfg.main_window[0] = (cfg.main_window[0] - (w - w0) / 2.0).round();
        cfg.main_window[1] = (cfg.main_window[1] - (h - h0) / 2.0).round();
        cfg.main_window[2] = w;
        cfg.main_window[3] = h;
        cfg.ui_version = UI_VERSION;
        changed = true;
    }
    // 尺寸迁移：老卡片尺寸 → 该卡类型的固定尺寸（2026-10-02 起尺寸定死）
    if owns(role, Section::Cards) && cfg.size_version < SIZE_VERSION {
        for card in cfg.cards.iter_mut() {
            card.size = card.kind.migrated_size(card.size[0], card.size[1]);
        }
        cfg.size_version = SIZE_VERSION;
        changed = true;
    }
    // Dock 条目 id 唯一化：空/重复 id → 确定性唯一 id（双进程算出来是同一批）
    if owns(role, Section::Dock) && cfg.dock_item_ids_version < DOCK_ITEM_IDS_VERSION {
        crate::config::normalize_dock_item_ids(cfg);
        cfg.dock_item_ids_version = DOCK_ITEM_IDS_VERSION;
        changed = true;
    }
    // 通知卡双行骨架（0.1.3）：旧 4×3（240×180）装不下双行条目 → 升到 4×4
    if owns(role, Section::Cards) && cfg.notify_size_version < NOTIFY_SIZE_VERSION {
        for card in cfg.cards.iter_mut() {
            if card.kind == CardKind::Notify
                && ((card.size[0] - 240.0).abs() < 0.5)
                && ((card.size[1] - 180.0).abs() < 0.5 || (card.size[1] - 240.0).abs() < 0.5)
            {
                card.size = CardKind::Notify.default_size();
            }
        }
        cfg.notify_size_version = NOTIFY_SIZE_VERSION;
        changed = true;
    }
    // 通知融合进 Dock（0.1.6）：开了原生 Dock + 融合后，桌面通知卡让位给 Dock 铃铛/面板
    if owns(role, Section::Cards) && cfg.notify_dock_version < NOTIFY_DOCK_VERSION {
        if cfg.dock.enabled && cfg.dock.notify {
            for card in cfg.cards.iter_mut() {
                if card.kind == CardKind::Notify {
                    card.enabled = false;
                }
            }
        }
        cfg.notify_dock_version = NOTIFY_DOCK_VERSION;
        changed = true;
    }
    // 自愈：盘上还有空 id 的 Dock 条目（老版本拖入时一直生成空 id）→ 补成唯一 id。
    // 不补的话差量意图只能退化到整段替换，而整段替换正是有覆盖风险的那条路。
    if owns(role, Section::Dock) && heal_dock_item_ids(cfg) {
        changed = true;
    }
    // settings.theme 是外观页「卡片深浅」的用户选择（Light=白纱浅玻璃 /
    // Dark=黑纱深玻璃），迁移层不再改写它——D3 初版的归一自愈已随选择恢复撤销。
    changed
}

/// 启动时调一次：拆旧单文件 + 补齐缺段 + 跑一次性迁移。返回是否动了盘。
///
/// 两种进程都可以调：迁移/建段是**一次性且串行**的（跨进程锁内做），
/// 只有「版本位升级」按角色分流（别人的段发意图）。
pub fn ensure_migrated() -> Result<bool, String> {
    if legacy_mode() {
        // 回退模式下只剩版本迁移（load_legacy 里已经顺带做过并落盘）
        return Ok(false);
    }
    let dir = store_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let _lock = CfgLock::acquire()?;

    let legacy = dir.join(LEGACY_FILE);
    let all_present = Section::ALL.iter().all(|s| dir.join(s.file()).exists());
    let settings_there = dir.join(Section::Settings.file()).exists();

    // ① 有旧单文件 且 新文件不全 → 拆（缺哪个补哪个，已有文件不覆盖）
    if legacy.exists() && !(all_present && settings_there) {
        let mut cfg = load_legacy(false);
        run_version_migrations(&mut cfg, Role::Standalone);
        for sec in Section::ALL {
            let p = dir.join(sec.file());
            if p.exists() {
                continue;
            }
            write_section(&cfg, sec, &dir)?;
        }
        let bak = dir.join(LEGACY_BAK);
        if bak.exists() {
            let _ = fs::remove_file(&bak);
        }
        if let Err(e) = fs::rename(&legacy, &bak) {
            // 改名失败也不能让程序起不来：留日志由调用方打，配置已经拆好了
            return Err(format!("旧配置留档失败（{}）: {e}", bak.display()));
        }
        return Ok(true);
    }

    // ② 全新安装（连 settings.toml 都没有）：把默认结构整份落盘，给后面两个进程一个稳定基线
    if !settings_there && !legacy.exists() {
        let cfg = load();
        for sec in Section::ALL {
            write_section(&cfg, sec, &dir)?;
        }
        return Ok(true);
    }

    // ③ 已经是新结构：只跑「自己角色能做的」版本迁移
    let mut cfg = load();
    let changed = run_version_migrations(&mut cfg, role());
    if changed {
        save_locked(&cfg, role())?;
    }
    Ok(changed)
}
