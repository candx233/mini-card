//! 预览数据（真实快照 → 卡片绘制入参）。
//!
//! 主界面不直接读文件/系统；外壳每秒把 `DataSnapshot` / 天气 / 媒体快照喂进来，
//! 这里统一映射成卡片 crate 能吃的类型。桌面页卡堆、胶囊、右侧设置目标全部读
//! [`PreviewData::desk_cards`] 这一份派生列表：亮/灰只表达是否显示在桌面，
//! 选中表达正在预览哪一项；没有真实记录时用该类型的默认模板做只读预览。

use std::sync::Arc;
use std::time::Instant;

use minicard_cards::calendar::{weekday, Calendar};
use minicard_cards::clock::Clock;
use minicard_cards::disks::Disk;
use minicard_cards::music::Music;
use minicard_cards::pomo::{Pomo, PomoMode};
use minicard_cards::todo::Item;
use minicard_cards::weather::{Day, Weather};
use minicard_core::config::{CardInstance, CardKind, Config, Dock, Op, MANAGED_CARD_KINDS};
use minicard_core::data::DataSnapshot;
use minicard_core::media::MusicSnap;
use minicard_core::weather::WeatherSnap;
use minicard_draw::image::Image;
use windows::Win32::System::SystemInformation::GetLocalTime;

#[derive(Clone, Debug, Default)]
pub struct ClockView {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    /// 0=周日
    pub weekday0: u32,
    pub hour: u8,
    pub minute: u8,
    pub date_text: String,
    pub lunar_text: String,
}

impl ClockView {
    pub fn now() -> Self {
        let st = unsafe { GetLocalTime() };
        let (y, m, d) = (st.wYear as i32, st.wMonth as u32, st.wDay as u32);
        let wd = weekday(y, m, d);
        let names = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"];
        Self {
            year: y,
            month: m,
            day: d,
            weekday0: wd,
            hour: st.wHour as u8,
            minute: st.wMinute as u8,
            date_text: format!("{}年{}月{}日 {}", y, m, d, names[wd as usize % 7]),
            lunar_text: minicard_cards::lunar::lunar_text(y, m, d).unwrap_or_default(),
        }
    }

    pub fn clock(&self) -> Clock {
        Clock {
            digits: [self.hour / 10, self.hour % 10, self.minute / 10, self.minute % 10],
            rolls: [None; 4],
        }
    }

    pub fn calendar(&self) -> Calendar {
        let dim = days_in_month(self.year, self.month);
        Calendar::build(self.year, self.month, weekday(self.year, self.month, 1), dim, self.day)
    }
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        _ => 30,
    }
}

#[derive(Clone, Debug)]
pub struct CardView {
    pub id: String,
    pub kind: CardKind,
    pub title: String,
    pub size: [f32; 2],
    pub enabled: bool,
    pub pinned: bool,
    pub pos: [f32; 2],
    pub refresh_ms: u64,
    pub show_gpu: bool,
    pub warn90: bool,
    pub todo: Vec<Item>,
}

impl CardView {
    fn from_instance(c: &CardInstance) -> Self {
        Self {
            id: c.id.clone(),
            kind: c.kind.clone(),
            title: c.kind.display_name().to_string(),
            size: c.size,
            enabled: c.enabled,
            pinned: c.pinned,
            pos: c.pos,
            refresh_ms: c.refresh_ms,
            show_gpu: c.show_gpu,
            warn90: c.warn90,
            todo: c
                .todo
                .iter()
                .map(|t| Item::new(t.text.clone(), t.done))
                .collect(),
        }
    }
}

/// 某类型新建记录时的默认刷新间隔（毫秒）。模板预览也用它，保证新建前后
/// 「刷新间隔」显示的是同一种默认值。
pub fn default_refresh_ms(kind: &CardKind) -> u64 {
    match kind {
        CardKind::Disks => 5000,
        CardKind::Weather | CardKind::Calendar => 60_000,
        _ => 1000,
    }
}

/// 统一卡堆的一项：`config_index=None` 仅表示该类型当前没有任何落盘记录，
/// `view` 是默认模板的只读预览；`enabled` 永远是记录的真实启用态。
#[derive(Clone, Debug)]
pub struct DeskCardView {
    pub config_index: Option<usize>,
    pub view: CardView,
}

impl DeskCardView {
    pub fn kind(&self) -> &CardKind {
        &self.view.kind
    }

    pub fn enabled(&self) -> bool {
        self.view.enabled
    }

    /// 模板预览（没有真实记录）才禁用位置/固定/刷新等写回控件。
    pub fn is_template(&self) -> bool {
        self.config_index.is_none()
    }
}

