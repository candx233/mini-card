//! 卡片预览：把真实数据按卡片类型画成 240×120 / 240×180 / 240×300。
//!
//! desk 的大卡与 library 的小卡共用这一份渲染，区别只有目标尺寸/缩放；
//! 不再每处写死“32% / 61% / 18%”。

use std::time::Instant;

use minicard_cards::calendar::paint_body as calendar_paint;
use minicard_cards::calendar::Tokens as CalendarTokens;
use minicard_cards::clock::paint_body as clock_paint;
use minicard_cards::clock::Tokens as ClockTokens;
use minicard_cards::disks::paint_body as disks_paint;
use minicard_cards::disks::Tokens as DiskTokens;
use minicard_cards::music::paint_body as music_paint;
use minicard_cards::music::Tokens as MusicTokens;
use minicard_cards::net::paint_body as net_paint;
use minicard_cards::net::Tokens as NetTokens;
use minicard_cards::perf::paint_body as perf_paint;
use minicard_cards::perf::Row as PerfRow;
use minicard_cards::perf::Tokens as PerfTokens;
use minicard_cards::pomo::paint_body as pomo_paint;
use minicard_cards::pomo::Tokens as PomoTokens;
use minicard_cards::todo::paint_body as todo_paint;
use minicard_cards::todo::Tokens as TodoTokens;
use minicard_cards::weather::paint_body as weather_paint;
use minicard_cards::weather::Tokens as WeatherTokens;
use minicard_core::config::CardKind;
use minicard_draw::color::Palette;
use minicard_draw::gradient::{Grad, Linear, Stop};
use minicard_draw::image;
use minicard_draw::text::TextEngine;
use minicard_shell::gfx::Gfx;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::core::Result;

use crate::data::PreviewData;

