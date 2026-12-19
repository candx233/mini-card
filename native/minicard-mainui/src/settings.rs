//! 设置页（P1 第五屏）：启动/窗口/通知/城市/热键。

use minicard_draw::text::TextEngine;
use minicard_draw::layout::TextSpec;
use minicard_draw::text::{draw_text, Mode};
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable};
use windows::core::Result;

use crate::desk::{fill, mix, r, segmented, stroke, switch, text, text_aligned, SegItem};
use crate::layout::Layout;
use crate::state::MainState;
use crate::theme;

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

type Rgb = (u8, u8, u8);
const PANEL: Rgb = (255, 255, 255);
const LINE: Rgb = (227, 229, 233);
const LINE_SOFT: Rgb = (239, 241, 244);
const FG: Rgb = (22, 26, 32);
// 设置页文字在 1× 下偏灰发虚：说明/按钮/分段统一压深一档（字号不动）。
const MUTED: Rgb = (40, 48, 58);
// 行说明比按钮再浅一点，但仍明显深于旧 MUTED2(79,88,101)。
const MUTED2: Rgb = (46, 54, 65);

fn panel(g: &Gfx, x: f32, y: f32, w: f32, h: f32) -> Result<()> {
    fill(g, x, y, w, h, 14.0, PANEL)?;
    stroke(g, x, y, w, h, 14.0, LINE, 1.0)
}

fn button(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    id: u32,
    x: f32,
    y: f32,
    w: f32,
    label: &str,
) -> Result<()> {
    button_ex(g, te, st, id, x, y, w, label, false)
}

fn button_ex(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    id: u32,
    x: f32,
    y: f32,
    w: f32,
    label: &str,
    disabled: bool,
) -> Result<()> {
    if disabled {
        fill(g, x, y, w, 32.0, 7.0, (239, 242, 246))?;
        stroke(g, x, y, w, 32.0, 7.0, theme::LINE_SOFT, 1.0)?;
        return text_aligned(
            g, te, label, theme::FS_HINT, theme::LH_HINT, 400, 2,
            x, y + 6.0, w, theme::LH_HINT, theme::MUTED2,
        );
    }
    let pressed = st.pressed == Some(id);
    let h = crate::anim::hover(id, st.hover == Some(id));
    let bg = mix(PANEL, (250, 251, 252), h);
    let bg = if pressed { (236, 239, 243) } else { bg };
    fill(g, x, y, w, 32.0, 7.0, bg)?;
    stroke(g, x, y, w, 32.0, 7.0, LINE, 1.0)?;
    // 按钮文字按整宽居中（与 0.1.5 的 .btn 一致；以前 x+10 左对齐，短文案明显偏左）
    text_aligned(
        g,
        te,
        label,
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        2,
        x,
        y + 6.0,
        w,
        theme::LH_HINT,
        mix(MUTED, FG, if pressed { 1.0 } else { h }),
    )
}

/// 动态摘要允许显式省略号（固定文案不靠它过关）：超宽时真实末尾出现三点。
#[allow(clippy::too_many_arguments)]
fn text_ellipsis(
    g: &Gfx,
    te: &TextEngine,
    s: &str,
    size: f32,
    line: f32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    col: Rgb,
) -> Result<()> {
    let mut spec = TextSpec::new(s, size, line);
    spec.weight = 400;
    draw_text(g, &spec, x, y, w, h, Mode::Ellipsis, theme::color(col), te)?;
    Ok(())
}

/// 固定页头（S2）：滚动时标题不跟着走，内容在 y=90 以下滚动。
pub fn paint_header(g: &Gfx, te: &TextEngine, l: &Layout) -> Result<()> {
    fill(g, 64.0, 30.0, l.w - 64.0, 60.0, 0.0, theme::BG)?;
    text(
        g,
        te,
        "设置",
        theme::FS_PAGE_TITLE,
        theme::LH_PAGE_TITLE,
        400,
        l.x,
        30.0,
        300.0,
        theme::LH_PAGE_TITLE,
        theme::FG,
    )?;
    text(
        g,
        te,
        "启动、热键、天气城市、更新与窗口行为",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        l.x,
        64.0,
        500.0,
        theme::LH_HINT,
        MUTED,
    )
}

