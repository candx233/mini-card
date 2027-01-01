//! `MainState` ↔ `Config` 的持久化映射：读取、全量写回、差量写回与脏检查。
//!
//! `apply_to_config`（全量快照）、`apply_diff_to_config`（只写相对 `base` 真改过的字段）、
//! `persisted_diff`（是否值得落盘）共用下方唯一一张 [`PERSIST_FIELDS`] 字段表：
//! 每条声明给出「是否变化」与「按什么口径写回」，三处入口只遍历表，不再各维护一份
//! 字段清单，避免新增或调整字段时漏改其中一处。
//!
//! 玻璃刻度：`glass_thickness` / `glass_blur` 是新档位 0–100，读取统一走
//! `Settings::effective_glass_profile()`；写入只改 `settings.glass_profile = Some(...)`，
//! 不覆盖旧 `glass_alpha` / `glass_blur` 兼容字段。

use minicard_core::config::{Config, Theme, ZOrder};
use minicard_core::glass::GlassProfile;
use minicard_core::liquid_glass::{LiquidGlassMode, SurfaceRole, RECIPE_VERSION};

use super::MainState;

/// 一条主界面持久化字段声明。
struct PersistField {
    /// UI 值相对基线是否变化（只看 `MainState` 原始值；`persisted_diff` 用它）。
    changed: fn(&MainState, &MainState) -> bool,
    /// 把 UI 值按既定口径写进 `Config`（夹紧、枚举换算、守卫与选中卡门控都在这里）。
    write: fn(&MainState, &mut Config),
}

impl PersistField {
    const fn new(
        changed: fn(&MainState, &MainState) -> bool,
        write: fn(&MainState, &mut Config),
    ) -> Self {
        Self { changed, write }
    }
}

/// 选中卡的写回门控：模板预览/空 id 一律不写；其余必须精确命中 `selected_id`
/// （含禁用记录；失效 id 查找失败就什么都不写，绝不退回第一张启用卡）。
fn selected_card_mut<'a>(
    s: &MainState,
    cfg: &'a mut Config,
) -> Option<&'a mut minicard_core::config::CardInstance> {
    if s.selected_is_template || s.selected_id.is_empty() {
        return None;
    }
    cfg.cards.iter_mut().find(|c| c.id == s.selected_id)
}

/// 主界面持久化字段的唯一声明表。
///
/// 顺序与原手写实现一致：`settings` → `dock` → 选中卡；各条写入的配置字段互不重叠。
/// - `apply_to_config`：无条件调用每条 `write`（`city` 的守卫在 `write` 内）；
/// - `apply_diff_to_config`：仅当 `changed` 为真时调用该条 `write`；
/// - `persisted_diff`：任一条 `changed` 为真即为脏。
///
/// `z_desktop`/`z_top` 两个 UI 开关合成一条 `settings.z_order` 声明；选中卡的
/// `pin`/`x`/`y`/`rate_secs` 四个字段各自一条声明，差量时只写真正变了的那一项。
///
/// 玻璃刻度：两条 `write` 都只写 `glass_profile = Some(...)`（当前两维组成一个原子档位）；
/// 旧 `glass_alpha` / `glass_blur` 不在这里写，保留磁盘原值供旧版本回退。
const PERSIST_FIELDS: &[PersistField] = &[
    // ─── settings ───────────────────────────────────────────────────────────
    PersistField::new(
        |s, b| s.accent != b.accent,
        |s, cfg| cfg.settings.accent = s.accent,
    ),
    PersistField::new(
        |s, b| s.glass_thickness != b.glass_thickness,
        |s, cfg| {
            cfg.settings.glass_profile = Some(GlassProfile::new(
                s.glass_thickness.min(u8::MAX as u32) as u8,
                s.glass_blur.min(u8::MAX as u32) as u8,
            ));
        },
    ),
    PersistField::new(
        |s, b| s.glass_blur != b.glass_blur,
        |s, cfg| {
            cfg.settings.glass_profile = Some(GlassProfile::new(
                s.glass_thickness.min(u8::MAX as u32) as u8,
                s.glass_blur.min(u8::MAX as u32) as u8,
            ));
        },
    ),
    PersistField::new(
        |s, b| s.liquid_glass != b.liquid_glass,
        |s, cfg| {
            if s.liquid_glass {
                cfg.liquid_glass.mode = LiquidGlassMode::Auto;
                cfg.liquid_glass.recipe_version = RECIPE_VERSION;
                if cfg.liquid_glass.enabled_roles.is_empty() {
                    cfg.liquid_glass.enabled_roles = SurfaceRole::ALL.to_vec();
                }
            } else {
                cfg.liquid_glass.mode = LiquidGlassMode::Classic;
            }
        },
    ),
    PersistField::new(
        |s, b| s.theme_dark != b.theme_dark,
        |s, cfg| {
            cfg.settings.theme = if s.theme_dark {
                Theme::Dark
            } else {
                Theme::Light
            };
        },
    ),
    PersistField::new(
        |s, b| s.text_light != b.text_light,
        |s, cfg| cfg.settings.text_light = s.text_light,
    ),
    PersistField::new(
        |s, b| s.autostart != b.autostart,
        |s, cfg| cfg.settings.autostart = s.autostart,
    ),
    PersistField::new(
        |s, b| s.close_to_tray != b.close_to_tray,
        |s, cfg| cfg.settings.close_to_tray = s.close_to_tray,
    ),
    PersistField::new(
        |s, b| s.notify != b.notify,
        |s, cfg| cfg.settings.notify_card = s.notify,
    ),
    PersistField::new(
        |s, b| s.notify_body != b.notify_body,
        |s, cfg| cfg.settings.notify_show_body = s.notify_body,
    ),
    PersistField::new(
        |s, b| s.notify_per_app != b.notify_per_app,
        |s, cfg| cfg.settings.notify_max_per_app = s.notify_per_app.clamp(1, 3),
    ),
    PersistField::new(
        |s, b| s.z_desktop != b.z_desktop || s.z_top != b.z_top,
        |s, cfg| {
            cfg.settings.z_order = if s.z_top {
                ZOrder::Top
            } else if s.z_desktop {
                ZOrder::Desktop
            } else {
                ZOrder::Normal
            };
        },
    ),
    PersistField::new(
        |s, b| s.hotkey != b.hotkey,
        |s, cfg| cfg.settings.hotkey_on = s.hotkey,
    ),
    PersistField::new(
        |s, b| s.update_auto != b.update_auto,
        |s, cfg| cfg.settings.update_auto = s.update_auto,
    ),
    PersistField::new(
        |s, b| s.gap != b.gap,
        |s, cfg| cfg.settings.card_gap = s.gap as f32,
    ),
    PersistField::new(
        |s, b| s.city != b.city,
        |s, cfg| {
            if !s.city.trim().is_empty() && s.city != "自动检测" {
                cfg.settings.weather_city = s.city.clone();
            }
        },
    ),
    // ─── dock ───────────────────────────────────────────────────────────────
    PersistField::new(
        |s, b| s.dock_enabled != b.dock_enabled,
        |s, cfg| cfg.dock.enabled = s.dock_enabled,
    ),
    PersistField::new(
        |s, b| s.dock_pin != b.dock_pin,
        |s, cfg| cfg.dock.pinned = s.dock_pin,
    ),
    // 0.1.7 智能避让：Dock 运行时恒置顶，旧 dock.z 字段只保留配置兼容。
    // 主界面不把它当可调项，也不在保存时改写，保证旧 Desktop/Normal 可原样回退。
    PersistField::new(
        |s, b| s.dock_hide_icons != b.dock_hide_icons,
        |s, cfg| cfg.dock.hide_desktop_icons = s.dock_hide_icons,
    ),
    PersistField::new(
        |s, b| s.dock_notify != b.dock_notify,
        |s, cfg| cfg.dock.notify = s.dock_notify,
    ),
    PersistField::new(
        |s, b| s.dock_sys_audio != b.dock_sys_audio,
        |s, cfg| cfg.dock.sys_audio = s.dock_sys_audio,
    ),
    PersistField::new(
        |s, b| s.dock_sys_network != b.dock_sys_network,
        |s, cfg| cfg.dock.sys_network = s.dock_sys_network,
    ),
    PersistField::new(
        |s, b| s.dock_sys_battery != b.dock_sys_battery,
        |s, cfg| cfg.dock.sys_battery = s.dock_sys_battery,
    ),
    PersistField::new(
        |s, b| s.dock_size != b.dock_size,
        |s, cfg| cfg.dock.size = s.dock_size.clamp(32, 56) as u8,
    ),
    PersistField::new(
        |s, b| s.dock_mag != b.dock_mag,
        |s, cfg| cfg.dock.mag = s.dock_mag.min(100) as u8,
    ),
    // ─── 选中卡（精确命中 selected_id；模板/空 id/失效 id 不写）──────────────
    PersistField::new(
        |s, b| s.pin != b.pin,
        |s, cfg| {
            if let Some(card) = selected_card_mut(s, cfg) {
                card.pinned = s.pin;
            }
        },
    ),
    PersistField::new(
        |s, b| s.x != b.x,
        |s, cfg| {
            if let Some(card) = selected_card_mut(s, cfg) {
                card.pos[0] = s.x as f32;
            }
        },
    ),
    PersistField::new(
        |s, b| s.y != b.y,
        |s, cfg| {
            if let Some(card) = selected_card_mut(s, cfg) {
                card.pos[1] = s.y as f32;
            }
        },
    ),
    PersistField::new(
        |s, b| s.rate_secs != b.rate_secs,
        |s, cfg| {
            if let Some(card) = selected_card_mut(s, cfg) {
                card.refresh_ms = s.rate_secs as u64 * 1000;
            }
        },
    ),
];