fn d(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

/// 卡片底色：深蓝灰 + accent 低透明斜向光。取不到壁纸时的中性材质。
fn card_bg(g: &Gfx, x: f32, y: f32, w: f32, h: f32, accent: (u8, u8, u8)) -> Result<()> {
    g.set_color(minicard_draw::color::srgb8(30, 37, 48))?;
    g.fill_round(d(x, y, w, h), 16.0)?;
    // 强调色斜向微光：左上偏 accent 8%，右下压暗。
    let grad = Grad::Linear(Linear {
        x0: x,
        y0: y,
        x1: x + w,
        y1: y + h,
    });
    let stops = [
        Stop {
            pos: 0.0,
            color: minicard_draw::color::srgb8(
                (30.0 + accent.0 as f32 * 0.10) as u8,
                (37.0 + accent.1 as f32 * 0.10) as u8,
                (48.0 + accent.2 as f32 * 0.10) as u8,
            ),
        },
        Stop {
            pos: 1.0,
            color: minicard_draw::color::srgb8(22, 28, 38),
        },
    ];
    minicard_draw::gradient::fill_round(g, d(x, y, w, h), 16.0, &grad, &stops)?;
    // 内沿高光，去掉外圈硬深边。
    g.set_color(crate::theme::color_a((255, 255, 255), 0.16))?;
    g.stroke_round(d(x + 0.5, y + 0.5, w - 1.0, h - 1.0), 15.5, 1.0)
}

fn palette(glass: f32) -> Palette {
    Palette::new(glass, false)
}

/// 画一张卡（含底色）到 (x,y,w,h)。`kind` 决定 body；`data` 提供真实快照。
#[allow(clippy::too_many_arguments)]
pub fn paint_card(
    g: &Gfx,
    te: &TextEngine,
    kind: &CardKind,
    data: &PreviewData,
    card: Option<&crate::data::CardView>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    scale: f32,
    glass: f32,
    accent: (u8, u8, u8),
) -> Result<()> {
    g.push_clip_round(d(x, y, w, h), 16.0)?;
    if let Some(wall) = data.wallpaper.as_ref() {
        // 卡体也是玻璃：先铺壁纸切片，再压一层深色纱。
        let _ = crate::imgcache::draw_cover(g, wall, d(x, y, w, h), 16.0);
        crate::theme::fill_a(g, d(x, y, w, h), 16.0, (18, 24, 34), 0.66)?;
        crate::theme::inner_highlight(g, d(x, y, w, h), 16.0)?;
    } else {
        card_bg(g, x, y, w, h, accent)?;
    }
    // 卡片 body 在 0,0 的局部坐标里画；按目标尺寸缩放/平移到卡位。
    let lw = w / scale.max(0.01);
    let lh = h / scale.max(0.01);
    g.set_anim_transform((0.0, 0.0), scale, 0.0, (x, y));
    let pal = palette(glass);
    let now = data.now;
    match kind {
        CardKind::Performance => {
            let t = PerfTokens::perf(lw, lh);
            let rows: Vec<PerfRow> = data
                .perf
                .iter()
                .enumerate()
                .filter(|(i, _)| *i == 0 || *i == 1 || card.map(|c| c.show_gpu).unwrap_or(true))
                .map(|(_, m)| PerfRow {
                    label: m.label.clone(),
                    text: m.text.clone(),
                    pct: m.pct,
                })
                .collect();
            perf_paint(g, te, &pal, &t, &rows, None, false)?;
        }
        CardKind::Disks => {
            let t = DiskTokens::disks(lw, lh, data.disks.len().max(1));
            let disks: Vec<minicard_cards::disks::Disk> = data
                .disks
                .iter()
                .map(|d| minicard_cards::disks::Disk {
                    name: d.name.clone(),
                    used: d.used,
                    total: d.total,
                })
                .collect();
            disks_paint(
                g,
                te,
                &pal,
                &t,
                &disks,
                None,
                card.map(|c| c.warn90).unwrap_or(true),
                false,
            )?;
        }
        CardKind::Clock => {
            let t = ClockTokens::clock(lw, lh);
            clock_paint(
                g,
                te,
                &pal,
                &t,
                &data.clock.clock(),
                &data.clock.date_text,
                &data.clock.lunar_text,
                now,
                None,
            )?;
        }
        CardKind::Weather => {
            let t = WeatherTokens::weather(lw, lh);
            weather_paint(g, te, &pal, &t, &data.weather, None)?;
        }
        CardKind::NetRate => {
            let t = NetTokens::net(lw, lh, 0.9, 0.2);
            let st = minicard_cards::net::NetState::new(data.net.1, data.net.0, Instant::now());
            net_paint(g, te, &pal, &t, &st, Instant::now(), None)?;
        }
        CardKind::Pomodoro => {
            let t = PomoTokens::pomo(lw, lh);
            pomo_paint(g, te, &pal, &t, &data.pomo, Instant::now(), None)?;
        }
        CardKind::Music => {
            let t = MusicTokens::music(lw, lh);
            let cover = data
                .cover
                .as_ref()
                .and_then(|img| image::bitmap(g, img).ok());
            music_paint(
                g,
                te,
                &pal,
                &t,
                &data.music,
                None,
                cover.as_ref(),
                None,
            )?;
        }
        CardKind::Calendar => {
            let t = CalendarTokens::cal(lw, lh);
            calendar_paint(g, te, &pal, &t, &data.calendar, None)?;
        }
        CardKind::Todo => {
            let t = TodoTokens::todo(lw, lh);
            todo_paint(g, te, &pal, &t, &data.todo, Instant::now(), None)?;
        }
        CardKind::Notify => {
            // 通知卡 S1 先给空态，不伪造通知；S2 视觉单独做。
            let t = TodoTokens::todo(lw, lh);
            let items = [
                minicard_cards::todo::Item::new("通知融合未启用", true),
                minicard_cards::todo::Item::new("设置页打开通知后在此展示", false),
            ];
            todo_paint(g, te, &pal, &t, &items, Instant::now(), None)?;
        }
    }
    g.reset_transform();
    g.pop_clip_round();
    Ok(())
}

/// 把卡按 `max_scale` 缩放到 `box_w×box_h` 内并居中；返回 (x,y,w,h,scale)。
pub fn fit(
    card: &crate::data::CardView,
    box_x: f32,
    box_y: f32,
    box_w: f32,
    box_h: f32,
    max_scale: f32,
) -> (f32, f32, f32, f32, f32) {
    let cw = card.size[0].max(1.0);
    let ch = card.size[1].max(1.0);
    let s = max_scale
        .min(box_w / cw)
        .min(box_h / ch)
        .clamp(0.2, 2.5);
    let w = cw * s;
    let h = ch * s;
    (box_x + (box_w - w) * 0.5, box_y + (box_h - h) * 0.5, w, h, s)
}
