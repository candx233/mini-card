//! 主界面状态（P1 起步）：页面、卡片数、当前选中、开关值。
//!
//! 现在只够画桌面卡片页；后续每页加一个 `PageData`。

use minicard_core::config::{Config, Theme, ZOrder};

use crate::icons::Icon;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Desk,
    Dock,
    Appearance,
    Settings,
}

/// rail 的单一四页表（0.1.7 B1）：枚举顺序 = rail 自上而下的图标顺序。
/// `desk` 画 rail、`native_main` 路由点击/托盘切页都只认这一张表，
/// 不再各写一份页序数组（删中间页时禁止 `page as usize` 残留错位）。
#[derive(Clone, Copy, Debug)]
pub struct NavItem {
    pub page: Page,
    pub icon: Icon,
    pub title: &'static str,
}

pub const NAV_ITEMS: [NavItem; 4] = [
    NavItem {
        page: Page::Desk,
        icon: Icon::Desk,
        title: "桌面卡片",
    },
    NavItem {
        page: Page::Dock,
        icon: Icon::Dock,
        title: "Dock",
    },
    NavItem {
        page: Page::Appearance,
        icon: Icon::Appearance,
        title: "外观",
    },
    NavItem {
        page: Page::Settings,
        icon: Icon::Settings,
        title: "设置",
    },
];

impl Page {
    pub fn nav_index(self) -> usize {
        NAV_ITEMS
            .iter()
            .position(|n| n.page == self)
            .unwrap_or(0)
    }

    pub fn from_nav_index(idx: usize) -> Option<Page> {
        NAV_ITEMS.get(idx).map(|n| n.page)
    }
}

/// 添加面板某一行的待确认意图（壳侧状态，叶子只是给绘制层看忙态）：
/// 壳投出 `card.add`/`card.enable` 后按卡种行号记下目标态与意图 seq，
/// 绘制进程消费（渲染游标越过 seq）或该意图进 `inbox/failed/` 后由壳清除。
/// 确认前对应行按钮保持目标态并置忙、忽略重复点击，所以快速双击/三击
/// 不会重复建卡或把状态点反。`since` 只用于超时兜底（落盘真值仍是最终裁决）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardPending {
    pub target_enabled: bool,
    pub seq: u64,
    pub since: std::time::Instant,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MainState {
    pub page: Page,
    pub cards_on_desk: usize,
    pub selected_card: usize,
    /// 选中卡的 config id；只用于把右侧面板写回正确的卡，不落盘。
    pub selected_id: String,
    pub show_on_desk: bool,
    pub pin: bool,
    pub rate_secs: u32,
    /// 用户强调色（config.accent；默认 76,154,255，当前用户是 241,151,194）
    pub accent: [u8; 3],
    pub x: i32,
    pub y: i32,
    pub gap: i32,
    pub dock_enabled: bool,
    pub dock_pin: bool,
    pub dock_hide_icons: bool,
    pub dock_notify: bool,
    /// Dock 状态区三开关（E 段，与 `config::Dock::sys_*` 一一对应）。
    pub dock_sys_audio: bool,
    pub dock_sys_network: bool,
    pub dock_sys_battery: bool,
    pub dock_size: u32,
    pub dock_mag: u32,
    pub glass_thickness: u32,
    pub glass_blur: u32,
    /// 玻璃深浅：true=深玻璃（黑纱）/ false=浅玻璃（白纱）。对应 settings.theme
    /// 的 Dark / Light（System 按深算）。
    pub theme_dark: bool,
    /// 文字深浅：true=白字 / false=深字。对应 settings.text_light。
    pub text_light: bool,
    pub autostart: bool,
    pub close_to_tray: bool,
    pub notify: bool,
    pub notify_body: bool,
    pub notify_per_app: u32,
    pub z_desktop: bool,
    /// 设置页三态：Top（置顶）；z_desktop=false 且 z_top=false = Normal。
    pub z_top: bool,
    pub hotkey: bool,
    /// 正在录热键（UI 临时态，不落盘）。
    pub hotkey_recording: bool,
    pub update_auto: bool,
    pub city: String,
    pub city_input: String,
    /// 桌面页「添加卡片」模态面板是否打开（UI 临时态，不落盘）。
    pub add_open: bool,
    /// 添加面板九行各自的待确认意图，按 `MANAGED_CARD_KINDS` 顺序对齐。
    /// 与 `add_open` 一样是 UI 临时态：不落盘、不进 `persisted_diff`，
    /// 但壳的 `WM_APP_REFRESH` 重建状态时必须躲着它，不能把忙态冲掉。
    pub card_pending: [Option<CardPending>; 9],
    pub hover: Option<u32>,
    /// 鼠标按下中的控件 id（只影响绘制反馈，不落盘）。
    pub pressed: Option<u32>,
    pub settings_scroll: f32,
    /// Dock 页内容高于视口时滚动（内容底 712，窗口 670 时最大 72）。
    pub dock_scroll: f32,
    pub update_checking: bool,
    pub update_checked: bool,
    pub update_has_new: bool,
    pub update_can_update: bool,
    pub update_latest: String,
    pub update_error: String,
    pub update_progress: f32,
    pub update_phase: String,
}

