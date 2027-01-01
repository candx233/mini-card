//! 设置页：启动/窗口/通知/天气/热键/更新。
//!
//! 全部几何由行槽模型推导：静态说明已去掉，单行项按可见控件最高外框取行槽
//! （开关 24 / 输入 30 / 分段按钮 32），同面板单行列表统一最高槽；天气状态与
//! 更新状态保留两行动态文字堆栈 44。分割线居中在 16px 带里从行槽各留 8/7px，
//! 面板上下内边距 12 从行槽算。页面可滚动，固定页头到 y=98 结束，滚动只裁正文视口。

use minicard_draw::text::TextEngine;
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable, Rect};
use windows::core::Result;

use crate::widgets::{
    fill, mix, segmented, stroke, switch, text, text_aligned, text_aligned_ellipsis, SegItem,
    SLIDER_TRACK_H, SWITCH_H, SWITCH_W,
};
use crate::layout::{Layout, PageHeader};
use crate::rows::{self, Separator, TextStack};
use crate::scroll::ScrollSpec;
use crate::state::MainState;
use crate::theme::{self, TextRole};

pub const ID_AUTOSTART: u32 = 500;
pub const ID_CLOSE_TRAY: u32 = 501;
pub const ID_CLOSE_QUIT: u32 = 502;
pub const ID_Z_DESKTOP: u32 = 503;
pub const ID_Z_NORMAL: u32 = 504;
pub const ID_Z_TOP: u32 = 505;
pub const ID_NOTIFY: u32 = 510;
pub const ID_NOTIFY_BODY: u32 = 511;
pub const ID_PERAPP1: u32 = 512;
pub const ID_PERAPP2: u32 = 513;
pub const ID_PERAPP3: u32 = 514;
pub const ID_CITY_INPUT: u32 = 520;
pub const ID_CITY_SEARCH: u32 = 521;
pub const ID_CITY_AUTO: u32 = 522;
pub const ID_HOTKEY: u32 = 523;
pub const ID_HOTKEY_RESET: u32 = 524;
pub const ID_UPDATE_AUTO: u32 = 530;
pub const ID_UPDATE_CHECK: u32 = 531;
pub const ID_UPDATE_INSTALL: u32 = 532;

pub const BUTTON_H: f32 = 32.0;
pub const CITY_INPUT_W: f32 = 160.0;
pub const CITY_INPUT_H: f32 = 32.0;
pub const SEARCH_W: f32 = 68.0;
pub const AUTO_W: f32 = 88.0;
pub const HOTKEY_RESET_W: f32 = 96.0;
/// 更新按钮与进度条共用 120px 右侧控制槽，提示文字到槽外沿恒为 GAP_L。
pub const UPDATE_BUTTON_W: f32 = 120.0;
pub const UPDATE_CONTROL_W: f32 = 120.0;
pub const KEYCAP_H: f32 = 24.0;
pub const KEYCAP_W: f32 = 36.0;
pub const PLUS_W: f32 = 12.0;
pub const KEYS_TOTAL_W: f32 = KEYCAP_W * 3.0 + PLUS_W * 2.0 + theme::GAP_XS * 4.0;
pub const CLOSE_TRAY_W: f32 = 94.0;
pub const CLOSE_QUIT_W: f32 = 80.0;
pub const Z_DESKTOP_W: f32 = 66.0;
pub const Z_NORMAL_W: f32 = 52.0;
pub const Z_TOP_W: f32 = 52.0;
/// “1 条”等文案实测宽 26.35px；52 宽给单侧 12.82px，满足 >= GAP_M=12。
pub const PERAPP_W: f32 = 52.0;
pub const UPDATE_SLOT_LEFT: f32 = theme::GAP_L;
pub const SETTINGS_BOTTOM_BREATHING: f32 = theme::GAP_L;

/// 单行设置项：行槽（可见控件最高外框）决定上下距离，文字行盒与右侧控件共用中心线。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SettingRow {
    pub slot: Rect,
    pub label: Rect,
    pub center_y: f32,
    pub separator: Option<Separator>,
}

/// 设置页完整行模型（绘制/命中/EDIT/滚动共用）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SettingsGeometry {
    pub header: PageHeader,
    pub panels: [Rect; 4],

    // 面板1：启动 / 窗口
    pub startup_rows: [SettingRow; 3],
    pub startup_rules: [Separator; 2],
    pub autostart_switch: Rect,
    pub close_segments: [Rect; 2],
    pub z_segments: [Rect; 3],

    // 面板2：通知
    pub notify_rows: [SettingRow; 3],
    pub notify_rules: [Separator; 2],
    pub notify_switch: Rect,
    pub notify_body_switch: Rect,
    pub perapp_segments: [Rect; 3],

    // 面板3：天气城市（动态状态两行）/ 全局热键（单行）
    pub weather_row: TextStack,
    pub hotkey_row: SettingRow,
    pub weather_hotkey_rule: Separator,
    pub city_input: Rect,
    pub search_button: Rect,
    pub auto_button: Rect,
    pub hotkey_switch: Rect,
    pub key_ctrl: Rect,
    pub key_plus1: Rect,
    pub key_alt: Rect,
    pub key_plus2: Rect,
    pub key_w: Rect,
    pub hotkey_reset: Rect,

    // 面板4：软件更新（动态状态两行）/ 自动检查（单行）
    pub update_row: TextStack,
    pub update_rule: Separator,
    pub update_button: Rect,
    pub update_progress: Rect,
    pub auto_check_row: SettingRow,
    pub auto_check_switch: Rect,

    /// 最后面板外框底 + 底部呼吸 = 滚动内容底（窗口坐标）。
    pub content_bottom: f32,
}

