//! 设置页（P1 第五屏）：启动/窗口/通知/城市/热键。

use minicard_draw::text::TextEngine;
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable};
use windows::core::Result;

use crate::desk::{fill, mix, r, stroke, switch, text};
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
const FG: Rgb = (28, 32, 39);
const MUTED: Rgb = theme::MUTED;
const MUTED2: Rgb = theme::MUTED2;

fn panel(g: &Gfx, x: f32, y: f32, w: f32, h: f32) -> Result<()> {
    fill(g, x, y, w, h, 14.0, PANEL)?;
    stroke(g, x, y, w, h, 14.0, LINE, 1.0)
}

#[allow(clippy::too_many_arguments)]
fn opt(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    id: u32,
    x: f32,
    y: f32,
    w: f32,
    label: &str,
    on: bool,
    accent: Rgb,
) -> Result<()> {
    let hovered = st.hover == Some(id);
    let pressed = st.pressed == Some(id);
    let bg = if on {
        if pressed {
            mix(PANEL, accent, 0.34)
        } else if hovered {
            mix(PANEL, accent, 0.18)
        } else {
            PANEL
        }
    } else if pressed {
        (232, 236, 241)
    } else if hovered {
        (240, 242, 246)
    } else {
        (246, 247, 249)
    };
    fill(g, x, y, w, 28.0, 6.0, bg)?;
    if on {
        stroke(g, x, y, w, 28.0, 6.0, LINE, 1.0)?;
    }
    text(
        g,
        te,
        label,
        13.5,
        20.0,
        500,
        x + 9.0,
        y + 3.5,
        w - 14.0,
        21.0,
        if on { theme::accent_ink(accent) } else { MUTED },
    )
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
    let hovered = st.hover == Some(id);
    let pressed = st.pressed == Some(id);
    let bg = if pressed {
        (236, 239, 243)
    } else if hovered {
        (250, 251, 252)
    } else {
        PANEL
    };
    fill(g, x, y, w, 32.0, 7.0, bg)?;
    stroke(g, x, y, w, 32.0, 7.0, LINE, 1.0)?;
    text(
        g,
        te,
        label,
        13.5,
        20.0,
        500,
        x + 10.0,
        y + 6.0,
        w - 16.0,
        20.0,
        if hovered || pressed { FG } else { MUTED },
    )
}

