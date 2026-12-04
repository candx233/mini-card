//! 卡片预览：把**桌面卡片本身**按比例画进主界面。
//!
//! desk 的大卡与 library 的小卡共用这一份渲染，区别只有目标尺寸/缩放。
//!
//! 关键点（2026-12-04 用户反馈「预览好像还不是接的桌面的卡片」）：
//! 之前预览自己铺「整张壁纸 + 一层深色纱 + 固定 16px 圆角」，和桌面卡的材质无关；
//! 现在底图直接由外壳用 `PreviewData::prepare_glass()` 按**卡片在桌面上的真实位置**
//! 从壁纸切片并按同一档 `glass_blur` 糊好，再交给各卡 `paint_body` 的 `glass` 参数——
//! 与 `minicard-bin --live` 画桌面卡走的是同一条「壁纸切片 → 白纱 → 描边 → 内容」路径。
//! 预览只做「缩放 + 平移到目标矩形」，不再伪造卡面。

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

/// 取不到壁纸切片时的中性底：深蓝灰 + accent 低透明斜向光。
/// **只在玻璃底图缺失时用**；有壁纸时卡面由真玻璃负责，不再画这一层。
fn fallback_bg(
    g: &Gfx,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    accent: (u8, u8, u8),
) -> Result<()> {
    g.set_color(minicard_draw::color::srgb8(30, 37, 48))?;
    g.fill_round(d(x, y, w, h), radius)?;
    let mut a = minicard_draw::color::srgb8(accent.0, accent.1, accent.2);
    a.a = 0.10;
    g.set_color(a)?;
    g.fill_round(d(x, y, w, h), radius)?;
    Ok(())
}

/// 与桌面卡同源的主题色：玻璃厚度、明暗主题、强调色。
fn palette(glass: f32, dark: bool, accent: (u8, u8, u8)) -> Palette {
    Palette::new(glass, false)
        .with_theme(dark)
        .with_accent([accent.0, accent.1, accent.2], dark)
}

/// 画一张卡（含真玻璃底）到 (x,y,w,h)。`kind` 决定 body；`data` 提供真实快照。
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
    dark: bool,
) -> Result<()> {
    let scale = scale.max(0.01);
    let radius = (16.0 * scale).min(28.0);
    // 卡片逻辑尺寸：桌面卡的 Tokens 就是按这个尺寸算的，预览只叠一个缩放。
    let lw = w / scale;
    let lh = h / scale;
    let glass_pair = card.and_then(|c| data.glass_for(c));
    g.push_clip_round(d(x, y, w, h), radius)?;
    if glass_pair.is_none() {
        // 没有壁纸切片（或还没准备）：给一块中性底，别让卡面变成透明浮框。
        fallback_bg(g, x, y, w, h, radius, accent)?;
    }
    g.set_anim_transform((0.0, 0.0), scale, 0.0, (x, y));
    let pal = palette(glass, dark, accent);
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
            perf_paint(g, te, &pal, &t, &rows, glass_pair, false)?;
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
                glass_pair,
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
                glass_pair,
            )?;
        }
        CardKind::Weather => {
            let t = WeatherTokens::weather(lw, lh);
            weather_paint(g, te, &pal, &t, &data.weather, glass_pair)?;
        }
        CardKind::NetRate => {
            let t = NetTokens::net(lw, lh, 0.9, 0.2);
            let st = minicard_cards::net::NetState::new(data.net.1, data.net.0, Instant::now());
            net_paint(g, te, &pal, &t, &st, Instant::now(), glass_pair)?;
        }
        CardKind::Pomodoro => {
            let t = PomoTokens::pomo(lw, lh);
            pomo_paint(g, te, &pal, &t, &data.pomo, Instant::now(), glass_pair)?;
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
                glass_pair,
                cover.as_ref(),
                None,
            )?;
        }
        CardKind::Calendar => {
            let t = CalendarTokens::cal(lw, lh);
            calendar_paint(g, te, &pal, &t, &data.calendar, glass_pair)?;
        }
        CardKind::Todo => {
            let t = TodoTokens::todo(lw, lh);
            todo_paint(g, te, &pal, &t, &data.todo, Instant::now(), glass_pair)?;
        }
        CardKind::Notify => {
            // 通知卡 S1 先给空态，不伪造通知；S2 视觉单独做。
            let t = TodoTokens::todo(lw, lh);
            let items = [
                minicard_cards::todo::Item::new("通知融合未启用", true),
                minicard_cards::todo::Item::new("设置页打开通知后在此展示", false),
            ];
            todo_paint(g, te, &pal, &t, &items, Instant::now(), glass_pair)?;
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
