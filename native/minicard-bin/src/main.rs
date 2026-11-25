//! 自绘卡进程（0.1.2 只接性能卡；其余 8 张按 `docs/TODO-012-renderer.md` C–E 段逐张接）。
//!
//! 与 M0 spike 的区别：不再自带采样与绘制实现 —— 数据来自 `minicard_core`（和 Tauri 主界面
//! 共用同一份 config/采样），绘制来自 `minicard_draw` / `minicard_cards`，窗口与合成来自
//! `minicard_shell`。这个 crate 只负责「参数 → 窗口 → 帧循环 → 收尾」。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod anim;
mod guide;
mod appwin;
mod display;
mod drop;
mod icon;
mod menu;
mod winevent;
mod live;
mod probe;

use std::path::PathBuf;
use std::time::Instant;

use windows::core::{w, Result};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::Graphics::Gdi::{HBRUSH, ValidateRect};
use windows::Win32::Media::timeBeginPeriod;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, GetDpiForWindow, SetProcessDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use anim::Tween;
use minicard_cards::perf::{self, Row, Tokens};
use minicard_core::data::{spawn_sampler, SharedSnap};
use minicard_draw::color::Palette;
use minicard_draw::glass::{self, Wall};
use minicard_draw::text::TextEngine;
use minicard_shell::desktop;
use minicard_shell::mem;
use minicard_shell::{gfx, mlog};

const TIMER_TICK: usize = 1;

struct Args {
    x: i32,
    y: i32,
    w: f32,
    h: f32,
    /// 是否显式给了 `--w` / `--h`：日历探针没给时按卡片固定尺寸 240×180 建窗
    w_set: bool,
    h_set: bool,
    /// 超采样倍率（**仅 --probe + --no-glass 的离屏取证用**）：按 ss× 像素渲染，
    /// swapchain/dump 也是 ss×，由外部脚本盒式降采样回 1× 再比对。
    ss: u32,
    font: PathBuf,
    glass: f32,
    blur: f32,
    no_glass: bool,
    exit_after: Option<u64>,
    wall_raw: Option<PathBuf>,
    wall_w: u32,
    wall_h: u32,
    mon: (f32, f32),
    dump: Option<PathBuf>,
    dump_seq: Option<PathBuf>,
    debug_alpha: bool,
    freeze: Option<(f32, f32, Option<f32>)>,
    snap_text: bool,
    animate: bool,
    desktop_layer: bool,
    viewer: Option<(i32, i32, i32, i32)>,
    probe: Option<String>,
    /// `--probe activate-app` 用：应用名 / AUMID（E2E 验收钩子，只做一次窗口激活）
    app: Option<String>,
    aumid: Option<String>,
    /// `--probe notify-activation` 用：通知 id（只查系统通知库，不执行激活）
    id: Option<u32>,
    /// `--probe window-content` 用：要量内容的窗口句柄
    hwnd: Option<isize>,
    /// `--probe activate-app` 用：激活后保持进程存活 N ms（父进程要在存活期间断言前台窗口）
    hold_ms: u64,
    cover: Option<PathBuf>,
    debug_layout: bool,
    roll_ms: u64,
    pomo_remain: u64,
    gamma: f32,
    contrast: f32,
    rmode: u8,
    /// probe 用：按浅色主题出图（验浅色字色/描边；live 走 config 的 theme）
    theme_light: bool,
    live: bool,
    live_topmost: bool,
    emb_off: f32,
    emb_a: f32,
    text_dx: f32,
    text_dy: f32,
    /// 探针玻璃材质：`glass`（默认，0.1.5 口径）/ `liquid`（液态通透）/ `frost`（厚玻璃）
    material: String,
    /// 厚玻璃透光（%）
    frost_tint: u8,
}

