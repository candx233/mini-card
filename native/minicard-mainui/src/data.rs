//! 预览数据（真实快照 → 卡片绘制入参）。
//!
//! 主界面不直接读文件/系统；外壳每秒把 `DataSnapshot` / 天气 / 媒体快照喂进来，
//! 这里统一映射成卡片 crate 能吃的类型。这样 desk 大卡与 library 小卡共用同一份数据，
//! 不会一边 32% 一边 61% 的假数。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use minicard_cards::calendar::{weekday, Calendar};
use minicard_cards::clock::Clock;
use minicard_cards::disks::Disk;
use minicard_cards::music::Music;
use minicard_cards::pomo::{Pomo, PomoMode};
use minicard_cards::todo::Item;
use minicard_cards::weather::{Day, Weather};
use minicard_core::config::{CardInstance, CardKind, Config};
use minicard_core::data::DataSnapshot;
use minicard_core::media::MusicSnap;
use minicard_core::weather::WeatherSnap;
use minicard_draw::glass;
use minicard_draw::image::Image;
use minicard_shell::gfx::Gfx;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::System::SystemInformation::GetLocalTime;

pub const CARD_W: f32 = 240.0;

/// 预览玻璃切片的四周外扩（DIP）：模糊时边缘不要只采到卡内像素（会糊出一圈硬边）。
/// 桌面卡用 460px 是为了拖动时切图不露馅；预览不拖动，64px 足够。
pub const GLASS_PAD: f32 = 64.0;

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

#[derive(Clone, Debug)]
pub struct DockView {
    pub id: String,
    pub name: String,
    pub path: String,
    pub args: String,
    /// `ensure_icon` 提前解出来的 PNG 路径；None = 显示首字母占位。
    pub icon_path: Option<PathBuf>,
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
    /// 全部卡（卡片库状态用）
    pub all_cards: Vec<CardView>,
    pub selected: usize,
    pub dock: Vec<DockView>,
    pub clock: ClockView,
    pub perf: [Metric; 3],
    pub mem_pct: f32,
    pub gpu_name: String,
    pub disks: Vec<Disk>,
    pub net: (f64, f64),
    pub weather: Weather,
    pub music: Music,
    pub cover: Option<Arc<Image>>,
    pub wallpaper: Option<Arc<Image>>,
    /// 每张桌面卡自己的「玻璃切片」：壁纸在卡片屏幕位置的那一块 + 模糊，
    /// 与 `minicard-bin --live` 给 `paint_body` 的是同一种底图。
    /// 与 `all_cards` 同序；由外壳在 config / 壁纸 / 模糊度变化后调 [`PreviewData::prepare_glass`] 重建。
    /// 为 `None` 时预览退回深色底（取不到壁纸的兜底），不会拿别的卡的玻璃顶替。
    pub glass: Vec<Option<ID2D1Bitmap1>>,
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
            dock: Vec::new(),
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
            wallpaper: None,
            glass: Vec::new(),
            todo: Vec::new(),
            calendar: clock.calendar(),
            pomo: Pomo::new(),
            version: String::new(),
            now: Instant::now(),
        }
    }
}

impl PreviewData {
    /// 外壳在 config 变化 / 1s 数据 tick 时调用。`cover` 与 `wallpaper` 由外壳缓存后传入。
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        cfg: &Config,
        snap: &DataSnapshot,
        weather: Option<&WeatherSnap>,
        music: Option<&MusicSnap>,
        cover: Option<Arc<Image>>,
        wallpaper: Option<Arc<Image>>,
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
        let dock = cfg
            .dock
            .items
            .iter()
            .map(|it| DockView {
                id: it.id.clone(),
                name: it.name.clone(),
                path: it.path.clone(),
                args: it.args.clone(),
                icon_path: None,
            })
            .collect();

