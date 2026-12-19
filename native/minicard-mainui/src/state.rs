//! 主界面状态（P1 起步）：页面、卡片数、当前选中、开关值。
//!
//! 现在只够画桌面卡片页；后续每页加一个 `PageData`。

use minicard_core::config::{managed_index, CardKind, Config, Theme, ZOrder};

use crate::icons::Icon;
use minicard_core::weather::{Place, SearchOutcome, WeatherLocation};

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

/// 「显示在桌面」按卡种记下的待确认绝对目标态。壳投出 `card.add`/`card.enable`
/// 后写入；绘制进程消费（渲染游标越过 seq）或意图进 `inbox/failed/` 后清除。
/// 确认前开关保持目标态并吸收重复点击，配置刷新也不能把它改回；确认、失败或
/// 超时后一律按盘上真值重建预览。`since` 只用于超时兜底。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CardPending {
    pub target_enabled: bool,
    pub seq: u64,
    pub since: std::time::Instant,
}

/// 待确认槽位：九种受管卡按 [`minicard_core::config::MANAGED_CARD_KINDS`] 顺序，
/// 第 9 槽固定给 `Notify`（它不是受管模板，但启用记录也要有同样的显隐确认语义）。
pub const PENDING_SLOTS: usize = 10;
pub const NOTIFY_PENDING_SLOT: usize = 9;