impl Args {
    fn parse() -> Self {
        let mut a = Self {
            x: 300,
            y: 300,
            w: 240.0,
            h: 120.0,
            w_set: false,
            h_set: false,
            ss: 1,
            font: PathBuf::from(r"..\assets\fonts\MiSans-Regular.ttf"),
            glass: 30.0,
            blur: 30.0,
            no_glass: false,
            exit_after: None,
            wall_raw: None,
            wall_w: 0,
            wall_h: 0,
            mon: (1920.0, 1080.0),
            dump: None,
            dump_seq: None,
            debug_alpha: false,
            freeze: None,
            snap_text: false,
            animate: false,
            desktop_layer: false,
            viewer: None,
            probe: None,
            app: None,
            aumid: None,
            id: None,
            hwnd: None,
            hold_ms: 0,
            cover: None,
            debug_layout: false,
            roll_ms: 120,
            pomo_remain: 0,
            gamma: 0.0,
            contrast: 0.0,
            rmode: 0,
            theme_light: false,
            live: false,
            live_topmost: false,
            emb_off: 0.0,
            emb_a: 0.0,
            text_dx: 0.0,
            text_dy: 0.0,
            material: "glass".into(),
            frost_tint: 8,
            // (duplicate gamma/contrast removed)
        };
        let argv: Vec<String> = std::env::args().skip(1).collect();
        let mut i = 0;
        while i < argv.len() {
            let next = |i: &mut usize| -> String {
                *i += 1;
                argv.get(*i).cloned().unwrap_or_default()
            };
            match argv[i].as_str() {
                "--x" => a.x = next(&mut i).parse().unwrap_or(a.x),
                "--y" => a.y = next(&mut i).parse().unwrap_or(a.y),
                "--w" => {
                    a.w = next(&mut i).parse().unwrap_or(a.w);
                    a.w_set = true;
                }
                "--h" => {
                    a.h = next(&mut i).parse().unwrap_or(a.h);
                    a.h_set = true;
                }
                "--ss" => a.ss = next(&mut i).parse().unwrap_or(1).max(1).min(4),
                "--font" => a.font = PathBuf::from(next(&mut i)),
                "--glass" => a.glass = next(&mut i).parse().unwrap_or(a.glass),
                "--blur" => a.blur = next(&mut i).parse().unwrap_or(a.blur),
                "--no-glass" => a.no_glass = true,
                "--exit-after" => a.exit_after = next(&mut i).parse().ok(),
                "--wall-raw" => a.wall_raw = Some(PathBuf::from(next(&mut i))),
                "--wall-w" => a.wall_w = next(&mut i).parse().unwrap_or(0),
                "--wall-h" => a.wall_h = next(&mut i).parse().unwrap_or(0),
                "--mon" => {
                    let s = next(&mut i);
                    let mut it = s.split(['x', ',']).filter_map(|v| v.parse::<f32>().ok());
                    if let (Some(w), Some(h)) = (it.next(), it.next()) {
                        a.mon = (w, h);
                    }
                }
                "--dump" => a.dump = Some(PathBuf::from(next(&mut i))),
                "--dump-seq" => a.dump_seq = Some(PathBuf::from(next(&mut i))),
                "--debug-alpha" => a.debug_alpha = true,
                "--snap-text" => a.snap_text = true,
                "--animate" => a.animate = true,
                "--desktop" => a.desktop_layer = true,
                "--probe" => a.probe = Some(next(&mut i)),
                "--app" => a.app = Some(next(&mut i)),
                "--aumid" => a.aumid = Some(next(&mut i)),
                "--id" => a.id = next(&mut i).parse().ok(),
                "--hwnd" => {
                    let s = next(&mut i);
                    a.hwnd = s.parse::<isize>().ok().or_else(|| {
                        isize::from_str_radix(s.trim_start_matches("0x").trim_start_matches("0X"), 16)
                            .ok()
                    });
                }
                "--hold-ms" => a.hold_ms = next(&mut i).parse().unwrap_or(0),
                "--cover" => a.cover = Some(PathBuf::from(next(&mut i))),
                "--debug-layout" => a.debug_layout = true,
                "--roll-ms" => a.roll_ms = next(&mut i).parse().unwrap_or(120),
                "--pomo-remain" => a.pomo_remain = next(&mut i).parse().unwrap_or(0),
                "--gamma" => a.gamma = next(&mut i).parse().unwrap_or(0.0),
                "--contrast" => a.contrast = next(&mut i).parse().unwrap_or(0.0),
                "--live" => a.live = true,
                "--live-topmost" => a.live_topmost = true,
                "--rmode" => a.rmode = next(&mut i).parse().unwrap_or(0),
                "--theme-light" => a.theme_light = true,
                "--embolden-off" => a.emb_off = next(&mut i).parse().unwrap_or(0.0),
                "--embolden-a" => a.emb_a = next(&mut i).parse().unwrap_or(0.0),
                "--text-dx" => a.text_dx = next(&mut i).parse().unwrap_or(0.0),
                "--text-dy" => a.text_dy = next(&mut i).parse().unwrap_or(0.0),
                "--material" => a.material = next(&mut i),
                "--frost-tint" => a.frost_tint = next(&mut i).parse().unwrap_or(a.frost_tint),
                "--viewer" => {
                    let s = next(&mut i);
                    let mut it = s.split([',', 'x']).filter_map(|v| v.parse::<i32>().ok());
                    if let (Some(x), Some(y), Some(w), Some(h)) =
                        (it.next(), it.next(), it.next(), it.next())
                    {
                        a.viewer = Some((x, y, w, h));
                    }
                }
                "--freeze" => {
                    let s = next(&mut i);
                    let v: Vec<Option<f32>> = s
                        .split(',')
                        .map(|p| {
                            let p = p.trim();
                            if p == "-" || p == "none" {
                                None
                            } else {
                                p.parse::<f32>().ok()
                            }
                        })
                        .collect();
                    let get = |i: usize| v.get(i).copied().flatten();
                    a.freeze = Some((get(0).unwrap_or(0.0), get(1).unwrap_or(0.0), get(2)));
                }
                other => mlog!("未知参数 {other}"),
            }
            i += 1;
        }
        a
    }
}