fn setting_row(
    x: f32,
    slot_top: f32,
    slot_h: f32,
    label_w: f32,
    slot_w: f32,
    separator: bool,
) -> SettingRow {
    let slot = Rect::new(x, slot_top, slot_w, slot_h);
    SettingRow {
        slot,
        label: rows::slot_line(TextRole::Label, x, slot_top, slot_h, label_w),
        center_y: rows::center_of(slot_top, slot_h),
        separator: separator.then(|| rows::separator(x, slot.bottom(), slot_w)),
    }
}

fn push_button_hit(hits: &mut HitTable, id: u32, rect: Rect) {
    hits.push(Hit { id, rect, clip: None, z: 90 });
}

/// 两个相邻独立面板之间统一 `GAP_L=16`。
fn next_panel_top(prev: Rect) -> f32 {
    prev.bottom() + theme::GAP_L
}

/// 由页头、行槽、两行动态堆栈和控件尺寸纯推导全部设置页几何。
#[allow(clippy::too_many_lines)]
pub fn geometry(l: &Layout) -> SettingsGeometry {
    let header = l.header();
    let px = l.panel_x();
    let pw = l.panel_w();
    let inner_x = l.inner_x();
    let inner_right = l.inner_right();
    let inner_w = l.inner_w();
    let switch_x = inner_right - SWITCH_W;
    let switch_text_w = (switch_x - theme::GAP_L - inner_x).max(120.0);
    let row_pitch = |slot_h: f32| slot_h + theme::GAP_L;

    // ── 面板 1：启动 / 窗口 / 层级（三条单行项，列表统一 32 行槽）──────────────
    let p1_top = header.body_top;
    let p1_first = p1_top + rows::PANEL_PAD_Y;
    let startup_rows = std::array::from_fn(|i| {
        let top = p1_first + i as f32 * row_pitch(rows::ROW_CTRL_H);
        let w = match i {
            0 => switch_text_w,
            1 => {
                let seg_x = inner_right - CLOSE_TRAY_W - CLOSE_QUIT_W;
                seg_x - theme::GAP_L - inner_x
            }
            _ => {
                let seg_x = inner_right - Z_DESKTOP_W - Z_NORMAL_W - Z_TOP_W;
                seg_x - theme::GAP_L - inner_x
            }
        };
        setting_row(inner_x, top, rows::ROW_CTRL_H, w, inner_w, i < 2)
    });
    let startup_rules = std::array::from_fn(|i| {
        startup_rows[i].separator.expect("面板1前三行应带分隔线")
    });
    let p1_bottom = rows::panel_bottom(startup_rows[2].slot.bottom());
    let panels0 = Rect::new(px, p1_top, pw, p1_bottom - p1_top);
    let autostart_switch = rows::centered(startup_rows[0].center_y, SWITCH_W, SWITCH_H, switch_x);
    let close_x = inner_right - (CLOSE_TRAY_W + CLOSE_QUIT_W);
    let close_segments = [
        rows::centered(startup_rows[1].center_y, CLOSE_TRAY_W, BUTTON_H, close_x),
        rows::centered(startup_rows[1].center_y, CLOSE_QUIT_W, BUTTON_H, close_x + CLOSE_TRAY_W),
    ];
    let z_x = inner_right - (Z_DESKTOP_W + Z_NORMAL_W + Z_TOP_W);
    let z_segments = [
        rows::centered(startup_rows[2].center_y, Z_DESKTOP_W, BUTTON_H, z_x),
        rows::centered(startup_rows[2].center_y, Z_NORMAL_W, BUTTON_H, z_x + Z_DESKTOP_W),
        rows::centered(startup_rows[2].center_y, Z_TOP_W, BUTTON_H, z_x + Z_DESKTOP_W + Z_NORMAL_W),
    ];

    // ── 面板 2：通知（三条单行项，列表统一 32 行槽）───────────────────────────
    let p2_top = next_panel_top(panels0);
    let p2_first = p2_top + rows::PANEL_PAD_Y;
    let notify_rows = std::array::from_fn(|i| {
        let top = p2_first + i as f32 * row_pitch(rows::ROW_CTRL_H);
        let w = match i {
            0 | 1 => switch_text_w,
            _ => {
                let seg_x = inner_right - PERAPP_W * 3.0;
                seg_x - theme::GAP_L - inner_x
            }
        };
        setting_row(inner_x, top, rows::ROW_CTRL_H, w, inner_w, i < 2)
    });
    let notify_rules = std::array::from_fn(|i| {
        notify_rows[i].separator.expect("面板2前三行应带分隔线")
    });
    let p2_bottom = rows::panel_bottom(notify_rows[2].slot.bottom());
    let panels1 = Rect::new(px, p2_top, pw, p2_bottom - p2_top);
    let notify_switch = rows::centered(notify_rows[0].center_y, SWITCH_W, SWITCH_H, switch_x);
    let notify_body_switch = rows::centered(notify_rows[1].center_y, SWITCH_W, SWITCH_H, switch_x);
    let perapp_x = inner_right - PERAPP_W * 3.0;
    let perapp_segments = std::array::from_fn(|i| {
        rows::centered(
            notify_rows[2].center_y,
            PERAPP_W,
            BUTTON_H,
            perapp_x + i as f32 * PERAPP_W,
        )
    });

    // ── 面板 3：天气城市（动态状态两行堆栈 44）/ 全局热键（单行 32 行槽）──────
    let p3_top = next_panel_top(panels1);
    let p3_first = p3_top + rows::PANEL_PAD_Y;
    let cluster_w = CITY_INPUT_W + theme::GAP_S + SEARCH_W + theme::GAP_S + AUTO_W;
    let city_cluster_x = inner_right - cluster_w;
    let weather_row = rows::stack(
        inner_x,
        p3_first,
        city_cluster_x - theme::GAP_L - inner_x,
    );
    let weather_hotkey_rule = rows::separator(inner_x, weather_row.bottom, inner_w);

    let hotkey_reset_x = inner_right - HOTKEY_RESET_W;
    let keys_x = hotkey_reset_x - theme::GAP_M - KEYS_TOTAL_W;
    let hotkey_switch_x = keys_x - theme::GAP_M - SWITCH_W;
    // 热键行：开关 23 / 键帽 24 / 重置按钮 32 → 行槽 32，控件全部居中。
    let hotkey_row = setting_row(
        inner_x,
        weather_hotkey_rule.next_top,
        rows::ROW_CTRL_H,
        hotkey_switch_x - theme::GAP_L - inner_x,
        inner_w,
        false,
    );
    let p3_bottom = rows::panel_bottom(hotkey_row.slot.bottom());
    let panels2 = Rect::new(px, p3_top, pw, p3_bottom - p3_top);

    let city_input = rows::centered(weather_row.center_y, CITY_INPUT_W, CITY_INPUT_H, city_cluster_x);
    let search_button = rows::centered(
        weather_row.center_y,
        SEARCH_W,
        BUTTON_H,
        city_input.right() + theme::GAP_S,
    );
    let auto_button = rows::centered(
        weather_row.center_y,
        AUTO_W,
        BUTTON_H,
        search_button.right() + theme::GAP_S,
    );
    let hotkey_switch = rows::centered(hotkey_row.center_y, SWITCH_W, SWITCH_H, hotkey_switch_x);
    let key_y = hotkey_row.center_y - KEYCAP_H * 0.5;
    let key_ctrl = Rect::new(keys_x, key_y, KEYCAP_W, KEYCAP_H);
    let plus1_x = key_ctrl.right() + theme::GAP_XS;
    let key_plus1 = Rect::new(plus1_x, hotkey_row.center_y - theme::LH_META * 0.5, PLUS_W, theme::LH_META);
    let key_alt = Rect::new(key_plus1.right() + theme::GAP_XS, key_y, KEYCAP_W, KEYCAP_H);
    let plus2_x = key_alt.right() + theme::GAP_XS;
    let key_plus2 = Rect::new(plus2_x, hotkey_row.center_y - theme::LH_META * 0.5, PLUS_W, theme::LH_META);
    let key_w = Rect::new(key_plus2.right() + theme::GAP_XS, key_y, KEYCAP_W, KEYCAP_H);
    let hotkey_reset = rows::centered(hotkey_row.center_y, HOTKEY_RESET_W, BUTTON_H, hotkey_reset_x);

    // ── 面板 4：软件更新（动态状态两行堆栈 44）/ 自动检查（开关行槽 24）──────
    let p4_top = next_panel_top(panels2);
    let p4_first = p4_top + rows::PANEL_PAD_Y;
    let update_slot_x = inner_right - UPDATE_CONTROL_W;
    let update_row = rows::stack(
        inner_x,
        p4_first,
        update_slot_x - theme::GAP_L - inner_x,
    );
    let update_rule = rows::separator(inner_x, update_row.bottom, inner_w);
    let auto_check_row = setting_row(
        inner_x,
        update_rule.next_top,
        rows::ROW_SWITCH_H,
        switch_text_w,
        inner_w,
        false,
    );
    let p4_bottom = rows::panel_bottom(auto_check_row.slot.bottom());
    let panels3 = Rect::new(px, p4_top, pw, p4_bottom - p4_top);
    let update_button = rows::button32(
        inner_right - UPDATE_BUTTON_W,
        update_row.center_y,
        UPDATE_BUTTON_W,
    );
    let progress_w = UPDATE_CONTROL_W;
    let progress_h = SLIDER_TRACK_H + 2.0;
    let update_progress = Rect::new(
        update_slot_x,
        update_row.center_y - progress_h * 0.5,
        progress_w,
        progress_h,
    );
    let auto_check_switch = rows::centered(auto_check_row.center_y, SWITCH_W, SWITCH_H, switch_x);

    SettingsGeometry {
        header,
        panels: [panels0, panels1, panels2, panels3],
        startup_rows,
        startup_rules,
        autostart_switch,
        close_segments,
        z_segments,
        notify_rows,
        notify_rules,
        notify_switch,
        notify_body_switch,
        perapp_segments,
        weather_row,
        hotkey_row,
        weather_hotkey_rule,
        city_input,
        search_button,
        auto_button,
        hotkey_switch,
        key_ctrl,
        key_plus1,
        key_alt,
        key_plus2,
        key_w,
        hotkey_reset,
        update_row,
        update_rule,
        update_button,
        update_progress,
        auto_check_row,
        auto_check_switch,
        content_bottom: p4_bottom + SETTINGS_BOTTOM_BREATHING,
    }
}