impl MainState {
    /// 把 `config.toml` 映射成四页要用的状态。
    ///
    /// 这里只做**读**；页面改动的写回见 [`MainState::apply_to_config`] 与
    /// [`MainState::apply_diff_to_config`]。
    pub fn from_config(cfg: &Config) -> Self {
        let mut s = Self::default();
        let enabled: Vec<_> = cfg.cards.iter().filter(|c| c.enabled).collect();
        s.cards_on_desk = enabled.len();
        s.show_on_desk = !enabled.is_empty();
        s.selected_is_template = enabled.is_empty();
        if let Some(c) = enabled.first() {
            s.selected_id = c.id.clone();
            s.pin = c.pinned;
            s.x = c.pos[0].round() as i32;
            s.y = c.pos[1].round() as i32;
            s.rate_secs = match c.refresh_ms {
                0..=1499 => 1,
                1500..=3499 => 2,
                _ => 5,
            };
        } else {
            s.x = cfg.main_window[0].round() as i32;
            s.y = cfg.main_window[1].round() as i32;
        }
        s.gap = cfg.settings.card_gap.round() as i32;
        s.accent = cfg.settings.accent;

        s.dock_enabled = cfg.dock.enabled;
        s.dock_pin = cfg.dock.pinned;
        s.dock_hide_icons = cfg.dock.hide_desktop_icons;
        s.dock_notify = cfg.dock.notify;
        s.dock_sys_audio = cfg.dock.sys_audio;
        s.dock_sys_network = cfg.dock.sys_network;
        s.dock_sys_battery = cfg.dock.sys_battery;
        // 旧配置里非法尺寸/强度只影响显示层：规整到合法四档并夹到 0..100，
        // 不借打开主界面改写磁盘原值；用户真的调整后才会按合法值写回。
        s.dock_size = crate::dock::normalize_dock_size(cfg.dock.size as u32);
        s.dock_mag = (cfg.dock.mag as u32).min(100);

        let glass = cfg.settings.effective_glass_profile();
        s.glass_thickness = glass.thickness as u32;
        s.glass_blur = glass.blur as u32;
        s.liquid_glass = cfg.liquid_glass.effective_mode() == LiquidGlassMode::Auto
            && !cfg.liquid_glass.enabled_roles.is_empty();
        s.theme_dark = cfg.settings.theme != Theme::Light;
        s.text_light = cfg.settings.text_light;
        s.autostart = cfg.settings.autostart;
        s.close_to_tray = cfg.settings.close_to_tray;
        s.notify = cfg.settings.notify_card;
        s.notify_body = cfg.settings.notify_show_body;
        s.notify_per_app = cfg.settings.notify_max_per_app.clamp(1, 3);
        s.z_desktop = cfg.settings.z_order == ZOrder::Desktop;
        s.z_top = cfg.settings.z_order == ZOrder::Top;
        s.hotkey = cfg.settings.hotkey_on;
        s.update_auto = cfg.settings.update_auto;
        s.city = if cfg.settings.weather_city.trim().is_empty() {
            "自动检测".into()
        } else {
            cfg.settings.weather_city.clone()
        };
        s.city_input = s.city.clone();
        s
    }

    /// 页面改动 → `Config`。只写四页真正持有的字段，不碰其余配置。
    ///
    /// 全量快照：按 [`PERSIST_FIELDS`] 原样写回每条声明（夹紧与守卫在各自 `write` 内）。
    pub fn apply_to_config(&self, cfg: &mut Config) {
        for field in PERSIST_FIELDS {
            (field.write)(self, cfg);
        }
    }

    /// 只写「本界面真正改过」的字段。
    ///
    /// 主窗是**长生命周期**的：打开期间卡片可能被拖到新位置、Dock 可能被重新排序，
    /// 这些改动由卡片进程直接写 config。若每次点击都把整份 `MainState` 盖回去，
    /// 就会把外部改动打回打开时的快照。这里用 `base`（上一次保存后的状态）做差分：
    /// 只有值真的变了的字段才写，且卡片位置/固定/刷新只写变了的那个。
    ///
    /// 显隐只走 plan_visibility_intent + card.add/card.enable 意图，绝不在这里
    /// 用 state.show_on_desk 做差量写回（否则会和 pending 目标双写、互相打架）。
    /// 选中卡字段由 [`selected_card_mut`] 精确命中当前 `selected_id`；模板/空 id/
    /// 失效选择绝不误改别的卡（见 [`PERSIST_FIELDS`] 末尾四条）。
    pub fn apply_diff_to_config(&self, base: &MainState, cfg: &mut Config) {
        for field in PERSIST_FIELDS {
            if (field.changed)(self, base) {
                (field.write)(self, cfg);
            }
        }
    }