pub fn pending_slot_for(kind: &CardKind) -> Option<usize> {
    managed_index(kind).or_else(|| (*kind == CardKind::Notify).then_some(NOTIFY_PENDING_SLOT))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeatherTone {
    Info,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeatherFailureKind {
    EmptyInput,
    NoResults,
    SearchNetwork,
    SaveFailed,
    FetchFailed,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WeatherLookupPhase {
    Idle,
    Searching { query: String, auto: bool },
    Fetching { city: String, location: WeatherLocation, auto: bool },
    Failed {
        kind: WeatherFailureKind,
        message: String,
        location: Option<WeatherLocation>,
    },
}

/// 城市搜索/天气刷新的纯内存状态机（不落盘）。草稿永远只由 `city_input` 保存；
/// 只有 UI 线程真正保存成功后才进入 Fetching。每条结果都带 generation，过期即丢弃。
#[derive(Clone, Debug, PartialEq)]
pub struct WeatherLookupState {
    pub generation: u64,
    pub phase: WeatherLookupPhase,
    /// 最近一次提交后由 WeatherService 安排的新刷新代次；只接受匹配/更新的地点事件。
    pub expected_service_gen: Option<u64>,
    pub target_location: Option<WeatherLocation>,
    pub message: Option<String>,
    pub tone: Option<WeatherTone>,
}

impl Default for WeatherLookupState {
    fn default() -> Self {
        Self {
            generation: 0,
            phase: WeatherLookupPhase::Idle,
            expected_service_gen: None,
            target_location: None,
            message: None,
            tone: None,
        }
    }
}

impl WeatherLookupState {
    pub fn is_searching(&self) -> bool {
        matches!(self.phase, WeatherLookupPhase::Searching { .. })
    }

    fn fail(&mut self, kind: WeatherFailureKind, message: String, location: Option<WeatherLocation>) {
        self.phase = WeatherLookupPhase::Failed { kind, message: message.clone(), location };
        self.message = Some(message);
        self.tone = Some(WeatherTone::Error);
    }

    /// 点「搜索」/按 Enter 的唯一入口。空串本地提示不联网；同一查询仍在 Searching
    /// 时吸收重复触发；用户改成新关键词可发起新代次取代旧请求，旧结果按代次丢弃。
    pub fn begin_search(&mut self, raw: &str) -> Option<(u64, String)> {
        let q = raw.trim().to_string();
        if q.is_empty() {
            self.generation = self.generation.wrapping_add(1);
            self.expected_service_gen = None;
            self.target_location = None;
            self.fail(WeatherFailureKind::EmptyInput, "请输入城市名".into(), None);
            return None;
        }
        if let WeatherLookupPhase::Searching { query, auto: false } = &self.phase {
            if *query == q {
                return None;
            }
        }
        self.generation = self.generation.wrapping_add(1);
        self.expected_service_gen = None;
        self.target_location = None;
        self.phase = WeatherLookupPhase::Searching { query: q.clone(), auto: false };
        self.message = Some(format!("正在搜索「{q}」…"));
        self.tone = Some(WeatherTone::Info);
        Some((self.generation, q))
    }

    /// 自动检测也进入同一套代次状态：先显示定位进度，保存失败给明确错误，
    /// 成功后由服务按 Auto 地点抓取；旧手动搜索代次随之作废。
    pub fn begin_auto(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.expected_service_gen = None;
        self.target_location = None;
        self.phase = WeatherLookupPhase::Searching { query: String::new(), auto: true };
        self.message = Some("正在自动检测位置…".into());
        self.tone = Some(WeatherTone::Info);
        self.generation
    }

    /// 搜索 worker 返回：过期代次/已不是同一搜索直接忽略。成功只返回第一条候选，
    /// 由 UI 线程去保存；这里不改变有效城市。
    pub fn on_search_outcome(&mut self, generation: u64, query: &str, outcome: SearchOutcome) -> Option<Place> {
        if generation != self.generation {
            return None;
        }
        if !matches!(&self.phase, WeatherLookupPhase::Searching { query: q, auto: false } if q == query) {
            return None;
        }
        match outcome {
            SearchOutcome::Found(v) => v.into_iter().next().or_else(|| {
                self.fail(
                    WeatherFailureKind::NoResults,
                    format!("没有找到「{query}」，请换个城市名试试"),
                    None,
                );
                None
            }),
            SearchOutcome::NoResults => {
                self.fail(
                    WeatherFailureKind::NoResults,
                    format!("没有找到「{query}」，请换个城市名试试"),
                    None,
                );
                None
            }
            SearchOutcome::Failed(e) => {
                self.fail(WeatherFailureKind::SearchNetwork, format!("搜索失败：{e}"), None);
                None
            }
        }
    }

    pub fn on_save_failed(&mut self, generation: u64, error: &str) -> bool {
        if generation != self.generation || !self.is_searching() {
            return false;
        }
        self.fail(
            WeatherFailureKind::SaveFailed,
            format!("保存城市设置失败：{error}"),
            None,
        );
        true
    }

    /// UI 线程把命名地点一次性保存成功后才调用：进入“已切换城市，正在更新天气”。
    pub fn on_place_saved(&mut self, generation: u64, place: &Place, service_generation: u64) -> bool {
        if generation != self.generation {
            return false;
        }
        if !matches!(self.phase, WeatherLookupPhase::Searching { auto: false, .. }) {
            return false;
        }
        let location = WeatherLocation::from_place(place);
        self.expected_service_gen = Some(service_generation);
        self.target_location = Some(location.clone());
        self.phase = WeatherLookupPhase::Fetching {
            city: place.city.clone(),
            location,
            auto: false,
        };
        self.message = Some(format!("已切换到 {}，正在更新天气…", place.city));
        self.tone = Some(WeatherTone::Info);
        true
    }

    pub fn on_auto_saved(&mut self, generation: u64, service_generation: u64) -> bool {
        if generation != self.generation {
            return false;
        }
        if !matches!(self.phase, WeatherLookupPhase::Searching { auto: true, .. }) {
            return false;
        }
        self.expected_service_gen = Some(service_generation);
        self.target_location = Some(WeatherLocation::Auto);
        self.phase = WeatherLookupPhase::Fetching {
            city: "当前位置".into(),
            location: WeatherLocation::Auto,
            auto: true,
        };
        self.message = Some("正在定位当前位置并更新天气…".into());
        self.tone = Some(WeatherTone::Info);
        true
    }

    pub fn on_auto_save_failed(&mut self, generation: u64, error: &str) -> bool {
        if generation != self.generation || !matches!(self.phase, WeatherLookupPhase::Searching { auto: true, .. }) {
            return false;
        }
        self.fail(
            WeatherFailureKind::SaveFailed,
            format!("自动检测失败：保存设置失败（{error}）"),
            None,
        );
        true
    }

    /// 天气服务事件（共享快照已先由服务按同一代次/地点校验）：只有当前 Fetching
    /// 的期望地点接受结果；成功回 Idle，失败保留新城市并进入可自动重试说明。
    /// FetchFailed 之后的周期重试成功（同地点）也会清掉提示回到常规摘要。
    pub fn on_fetch_event(&mut self, service_generation: u64, location: &WeatherLocation, outcome: Result<(), String>) -> bool {
        match &self.phase {
            WeatherLookupPhase::Fetching { city, location: cur, auto } if cur == location => {
                let expected = self.expected_service_gen.unwrap_or(0);
                if service_generation < expected {
                    return false;
                }
                match outcome {
                    Ok(()) => {
                        self.phase = WeatherLookupPhase::Idle;
                        self.expected_service_gen = None;
                        self.target_location = None;
                        self.message = None;
                        self.tone = None;
                        true
                    }
                    Err(e) => {
                        let message = if *auto {
                            format!("自动检测暂时无法更新天气：{e}，稍后自动重试")
                        } else {
                            format!("已切换到{city}，但天气暂时无法更新，稍后自动重试")
                        };
                        self.fail(
                            WeatherFailureKind::FetchFailed,
                            message,
                            Some(location.clone()),
                        );
                        true
                    }
                }
            }
            WeatherLookupPhase::Failed {
                kind: WeatherFailureKind::FetchFailed,
                location: Some(cur),
                ..
            } if cur == location => {
                if outcome.is_ok() {
                    self.phase = WeatherLookupPhase::Idle;
                    self.expected_service_gen = None;
                    self.target_location = None;
                    self.message = None;
                    self.tone = None;
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    /// Esc 取消草稿：恢复实际城市由调用方改 city_input；这里作废在途搜索并撤掉
    /// 搜索类提示。已经切城后的抓取状态/错误保留，因为有效城市已经是新城市。
    pub fn cancel_draft(&mut self) -> bool {
        match &self.phase {
            WeatherLookupPhase::Searching { .. } => {
                self.generation = self.generation.wrapping_add(1);
                self.phase = WeatherLookupPhase::Idle;
                self.expected_service_gen = None;
                self.target_location = None;
                self.message = None;
                self.tone = None;
                true
            }
            WeatherLookupPhase::Failed {
                kind: WeatherFailureKind::EmptyInput | WeatherFailureKind::NoResults | WeatherFailureKind::SearchNetwork | WeatherFailureKind::SaveFailed,
                ..
            } => {
                self.phase = WeatherLookupPhase::Idle;
                self.message = None;
                self.tone = None;
                true
            }
            _ => false,
        }
    }
}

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
    /// 某行（[`minicard_core::config::MANAGED_CARD_KINDS`] 下标）的待确认意图。
    pub fn pending_at(&self, idx: usize) -> Option<CardPending> {
        self.card_pending.get(idx).copied().flatten()
    }

    pub fn pending_for(&self, kind: &CardKind) -> Option<CardPending> {
        pending_slot_for(kind).and_then(|i| self.card_pending.get(i).copied().flatten())
    }

    /// 是否还有任何卡种在等绘制进程确认（壳据此决定要不要查游标）。
    pub fn has_pending(&self) -> bool {
        self.card_pending.iter().any(|p| p.is_some())
    }

    /// 当前选中的条目是否允许编辑「固定/刷新/位置」等记录字段。
    pub fn selected_controls_enabled(&self) -> bool {
        !self.selected_is_template && !self.selected_id.is_empty()
    }

    /// 把 `config.toml` 映射成四页要用的状态。
    ///
    /// 注意：这里只做**读**；页面上的改动目前还没写回 config（P1 后续接 Host 命令）。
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

        if let Some(card) = cfg.cards.iter_mut().find(|c| {
            !self.selected_is_template && !self.selected_id.is_empty() && c.id == self.selected_id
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
    use minicard_core::config::{CardInstance, CardKind};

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
    fn show_flag_is_ui_only_and_never_directly_written_as_diff() {
        let mut cfg = Config::default();
        cfg.cards[0].enabled = true;
        cfg.cards[1].enabled = true;
        let base = MainState::from_config(&cfg);
        let mut ui = base.clone();
        ui.selected_id = cfg.cards[1].id.clone();
        ui.show_on_desk = !base.show_on_desk;
        assert!(!ui.persisted_diff(&base), "显隐目标不是差量字段，必须走意图队列");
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
    fn pending_is_keyed_by_kind_including_notify() {
        let mut s = MainState::default();
        assert_eq!(pending_slot_for(&CardKind::Performance), Some(0));
        assert_eq!(pending_slot_for(&CardKind::Todo), Some(8));
        assert_eq!(pending_slot_for(&CardKind::Notify), Some(NOTIFY_PENDING_SLOT));
        s.card_pending[0] = Some(CardPending {
            target_enabled: false,
            seq: 1,
            since: std::time::Instant::now(),
        });
        s.card_pending[NOTIFY_PENDING_SLOT] = Some(CardPending {
            target_enabled: true,
            seq: 2,
            since: std::time::Instant::now(),
        });
        assert_eq!(s.pending_for(&CardKind::Performance).unwrap().seq, 1);
        assert_eq!(s.pending_for(&CardKind::Notify).unwrap().seq, 2);
        assert!(s.pending_for(&CardKind::Weather).is_none());
        assert!(s.has_pending());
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

    fn place(city: &str) -> Place {
        Place {
            label: format!("{city} · 测试省"),
            city: city.into(),
            region: "测试省".into(),
            country: "中国".into(),
            lat: 30.25,
            lon: 120.17,
        }
    }

    #[test]
    fn draft_input_never_changes_effective_city_and_empty_does_not_start_search() {
        let mut st = MainState {
            city: "绍兴".into(),
            city_input: "杭州".into(),
            ..MainState::default()
        };
        assert_eq!(st.city, "绍兴");
        assert_eq!(st.city_input, "杭州");
        let decision = st.weather_lookup.begin_search("   ");
        assert!(decision.is_none(), "空输入不联网/不返回请求");
        assert_eq!(st.weather_lookup.message.as_deref(), Some("请输入城市名"));
        assert_eq!((st.city.as_str(), st.city_input.as_str()), ("绍兴", "杭州"));
        assert!(!st.weather_lookup.is_searching());
    }

    #[test]
    fn searching_absorbs_duplicate_triggers_but_new_query_can_supersede_by_generation() {
        let mut l = WeatherLookupState::default();
        let (g1, q1) = l.begin_search("杭州").unwrap();
        assert_eq!(q1, "杭州");
        assert_eq!(l.message.as_deref(), Some("正在搜索「杭州」…"));
        assert!(l.is_searching());
        assert!(l.begin_search(" 杭州 ").is_none(), "同一查询搜索中阻止重复触发");
        assert_eq!(l.generation, g1);
        // Enter/按钮都可发起不同新请求，取代旧代次。
        let (g2, _) = l.begin_search("绍兴").unwrap();
        assert!(g2 > g1);
        let old = l.on_search_outcome(g1, "杭州", SearchOutcome::Found(vec![place("杭州")]));
        assert!(old.is_none(), "旧请求 A 晚到按代次丢弃");
        let new = l.on_search_outcome(g2, "绍兴", SearchOutcome::Found(vec![place("绍兴")]));
        assert_eq!(new.unwrap().city, "绍兴");
    }

    #[test]
    fn search_success_commit_progress_and_idle_transition() {
        let mut l = WeatherLookupState::default();
        let (g, q) = l.begin_search("杭州").unwrap();
        let p = l.on_search_outcome(g, &q, SearchOutcome::Found(vec![place("杭州")])).unwrap();
        assert!(matches!(l.phase, WeatherLookupPhase::Searching { .. }), "解析成功仍未保存，不提前说已切换");
        assert!(l.on_place_saved(g, &p, 50));
        assert_eq!(l.message.as_deref(), Some("已切换到 杭州，正在更新天气…"));
        assert_eq!(l.expected_service_gen, Some(50));
        let loc = WeatherLocation::from_place(&p);
        assert!(!l.on_fetch_event(49, &loc, Ok(())), "更旧天气事件被忽略");
        assert!(matches!(l.phase, WeatherLookupPhase::Fetching { .. }));
        assert!(l.on_fetch_event(50, &loc, Ok(())));
        assert_eq!(l.phase, WeatherLookupPhase::Idle);
        assert!(l.message.is_none());
        assert_eq!(l.tone, None);
    }

    #[test]
    fn no_result_network_failure_and_save_failure_have_distinct_messages_without_city_change() {
        // No results
        let mut l = WeatherLookupState::default();
        let (g, q) = l.begin_search("不存在地名").unwrap();
        assert!(l.on_search_outcome(g, &q, SearchOutcome::NoResults).is_none());
        assert!(l.message.as_deref().unwrap().contains("没有找到「不存在地名」"));
        assert_eq!(l.tone, Some(WeatherTone::Error));
        // Network failure
        let mut n = WeatherLookupState::default();
        let (g, q) = n.begin_search("杭州").unwrap();
        assert!(n.on_search_outcome(g, &q, SearchOutcome::Failed("Photon 请求失败".into())).is_none());
        assert_eq!(n.message.as_deref(), Some("搜索失败：Photon 请求失败"));
        // Save failure: remains failed, no Fetching, no switch.
        let mut s = WeatherLookupState::default();
        let (g, q) = s.begin_search("杭州").unwrap();
        let p = s.on_search_outcome(g, &q, SearchOutcome::Found(vec![place("杭州")])).unwrap();
        assert!(s.on_save_failed(g, "磁盘只读"));
        assert!(s.message.as_deref().unwrap().contains("保存城市设置失败：磁盘只读"));
        assert!(matches!(s.phase, WeatherLookupPhase::Failed { kind: WeatherFailureKind::SaveFailed, .. }));
        assert!(s.expected_service_gen.is_none(), "保存失败不安排新地点抓取");
        let mut cfg = Config::default();
        cfg.settings.weather_city = "绍兴".into();
        // 失败路径没有任何 apply_* 调用，旧城市保留；即使成功地点对象仍可用也不会被误当成已提交。
        assert_eq!(cfg.settings.weather_city, "绍兴");
        let _ = p;
    }

    #[test]
    fn switched_city_fetch_failure_keeps_new_city_and_shows_retry_copy_not_old_weather() {
        let mut l = WeatherLookupState::default();
        let (g, q) = l.begin_search("杭州").unwrap();
        let p = l.on_search_outcome(g, &q, SearchOutcome::Found(vec![place("杭州")])).unwrap();
        let mut cfg = Config::default();
        cfg.settings.weather_city = "杭州".into();
        minicard_core::weather::apply_place_to_config(&mut cfg, &p);
        assert!(l.on_place_saved(g, &p, 77));
        let loc = WeatherLocation::from_config(&cfg);
        assert!(l.on_fetch_event(77, &loc, Err("天气接口不可达".into())));
        assert_eq!(
            l.message.as_deref(),
            Some("已切换到杭州，但天气暂时无法更新，稍后自动重试")
        );
        assert_eq!(l.tone, Some(WeatherTone::Error));
        assert_eq!((cfg.settings.weather_city.as_str(), cfg.settings.weather_lat), ("杭州", Some(30.25)));
        // 同一地点自动重试成功 -> 回 Idle；其它地点不清理该错误。
        assert!(!l.on_fetch_event(78, &WeatherLocation::from_place(&place("绍兴")), Ok(())));
        assert!(l.on_fetch_event(78, &loc, Ok(())));
        assert_eq!(l.phase, WeatherLookupPhase::Idle);
    }

    #[test]
    fn stale_search_parse_and_old_fetch_location_cannot_override_newer_selection() {
        let mut l = WeatherLookupState::default();
        let (ga, qa) = l.begin_search("杭州").unwrap();
        let (gb, qb) = l.begin_search("绍兴").unwrap();
        // A parse late dropped even though new B still searching.
        assert!(l.on_search_outcome(ga, &qa, SearchOutcome::Found(vec![place("杭州")])).is_none());
        let b = l.on_search_outcome(gb, &qb, SearchOutcome::Found(vec![place("绍兴")])).unwrap();
        assert!(l.on_place_saved(gb, &b, 90));
        let loc_b = WeatherLocation::from_place(&b);
        // Weather snapshot of B matching succeeds; old location A even with Ok is ignored.
        assert!(!l.on_fetch_event(91, &WeatherLocation::from_place(&place("杭州")), Ok(())));
        assert!(matches!(l.phase, WeatherLookupPhase::Fetching { .. }));
        assert!(l.on_fetch_event(90, &loc_b, Ok(())));
        assert_eq!(l.phase, WeatherLookupPhase::Idle);
        // A's old fetch failure cannot transition Idle into error either.
        assert!(!l.on_fetch_event(92, &WeatherLocation::from_place(&place("杭州")), Err("旧网络失败".into())));
        assert_eq!(l.phase, WeatherLookupPhase::Idle);
    }

    #[test]
    fn auto_detect_uses_same_progress_error_and_atomic_auto_location() {
        let mut l = WeatherLookupState::default();
        let g = l.begin_auto();
        assert_eq!(l.message.as_deref(), Some("正在自动检测位置…"));
        assert!(l.on_auto_save_failed(g, "只读"));
        assert!(l.message.as_deref().unwrap().contains("自动检测失败"));
        let g2 = l.begin_auto();
        assert!(l.on_auto_saved(g2, 33));
        assert_eq!(l.message.as_deref(), Some("正在定位当前位置并更新天气…"));
        assert!(!l.on_fetch_event(33, &WeatherLocation::from_place(&place("杭州")), Ok(())));
        assert!(l.on_fetch_event(33, &WeatherLocation::Auto, Err("IP 不可达".into())));
        assert!(l.message.as_deref().unwrap().starts_with("自动检测暂时无法更新天气"));
        let g3 = l.begin_auto();
        let _ = g3;
    }

    #[test]
    fn cancel_draft_restores_ui_only_and_invalidates_inflight_search() {
        let mut st = MainState {
            city: "绍兴".into(),
            city_input: "杭州".into(),
            ..MainState::default()
        };
        let (g, q) = st.weather_lookup.begin_search(&st.city_input).unwrap();
        st.city_input = st.city.clone();
        assert!(st.weather_lookup.cancel_draft());
        assert_eq!(st.city_input, "绍兴");
        assert!(st.weather_lookup.on_search_outcome(g, &q, SearchOutcome::Found(vec![place("杭州")])).is_none());
        assert_eq!(st.weather_lookup.phase, WeatherLookupPhase::Idle);
        assert_eq!(st.city, "绍兴");
    }
}