/// 设置页滚动规格：固定页头之下只裁正文；内容底 = 最后面板外框 + GAP_L。
pub fn scroll_spec(l: &Layout) -> ScrollSpec {
    let g = geometry(l);
    ScrollSpec::new(l.body_viewport(), g.header.body_top, g.content_bottom)
}

/// 固定页头：底色带到 y=98，标题 30..62、副标题 70..90，不随正文滚动。
pub fn paint_header(g: &Gfx, te: &TextEngine, l: &Layout) -> Result<()> {
    let band = l.header_band();
    fill(g, band.x, band.y, band.w, band.h, 0.0, theme::BG)?;
    let h = l.header();
    text(g, te, "设置", TextRole::PageTitle, h.title.x, h.title.y, h.title.w, theme::FG)?;
    text(
        g,
        te,
        "启动、热键、天气城市、更新与窗口行为",
        TextRole::Hint,
        h.subtitle.x,
        h.subtitle.y,
        h.subtitle.w,
        theme::MUTED2,
    )
}

fn outlined_button(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    id: u32,
    rect: Rect,
    label: &str,
    disabled: bool,
) -> Result<()> {
    if disabled {
        fill(g, rect.x, rect.y, rect.w, rect.h, theme::R_BTN, theme::PANEL_SOFT)?;
        stroke(g, rect.x, rect.y, rect.w, rect.h, theme::R_BTN, theme::LINE_SOFT, 1.0)?;
        return text_aligned_ellipsis(
            g,
            te,
            label,
            TextRole::Button,
            2,
            rect.x,
            rect.y + (rect.h - TextRole::Button.line_h()) * 0.5,
            rect.w,
            theme::MUTED2,
        );
    }
    let pressed = st.pressed == Some(id);
    let h = crate::anim::hover(id, st.hover == Some(id));
    let bg = mix(theme::PANEL, theme::PANEL_SOFT, h);
    let bg = if pressed { mix(bg, theme::LINE, 0.55) } else { bg };
    fill(g, rect.x, rect.y, rect.w, rect.h, theme::R_BTN, bg)?;
    stroke(g, rect.x, rect.y, rect.w, rect.h, theme::R_BTN, theme::LINE, 1.0)?;
    text_aligned(
        g,
        te,
        label,
        TextRole::Button,
        2,
        rect.x,
        rect.y + (rect.h - TextRole::Button.line_h()) * 0.5,
        rect.w,
        mix(theme::MUTED, theme::FG, if pressed { 1.0 } else { h }),
    )
}