    /// 是否有可能需要落盘的字段发生了变化（UI 临时状态不算）。
    pub fn persisted_diff(&self, base: &MainState) -> bool {
        PERSIST_FIELDS
            .iter()
            .any(|field| (field.changed)(self, base))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minicard_core::config::{CardInstance, CardKind};

    #[test]
    fn from_config_maps_real_fields() {
        let mut cfg = Config::default();
        cfg.settings.accent = [241, 151, 194];
        cfg.settings.theme = Theme::Dark; // 深玻璃档
        cfg.settings.glass_alpha = 177;
        cfg.settings.glass_blur = 88;
        cfg.settings.glass_profile = Some(GlassProfile::new(45, 5));
        cfg.settings.card_gap = 15.0;
        cfg.settings.notify_card = true;
        cfg.settings.notify_max_per_app = 2;
        cfg.settings.hotkey_on = false;
        cfg.dock.enabled = true;
        cfg.dock.pinned = true;
        cfg.dock.size = 48;
        cfg.dock.mag = 50;
        cfg.dock.notify = true;
        cfg.dock.hide_desktop_icons = true;
        cfg.dock.z = ZOrder::Desktop;
        let s = MainState::from_config(&cfg);
        assert_eq!(s.accent, [241, 151, 194]);
        assert_eq!((s.glass_thickness, s.glass_blur), (45, 5));
        assert!(s.theme_dark, "Dark 应映射为深玻璃");
        assert!(s.text_light, "缺字段默认白字");
        let mut out = cfg.clone();
        s.apply_to_config(&mut out);
        assert_eq!(out.settings.theme, Theme::Dark);
        assert_eq!(out.settings.glass_profile, Some(GlassProfile::new(45, 5)));
        assert_eq!(
            (out.settings.glass_alpha, out.settings.glass_blur),
            (177, 88),
            "全量写回新 profile 不覆盖旧兼容字段"
        );
        assert_eq!(s.gap, 15);
        assert!(s.dock_enabled && s.dock_pin);
        assert_eq!(
            out.dock.z,
            ZOrder::Desktop,
            "旧 Dock 层级原样保留，不暴露为可调状态"
        );
        assert_eq!((s.dock_size, s.dock_mag), (48, 50));
        assert_eq!(s.notify_per_app, 2);
        assert!(!s.hotkey);
    }

    #[test]
    fn legacy_dock_layer_is_preserved_without_becoming_editable_state() {
        use ZOrder::{Desktop, Normal, Top};
        for legacy in [Top, Normal, Desktop] {
            let mut cfg = Config::default();
            cfg.dock.z = legacy;
            let base = MainState::from_config(&cfg);
            let mut edited = base.clone();
            edited.dock_size = 40;

            let mut out = cfg.clone();
            edited.apply_to_config(&mut out);
            assert_eq!(
                out.dock.z, legacy,
                "全量写回不得改写旧 dock.z（{legacy:?}）"
            );
            assert_eq!(out.dock.size, 40, "其它 Dock 字段仍正常写回");

            let mut out_diff = cfg.clone();
            assert!(edited.persisted_diff(&base), "改其它字段仍应被识别为已修改");
            edited.apply_diff_to_config(&base, &mut out_diff);
            assert_eq!(
                out_diff.dock.z, legacy,
                "差分写回不得改写旧 dock.z（{legacy:?}）"
            );
            assert_eq!(out_diff.dock.size, 40, "其它 Dock 字段仍正常写回");
        }
    }

    #[test]
    fn apply_to_config_round_trips_page_fields() {
        let mut cfg = Config::default();
        cfg.settings.glass_alpha = 111;
        cfg.settings.glass_blur = 88;
        let mut s = MainState::from_config(&cfg);
        s.accent = [63, 169, 122];
        s.glass_thickness = 30;
        s.glass_blur = 12;
        s.theme_dark = true;
        s.text_light = false;
        s.autostart = true;
        s.notify_per_app = 3;
        s.dock_enabled = true;
        s.dock_pin = true;
        s.dock_size = 56;
        s.dock_mag = 70;
        s.z_desktop = false;
        cfg.settings.theme = Theme::Light;
        s.apply_to_config(&mut cfg);
        assert_eq!(cfg.settings.accent, [63, 169, 122]);
        assert_eq!(cfg.settings.glass_profile, Some(GlassProfile::new(30, 12)));
        assert_eq!(
            (cfg.settings.glass_alpha, cfg.settings.glass_blur),
            (111, 88),
            "只写 glass_profile，旧兼容字段原样保留"
        );
        assert_eq!(cfg.settings.theme, Theme::Dark);
        assert!(!cfg.settings.text_light, "深字应写回 text_light=false");
        assert!(cfg.settings.autostart);
        assert_eq!(cfg.settings.notify_max_per_app, 3);
        assert!(cfg.dock.enabled);
        assert_eq!(cfg.dock.size, 56);
        assert_eq!(cfg.dock.mag, 70);
        assert_eq!(cfg.settings.z_order, ZOrder::Normal);
    }

    #[test]
    fn from_config_reads_effective_profile_and_does_not_write_legacy_none_on_other_edits() {
        let mut legacy = Config::default();
        legacy.settings.glass_profile = None;
        legacy.settings.glass_alpha = 120;
        legacy.settings.glass_blur = 80;
        let base = MainState::from_config(&legacy);
        assert_eq!((base.glass_thickness, base.glass_blur), (30, 30));
        // 缺字段的存量配置：只改其他设置时不得顺手把旧字段改成新默认，也不写 profile。
        let mut other = base.clone();
        other.accent = [9, 8, 7];
        let mut out = legacy.clone();
        other.apply_diff_to_config(&base, &mut out);
        assert_eq!(out.settings.accent, [9, 8, 7]);
        assert_eq!(out.settings.glass_profile, None);
        assert_eq!((out.settings.glass_alpha, out.settings.glass_blur), (120, 80));

        // 首次真正改玻璃档位：只写显式 Some，不碰两个旧字段，也不碰其它设置。
        let mut edit = base.clone();
        edit.glass_blur = 64;
        let mut out = legacy.clone();
        edit.apply_diff_to_config(&base, &mut out);
        assert_eq!(out.settings.glass_profile, Some(GlassProfile::new(30, 64)));
        assert_eq!((out.settings.glass_alpha, out.settings.glass_blur), (120, 80));
        assert_eq!(out.settings.accent, legacy.settings.accent);
        assert_eq!(out.settings.theme, legacy.settings.theme);
        assert_eq!(out.settings.autostart, legacy.settings.autostart);
    }

    #[test]
    fn disk_five_seconds_round_trips_to_config() {
        let mut cfg = Config::default();
        cfg.cards[0].enabled = true;
        cfg.cards[0].kind = CardKind::Disks;
        cfg.cards[0].refresh_ms = 5000;
        let s = MainState::from_config(&cfg);
        assert_eq!(s.rate_secs, 5, "磁盘卡默认 5000ms 必须显示「5 秒」高亮");
        let mut out = cfg.clone();
        s.apply_to_config(&mut out);
        assert_eq!(out.cards[0].refresh_ms, 5000, "5000ms 往返必须仍写 5000ms");
    }

    #[test]
    fn disk_rate_three_seconds_reads_as_two_seconds() {
        let mut cfg = Config::default();
        cfg.cards[0].enabled = true;
        cfg.cards[0].kind = CardKind::Disks;
        cfg.cards[0].refresh_ms = 3000;
        let s = MainState::from_config(&cfg);
        assert_eq!(s.rate_secs, 2, "历史 3000ms 落「2 秒」档");
    }

    #[test]
    fn diff_only_writes_changed_fields_and_keeps_live_card_pos() {
        let mut live = Config::default();
        if live.cards.is_empty() {
            return;
        }
        live.cards[0].enabled = true;
        live.cards[0].pos = [100.0, 200.0];
        live.cards[0].pinned = false;
        live.cards[0].refresh_ms = 1000;
        let base = MainState::from_config(&live);
        let mut ui = base.clone();
        ui.x = 42; // 只改 X
        ui.accent = [1, 2, 3];
        assert!(ui.persisted_diff(&base));

        // 外部把卡片拖到 (500,600)：Y 和固定状态不能被主界面的旧快照覆盖
        live.cards[0].pos = [500.0, 600.0];
        live.cards[0].pinned = true;
        ui.apply_diff_to_config(&base, &mut live);
        assert_eq!(live.cards[0].pos[0], 42.0);
        assert_eq!(live.cards[0].pos[1], 600.0);
        assert!(live.cards[0].pinned);
        assert_eq!(live.settings.accent, [1, 2, 3]);
    }

    #[test]
    fn show_flag_is_ui_only_and_never_directly_written_as_diff() {
        let mut cfg = Config::default();
        cfg.cards[0].enabled = true;
        cfg.cards[1].enabled = true;
        let base = MainState::from_config(&cfg);
        let mut ui = base.clone();
        ui.selected_id = cfg.cards[1].id.clone();
        ui.show_on_desk = !base.show_on_desk;
        assert!(
            !ui.persisted_diff(&base),
            "显隐目标不是差量字段，必须走意图队列"
        );
        ui.apply_diff_to_config(&base, &mut cfg);
        assert!(cfg.cards[0].enabled);
        assert!(cfg.cards[1].enabled, "直接改 UI 开关不得落盘");
    }

    #[test]
    fn card_fields_write_exact_selected_id_including_disabled_record_never_template() {
        let mut cfg = Config::default();
        cfg.cards.clear();
        let mk = |id: &str, kind: CardKind, enabled: bool| CardInstance {
            id: id.into(),
            kind,
            enabled,
            size: [120.0, 120.0],
            pos: [10.0, 20.0],
            refresh_ms: 1000,
            pinned: false,
            show_gpu: true,
            warn90: true,
            todo: Vec::new(),
        };
        cfg.cards = vec![
            mk("perf-on", CardKind::Performance, true),
            mk("weather-off", CardKind::Weather, false),
        ];
        let base = MainState::from_config(&cfg);

        // 选中的是禁用天气记录：字段仍可编辑，并且只命中这一条。
        let mut ui = base.clone();
        ui.selected_is_template = false;
        ui.selected_id = "weather-off".into();
        ui.x = 333;
        ui.pin = true;
        ui.rate_secs = 5;
        assert!(ui.persisted_diff(&base));
        ui.apply_diff_to_config(&base, &mut cfg);
        assert_eq!(cfg.cards[0].pos, [10.0, 20.0], "启用性能卡不能被误写");
        assert!(!cfg.cards[0].pinned);
        assert_eq!(cfg.cards[1].pos, [333.0, 20.0]);
        assert!(cfg.cards[1].pinned);
        assert_eq!(cfg.cards[1].refresh_ms, 5000);
        assert!(!cfg.cards[1].enabled, "字段写回不改变显隐");

        // 全量写回同样精确命中门控，不退回第一张启用卡。
        let snapshot = ui.clone();
        let mut out = cfg.clone();
        snapshot.apply_to_config(&mut out);
        assert_eq!(out.cards[0].pos, [10.0, 20.0]);
        assert_eq!(out.cards[1].pos, [333.0, 20.0]);

        // 模板预览：即使 UI 数字被误改，也不写任何卡。
        let mut tpl = base.clone();
        tpl.selected_is_template = true;
        tpl.selected_id.clear();
        tpl.x = 999;
        tpl.pin = true;
        let before = cfg.clone();
        tpl.apply_diff_to_config(&base, &mut cfg);
        assert_eq!(cfg.cards, before.cards);
        let mut out = before.clone();
        tpl.apply_to_config(&mut out);
        assert_eq!(out.cards, before.cards);

        // 失效 id（记录被外部删除）：精确查找失败，绝不修改别的卡。
        let mut stale = base.clone();
        stale.selected_is_template = false;
        stale.selected_id = "gone-record".into();
        stale.x = 777;
        stale.pin = true;
        let before = cfg.clone();
        stale.apply_diff_to_config(&base, &mut cfg);
        assert_eq!(cfg.cards, before.cards);
        let mut out = before.clone();
        stale.apply_to_config(&mut out);
        assert_eq!(out.cards, before.cards);
    }

    #[test]
    fn z_order_three_state_round_trips() {
        let mut cfg = Config::default();
        let base = MainState::from_config(&cfg);
        let mut ui = base.clone();
        ui.z_desktop = false;
        ui.z_top = true;
        ui.apply_diff_to_config(&base, &mut cfg);
        assert_eq!(cfg.settings.z_order, ZOrder::Top);

        let base2 = MainState::from_config(&cfg);
        let mut ui2 = base2.clone();
        ui2.z_desktop = false;
        ui2.z_top = false;
        ui2.apply_diff_to_config(&base2, &mut cfg);
        assert_eq!(cfg.settings.z_order, ZOrder::Normal);

        let base3 = MainState::from_config(&cfg);
        let mut ui3 = base3.clone();
        ui3.z_desktop = true;
        ui3.z_top = false;
        ui3.apply_diff_to_config(&base3, &mut cfg);
        assert_eq!(cfg.settings.z_order, ZOrder::Desktop);
    }

    #[test]
    fn liquid_glass_toggle_writes_mode_and_keeps_roles_and_intensity() {
        use minicard_core::liquid_glass::{LiquidGlassMode, SurfaceRole, RECIPE_VERSION};

        // auto + 有角色 = UI 开启；关闭只写 classic，不动角色/强度/配方版本。
        let mut cfg = Config::default();
        cfg.liquid_glass.mode = LiquidGlassMode::Auto;
        cfg.liquid_glass.intensity = 1.2;
        cfg.liquid_glass.enabled_roles = vec![SurfaceRole::Card, SurfaceRole::Dock];
        let base = MainState::from_config(&cfg);
        assert!(base.liquid_glass, "mode=auto 且 enabled_roles 非空应显示开启");
        let mut off = base.clone();
        off.liquid_glass = false;
        let mut out = cfg.clone();
        off.apply_diff_to_config(&base, &mut out);
        assert_eq!(out.liquid_glass.mode, LiquidGlassMode::Classic);
        assert_eq!(out.liquid_glass.enabled_roles, cfg.liquid_glass.enabled_roles);
        assert_eq!(out.liquid_glass.intensity, 1.2);
        assert_eq!(out.liquid_glass.recipe_version, RECIPE_VERSION);
        assert!(!MainState::from_config(&out).liquid_glass);

        // 默认 classic（角色为空）开启：补全所有角色并采用当前配方版本。
        let mut empty = Config::default();
        empty.liquid_glass.recipe_version = 99;
        empty.liquid_glass.enabled_roles.clear();
        let base_off = MainState::from_config(&empty);
        assert!(!base_off.liquid_glass);
        let mut on = base_off.clone();
        on.liquid_glass = true;
        let mut out_on = empty.clone();
        on.apply_diff_to_config(&base_off, &mut out_on);
        assert_eq!(out_on.liquid_glass.mode, LiquidGlassMode::Auto);
        assert_eq!(out_on.liquid_glass.recipe_version, RECIPE_VERSION);
        assert_eq!(
            out_on.liquid_glass.enabled_roles,
            SurfaceRole::ALL.to_vec(),
            "空角色列表开启时补全所有角色"
        );
        assert!(MainState::from_config(&out_on).liquid_glass);
    }

    #[test]
    fn diff_writes_card_position_when_ui_changed() {
        let mut cfg = Config::default();
        if cfg.cards.is_empty() {
            return;
        }
        cfg.cards[0].enabled = true;
        cfg.cards[0].pos = [10.0, 20.0];
        let base = MainState::from_config(&cfg);
        let mut ui = base.clone();
        ui.x = 300;
        ui.y = 400;
        ui.apply_diff_to_config(&base, &mut cfg);
        assert_eq!(cfg.cards[0].pos, [300.0, 400.0]);
    }
}

/// 三处持久化入口的统一声明表对照测试。
///
/// `legacy_apply_*` / `legacy_persisted_diff` 是表驱动重构前手写实现的对照副本：
/// 除玻璃两项按 2026-12-19 新刻度改为写 `glass_profile` 外，其余字段保留旧逐行逻辑，
/// 作为 oracle 与新表驱动实现逐字段、逐边界值、逐选中态对照；任何输出差异都会让测试失败。
#[cfg(test)]
mod persist_equivalence_tests {
    use super::*;
    use crate::state::CardPending;
    use minicard_core::config::{CardInstance, CardKind};