struct App {
    gfx: gfx::Gfx,
    te: TextEngine,
    pal: Palette,
    tokens: Tokens,
    glass_bmp: Option<ID2D1Bitmap1>,
    glass_rect: D2D_RECT_F,
    /// 采样快照（core 的 1s 线程在写，这里只读）
    snap: SharedSnap,
    t0: Instant,
    first_frame: bool,
    exit_after: Option<u64>,
    frames: u32,
    freeze: Option<(f32, f32, Option<f32>)>,
    animate: bool,
    tweens: Vec<Option<Tween>>,
    last_frame: Option<Instant>,
    frame_dt: Vec<f32>,
    frame_draw_us: Vec<f32>,
    snap_text: bool,
    probe: Option<String>,
    cover: Option<PathBuf>,
    debug_layout: bool,
    roll_ms: u64,
    pomo_remain: u64,
}

impl App {
    fn rows(&self) -> Vec<Row> {
        if self.animate {
            let t = self.t0.elapsed().as_secs_f32();
            let tau = std::f32::consts::TAU;
            let c = 50.0 + 45.0 * (t * tau / 3.0).sin();
            let r = 45.0 + 35.0 * (t * tau / 5.0).sin();
            let g = 50.0 + 40.0 * (t * tau / 2.3).sin();
            return vec![
                Row { label: "CPU".into(), text: format!("{c:.0}%"), pct: Some(c) },
                Row { label: "RAM".into(), text: format!("{r:.0}%"), pct: Some(r) },
                Row { label: "GPU".into(), text: format!("{g:.0}%"), pct: Some(g) },
            ];
        }
        if let Some((c, r, g)) = self.freeze {
            let mut out = vec![
                Row { label: "CPU".into(), text: format!("{c:.0}%"), pct: Some(c) },
                Row { label: "RAM".into(), text: format!("{r:.0}%"), pct: Some(r) },
            ];
            out.push(match g {
                Some(v) => Row { label: "GPU".into(), text: format!("{v:.0}%"), pct: Some(v) },
                None => Row { label: "GPU".into(), text: "未检测到".into(), pct: None },
            });
            return out;
        }
        let s = self.snap.read().map(|g| g.clone()).unwrap_or_default();
        let cpu = s.cpu.round();
        let ram = if s.mem_total > 0 {
            (s.mem_used as f64 / s.mem_total as f64 * 100.0).round()
        } else {
            0.0
        };
        let mut out = vec![
            Row { label: "CPU".into(), text: format!("{cpu:.0}%"), pct: Some(cpu) },
            Row { label: "RAM".into(), text: format!("{ram:.0}%"), pct: Some(ram as f32) },
        ];
        out.push(match s.gpus.first() {
            Some(g) => Row {
                label: "GPU".into(),
                text: format!("{:.0}%", g.usage.round()),
                pct: Some(g.usage),
            },
            None => Row { label: "GPU".into(), text: "未检测到".into(), pct: None },
        });
        out
    }

    fn animating(&self) -> bool {
        // 连拍探针要按 60fps 跑满（否则帧循环停在等消息上、只出零星几帧）
        if matches!(self.probe.as_deref(), Some("motion") | Some("notify-motion")) {
            return true;
        }
        let now = Instant::now();
        self.tweens.iter().flatten().any(|t| t.live(now))
    }

