//! Dock 页（B3 v3）：固定页头 + 独立滚动正文。
//!
//! 全部几何由本文件的真实行模型推导：预览外框 98..312（舞台 98..240），左右控制卡
//! 从 324 到 `CONTENT_BOTTOM`；绘制、命中、滚动上限、渐隐和 EDIT 跟随都消费同一份
//! `ScrollSpec`/`DockMetrics`/`DockControls`，不再各自复制坐标。

use minicard_draw::color::Palette;
use minicard_draw::image::Image;
use minicard_draw::text::TextEngine;
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable};
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;

use crate::desk::{
    d, fill, mix, r, slider_thumb_top, stroke, switch, text, text_aligned, SLIDER_TRACK_H,
};
use crate::icons::{self, Icon};
use crate::imgcache;
use crate::layout::Layout;
use crate::scroll::ScrollSpec;
use crate::state::MainState;
use crate::theme;

pub const ID_DOCK_ADD: u32 = 300;
pub const ID_ENABLE: u32 = 301;
pub const ID_PIN: u32 = 302;
pub const ID_HIDE_ICONS: u32 = 305;
pub const ID_NOTIFY: u32 = 306;
pub const ID_SIZE: u32 = 307;
pub const ID_MAG: u32 = 308;
/// 系统状态区三开关（E 段，与 `config::Dock::sys_*` 一一对应）。
pub const ID_SYS_AUDIO: u32 = 309;
pub const ID_SYS_NETWORK: u32 = 310;
pub const ID_SYS_BATTERY: u32 = 311;
/// 固定页头：标题 30..62、副标题 64..84；正文视口从副标题下方 92 开始。
pub const HEADER_TITLE_Y: f32 = 30.0;
pub const HEADER_SUBTITLE_Y: f32 = 64.0;
pub const VIEWPORT_TOP: f32 = 92.0;
/// 预览外框 98..312（舞台 98..240 为透明洞），标题/旁注/控制卡按紧凑节奏排。
pub const PREVIEW_TOP: f32 = 98.0;
pub const PREVIEW_H: f32 = 214.0;
pub const STAGE_H: f32 = 142.0;
pub const STAGE_BOTTOM: f32 = PREVIEW_TOP + STAGE_H;
pub const PREVIEW_TITLE_Y: f32 = 248.0;
pub const PREVIEW_INFO_Y: f32 = 250.0;
pub const PREVIEW_NOTE_Y: f32 = 276.0;
pub const CARDS_TOP: f32 = 324.0;
/// 紧凑行：首行=卡顶+8、节拍54；最后一行电量 710，说明底 752。
pub const COMPACT_ROW_PITCH: f32 = 54.0;
pub const ROW_HINT_DY: f32 = 22.0;
pub const ROW_BLOCK_H: f32 = 42.0;
pub const ROW_SEP_DY: f32 = 47.0;
/// 左卡 8 行（含静态自动避让说明）的末块底 + 16 = 768。右卡最后一行说明底 752
/// 也在 768 内，因此这是两边真实行模型推导出的唯一内容底。
pub const CONTENT_BOTTOM: f32 = CARDS_TOP + 8.0 + 7.0 * COMPACT_ROW_PITCH + ROW_BLOCK_H + 16.0;
pub const CARD_H: f32 = CONTENT_BOTTOM - CARDS_TOP;
pub const SLIDER_ROW1_Y: f32 = CARDS_TOP + 16.0;
pub const SLIDER_ROW_PITCH: f32 = 92.0;
pub const SLIDER_TRACK_DY: f32 = 30.0;
pub const SLIDER_HIT_H: f32 = 32.0;
pub const PREVIEW_HINT: &str = "示意图标，实际数据以桌面 Dock 为准";

pub const ID_ICON0: u32 = 340;
/// 主界面 Dock 页最多画/命中/可点击的图标数。绘制、命中、native 点击共用这一张表；
/// 24 个图标占 `340..364`，与 `ID_DOCK_ADD(300..312)`、设置页 500+ 不重叠。
pub const MAX_ICONS: u32 = 24;

/// 一套滑杆的绘制轨道与命中/拖动区：轨道高 4，命中为轨道中心上下各 16、左右各外扩 8。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SliderSpec {
    pub track: minicard_ui::Rect,
    pub hit: minicard_ui::Rect,
}

impl SliderSpec {
    pub fn from_track(track: minicard_ui::Rect) -> Self {
        let hit = minicard_ui::Rect::new(
            track.x - 8.0,
            track.y + track.h * 0.5 - SLIDER_HIT_H * 0.5,
            track.w + 16.0,
            SLIDER_HIT_H,
        );
        Self { track, hit }
    }

