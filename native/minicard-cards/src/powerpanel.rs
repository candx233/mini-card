//! Dock 电量页面（点 Dock 电量格弹出）：只用三样东西把电池讲清楚——
//! 电量值（大号百分比）、充放电状态、以及一根电量条。
//!
//! 与音频面板同一套面板口径：固定宽度、同圆角、同 `Palette.veil` 玻璃底与 `border` 描边，
//! 文字只用卡片的调色板 token（`fg` 正文 / `muted` 未知态），不另调透明度。
//! 本模块只做纯布局与绘制；窗口、开合动画、收起时机由 live 侧管。

use minicard_core::sysstatus::{is_low_battery, PowerState};
use minicard_draw::color::Palette;
use minicard_draw::layout::TextSpec;
use minicard_draw::paint::{fill_progress_pill, fill_round, set_color, stroke_round};
use minicard_draw::text::{draw_text, Mode, TextEngine};
use minicard_shell::gfx::Gfx;
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};

/// 面板固定宽（逻辑 px）——比音频/网络面板窄一点：内容只有一行数值和一根条。
pub const PANEL_W: f32 = 300.0;
/// 面板固定高（逻辑 px）。
pub const PANEL_H: f32 = 108.0;
/// 面板圆角（与通知/Dock/音频面板同口径）。
pub const RADIUS: f32 = 18.0;
const PAD: f32 = 18.0;
/// 电量条的几何：宽 264 × 高 12 的胶囊。
pub const BAR_TOP: f32 = 70.0;
pub const BAR_H: f32 = 12.0;

fn with_alpha(c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { a: c.a * a, ..c }
}

/// 大号电量值文案：未知不是 0%，统一显示占位破折号。
pub fn percent_label(power: &PowerState) -> String {
    match power.percent {
        Some(v) if power.has_battery == Some(true) => format!("{}%", v.min(100)),
        _ => "—".to_string(),
    }
}

/// 充放电状态：
/// - 正在充电 → 「充电中」（只认 BatteryFlag 充电位，不凭插电）
/// - 没插电 → 「放电中」
/// - 插电但未充电：100% 记「已充满」，其余记「已接通电源」（例如电量保护/已停充）
/// - 无电池 → 「未检测到电池」
pub fn charge_status(power: &PowerState) -> &'static str {
    if power.has_battery != Some(true) {
        return "未检测到电池";
    }
    if power.charging {
        return "充电中";
    }
    if power.plugged {
        if power.percent == Some(100) {
            return "已充满";
        }
        return "已接通电源";
    }
    "放电中"
}

/// 电量条填充比例（0..100）。
pub fn bar_percent(power: &PowerState) -> f32 {
    match power.percent {
        Some(v) if power.has_battery == Some(true) => v.min(100) as f32,
        _ => 0.0,
    }
}

fn text(
    g: &Gfx,
    te: &TextEngine,
    s: &str,
    size: f32,
    lh: f32,
    weight: u16,
    x: f32,
    y: f32,
    w: f32,
    align: u8,
    color: D2D1_COLOR_F,
) -> Result<()> {
    let spec = TextSpec {
        s: s.to_string(),
        size,
        line_h: lh,
        weight,
        wrap: false,
        align,
        tabular: false,
        spacing_em: 0.0,
    };
    draw_text(g, &spec, x, y, w, lh, Mode::Clip, color, te)
}

/// 画整页（含 begin/end，与 `audiopanel::paint` / `dock::paint` 同一口径）。
pub fn paint(g: &Gfx, te: &TextEngine, pal: &Palette, power: &PowerState) -> Result<()> {
    g.begin()?;
    let drawn = paint_inner(g, te, pal, power);
    let ended = g.end();
    drawn?;
    ended?;
    Ok(())
}

fn paint_inner(g: &Gfx, te: &TextEngine, pal: &Palette, power: &PowerState) -> Result<()> {
    let full = D2D_RECT_F { left: 0.0, top: 0.0, right: PANEL_W, bottom: PANEL_H };
    set_color(g, pal.veil)?;
    fill_round(g, full, RADIUS)?;

    let known = power.has_battery == Some(true);
    let value = percent_label(power);
    text(g, te, &value, 30.0, 38.0, 600, PAD, 16.0, 160.0, 0, pal.fg)?;
    let status = charge_status(power);
    let status_color = if known { pal.fg } else { pal.muted };
    text(
        g, te, status, 13.5, 20.0, 600,
        PANEL_W - PAD - 170.0, 25.0, 170.0, 1, status_color,
    )?;

    // 电量条：轨道 + 按百分比填充的胶囊（填充始终裁在轨道内，低电量占比不戳出圆头）。
    let bar = D2D_RECT_F {
        left: PAD,
        top: BAR_TOP,
        right: PANEL_W - PAD,
        bottom: BAR_TOP + BAR_H,
    };
    let fill = if !known {
        pal.fill
    } else if is_low_battery(power) {
        pal.danger
    } else if power.charging {
        pal.accent
    } else {
        pal.fill
    };
    fill_progress_pill(g, bar, bar_percent(power), with_alpha(pal.fg, 0.18), fill)?;

    // 描边（与音频面板同一口径，落整像素）。
    set_color(g, pal.border)?;
    stroke_round(
        g,
        D2D_RECT_F {
            left: full.left + 0.5,
            top: full.top + 0.5,
            right: full.right - 0.5,
            bottom: full.bottom - 0.5,
        },
        (RADIUS - 0.5).max(0.0),
        1.0,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn power(percent: Option<u8>, charging: bool, plugged: bool) -> PowerState {
        PowerState { has_battery: Some(true), percent, charging, plugged }
    }

    #[test]
    fn 充放电状态按充电位与插电区分() {
        assert_eq!(charge_status(&power(Some(60), true, true)), "充电中");
        assert_eq!(charge_status(&power(Some(60), true, false)), "充电中", "充电位优先");
        assert_eq!(charge_status(&power(Some(80), false, false)), "放电中");
        assert_eq!(charge_status(&power(Some(80), false, true)), "已接通电源");
        assert_eq!(charge_status(&power(Some(100), false, true)), "已充满");
        let no_bat = PowerState { has_battery: Some(false), ..Default::default() };
        assert_eq!(charge_status(&no_bat), "未检测到电池");
        let unknown = PowerState { has_battery: None, ..Default::default() };
        assert_eq!(charge_status(&unknown), "未检测到电池");
    }

    #[test]
    fn 电量值与电量条不把未知当零() {
        assert_eq!(percent_label(&power(Some(82), false, true)), "82%");
        assert_eq!(percent_label(&power(Some(0), false, false)), "0%", "真 0% 照常显示");
        assert_eq!(percent_label(&power(None, false, true)), "—");
        assert_eq!(bar_percent(&power(Some(82), false, true)), 82.0);
        assert_eq!(bar_percent(&power(Some(0), false, false)), 0.0);
        assert_eq!(bar_percent(&power(None, true, true)), 0.0);
        let no_bat = PowerState { has_battery: Some(false), percent: Some(99), ..Default::default() };
        assert_eq!(percent_label(&no_bat), "—");
        assert_eq!(bar_percent(&no_bat), 0.0);
        assert_eq!(bar_percent(&power(Some(120), false, false)), 100.0, "超界钳位");
    }
}