    fn repaint(&mut self) {
        // 形状探针：只画测试图，不跑卡片视图
        if let Some(name) = self.probe.clone() {
            // 通知卡 × hover 取证：MC_NOTIFY_HOVER="x,y" 注入卡内逻辑坐标的鼠标位置。
            // 只在通知探针生效，不影响 live 路径与其它探针。
            if matches!(name.as_str(), "notify" | "notify-motion") {
                if let Ok(p) = std::env::var("MC_NOTIFY_HOVER") {
                    let mut it = p.split(',');
                    if let (Some(x), Some(y)) = (
                        it.next().and_then(|s| s.trim().parse::<f32>().ok()),
                        it.next().and_then(|s| s.trim().parse::<f32>().ok()),
                    ) {
                        self.gfx.hover = Some((x, y));
                    }
                }
            }
            if name == "shapes" || name == "shapes2" || name == "text" || name == "image"
                || name == "motion" || name == "disks" || name == "clock"
                || name == "clock-roll" || name == "net" || name == "pomo" || name == "todo" || name == "weather" || name == "music" || name == "music-flip" || name == "calendar" || name == "dock" || name == "cal-flip" || name == "menu" || name == "menu-hover" || name == "notify" || name == "notify-live" || name == "notify-motion"
            {
                let r = match name.as_str() {
                    "shapes" => probe::shapes(&self.gfx, &self.te, self.tokens.w, self.tokens.h),
                    "shapes2" => probe::shapes2(&self.gfx, &self.te, self.tokens.w, self.tokens.h),
                    "image" => match &self.cover {
                        Some(p) => probe::image_sheet(&self.gfx, p),
                        None => {
                            mlog!("--probe image 需要 --cover <文件>");
                            Ok(())
                        }
                    },
                    "calendar" => probe::calendar_sheet(
                        &self.gfx,
                        &self.te,
                        &self.pal,
                        self.debug_layout,
                        self.tokens.w,
                        self.tokens.h,
                        self.glass_bmp.as_ref().map(|b| (b, self.glass_rect)),
                    ),
                    "music" => probe::music_sheet(
                        &self.gfx,
                        &self.te,
                        &self.pal,
                        self.debug_layout,
                        self.glass_bmp.as_ref().map(|b| (b, self.glass_rect)),
                    ),
                    "music-flip" => probe::music_flip(&self.gfx, &self.te, &self.pal, self.roll_ms),
                    "dock" => probe::dock_sheet(&self.gfx, &self.te, &self.pal),
                    "menu" => probe::menu_sheet(&self.gfx, &self.te, &self.pal, None),
                    "menu-hover" => probe::menu_sheet(&self.gfx, &self.te, &self.pal, Some(1)),
                    "cal-flip" => probe::cal_flip(&self.gfx, &self.te, &self.pal, self.roll_ms),
                    "weather" => probe::weather_sheet(
                        &self.gfx,
                        &self.te,
                        &self.pal,
                        self.debug_layout,
                        self.tokens.w,
                        self.tokens.h,
                        self.glass_bmp.as_ref().map(|b| (b, self.glass_rect)),
                    ),
                    "todo" => probe::todo_sheet(
                        &self.gfx,
                        &self.te,
                        &self.pal,
                        self.debug_layout,
                        self.glass_bmp.as_ref().map(|b| (b, self.glass_rect)),
                    ),
                    "pomo" => probe::pomo_sheet(
                        &self.gfx,
                        &self.te,
                        &self.pal,
                        self.debug_layout,
                        self.pomo_remain,
                        self.glass_bmp.as_ref().map(|b| (b, self.glass_rect)),
                    ),
                    "net" => probe::net_sheet(
                        &self.gfx,
                        &self.te,
                        &self.pal,
                        self.debug_layout,
                        self.glass_bmp.as_ref().map(|b| (b, self.glass_rect)),
                    ),
                    "clock-roll" => probe::clock_roll(&self.gfx, &self.te, &self.pal, self.roll_ms),
                    "clock" => probe::clock_sheet(
                        &self.gfx,
                        &self.te,
                        &self.pal,
                        self.debug_layout,
                        self.glass_bmp.as_ref().map(|b| (b, self.glass_rect)),
                    ),
                    "disks" => probe::disks_sheet(
                        &self.gfx,
                        &self.te,
                        &self.pal,
                        self.debug_layout,
                        self.glass_bmp.as_ref().map(|b| (b, self.glass_rect)),
                    ),
                    "notify" => probe::notify_sheet(
                        &self.gfx,
                        &self.te,
                        &self.pal,
                        self.debug_layout,
                        self.tokens.w,
                        self.tokens.h,
                        self.glass_bmp.as_ref().map(|b| (b, self.glass_rect)),
                    ),
                    "notify-live" => probe::notify_live_sheet(
                        &self.gfx,
                        &self.te,
                        &self.pal,
                        self.debug_layout,
                        self.tokens.w,
                        self.tokens.h,
                    ),
                    "notify-motion" => probe::notify_motion_sheet(
                        &self.gfx,
                        &self.te,
                        &self.pal,
                        self.frames,
                        self.tokens.w,
                        self.tokens.h,
                    ),
                    "motion" => probe::motion(
                        &self.gfx,
                        &self.te,
                        self.cover.as_deref(),
                        self.frames,
                    ),
                    _ => probe::text_sheet(&self.gfx, &self.te, self.tokens.w, self.tokens.h),
                };
                if let Err(e) = r {
                    mlog!("探针 paint 失败: {e:?}");
                }
                self.frames += 1;
                if !self.first_frame {
                    self.first_frame = true;
                    mlog!("探针 {} 首帧 {:.1} ms", name, self.t0.elapsed().as_secs_f64() * 1000.0);
                }
                return;
            }
        }
        let mut rows = self.rows();
        let now = Instant::now();
        for (i, row) in rows.iter_mut().enumerate() {
            let tgt = match row.pct {
                Some(v) => v,
                None => continue,
            };
            if self.tweens.len() <= i {
                self.tweens.push(None);
            }
            let slot = self.tweens.get_mut(i).unwrap();
            match slot {
                None => *slot = Some(Tween::new(tgt, tgt, now)),
                Some(tw) => {
                    if (tw.to - tgt).abs() > 0.001 {
                        let from = tw.value(now);
                        *tw = Tween::new(from, tgt, now);
                    }
                    row.pct = Some(tw.value(now));
                }
            }
        }
        let glass = self.glass_bmp.as_ref().map(|b| (b, self.glass_rect));
        if let Err(e) = perf::paint(
            &self.gfx,
            &self.te,
            &self.pal,
            &self.tokens,
            &rows,
            glass,
            self.snap_text,
        ) {
            mlog!("paint 失败: {e:?}");
            return;
        }
        self.frames += 1;
        if !self.first_frame {
            self.first_frame = true;
            mlog!(
                "首帧上屏 {:.1} ms（进程启动→Present 返回），窗口 {}×{}，dpi {}",
                self.t0.elapsed().as_secs_f64() * 1000.0,
                self.tokens.w,
                self.tokens.h,
                self.gfx.dpi
            );
        }
    }