    // ─── 冻结的旧实现 oracle（重构前逐行副本，仅方法改名）─────────────────────
    impl MainState {
        /// 页面改动 → `Config`。只写四页真正持有的字段，不碰其余配置。
        fn legacy_apply_to_config(&self, cfg: &mut Config) {
            cfg.settings.accent = self.accent;
            cfg.settings.glass_profile = Some(GlassProfile::new(
                self.glass_thickness.min(100) as u8,
                self.glass_blur.min(100) as u8,
            ));
            if self.liquid_glass {
                cfg.liquid_glass.mode = LiquidGlassMode::Auto;
                cfg.liquid_glass.recipe_version = RECIPE_VERSION;
                if cfg.liquid_glass.enabled_roles.is_empty() {
                    cfg.liquid_glass.enabled_roles = SurfaceRole::ALL.to_vec();
                }
            } else {
                cfg.liquid_glass.mode = LiquidGlassMode::Classic;
            }
            cfg.settings.theme = if self.theme_dark {
                Theme::Dark
            } else {
                Theme::Light
            };
            cfg.settings.text_light = self.text_light;
            cfg.settings.autostart = self.autostart;
            cfg.settings.close_to_tray = self.close_to_tray;
            cfg.settings.notify_card = self.notify;
            cfg.settings.notify_show_body = self.notify_body;
            cfg.settings.notify_max_per_app = self.notify_per_app.clamp(1, 3);
            cfg.settings.z_order = if self.z_top {
                ZOrder::Top
            } else if self.z_desktop {
                ZOrder::Desktop
            } else {
                ZOrder::Normal
            };
            cfg.settings.hotkey_on = self.hotkey;
            cfg.settings.update_auto = self.update_auto;
            cfg.settings.card_gap = self.gap as f32;
            if !self.city.trim().is_empty() && self.city != "自动检测" {
                cfg.settings.weather_city = self.city.clone();
            }

            cfg.dock.enabled = self.dock_enabled;
            cfg.dock.pinned = self.dock_pin;
            // 0.1.7 智能避让：Dock 运行时恒置顶，旧 dock.z 字段只保留配置兼容。
            // 主界面不再把它当可调项，也不在保存时改写，保证旧 Desktop/Normal 可原样回退。
            cfg.dock.hide_desktop_icons = self.dock_hide_icons;
            cfg.dock.notify = self.dock_notify;
            cfg.dock.sys_audio = self.dock_sys_audio;
            cfg.dock.sys_network = self.dock_sys_network;
            cfg.dock.sys_battery = self.dock_sys_battery;
            cfg.dock.size = self.dock_size.clamp(32, 56) as u8;
            cfg.dock.mag = self.dock_mag.min(100) as u8;

            if let Some(card) = cfg.cards.iter_mut().find(|c| {
                !self.selected_is_template
                    && !self.selected_id.is_empty()
                    && c.id == self.selected_id
            }) {
                card.pinned = self.pin;
                card.pos = [self.x as f32, self.y as f32];
                card.refresh_ms = self.rate_secs as u64 * 1000;
            }
        }
        /// 只写「本界面真正改过」的字段。
        ///
        /// 主窗是**长生命周期**的：打开期间卡片可能被拖到新位置、Dock 可能被重新排序，
        /// 这些改动由卡片进程直接写 config。若每次点击都把整份 `MainState` 盖回去，
        /// 就会把外部改动打回打开时的快照。这里用 `base`（上一次保存后的状态）做差分：
        /// 只有值真的变了的字段才写，且卡片位置/固定/刷新只写变了的那个。
        fn legacy_apply_diff_to_config(&self, base: &MainState, cfg: &mut Config) {
            if self.accent != base.accent {
                cfg.settings.accent = self.accent;
            }
            if self.glass_thickness != base.glass_thickness || self.glass_blur != base.glass_blur {
                cfg.settings.glass_profile = Some(GlassProfile::new(
                    self.glass_thickness.min(100) as u8,
                    self.glass_blur.min(100) as u8,
                ));
            }
            if self.liquid_glass != base.liquid_glass {
                if self.liquid_glass {
                    cfg.liquid_glass.mode = LiquidGlassMode::Auto;
                    cfg.liquid_glass.recipe_version = RECIPE_VERSION;
                    if cfg.liquid_glass.enabled_roles.is_empty() {
                        cfg.liquid_glass.enabled_roles = SurfaceRole::ALL.to_vec();
                    }
                } else {
                    cfg.liquid_glass.mode = LiquidGlassMode::Classic;
                }
            }
            if self.theme_dark != base.theme_dark {
                cfg.settings.theme = if self.theme_dark {
                    Theme::Dark
                } else {
                    Theme::Light
                };
            }
            if self.text_light != base.text_light {
                cfg.settings.text_light = self.text_light;
            }
            if self.autostart != base.autostart {
                cfg.settings.autostart = self.autostart;
            }
            if self.close_to_tray != base.close_to_tray {
                cfg.settings.close_to_tray = self.close_to_tray;
            }
            if self.notify != base.notify {
                cfg.settings.notify_card = self.notify;
            }
            if self.notify_body != base.notify_body {
                cfg.settings.notify_show_body = self.notify_body;
            }
            if self.notify_per_app != base.notify_per_app {
                cfg.settings.notify_max_per_app = self.notify_per_app.clamp(1, 3);
            }
            if self.z_desktop != base.z_desktop || self.z_top != base.z_top {
                cfg.settings.z_order = if self.z_top {
                    ZOrder::Top
                } else if self.z_desktop {
                    ZOrder::Desktop
                } else {
                    ZOrder::Normal
                };
            }
            if self.hotkey != base.hotkey {
                cfg.settings.hotkey_on = self.hotkey;
            }
            if self.update_auto != base.update_auto {
                cfg.settings.update_auto = self.update_auto;
            }
            if self.gap != base.gap {
                cfg.settings.card_gap = self.gap as f32;
            }
            if self.city != base.city && !self.city.trim().is_empty() && self.city != "自动检测"
            {
                cfg.settings.weather_city = self.city.clone();
            }

            if self.dock_enabled != base.dock_enabled {
                cfg.dock.enabled = self.dock_enabled;
            }
            if self.dock_pin != base.dock_pin {
                cfg.dock.pinned = self.dock_pin;
            }
            if self.dock_hide_icons != base.dock_hide_icons {
                cfg.dock.hide_desktop_icons = self.dock_hide_icons;
            }
            if self.dock_notify != base.dock_notify {
                cfg.dock.notify = self.dock_notify;
            }
            if self.dock_sys_audio != base.dock_sys_audio {
                cfg.dock.sys_audio = self.dock_sys_audio;
            }
            if self.dock_sys_network != base.dock_sys_network {
                cfg.dock.sys_network = self.dock_sys_network;
            }
            if self.dock_sys_battery != base.dock_sys_battery {
                cfg.dock.sys_battery = self.dock_sys_battery;
            }
            if self.dock_size != base.dock_size {
                cfg.dock.size = self.dock_size.clamp(32, 56) as u8;
            }
            if self.dock_mag != base.dock_mag {
                cfg.dock.mag = self.dock_mag.min(100) as u8;
            }

            let pos_changed = self.x != base.x || self.y != base.y;
            let pin_changed = self.pin != base.pin;
            let rate_changed = self.rate_secs != base.rate_secs;
            // 显隐只走 plan_visibility_intent + card.add/card.enable 意图，绝不在这里
            // 用 state.show_on_desk 做差量写回（否则会和 pending 目标双写、互相打架）。
            // 其余字段必须精确命中当前 selected_id；找不到就什么都不写——
            // 删除「退回第一张启用卡」的兜底，模板/失效选择绝不能误改别的卡。
            if !self.selected_is_template && (pos_changed || pin_changed || rate_changed) {
                if let Some(card) = cfg
                    .cards
                    .iter_mut()
                    .find(|c| !self.selected_id.is_empty() && c.id == self.selected_id)
                {
                    if pin_changed {
                        card.pinned = self.pin;
                    }
                    if self.x != base.x {
                        card.pos[0] = self.x as f32;
                    }
                    if self.y != base.y {
                        card.pos[1] = self.y as f32;
                    }
                    if rate_changed {
                        card.refresh_ms = self.rate_secs as u64 * 1000;
                    }
                }
            }
        }