fn draw_panel(g: &Gfx, rect: Rect) -> Result<()> {
    fill(g, rect.x, rect.y, rect.w, rect.h, theme::R_PANEL, theme::PANEL)?;
    stroke(g, rect.x, rect.y, rect.w, rect.h, theme::R_PANEL, theme::LINE, 1.0)
}

fn draw_rule(g: &Gfx, sep: Separator) -> Result<()> {
    fill(g, sep.rule.x, sep.rule.y, sep.rule.w, sep.rule.h, 0.0, theme::LINE_SOFT)
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub fn paint_content(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    data: &crate::data::PreviewData,
    l: &Layout,
    hits: &mut HitTable,
) -> Result<()> {
    let geo = geometry(l);
    let accent = (st.accent[0], st.accent[1], st.accent[2]);

    // ═══ 面板 1：启动 / 关闭行为 / 卡片层级 ═══════════════════════════════
    draw_panel(g, geo.panels[0])?;
    for sep in geo.startup_rules {
        draw_rule(g, sep)?;
    }
    let startup_titles = ["开机自动启动", "关闭主窗口时", "卡片层级"];
    for i in 0..3 {
        let s = geo.startup_rows[i];
        text(g, te, startup_titles[i], TextRole::Label, s.label.x, s.label.y, s.label.w, theme::FG)?;
    }
    switch(g, st, ID_AUTOSTART, geo.autostart_switch.x, geo.autostart_switch.y, st.autostart, accent)?;
    push_button_hit(hits, ID_AUTOSTART, geo.autostart_switch);
    let close = geo.close_segments[0];
    segmented(
        g, te, st, accent, theme::MUTED, ID_CLOSE_TRAY, close.x, close.y, close.h,
        &[
            SegItem { id: ID_CLOSE_TRAY, label: "隐藏到托盘", on: st.close_to_tray, w: CLOSE_TRAY_W },
            SegItem { id: ID_CLOSE_QUIT, label: "退出程序", on: !st.close_to_tray, w: CLOSE_QUIT_W },
        ],
        hits,
    )?;
    let z = geo.z_segments[0];
    segmented(
        g, te, st, accent, theme::MUTED, ID_Z_DESKTOP, z.x, z.y, z.h,
        &[
            SegItem { id: ID_Z_DESKTOP, label: "桌面层", on: st.z_desktop, w: Z_DESKTOP_W },
            SegItem { id: ID_Z_NORMAL, label: "常规", on: !st.z_desktop && !st.z_top, w: Z_NORMAL_W },
            SegItem { id: ID_Z_TOP, label: "置顶", on: st.z_top, w: Z_TOP_W },
        ],
        hits,
    )?;

    // ═══ 面板 2：通知 ═════════════════════════════════════════════════════════
    draw_panel(g, geo.panels[1])?;
    for sep in geo.notify_rules {
        draw_rule(g, sep)?;
    }
    let notify_copy = ["通知", "显示正文", "每个应用最多"];
    for (i, label) in notify_copy.iter().enumerate() {
        let s = geo.notify_rows[i];
        text(g, te, label, TextRole::Label, s.label.x, s.label.y, s.label.w, theme::FG)?;
    }
    switch(g, st, ID_NOTIFY, geo.notify_switch.x, geo.notify_switch.y, st.notify, accent)?;
    push_button_hit(hits, ID_NOTIFY, geo.notify_switch);
    switch(g, st, ID_NOTIFY_BODY, geo.notify_body_switch.x, geo.notify_body_switch.y, st.notify_body, accent)?;
    push_button_hit(hits, ID_NOTIFY_BODY, geo.notify_body_switch);
    let pa = geo.perapp_segments[0];
    segmented(
        g, te, st, accent, theme::MUTED, ID_PERAPP1, pa.x, pa.y, pa.h,
        &[
            SegItem { id: ID_PERAPP1, label: "1 条", on: st.notify_per_app == 1, w: PERAPP_W },
            SegItem { id: ID_PERAPP2, label: "2 条", on: st.notify_per_app == 2, w: PERAPP_W },
            SegItem { id: ID_PERAPP3, label: "3 条", on: st.notify_per_app == 3, w: PERAPP_W },
        ],
        hits,
    )?;

    // ═══ 面板 3：天气城市 / 全局热键 ════════════════════════════════════════
    draw_panel(g, geo.panels[2])?;
    draw_rule(g, geo.weather_hotkey_rule)?;
    let wr = geo.weather_row;
    text(g, te, "天气城市", TextRole::Label, wr.label.x, wr.label.y, wr.label.w, theme::FG)?;
    let (weather_line, weather_col) = if let Some(msg) = st.weather_lookup.message.as_deref() {
        let col = if st.weather_lookup.tone == Some(crate::state::WeatherTone::Error) {
            theme::DANGER
        } else {
            theme::MUTED2
        };
        (msg.to_string(), col)
    } else {
        let auto = st.city.trim().is_empty() || st.city == "自动检测";
        let prefix = if auto { "自动检测" } else { "手动指定" };
        let shown_city = if data.weather.empty {
            if auto { String::new() } else { st.city.clone() }
        } else {
            data.weather.city.clone()
        };
        let line = if data.weather.empty {
            if shown_city.is_empty() {
                format!("{prefix} · 等待天气数据")
            } else {
                format!("{prefix} · {shown_city} · 等待天气数据")
            }
        } else if data.weather.error {
            format!("{prefix} · {shown_city} · 数据异常，稍后重试")
        } else {
            format!(
                "{prefix} · {} · {:.0}° {} · 湿度 {}%",
                shown_city,
                data.weather.temp.unwrap_or(0.0),
                data.weather.air.clone().unwrap_or_else(|| "—".into()),
                data.weather.humidity.unwrap_or(0)
            )
        };
        (line, theme::MUTED2)
    };
    text_aligned_ellipsis(
        g,
        te,
        &weather_line,
        TextRole::Hint,
        0,
        wr.hint.x,
        wr.hint.y,
        wr.hint.w,
        weather_col,
    )?;

    // 原生 EDIT 与静态字形共用同一个 city_input 矩形、字号/行高/内边距。
    let city = geo.city_input;
    let city_style = crate::edit::EditStyle::city();
    fill(g, city.x, city.y, city.w, city.h, city_style.radius, city_style.background)?;
    stroke(g, city.x, city.y, city.w, city.h, city_style.radius, city_style.border, 1.0)?;
    if !crate::edit::is_editing(st, crate::edit::EditTarget::City) {
        let (q, qc) = if st.city_input.is_empty() {
            ("搜索城市，如 绍兴", theme::MUTED2)
        } else {
            (st.city_input.as_str(), theme::FG)
        };
        text_aligned_ellipsis(
            g,
            te,
            q,
            TextRole::Body,
            0,
            city.x + city_style.pad_x_dip,
            city.y + (city.h - TextRole::Body.line_h()) * 0.5,
            city.w - city_style.pad_x_dip * 2.0,
            qc,
        )?;
    }
    let busy = st.weather_lookup.is_searching();
    let auto_busy = matches!(st.weather_lookup.phase, crate::state::WeatherLookupPhase::Searching { auto: true, .. });
    outlined_button(g, te, st, ID_CITY_SEARCH, geo.search_button, if busy { "搜索中" } else { "搜索" }, busy)?;
    outlined_button(
        g,
        te,
        st,
        ID_CITY_AUTO,
        geo.auto_button,
        if busy && auto_busy { "定位中…" } else { "自动检测" },
        busy,
    )?;
    push_button_hit(hits, ID_CITY_INPUT, city);
    if !busy {
        push_button_hit(hits, ID_CITY_SEARCH, geo.search_button);
        push_button_hit(hits, ID_CITY_AUTO, geo.auto_button);
    }

    let hr = geo.hotkey_row;
    text(g, te, "全局热键", TextRole::Label, hr.label.x, hr.label.y, hr.label.w, theme::FG)?;
    switch(g, st, ID_HOTKEY, geo.hotkey_switch.x, geo.hotkey_switch.y, st.hotkey, accent)?;
    push_button_hit(hits, ID_HOTKEY, geo.hotkey_switch);
    for (rect, label) in [(geo.key_ctrl, "Ctrl"), (geo.key_alt, "Alt"), (geo.key_w, "W")] {
        fill(g, rect.x, rect.y, rect.w, rect.h, 6.0, theme::PANEL_SOFT)?;
        stroke(g, rect.x, rect.y, rect.w, rect.h, 6.0, theme::LINE, 1.0)?;
        text_aligned_ellipsis(
            g,
            te,
            label,
            TextRole::Meta,
            2,
            rect.x,
            rect.y + (rect.h - TextRole::Meta.line_h()) * 0.5,
            rect.w,
            theme::MUTED,
        )?;
    }
    for plus in [geo.key_plus1, geo.key_plus2] {
        text_aligned_ellipsis(g, te, "+", TextRole::Meta, 2, plus.x, plus.y, plus.w, theme::MUTED2)?;
    }
    outlined_button(
        g,
        te,
        st,
        ID_HOTKEY_RESET,
        geo.hotkey_reset,
        if st.hotkey_recording { "按下组合…" } else { "重新录制" },
        false,
    )?;
    push_button_hit(hits, ID_HOTKEY_RESET, geo.hotkey_reset);

    // ═══ 面板 4：软件更新 ════════════════════════════════════════════════════
    draw_panel(g, geo.panels[3])?;
    draw_rule(g, geo.update_rule)?;
    let ur = geo.update_row;
    text(g, te, "软件更新", TextRole::Label, ur.label.x, ur.label.y, ur.label.w, theme::FG)?;
    let status;
    if st.update_checking {
        status = if st.update_phase.is_empty() {
            "正在检查更新…".to_string()
        } else {
            st.update_phase.clone()
        };
    } else if !st.update_error.is_empty() {
        status = st.update_error.clone();
    } else if st.update_has_new {
        status = format!(
            "发现新版本 {}{}",
            st.update_latest,
            if st.update_can_update {
                " · 可当前下载安装"
            } else {
                " · 打开 Release 手动下载"
            }
        );
    } else if st.update_checked {
        status = "当前已是最新版本".to_string();
    } else {
        status = "安装包从 GitHub Release 下载".to_string();
    }
    let status_color = if st.update_checking || st.update_error.is_empty() {
        theme::MUTED2
    } else {
        theme::DANGER
    };
    text_aligned_ellipsis(
        g,
        te,
        &status,
        TextRole::Hint,
        0,
        ur.hint.x,
        ur.hint.y,
        ur.hint.w,
        status_color,
    )?;
    if st.update_checking {
        let p = geo.update_progress;
        fill(g, p.x, p.y, p.w, p.h, p.h * 0.5, theme::TRACK)?;
        let pct = st.update_progress.clamp(0.0, 100.0);
        if pct > 0.0 {
            fill(g, p.x, p.y, (p.w * pct / 100.0).max(p.h), p.h, p.h * 0.5, accent)?;
        }
    } else {
        if st.update_has_new && st.update_can_update {
            outlined_button(g, te, st, ID_UPDATE_INSTALL, geo.update_button, "下载更新", false)?;
            push_button_hit(hits, ID_UPDATE_INSTALL, geo.update_button);
        } else {
            outlined_button(g, te, st, ID_UPDATE_CHECK, geo.update_button, "检查更新", false)?;
            push_button_hit(hits, ID_UPDATE_CHECK, geo.update_button);
        }
    }
    let auto_label = geo.auto_check_row.label;
    text(g, te, "自动检查", TextRole::Label, auto_label.x, auto_label.y, auto_label.w, theme::FG)?;
    switch(g, st, ID_UPDATE_AUTO, geo.auto_check_switch.x, geo.auto_check_switch.y, st.update_auto, accent)?;
    push_button_hit(hits, ID_UPDATE_AUTO, geo.auto_check_switch);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_geometry_follows_row_slot_model_on_992_and_wide() {
        for width in [992.0_f32, 1280.0, 1920.0] {
            let l = Layout::new(width, 672.0);
            let g = geometry(&l);
            assert_eq!(g.header.title, Rect::new(l.x, 30.0, l.cw, 32.0));
            assert_eq!(g.header.subtitle, Rect::new(l.x, 70.0, l.cw, 20.0));
            assert_eq!(g.panels[0].y, 98.0);
            for (i, panel) in g.panels.iter().enumerate() {
                assert_eq!(panel.x, l.x);
                assert_eq!(panel.w, l.cw);
                if i > 0 {
                    assert_eq!(panel.y - g.panels[i - 1].bottom(), 16.0, "panel {i} gap");
                }
            }
            assert_eq!(g.panels[3].bottom(), 674.0);
            assert_eq!(g.content_bottom - g.panels[3].bottom(), 16.0);

            // 面板1/2：三条单行项，列表统一 32 行槽；线从行槽 8/7，面板上下 12 从行槽算。
            for (rows, rules, panel) in [
                (&g.startup_rows, &g.startup_rules, g.panels[0]),
                (&g.notify_rows, &g.notify_rules, g.panels[1]),
            ] {
                assert_eq!(rows[0].slot.y - panel.y, 12.0);
                assert_eq!(panel.bottom() - rows[2].slot.bottom(), 12.0);
                assert_eq!(rows[0].slot.x - panel.x, 16.0);
                for i in 0..3 {
                    assert_eq!(rows[i].slot.h, 32.0);
                    assert_eq!(rows[i].label.h, 20.0);
                    assert_eq!(rows[i].label.y, rows[i].slot.y + 6.0);
                    assert_eq!(rows[i].center_y, rows[i].slot.y + 16.0);
                    if i < 2 {
                        let sep = rules[i];
                        assert_eq!(sep, rows[i].separator.unwrap());
                        assert_eq!(sep.prev_bottom, rows[i].slot.bottom());
                        assert_eq!(sep.gap_above, 8.0);
                        assert_eq!(sep.gap_below, 7.0);
                        assert_eq!(rows[i + 1].slot.y - rows[i].slot.y, 48.0);
                        assert_eq!(rows[i + 1].slot.y, sep.next_top);
                        assert_eq!(sep.rule.x, panel.x + 16.0);
                        assert_eq!(sep.rule.right(), panel.right() - 16.0);
                    } else {
                        assert!(rows[i].separator.is_none());
                    }
                }
            }
            // 每个右侧控件/输入/按钮以所属行槽中心线为垂直中心。
            for (ctrl, row) in [
                (g.autostart_switch, g.startup_rows[0]),
                (g.close_segments[0], g.startup_rows[1]),
                (g.close_segments[1], g.startup_rows[1]),
                (g.z_segments[0], g.startup_rows[2]),
                (g.z_segments[2], g.startup_rows[2]),
                (g.notify_switch, g.notify_rows[0]),
                (g.notify_body_switch, g.notify_rows[1]),
                (g.perapp_segments[0], g.notify_rows[2]),
                (g.perapp_segments[2], g.notify_rows[2]),
            ] {
                assert_eq!(ctrl.y + ctrl.h * 0.5, row.center_y);
            }
            assert_eq!(g.close_segments[0].h, 32.0);
            assert_eq!(g.z_segments[0].h, 32.0);
            assert_eq!(g.perapp_segments[0].h, 32.0);
            assert_eq!(g.autostart_switch.right(), g.panels[0].right() - 16.0);
            assert_eq!(g.z_segments[2].right(), g.panels[0].right() - 16.0);
            assert_eq!(g.perapp_segments[2].right(), g.panels[1].right() - 16.0);

            // 面板3：天气城市保留动态状态两行堆栈 44；全局热键单行 32 槽；线从堆栈槽 8/7。
            assert_eq!(g.panels[2].y, 434.0);
            assert_eq!(g.weather_row.label.y - g.panels[2].y, 12.0);
            assert_eq!(g.weather_row.hint.y - g.weather_row.label.y, 24.0);
            assert_eq!(g.weather_row.bottom - g.weather_row.label.y, 44.0);
            assert_eq!(g.weather_hotkey_rule.prev_bottom, g.weather_row.bottom);
            assert_eq!(g.hotkey_row.slot.y, g.weather_hotkey_rule.next_top);
            assert_eq!(g.hotkey_row.slot.h, 32.0);
            assert_eq!(g.hotkey_row.label.y, g.hotkey_row.slot.y + 6.0);
            assert_eq!(g.panels[2].bottom() - g.hotkey_row.slot.bottom(), 12.0);
            assert_eq!(g.hotkey_row.separator, None);
            for (ctrl, center) in [
                (g.city_input, g.weather_row.center_y),
                (g.search_button, g.weather_row.center_y),
                (g.auto_button, g.weather_row.center_y),
                (g.hotkey_switch, g.hotkey_row.center_y),
                (g.key_ctrl, g.hotkey_row.center_y),
                (g.key_alt, g.hotkey_row.center_y),
                (g.key_w, g.hotkey_row.center_y),
                (g.hotkey_reset, g.hotkey_row.center_y),
            ] {
                assert_eq!(ctrl.y + ctrl.h * 0.5, center);
            }
            assert_eq!(g.city_input.h, 32.0);
            assert_eq!(g.search_button.h, 32.0);
            assert_eq!(g.auto_button.h, 32.0);
            assert_eq!(g.hotkey_reset.h, 32.0);
            assert_eq!(g.auto_button.right(), g.panels[2].right() - 16.0);
            assert_eq!(g.hotkey_reset.right(), g.panels[2].right() - 16.0);
            assert_eq!(g.search_button.x - g.city_input.right(), theme::GAP_S);
            assert_eq!(g.auto_button.x - g.search_button.right(), theme::GAP_S);
            assert_eq!(g.city_input.x - g.weather_row.label.right(), theme::GAP_L);
            assert_eq!(g.hotkey_switch.x - g.hotkey_row.label.right(), theme::GAP_L);
            assert_eq!(g.key_ctrl.x - g.hotkey_switch.right(), theme::GAP_M);
            assert_eq!(g.hotkey_reset.x - g.key_w.right(), theme::GAP_M);
            assert_eq!(g.key_alt.x - g.key_ctrl.right(), theme::GAP_XS + PLUS_W + theme::GAP_XS);
            assert_eq!(g.key_w.x - g.key_alt.right(), theme::GAP_XS + PLUS_W + theme::GAP_XS);
            assert_eq!(g.key_plus1.h, 18.0);
            assert_eq!(g.key_plus1.y + g.key_plus1.h * 0.5, g.hotkey_row.center_y);

            // 面板4：更新动态状态两行堆栈 44 + 居中线 + 自动检查开关行 24 槽。
            assert_eq!(g.panels[3].y, 566.0);
            assert_eq!(g.panels[3].h, 108.0);
            assert_eq!(g.update_row.label.y - g.panels[3].y, 12.0);
            assert_eq!(g.update_row.hint.y - g.update_row.label.y, 24.0);
            assert_eq!(g.update_row.bottom - g.update_row.label.y, 44.0);
            assert_eq!(g.update_rule.prev_bottom, g.update_row.bottom);
            assert_eq!(g.auto_check_row.slot.y, g.update_rule.next_top);
            assert_eq!(g.auto_check_row.slot.h, 24.0);
            assert_eq!(g.auto_check_row.label.y, g.auto_check_row.slot.y + 2.0);
            assert_eq!(g.auto_check_row.slot.y - (g.update_rule.rule.y + 1.0), 7.0);
            assert_eq!(g.auto_check_row.slot.y - g.update_row.label.y, 60.0);
            assert_eq!(g.panels[3].bottom() - g.auto_check_row.slot.bottom(), 12.0);
            assert_eq!(g.update_button.h, 32.0);
            assert_eq!(g.update_button.y + 16.0, g.update_row.center_y);
            assert_eq!(
                g.auto_check_switch.y + g.auto_check_switch.h * 0.5,
                g.auto_check_row.center_y
            );
            assert_eq!(g.update_button.x - g.update_row.hint.right(), theme::GAP_L);
            assert_eq!(g.update_button.right(), g.panels[3].right() - 16.0);
            // 按钮/分段内水平可用 padding：中文 14px/字，最小侧距 >=12，按钮高32→文字顶+6。
            for (w, chars) in [
                (SEARCH_W, 3.0),
                (AUTO_W, 4.0),
                (HOTKEY_RESET_W, 5.0),
                (UPDATE_BUTTON_W, 4.0),
                (CLOSE_TRAY_W, 5.0),
                (CLOSE_QUIT_W, 4.0),
                (Z_DESKTOP_W, 3.0),
                (Z_NORMAL_W, 2.0),
                (Z_TOP_W, 2.0),
            ] {
                assert!((w - chars * 14.0) * 0.5 >= 12.0, "w={w} chars={chars}");
            }
        }
        let g = geometry(&Layout::new(992.0, 672.0));
        assert_eq!(g.panels[0], Rect::new(80.0, 98.0, 896.0, 152.0));
        assert_eq!(g.panels[1], Rect::new(80.0, 266.0, 896.0, 152.0));
        assert_eq!(g.panels[2], Rect::new(80.0, 434.0, 896.0, 116.0));
        assert_eq!(g.panels[3], Rect::new(80.0, 566.0, 896.0, 108.0));
        assert_eq!(g.city_input, Rect::new(628.0, 452.0, 160.0, 32.0));
        assert_eq!(g.search_button, Rect::new(796.0, 452.0, 68.0, 32.0));
        assert_eq!(g.auto_button, Rect::new(872.0, 452.0, 88.0, 32.0));
        assert_eq!(g.hotkey_reset, Rect::new(864.0, 506.0, 96.0, 32.0));
        assert_eq!(g.auto_check_row.slot, Rect::new(96.0, 638.0, 864.0, 24.0));
    }

    #[test]
    fn settings_scroll_exposes_bottom_and_matches_viewport_top_98() {
        for h in [670.0_f32, 672.0] {
            let l = Layout::new(992.0, h);
            let s = scroll_spec(&l);
            let g = geometry(&l);
            assert_eq!(s.viewport, Rect::new(64.0, 98.0, 928.0, h - 98.0));
            assert_eq!(s.content_top, 98.0);
            assert_eq!(s.content_bottom, 690.0);
            assert_eq!(s.max(), 690.0 - h);
            let dy = s.display_dy(s.clamp(st_bottom_probe()), 0.0);
            let last = s.map_rect(g.auto_check_row.label, dy);
            assert!(last.y >= s.viewport.y && last.bottom() <= s.viewport.bottom());
            let sw = s.map_rect(g.auto_check_switch, dy);
            assert!(sw.bottom() <= s.viewport.bottom() && sw.y >= s.viewport.y);
            assert_eq!(s.fade_strength(s.max()), 0.0);
        }
        let tall = Layout::new(992.0, 900.0);
        assert_eq!(scroll_spec(&tall).max(), 0.0);
    }

    // 探针只用来把目标滚动值写成足够大的有限数，验证 clamp 到 max 的落点。
    fn st_bottom_probe() -> f32 {
        9999.0
    }

    /// 用真实微软雅黑度量所有固定按钮/分段文案：可用水平内边距 >= GAP_M=12。
    /// 纯几何的宽度常量不是拍脑袋：字宽由 DWrite 量，改动文案/宽度时这里会先报错。
    #[test]
    fn every_button_label_keeps_at_least_12px_side_padding() {
        let Ok(te) = TextEngine::from_system("Microsoft YaHei") else {
            return; // 非 Windows 宿主无系统字体，真机验证由 Windows 测试承担
        };
        let cases = [
            ("搜索中", SEARCH_W),
            ("自动检测", AUTO_W),
            ("定位中…", AUTO_W),
            ("重新录制", HOTKEY_RESET_W),
            ("按下组合…", HOTKEY_RESET_W),
            ("下载更新", UPDATE_BUTTON_W),
            ("检查更新", UPDATE_BUTTON_W),
            ("隐藏到托盘", CLOSE_TRAY_W),
            ("退出程序", CLOSE_QUIT_W),
            ("桌面层", Z_DESKTOP_W),
            ("常规", Z_NORMAL_W),
            ("置顶", Z_TOP_W),
            ("1 条", PERAPP_W),
            ("2 条", PERAPP_W),
            ("3 条", PERAPP_W),
        ];
        for (label, w) in cases {
            let (tw, _) = te.measure(&TextRole::Button.spec(label), 0.0);
            let padding = (w - tw) * 0.5;
            assert!(
                padding >= theme::GAP_M - 0.05,
                "按钮文案「{label}」实测宽 {tw:.2}px，盒宽 {w}px，单侧仅 {padding:.2}px"
            );
        }
    }
}
