//! 预览数据（真实快照 → 卡片绘制入参）。
//!
//! 主界面不直接读文件/系统；外壳每秒把 `DataSnapshot` / 天气 / 媒体快照喂进来，
//! 这里统一映射成卡片 crate 能吃的类型。这样桌面页大卡与添加面板的状态判定
//! 共用同一份数据，不会一边显示启用、一边显示没启用。

use std::sync::Arc;
use std::time::Instant;

use minicard_cards::calendar::{weekday, Calendar};
use minicard_cards::clock::Clock;
use minicard_cards::disks::Disk;
use minicard_cards::music::Music;
use minicard_cards::pomo::{Pomo, PomoMode};
use minicard_cards::todo::Item;
use minicard_cards::weather::{Day, Weather};
use minicard_core::config::{CardInstance, CardKind, Config, Dock, MANAGED_CARD_KINDS};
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
    /// 在 `Config.cards` 里的下标（写回时用）
    pub config_index: usize,
    pub id: String,
    pub kind: CardKind,
    pub title: String,
    pub desc: String,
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
    fn from_instance(idx: usize, c: &CardInstance) -> Self {
        Self {
            config_index: idx,
            id: c.id.clone(),
            kind: c.kind.clone(),
            title: c.kind.display_name().to_string(),
            desc: kind_desc(&c.kind).to_string(),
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

pub fn kind_desc(k: &CardKind) -> &'static str {
    match k {
        CardKind::Performance => "CPU、内存、GPU 占用",
        CardKind::Disks => "各盘已用一目了然",
        CardKind::Clock => "大号时间、日期与农历",
        CardKind::Weather => "温度、三日预报与湿度",
        CardKind::NetRate => "实时上下行 · 近 60 秒",
        CardKind::Pomodoro => "专注倒计时与进度",
        CardKind::Music => "封面、歌名与播放控制",
        CardKind::Calendar => "全月视图，今天一眼可见",
        CardKind::Todo => "桌面清单，勾选即时生效",
        CardKind::Notify => "系统通知按应用归档",
    }
}

/// 桌面页一颗胶囊的静态信息（见 [`PreviewData::desk_chips`]）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DeskChip {
    pub kind: CardKind,
    /// 在桌面启用中（亮态）；否则灰态（点击开添加面板）。
    pub enabled: bool,
    /// 启用时在 `PreviewData::cards`（启用列表）里的下标，点选编辑的目标；灰态为 `None`。
    pub select_pos: Option<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct Metric {
    pub label: String,
    pub text: String,
    pub pct: Option<f32>,
}

pub struct PreviewData {
    /// 桌面上启用的卡（deck 芯片 / 大卡预览用）
    pub cards: Vec<CardView>,
    /// 全部卡（添加面板的行状态用，含已禁用但记录还在的卡）
    pub all_cards: Vec<CardView>,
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
            cards: Vec::new(),
            all_cards: Vec::new(),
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
        let all_cards: Vec<CardView> = cfg
            .cards
            .iter()
            .enumerate()
            .map(|(i, c)| CardView::from_instance(i, c))
            .collect();
        let cards: Vec<CardView> = all_cards.iter().filter(|c| c.enabled).cloned().collect();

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
            cards,
            all_cards,
            selected: 0,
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

    pub fn selected_card(&self) -> Option<&CardView> {
        self.cards.get(self.selected.min(self.cards.len().saturating_sub(1)))
    }

    /// 桌面页右侧胶囊的组成（绘制与壳的点击分发共用这一份，禁止两边各排一遍）：
    /// 九种受管卡**全量常驻**——启用的亮、未启用/无记录的灰。删卡片库后禁用卡
    /// 不能在桌面页「隐身」：用户必须一眼看到全部卡和各自启停态，灰胶囊就是入口。
    /// `Notify` 不在受管九种里，仅当它启用时在末尾加一颗（保住旧 deck 可选中它）。
    pub fn desk_chips(&self) -> Vec<DeskChip> {
        let mut v: Vec<DeskChip> = MANAGED_CARD_KINDS
            .iter()
            .map(|kind| {
                let pos = self.cards.iter().position(|c| &c.kind == kind);
                DeskChip {
                    kind: *kind,
                    enabled: pos.is_some(),
                    select_pos: pos,
                }
            })
            .collect();
        if let Some(pos) = self
            .cards
            .iter()
            .position(|c| c.kind == CardKind::Notify)
        {
            v.push(DeskChip {
                kind: CardKind::Notify,
                enabled: true,
                select_pos: Some(pos),
            });
        }
        v
    }

    pub fn select(&mut self, idx: usize) {
        if self.cards.is_empty() {
            self.selected = 0;
        } else {
            self.selected = idx.min(self.cards.len() - 1);
        }
    }

    pub fn any_enabled(&self, kind: &CardKind) -> bool {
        self.all_cards.iter().any(|c| c.enabled && &c.kind == kind)
    }

    pub fn first_enabled(&self, kind: &CardKind) -> Option<&CardView> {
        self.all_cards.iter().find(|c| c.enabled && &c.kind == kind)
    }

    /// 任意状态（含仅存在于 config、当前没显示在桌面）的第一张同类型卡。
    ///
    /// 添加面板要用它：一张卡被「移除」（enabled=false）后 config 记录、位置与
    /// 待办内容都还在，重新「添加」是把这条记录重新启用，而不是新建一张。
    pub fn first_of_kind(&self, kind: &CardKind) -> Option<&CardView> {
        self.all_cards.iter().find(|c| &c.kind == kind)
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
mod tests {    use super::*;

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

    #[test]
    fn kinds_have_descriptions() {
        // 添加面板的九行全走这份描述（一句话说明），以白名单为唯一名单来源
        for k in minicard_core::config::MANAGED_CARD_KINDS {
            assert!(!kind_desc(&k).is_empty(), "{k:?} 缺一句描述");
        }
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

    /// 桌面页胶囊全量常驻（删库后禁用卡不许隐身）：九种受管卡恒在、顺序即白名单序；
    /// 启用的亮态带正确的 select_pos（启用列表下标），未启用的灰态 pos=None；
    /// Notify 只在启用时尾随一颗，禁用记录在场也不加。
    #[test]
    fn desk_chips_list_all_nine_kinds_with_states() {
        let build = |cards: Vec<CardInstance>| {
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
        };
        // 一张都没启用：九颗全灰，没有一颗能被选中
        let p = build(vec![instance("w-1", CardKind::Weather, false)]);
        let chips = p.desk_chips();
        assert_eq!(chips.len(), 9, "一张未启时九颗全在");
        for (chip, kind) in chips.iter().zip(MANAGED_CARD_KINDS.iter()) {
            assert_eq!(chip.kind, *kind, "胶囊序必须等于白名单序");
            assert!(!chip.enabled && chip.select_pos.is_none(), "{kind:?} 应是灰态");
        }
        // Weather+性能启用、通知启用：select_pos 指向启用列表内的真实下标，Notify 尾随
        let p = build(vec![
            instance("perf-1", CardKind::Performance, true),
            instance("n-1", CardKind::Notify, true),
            instance("w-1", CardKind::Weather, true),
        ]);
        let chips = p.desk_chips();
        assert_eq!(chips.len(), 10, "通知启用时尾随一颗");
        let by_kind = |k: CardKind| chips.iter().find(|c| c.kind == k).unwrap();
        // 启用列表顺序 = cfg 顺序过滤：perf=0, notify=1, weather=2
        assert_eq!(by_kind(CardKind::Performance).select_pos, Some(0));
        assert_eq!(by_kind(CardKind::Weather).select_pos, Some(2));
        assert_eq!(chips[9].kind, CardKind::Notify);
        assert_eq!(chips[9].select_pos, Some(1));
        assert!(!by_kind(CardKind::Todo).enabled, "没启用的卡是灰态不是隐身");
    }
}