        /// 是否有可能需要落盘的字段发生了变化（UI 临时状态不算）。
        fn legacy_persisted_diff(&self, base: &MainState) -> bool {
            self.accent != base.accent
                || self.glass_thickness != base.glass_thickness
                || self.glass_blur != base.glass_blur
                || self.liquid_glass != base.liquid_glass
                || self.theme_dark != base.theme_dark
                || self.text_light != base.text_light
                || self.autostart != base.autostart
                || self.close_to_tray != base.close_to_tray
                || self.notify != base.notify
                || self.notify_body != base.notify_body
                || self.notify_per_app != base.notify_per_app
                || self.z_desktop != base.z_desktop
                || self.z_top != base.z_top
                || self.hotkey != base.hotkey
                || self.update_auto != base.update_auto
                || self.gap != base.gap
                || self.city != base.city
                || self.dock_enabled != base.dock_enabled
                || self.dock_pin != base.dock_pin
                || self.dock_hide_icons != base.dock_hide_icons
                || self.dock_notify != base.dock_notify
                || self.dock_sys_audio != base.dock_sys_audio
                || self.dock_sys_network != base.dock_sys_network
                || self.dock_sys_battery != base.dock_sys_battery
                || self.dock_size != base.dock_size
                || self.dock_mag != base.dock_mag
                || self.pin != base.pin
                || self.x != base.x
                || self.y != base.y
                || self.rate_secs != base.rate_secs
        }
    }

    // ─── 夹具与比对工具 ─────────────────────────────────────────────────────
    fn card(
        id: &str,
        kind: CardKind,
        enabled: bool,
        pos: [f32; 2],
        refresh_ms: u64,
        pinned: bool,
    ) -> CardInstance {
        CardInstance {
            id: id.into(),
            kind,
            enabled,
            size: [120.0, 120.0],
            pos,
            refresh_ms,
            pinned,
            show_gpu: true,
            warn90: true,
            todo: Vec::new(),
        }
    }