fn template_card(kind: &CardKind) -> DeskCardView {
    DeskCardView {
        config_index: None,
        view: CardView {
            id: String::new(),
            kind: kind.clone(),
            title: kind.display_name().to_string(),
            size: kind.default_size(),
            enabled: false,
            pinned: false,
            pos: [0.0, 0.0],
            refresh_ms: default_refresh_ms(kind),
            show_gpu: true,
            warn90: true,
            todo: Vec::new(),
        },
    }
}

/// 纯显隐规划：目标是绝对值（`show`），不是「读当前值再取反」。
///
/// - 已有记录：按**这一条记录 id** 精确启停；已经处于目标态 → `None`。
/// - 没有任何记录（模板预览）且打开 → 生成一条默认记录，`CardAdd` 恰新建一次。
/// - 模板关闭、禁用记录关闭、启用记录打开 → 无可执行对象 → `None`。
///
/// 返回 `(确认前就展示的目标态, 意图)`；意图不直接落盘，由绘制进程消费
/// `card.enable`/`card.add` 后，外壳按盘上真值收口。
pub fn plan_visibility_intent(
    cfg: &Config,
    kind: &CardKind,
    record_id: Option<&str>,
    show: bool,
    now_ms: u64,
) -> Option<(bool, Op)> {
    if let Some(id) = record_id.filter(|id| !id.is_empty()) {
        // 精确按 id 定位；同类型其他记录（包括重复启用项）绝不能被误写。
        let rec = cfg.cards.iter().find(|c| c.id == id && c.kind == *kind)?;
        if rec.enabled == show {
            return None;
        }
        return Some((
            show,
            Op::CardEnable {
                id: Some(rec.id.clone()),
                kind: Some(kind.clone()),
                enabled: show,
            },
        ));
    }
    if !show {
        // 模板本来就是关；关闭没有可停用的真实记录。
        return None;
    }
    if cfg.cards.iter().any(|c| c.kind == *kind) {
        // 视图是模板就不该存在同类型记录；多线程迟到/陈旧视图不新建第二条。
        return None;
    }
    let n = cfg.cards.len() as f32;
    let slug = format!("{kind:?}").to_lowercase();
    let card = CardInstance {
        id: format!("{slug}-{now_ms}"),
        kind: kind.clone(),
        enabled: true,
        size: kind.default_size(),
        pos: [80.0 + n * 26.0, 80.0 + n * 26.0],
        refresh_ms: default_refresh_ms(kind),
        pinned: false,
        show_gpu: true,
        warn90: true,
        todo: Vec::new(),
    };
    Some((true, Op::CardAdd { card, insert: None }))
}

/// 桌面页一颗胶囊的静态信息（见 [`PreviewData::desk_chips`]）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeskChip {
    pub kind: CardKind,
    /// 在桌面启用中（亮态）；否则灰态，只表达“未显示在桌面”，仍可点选预览。
    pub enabled: bool,
    /// 在 [`PreviewData::desk_cards`] 里的下标；九种受管卡恒为 `Some`，
    /// `Notify` 仅在有启用记录时尾随出现。点击它只改变选中，不写配置。
    pub select_pos: Option<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct Metric {
    pub label: String,
    pub text: String,
    pub pct: Option<f32>,
}

pub struct PreviewData {
    /// 统一卡堆：每种受管卡一项（优先启用记录，其次禁用记录，再次模板），
    /// `Notify` 有启用记录时尾随。卡堆、胶囊、选中解析都只读这一份。
    desk_cards: Vec<DeskCardView>,
    /// 真实启用记录数（不是卡堆条目数；同类型重复启用会照实计数）。
    enabled_total: usize,
    pub selected: usize,
    /// Dock 页预览的**唯一数据源**：直接用 config 的 `Dock`（与桌面 Dock 同一套语义与命中），
    /// 不再维护第二份 `id/name/path`。尺寸/放大/通知融合由 `MainState` 的控件状态在绘制时覆盖。
    pub dock: Dock,
    /// 每个 Dock 条目的图标（`ensure_icon` 的 PNG，已降到 96 的 CPU 位图）。
    /// 与 `dock.items` 下标一一对应；`None` = 画首字母色块兜底。
    pub dock_icons: Vec<Option<Arc<Image>>>,
    /// 每个 Dock 条目的「运行中」（`running_set` + `item_running`）。
    pub dock_running: Vec<bool>,
    pub clock: ClockView,
    pub perf: [Metric; 3],
    pub mem_pct: f32,
    pub gpu_name: String,
    pub disks: Vec<Disk>,
    pub net: (f64, f64),
    pub weather: Weather,
    pub music: Music,
    pub cover: Option<Arc<Image>>,
    pub todo: Vec<Item>,
    pub calendar: Calendar,
    pub pomo: Pomo,
    pub version: String,
    pub now: Instant,
}

