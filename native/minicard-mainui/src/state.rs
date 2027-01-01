//! 主界面状态：`MainState` 字段模型、待确认意图槽位与默认值。
//!
//! 子模块分工：
//! - [`nav`]：四页枚举与 rail 单一页序表；
//! - [`pending`]：桌面显隐待确认意图槽位（`card_pending` 的索引与查询）；
//! - [`weather`]：城市搜索/天气更新的纯内存状态机；
//! - [`persist`]：`MainState` 与 `Config` 的读取/全量写回/差量写回/脏检查映射
//!   （三个写入口共用一份声明式字段表）。
//!
//! `MainState` 的持久/派生/UI 字段保持扁平公开字段：壳 `native_main` 直接读写
//! `state.<字段>`。`glass_thickness` / `glass_blur` 是体感新刻度 0–100（不是旧原始 σ/alpha）；
//! 生产路径由 `MainState::from_config` 读有效 `glass_profile`，`Default` 使用统一的 30/30。

mod nav;
mod pending;
mod persist;
mod weather;

pub use nav::{NavItem, Page, NAV_ITEMS};
pub use pending::{pending_slot_for, CardPending, NOTIFY_PENDING_SLOT, PENDING_SLOTS};
pub use weather::{WeatherFailureKind, WeatherLookupPhase, WeatherLookupState, WeatherTone};

#[derive(Clone, Debug, PartialEq)]
pub struct MainState {
    pub page: Page,
    pub cards_on_desk: usize,
    pub selected_card: usize,
    /// 选中卡的 config id；只用于把右侧面板写回正确的卡，不落盘。
    /// 模板预览时为空，且 `selected_is_template=true` 禁用所有写回控件。
    pub selected_id: String,
    /// 当前选中的统一卡堆条目是不是「无真实记录」的默认模板（只读预览）。
    pub selected_is_template: bool,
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
    /// 白纱厚度档位 0–100（新刻度；主界面滑块整数档，实际 0–100 显示不变）。
    pub glass_thickness: u32,
    /// 毛玻璃模糊档位 0–100（新刻度；实际 σ 由 `minicard_core::glass::blur_sigma_dip` 换算）。
    pub glass_blur: u32,
    /// 液态玻璃开关：true=`[liquid_glass] mode=auto` 且至少启用一个角色；false=经典 WUC。
    pub liquid_glass: bool,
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
    /// 各卡种「显示在桌面」的待确认绝对目标态（UI 临时态，不落盘）。
    pub card_pending: [Option<CardPending>; PENDING_SLOTS],
    pub hover: Option<u32>,
    /// 鼠标按下中的控件 id（只影响绘制反馈，不落盘）。
    pub pressed: Option<u32>,
    pub settings_scroll: f32,
    /// Dock 页正文滚动目标；上限由 mainui 的 ScrollSpec 计算。
    pub dock_scroll: f32,
    /// 当前被原生 EDIT 接管的输入目标（UI 临时态；静态绘制让位给原生框）。
    pub edit_target: Option<crate::edit::EditTarget>,
    /// 主窗内「添加应用到 Dock」弹层的绘制视图（仅内存，后台状态归外壳）。
    pub app_dialog: crate::app_dialog::AppDialogView,
    /// 城市搜索/天气更新的可视化状态（仅内存，不落盘）。
    pub weather_lookup: WeatherLookupState,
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
    /// 当前选中的条目是否允许编辑「固定/刷新/位置」等记录字段。
    pub fn selected_controls_enabled(&self) -> bool {
        !self.selected_is_template && !self.selected_id.is_empty()
    }
}

/// 默认状态（生产由 `from_config` 覆盖持久字段）；玻璃档位与 `GlassProfile::default()` 同源 30/30。
impl Default for MainState {
    fn default() -> Self {
        Self {
            page: Page::Desk,
            cards_on_desk: 9,
            selected_card: 0,
            selected_id: String::new(),
            selected_is_template: true,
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
            glass_thickness: minicard_core::glass::GLASS_DEFAULT_THICKNESS as u32,
            glass_blur: minicard_core::glass::GLASS_DEFAULT_BLUR as u32,
            liquid_glass: false,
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
            card_pending: [None; PENDING_SLOTS],
            hover: None,
            pressed: None,
            settings_scroll: 0.0,
            dock_scroll: 0.0,
            edit_target: None,
            app_dialog: crate::app_dialog::AppDialogView::default(),
            weather_lookup: WeatherLookupState::default(),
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
    use minicard_core::config::{managed_index, CardKind, Config};

    #[test]
    fn diff_ignores_ui_only_changes() {
        let cfg = Config::default();
        let base = MainState::from_config(&cfg);
        let mut ui = base.clone();
        ui.page = Page::Dock;
        ui.hover = Some(7);
        ui.pressed = Some(7);
        ui.settings_scroll = 40.0;
        ui.card_pending[managed_index(&CardKind::Performance).unwrap()] = Some(CardPending {
            target_enabled: true,
            seq: 7,
            since: std::time::Instant::now(),
        });
        ui.card_pending[NOTIFY_PENDING_SLOT] = Some(CardPending {
            target_enabled: false,
            seq: 8,
            since: std::time::Instant::now(),
        });
        ui.update_checking = true;
        assert!(!ui.persisted_diff(&base));
    }

    #[test]
    fn default_uses_calibrated_glass_30_30() {
        let s = MainState::default();
        assert_eq!(
            (s.glass_thickness, s.glass_blur),
            (30, 30),
            "新装/测试默认与恢复默认统一为新刻度 30/30"
        );
        assert_eq!(s.page, Page::Desk);
        assert!(!s.liquid_glass, "新装默认液态玻璃关闭（经典 WUC）");
        assert_eq!((s.theme_dark, s.text_light), (false, true));
        assert_eq!((s.accent, s.cards_on_desk), ([241, 151, 194], 9));
    }
}