    fn frame_tick(&mut self) {
        let now = Instant::now();
        if let Some(prev) = self.last_frame {
            let dt = now.duration_since(prev).as_secs_f32() * 1000.0;
            if self.frame_dt.len() < 600 {
                self.frame_dt.push(dt);
            }
        }
        self.last_frame = Some(now);
        let t0 = Instant::now();
        self.repaint();
        let draw_ms = t0.elapsed().as_secs_f32() * 1000.0;
        if self.frame_draw_us.len() < 600 {
            self.frame_draw_us.push(draw_ms * 1000.0);
        }
        if self.frame_dt.len() == 300 {
            self.log_frame_stats("动效中");
        }
        if !self.animating() {
            self.last_frame = None;
            self.log_frame_stats("动效收尾");
        }
    }

    fn log_frame_stats(&mut self, tag: &str) {
        let mut dts = std::mem::take(&mut self.frame_dt);
        let mut draws = std::mem::take(&mut self.frame_draw_us);
        if dts.is_empty() {
            return;
        }
        dts.sort_by(|a, b| a.partial_cmp(b).unwrap());
        draws.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mean = dts.iter().sum::<f32>() / dts.len() as f32;
        let p = |v: &Vec<f32>, q: f32| v[((v.len() - 1) as f32 * q) as usize];
        let over = dts.iter().filter(|d| **d > 20.0).count();
        mlog!(
            "{tag}：{} 帧  间隔 均值 {:.2} ms / p95 {:.2} / max {:.2}（≈{:.1} fps，>20ms {} 帧）；帧内 CPU 绘制 p50 {:.3} ms / p95 {:.3} ms；Present 等待 {:.2} ms",
            dts.len(),
            mean,
            p(&dts, 0.95),
            dts[dts.len() - 1],
            1000.0 / mean,
            over,
            p(&draws, 0.50) / 1000.0,
            p(&draws, 0.95) / 1000.0,
            self.gfx.t_present.get()
        );
    }
}

/// 同目录下的三个字面（Regular/Medium/Semibold）——MiSans 私有字集时代的旧辅助函数。
/// 2026-11-19 全栈换系统字体后 live/probe 都不再调用，保留仅为兼容潜在的外部 probe 脚本。
#[allow(dead_code)]
pub fn font_set(font: &std::path::Path) -> Vec<std::path::PathBuf> {
    let dir = font.parent().unwrap_or(std::path::Path::new("."));
    let mut files: Vec<std::path::PathBuf> = ["MiSans-Regular.ttf", "MiSans-Medium.ttf", "MiSans-Semibold.ttf"]
        .iter()
        .map(|n| dir.join(n))
        .filter(|p| p.exists())
        .collect();
    if files.is_empty() {
        files.push(font.to_path_buf());
    }
    files
}

