//! 写盘：单写者段落直接写（含三方合并兜底），非自有段规划成意图；legacy 模式整份写旧单文件。

use std::fs;
use std::path::Path;

use crate::config::Config;

use super::fs::{backup_broken, write_atomic, CfgLock};
use super::inbox::{applied_floor, enqueue_locked, read_cursors};
use super::merge3::merge3_table;
use super::paths::{legacy_mode, legacy_path, store_dir};
use super::plan::plan_intents;
use super::role::{owns, role, Role, Section};
use super::schema::{normalize, section_table};

/// 写一个段（单写者语义 + 三方合并兜底）。
pub(super) fn write_section(cfg: &Config, sec: Section, dir: &Path) -> Result<(), String> {
    let mine = section_table(cfg, sec)?;
    let p = dir.join(sec.file());
    let cur = fs::read_to_string(&p).ok();
    let cur_t = cur
        .as_deref()
        .and_then(|t| toml::from_str::<toml::Table>(t).ok());
    let table = match cur_t {
        Some(cur) if cur != mine => {
            let base = cfg.bases.table(sec).cloned().unwrap_or_default();
            normalize(sec, merge3_table(&base, &mine, &cur))
        }
        Some(_) => return Ok(()), // 盘上已经是这份内容（自己或对方写的就是它）
        None => normalize(sec, mine),
    };
    let text = toml::to_string_pretty(&table).map_err(|e| e.to_string())?;
    // 序列化后再读一遍：保证写出去的文件一定能读回来（否则下一拍就是默认值）
    if toml::from_str::<toml::Table>(&text).is_err() {
        return Err(format!("{} 序列化结果不可回读", sec.file()));
    }
    write_atomic(&p, &text)
}

/// 旧单文件写（`MC_LEGACY_CONFIG` 回退模式）：0.1.6 的实现原样搬过来。
pub(super) fn save_legacy(cfg: &Config) -> Result<(), String> {
    let text_new = toml::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    let p = legacy_path();
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let _lock = CfgLock::acquire()?;
    let mut text = text_new.clone();
    if let (Some(base), Ok(cur_text)) = (&cfg.base_text, fs::read_to_string(&p)) {
        if base != &cur_text {
            match toml::from_str::<toml::Table>(&cur_text) {
                Err(_) => backup_broken(&p),
                Ok(cur) => {
                    if let (Ok(b), Ok(m)) = (
                        toml::from_str::<toml::Table>(base),
                        toml::from_str::<toml::Table>(&text_new),
                    ) {
                        let merged = merge3_table(&b, &m, &cur);
                        if let Ok(s) = toml::to_string_pretty(&merged) {
                            if let Ok(cfg2) = toml::from_str::<Config>(&s) {
                                if let Ok(t) = toml::to_string_pretty(&cfg2) {
                                    text = t;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    write_atomic(&p, &text)
}

// ─────────────────────────────── 保存 ───────────────────────────────

/// `Config::save()` 的实现：自己拥有的段写盘，别人的段发意图。
pub fn save(cfg: &Config) -> Result<(), String> {
    if legacy_mode() {
        return save_legacy(cfg);
    }
    let _lock = CfgLock::acquire()?;
    save_locked(cfg, role())
}

pub(super) fn save_locked(cfg: &Config, role: Role) -> Result<(), String> {
    let dir = store_dir();
    let mut first: Option<String> = None;
    for sec in Section::ALL {
        if !owns(role, sec) {
            continue;
        }
        if let Err(e) = write_section(cfg, sec, &dir) {
            first.get_or_insert(e);
        }
    }
    for sec in Section::ALL {
        if owns(role, sec) {
            continue;
        }
        match plan_intents(cfg, sec) {
            Ok(ops) => {
                // seq 下界必须取「盘上两条游标的最大值」：本进程内存里的游标可能是刚才 load
                // 出来的旧值，而对方进程已经往前跑过。取小了会撞上对方已消费的区间 ——
                // 对方会把新意图当成「已生效」直接删掉，意图就凭空消失了。
                let floor = applied_floor(cfg).max(read_cursors(&dir).0);
                for op in ops {
                    if let Err(e) = enqueue_locked(&dir, &op, floor) {
                        first.get_or_insert(e);
                    }
                }
            }
            Err(e) => {
                first.get_or_insert(e);
            }
        }
    }
    match first {
        Some(e) => Err(e),
        None => Ok(()),
    }
}