impl Default for PreviewData {
    fn default() -> Self {
        let clock = ClockView::now();
        Self {
            desk_cards: Vec::new(),
            enabled_total: 0,
            selected: 0,
            dock: Dock::default(),
            dock_icons: Vec::new(),
            dock_running: Vec::new(),
            clock: clock.clone(),
            perf: [
                Metric {
                    label: "CPU".into(),
                    text: "—".into(),
                    pct: None,
                },
                Metric {
                    label: "RAM".into(),
                    text: "—".into(),
                    pct: None,
                },
                Metric {
                    label: "GPU".into(),
                    text: "—".into(),
                    pct: None,
                },
            ],
            mem_pct: 0.0,
            gpu_name: String::new(),
            disks: Vec::new(),
            net: (0.0, 0.0),
            weather: Weather {
                city: "等待数据…".into(),
                temp: None,
                code: 0,
                days: Vec::new(),
                air: None,
                aqi: None,
                humidity: None,
                empty: true,
                error: false,
            },
            music: Music {
                title: "未在播放".into(),
                artist: "打开任意播放器".into(),
                playing: false,
                position_ms: 0,
                duration_ms: 0,
            },
            cover: None,
            todo: Vec::new(),
            calendar: clock.calendar(),
            pomo: Pomo::new(),
            version: String::new(),
            now: Instant::now(),
        }
    }
}