pub fn paint_content(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    data: &crate::data::PreviewData,
    l: &Layout,
    hits: &mut HitTable,
) -> Result<()> {
    let accent = (st.accent[0], st.accent[1], st.accent[2]);
    let px = l.panel_x();
    let dw = l.panel_w();
    let inner = l.inner_x();
    let right = l.right();
    let switch_x = right - 63.0;

    // 启动 / 窗口
    // 几何按 0.1.5 实测：面板 97.8..300，行界 165 / 232.6；每行文字块在行内垂直居中。
    panel(g, px, 97.8, dw, 202.2)?;
    text(
        g,
        te,
        "开机自动启动",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        inner,
        110.0,
        300.0,
        theme::LH_LABEL,
        FG,
    )?;
    text(
        g,
        te,
        "登录 Windows 后自动运行",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        inner,
        133.0,
        400.0,
        theme::LH_HINT,
        MUTED2,
    )?;
    switch(g, st, ID_AUTOSTART, switch_x, 120.5, st.autostart, accent)?;
    hits.push(Hit {
        id: ID_AUTOSTART,
        rect: r(switch_x, 120.5, 38.0, 23.0),
        clip: None,
        z: 90,
    });
    fill(g, inner, 165.0, dw - 32.0, 1.0, 0.0, LINE_SOFT)?;

    text(
        g,
        te,
        "关闭主窗口时",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        inner,
        177.3,
        300.0,
        theme::LH_LABEL,
        FG,
    )?;
    text(
        g,
        te,
        "最小化到托盘，卡片继续显示",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        inner,
        200.3,
        400.0,
        theme::LH_HINT,
        MUTED2,
    )?;
    let close_x = right - 201.5;
    segmented(
        g,
        te,
        st,
        accent,
        MUTED2,
        ID_CLOSE_TRAY,
        close_x,
        185.5,
        28.0,
        &[
            SegItem {
                id: ID_CLOSE_TRAY,
                label: "隐藏到托盘",
                on: st.close_to_tray,
                w: 94.5,
            },
            SegItem {
                id: ID_CLOSE_QUIT,
                label: "退出程序",
                on: !st.close_to_tray,
                w: 80.0,
            },
        ],
        hits,
    )?;
    fill(g, inner, 232.6, dw - 32.0, 1.0, 0.0, LINE_SOFT)?;

    text(
        g,
        te,
        "卡片层级",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        inner,
        244.8,
        300.0,
        theme::LH_LABEL,
        FG,
    )?;
    text(
        g,
        te,
        "桌面卡片显示在哪一层",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        inner,
        267.8,
        400.0,
        theme::LH_HINT,
        MUTED2,
    )?;
    let z_x = right - 194.5;
    segmented(
        g,
        te,
        st,
        accent,
        MUTED2,
        ID_Z_DESKTOP,
        z_x,
        253.0,
        28.0,
        &[
            SegItem {
                id: ID_Z_DESKTOP,
                label: "桌面层",
                on: st.z_desktop,
                w: 65.5,
            },
            SegItem {
                id: ID_Z_NORMAL,
                label: "常规",
                on: !st.z_desktop && !st.z_top,
                w: 51.0,
            },
            SegItem {
                id: ID_Z_TOP,
                label: "置顶",
                on: st.z_top,
                w: 51.0,
            },
        ],
        hits,
    )?;

    // 通知（面板 313.2..516.2，行界 380.8 / 448.4；文字块按 0.1.5 行内居中）
    panel(g, px, 313.2, dw, 203.0)?;
    text(
        g, te, "通知", theme::FS_LABEL, theme::LH_LABEL, 400, inner, 325.5, 300.0, theme::LH_LABEL, FG,
    )?;
    text(
        g,
        te,
        "读取 Windows 通知中心；Dock 融合时用于铃铛角标与通知面板，关闭后面板显示未启用",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        inner,
        348.0,
        dw - 118.0,
        theme::LH_HINT,
        MUTED2,
    )?;
    switch(g, st, ID_NOTIFY, switch_x, 336.0, st.notify, accent)?;
    hits.push(Hit {
        id: ID_NOTIFY,
        rect: r(switch_x, 336.0, 38.0, 23.0),
        clip: None,
        z: 90,
    });
    fill(g, inner, 380.8, dw - 32.0, 1.0, 0.0, LINE_SOFT)?;

    text(
        g,
        te,
        "显示正文",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        inner,
        393.1,
        300.0,
        theme::LH_LABEL,
        FG,
    )?;
    text(
        g,
        te,
        "关闭后每条只留标题",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        inner,
        415.6,
        400.0,
        theme::LH_HINT,
        MUTED2,
    )?;
    switch(g, st, ID_NOTIFY_BODY, switch_x, 403.5, st.notify_body, accent)?;
    hits.push(Hit {
        id: ID_NOTIFY_BODY,
        rect: r(switch_x, 403.5, 38.0, 23.0),
        clip: None,
        z: 90,
    });
    fill(g, inner, 448.4, dw - 32.0, 1.0, 0.0, LINE_SOFT)?;

    text(
        g,
        te,
        "每个应用最多",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        inner,
        460.8,
        300.0,
        theme::LH_LABEL,
        FG,
    )?;
    text(
        g,
        te,
        "超出的用鼠标滚轮翻下一组",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        inner,
        483.3,
        400.0,
        theme::LH_HINT,
        MUTED2,
    )?;
    let perapp_x = right - 174.9;
    segmented(
        g,
        te,
        st,
        accent,
        MUTED2,
        ID_PERAPP1,
        perapp_x,
        468.5,
        28.0,
        &[
            SegItem {
                id: ID_PERAPP1,
                label: "1 条",
                on: st.notify_per_app == 1,
                w: 49.3,
            },
            SegItem {
                id: ID_PERAPP2,
                label: "2 条",
                on: st.notify_per_app == 2,
                w: 49.3,
            },
            SegItem {
                id: ID_PERAPP3,
                label: "3 条",
                on: st.notify_per_app == 3,
                w: 49.3,
            },
        ],
        hits,
    )?;

    // 天气城市 / 热键（面板 529.4..663.8，行界 596.2）
    panel(g, px, 529.4, dw, 134.4)?;
    text(
        g,
        te,
        "天气城市",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        inner,
        541.3,
        300.0,
        theme::LH_LABEL,
        FG,
    )?;
    let (weather_line, weather_col) = if let Some(msg) = st.weather_lookup.message.as_deref() {
        let col = if st.weather_lookup.tone == Some(crate::state::WeatherTone::Error) {
            theme::DANGER
        } else {
            MUTED2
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
        (line, MUTED2)
    };
    text_ellipsis(
        g,
        te,
        &weather_line,
        theme::FS_HINT,
        theme::LH_HINT,
        inner,
        564.0,
        500.0,
        theme::LH_HINT,
        weather_col,
    )?;
    let city_box = crate::edit::city_box_rect(l);
    let city_style = crate::edit::EditStyle::city();
    let city_x = city_box.x;
    let city_y = city_box.y;
    let search_btn_x = right - 180.0;
    let auto_btn_x = right - 113.0;
    fill(g, city_x, city_y, city_box.w, city_box.h, city_style.radius, city_style.background)?;
    stroke(g, city_x, city_y, city_box.w, city_box.h, city_style.radius, city_style.border, 1.0)?;
    let (q, qc) = if st.city_input.is_empty() {
        ("搜索城市，如 绍兴", MUTED2)
    } else {
        (st.city_input.as_str(), FG)
    };
    // 编辑期间静态文字让位给原生 EDIT；原生框使用同一 EditSpec 的矩形/字号/底色/内边距。
    if !crate::edit::is_editing(st, crate::edit::EditTarget::City) {
        text_aligned(
            g,
            te,
            q,
            city_style.font_size_dip,
            city_style.line_height_dip,
            400,
            if city_style.align_right { 1 } else { 0 },
            city_x + city_style.pad_x_dip,
            city_y + (city_box.h - city_style.line_height_dip) * 0.5,
            city_box.w - city_style.pad_x_dip * 2.0,
            city_style.line_height_dip,
            qc,
        )?;
    }
    let busy = st.weather_lookup.is_searching();
    let auto_busy = matches!(st.weather_lookup.phase, crate::state::WeatherLookupPhase::Searching { auto: true, .. });
    if busy {
        button_ex(g, te, st, ID_CITY_SEARCH, search_btn_x, 547.0, 59.0, "搜索中", true)?;
        button_ex(
            g, te, st, ID_CITY_AUTO, auto_btn_x, 547.0, 88.0,
            if auto_busy { "定位中…" } else { "自动检测" }, true,
        )?;
    } else {
        button(g, te, st, ID_CITY_SEARCH, search_btn_x, 547.0, 59.0, "搜索")?;
        button(g, te, st, ID_CITY_AUTO, auto_btn_x, 547.0, 88.0, "自动检测")?;
    }
    hits.push(Hit {
        id: ID_CITY_INPUT,
        rect: r(city_x, 547.0, 160.0, 32.0),
        clip: None,
        z: 90,
    });
    if !busy {
        hits.push(Hit {
            id: ID_CITY_SEARCH,
            rect: r(search_btn_x, 547.0, 59.0, 32.0),
            clip: None,
            z: 90,
        });
        hits.push(Hit {
            id: ID_CITY_AUTO,
            rect: r(auto_btn_x, 547.0, 88.0, 32.0),
            clip: None,
            z: 90,
        });
    }
    fill(g, inner, 596.2, dw - 32.0, 1.0, 0.0, LINE_SOFT)?;

    text(
        g,
        te,
        "全局热键",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        inner,
        608.5,
        260.0,
        theme::LH_LABEL,
        FG,
    )?;
    text(
        g,
        te,
        "显示 / 隐藏全部卡片",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        inner,
        631.0,
        300.0,
        theme::LH_HINT,
        MUTED2,
    )?;
    let hotkey_switch_x = right - 306.0;
    switch(g, st, ID_HOTKEY, hotkey_switch_x, 619.0, st.hotkey, accent)?;
    hits.push(Hit {
        id: ID_HOTKEY,
        rect: r(hotkey_switch_x, 619.0, 38.0, 23.0),
        clip: None,
        z: 90,
    });
    // 键帽
    let keys = ["Ctrl", "+", "Alt", "+", "W"];
    let mut kx = right - 260.0;
    for k in keys {
        if k == "+" {
            text(g, te, "+", theme::FS_META, theme::LH_META, 400, kx, 621.0, 12.0, theme::LH_META, MUTED2)?;
            kx += 14.0;
        } else {
            fill(g, kx, 618.5, 34.0, 24.0, 5.0, (246, 247, 249))?;
            stroke(g, kx, 618.5, 34.0, 24.0, 5.0, LINE, 1.0)?;
            text(
                g,
                te,
                k,
                theme::FS_META,
                theme::LH_META,
                400,
                kx + 7.0,
                621.5,
                24.0,
                theme::LH_META,
                MUTED,
            )?;
            kx += 40.0;
        }
    }
    button(
        g,
        te,
        st,
        ID_HOTKEY_RESET,
        right - 113.0,
        614.5,
        88.0,
        if st.hotkey_recording {
            "按下组合…"
        } else {
            "重新录制"
        },
    )?;
    hits.push(Hit {
        id: ID_HOTKEY_RESET,
        rect: r(right - 113.0, 614.5, 88.0, 32.0),
        clip: None,
        z: 90,
    });

    // 软件更新（首屏下方，设置页可滚动）
    panel(g, px, 680.0, dw, 112.0)?;
    text(
        g,
        te,
        "软件更新",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        inner,
        692.0,
        260.0,
        theme::LH_LABEL,
        FG,
    )?;
    let status = if st.update_checking {
        if st.update_phase.is_empty() {
            "正在检查更新…".to_string()
        } else {
            st.update_phase.clone()
        }
    } else if !st.update_error.is_empty() {
        st.update_error.clone()
    } else if st.update_has_new {
        format!(
            "发现新版本 {}{}",
            st.update_latest,
            if st.update_can_update {
                " · 可当前下载安装"
            } else {
                " · 打开 Release 手动下载"
            }
        )
    } else if st.update_checked {
        "当前已是最新版本".to_string()
    } else {
        "安装包从 GitHub Release 下载".to_string()
    };
    let status_color = if st.update_error.is_empty() {
        MUTED2
    } else {
        (190, 74, 74)
    };
    text(
        g,
        te,
        &status,
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        inner,
        715.0,
        dw - 158.0,
        theme::LH_HINT,
        status_color,
    )?;
    text(
        g,
        te,
        "自动检查",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        right - 227.0,
        700.0,
        60.0,
        theme::LH_HINT,
        MUTED2,
    )?;
    let upd_switch_x = right - 159.0;
    switch(g, st, ID_UPDATE_AUTO, upd_switch_x, 699.5, st.update_auto, accent)?;
    hits.push(Hit {
        id: ID_UPDATE_AUTO,
        rect: r(upd_switch_x, 699.5, 38.0, 23.0),
        clip: None,
        z: 90,
    });
    if st.update_checking {
        let pct = st.update_progress.clamp(0.0, 100.0);
        fill(g, inner, 750.0, dw - 158.0, 6.0, 3.0, (229, 232, 237))?;
        fill(
            g,
            inner,
            750.0,
            (dw - 158.0) * pct / 100.0,
            6.0,
            3.0,
            accent,
        )?;
    } else if st.update_has_new && st.update_can_update {
        button(
            g,
            te,
            st,
            ID_UPDATE_INSTALL,
            right - 113.0,
            695.0,
            88.0,
            "下载更新",
        )?;
        hits.push(Hit {
            id: ID_UPDATE_INSTALL,
            rect: r(right - 113.0, 695.0, 88.0, 32.0),
            clip: None,
            z: 90,
        });
    } else {
        button(
            g,
            te,
            st,
            ID_UPDATE_CHECK,
            right - 113.0,
            695.0,
            88.0,
            "检查更新",
        )?;
        hits.push(Hit {
            id: ID_UPDATE_CHECK,
            rect: r(right - 113.0, 695.0, 88.0, 32.0),
            clip: None,
            z: 90,
        });
    }

    Ok(())
}
