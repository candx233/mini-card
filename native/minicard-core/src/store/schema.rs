//! 每段文件的 serde 形状、聚合配置投影（`section_table` / `apply_section` /
//! `take_from_legacy`）与写盘前的规范化（`normalize`）。

use serde::{Deserialize, Serialize};

use crate::config::{CardInstance, Config, Dock, PomoState, Settings};
use crate::liquid_glass::LiquidGlassConfig;

use super::role::Section;

// ─────────────────────────────── 载入快照 ───────────────────────────────

/// `save()` 用来算「自己改了什么」的基线：载入时的原文 + 载入时的值。
///
/// 为什么不要 `base_text`（整份原文）了：现在每个文件只有一个写者，
/// 基线只需要回答「我这个进程自己改了哪些段/哪些字段」。
#[derive(Clone, Debug, Default)]
pub struct Bases {
    tables: [Option<toml::Table>; 5],
    pub settings: Settings,
    pub versions: Versions,
    pub window: [f32; 4],
    pub window_maxed: bool,
    pub cards: Vec<CardInstance>,
    pub dock: Dock,
    pub pomodoro: Option<PomoState>,
}

/// 一次性迁移版本位（存在 `settings.toml` 里，壳拥有）。
///
/// 单独成一包是因为它们也要能走 `settings.update` 意图：绘制进程做完卡片迁移后要
/// 把 `size_version` 顶上去，否则下次启动又迁一遍（`notify_dock_version` 那条
/// 非幂等 —— 会把用户手动开回来的通知卡再关掉）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Versions {
    pub size: u32,
    pub ui: u32,
    pub notify_size: u32,
    pub notify_dock: u32,
    pub dock_item_ids: u32,
}

impl Bases {
    /// 某个段在盘上的原始表（写盘时做三方合并用）
    pub fn table(&self, sec: Section) -> Option<&toml::Table> {
        self.tables[sec as usize].as_ref()
    }
    pub(super) fn set_table(&mut self, sec: Section, t: toml::Table) {
        self.tables[sec as usize] = Some(t);
    }
    /// 以 `cfg` 的当前值为新基线（吃掉意图 / 落盘成功后调用）
    pub fn from_config(cfg: &Config) -> Self {
        let mut b = Bases {
            settings: cfg.settings.clone(),
            versions: Versions {
                size: cfg.size_version,
                ui: cfg.ui_version,
                notify_size: cfg.notify_size_version,
                notify_dock: cfg.notify_dock_version,
                dock_item_ids: cfg.dock_item_ids_version,
            },
            window: cfg.main_window,
            window_maxed: cfg.main_maxed,
            cards: cfg.cards.clone(),
            dock: cfg.dock.clone(),
            pomodoro: cfg.pomodoro.clone(),
            ..Default::default()
        };
        for sec in Section::ALL {
            if let Ok(t) = section_table(cfg, sec) {
                b.set_table(sec, t);
            }
        }
        b
    }
}

// ─────────────────────────── 每段的 serde 形状 ───────────────────────────
//
// 用「段结构体」而不是直接拿整份 `Config` 的 toml::Table 切键，好处：
//   · 解析时就丢掉已删除的历史字段（`dock.native` 这类）；
//   · 投影时字段顺序固定（diff 稳定，意图不会因为键序抖动而重复生成）。

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct SettingsFile {
    settings: Settings,
    size_version: u32,
    ui_version: u32,
    notify_size_version: u32,
    notify_dock_version: u32,
    dock_item_ids_version: u32,
    /// 壳的意图消费游标（壳拥有的文件里存壳自己的游标 —— 每个文件只有一个写者）。
    pub(super) intent_shell_seq: u64,
    /// 液态玻璃独立配置节（settings.toml 顶层 `[liquid_glass]`）；缺省 Classic。
    liquid_glass: LiquidGlassConfig,
}