impl PreviewData {
    /// 外壳在 config 变化 / 1s 数据 tick 时调用。`cover` 由外壳缓存后传入。
    ///
    /// 预览的玻璃**不再**从静态壁纸切片：主界面预览区是透明洞，卡面直接叠在
    /// 窗口自己的 WUC 背板（当前桌面实时合成 + 外观页那只 σ）上，
    /// 与桌面卡走同一条材质路径，动态壁纸也能跟着动。
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        cfg: &Config,
        snap: &DataSnapshot,
        weather: Option<&WeatherSnap>,
        music: Option<&MusicSnap>,
        cover: Option<Arc<Image>>,
        version: &str,
        now: Instant,
    ) -> Self {
        let clock = ClockView::now();
        let mut desk_cards: Vec<DeskCardView> = Vec::with_capacity(10);
        for kind in MANAGED_CARD_KINDS {
            let idx = cfg
                .cards
                .iter()
                .position(|c| c.kind == kind && c.enabled)
                .or_else(|| cfg.cards.iter().position(|c| c.kind == kind));
            match idx {
                Some(i) => desk_cards.push(DeskCardView {
                    config_index: Some(i),
                    view: CardView::from_instance(&cfg.cards[i]),
                }),
                None => desk_cards.push(template_card(&kind)),
            }
        }
        // Notify 按既有口径：只有启用记录才尾随；禁用 Notify 不占卡堆槽，
        // 也不以模板形式进入受管九种。
        if let Some((i, c)) = cfg
            .cards
            .iter()
            .enumerate()
            .find(|(_, c)| c.kind == CardKind::Notify && c.enabled)
        {
            desk_cards.push(DeskCardView {
                config_index: Some(i),
                view: CardView::from_instance(c),
            });
        }
        let enabled_total = cfg.cards.iter().filter(|c| c.enabled).count();
        // 默认选中第一张启用卡；一张都没启用时落在第一项（性能）的灰态模板。
        let selected = desk_cards
            .iter()
            .position(|c| c.view.enabled)
            .unwrap_or(0);

        let mem_pct = if snap.mem_total > 0 {
            (snap.mem_used as f32 / snap.mem_total as f32 * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        let gpu = snap.gpus.iter().max_by(|a, b| a.usage.total_cmp(&b.usage));
        let gpu_name = gpu.map(|g| g.name.clone()).unwrap_or_default();
        let perf = [
            Metric {
                label: "CPU".into(),
                text: format!("{:.0}%", snap.cpu),
                pct: Some(snap.cpu),
            },
            Metric {
                label: "RAM".into(),
                text: format!("{:.0}%", mem_pct),
                pct: Some(mem_pct),
            },
            Metric {
                label: "GPU".into(),
                text: gpu
                    .map(|g| format!("{:.0}%", g.usage))
                    .unwrap_or_else(|| "—".into()),
                pct: gpu.map(|g| g.usage),
            },
        ];

        let disks = snap
            .disks
            .iter()
            .map(|d| Disk {
                name: d.name.trim_end_matches('\\').to_string(),
                used: d.used,
                total: d.total,
            })
            .collect();

        let weather = map_weather(weather, now);
        let music = map_music(music);

        let todo = cfg
            .cards
            .iter()
            .find(|c| c.kind == CardKind::Todo && c.enabled)
            .map(|c| {
                c.todo
                    .iter()
                    .map(|t| Item::new(t.text.clone(), t.done))
                    .collect()
            })
            .unwrap_or_default();

        let pomo = map_pomo(cfg);
        let dock = cfg.dock.clone();
        let dock_icons = vec![None; dock.items.len()];
        let dock_running = vec![false; dock.items.len()];

        Self {
            desk_cards,
            enabled_total,
            selected,
            dock,
            dock_icons,
            dock_running,
            clock: clock.clone(),
            perf,
            mem_pct,
            gpu_name,
            disks,
            net: (snap.net.rx, snap.net.tx),
            weather,
            music,
            cover,
            todo,
            calendar: clock.calendar(),
            pomo,
            version: version.to_string(),
            now,
        }
    }

    /// 只换动态数据，保留已解析的 icon/cover 引用（1s tick 走这条）。
    pub fn tick(&mut self, snap: &DataSnapshot, weather: Option<&WeatherSnap>, music: Option<&MusicSnap>) {
        let now = Instant::now();
        let fresh = Self::build(
            // 这里只需要动态字段；用一个临时空 Config 会丢卡片，改为就地更新。
            &Config::default(),
            snap,
            weather,
            music,
            self.cover.clone(),
            &self.version,
            now,
        );
        self.clock = ClockView::now();
        self.calendar = self.clock.calendar();
        self.perf = fresh.perf;
        self.mem_pct = fresh.mem_pct;
        self.gpu_name = fresh.gpu_name;
        self.disks = fresh.disks;
        self.net = fresh.net;
        self.weather = fresh.weather;
        self.music = fresh.music;
        self.now = now;
    }

    pub fn desk_cards(&self) -> &[DeskCardView] {
        &self.desk_cards
    }

    pub fn selected_card(&self) -> Option<&DeskCardView> {
        self.desk_cards
            .get(self.selected.min(self.desk_cards.len().saturating_sub(1)))
    }

    pub fn enabled_count(&self) -> usize {
        self.enabled_total
    }

    /// 桌面页右侧胶囊的组成（绘制与壳的点击分发共用这一份，禁止两边各排一遍）：
    /// 九种受管卡**全量常驻**——亮的在桌面显示，灰的只表示未显示。每一颗都能选中，
    /// 选中只改预览/设置对象，不打开任何模态。`Notify` 仅在启用时尾随。
    pub fn desk_chips(&self) -> Vec<DeskChip> {
        self.desk_cards
            .iter()
            .enumerate()
            .map(|(pos, card)| {
                DeskChip {
                    kind: card.view.kind.clone(),
                    enabled: card.view.enabled,
                    select_pos: Some(pos),
                }
            })
            .collect()
    }

    pub fn select(&mut self, idx: usize) {
        if self.desk_cards.is_empty() {
            self.selected = 0;
        } else {
            self.selected = idx.min(self.desk_cards.len() - 1);
        }
    }

    /// 仅用于视觉回归台架：九种卡 + 一组可信的示例快照。
    /// 正式主界面永远走 `build()` 的真实数据，不读这个。
    pub fn demo() -> Self {
        use minicard_core::data::{DiskInfo, GpuInfo, NetInfo};
        let mut cfg = Config::default();
        for kind in [
            CardKind::Clock,
            CardKind::Weather,
            CardKind::NetRate,
            CardKind::Pomodoro,
            CardKind::Music,
            CardKind::Calendar,
            CardKind::Todo,
        ] {
            if !cfg.cards.iter().any(|c| c.kind == kind) {
                let n = cfg.cards.len() as f32;
                cfg.cards.push(CardInstance {
                    id: format!("demo-{kind:?}"),
                    kind: kind.clone(),
                    enabled: true,
                    size: kind.default_size(),
                    pos: [80.0 + n * 26.0, 80.0 + n * 26.0],
                    refresh_ms: 1000,
                    pinned: false,
                    show_gpu: true,
                    warn90: true,
                    todo: Vec::new(),
                });
            }
        }
        if let Some(todo) = cfg.cards.iter_mut().find(|c| c.kind == CardKind::Todo) {
            todo.todo = vec![
                minicard_core::config::TodoItem {
                    text: "写周报".into(),
                    done: false,
                },
                minicard_core::config::TodoItem {
                    text: "整理下载目录".into(),
                    done: false,
                },
                minicard_core::config::TodoItem {
                    text: "跑步 30 分钟".into(),
                    done: true,
                },
            ];
        }
        let snap = DataSnapshot {
            cpu: 32.0,
            mem_used: 10_000_000_000,
            mem_total: 16_000_000_000,
            disks: vec![
                DiskInfo {
                    name: "C:\\".into(),
                    used: 183 * 1024 * 1024 * 1024,
                    total: 227 * 1024 * 1024 * 1024,
                },
                DiskInfo {
                    name: "D:\\".into(),
                    used: 71 * 1024 * 1024 * 1024,
                    total: 100 * 1024 * 1024 * 1024,
                },
                DiskInfo {
                    name: "E:\\".into(),
                    used: 230 * 1024 * 1024 * 1024,
                    total: 500 * 1024 * 1024 * 1024,
                },
                DiskInfo {
                    name: "F:\\".into(),
                    used: 50 * 1024 * 1024 * 1024,
                    total: 120 * 1024 * 1024 * 1024,
                },
            ],
            gpus: vec![GpuInfo {
                name: "Radeon 780M".into(),
                usage: 18.0,
            }],
            net: NetInfo {
                rx: 1_500_000.0,
                tx: 240_000.0,
            },
            at: 0,
        };
        let weather = WeatherSnap {
            city: "绍兴市".into(),
            temp: 14.0,
            code: 1,
            pm25: 22.0,
            air: "良".into(),
            aqi: 42.0,
            text: "晴".into(),
            humidity: 62,
            days: vec![
                minicard_core::weather::DayOut {
                    label: "今天".into(),
                    hi: 24.0,
                    lo: 3.0,
                    code: 1,
                },
                minicard_core::weather::DayOut {
                    label: "明天".into(),
                    hi: 22.0,
                    lo: 7.0,
                    code: 2,
                },
                minicard_core::weather::DayOut {
                    label: "后天".into(),
                    hi: 19.0,
                    lo: 7.0,
                    code: 3,
                },
            ],
            at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
            src: "manual".into(),
            provider: "demo".into(),
            wx_id: None,
            lat: 0.0,
            lon: 0.0,
        };
        let music = MusicSnap {
            present: true,
            app: "网易云音乐".into(),
            title: "晚风".into(),
            artist: "陈婧霏".into(),
            status: "playing".into(),
            position_ms: 72_000.0,
            duration_ms: 210_000.0,
            cover: String::new(),
        };
        let mut p = Self::build(
            &cfg,
            &snap,
            Some(&weather),
            Some(&music),
            None,
            "0.1.6",
            Instant::now(),
        );
        p.dock.items = ["网易云", "微信", "Edge", "文件", "设置"]
            .iter()
            .enumerate()
            .map(|(i, name)| minicard_core::config::DockItem {
                id: format!("demo-dock-{i}"),
                name: (*name).into(),
                path: format!("C:\\Apps\\{name}.exe"),
                ..Default::default()
            })
            .collect();
        p.dock_icons = vec![None; p.dock.items.len()];
        p.dock_running = vec![false; p.dock.items.len()];
        p
    }

    /// 动态字段指纹：1s tick 只有变了才重绘，静止时不产生帧。
    pub fn dynamic_hash(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for m in &self.perf {
            m.label.hash(&mut h);
            m.text.hash(&mut h);
            m.pct.map(|v| v.to_bits()).hash(&mut h);
        }
        self.disks.len().hash(&mut h);
        for d in &self.disks {
            d.name.hash(&mut h);
            d.used.hash(&mut h);
            d.total.hash(&mut h);
        }
        self.net.0.to_bits().hash(&mut h);
        self.net.1.to_bits().hash(&mut h);
        self.weather.city.hash(&mut h);
        self.weather.temp.map(|v| v.to_bits()).hash(&mut h);
        self.weather.code.hash(&mut h);
        self.weather.air.hash(&mut h);
        self.weather.aqi.map(|v| v.to_bits()).hash(&mut h);
        self.music.title.hash(&mut h);
        self.music.artist.hash(&mut h);
        self.music.playing.hash(&mut h);
        self.music.position_ms.hash(&mut h);
        self.clock.hour.hash(&mut h);
        self.clock.minute.hash(&mut h);
        self.clock.date_text.hash(&mut h);
        self.todo.len().hash(&mut h);
        for t in &self.todo {
            t.text.hash(&mut h);
            t.done.hash(&mut h);
        }
        // Dock 运行点：桌面上的应用开了/关了要立刻反映到预览（动态数据，不是 config）
        for r in &self.dock_running {
            r.hash(&mut h);
        }
        h.finish()
    }
}

fn map_weather(w: Option<&WeatherSnap>, _now: Instant) -> Weather {
    let Some(w) = w else {
        return Weather {
            city: "等待数据…".into(),
            temp: None,
            code: 0,
            days: Vec::new(),
            air: None,
            aqi: None,
            humidity: None,
            empty: true,
            error: false,
        };
    };
    let age = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
        - w.at)
        .max(0);
    let error = age > 35 * 60;
    Weather {
        city: if w.city.is_empty() {
            "当前位置".into()
        } else {
            w.city.clone()
        },
        temp: Some(w.temp as f32),
        code: (w.code.clamp(0, 99)) as u8,
        days: w
            .days
            .iter()
            .map(|d| Day {
                label: d.label.clone(),
                hi: Some(d.hi as f32),
                lo: Some(d.lo as f32),
                code: (d.code.clamp(0, 99)) as u8,
            })
            .collect(),
        air: if w.air.is_empty() {
            None
        } else {
            Some(w.air.clone())
        },
        aqi: if w.aqi >= 0.0 { Some(w.aqi) } else { None },
        humidity: Some(w.humidity as i32),
        empty: false,
        error,
    }
}