    fn fixture_cfg() -> Config {
        let mut cfg = Config::default();
        cfg.cards = vec![
            card(
                "perf-on",
                CardKind::Performance,
                true,
                [10.0, 20.0],
                1000,
                false,
            ),
            card("todo-on", CardKind::Todo, true, [130.0, 220.0], 2000, false),
            card(
                "weather-off",
                CardKind::Weather,
                false,
                [7.0, 8.0],
                5000,
                true,
            ),
        ];
        cfg.settings.accent = [76, 154, 255];
        // 旧字段设为哨兵：映射新 profile 时任何写入旧字段都会被对照测试抓到。
        cfg.settings.glass_alpha = 177;
        cfg.settings.glass_blur = 88;
        cfg.settings.glass_profile = Some(GlassProfile::new(45, 5));
        cfg.settings.theme = Theme::Light;
        cfg.settings.text_light = true;
        cfg.settings.autostart = false;
        cfg.settings.close_to_tray = true;
        cfg.settings.notify_card = false;
        cfg.settings.notify_show_body = true;
        cfg.settings.notify_max_per_app = 2;
        cfg.settings.z_order = ZOrder::Desktop;
        cfg.settings.hotkey_on = true;
        cfg.settings.update_auto = true;
        cfg.settings.card_gap = 12.0;
        cfg.settings.weather_city = "旧城".into();
        cfg.dock.enabled = true;
        cfg.dock.pinned = true;
        cfg.dock.hide_desktop_icons = true;
        cfg.dock.notify = true;
        cfg.dock.sys_audio = true;
        cfg.dock.sys_network = true;
        cfg.dock.sys_battery = true;
        cfg.dock.size = 48;
        cfg.dock.mag = 50;
        cfg.dock.z = ZOrder::Desktop;
        cfg
    }

    /// 只投影本映射可触及的 `Config` 字段（其余字段由整份 `Debug` 对照兜底）。
    #[derive(Debug, PartialEq)]
    struct MappedConfig {
        accent: [u8; 3],
        glass_profile: Option<GlassProfile>,
        glass_alpha: u8,
        glass_blur: u8,
        liquid_glass: minicard_core::liquid_glass::LiquidGlassConfig,
        theme: Theme,
        text_light: bool,
        autostart: bool,
        close_to_tray: bool,
        notify_card: bool,
        notify_show_body: bool,
        notify_max_per_app: u32,
        z_order: ZOrder,
        hotkey_on: bool,
        update_auto: bool,
        card_gap: f32,
        weather_city: String,
        dock_enabled: bool,
        dock_pinned: bool,
        dock_hide_desktop_icons: bool,
        dock_notify: bool,
        dock_sys_audio: bool,
        dock_sys_network: bool,
        dock_sys_battery: bool,
        dock_size: u8,
        dock_mag: u8,
        dock_z: ZOrder,
        cards: Vec<(String, bool, [f32; 2], u64)>,
    }

    fn mapped(cfg: &Config) -> MappedConfig {
        MappedConfig {
            accent: cfg.settings.accent,
            glass_profile: cfg.settings.glass_profile,
            glass_alpha: cfg.settings.glass_alpha,
            glass_blur: cfg.settings.glass_blur,
            liquid_glass: cfg.liquid_glass.clone(),
            theme: cfg.settings.theme,
            text_light: cfg.settings.text_light,
            autostart: cfg.settings.autostart,
            close_to_tray: cfg.settings.close_to_tray,
            notify_card: cfg.settings.notify_card,
            notify_show_body: cfg.settings.notify_show_body,
            notify_max_per_app: cfg.settings.notify_max_per_app,
            z_order: cfg.settings.z_order,
            hotkey_on: cfg.settings.hotkey_on,
            update_auto: cfg.settings.update_auto,
            card_gap: cfg.settings.card_gap,
            weather_city: cfg.settings.weather_city.clone(),
            dock_enabled: cfg.dock.enabled,
            dock_pinned: cfg.dock.pinned,
            dock_hide_desktop_icons: cfg.dock.hide_desktop_icons,
            dock_notify: cfg.dock.notify,
            dock_sys_audio: cfg.dock.sys_audio,
            dock_sys_network: cfg.dock.sys_network,
            dock_sys_battery: cfg.dock.sys_battery,
            dock_size: cfg.dock.size,
            dock_mag: cfg.dock.mag,
            dock_z: cfg.dock.z,
            cards: cfg
                .cards
                .iter()
                .map(|c| (c.id.clone(), c.pinned, c.pos, c.refresh_ms))
                .collect(),
        }
    }

    /// 同一输入下：全量写回、差量写回、脏检查三者都与旧实现逐字段等价（整份 Config 也不得有差异）。
    fn assert_same_as_legacy(
        scenario: &str,
        base: &MainState,
        state: &MainState,
        cfg: &Config,
    ) -> MappedConfig {
        // persisted_diff
        assert_eq!(
            state.persisted_diff(base),
            state.legacy_persisted_diff(base),
            "{scenario}: persisted_diff 与旧实现不一致"
        );

        // apply_to_config（全量快照）
        let mut legacy_full = cfg.clone();
        let mut actual_full = cfg.clone();
        state.legacy_apply_to_config(&mut legacy_full);
        state.apply_to_config(&mut actual_full);
        assert_eq!(
            mapped(&actual_full),
            mapped(&legacy_full),
            "{scenario}: apply_to_config 的映射字段与旧实现不一致"
        );
        assert_eq!(
            format!("{actual_full:?}"),
            format!("{legacy_full:?}"),
            "{scenario}: apply_to_config 改到了映射字段以外的 Config 内容"
        );

        // apply_diff_to_config（只写真改过的字段）
        let mut legacy_diff = cfg.clone();
        let mut actual_diff = cfg.clone();
        state.legacy_apply_diff_to_config(base, &mut legacy_diff);
        state.apply_diff_to_config(base, &mut actual_diff);
        assert_eq!(
            mapped(&actual_diff),
            mapped(&legacy_diff),
            "{scenario}: apply_diff_to_config 的映射字段与旧实现不一致"
        );
        assert_eq!(
            format!("{actual_diff:?}"),
            format!("{legacy_diff:?}"),
            "{scenario}: apply_diff_to_config 改到了映射字段以外的 Config 内容或漏写/多写"
        );
        mapped(&actual_full)
    }