        Self {
            cards,
            all_cards,
            selected: 0,
            dock,
            clock: clock.clone(),
            perf,
            mem_pct,
            gpu_name,
            disks,
            net: (snap.net.rx, snap.net.tx),
            weather,
            music,
            cover,
            wallpaper,
            glass: Vec::new(),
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
            self.wallpaper.clone(),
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

    /// 按桌面卡的真实屏幕位置切一块壁纸 + 同一档模糊，上传成 `paint_body` 吃的玻璃底图。
    ///
    /// 这就是「预览必须接的是桌面卡片本身」那条：桌面卡画的是
    /// 「壁纸在该位置的切片 → 白纱 → 文字」，预览现在拿同一份材质，
    /// 不再自己拿整图铺一层半透明糊弄（那样看起来只是一张照片上浮着一个框）。
    ///
    /// 只在 config / 壁纸 / 模糊度变化后调用；每张卡一次（≤10 张），静止帧不重建。
    /// `monitor` 是主屏物理像素尺寸，`dpi` 是主窗 DPI（卡片坐标是 DIP）。
    pub fn prepare_glass(
        &mut self,
        g: &Gfx,
        wallpaper: &Image,
        monitor: (f32, f32),
        dpi: f32,
        blur: f32,
    ) {
        self.glass = vec![None; self.all_cards.len()];
        if wallpaper.w == 0 || wallpaper.h == 0 || monitor.0 <= 1.0 || monitor.1 <= 1.0 {
            return;
        }
        let wall = glass::Wall {
            bgra: wallpaper.bgra.clone(),
            w: wallpaper.w,
            h: wallpaper.h,
        };
        let k = (dpi / 96.0).max(0.5);
        let sigma = (blur * k).max(0.0);
        let pad = GLASS_PAD * k;
        for (i, card) in self.all_cards.iter().enumerate() {
            let size = (
                (card.size[0] * k).round().max(1.0) as u32,
                (card.size[1] * k).round().max(1.0) as u32,
            );
            let pos = (card.pos[0] * k, card.pos[1] * k);
            let cap = glass::from_wallpaper(&wall, monitor, pos, size, pad, sigma);
            if let Ok(bmp) = g.bitmap_from_bgra(&cap.bgra, cap.w, cap.h) {
                self.glass[i] = Some(bmp);
            }
        }
    }

    /// 某张卡对应的玻璃底图；`paint_body` 的 rect 用卡片逻辑尺寸（与桌面卡一致）。
    /// 找不到（未准备 / 合成卡无对应实例 / 上传失败）返回 `None`，由预览走深色兜底。
    pub fn glass_for(&self, card: &CardView) -> Option<(&ID2D1Bitmap1, D2D_RECT_F)> {
        let idx = if card.config_index != usize::MAX {
            card.config_index
        } else {
            self.all_cards.iter().position(|c| c.kind == card.kind)?
        };
        let bmp = self.glass.get(idx)?.as_ref()?;
        Some((
            bmp,
            D2D_RECT_F {
                left: -GLASS_PAD,
                top: -GLASS_PAD,
                right: card.size[0] + GLASS_PAD,
                bottom: card.size[1] + GLASS_PAD,
            },
        ))
    }

    /// 仅用于 ui-spike / 视觉回归：九种卡 + 一组可信的示例快照。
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
            None,
            "0.1.5",
            Instant::now(),
        );
        p.dock = ["网易云", "微信", "Edge", "文件", "设置"]
            .iter()
            .enumerate()
            .map(|(i, name)| DockView {
                id: format!("demo-dock-{i}"),
                name: (*name).into(),
                path: format!("C:\\Apps\\{name}.exe"),
                args: String::new(),
                icon_path: None,
            })
            .collect();
        p.wallpaper = Some(Arc::new(demo_wallpaper()));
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

/// 演示壁纸：一张 640×360 的深蓝紫渐变 + 两团柔光，仅给 ui-spike 看玻璃/切片效果。
fn demo_wallpaper() -> Image {
    let (w, h) = (640u32, 360u32);
    let mut bgra = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let u = x as f32 / w as f32;
            let v = y as f32 / h as f32;
            let mut r = 26.0 + 44.0 * v + 18.0 * (u * 6.28).sin();
            let mut g = 32.0 + 34.0 * v + 12.0 * (v * 5.0 + u * 2.0).sin();
            let mut b = 58.0 + 58.0 * (1.0 - v) + 16.0 * (u * 9.0).cos();
            // 左下暖光
            let d1 = ((u - 0.18).powi(2) + (v - 0.82).powi(2)).sqrt();
            let glow1 = (1.0 - (d1 / 0.42).min(1.0)).powi(2);
            r += 120.0 * glow1;
            g += 52.0 * glow1;
            b += 40.0 * glow1;
            // 右上冷光
            let d2 = ((u - 0.84).powi(2) + (v - 0.18).powi(2)).sqrt();
            let glow2 = (1.0 - (d2 / 0.38).min(1.0)).powi(2);
            r += 36.0 * glow2;
            g += 58.0 * glow2;
            b += 110.0 * glow2;
            let o = ((y * w + x) * 4) as usize;
            bgra[o] = b.clamp(0.0, 255.0) as u8;
            bgra[o + 1] = g.clamp(0.0, 255.0) as u8;
            bgra[o + 2] = r.clamp(0.0, 255.0) as u8;
            bgra[o + 3] = 255;
        }
    }
    Image { w, h, bgra }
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
            None,
            "0.1.5",
            Instant::now(),
        );
        assert!(p.weather.empty);
        assert_eq!(p.music.title, "未在播放");
    }

    #[test]
    fn kinds_have_descriptions() {
        for k in [
            CardKind::Performance,
            CardKind::Disks,
            CardKind::Clock,
            CardKind::Weather,
            CardKind::NetRate,
            CardKind::Pomodoro,
            CardKind::Music,
            CardKind::Calendar,
            CardKind::Todo,
        ] {
            assert!(!kind_desc(&k).is_empty());
        }
    }
}