impl MainState {
    /// 某行（[`minicard_core::config::MANAGED_CARD_KINDS`] 下标）的待确认意图。
    pub fn pending_at(&self, idx: usize) -> Option<CardPending> {
        self.card_pending.get(idx).copied().flatten()
    }

    /// 是否还有任何行在等绘制进程确认（壳据此决定要不要每秒查一次游标）。
    pub fn has_pending(&self) -> bool {
        self.card_pending.iter().any(|p| p.is_some())
    }

    /// 把 `config.toml` 映射成四页要用的状态。
    ///
    /// 注意：这里只做**读**；页面上的改动目前还没写回 config（P1 后续接 Host 命令）。
    pub fn from_config(cfg: &Config) -> Self {
        let mut s = Self::default();
        let enabled: Vec<_> = cfg.cards.iter().filter(|c| c.enabled).collect();
        s.cards_on_desk = enabled.len();
        s.show_on_desk = !enabled.is_empty();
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
        s.dock_size = cfg.dock.size as u32;
        s.dock_mag = cfg.dock.mag as u32;

        s.glass_thickness = cfg.settings.glass_alpha as u32;
        s.glass_blur = cfg.settings.glass_blur as u32;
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
    pub fn apply_to_config(&self, cfg: &mut Config) {
        cfg.settings.accent = self.accent;
        cfg.settings.glass_alpha = self.glass_thickness.min(255) as u8;
        cfg.settings.glass_blur = self.glass_blur.min(100) as u8;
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

        if let Some(card) = cfg.cards.iter_mut().find(|c| c.enabled) {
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
    pub fn apply_diff_to_config(&self, base: &MainState, cfg: &mut Config) {
        if self.accent != base.accent {
            cfg.settings.accent = self.accent;
        }
        if self.glass_thickness != base.glass_thickness {
            cfg.settings.glass_alpha = self.glass_thickness.min(255) as u8;
        }
        if self.glass_blur != base.glass_blur {
            cfg.settings.glass_blur = self.glass_blur.min(100) as u8;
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
        if self.city != base.city && !self.city.trim().is_empty() && self.city != "自动检测" {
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

        let show_changed = self.show_on_desk != base.show_on_desk;
        let pos_changed = self.x != base.x || self.y != base.y;
        let pin_changed = self.pin != base.pin;
        let rate_changed = self.rate_secs != base.rate_secs;
        if show_changed || pos_changed || pin_changed || rate_changed {
            let idx = cfg
                .cards
                .iter()
                .position(|c| !self.selected_id.is_empty() && c.id == self.selected_id)
                .or_else(|| cfg.cards.iter().position(|c| c.enabled));
            if let Some(i) = idx {
                let card = &mut cfg.cards[i];
                if show_changed {
                    card.enabled = self.show_on_desk;
                }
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
    pub fn persisted_diff(&self, base: &MainState) -> bool {
        self.accent != base.accent
            || self.glass_thickness != base.glass_thickness
            || self.glass_blur != base.glass_blur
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
            || self.show_on_desk != base.show_on_desk
            || self.pin != base.pin
            || self.x != base.x
            || self.y != base.y
            || self.rate_secs != base.rate_secs
    }
}

impl Default for MainState {
    fn default() -> Self {
        Self {
            page: Page::Desk,
            cards_on_desk: 9,
            selected_card: 0,
            selected_id: String::new(),
            show_on_desk: true,
            pin: false,
            rate_secs: 1,
            accent: [241, 151, 194],
            x: 1662,
            y: 240,
            gap: 15,
            dock_enabled: true,
            dock_pin: true,
            dock_hide_icons: true,
            dock_notify: true,
            dock_sys_audio: true,
            dock_sys_network: true,
            dock_sys_battery: true,
            dock_size: 48,
            dock_mag: 50,
            glass_thickness: 45,
            glass_blur: 5,
            theme_dark: false,
            text_light: true,
            autostart: true,
            close_to_tray: true,
            notify: true,
            notify_body: true,
            notify_per_app: 2,
            z_desktop: true,
            z_top: false,
            hotkey: false,
            hotkey_recording: false,
            update_auto: true,
            city: "绍兴".into(),
            city_input: "绍兴".into(),
            add_open: false,
            card_pending: [None; 9],
            hover: None,
            pressed: None,
            settings_scroll: 0.0,
            dock_scroll: 0.0,
            update_checking: false,
            update_checked: false,
            update_has_new: false,
            update_can_update: false,
            update_latest: String::new(),
            update_error: String::new(),
            update_progress: 0.0,
            update_phase: String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minicard_core::config::CardKind;

    #[test]
    fn from_config_maps_real_fields() {
        let mut cfg = Config::default();
        cfg.settings.accent = [241, 151, 194];
        cfg.settings.theme = Theme::Dark; // 深玻璃档
        cfg.settings.glass_alpha = 45;
        cfg.settings.glass_blur = 5;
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
        assert_eq!(s.gap, 15);
        assert!(s.dock_enabled && s.dock_pin);
        assert_eq!(out.dock.z, ZOrder::Desktop, "旧 Dock 层级原样保留，不暴露为可调状态");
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
            assert_eq!(out.dock.z, legacy, "全量写回不得改写旧 dock.z（{legacy:?}）");
            assert_eq!(out.dock.size, 40, "其它 Dock 字段仍正常写回");

            let mut out_diff = cfg.clone();
            assert!(edited.persisted_diff(&base), "改其它字段仍应被识别为已修改");
            edited.apply_diff_to_config(&base, &mut out_diff);
            assert_eq!(out_diff.dock.z, legacy, "差分写回不得改写旧 dock.z（{legacy:?}）");
            assert_eq!(out_diff.dock.size, 40, "其它 Dock 字段仍正常写回");
        }
    }

    #[test]
    fn apply_to_config_round_trips_page_fields() {
        let mut cfg = Config::default();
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
        assert_eq!(cfg.settings.glass_alpha, 30);
        assert_eq!(cfg.settings.glass_blur, 12);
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
    fn diff_ignores_ui_only_changes() {
        let cfg = Config::default();
        let base = MainState::from_config(&cfg);
        let mut ui = base.clone();
        ui.page = Page::Dock;
        ui.hover = Some(7);
        ui.pressed = Some(7);
        ui.settings_scroll = 40.0;
        ui.add_open = true;
        ui.card_pending[0] = Some(CardPending {
            target_enabled: true,
            seq: 7,
            since: std::time::Instant::now(),
        });
        ui.update_checking = true;
        assert!(!ui.persisted_diff(&base));
    }

    /// 四页表是唯一页序来源：每个 Page 恰好出现一次，`nav_index`/`from_nav_index`
    /// 与表位置互逆，图标互不重复（rail 删页后不许再靠 `page as usize` 猜序号）。
    #[test]
    fn nav_table_is_the_single_four_page_source() {
        assert_eq!(NAV_ITEMS.len(), 4);
        for (i, item) in NAV_ITEMS.iter().enumerate() {
            assert_eq!(item.page.nav_index(), i, "{:?} 的 nav_index 应等于表位置", item.page);
            assert_eq!(Page::from_nav_index(i), Some(item.page));
            assert!(!item.title.is_empty());
            for other in NAV_ITEMS.iter().skip(i + 1) {
                assert_ne!(item.page, other.page, "页不能在表里重复");
                assert_ne!(item.icon, other.icon, "rail 图标不能重复");
            }
        }
        assert_eq!(Page::from_nav_index(4), None, "四页表外没有第五页");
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
    fn show_toggle_writes_only_selected_card() {
        let mut cfg = Config::default();
        cfg.cards[0].enabled = true;
        cfg.cards[1].enabled = true;
        let base = MainState::from_config(&cfg);
        let mut ui = base.clone();
        ui.selected_id = cfg.cards[1].id.clone();
        ui.selected_card = 1;
        ui.show_on_desk = false;
        assert!(ui.persisted_diff(&base));
        ui.apply_diff_to_config(&base, &mut cfg);
        assert!(cfg.cards[0].enabled, "第一张不能被误关");
        assert!(!cfg.cards[1].enabled, "只关当前选中的第二张");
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