impl Default for SettingsFile {
    fn default() -> Self {
        // 缺字段按 0（= 待迁移）处理：与 0.1.6 的字段级 default 同语义。
        // settings.toml 是我们自己整份写的，只有手改才会缺字段。
        Self {
            settings: Settings::default(),
            size_version: 0,
            ui_version: 0,
            notify_size_version: 0,
            notify_dock_version: 0,
            dock_item_ids_version: 0,
            intent_shell_seq: 0,
            liquid_glass: LiquidGlassConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct WindowFile {
    main_window: [f32; 4],
    main_maxed: bool,
}

impl Default for WindowFile {
    fn default() -> Self {
        Self {
            main_window: Config::default().main_window,
            main_maxed: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct CardsFile {
    cards: Vec<CardInstance>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct DockFile {
    dock: Dock,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub(super) struct IntentStamp {
    /// 绘制进程的意图消费游标
    pub(super) render_seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub(super) struct RuntimeFile {
    pomodoro: Option<PomoState>,
    pub(super) intent: IntentStamp,
}

/// 把一段投影成 toml 文本再解析成表（保证与「读回来」同构）。
pub(super) fn section_table(cfg: &Config, sec: Section) -> Result<toml::Table, String> {
    let text = match sec {
        Section::Settings => toml::to_string(&SettingsFile {
            settings: cfg.settings.clone(),
            size_version: cfg.size_version,
            ui_version: cfg.ui_version,
            notify_size_version: cfg.notify_size_version,
            notify_dock_version: cfg.notify_dock_version,
            dock_item_ids_version: cfg.dock_item_ids_version,
            intent_shell_seq: cfg.shell_applied_seq,
            liquid_glass: cfg.liquid_glass.clone(),
        }),
        Section::Window => toml::to_string(&WindowFile {
            main_window: cfg.main_window,
            main_maxed: cfg.main_maxed,
        }),
        Section::Cards => toml::to_string(&CardsFile {
            cards: cfg.cards.clone(),
        }),
        Section::Dock => toml::to_string(&DockFile {
            dock: cfg.dock.clone(),
        }),
        Section::Runtime => toml::to_string(&RuntimeFile {
            pomodoro: cfg.pomodoro.clone(),
            intent: IntentStamp {
                render_seq: cfg.render_applied_seq,
            },
        }),
    }
    .map_err(|e| format!("序列化 {} 失败: {e}", sec.file()))?;
    toml::from_str::<toml::Table>(&text).map_err(|e| format!("{} 投影失败: {e}", sec.file()))
}

/// 把盘上的段表灌进聚合 `Config`（解析失败的字段回退默认，不崩）。
pub(super) fn apply_section(cfg: &mut Config, sec: Section, t: &toml::Table) {
    let text = match toml::to_string(t) {
        Ok(t) => t,
        Err(_) => return,
    };
    match sec {
        Section::Settings => {
            if let Ok(f) = toml::from_str::<SettingsFile>(&text) {
                cfg.settings = f.settings;
                cfg.size_version = f.size_version;
                cfg.ui_version = f.ui_version;
                cfg.notify_size_version = f.notify_size_version;
                cfg.notify_dock_version = f.notify_dock_version;
                cfg.dock_item_ids_version = f.dock_item_ids_version;
                cfg.shell_applied_seq = f.intent_shell_seq;
                cfg.liquid_glass = f.liquid_glass;
            }
        }
        Section::Window => {
            if let Ok(f) = toml::from_str::<WindowFile>(&text) {
                cfg.main_window = f.main_window;
                cfg.main_maxed = f.main_maxed;
            }
        }
        Section::Cards => {
            if let Ok(f) = toml::from_str::<CardsFile>(&text) {
                cfg.cards = f.cards;
            }
        }
        Section::Dock => {
            if let Ok(f) = toml::from_str::<DockFile>(&text) {
                cfg.dock = f.dock;
            }
        }
        Section::Runtime => {
            if let Ok(f) = toml::from_str::<RuntimeFile>(&text) {
                cfg.pomodoro = f.pomodoro;
                cfg.render_applied_seq = f.intent.render_seq;
            }
        }
    }
}

/// 把旧单文件里的某段搬到聚合对象上（迁移 / 只读回退共用）。
pub(super) fn take_from_legacy(cfg: &mut Config, sec: Section, l: &Config) {
    match sec {
        Section::Settings => {
            cfg.settings = l.settings.clone();
            cfg.size_version = l.size_version;
            cfg.ui_version = l.ui_version;
            cfg.notify_size_version = l.notify_size_version;
            cfg.notify_dock_version = l.notify_dock_version;
            cfg.dock_item_ids_version = l.dock_item_ids_version;
            cfg.liquid_glass = l.liquid_glass.clone();
        }
        Section::Window => {
            cfg.main_window = l.main_window;
            cfg.main_maxed = l.main_maxed;
        }
        Section::Cards => cfg.cards = l.cards.clone(),
        Section::Dock => cfg.dock = l.dock.clone(),
        Section::Runtime => cfg.pomodoro = l.pomodoro.clone(),
    }
}

/// 把合并结果规范化：与「读回来再写出去」等价（丢掉已删除的历史字段）。
pub(super) fn normalize(sec: Section, t: toml::Table) -> toml::Table {
    let mut probe = Config::default();
    apply_section(&mut probe, sec, &t);
    match section_table(&probe, sec) {
        Ok(x) => x,
        Err(_) => t,
    }
}