/// 固定页头（S2）：滚动时标题不跟着走，内容在 y=90 以下滚动。
pub fn paint_header(g: &Gfx, te: &TextEngine, l: &Layout) -> Result<()> {
    fill(g, 64.0, 30.0, l.w - 64.0, 60.0, 0.0, theme::BG)?;
    text(
        g,
        te,
        "设置",
        18.0,
        27.0,
        600,
        l.x,
        30.0,
        300.0,
        27.0,
        theme::FG,
    )?;
    text(
        g,
        te,
        "启动、热键、天气城市、更新与窗口行为",
        13.5,
        20.0,
        500,
        l.x,
        60.0,
        500.0,
        20.0,
        theme::MUTED,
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
    panel(g, px, 97.8, dw, 185.0)?;
    text(
        g,
        te,
        "开机自动启动",
        15.0,
        22.0,
        600,
        inner,
        110.0,
        300.0,
        22.0,
        FG,
    )?;
    text(
        g,
        te,
        "登录 Windows 后自动运行",
        13.5,
        20.0,
        500,
        inner,
        133.0,
        400.0,
        20.0,
        MUTED2,
    )?;
    switch(g, st, ID_AUTOSTART, switch_x, 120.5, st.autostart, accent)?;
    hits.push(Hit {
        id: ID_AUTOSTART,
        rect: r(switch_x, 120.5, 38.0, 23.0),
        clip: None,
        z: 90,
    });
    fill(g, inner, 152.0, dw - 32.0, 1.0, 0.0, LINE_SOFT)?;

    text(
        g,
        te,
        "关闭主窗口时",
        15.0,
        22.0,
        600,
        inner,
        160.0,
        300.0,
        22.0,
        FG,
    )?;
    text(
        g,
        te,
        "最小化到托盘，卡片继续显示",
        13.5,
        20.0,
        500,
        inner,
        183.0,
        400.0,
        20.0,
        MUTED2,
    )?;
    let close_x = right - 201.5;
    opt(
        g,
        te,
        st,
        ID_CLOSE_TRAY,
        close_x,
        185.5,
        94.5,
        "隐藏到托盘",
        st.close_to_tray,
        accent,
    )?;
    opt(
        g,
        te,
        st,
        ID_CLOSE_QUIT,
        close_x + 94.5,
        185.5,
        80.0,
        "退出程序",
        !st.close_to_tray,
        accent,
    )?;
    hits.push(Hit {
        id: ID_CLOSE_TRAY,
        rect: r(close_x, 185.5, 94.5, 28.0),
        clip: None,
        z: 90,
    });
    hits.push(Hit {
        id: ID_CLOSE_QUIT,
        rect: r(close_x + 94.5, 185.5, 80.0, 28.0),
        clip: None,
        z: 90,
    });
    fill(g, inner, 222.0, dw - 32.0, 1.0, 0.0, LINE_SOFT)?;

    text(
        g,
        te,
        "卡片层级",
        15.0,
        22.0,
        600,
        inner,
        230.0,
        300.0,
        22.0,
        FG,
    )?;
    text(
        g,
        te,
        "桌面卡片显示在哪一层",
        13.5,
        20.0,
        500,
        inner,
        253.0,
        400.0,
        20.0,
        MUTED2,
    )?;
    let z_x = right - 194.5;
    opt(
        g,
        te,
        st,
        ID_Z_DESKTOP,
        z_x,
        253.0,
        65.5,
        "桌面层",
        st.z_desktop,
        accent,
    )?;
    opt(
        g,
        te,
        st,
        ID_Z_NORMAL,
        z_x + 65.5,
        253.0,
        51.0,
        "常规",
        !st.z_desktop && !st.z_top,
        accent,
    )?;
    opt(
        g,
        te,
        st,
        ID_Z_TOP,
        z_x + 116.5,
        253.0,
        51.0,
        "置顶",
        st.z_top,
        accent,
    )?;
    hits.push(Hit {
        id: ID_Z_DESKTOP,
        rect: r(z_x, 253.0, 65.5, 28.0),
        clip: None,
        z: 90,
    });
    hits.push(Hit {
        id: ID_Z_NORMAL,
        rect: r(z_x + 65.5, 253.0, 51.0, 28.0),
        clip: None,
        z: 90,
    });
    hits.push(Hit {
        id: ID_Z_TOP,
        rect: r(z_x + 116.5, 253.0, 51.0, 28.0),
        clip: None,
        z: 90,
    });

    // 通知
    panel(g, px, 300.0, dw, 200.0)?;
    text(
        g, te, "通知", 15.0, 22.0, 600, inner, 312.0, 300.0, 22.0, FG,
    )?;
    text(
        g,
        te,
        "读取 Windows 通知中心；Dock 融合时用于铃铛角标与通知面板，关闭后面板显示未启用",
        13.0,
        19.0,
        500,
        inner,
        335.0,
        dw - 118.0,
        19.0,
        MUTED2,
    )?;
    switch(g, st, ID_NOTIFY, switch_x, 336.0, st.notify, accent)?;
    hits.push(Hit {
        id: ID_NOTIFY,
        rect: r(switch_x, 336.0, 38.0, 23.0),
        clip: None,
        z: 90,
    });
    fill(g, inner, 365.0, dw - 32.0, 1.0, 0.0, LINE_SOFT)?;

    text(
        g,
        te,
        "显示正文",
        15.0,
        22.0,
        600,
        inner,
        375.0,
        300.0,
        22.0,
        FG,
    )?;
    text(
        g,
        te,
        "关闭后每条只留标题",
        13.5,
        20.0,
        500,
        inner,
        398.0,
        400.0,
        20.0,
        MUTED2,
    )?;
    switch(g, st, ID_NOTIFY_BODY, switch_x, 403.5, st.notify_body, accent)?;
    hits.push(Hit {
        id: ID_NOTIFY_BODY,
        rect: r(switch_x, 403.5, 38.0, 23.0),
        clip: None,
        z: 90,
    });
    fill(g, inner, 432.0, dw - 32.0, 1.0, 0.0, LINE_SOFT)?;

    text(
        g,
        te,
        "每个应用最多",
        15.0,
        22.0,
        600,
        inner,
        442.0,
        300.0,
        22.0,
        FG,
    )?;
    text(
        g,
        te,
        "超出的用鼠标滚轮翻下一组",
        13.5,
        20.0,
        500,
        inner,
        465.0,
        400.0,
        20.0,
        MUTED2,
    )?;
    let perapp_x = right - 174.9;
    for (i, n) in [1u32, 2, 3].iter().enumerate() {
        let on = *n == st.notify_per_app;
        let x = perapp_x + i as f32 * 49.3;
        opt(
            g,
            te,
            st,
            ID_PERAPP1 + i as u32,
            x,
            468.5,
            49.3,
            &format!("{n} 条"),
            on,
            accent,
        )?;
        hits.push(Hit {
            id: ID_PERAPP1 + i as u32,
            rect: r(x, 468.5, 49.3, 28.0),
            clip: None,
            z: 90,
        });
    }

    // 天气城市 / 热键
    panel(g, px, 516.0, dw, 154.0)?;
    text(
        g,
        te,
        "天气城市",
        15.0,
        22.0,
        600,
        inner,
        524.0,
        300.0,
        22.0,
        FG,
    )?;
    let weather_line = if data.weather.empty {
        format!("手动指定 · {} · 等待天气数据", st.city)
    } else if data.weather.error {
        format!("手动指定 · {} · 数据异常，稍后重试", st.city)
    } else {
        format!(
            "手动指定 · {} · {:.0}° {} · 湿度 {}%",
            data.weather.city,
            data.weather.temp.unwrap_or(0.0),
            data.weather.air.clone().unwrap_or_else(|| "—".into()),
            data.weather.humidity.unwrap_or(0)
        )
    };
    text(
        g,
        te,
        &weather_line,
        13.0,
        19.0,
        500,
        inner,
        564.0,
        500.0,
        19.0,
        MUTED2,
    )?;
    let city_x = right - 348.0;
    let search_btn_x = right - 180.0;
    let auto_btn_x = right - 113.0;
    fill(g, city_x, 547.0, 160.0, 32.0, 7.0, (246, 247, 249))?;
    stroke(g, city_x, 547.0, 160.0, 32.0, 7.0, LINE, 1.0)?;
    let (q, qc) = if st.city_input.is_empty() {
        ("搜索城市，如 绍兴", MUTED2)
    } else {
        (st.city_input.as_str(), FG)
    };
    text(
        g,
        te,
        q,
        13.0,
        19.0,
        400,
        city_x + 12.0,
        553.0,
        140.0,
        19.0,
        qc,
    )?;
    button(g, te, st, ID_CITY_SEARCH, search_btn_x, 547.0, 59.0, "搜索")?;
    button(
        g,
        te,
        st,
        ID_CITY_AUTO,
        auto_btn_x,
        547.0,
        88.0,
        "自动检测",
    )?;
    hits.push(Hit {
        id: ID_CITY_INPUT,
        rect: r(city_x, 547.0, 160.0, 32.0),
        clip: None,
        z: 90,
    });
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
    fill(g, inner, 592.0, dw - 32.0, 1.0, 0.0, LINE_SOFT)?;

    text(
        g,
        te,
        "全局热键",
        15.0,
        22.0,
        600,
        inner,
        600.0,
        260.0,
        22.0,
        FG,
    )?;
    text(
        g,
        te,
        "显示 / 隐藏全部卡片",
        13.5,
        20.0,
        500,
        inner,
        623.0,
        300.0,
        20.0,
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
            text(g, te, "+", 12.0, 18.0, 400, kx, 621.0, 12.0, 18.0, MUTED2)?;
            kx += 14.0;
        } else {
            fill(g, kx, 618.5, 34.0, 24.0, 5.0, (246, 247, 249))?;
            stroke(g, kx, 618.5, 34.0, 24.0, 5.0, LINE, 1.0)?;
            text(
                g,
                te,
                k,
                12.0,
                18.0,
                500,
                kx + 7.0,
                621.5,
                24.0,
                18.0,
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
        15.0,
        22.0,
        600,
        inner,
        692.0,
        260.0,
        22.0,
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
        13.5,
        20.0,
        500,
        inner,
        715.0,
        dw - 158.0,
        20.0,
        status_color,
    )?;
    text(
        g,
        te,
        "自动检查",
        13.5,
        20.0,
        500,
        right - 227.0,
        700.0,
        60.0,
        20.0,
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