    /// 指针 x → 0..1（出界按端点夹取）；命中宽度与轨道同源。
    pub fn fraction(&self, x: f32) -> f32 {
        ((x - self.track.x) / self.track.w.max(1.0)).clamp(0.0, 1.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockRow {
    pub id: Option<u32>,
    pub y: f32,
    pub title: &'static str,
    pub hint: &'static str,
}

/// 左卡真实行模型（绘制、命中、末行可达测试共用，不再另写一套 y）。
pub fn left_rows() -> [DockRow; 8] {
    let y = |i: usize| CARDS_TOP + 8.0 + i as f32 * COMPACT_ROW_PITCH;
    [
        DockRow { id: Some(ID_ENABLE), y: y(0), title: "启用 Dock", hint: "在桌面底部显示玻璃启动栏" },
        DockRow { id: Some(ID_PIN), y: y(1), title: "固定位置", hint: "固定后拖动不会移动 Dock" },
        DockRow { id: None, y: y(2), title: "自动避让", hint: "普通窗口最大化时自动下潜，鼠标碰到屏幕底部再出现。" },
        DockRow { id: Some(ID_HIDE_ICONS), y: y(3), title: "隐藏系统桌面图标", hint: "让 Dock 代替桌面那堆快捷方式" },
        DockRow { id: Some(ID_NOTIFY), y: y(4), title: "通知融合", hint: "右端常驻铃铛；新通知在 Dock 上方提示，点铃铛查看" },
        DockRow { id: Some(ID_SYS_AUDIO), y: y(5), title: "音频状态", hint: "右端显示音量格；点按打开声音面板调音量与设备" },
        DockRow { id: Some(ID_SYS_NETWORK), y: y(6), title: "网络状态", hint: "右端显示 Wi-Fi / 有线 / 未连接" },
        DockRow { id: Some(ID_SYS_BATTERY), y: y(7), title: "电量状态", hint: "只在笔记本上出现；台式机自动隐藏" },
    ]
}

/// 右卡尺寸预览的图标几何说明（行模型测试用）。
pub const SIZE_ICON_Y: f32 = 554.0;
pub const SIZE_LABEL_Y: f32 = 526.0;
pub const SYS_LABEL_Y: f32 = 626.0;
pub const SYS_LINES: [&str; 5] = [
    "左边的三项开关决定 Dock 右端常驻哪些格子：",
    "音频看音量档位，网络看 Wi-Fi / 有线 / 未连接，",
    "电量看剩余百分比（无电池的机器不出现）。",
    "点音频、网络、电量格可打开对应页面并操作。",
    "上面的预览只是示意图，不显示真实数值。",
];
pub const SYS_FIRST_LINE_Y: f32 = 652.0;
pub const SYS_LINE_PITCH: f32 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockControls {
    pub left: minicard_ui::Rect,
    pub right: minicard_ui::Rect,
    pub switch_x: f32,
    pub size_slider: SliderSpec,
    pub mag_slider: SliderSpec,
    pub header: minicard_ui::Rect,
    pub add_button: minicard_ui::Rect,
}

pub fn controls(l: &Layout) -> DockControls {
    let left = minicard_ui::Rect::new(l.dock_left_x(), CARDS_TOP, l.panel_x() + 424.0 - l.dock_left_x(), CARD_H);
    let rx = l.dock_right_x();
    let rw = l.dock_right_w();
    let right = minicard_ui::Rect::new(rx, CARDS_TOP, rw, CARD_H);
    let track_w = (rw - 32.0).max(40.0);
    let track_x = rx + 16.0;
    let row1_track_y = SLIDER_ROW1_Y + SLIDER_TRACK_DY;
    let row2_track_y = SLIDER_ROW1_Y + SLIDER_ROW_PITCH + SLIDER_TRACK_DY;
    let add_x = l.dock_add_btn_x();
    DockControls {
        left,
        right,
        switch_x: left.x + 378.0,
        size_slider: SliderSpec::from_track(minicard_ui::Rect::new(track_x, row1_track_y, track_w, SLIDER_TRACK_H)),
        mag_slider: SliderSpec::from_track(minicard_ui::Rect::new(track_x, row2_track_y, track_w, SLIDER_TRACK_H)),
        header: minicard_ui::Rect::new(64.0, 30.0, (l.w - 64.0).max(0.0), VIEWPORT_TOP - 30.0),
        add_button: minicard_ui::Rect::new(add_x, 38.9, 109.0, 34.0),
    }
}

pub fn scroll_spec(l: &Layout) -> ScrollSpec {
    ScrollSpec::new(
        minicard_ui::Rect::new(
            64.0,
            VIEWPORT_TOP,
            (l.w - 64.0).max(0.0),
            (l.h - VIEWPORT_TOP).max(0.0),
        ),
        PREVIEW_TOP,
        CONTENT_BOTTOM,
    )
}

/// `mainui` 导出的唯一定位来源：视口、内容底/可滚上限、当前显示偏移、固定页头/按钮。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockMetrics {
    pub spec: ScrollSpec,
    pub header: minicard_ui::Rect,
    pub add_button: minicard_ui::Rect,
    pub display_offset: f32,
    pub controls: DockControls,
}

/// 绘制/命中每帧调用一次：目标先由同一 `ScrollSpec` 夹取，再取页面滚动补间当前值。
pub fn metrics(l: &Layout, target_scroll: f32) -> DockMetrics {
    let spec = scroll_spec(l);
    let target = spec.clamp(target_scroll);
    let display_offset = crate::anim::tween(crate::anim::SCROLL_NS, target, 0.18);
    let controls = controls(l);
    DockMetrics {
        spec,
        header: controls.header,
        add_button: controls.add_button,
        display_offset,
        controls,
    }
}

/// 尺寸规整到合法四档（非法旧配置不会把滑轨/预览画出界）；放大强度夹到 0..100。
pub fn normalize_dock_size(v: u32) -> u32 {
    const VALID: [u32; 4] = [32, 40, 48, 56];
    *VALID
        .iter()
        .min_by_key(|&&x| (x as i32 - v as i32).abs())
        .unwrap_or(&48)
}

type Rgb = (u8, u8, u8);
const BG: Rgb = theme::BG;
const PANEL: Rgb = (255, 255, 255);
const LINE: Rgb = (227, 229, 233);
const LINE_SOFT: Rgb = (239, 241, 244);
const FG: Rgb = (28, 32, 39);
const MUTED: Rgb = theme::MUTED;
const MUTED2: Rgb = theme::MUTED2;

pub(crate) fn app_icon(
    g: &Gfx,
    te: &TextEngine,
    icon: Option<&Image>,
    name: &str,
    x: f32,
    y: f32,
    size: f32,
) -> Result<()> {
    if let Some(img) = icon {
        if imgcache::draw_cover(g, img, d(x, y, size, size), size * 0.26).is_ok() {
            return Ok(());
        }
    }
    // 没有图标：首字母占位（不冒充品牌图标）。
    // 字重跟主窗统一 400：这是「图标里的一个字」，不是文字层级；白字压深底，
    // 400 在 20px 仍然清楚，不再为它保留粗体渲染路径。
    let initial = name
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    let bg = (72, 82, 96);
    fill(g, x, y, size, size, size * 0.26, bg)?;
    text(
        g,
        te,
        &initial,
        size * 0.42,
        size * 0.56,
        400,
        x + size * 0.28,
        y + size * 0.20,
        size * 0.5,
        size * 0.56,
        (255, 255, 255),
    )?;
    Ok(())
}

/// 预览舞台（页内坐标）：`(x, y, w, h)`。
///
/// `desk::paint_body` 进滚动图层**之前**要用它把这块挖成透明洞，让主窗 WUC 背板
/// （当前桌面 + 同一档 blur）透上来；`paint_content` 自己不再挖洞 —— 在
/// `push_clip_round` 图层里用 COPY 只会清图层，合成时又被页面底色盖回去。
pub fn preview_stage(l: &Layout) -> (f32, f32, f32, f32) {
    (l.panel_x(), PREVIEW_TOP, l.panel_w(), STAGE_H)
}

/// 预览的页内布局：把桌面 Dock 的**窗内几何**整体缩放进 stage。
///
/// 口径（P0-1「数据/绘制/命中只有一套」）：
/// - 数据 = `config` 的 `Dock`，只把「尺寸 / 放大强度 / 通知融合」换成控件当前状态
///   （拖滑杆即时预览，松手保存后桌面 Dock 与这里逐像素一致）；
/// - 几何/绘制 = `minicard_cards::dock` 的 `Tokens::dock` / `geo` / `paint_inner`；
/// - 命中 = `dock::hit_rect` 的同一份窗内盒，经 `origin + scale×` 换到页内。
pub struct DockPreview {
    /// 覆盖了控件状态的 Dock（与保存后的桌面 Dock 同一份语义）
    pub dock: minicard_core::config::Dock,
    pub t: minicard_cards::dock::Tokens,
    pub geo: minicard_cards::dock::Geo,
    /// 等比缩放：stage 比 Dock 窗窄时缩小，绝不放大（`min(1, stage_w / t.w)`）
    pub scale: f32,
    /// 页内坐标 = origin + scale × 窗内坐标
    pub origin: (f32, f32),
    /// 条在页内的矩形（挖洞/描边用）
    pub bar: D2D_RECT_F,
}

impl DockPreview {
    pub fn map_x(&self, x: f32) -> f32 {
        self.origin.0 + x * self.scale
    }

    pub fn map_y(&self, y: f32) -> f32 {
        self.origin.1 + y * self.scale
    }

    /// 第 `i` 个图标的命中盒（页内坐标，与桌面 Dock 的 `hit_rect` 同源）。
    pub fn icon_hit_rect(&self, i: usize) -> minicard_ui::Rect {
        let h = minicard_cards::dock::hit_rect(&self.t, &self.geo, i);
        minicard_ui::Rect::new(
            self.map_x(h.left),
            self.map_y(h.top),
            (h.right - h.left) * self.scale,
            (h.bottom - h.top) * self.scale,
        )
    }

    /// 页内点 → Dock 下标（与桌面 Dock 同一个 `dock::hit`）。
    pub fn index_at(&self, x: f32, y: f32) -> Option<usize> {
        if self.scale <= 0.0 {
            return None;
        }
        minicard_cards::dock::hit(
            &self.t,
            &self.geo,
            (x - self.origin.0) / self.scale,
            (y - self.origin.1) / self.scale,
        )
    }
}

/// 由 config 的 Dock + 控件状态算出预览布局（纯函数，单测直接跑）。
///
/// 垂直位置：条落在 stage 里原「条区域」（距 stage 顶 49.2、高 64）的中线上，
/// 这样尺寸从 32 档到 56 档变化时上下对称，不会一边贴边。
pub fn preview_layout(
    cfg: &minicard_core::config::Dock,
    size: u32,
    mag: u32,
    notify: bool,
    sys_audio: bool,
    sys_network: bool,
    sys_battery: bool,
    stage: (f32, f32, f32, f32),
) -> DockPreview {
    let mut dock = cfg.clone();
    dock.size = normalize_dock_size(size) as u8;
    dock.mag = mag.min(100) as u8;
    dock.notify = notify;
    dock.sys_audio = sys_audio;
    dock.sys_network = sys_network;
    dock.sys_battery = sys_battery;
    // 绘制/命中/图标数组全部只认前 MAX_ICONS 项，底层不会再多画可见却点不到的图标。
    dock.items.truncate(MAX_ICONS as usize);
    // 预览电量格按「有电池」占位（示意图，不读真实 has_battery）：Tokens::dock 内部如此解析
    let t = minicard_cards::dock::Tokens::dock(&dock);
    // 预览是**静止态**：与桌面 Dock 静置（指针不在）那一帧同口径，不做放大
    let geo = t.geo(&dock, None, 0.0);
    let scale = (stage.2 / t.w).min(1.0);
    let bar_w = (geo.bar.right - geo.bar.left) * scale;
    let bar_h = t.bar_h * scale;
    let bar_left = stage.0 + (stage.2 - bar_w) / 2.0;
    let bar_top = stage.1 + 81.2 - bar_h / 2.0;
    let origin = (
        bar_left - geo.bar.left * scale,
        bar_top - geo.bar.top * scale,
    );
    DockPreview {
        dock,
        t,
        geo,
        scale,
        origin,
        bar: D2D_RECT_F {
            left: bar_left,
            top: bar_top,
            right: bar_left + bar_w,
            bottom: bar_top + bar_h,
        },
    }
}

/// 固定页头：标题、副标题和「添加应用」入口都在正文滚动层之外，任何滚动位置都不动。
pub fn paint_header(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    l: &Layout,
    hits: &mut HitTable,
) -> Result<()> {
    let accent = (st.accent[0], st.accent[1], st.accent[2]);
    let c = controls(l);
    // 页头不透底：滚动正文在自己的视口里被裁切，页头底色再明确隔开一条。
    fill(g, c.header.x, c.header.y, c.header.w, c.header.h, 0.0, BG)?;
    text(
        g, te, "Dock", theme::FS_PAGE_TITLE, theme::LH_PAGE_TITLE, 400,
        l.x, HEADER_TITLE_Y, 300.0, theme::LH_PAGE_TITLE, FG,
    )?;
    text(
        g, te, "桌面底部的一条玻璃启动栏", theme::FS_HINT, theme::LH_HINT, 400,
        l.x, HEADER_SUBTITLE_Y, 500.0, theme::LH_HINT, MUTED,
    )?;
    let b = c.add_button;
    let add_h = crate::anim::hover(ID_DOCK_ADD, st.hover == Some(ID_DOCK_ADD));
    let add_bg = mix(theme::primary_bg(accent), (255, 255, 255), 0.10 * add_h);
    let add_bg = if st.pressed == Some(ID_DOCK_ADD) {
        mix(add_bg, (20, 26, 34), 0.18)
    } else {
        add_bg
    };
    fill(g, b.x, b.y, b.w, b.h, 8.0, add_bg)?;
    icons::draw(g, Icon::Plus, b.x + 12.0, b.y + 10.0, 14.0, (255, 255, 255), 1.6)?;
    text(
        g, te, "添加应用", theme::FS_BUTTON, theme::LH_BUTTON, 400,
        b.x + 32.0, b.y + (b.h - theme::LH_BUTTON) * 0.5, 72.0, theme::LH_BUTTON,
        (255, 255, 255),
    )?;
    hits.push(Hit { id: ID_DOCK_ADD, rect: b, clip: None, z: 200 });
    Ok(())
}

/// 只画 Dock 页正文；调用方（desk.rs）在页头下方的独立视口内裁剪并施加唯一显示偏移，
/// 固定页头用 [`paint_header`] 另画。命中与绘制共用同一坐标和偏移。
pub fn paint_content(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    data: &crate::data::PreviewData,
    l: &Layout,
    hits: &mut HitTable,
    outer_dy: f32,
) -> Result<()> {
    let accent = (st.accent[0], st.accent[1], st.accent[2]);
    let c = controls(l);
    let px = l.panel_x();
    let dw = l.panel_w();

    // ── 预览外框 98..312：舞台 98..240 是透明洞，底部 meta 区铺白；标题/旁注均在面板内 ──
    g.push_clip_round(d(px, PREVIEW_TOP, dw, PREVIEW_H), theme::R_PANEL)?;
    fill(g, px, STAGE_BOTTOM, dw, PREVIEW_H - STAGE_H, 0.0, PANEL)?;
    g.pop_clip_round();

    let stage = preview_stage(l);
    let lay = preview_layout(
        &data.dock,
        st.dock_size,
        st.dock_mag,
        st.dock_notify,
        st.dock_sys_audio,
        st.dock_sys_network,
        st.dock_sys_battery,
        stage,
    );
    g.push_clip_round_hole(
        d(stage.0, stage.1, stage.2, stage.3),
        12.0,
        lay.bar,
        (lay.t.radius * lay.scale).max(0.0),
    )?;
    theme::fill_a(g, d(stage.0, stage.1, stage.2, stage.3), 12.0, (245, 248, 252), 0.24)?;
    g.pop_clip_round();
    stroke(g, px, PREVIEW_TOP, dw, PREVIEW_H, theme::R_PANEL, LINE, 1.0)?;
    stroke(g, stage.0, stage.1, stage.2, stage.3, 12.0, LINE, 1.0)?;

    let pal = Palette::new(st.glass_thickness as f32, false)
        .with_dark_text(!st.text_light)
        .with_accent([accent.0, accent.1, accent.2])
        .with_glass_dark(st.theme_dark);
    let bitmaps: Vec<Option<ID2D1Bitmap1>> = data
        .dock_icons
        .iter()
        .take(MAX_ICONS as usize)
        .map(|o| {
            o.as_ref().and_then(|img| minicard_draw::image::bitmap(g, img).ok())
        })
        .collect();
    let refs: Vec<Option<&ID2D1Bitmap1>> = bitmaps.iter().map(|o| o.as_ref()).collect();
    let shown = lay.geo.cx.len().min(MAX_ICONS as usize);
    let badges = vec![0usize; shown];
    let badge_k = vec![1.0f32; shown];
    let notify = minicard_cards::dock::NotifyDraw {
        badges: &badges,
        badge_k: &badge_k,
        unread: 0,
        bell_k: 1.0,
        bell_rot: 0.0,
        bell_badge_k: 1.0,
        bell_hover: false,
        bell_active: false,
        ticker: None,
    };
    g.push_clip_round(d(stage.0, stage.1, stage.2, stage.3), 12.0)?;
    // `set_anim_transform` 是覆盖而非嵌套：预览的窗内→页内缩放必须把父级正文显示偏移
    // 合进平移，否则预览会停在旧位置；画完还要恢复父级偏移给后续文字/控制卡用。
    g.set_anim_transform(
        (0.0, 0.0),
        lay.scale,
        0.0,
        (lay.origin.0, lay.origin.1 + outer_dy),
    );
    let ph_net = minicard_core::sysstatus::NetState::Wifi { ssid: None };
    let ph_power = minicard_core::sysstatus::PowerState {
        has_battery: Some(true),
        percent: None,
        charging: false,
        plugged: false,
    };
    let sys_ph = minicard_cards::dock::sys_draw_placeholder(&ph_net, &ph_power);
    let drawn = minicard_cards::dock::paint_inner(
        g,
        te,
        &pal,
        &lay.t,
        &lay.dock,
        &lay.geo,
        &refs,
        &data.dock_running,
        None,
        None,
        None,
        if lay.dock.notify { Some(&notify) } else { None },
        Some(&sys_ph),
    );
    g.reset_transform();
    g.pop_clip_round();
    drawn?;
    g.set_anim_transform((0.0, 0.0), 1.0, 0.0, (0.0, outer_dy));

    // 预览的绘制与命中都只认前 MAX_ICONS 项。
    for i in 0..shown {
        hits.push(Hit {
            id: ID_ICON0 + i as u32,
            rect: lay.icon_hit_rect(i),
            clip: None,
            z: 40 + i as u32,
        });
    }
    text(
        g, te, "预览", theme::FS_SECTION, theme::LH_SECTION, 400,
        px + 16.0, PREVIEW_TITLE_Y, 80.0, theme::LH_SECTION, FG,
    )?;
    let info = format!(
        "玻璃条 {} + 放大余量 28 · {} 个应用",
        lay.t.bar_h.round() as i32,
        shown
    );
    text_aligned(
        g, te, &info, theme::FS_HINT, theme::LH_HINT, 400, 1,
        px + dw - 16.0 - 360.0, PREVIEW_INFO_Y, 360.0, theme::LH_HINT, MUTED2,
    )?;
    text(
        g, te, PREVIEW_HINT, theme::FS_HINT, theme::LH_HINT, 400,
        px + 16.0, PREVIEW_NOTE_Y, 360.0, theme::LH_HINT, MUTED2,
    )?;

    // ── 左控制卡：8 行统一紧凑行模型（静态「自动避让」无开关） ──
    fill(g, c.left.x, c.left.y, c.left.w, c.left.h, theme::R_PANEL, PANEL)?;
    stroke(g, c.left.x, c.left.y, c.left.w, c.left.h, theme::R_PANEL, LINE, 1.0)?;
    let tx = c.left.x + 16.0;
    for (i, row_def) in left_rows().iter().enumerate() {
        text(
            g, te, row_def.title, theme::FS_LABEL, theme::LH_LABEL, 400,
            tx, row_def.y, 340.0, theme::LH_LABEL, FG,
        )?;
        text(
            g, te, row_def.hint, theme::FS_HINT, theme::LH_HINT, 400,
            tx, row_def.y + ROW_HINT_DY, 360.0, theme::LH_HINT, MUTED2,
        )?;
        if let Some(id) = row_def.id {
            let on = match id {
                ID_ENABLE => st.dock_enabled,
                ID_PIN => st.dock_pin,
                ID_HIDE_ICONS => st.dock_hide_icons,
                ID_NOTIFY => st.dock_notify,
                ID_SYS_AUDIO => st.dock_sys_audio,
                ID_SYS_NETWORK => st.dock_sys_network,
                ID_SYS_BATTERY => st.dock_sys_battery,
                _ => false,
            };
            let sw = r(c.switch_x, row_def.y + 9.5, 38.0, 23.0);
            switch(g, st, id, sw.x, sw.y, on, accent)?;
            hits.push(Hit { id, rect: sw, clip: None, z: 100 });
        }
        if i + 1 < left_rows().len() {
            fill(g, tx, row_def.y + ROW_SEP_DY, c.left.w - 32.0, 1.0, 0.0, LINE_SOFT)?;
        }
    }

    // ── 右滑杆卡：与外框同高，值右对齐到 inner_right；轨道/命中同一 SliderSpec ──
    let rx = c.right.x;
    let rw = c.right.w;
    let inner_right = rx + rw - 16.0;
    fill(g, rx, c.right.y, rw, c.right.h, theme::R_PANEL, PANEL)?;
    stroke(g, rx, c.right.y, rw, c.right.h, theme::R_PANEL, LINE, 1.0)?;
    let row1 = SLIDER_ROW1_Y;
    let row2 = row1 + SLIDER_ROW_PITCH;
    text(
        g, te, "图标大小", theme::FS_LABEL, theme::LH_LABEL, 400,
        c.size_slider.track.x, row1, 200.0, theme::LH_LABEL, FG,
    )?;
    text_aligned(
        g, te, &st.dock_size.to_string(), theme::FS_META, theme::LH_META, 400, 1,
        inner_right - 80.0, row1 + 0.5, 80.0, theme::LH_META, FG,
    )?;
    let size_track = c.size_slider.track;
    let size_frac = st.dock_size.saturating_sub(32) as f32 / 24.0;
    fill(g, size_track.x, size_track.y, size_track.w, SLIDER_TRACK_H, 2.0, (229, 232, 237))?;
    fill(g, size_track.x, size_track.y, size_track.w * size_frac.clamp(0.0, 1.0), SLIDER_TRACK_H, 2.0, accent)?;
    let size_hot = st.hover == Some(ID_SIZE) || st.pressed == Some(ID_SIZE);
    for (i, v) in [32u32, 40, 48, 56].iter().enumerate() {
        let fx = size_track.x + size_track.w * i as f32 / 3.0;
        let selected = *v == st.dock_size;
        let dia = if selected && size_hot { 10.0 } else { 8.0 };
        let fy = slider_thumb_top(size_track.y, dia);
        fill(g, fx - dia * 0.5, fy, dia, dia, dia * 0.5, if selected { PANEL } else { (205, 211, 219) })?;
        stroke(
            g, fx - dia * 0.5, fy, dia, dia, dia * 0.5,
            if selected { accent } else { (205, 211, 219) }, 1.0,
        )?;
    }
    hits.push(Hit { id: ID_SIZE, rect: c.size_slider.hit, clip: None, z: 95 });
    fill(g, rx + 16.0, row1 + 81.0, rw - 32.0, 1.0, 0.0, LINE_SOFT)?;

    text(
        g, te, "放大强度", theme::FS_LABEL, theme::LH_LABEL, 400,
        c.mag_slider.track.x, row2, 200.0, theme::LH_LABEL, FG,
    )?;
    text_aligned(
        g, te, &st.dock_mag.to_string(), theme::FS_META, theme::LH_META, 400, 1,
        inner_right - 80.0, row2 + 0.5, 80.0, theme::LH_META, FG,
    )?;
    let mag_track = c.mag_slider.track;
    let mag_frac = (st.dock_mag as f32 / 100.0).clamp(0.0, 1.0);
    fill(g, mag_track.x, mag_track.y, mag_track.w, SLIDER_TRACK_H, 2.0, (229, 232, 237))?;
    fill(g, mag_track.x, mag_track.y, mag_track.w * mag_frac, SLIDER_TRACK_H, 2.0, accent)?;
    let mag_hot = st.hover == Some(ID_MAG) || st.pressed == Some(ID_MAG);
    let md = if mag_hot { 17.0 } else { 15.0 };
    let mx = mag_track.x + mag_track.w * mag_frac - md * 0.5;
    fill(g, mx, slider_thumb_top(mag_track.y, md), md, md, md * 0.5, PANEL)?;
    stroke(
        g, mx, slider_thumb_top(mag_track.y, md), md, md, md * 0.5,
        if mag_hot { accent } else { (201, 207, 216) }, 1.0,
    )?;
    hits.push(Hit { id: ID_MAG, rect: c.mag_slider.hit, clip: None, z: 95 });
    text(
        g, te, "0 = 关闭放大；50 时中心图标约 1.5 倍", theme::FS_HINT, theme::LH_HINT, 400,
        mag_track.x, row2 + 50.0, mag_track.w, theme::LH_HINT, MUTED2,
    )?;
    fill(g, rx + 16.0, row2 + 82.0, rw - 32.0, 1.0, 0.0, LINE_SOFT)?;

    text(
        g, te, "尺寸预览", theme::FS_LABEL, theme::LH_LABEL, 400,
        c.mag_slider.track.x, SIZE_LABEL_Y, 200.0, theme::LH_LABEL, FG,
    )?;
    let sz = st.dock_size as f32;
    for (i, item) in data.dock.items.iter().take(4).enumerate() {
        app_icon(
            g, te, data.dock_icons.get(i).and_then(|o| o.as_deref()), &item.name,
            c.mag_slider.track.x + i as f32 * (sz + 18.0), SIZE_ICON_Y, sz,
        )?;
    }
    if data.dock.items.is_empty() {
        text(
            g, te, "还没有 Dock 应用", theme::FS_HINT, theme::LH_HINT, 400,
            c.mag_slider.track.x, SIZE_ICON_Y + 8.0, c.mag_slider.track.w, theme::LH_HINT, MUTED2,
        )?;
    }

    fill(g, rx + 16.0, 616.0, rw - 32.0, 1.0, 0.0, LINE_SOFT)?;
    text(
        g, te, "系统状态格", theme::FS_LABEL, theme::LH_LABEL, 400,
        c.mag_slider.track.x, SYS_LABEL_Y, 200.0, theme::LH_LABEL, FG,
    )?;
    for (i, line) in SYS_LINES.iter().enumerate() {
        text(
            g, te, line, theme::FS_HINT, theme::LH_HINT, 400,
            c.mag_slider.track.x, SYS_FIRST_LINE_Y + i as f32 * SYS_LINE_PITCH,
            c.mag_slider.track.w, theme::LH_HINT, MUTED2,
        )?;
    }
    Ok(())
}


#[cfg(test)]
mod tests {
    use super::*;
    use minicard_core::config::{Dock, DockItem};

    /// 0.1.5 实测的预览 stage：panel_x=85、宽 878、y=98.8、高 142
    const STAGE: (f32, f32, f32, f32) = (85.0, 98.8, 878.0, 142.0);

    fn dock_of(n: usize) -> Dock {
        let mut d = Dock::default();
        d.size = 48;
        d.mag = 50;
        d.notify = false;
        d.items = (0..n)
            .map(|i| DockItem {
                name: format!("应用{i}"),
                path: format!("C:/x/{i}.exe"),
                ..Default::default()
            })
            .collect();
        d
    }

    /// 图标 ID 段不能撞其它控件：添加/开关（300..308）、设置页（500+）。
    #[test]
    fn icon_ids_do_not_overlap_other_controls() {
        let icon_end = ID_ICON0 + MAX_ICONS;
        assert!(ID_ICON0 > ID_MAG, "图标段必须排在 Dock 开关之后");
        assert!(icon_end <= 500, "图标段 {ID_ICON0}..{icon_end} 不能进设置页 ID 段");
        assert_eq!(MAX_ICONS, 24);
        assert_eq!(icon_end, 364);
    }

    /// P0-1：预览命中与桌面 Dock 同一份几何 —— 每个图标盒心都命中自己那个下标。
    #[test]
    fn 预览命中逐项落在自己下标上() {
        let d = dock_of(16);
        let lay = preview_layout(&d, 48, 50, false, false, false, false, STAGE);
        assert!(lay.scale < 1.0, "16 项在 878 宽的 stage 里必须缩放");
        assert_eq!(lay.geo.cx.len(), 16);
        for i in 0..16 {
            let h = lay.icon_hit_rect(i);
            let (cx, cy) = (h.x + h.w / 2.0, h.y + h.h / 2.0);
            assert_eq!(lay.index_at(cx, cy), Some(i), "第 {i} 个图标盒心");
        }
        // 条外（stage 左上角）不误命中
        assert_eq!(lay.index_at(STAGE.0 + 4.0, STAGE.1 + 4.0), None);
    }

    /// 条永远在 stage 内部，且宽高按同一比例缩（不会一边贴边）。
    #[test]
    fn 预览条不越出舞台() {
        for n in [0usize, 1, 5, 16, 24] {
            let d = dock_of(n);
            let lay = preview_layout(&d, 48, 50, false, false, false, false, STAGE);
            assert!(lay.bar.left >= STAGE.0 - 0.01, "n={n} 左越界");
            assert!(lay.bar.right <= STAGE.0 + STAGE.2 + 0.01, "n={n} 右越界");
            assert!(lay.bar.top >= STAGE.1 && lay.bar.bottom <= STAGE.1 + STAGE.3);
            assert!(
                (lay.bar.bottom - lay.bar.top - lay.t.bar_h * lay.scale).abs() < 0.01,
                "n={n} 条高必须与缩放同比例"
            );
        }
    }

    /// 控件状态覆盖 config：滑杆值原样进布局（保存后与桌面一致），且不改传入的 config。
    #[test]
    fn 滑杆覆盖只影响预览那份副本() {
        let d = dock_of(5);
        let lay = preview_layout(&d, 56, 80, true, true, true, true, STAGE);
        assert_eq!((lay.dock.size, lay.dock.mag), (56, 80));
        assert!(lay.dock.notify, "通知融合开关要即时反映到预览");
        assert_eq!(lay.t.size, 56.0);
        assert!(lay.t.bell);
        // 原 config 不被改（布局是纯函数）
        assert_eq!((d.size, d.mag), (48, 50));
        assert!(!d.notify);
    }

    /// 空 Dock：走桌面同一套空态几何（不缩放、条宽兜到 EMPTY_MIN_W），且没有图标命中。
    #[test]
    fn 空_dock_用桌面同一套空态几何() {
        let d = dock_of(0);
        let lay = preview_layout(&d, 48, 50, false, false, false, false, STAGE);
        assert!(lay.geo.cx.is_empty());
        assert_eq!(lay.scale, 1.0);
        assert!((lay.bar.right - lay.bar.left - minicard_cards::dock::EMPTY_MIN_W).abs() < 0.01);
        assert_eq!(lay.index_at(STAGE.0 + STAGE.2 / 2.0, STAGE.1 + 81.2), None);
    }

    #[test]
    fn fixed_header_and_add_button_do_not_move_with_scroll_at_min_windows() {
        for h in [670.0_f32, 672.0] {
            let l = Layout::new(992.0, h);
            let s = scroll_spec(&l);
            let c = controls(&l);
            assert_eq!(c.header, minicard_ui::Rect::new(64.0, 30.0, 928.0, 62.0));
            assert_eq!(c.add_button, minicard_ui::Rect::new(855.0, 38.9, 109.0, 34.0));
            // `metrics` 仅用 target 影响 display_offset；固定几何与 target 无关。
            let m0 = metrics(&l, 0.0);
            let mmax = metrics(&l, s.max());
            assert_eq!(m0.header, mmax.header);
            assert_eq!(m0.add_button, mmax.add_button);
            assert_eq!(m0.controls, mmax.controls);
            assert!(s.max() > 0.0);
            assert_eq!(s.viewport.y, VIEWPORT_TOP);
            assert!(s.viewport.bottom() == h);
        }
    }

    #[test]
    fn scroll_range_is_derived_from_row_model_and_ends_exactly_at_max() {
        let l670 = Layout::new(992.0, 670.0);
        let l672 = Layout::new(992.0, 672.0);
        let s670 = scroll_spec(&l670);
        let s672 = scroll_spec(&l672);
        assert_eq!(s670.max(), 98.0);
        assert_eq!(s672.max(), 96.0);
        let tall = Layout::new(992.0, 900.0);
        assert_eq!(scroll_spec(&tall).max(), 0.0);
        assert_eq!(scroll_spec(&tall).fade_strength(0.0), 0.0);

        // 显示偏移随目标单调递增并在 max 精确夹住；不同窗口下同一行模型算出不同上限。
        let mut prev = -1.0;
        for t in [0.0, 20.0, 49.5, s670.max(), 999.0] {
            let cur = s670.clamp(t);
            assert!(cur >= prev);
            prev = cur;
        }
        assert_eq!(s670.clamp(999.0), 98.0);
        assert_eq!(s670.fade_strength(s670.max()), 0.0);
        assert!(s670.fade_strength(0.0) > 0.0);
    }

    #[test]
    fn last_battery_row_and_right_note_are_fully_visible_at_max_without_fade() {
        for h in [670.0_f32, 672.0] {
            let l = Layout::new(992.0, h);
            let s = scroll_spec(&l);
            let c = controls(&l);
            let max = s.max();
            let dy = -max; // 动画终点
            let rows = left_rows();
            let last = rows[7];
            assert_eq!(last.id, Some(ID_SYS_BATTERY));
            assert_eq!(last.title, "电量状态");
            let mapped = |y: f32, hh: f32| {
                let rr = s.map_rect(minicard_ui::Rect::new(c.left.x + 16.0, y, 360.0, hh), dy);
                rr.intersect(s.viewport)
            };
            let title = mapped(last.y, 20.0);
            let hint = mapped(last.y + 20.0 + 2.0, 20.0);
            let sw_content = r(c.switch_x, last.y + 9.5, 38.0, 23.0);
            let sw = s.map_rect(sw_content, dy);
            assert_eq!(title.h, 20.0, "标题不能被视口裁掉");
            assert_eq!(hint.h, 20.0, "说明不能被视口裁掉");
            assert_eq!(sw.h, 23.0, "开关不能被视口裁掉");
            assert!(sw.bottom() <= h && sw.y >= s.viewport.y);
            assert_eq!(s.fade_strength(max), 0.0, "到 max 渐隐必须精确为 0，不能靠 CG 盖字");

            // 模型自身：每行标题/说明不与下一行或分隔线相交；末块底保留 16 呼吸。
            for (i, row_def) in rows.iter().enumerate() {
                assert!(row_def.y + 20.0 <= row_def.y + ROW_HINT_DY, "row {i} 标题与说明重叠");
                assert!(row_def.y + ROW_HINT_DY + 20.0 < row_def.y + ROW_SEP_DY + 1.0);
                if i + 1 < rows.len() {
                    assert!(row_def.y + ROW_SEP_DY < rows[i + 1].y, "row {i} 分隔线压到下一行");
                }
            }
            assert_eq!(last.y + ROW_HINT_DY + 20.0, 752.0);
            assert_eq!(CONTENT_BOTTOM - 16.0 >= 752.0, true);
            assert_eq!(CONTENT_BOTTOM, c.left.bottom());
            assert_eq!(CONTENT_BOTTOM, c.right.bottom());

            // 右卡五行说明步距 ≥ 行高，最后一行底 752 也在内容底内。
            assert!(SYS_LINE_PITCH >= theme::LH_HINT);
            let last_line_bottom = SYS_FIRST_LINE_Y + (SYS_LINES.len() - 1) as f32 * SYS_LINE_PITCH + theme::LH_HINT;
            assert_eq!(last_line_bottom, 752.0);
            assert!(last_line_bottom <= CONTENT_BOTTOM - 16.0 + 0.01);
            assert!(SYS_LABEL_Y + theme::LH_LABEL <= SYS_FIRST_LINE_Y);
        }
    }

    #[test]
    fn dock_slider_paint_track_and_hit_drag_rect_are_one_spec() {
        let l = Layout::new(992.0, 670.0);
        let c = controls(&l);
        for (slider, row_y) in [(c.size_slider, SLIDER_ROW1_Y), (c.mag_slider, SLIDER_ROW1_Y + SLIDER_ROW_PITCH)] {
            assert_eq!(slider.track.y, row_y + SLIDER_TRACK_DY);
            assert_eq!(slider.track.h, SLIDER_TRACK_H);
            // 绘制命中 = 外壳拖动：轨道左右各 8、上下各 16。
            assert_eq!(slider.hit.x, slider.track.x - 8.0);
            assert_eq!(slider.hit.w, slider.track.w + 16.0);
            assert_eq!(slider.hit.y + slider.hit.h * 0.5, slider.track.y + slider.track.h * 0.5);
            assert_eq!((slider.hit.y, slider.hit.h), (row_y + 16.0, SLIDER_HIT_H));
            // 边缘内外和端点分数都有效，出界按端点夹取。
            assert_eq!(slider.fraction(slider.hit.x), 0.0);
            assert_eq!(slider.fraction(slider.track.x), 0.0);
            assert!(slider.fraction(slider.track.x + 1.0) > 0.0);
            assert!(slider.fraction(slider.track.right() - 1.0) < 1.0);
            assert_eq!(slider.fraction(slider.hit.right()), 1.0);
            assert_eq!(slider.fraction(-9999.0), 0.0);
            assert_eq!(slider.fraction(9999.0), 1.0);
        }
        // 通过实际 HitTable 对账：命中盒中心返回自身 ID；点轨道外 7px 仍在盒内。
        let mut hits = HitTable::default();
        hits.push(Hit { id: ID_SIZE, rect: c.size_slider.hit, clip: None, z: 95 });
        hits.push(Hit { id: ID_MAG, rect: c.mag_slider.hit, clip: None, z: 95 });
        let s = c.size_slider;
        assert_eq!(hits.hit_at(s.track.right() + 7.0, s.track.y + 2.0), Some(ID_SIZE));
        assert_eq!(hits.hit_at(s.track.x - 7.0, s.track.y + 2.0), Some(ID_SIZE));
        assert_eq!(hits.hit_at(s.track.right() + 9.0, s.track.y + 2.0), None);
    }

    #[test]
    fn dock_helpers_handle_offset_hover_and_invalid_legacy_values() {
        let l = Layout::new(992.0, 670.0);
        let c = controls(&l);
        let s = scroll_spec(&l);
        let off = 51.0;
        let dy = s.display_dy(off, 0.0);
        for row_def in left_rows().into_iter().filter_map(|r| r.id.map(|id| (id, r))) {
            let content = r(c.switch_x, row_def.1.y + 9.5, 38.0, 23.0);
            let mut hits = HitTable::default();
            hits.set_offset(0.0, dy);
            hits.set_clip(Some(s.viewport));
            hits.push(Hit { id: row_def.0, rect: content, clip: None, z: 100 });
            let drawn = s.map_rect(content, dy);
            let cx = drawn.x + drawn.w * 0.5;
            let cy = drawn.y + drawn.h * 0.5;
            if cy >= s.viewport.y && cy < s.viewport.bottom() {
                assert_eq!(hits.hit_at(cx, cy), Some(row_def.0), "滚动后静止指针必须按新命中重算 hover");
            } else {
                assert_eq!(hits.hit_at(cx, cy), None);
            }
        }
        for (raw, expect) in [(0, 32), (1, 32), (35, 32), (36, 32), (37, 40), (48, 48), (64, 56), (255, 56)] {
            assert_eq!(normalize_dock_size(raw), expect);
        }
        let d = dock_of(30);
        let lay = preview_layout(&d, 255, 180, false, false, false, false, STAGE);
        assert_eq!(lay.dock.items.len(), MAX_ICONS as usize);
        assert!(lay.geo.cx.len() <= MAX_ICONS as usize);
        assert_eq!((lay.dock.size, lay.dock.mag), (56, 100));
    }
}