fn map_music(m: Option<&MusicSnap>) -> Music {
    let Some(m) = m else {
        return Music {
            title: "未在播放".into(),
            artist: "打开任意播放器".into(),
            playing: false,
            position_ms: 0,
            duration_ms: 0,
        };
    };
    if !m.present {
        return Music {
            title: "未在播放".into(),
            artist: "打开任意播放器".into(),
            playing: false,
            position_ms: 0,
            duration_ms: 0,
        };
    }
    Music {
        title: if m.title.is_empty() {
            m.app.clone()
        } else {
            m.title.clone()
        },
        artist: if m.artist.is_empty() {
            m.app.clone()
        } else {
            m.artist.clone()
        },
        playing: m.status == "playing",
        position_ms: m.position_ms.max(0.0) as u64,
        duration_ms: m.duration_ms.max(0.0) as u64,
    }
}

fn map_pomo(cfg: &Config) -> Pomo {
    let mut p = Pomo::new();
    let Some(s) = cfg.pomodoro.as_ref() else {
        return p;
    };
    p.dur = s.dur.clamp(5, 120);
    p.mode = match s.mode.as_str() {
        "run" => PomoMode::Run,
        "paused" => PomoMode::Paused,
        "done" => PomoMode::Done,
        _ => PomoMode::Set,
    };
    p.remain_ms = s.remain_ms.max(0.0);
    p.end_at = s.end_unix_ms.map(|ms| {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        Instant::now() + std::time::Duration::from_millis((ms - now_ms).max(0) as u64)
    });
    p.shown = {
        let secs = (p.remain_ms / 1000.0).round().max(0.0) as u32;
        let mm = secs / 60;
        let ss = secs % 60;
        [
            ((mm / 10) % 10) as u8,
            (mm % 10) as u8,
            ((ss / 10) % 10) as u8,
            (ss % 10) as u8,
        ]
    };
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_view_formats_date_and_lunar() {
        let c = ClockView::now();
        assert!(c.date_text.contains("年"));
        assert!(c.date_text.contains("周"));
        assert_eq!(c.calendar().year, c.year);
        assert_eq!(c.calendar().month, c.month);
    }

    #[test]
    fn empty_snapshot_does_not_panic() {
        let cfg = Config::default();
        let p = PreviewData::build(
            &cfg,
            &DataSnapshot::default(),
            None,
            None,
            None,
            "0.1.6",
            Instant::now(),
        );
        assert!(p.weather.empty);
        assert_eq!(p.music.title, "未在播放");
    }

    fn instance(id: &str, kind: CardKind, enabled: bool) -> CardInstance {
        CardInstance {
            id: id.into(),
            kind,
            enabled,
            size: kind.default_size(),
            pos: [0.0, 0.0],
            refresh_ms: 1000,
            pinned: false,
            show_gpu: true,
            warn90: true,
            todo: Vec::new(),
        }
    }

    fn preview(cards: Vec<CardInstance>) -> PreviewData {
        let mut cfg = Config::default();
        cfg.cards = cards;
        PreviewData::build(
            &cfg,
            &DataSnapshot::default(),
            None,
            None,
            None,
            "test",
            Instant::now(),
        )
    }

    fn managed(kind: &CardKind) -> usize {
        MANAGED_CARD_KINDS.iter().position(|k| k == kind).unwrap()
    }

    #[test]
    fn zero_enabled_still_has_nine_selectable_entries_and_selected_template() {
        let p = preview(Vec::new());
        assert_eq!(p.desk_cards().len(), 9);
        assert_eq!(p.enabled_count(), 0);
        assert_eq!(p.selected, 0);
        assert_eq!(p.selected_card().unwrap().kind(), &CardKind::Performance);
        assert!(p.selected_card().unwrap().is_template());
        assert!(!p.selected_card().unwrap().enabled());

        let chips = p.desk_chips();
        assert_eq!(chips.len(), 9);
        for (chip, kind) in chips.iter().zip(MANAGED_CARD_KINDS.iter()) {
            assert_eq!(chip.kind, *kind);
            assert!(!chip.enabled, "未启用是灰态");
            assert!(chip.select_pos.is_some(), "灰态仍可点选，不再是添加入口");
        }
        // 选中灰态模板不产生任何真实记录或启用数。
        let mut p = p;
        let wi = managed(&CardKind::Weather);
        p.select(wi);
        assert_eq!(p.selected_card().unwrap().kind(), &CardKind::Weather);
        assert!(p.selected_card().unwrap().is_template());
        assert_eq!(p.enabled_count(), 0);
    }

    #[test]
    fn selected_disabled_record_reads_its_own_fields_not_defaults() {
        let mut w = instance("weather-off", CardKind::Weather, false);
        w.pos = [321.0, 456.0];
        w.refresh_ms = 5000;
        w.pinned = true;
        w.todo = vec![minicard_core::config::TodoItem {
            text: "自己的待办".into(),
            done: true,
        }];
        let mut p = preview(vec![w]);
        assert_eq!(p.enabled_count(), 0);
        p.select(managed(&CardKind::Weather));
        let c = p.selected_card().unwrap();
        assert_eq!(c.config_index, Some(0));
        assert!(!c.is_template());
        assert!(!c.enabled());
        assert_eq!(c.view.id, "weather-off");
        assert_eq!(c.view.pos, [321.0, 456.0]);
        assert_eq!(c.view.refresh_ms, 5000);
        assert!(c.view.pinned);
        assert_eq!(c.view.todo.len(), 1);
        assert_eq!(c.view.todo[0].text, "自己的待办");
    }

    #[test]
    fn template_uses_kind_default_size_and_refresh() {
        let mut p = preview(Vec::new());
        for (i, kind) in MANAGED_CARD_KINDS.iter().enumerate() {
            p.select(i);
            let c = p.selected_card().unwrap();
            assert!(c.is_template());
            assert_eq!(c.view.kind, *kind);
            assert_eq!(c.view.size, kind.default_size());
            assert_eq!(c.view.refresh_ms, default_refresh_ms(kind));
            assert!(c.view.todo.is_empty());
        }
    }

    #[test]
    fn enabled_perf_and_notify_follow_the_old_chip_order() {
        let p = preview(vec![
            instance("n-1", CardKind::Notify, true),
            instance("w-1", CardKind::Weather, true),
            instance("perf-1", CardKind::Performance, true),
        ]);
        assert_eq!(p.enabled_count(), 3);
        assert_eq!(p.selected_card().unwrap().view.id, "perf-1");
        let chips = p.desk_chips();
        assert_eq!(chips.len(), 10);
        assert_eq!(&chips[..9].iter().map(|c| c.kind.clone()).collect::<Vec<_>>(), &MANAGED_CARD_KINDS);
        assert_eq!(chips[9].kind, CardKind::Notify);
        assert!(chips[9].enabled);
        assert_eq!(chips[9].select_pos, Some(p.desk_cards().len() - 1));
        assert_eq!(p.desk_cards()[9].view.id, "n-1");
        // 启用项在统一列表里的相对顺序与旧胶囊一致：性能在天气之前、通知尾随。
        let on: Vec<_> = p
            .desk_cards()
            .iter()
            .filter(|c| c.enabled())
            .map(|c| c.kind().clone())
            .collect();
        assert_eq!(on, vec![CardKind::Performance, CardKind::Weather, CardKind::Notify]);
    }

    #[test]
    fn disabled_notify_does_not_enter_and_duplicates_point_to_first_enabled() {
        let p = preview(vec![
            instance("n-off", CardKind::Notify, false),
            instance("w-off", CardKind::Weather, false),
            instance("w-on-1", CardKind::Weather, true),
            instance("w-on-2", CardKind::Weather, true),
        ]);
        assert_eq!(p.desk_cards().len(), 9);
        assert!(!p.desk_chips().iter().any(|c| c.kind == CardKind::Notify));
        let weather = p.desk_cards().get(managed(&CardKind::Weather)).unwrap();
        assert_eq!(weather.config_index, Some(2));
        assert_eq!(weather.view.id, "w-on-1");
        // 真实启用记录数照实统计，不拿去重后的卡堆条目数冒充。
        assert_eq!(p.enabled_count(), 2);
    }

    #[test]
    fn disabling_keeps_entry_and_selection_shows_gray_preview() {
        let mut on = instance("weather-1", CardKind::Weather, true);
        on.pos = [555.0, 333.0];
        let mut p = preview(vec![on.clone()]);
        let wi = managed(&CardKind::Weather);
        p.select(wi);
        assert!(p.selected_card().unwrap().enabled());
        on.enabled = false;
        let mut off = preview(vec![on]);
        off.select(wi);
        let c = off.selected_card().unwrap();
        assert_eq!(c.kind(), &CardKind::Weather);
        assert_eq!(c.view.id, "weather-1");
        assert_eq!(c.view.pos, [555.0, 333.0]);
        assert!(!c.enabled());
        assert!(!c.is_template());
        assert_eq!(off.enabled_count(), 0);
    }

    #[test]
    fn visibility_intent_is_absolute_and_targets_exact_record() {
        let mut cfg = Config::default();
        let mut perf_on = instance("perf-on", CardKind::Performance, true);
        perf_on.pos = [12.0, 34.0];
        let mut perf_on_dup = instance("perf-on-dup", CardKind::Performance, true);
        perf_on_dup.pos = [90.0, 90.0];
        let mut weather_off = instance("weather-off", CardKind::Weather, false);
        weather_off.pos = [77.0, 88.0];
        cfg.cards = vec![perf_on, perf_on_dup, weather_off];

        // 启用 → 关闭：只按 id 改第一条启用的性能卡，重复项和位置不动。
        let (target, op) =
            plan_visibility_intent(&cfg, &CardKind::Performance, Some("perf-on"), false, 100).unwrap();
        assert!(!target);
        assert_eq!(
            op,
            Op::CardEnable {
                id: Some("perf-on".into()),
                kind: Some(CardKind::Performance),
                enabled: false
            }
        );
        let mut after = cfg.clone();
        op.apply(&mut after).unwrap();
        assert!(!after.cards[0].enabled);
        assert!(after.cards[1].enabled);
        assert_eq!(after.cards[0].pos, [12.0, 34.0]);

        // 禁用 → 启用：同一条 id 原样恢复。
        let (target, op) =
            plan_visibility_intent(&cfg, &CardKind::Weather, Some("weather-off"), true, 100).unwrap();
        assert!(target);
        assert_eq!(
            op,
            Op::CardEnable {
                id: Some("weather-off".into()),
                kind: Some(CardKind::Weather),
                enabled: true
            }
        );
        let mut after = cfg.clone();
        op.apply(&mut after).unwrap();
        assert!(after.cards[2].enabled);
        assert_eq!(after.cards[2].pos, [77.0, 88.0]);
        assert_eq!(after.cards.len(), 3);

        // 已是目标态：全部 no-op，绝不取反。
        assert!(plan_visibility_intent(&cfg, &CardKind::Performance, Some("perf-on"), true, 100).is_none());
        assert!(plan_visibility_intent(&cfg, &CardKind::Weather, Some("weather-off"), false, 100).is_none());
    }

    #[test]
    fn visibility_intent_template_adds_exactly_one_default_record() {
        let mut cfg = Config::default();
        cfg.cards.clear();
        assert!(plan_visibility_intent(&cfg, &CardKind::Weather, None, false, 100).is_none());
        let mut after=cfg.clone();
        for attempt in 0..3 {
            let (target, op) =
                plan_visibility_intent(&cfg, &CardKind::Weather, None, true, 100).unwrap();
            assert!(target);
            let Op::CardAdd { ref card, insert } = op else { panic!("模板打开应发 card.add") };
            assert_eq!(insert, None);
            assert_eq!(card.id, "weather-100");
            assert_eq!(card.kind, CardKind::Weather);
            assert!(card.enabled);
            assert_eq!(card.size, CardKind::Weather.default_size());
            assert_eq!(card.refresh_ms, default_refresh_ms(&CardKind::Weather));
            assert_eq!(card.pos, [80.0, 80.0]);
            let mut next = after.clone();
            op.apply(&mut next).unwrap();
            if attempt == 0 {
                after = next;
            } else {
                // 同一意图重放/重复提交同 id 只替换，不新增。
                assert_eq!(next.cards.len(), 1);
            }
        }
        // 视图已陈旧、盘上其实有记录时不能再生第二条。
        assert!(plan_visibility_intent(&after, &CardKind::Weather, None, true, 101).is_none());
    }

    #[test]
    fn visibility_intent_stale_or_wrong_kind_id_is_ignored() {
        let mut cfg = Config::default();
        cfg.cards = vec![
            instance("perf-on", CardKind::Performance, true),
            instance("weather-off", CardKind::Weather, false),
        ];
        assert!(plan_visibility_intent(&cfg, &CardKind::Performance, Some("weather-off"), false, 1).is_none());
        assert!(plan_visibility_intent(&cfg, &CardKind::Performance, Some("missing"), false, 1).is_none());
        // 已是启用目标，不新建、不改写别的 id。
        assert!(plan_visibility_intent(&cfg, &CardKind::Performance, None, true, 1).is_none());
    }
}