fn main() -> Result<()> {
    // Dock 点图标走 ShellExecuteW 起子进程，子进程**原样继承**本进程的环境变量
    // （ShellExecuteW 没有「带自定义 env」的入口）。从终端 / IDE 里启动 mini-card 时，
    // 壳里可能带着 `ELECTRON_RUN_AS_NODE=1`（VS Code、DSH 这类宿主用它把 Electron 当 node 跑），
    // 于是 Dock 点开的 Hermes / DeepSeek Harness 全退化成 node 模式：秒退、无窗口、日志零行，
    // 用户看到的就是「点了没反应」。启动器不该把宿主内部开关传给被启动的应用。
    // 取证脚本：docs/verify/verify_hermes_start.ps1
    std::env::remove_var("ELECTRON_RUN_AS_NODE");

    let t0 = Instant::now();
    minicard_shell::log::init(&std::env::temp_dir().join("minicard-native.log"));
    let mut args = Args::parse();
    // 日历探针没显式给尺寸时按卡片固定尺寸 240×180 建窗（Args 的全局默认 240×120 是给
    // 性能卡的）。`--probe calendar --ss 3` 这类不带 --w/--h 的复验命令要靠它才画得全；
    // `cal-flip` 同样按 240×180 画，一起兜住。
    if matches!(args.probe.as_deref(), Some("calendar") | Some("cal-flip"))
        && !args.w_set
        && !args.h_set
    {
        args.w = 240.0;
        args.h = 180.0;
    }

    // 小字补墨：只在超采样时开（1× 原生不掉墨，不用补）。见 text.rs 的实测表。
    // MC_SMALL_EMBOLD=0/1 可强制关/开（A/B 用）。
    let ss_now = if args.live { live::ss_factor() } else { args.ss.max(1) };
    let embold = match std::env::var("MC_SMALL_EMBOLD").ok().as_deref() {
        Some("0") => false,
        Some("1") => true,
        _ => ss_now > 1,
    };
    minicard_draw::text::set_small_embold(embold);

    // 验收钩子：只跑一次「激活已在运行的应用」，不建窗口、不画卡（E2E 断言用）
    if args.probe.as_deref() == Some("activate-app") {
        let app = args.app.clone().unwrap_or_default();
        let aumid = args.aumid.clone().unwrap_or_default();
        let ok = appwin::activate_app(&app, &aumid);
        mlog!("probe activate-app: app={app} aumid={aumid} ok={ok}");
        if args.hold_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(args.hold_ms));
        }
        std::process::exit(if ok { 0 } else { 3 });
    }

    // 验收钩子：跑一次 Dock 点击的**同一个**动作（`appwin::click`），不建窗口、不画卡。
    // 用来复现「点开的应用秒退」这类**环境变量继承**问题：探针进程的环境 =
    // 被点开应用继承到的环境，所以这里是唯一能在不点鼠标的情况下复刻现场的地方。
    // 取证脚本：docs/verify/verify_hermes_start.ps1
    if args.probe.as_deref() == Some("click-app") {
        let app = args.app.clone().unwrap_or_default();
        let r = appwin::click(&app, "");
        mlog!("probe click-app: app={app} -> {r}");
        if args.hold_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(args.hold_ms));
        }
        std::process::exit(if r.starts_with("launch-failed") { 3 } else { 0 });
    }

    // 验收钩子：只查「这条通知点开会做什么」，不执行激活、不打印 URI（隐私）
    if args.probe.as_deref() == Some("notify-activation") {        let id = args.id.unwrap_or(0);
        match minicard_core::notify_launch::for_notification(id) {
            Some(a) => {
                mlog!(
                    "probe notify-activation: id={id} kind={:?} launch_chars={}",
                    a.kind,
                    a.launch.chars().count()
                );
                std::process::exit(0);
            }
            None => {
                mlog!("probe notify-activation: id={id} 没有可复刻的激活信息");
                std::process::exit(3);
            }
        }
    }

    // 验收钩子：量一个窗口「有没有内容」（PrintWindow 采样颜色种数；空壳窗实测 = 1）
    if args.probe.as_deref() == Some("window-content") {
        let hwnd = args.hwnd.unwrap_or(0);
        match appwin::probe_content(hwnd) {
            Some(ink) => {
                mlog!(
                    "probe window-content: hwnd={hwnd} ink_pct={ink} has_content={}",
                    ink >= 3
                );
                std::process::exit(if ink >= 3 { 0 } else { 3 });
            }
            None => {
                mlog!("probe window-content: hwnd={hwnd} 量不了（PrintWindow 失败/尺寸异常）");
                std::process::exit(4);
            }
        }
    }

    // 真数据接线模式：读 config.toml → 每张启用的卡一个窗口 → 共用采样线程
    if args.live {
        let _ = unsafe {
            windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
                windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            )
        };
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
        }
        return live::start(&args.font, args.blur, args.live_topmost, args.exit_after);
    }

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        mem::log("启动");

        let hinst = GetModuleHandleW(None)?;
        let cls = w!("MiniCardNative");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: cls,
            hbrBackground: HBRUSH::default(),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            mlog!("RegisterClassW 失败: {:?}", windows::core::Error::from_thread());
            return Err(windows::core::Error::from_thread());
        }

        let dpi_hint = GetDpiForSystem();
        let w_px = (args.w * dpi_hint as f32 / 96.0).round() as i32;
        let h_px = (args.h * dpi_hint as f32 / 96.0).round() as i32;
        let ex_style =
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        let hwnd = CreateWindowExW(
            ex_style,
            cls,
            w!("MiniCard · 自绘"),
            WS_POPUP,
            args.x,
            args.y,
            w_px,
            h_px,
            None,
            None,
            Some(hinst.into()),
            None,
        )?;

        let dpi = {
            let d = GetDpiForWindow(hwnd);
            if d == 0 {
                dpi_hint
            } else {
                d
            }
        } as f32;
        let w_px = (args.w * dpi / 96.0).round() as u32;
        let h_px = (args.h * dpi / 96.0).round() as u32;
        // 超采样：Gfx 内部按 ss× 建 swapchain + ss 倍基础变换，DComp 1/ss 缩放显示；
        // 逻辑坐标不变，玻璃/图片位图仍按 1× 素材（被 2× 采样后再缩回）。
        let ss = args.ss.max(1);
        SetWindowPos(
            hwnd,
            None,
            args.x,
            args.y,
            w_px as i32,
            h_px as i32,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )?;

        let tokens = Tokens::perf(args.w, args.h);
        // 裁剪半径必须跟「正在画的那张卡」一致，否则小卡（网络/番茄钟，半径 16）会被裁紧
        let clip_radius = match args.probe.as_deref() {
            Some("disks") => live::radius_of(minicard_core::config::CardKind::Disks, args.w, args.h),
            Some("clock") => live::radius_of(minicard_core::config::CardKind::Clock, args.w, args.h),
            Some("net") => live::radius_of(minicard_core::config::CardKind::NetRate, args.w, args.h),
            Some("pomo") => live::radius_of(minicard_core::config::CardKind::Pomodoro, args.w, args.h),
            Some("todo") => live::radius_of(minicard_core::config::CardKind::Todo, args.w, args.h),
            Some("weather") => live::radius_of(minicard_core::config::CardKind::Weather, args.w, args.h),
            Some("music") => live::radius_of(minicard_core::config::CardKind::Music, args.w, args.h),
            Some("calendar") => live::radius_of(minicard_core::config::CardKind::Calendar, args.w, args.h),
            Some("notify") => live::radius_of(minicard_core::config::CardKind::Notify, args.w, args.h),
            Some("notify-live") => live::radius_of(minicard_core::config::CardKind::Notify, args.w, args.h),
            Some("notify-motion") => live::radius_of(minicard_core::config::CardKind::Notify, args.w, args.h),
            Some("dock") => minicard_cards::dock::RADIUS,
            _ => tokens.radius,
        };
        let mut gfx = gfx::Gfx::new_scaled(hwnd, w_px, h_px, dpi, clip_radius, ss)?;
        if ss > 1 {
            mlog!(
                "超采样 ss={}：swapchain {}×{}（窗口 1×，DComp 1/{} 缩放）",
                ss,
                w_px * ss,
                h_px * ss,
                ss
            );
        }
        gfx.dump = args.dump.clone();
        gfx.embolden_off = args.emb_off;
        gfx.embolden_a = args.emb_a;
        gfx.text_dx = args.text_dx;
        gfx.text_dy = args.text_dy;
        if let Some(d) = &args.dump_seq {
            std::fs::create_dir_all(d).ok();
            gfx.dump_seq = Some(d.clone());
            gfx.dump_seq_left.set(400);
        }
        mem::log("D3D11+D2D+DComp 后");

        // 玻璃：窗口还没 show，此刻拿到的就是「窗口背后那块」
        let mut glass_bmp = None;
        let mut glass_rect = D2D_RECT_F::default();
        if !args.no_glass {
            let pad_px = ((args.blur * 3.0).max(60.0) * dpi / 96.0).round() as i32;
            // 取证钩子给了就必须读得到：静默回落到截屏会让矩阵量到「用户真实桌面」而日志照常，
            // 这种假证据比报错更贵（独立复审 V10 踩过）。
            let from_wall = args.wall_raw.as_ref().map(|p| {
                let bgra = std::fs::read(p).unwrap_or_else(|e| {
                    mlog!("--wall-raw 读取失败（{e}）：{}", p.display());
                    std::process::exit(2);
                });
                if args.wall_w == 0 || args.wall_h == 0 {
                    mlog!("--wall-raw 需要同时给 --wall-w/--wall-h");
                    std::process::exit(2);
                }
                if bgra.len() != (args.wall_w as usize) * (args.wall_h as usize) * 4 {
                    mlog!("--wall-raw 尺寸不符：{} 字节 != {}×{}×4", bgra.len(), args.wall_w, args.wall_h);
                    std::process::exit(2);
                }
                Wall { bgra, w: args.wall_w, h: args.wall_h }
            });
            let probe_mat = live::probe_mat(&args.material, args.frost_tint, args.theme_light, args.blur);
            let probe_spec = probe_mat.spec(dpi, clip_radius);
            let captured = match from_wall {
                Some(wall) => {
                    let t = Instant::now();
                    let cap = glass::render(
                        &wall,
                        args.mon,
                        (args.x as f32, args.y as f32),
                        (args.w as u32, args.h as u32),
                        pad_px as f32,
                        &probe_spec,
                    );
                    mlog!(
                        "壁纸切片 {}×{}（{}×{} → cover，显示器 {:?}，卡位 {},{})，含模糊 {:.1} ms",
                        cap.w,
                        cap.h,
                        wall.w,
                        wall.h,
                        args.mon,
                        args.x,
                        args.y,
                        t.elapsed().as_secs_f64() * 1000.0
                    );
                    Ok(cap)
                }
                None => glass::capture(
                    args.x - pad_px,
                    args.y - pad_px,
                    w_px as i32 + pad_px * 2,
                    h_px as i32 + pad_px * 2,
                )
                .map(|mut cap| {
                    let t = Instant::now();
                    // 截屏兜底：薄玻璃就只糊；厚玻璃把那块屏也当「壁纸」合成一遍
                    glass::blur(&mut cap, args.blur * dpi / 96.0);
                    mlog!(
                        "截屏 {}×{}，模糊 {:.1} ms",
                        cap.w,
                        cap.h,
                        t.elapsed().as_secs_f64() * 1000.0
                    );
                    cap
                }),
            };
            match captured {
                Ok(cap) => match gfx.bitmap_from_bgra(&cap.bgra, cap.w, cap.h) {
                    Ok(b) => {
                        let pad_dip = pad_px as f32 * 96.0 / dpi;
                        glass_rect = D2D_RECT_F {
                            left: -pad_dip,
                            top: -pad_dip,
                            right: args.w + pad_dip,
                            bottom: args.h + pad_dip,
                        };
                        glass_bmp = Some(b);
                    }
                    Err(e) => mlog!("玻璃位图创建失败: {e:?}"),
                },
                Err(e) => mlog!("截屏失败: {e:?}"),
            }
        }
        mem::log("玻璃准备后");

        // 2026-11-19 全栈换微软默认字体：走系统字体集（雅黑），自带系统回退、无缺字豆腐块
        let te = TextEngine::from_system("Microsoft YaHei")?;
        mlog!("字体 系统雅黑载入：ascent {:.4}em / descent {:.4}em / upem {}", te.ascent, te.descent, te.upem);
        mem::log("字体载入后");

        let animate_probe = args.probe.as_deref() == Some("motion");
        let mut app = Box::new(App {
            gfx,
            te,
            pal: {
                let dark = !args.theme_light;
                let p = Palette::new(
                    live::probe_mat(&args.material, args.frost_tint, args.theme_light, args.blur)
                        .veil_alpha(args.glass.clamp(0.0, 100.0) as u8),
                    args.debug_alpha,
                )
                .with_theme(dark);
                if args.material == "frost" {
                    p.frosted(dark)
                } else {
                    p
                }
            },
            tokens,
            glass_bmp,
            glass_rect,
            snap: spawn_sampler(),
            t0,
            first_frame: false,
            exit_after: args.exit_after.or(if args.dump.is_some() { Some(2500) } else { None }),
            frames: 0,
            freeze: args.freeze,
            animate: args.animate || animate_probe,
            tweens: Vec::new(),
            last_frame: None,
            frame_dt: Vec::new(),
            frame_draw_us: Vec::new(),
            snap_text: args.snap_text,
            probe: args.probe.clone(),
            cover: args.cover.clone(),
            debug_layout: args.debug_layout,
            roll_ms: args.roll_ms,
            pomo_remain: args.pomo_remain,
        });

    // 文字栅格化参数（只有显式给了 --gamma 才动，默认沿用系统）
    if args.gamma > 0.0 {
        // 实测结论（2026-10-31）：这条路上 SetTextRenderingParams **不改变输出**。
        // 引擎把 SetTextAntialiasMode 设成 GRAYSCALE 后参数被忽略；改成 DEFAULT 也没变化。
        // 保留开关只为将来换字体/换目标时能快速复验，别指望它调 AA。
        match app.te.rendering_params(args.gamma, args.contrast, args.rmode) {
            Ok(rp) => {
                let _ = app.gfx.d2d.SetTextRenderingParams(&rp);
            }
            Err(e) => crate::mlog!("文字参数设置失败: {e:?}"),
        }
    }

        app.repaint();

        let ptr = Box::into_raw(app);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);

        // 超采样时窗口内容由 DComp 缩回 1×，可以正常显示（真机 1× 对照就靠它）
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        if args.desktop_layer {
            match desktop::insert_above_desktop(hwnd) {
                Ok(anchor) => {
                    let (above, below) = desktop::neighbors(hwnd);
                    mlog!(
                        "已插到桌面锚点正上方：anchor={:?}，z 序上一窗=«{}» 下一窗=«{}»",
                        anchor.0,
                        above,
                        below
                    );
                }
                Err(e) => mlog!("插桌面层失败: {e:?}"),
            }
        }
        if let Some((vx, vy, vw, vh)) = args.viewer {
            match desktop::spawn_viewer(hwnd, vw, vh, vx, vy) {
                Ok(v) => mlog!("取证宿主窗 {:?} 已开", v.0),
                Err(e) => mlog!("宿主窗失败: {e:?}"),
            }
        }
        {
            let mut r = RECT::default();
            let _ = GetWindowRect(hwnd, &mut r);
            mlog!(
                "show 后窗口 rect = {},{},{},{}  visible={}",
                r.left,
                r.top,
                r.right,
                r.bottom,
                IsWindowVisible(hwnd).as_bool()
            );
        }
        SetTimer(Some(hwnd), TIMER_TICK, 1000, None);

        // 帧循环：静止期阻塞等消息（零成本），动效期自己按 60fps 节流
        let _ = timeBeginPeriod(1);
        let mut next_frame = Instant::now();
        let mut msg = MSG::default();
        'outer: loop {
            let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
            if p.is_null() {
                break;
            }
            let animating = (*p).animating();
            if !animating {
                if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            } else {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_QUIT {
                        break 'outer;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
                if p.is_null() {
                    break;
                }
                (*p).frame_tick();
                next_frame += std::time::Duration::from_micros(16_667);
                let now = Instant::now();
                if next_frame > now {
                    std::thread::sleep(next_frame - now);
                } else {
                    next_frame = now;
                }
            }
        }
    }
    Ok(())
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let app_ptr = || GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    match msg {
        WM_TIMER if wp.0 == TIMER_TICK => {
            let p = app_ptr();
            if !p.is_null() {
                let app = &mut *p;
                app.repaint();
                if let Some(ms) = app.exit_after {
                    if app.t0.elapsed().as_millis() as u64 >= ms {
                        mlog!("--exit-after 到点，退出（共 {} 帧）", app.frames);
                        let _ = DestroyWindow(hwnd);
                    }
                }
            }
            LRESULT(0)
        }
        WM_NCHITTEST => LRESULT(2), // HTCAPTION：整卡可拖动（磁吸在 F 段接）
        WM_RBUTTONDOWN => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => LRESULT(0),
        WM_PAINT => {
            let _ = ValidateRect(Some(hwnd), None);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let p = app_ptr();
            if !p.is_null() {
                drop(Box::from_raw(p));
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