    type Mutation = (&'static str, fn(&mut MainState));

    /// 与 `PERSIST_FIELDS` 逐项同序的 29 个字段变更（每个只改一个 UI 字段）。
    const FIELD_MUTATIONS: [Mutation; 29] = [
        // settings（16）
        ("accent", |s| s.accent = [1, 2, 3]),
        ("glass_thickness", |s| s.glass_thickness = 30),
        ("glass_blur", |s| s.glass_blur = 12),
        ("liquid_glass", |s| s.liquid_glass = true),
        ("theme_dark", |s| s.theme_dark = true),
        ("text_light", |s| s.text_light = false),
        ("autostart", |s| s.autostart = true),
        ("close_to_tray", |s| s.close_to_tray = false),
        ("notify", |s| s.notify = true),
        ("notify_body", |s| s.notify_body = false),
        ("notify_per_app", |s| s.notify_per_app = 3),
        ("z_order(z_desktop+z_top)", |s| {
            s.z_desktop = false;
            s.z_top = true;
        }),
        ("hotkey", |s| s.hotkey = false),
        ("update_auto", |s| s.update_auto = false),
        ("gap", |s| s.gap = 15),
        ("city", |s| s.city = "新城".into()),
        // dock（9）
        ("dock_enabled", |s| s.dock_enabled = false),
        ("dock_pin", |s| s.dock_pin = false),
        ("dock_hide_icons", |s| s.dock_hide_icons = false),
        ("dock_notify", |s| s.dock_notify = false),
        ("dock_sys_audio", |s| s.dock_sys_audio = false),
        ("dock_sys_network", |s| s.dock_sys_network = false),
        ("dock_sys_battery", |s| s.dock_sys_battery = false),
        ("dock_size", |s| s.dock_size = 56),
        ("dock_mag", |s| s.dock_mag = 70),
        // 选中卡（4）
        ("card.pin", |s| s.pin = true),
        ("card.x", |s| s.x = 42),
        ("card.y", |s| s.y = 99),
        ("card.rate_secs", |s| s.rate_secs = 5),
    ];

    #[test]
    fn persist_table_has_one_entry_per_field_and_every_entry_is_exercised() {
        let cfg = fixture_cfg();
        let base = MainState::from_config(&cfg);
        assert_eq!(
            PERSIST_FIELDS.len(),
            FIELD_MUTATIONS.len(),
            "字段表与逐字段用例数量必须同为 29；增删映射字段时同步本用例"
        );
        assert_eq!(PERSIST_FIELDS.len(), 29);

        for (idx, (name, mutate)) in FIELD_MUTATIONS.iter().enumerate() {
            let mut state = base.clone();
            mutate(&mut state);
            // 该变更恰好命中表里的第 idx 项（z_order 一项覆盖两开关），证明逐字段对位。
            let hit: Vec<usize> = PERSIST_FIELDS
                .iter()
                .enumerate()
                .filter(|(_, f)| (f.changed)(&state, &base))
                .map(|(i, _)| i)
                .collect();
            assert_eq!(hit, vec![idx], "字段 {name} 应只命中 PERSIST_FIELDS[{idx}]");
            assert!(
                state.persisted_diff(&base),
                "字段 {name} 变更后必须被识别为需要落盘"
            );
            let full = assert_same_as_legacy(name, &base, &state, &cfg);
            let mut actual_diff = cfg.clone();
            state.apply_diff_to_config(&base, &mut actual_diff);
            assert_ne!(
                mapped(&actual_diff),
                mapped(&cfg),
                "字段 {name} 的差量写回必须真的改变 Config，否则测试用例没有覆盖写入路径"
            );
            assert_ne!(
                full,
                mapped(&cfg),
                "字段 {name} 的全量写回必须真的改变 Config"
            );
        }
    }

    #[test]
    fn glass_fields_clamp_to_100_write_only_profile_and_leave_legacy_fields() {
        let cfg = fixture_cfg();
        let base = MainState::from_config(&cfg);
        let legacy_before = (cfg.settings.glass_alpha, cfg.settings.glass_blur);
        assert_eq!(legacy_before, (177, 88));

        // 新口径：glass_thickness 0–100，写进 glass_profile.thickness；不碰旧字段。
        for thickness in [0u32, 1, 30, 45, 100, 101, 255, 256, 300, u32::MAX] {
            let mut state = base.clone();
            state.glass_thickness = thickness;
            let full =
                assert_same_as_legacy(&format!("glass_thickness={thickness}"), &base, &state, &cfg);
            assert_eq!(
                full.glass_profile,
                Some(GlassProfile::new(thickness.min(100) as u8, 5))
            );
            assert_eq!((full.glass_alpha, full.glass_blur), legacy_before, "改厚度不得碰旧字段");
            let mut diff = cfg.clone();
            state.apply_diff_to_config(&base, &mut diff);
            assert_eq!(diff.settings.glass_profile, full.glass_profile);
            assert_eq!(
                (diff.settings.glass_alpha, diff.settings.glass_blur),
                legacy_before,
                "差量也只写 profile"
            );
        }
        for blur in [0u32, 1, 5, 30, 100, 101, 255, 1000, u32::MAX] {
            let mut state = base.clone();
            state.glass_blur = blur;
            let full = assert_same_as_legacy(&format!("glass_blur={blur}"), &base, &state, &cfg);
            assert_eq!(
                full.glass_profile,
                Some(GlassProfile::new(45, blur.min(100) as u8))
            );
            assert_eq!((full.glass_alpha, full.glass_blur), legacy_before, "改模糊不得碰旧字段");
            let mut diff = cfg.clone();
            state.apply_diff_to_config(&base, &mut diff);
            assert_eq!(diff.settings.glass_profile, full.glass_profile);
            assert_eq!(
                (diff.settings.glass_alpha, diff.settings.glass_blur),
                legacy_before,
                "差量也只写 profile"
            );
        }
        // 两个玻璃字段同时改：全量/差量都写同一个完整、夹紧后的 profile。
        let mut both = base.clone();
        both.glass_thickness = 30;
        both.glass_blur = 30;
        let full = assert_same_as_legacy("glass both", &base, &both, &cfg);
        assert_eq!(full.glass_profile, Some(GlassProfile::new(30, 30)));
        assert_eq!((full.glass_alpha, full.glass_blur), legacy_before);
        assert!(both.legacy_persisted_diff(&base));
        let mut diff = cfg.clone();
        both.apply_diff_to_config(&base, &mut diff);
        assert_eq!(diff.settings.glass_profile, Some(GlassProfile::new(30, 30)));
        assert_eq!((diff.settings.glass_alpha, diff.settings.glass_blur), legacy_before);
        // 仅改其它字段时，diff 绝不动 profile（哪怕盘上是旧配置 None）。
        let mut legacy = cfg.clone();
        legacy.settings.glass_profile = None;
        let legacy_base = MainState::from_config(&legacy);
        let mut accent_only = legacy_base.clone();
        accent_only.accent = [1, 2, 3];
        let mut out = legacy.clone();
        accent_only.apply_diff_to_config(&legacy_base, &mut out);
        assert_eq!(out.settings.glass_profile, None);
        assert_eq!(out.settings.accent, [1, 2, 3]);
    }

    #[test]
    fn edge_values_match_frozen_legacy_oracle() {
        let cfg = fixture_cfg();
        let base = MainState::from_config(&cfg);
        let cases: Vec<(&str, fn(&mut MainState))> = vec![
            ("accent min", |s| s.accent = [0, 0, 0]),
            ("accent max", |s| s.accent = [255, 255, 255]),
            ("theme light", |s| s.theme_dark = false),
            ("theme dark", |s| s.theme_dark = true),
            ("notify_per_app 0", |s| s.notify_per_app = 0),
            ("notify_per_app 1", |s| s.notify_per_app = 1),
            ("notify_per_app 3", |s| s.notify_per_app = 3),
            ("notify_per_app 4", |s| s.notify_per_app = 4),
            ("notify_per_app 99", |s| s.notify_per_app = 99),
            ("z Top", |s| {
                s.z_desktop = false;
                s.z_top = true;
            }),
            ("z Normal", |s| {
                s.z_desktop = false;
                s.z_top = false;
            }),
            ("z Desktop", |s| {
                s.z_desktop = true;
                s.z_top = false;
            }),
            ("z both flags (Top wins)", |s| {
                s.z_desktop = true;
                s.z_top = true;
            }),
            ("city empty", |s| s.city.clear()),
            ("city spaces", |s| s.city = "   ".into()),
            ("city auto label", |s| s.city = "自动检测".into()),
            ("city padded", |s| s.city = " 杭州 ".into()),
            ("city new", |s| s.city = "杭州".into()),
            ("gap negative", |s| s.gap = -5),
            ("gap zero", |s| s.gap = 0),
            ("gap large", |s| s.gap = 12_345),
            ("dock_size 0", |s| s.dock_size = 0),
            ("dock_size 31", |s| s.dock_size = 31),
            ("dock_size 32", |s| s.dock_size = 32),
            ("dock_size 40", |s| s.dock_size = 40),
            ("dock_size 56", |s| s.dock_size = 56),
            ("dock_size 57", |s| s.dock_size = 57),
            ("dock_size 255", |s| s.dock_size = 255),
            ("dock_mag 0", |s| s.dock_mag = 0),
            ("dock_mag 100", |s| s.dock_mag = 100),
            ("dock_mag 101", |s| s.dock_mag = 101),
            ("dock_mag 1000", |s| s.dock_mag = 1000),
            ("card x negative", |s| s.x = -1000),
            ("card y large", |s| s.y = 100_000),
            ("rate 0", |s| s.rate_secs = 0),
            ("rate 2", |s| s.rate_secs = 2),
            ("rate 99", |s| s.rate_secs = 99),
        ];
        for (name, mutate) in cases {
            let mut state = base.clone();
            mutate(&mut state);
            assert_same_as_legacy(name, &base, &state, &cfg);
        }
    }

    #[test]
    fn combined_full_snapshot_and_diff_match_frozen_legacy_oracle() {
        let cfg = fixture_cfg();
        let base = MainState::from_config(&cfg);
        let mut state = base.clone();
        state.accent = [9, 8, 7];
        state.glass_thickness = 300;
        state.glass_blur = 250;
        state.theme_dark = true;
        state.text_light = false;
        state.autostart = true;
        state.close_to_tray = false;
        state.notify = true;
        state.notify_body = false;
        state.notify_per_app = 0;
        state.z_desktop = false;
        state.z_top = false;
        state.hotkey = false;
        state.update_auto = false;
        state.gap = 17;
        state.city = "".into(); // 改脏了，但空城市不得写入
        state.dock_enabled = false;
        state.dock_pin = false;
        state.dock_hide_icons = false;
        state.dock_notify = false;
        state.dock_sys_audio = false;
        state.dock_sys_network = false;
        state.dock_sys_battery = false;
        state.dock_size = 999;
        state.dock_mag = 999;
        state.pin = true;
        state.x = -12;
        state.y = 3456;
        state.rate_secs = 5;

        let full = assert_same_as_legacy("combined", &base, &state, &cfg);
        assert_eq!(full.glass_profile, Some(GlassProfile::new(100, 100)));
        assert_eq!(
            (full.glass_alpha, full.glass_blur),
            (177, 88),
            "组合写回也不得覆盖旧兼容字段"
        );
        assert_eq!(full.notify_max_per_app, 1);
        assert_eq!(full.z_order, ZOrder::Normal);
        assert_eq!(full.weather_city, "旧城", "空城市不得覆盖盘上城市");
        assert_eq!(full.dock_size, 56);
        assert_eq!(full.dock_mag, 100);
        assert_eq!(full.cards[0].1, true);
        assert_eq!(full.cards[0].2, [-12.0, 3456.0]);
        assert_eq!(full.cards[0].3, 5000);
        assert_eq!(
            full.cards[1],
            ("todo-on".into(), false, [130.0, 220.0], 2000)
        );

        // 对外部已改动的 Config 做差量：只动本界面变过的字段，其余保留盘上真值。
        let mut live = cfg.clone();
        live.cards[0].pos = [500.0, 600.0];
        live.cards[0].pinned = false;
        live.cards[1].pos = [777.0, 888.0];
        live.settings.weather_city = "盘上城".into();
        let mut legacy = live.clone();
        let mut actual = live.clone();
        state.legacy_apply_diff_to_config(&base, &mut legacy);
        state.apply_diff_to_config(&base, &mut actual);
        assert_eq!(mapped(&actual), mapped(&legacy));
        assert_eq!(format!("{actual:?}"), format!("{legacy:?}"));
        assert_eq!(actual.cards[0].pos, [-12.0, 3456.0]);
        assert_eq!(
            actual.cards[1].pos,
            [777.0, 888.0],
            "未选中的卡保持盘上外部改动"
        );
        assert_eq!(actual.settings.weather_city, "盘上城");
    }

    #[test]
    fn card_selection_gates_match_frozen_legacy_oracle_for_every_selection_state() {
        let cfg = fixture_cfg();
        let base = MainState::from_config(&cfg);

        // (场景, 对 state 的选择态改写)；非模板场景把 pin/x/y/rate_secs 设成该选中记录
        // 自己的值，模拟壳在选中记录时载入字段后再由用户改动。
        let selections: Vec<(&str, fn(&mut MainState))> = vec![
            ("enabled selected", |_| {}),
            ("disabled record selected", |s| {
                s.selected_is_template = false;
                s.selected_id = "weather-off".into();
                s.pin = true;
                s.x = 7;
                s.y = 8;
                s.rate_secs = 5;
            }),
            ("second enabled selected", |s| {
                s.selected_is_template = false;
                s.selected_id = "todo-on".into();
                s.pin = false;
                s.x = 130;
                s.y = 220;
                s.rate_secs = 2;
            }),
            ("template with stale id", |s| {
                s.selected_is_template = true;
                s.selected_id = "perf-on".into();
            }),
            ("non-template empty id", |s| {
                s.selected_is_template = false;
                s.selected_id.clear();
            }),
            ("stale id", |s| {
                s.selected_is_template = false;
                s.selected_id = "gone-record".into();
            }),
        ];
        let card_mutations: [Mutation; 5] = [
            ("pin", |s| s.pin = !s.pin),
            ("x", |s| s.x += 33),
            ("y", |s| s.y += 44),
            ("rate_secs", |s| {
                s.rate_secs = if s.rate_secs == 5 { 1 } else { 5 }
            }),
            ("all card fields", |s| {
                s.pin = !s.pin;
                s.x += 1;
                s.y += 2;
                s.rate_secs = if s.rate_secs == 5 { 1 } else { 5 };
            }),
        ];

        for (selection_name, select) in selections {
            let mut selected = base.clone();
            select(&mut selected);
            let selected_base = selected.clone();

            for (field, mutate) in card_mutations {
                let mut state = selected.clone();
                mutate(&mut state);
                let scenario = format!("{selection_name} / {field}");
                let full = assert_same_as_legacy(&scenario, &selected_base, &state, &cfg);

                let mut actual_diff = cfg.clone();
                state.apply_diff_to_config(&selected_base, &mut actual_diff);
                let gated = selection_name == "template with stale id"
                    || selection_name == "non-template empty id"
                    || selection_name == "stale id";
                if gated {
                    assert_eq!(
                        actual_diff.cards, cfg.cards,
                        "{scenario}: 模板/空 id/失效 id 不得写任何卡"
                    );
                    assert_eq!(
                        full.cards,
                        mapped(&cfg).cards,
                        "{scenario}: 全量写回同样不得写卡"
                    );
                } else {
                    let target = if selection_name == "disabled record selected" {
                        2
                    } else if selection_name == "second enabled selected" {
                        1
                    } else {
                        0
                    };
                    let before = &cfg.cards[target];
                    let after = &actual_diff.cards[target];
                    if field == "pin" || field == "all card fields" {
                        assert_ne!(after.pinned, before.pinned, "{scenario}: 固定状态应写回");
                    } else {
                        assert_eq!(after.pinned, before.pinned, "{scenario}: 未改固定不得写");
                    }
                    if field == "x" || field == "all card fields" {
                        assert_ne!(after.pos[0], before.pos[0], "{scenario}: X 应写回");
                    } else {
                        assert_eq!(after.pos[0], before.pos[0], "{scenario}: 未改 X 不得写");
                    }
                    if field == "y" || field == "all card fields" {
                        assert_ne!(after.pos[1], before.pos[1], "{scenario}: Y 应写回");
                    } else {
                        assert_eq!(after.pos[1], before.pos[1], "{scenario}: 未改 Y 不得写");
                    }
                    if field == "rate_secs" || field == "all card fields" {
                        assert_ne!(
                            after.refresh_ms, before.refresh_ms,
                            "{scenario}: 刷新间隔应写回"
                        );
                    } else {
                        assert_eq!(
                            after.refresh_ms, before.refresh_ms,
                            "{scenario}: 未改刷新不得写"
                        );
                    }
                    for (i, other) in actual_diff.cards.iter().enumerate() {
                        if i != target {
                            assert_eq!(*other, cfg.cards[i], "{scenario}: 不得误写其它卡 #{i}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn ui_only_fields_never_affect_persisted_mapping_or_dirty_check() {
        let cfg = fixture_cfg();
        let base = MainState::from_config(&cfg);
        let mut ui = base.clone();
        ui.page = crate::state::Page::Settings;
        ui.cards_on_desk = 0;
        ui.selected_card = 2;
        ui.selected_id = "todo-on".into();
        ui.selected_is_template = true;
        ui.show_on_desk = false;
        ui.hotkey_recording = true;
        ui.city_input = "草稿城市".into();
        ui.hover = Some(41);
        ui.pressed = Some(42);
        ui.settings_scroll = 123.0;
        ui.dock_scroll = 456.0;
        ui.update_checking = true;
        ui.update_checked = true;
        ui.update_has_new = true;
        ui.update_can_update = true;
        ui.update_latest = "9.9.9".into();
        ui.update_error = "err".into();
        ui.update_progress = 0.5;
        ui.update_phase = "下载中".into();
        ui.card_pending[0] = Some(CardPending {
            target_enabled: true,
            seq: 7,
            since: std::time::Instant::now(),
        });
        ui.weather_lookup.tone = Some(crate::state::WeatherTone::Info);

        assert!(!ui.persisted_diff(&base), "纯 UI 字段变化不是落盘理由");
        assert_same_as_legacy("ui only", &base, &ui, &cfg);
        let mut actual_diff = cfg.clone();
        ui.apply_diff_to_config(&base, &mut actual_diff);
        assert_eq!(
            format!("{actual_diff:?}"),
            format!("{cfg:?}"),
            "纯 UI 变化不得改 Config"
        );
        let mut actual_full = cfg.clone();
        ui.apply_to_config(&mut actual_full);
        let mut legacy_full = cfg.clone();
        ui.legacy_apply_to_config(&mut legacy_full);
        assert_eq!(format!("{actual_full:?}"), format!("{legacy_full:?}"));
    }
}
