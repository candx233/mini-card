//! 卡片预览：把**桌面卡片本身**按比例画进主界面。
//!
//! desk 的大卡与 Dock 页预览共用这一份渲染，区别只有目标尺寸/缩放。
//!
//! 材质（2026-12-05 WUC 收口）：
//! 预览区（卡堆舞台 / Dock 舞台）在 D2D 里是**透明的洞**，
//! 露出主窗 WUC 合成根的背板 —— 也就是**窗口背后的当前桌面**（动态壁纸也实时），
//! 预览与 live 走同一份材质：`glass_blur` / `glass_thickness` 是外观页的新 0–100 档位，
//! 主窗背板把 `blur_sigma_dip(glass_blur)` 与 `frost_strength(glass_thickness)` 交给同一个 WUC
//! 合成器；卡片与 Dock 调色板的 `Palette::new` 传同一厚度档位。`paint_body` 的 `glass` 传 `None`，
//! 卡面就是「WUC 背板 + 白纱 + 描边 + 内容」，与 `minicard-bin --live` 的桌面卡/Dock/菜单
//! 同一条材质路径；主界面不解码壁纸、不切切片、不自己糊图。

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
use minicard_draw::image;
use minicard_draw::text::TextEngine;
use minicard_shell::gfx::Gfx;
use windows::core::Result;

use crate::data::PreviewData;
use crate::widgets::{card_palette, d};

/// Gate 7 预览液态表面槽位 key（与 Gfx 预览消费者 / 壳 PreviewLiquidHost 共用）。
/// 主界面卡堆：每个卡堆条目（data.desk_cards 下标）一个 key；Dock 页预览条一个 key。
pub const LIQUID_KEY_DOCK: u64 = 0xD0C4_0000_0001;
pub fn liquid_key_card(index: usize) -> u64 {
    0xCA4D_0000_0000 | (index as u64 & 0xffff_ffff)
}

/// 卡片圆角：与桌面卡 `paint_body` 的 16 同源，按预览缩放。
pub fn card_radius(scale: f32) -> f32 {
    (16.0 * scale.max(0.01)).min(28.0)
}

/// 把卡片矩形从预览底色里**挖成透明洞**，让卡自己的白纱直接叠在 WUC 背板上。
///
/// 调用点必须在任何 `push_clip` / `push_clip_round` / `push_opacity` 图层**外面**：
/// D2D 图层里的 COPY 只清图层，pop 后页面底色又盖回来。注意别在 `paint_card`
/// 内部调用 —— 那里已经 push 了自己的圆角图层。
pub fn punch_card(
    g: &Gfx,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    scale: f32,
) -> Result<()> {
    g.punch_round(d(x, y, w, h), card_radius(scale))
}

/// 画一张卡（含真玻璃底）到 (x,y,w,h)。`kind` 决定 body；`data` 提供真实快照。
#[allow(clippy::too_many_arguments)]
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
    dark_glass: bool,
    dark_text: bool,
    accent: (u8, u8, u8),
    liquid_key: Option<u64>,
) -> Result<()> {
    let scale = scale.max(0.01);
    let radius = card_radius(scale);
    // 卡片逻辑尺寸：桌面卡的 Tokens 就是按这个尺寸算的，预览只叠一个缩放。
    let lw = w / scale;
    let lh = h / scale;
    // 预览区已经是透明洞（露出 WUC 背板），卡面只画自己的白纱/描边/内容。
    // 不再额外压一层固定深色 tint：那会让「白纱厚度」滑到 0 时卡面仍然发黑，
    // 和桌面卡的材质（背板 + `Palette.veil`）对不上（用户 2026-12-05 反馈）。
    g.push_clip_round(d(x, y, w, h), radius)?;
    g.set_anim_transform((0.0, 0.0), scale, 0.0, (x, y));
    // Gate 7：此卡已注册液态预览表面时，在当前逻辑坐标里铺同源液态底（真实物理像素纹理）。
    // 成功铺上时 `liquid_frame_active()` 为真，下面 `paint_card_chrome` 自动跳过经典 veil/描边；
    // 未启用/回退/尚无帧时返回 false，卡片继续走原经典 WUC 透底路径（完全不变）。
    if let Some(key) = liquid_key {
        g.draw_preview_liquid(key, d(0.0, 0.0, lw, lh));
    }
    let pal = card_palette(glass, dark_glass, dark_text, accent);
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

#[cfg(test)]
mod liquid_key_tests {
    use super::*;

    #[test]
    fn liquid_preview_keys_are_unique_and_separate_from_dock() {
        assert_ne!(liquid_key_card(0), LIQUID_KEY_DOCK);
        assert_ne!(liquid_key_card(usize::MAX), LIQUID_KEY_DOCK);
        for i in 0..16 {
            for j in (i + 1)..16 {
                assert_ne!(liquid_key_card(i), liquid_key_card(j), "card keys {i}/{j} collide");
            }
        }
    }
}
