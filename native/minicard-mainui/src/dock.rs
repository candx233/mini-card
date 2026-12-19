//! Dock 页：固定页头 + 独立滚动正文；全部几何由 canonical v4 行模型推导。
//!
//! 结构：页头(30..98) → 独立预览舞台(98..240，无文字媒体块) → 16 →「预览」信息面板(256..332)
//! → 16 → 两张等宽控制卡(348..836)。所有面板/行盒/控件矩形只在这里算一次，绘制、命中、
//! 滚动上限/渐隐和壳层拖动共用。

use minicard_draw::color::Palette;
use minicard_draw::image::Image;
use minicard_draw::layout::TextSpec;
use minicard_draw::text::{draw_text, Mode, TextEngine};
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable, Rect};
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;

use crate::desk::{
    d, fill, mix, slider_thumb_top, stroke, switch, text, text_aligned, text_aligned_ellipsis,
    SLIDER_TRACK_H, SWITCH_H, SWITCH_W, THUMB_MAX_R,
};
use crate::icons::{self, Icon};
use crate::imgcache;
use crate::layout::{Layout, PageHeader};
use crate::rows::{self, Separator};
use crate::scroll::ScrollSpec;
use crate::state::MainState;
use crate::theme::{self, TextRole};

pub const ID_DOCK_ADD: u32 = 300;
pub const ID_ENABLE: u32 = 301;
pub const ID_PIN: u32 = 302;
pub const ID_HIDE_ICONS: u32 = 305;
pub const ID_NOTIFY: u32 = 306;
pub const ID_SIZE: u32 = 307;
pub const ID_MAG: u32 = 308;
pub const ID_SYS_AUDIO: u32 = 309;
pub const ID_SYS_NETWORK: u32 = 310;
pub const ID_SYS_BATTERY: u32 = 311;
pub const ID_ICON0: u32 = 340;
pub const MAX_ICONS: u32 = 24;

pub const HEADER_TITLE_Y: f32 = Layout::HEADER_TITLE_Y;
pub const HEADER_SUBTITLE_Y: f32 = Layout::HEADER_SUBTITLE_Y;
pub const VIEWPORT_TOP: f32 = Layout::HEADER_BODY_TOP;
pub const PREVIEW_TOP: f32 = Layout::HEADER_BODY_TOP;
pub const STAGE_H: f32 = 142.0;
pub const STAGE_BOTTOM: f32 = PREVIEW_TOP + STAGE_H;
pub const INFO_TOP: f32 = STAGE_BOTTOM + theme::GAP_L;
pub const INFO_PAD_Y: f32 = theme::GAP_M;
pub const INFO_TITLE_H: f32 = theme::LH_SECTION;
pub const INFO_H: f32 = INFO_PAD_Y + INFO_TITLE_H + theme::GAP_S + theme::LH_HINT + INFO_PAD_Y;
pub const INFO_BOTTOM: f32 = INFO_TOP + INFO_H;
pub const CARDS_TOP: f32 = INFO_BOTTOM + theme::GAP_L;
pub const ADD_BTN_W: f32 = 108.0;
pub const LEFT_ROWS: usize = 8;
pub const TWO_LINE_ROWS_H: f32 =
    rows::PANEL_PAD_Y + rows::TWO_LINE_H + (LEFT_ROWS as f32 - 1.0) * rows::TWO_LINE_PITCH + rows::PANEL_PAD_Y;
pub const CARD_H: f32 = TWO_LINE_ROWS_H;
pub const CARDS_BOTTOM: f32 = CARDS_TOP + CARD_H;
/// 滚动内容底：最后卡片外框之下再留一个 GAP_L 呼吸带；窗口足够高时 max=0。
pub const CONTENT_BOTTOM: f32 = CARDS_BOTTOM + theme::GAP_L;
pub const PREVIEW_HINT: &str = "示意图标，实际数据以桌面 Dock 为准";
/// Dock 右卡说明段落：7 行连续行盒（同一段文字，行间不再加额外段距）。
pub const SYS_LINES: [&str; 7] = [
    "左卡后三项开关决定 Dock 右端常驻的状态格。",
    "音频格显示当前音量档位，点开可调音量与输出设备。",
    "网络格显示 Wi-Fi、有线或未连接，点开查看当前网络。",
    "电量格只在带电池的设备上出现，显示剩余百分比。",
    "没有对应硬件时，该状态格自动隐藏，不占 Dock 位置。",
    "点按状态格会打开对应面板，可在其中直接完成操作。",
    "上方图标与数值只是示意，实际内容以桌面 Dock 为准。",
];
pub const SIZE_ICONS_RESERVED: f32 = 56.0;

/// 滑杆轨道与命中/拖动区（右卡两组滑杆共用；命中区从文字堆栈底之后开始，不盖住说明）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SliderSpec {
    pub track: Rect,
    pub hit: Rect,
}

impl SliderSpec {
    pub fn new(track: Rect, hit: Rect) -> Self {
        Self { track, hit }
    }

    pub fn fraction(&self, x: f32) -> f32 {
        ((x - self.track.x) / self.track.w.max(1.0)).clamp(0.0, 1.0)
    }
}

/// 左卡真实行模型：返回绘制、命中、滚动测试共用的标签/说明/分隔线/开关矩形。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockRow {
    pub id: Option<u32>,
    pub title: &'static str,
    pub hint: &'static str,
    pub label: Rect,
    pub hint_box: Rect,
    pub center_y: f32,
    pub separator: Option<Separator>,
    pub switch: Option<Rect>,
}

pub fn left_card_rect(l: &Layout) -> Rect {
    Rect::new(l.dock_left_x(), CARDS_TOP, l.dock_left_w(), CARD_H)
}

pub fn left_rows(l: &Layout) -> [DockRow; LEFT_ROWS] {
    let left = left_card_rect(l);
    let text_x = left.x + theme::GAP_L;
    let inner_right = left.right() - theme::GAP_L;
    let switch_x = inner_right - SWITCH_W;
    let text_w = (switch_x - theme::GAP_L - text_x).max(120.0);
    let first_top = left.y + rows::PANEL_PAD_Y;
    let copies = [
        (Some(ID_ENABLE), "启用 Dock", "在桌面底部显示玻璃启动栏"),
        (Some(ID_PIN), "固定位置", "固定后拖动不会移动 Dock"),
        (None, "自动避让", "最大化时自动下潜，触底再出现"),
        (Some(ID_HIDE_ICONS), "隐藏系统桌面图标", "让 Dock 代替桌面那堆快捷方式"),
        (Some(ID_NOTIFY), "通知融合", "右端常驻铃铛，新通知在 Dock 上方提示"),
        (Some(ID_SYS_AUDIO), "音频状态", "右端显示音量格，点按打开声音面板"),
        (Some(ID_SYS_NETWORK), "网络状态", "右端显示 Wi-Fi、有线或未连接"),
        (Some(ID_SYS_BATTERY), "电量状态", "只在笔记本上出现；台式机自动隐藏"),
    ];
    std::array::from_fn(|i| {
        let (id, title, hint) = copies[i];
        let top = first_top + i as f32 * rows::TWO_LINE_PITCH;
        let label = Rect::new(text_x, top, text_w, theme::LH_LABEL);
        let hint_box = Rect::new(text_x, top + theme::LH_LABEL + theme::GAP_XS, text_w, theme::LH_HINT);
        let center_y = top + rows::TWO_LINE_H * 0.5;
        let separator = if i + 1 < LEFT_ROWS {
            Some(rows::separator(text_x, hint_box.bottom(), left.w - theme::GAP_L * 2.0))
        } else {
            None
        };
        let switch = id.map(|_| rows::centered(center_y, SWITCH_W, SWITCH_H, switch_x));
        DockRow { id, title, hint, label, hint_box, center_y, separator, switch }
    })
}

/// 右滑杆卡全部几何（与左卡同顶同底，所有内容均由 token 推到 836）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockRightGeometry {
    pub inner_x: f32,
    pub inner_right: f32,
    pub inner_w: f32,
    pub size_title: Rect,
    pub size_value: Rect,
    pub size_hint: Rect,
    pub size_slider: SliderSpec,
    pub mag_title: Rect,
    pub mag_value: Rect,
    pub mag_hint: Rect,
    pub mag_slider: SliderSpec,
    pub preview_title: Rect,
    pub preview_icons_top: f32,
    pub preview_icons_reserved: f32,
    pub sys_title: Rect,
    pub sys_lines: [Rect; 7],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockControls {
    pub left: Rect,
    pub right: Rect,
    pub switch_x: f32,
    pub size_slider: SliderSpec,
    pub mag_slider: SliderSpec,
    pub header: Rect,
    pub add_button: Rect,
}

/// 完整 Dock 页几何：绘制/命中/滚动上限/测试共用。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockGeometry {
    pub header: PageHeader,
    pub controls: DockControls,
    pub stage: Rect,
    pub info_panel: Rect,
    pub info_title: Rect,
    pub info_meta: Rect,
    pub info_hint: Rect,
    pub left_rows: [DockRow; LEFT_ROWS],
    pub right: DockRightGeometry,
}

pub fn geometry(l: &Layout) -> DockGeometry {
    let header = l.header();
    let left = left_card_rect(l);
    let right = Rect::new(l.dock_right_x(), CARDS_TOP, l.dock_right_w(), CARD_H);
    let inner_x = right.x + theme::GAP_L;
    let inner_right = right.right() - theme::GAP_L;
    let inner_w = (right.w - theme::GAP_L * 2.0).max(0.0);
    let content_top = right.y + rows::PANEL_PAD_Y;
    let meta_for_title = |title_y: f32| {
        Rect::new(
            inner_right - 60.0,
            title_y + (theme::LH_SECTION - theme::LH_META) * 0.5,
            60.0,
            theme::LH_META,
        )
    };

    // 图标大小组：SectionTitle 24 → 说明 GAP_S 20 → 轨道 GAP_M；说明右缘之上对齐。
    let size_title = rows::line(TextRole::SectionTitle, inner_x, content_top, inner_w);
    let size_value = meta_for_title(size_title.y);
    let size_hint = rows::line(TextRole::Hint, inner_x, size_title.bottom() + theme::GAP_S, inner_w);
    let size_track_x = inner_x + THUMB_MAX_R;
    let size_track_w = (inner_w - THUMB_MAX_R * 2.0).max(20.0);
    let size_track = Rect::new(
        size_track_x,
        size_hint.bottom() + theme::GAP_M,
        size_track_w,
        SLIDER_TRACK_H,
    );
    let size_hit = Rect::new(
        inner_x,
        size_track.y + SLIDER_TRACK_H * 0.5 - 14.0,
        inner_w,
        28.0,
    );
    let size_slider = SliderSpec::new(size_track, size_hit);

    // 放大强度组：与上一组之间 GAP_XL=24（卡片内两个独立大控件组）。
    let mag_title = rows::line(
        TextRole::SectionTitle,
        inner_x,
        size_track.bottom() + theme::GAP_XL,
        inner_w,
    );
    let mag_value = meta_for_title(mag_title.y);
    let mag_hint = rows::line(TextRole::Hint, inner_x, mag_title.bottom() + theme::GAP_S, inner_w);
    let mag_track = Rect::new(
        size_track_x,
        mag_hint.bottom() + theme::GAP_M,
        size_track_w,
        SLIDER_TRACK_H,
    );
    let mag_hit = Rect::new(
        inner_x,
        mag_track.y + SLIDER_TRACK_H * 0.5 - 14.0,
        inner_w,
        28.0,
    );
    let mag_slider = SliderSpec::new(mag_track, mag_hit);

    // 尺寸预览组：轨道底 + GAP_XL → 组标题；标题底 + GAP_M → 图标顶；预留最大 56px 图标。
    let preview_title = rows::line(
        TextRole::SectionTitle,
        inner_x,
        mag_track.bottom() + theme::GAP_XL,
        inner_w,
    );
    let preview_icons_top = preview_title.bottom() + theme::GAP_M;
    let preview_icons_reserved = SIZE_ICONS_RESERVED;

    // 系统状态格组：预留图标区底 + GAP_L → 标题；标题底 + GAP_S → 7 行连续说明。
    let sys_title = rows::line(
        TextRole::SectionTitle,
        inner_x,
        preview_icons_top + preview_icons_reserved + theme::GAP_L,
        inner_w,
    );
    let sys_lines = std::array::from_fn(|i| {
        rows::line(
            TextRole::Hint,
            inner_x,
            sys_title.bottom() + theme::GAP_S + i as f32 * theme::LH_HINT,
            inner_w,
        )
    });
    let right_geo = DockRightGeometry {
        inner_x,
        inner_right,
        inner_w,
        size_title,
        size_value,
        size_hint,
        size_slider,
        mag_title,
        mag_value,
        mag_hint,
        mag_slider,
        preview_title,
        preview_icons_top,
        preview_icons_reserved,
        sys_title,
        sys_lines,
    };

    let controls = DockControls {
        left,
        right,
        switch_x: inner_right - SWITCH_W,
        size_slider,
        mag_slider,
        header: l.header_band(),
        add_button: rows::button32(
            l.right() - ADD_BTN_W,
            header.title.y + theme::LH_PAGE_TITLE * 0.5,
            ADD_BTN_W,
        ),
    };
    let info_panel = Rect::new(l.panel_x(), INFO_TOP, l.panel_w(), INFO_H);
    let info_title = rows::line(
        TextRole::SectionTitle,
        l.inner_x(),
        info_panel.y + rows::PANEL_PAD_Y,
        info_panel.w - theme::GAP_L * 2.0,
    );
    let info_meta = Rect::new(
        info_panel.right() - theme::GAP_L - 360.0,
        info_title.y + (theme::LH_SECTION - theme::LH_META) * 0.5,
        360.0,
        theme::LH_META,
    );
    let info_hint = rows::line(
        TextRole::Hint,
        l.inner_x(),
        info_title.bottom() + theme::GAP_S,
        info_panel.w - theme::GAP_L * 2.0,
    );
    DockGeometry {
        header,
        controls,
        stage: Rect::new(l.panel_x(), PREVIEW_TOP, l.panel_w(), STAGE_H),
        info_panel,
        info_title,
        info_meta,
        info_hint,
        left_rows: left_rows(l),
        right: right_geo,
    }
}

pub fn controls(l: &Layout) -> DockControls {
    geometry(l).controls
}

pub fn scroll_spec(l: &Layout) -> ScrollSpec {
    ScrollSpec::new(l.body_viewport(), PREVIEW_TOP, CONTENT_BOTTOM)
}

/// `mainui` 导出的唯一定位来源：视口、内容底/可滚上限、当前显示偏移、固定页头/按钮。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockMetrics {
    pub spec: ScrollSpec,
    pub header: Rect,
    pub add_button: Rect,
    pub display_offset: f32,
    pub controls: DockControls,
}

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

/// 应用图标/占位首字母：图标内部独立绘制，字号行高不套主窗角色；间距由调用方 token 控制。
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
    let initial = name
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".into());
    fill(g, x, y, size, size, size * 0.26, (72, 82, 96))?;
    let mut spec = TextSpec::new(initial, size * 0.42, size * 0.56);
    spec.weight = 400;
    spec.spacing_em = 0.0;
    draw_text(
        g,
        &spec,
        x + size * 0.28,
        y + size * 0.20,
        size * 0.5,
        size * 0.56,
        Mode::Clip,
        theme::color(theme::PANEL),
        te,
    )
}

/// 预览舞台（正文内容坐标）：`(x, y, w, h)`。
pub fn preview_stage(l: &Layout) -> (f32, f32, f32, f32) {
    (l.panel_x(), PREVIEW_TOP, l.panel_w(), STAGE_H)
}

pub struct DockPreview {
    pub dock: minicard_core::config::Dock,
    pub t: minicard_cards::dock::Tokens,
    pub geo: minicard_cards::dock::Geo,
    pub scale: f32,
    pub origin: (f32, f32),
    pub bar: D2D_RECT_F,
}

impl DockPreview {
    pub fn map_x(&self, x: f32) -> f32 {
        self.origin.0 + x * self.scale
    }

    pub fn map_y(&self, y: f32) -> f32 {
        self.origin.1 + y * self.scale
    }

    pub fn icon_hit_rect(&self, i: usize) -> Rect {
        let h = minicard_cards::dock::hit_rect(&self.t, &self.geo, i);
        Rect::new(
            self.map_x(h.left),
            self.map_y(h.top),
            (h.right - h.left) * self.scale,
            (h.bottom - h.top) * self.scale,
        )
    }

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
    dock.items.truncate(MAX_ICONS as usize);
    let t = minicard_cards::dock::Tokens::dock(&dock);
    let geo = t.geo(&dock, None, 0.0);
    let scale = (stage.2 / t.w).min(1.0);
    let bar_w = (geo.bar.right - geo.bar.left) * scale;
    let bar_h = t.bar_h * scale;
    let bar_left = stage.0 + (stage.2 - bar_w) / 2.0;
    let bar_top = stage.1 + 81.2 - bar_h / 2.0;
    let origin = (bar_left - geo.bar.left * scale, bar_top - geo.bar.top * scale);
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

/// 固定页头：标题/副标题与「添加应用」入口都在正文滚动层之外，任何滚动位置都不动。
pub fn paint_header(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    l: &Layout,
    hits: &mut HitTable,
) -> Result<()> {
    let geo = geometry(l);
    let accent = (st.accent[0], st.accent[1], st.accent[2]);
    let band = l.header_band();
    fill(g, band.x, band.y, band.w, band.h, 0.0, theme::BG)?;
    let h = geo.header;
    text(g, te, "Dock", TextRole::PageTitle, h.title.x, h.title.y, h.title.w, theme::FG)?;
    text(
        g,
        te,
        "桌面底部的一条玻璃启动栏",
        TextRole::Hint,
        h.subtitle.x,
        h.subtitle.y,
        h.subtitle.w,
        theme::MUTED2,
    )?;
    let b = geo.controls.add_button;
    let add_h = crate::anim::hover(ID_DOCK_ADD, st.hover == Some(ID_DOCK_ADD));
    let add_bg = mix(theme::primary_bg(accent), (255, 255, 255), 0.10 * add_h);
    let add_bg = if st.pressed == Some(ID_DOCK_ADD) {
        mix(add_bg, (20, 26, 34), 0.18)
    } else {
        add_bg
    };
    fill(g, b.x, b.y, b.w, b.h, theme::R_BTN, add_bg)?;
    // 图标 14 + GAP_S 8 + 文字 56 = 78；余 30 两侧各 15（>= GAP_M）。
    let group_x = b.x + (b.w - 78.0) * 0.5;
    icons::draw(g, Icon::Plus, group_x, b.y + (b.h - 14.0) * 0.5, 14.0, theme::PANEL, 1.6)?;
    text(
        g,
        te,
        "添加应用",
        TextRole::Button,
        group_x + 14.0 + theme::GAP_S,
        b.y + (b.h - TextRole::Button.line_h()) * 0.5,
        56.0,
        theme::PANEL,
    )?;
    hits.push(Hit { id: ID_DOCK_ADD, rect: b, clip: None, z: 200 });
    Ok(())
}

/// 只画 Dock 页正文；调用方（desk.rs）在页头下方的独立视口内裁剪并施加唯一显示偏移。
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub fn paint_content(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    data: &crate::data::PreviewData,
    l: &Layout,
    hits: &mut HitTable,
    outer_dy: f32,
) -> Result<()> {
    let geo = geometry(l);
    let accent_rgb = (st.accent[0], st.accent[1], st.accent[2]);
    let c = geo.controls;
    let stage = geo.stage;

    // 预览舞台是独立媒体块：透明洞中叠轻纱；Dock 条本身留出圆角洞。
    let lay = preview_layout(
        &data.dock,
        st.dock_size,
        st.dock_mag,
        st.dock_notify,
        st.dock_sys_audio,
        st.dock_sys_network,
        st.dock_sys_battery,
        (stage.x, stage.y, stage.w, stage.h),
    );
    g.push_clip_round_hole(
        d(stage.x, stage.y, stage.w, stage.h),
        theme::R_PANEL,
        lay.bar,
        (lay.t.radius * lay.scale).max(0.0),
    )?;
    theme::fill_a(g, d(stage.x, stage.y, stage.w, stage.h), theme::R_PANEL, (245, 248, 252), 0.24)?;
    g.pop_clip_round();
    stroke(g, stage.x, stage.y, stage.w, stage.h, theme::R_PANEL, theme::LINE, 1.0)?;

    let pal = Palette::new(st.glass_thickness as f32, false)
        .with_dark_text(!st.text_light)
        .with_accent([accent_rgb.0, accent_rgb.1, accent_rgb.2])
        .with_glass_dark(st.theme_dark);
    let bitmaps: Vec<Option<ID2D1Bitmap1>> = data
        .dock_icons
        .iter()
        .take(MAX_ICONS as usize)
        .map(|o| o.as_ref().and_then(|img| minicard_draw::image::bitmap(g, img).ok()))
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
    g.push_clip_round(d(stage.x, stage.y, stage.w, stage.h), theme::R_PANEL)?;
    // 预览内部叠缩放/平移；必须把正文显示偏移一起合入再恢复，否则预览停在旧位置。
    g.set_anim_transform((0.0, 0.0), lay.scale, 0.0, (lay.origin.0, lay.origin.1 + outer_dy));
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
    for i in 0..shown {
        hits.push(Hit {
            id: ID_ICON0 + i as u32,
            rect: lay.icon_hit_rect(i),
            clip: None,
            z: 40 + i as u32,
        });
    }

    // ── 预览信息面板 ────────────────────────────────────────────────────────
    let p = geo.info_panel;
    fill(g, p.x, p.y, p.w, p.h, theme::R_PANEL, theme::PANEL)?;
    stroke(g, p.x, p.y, p.w, p.h, theme::R_PANEL, theme::LINE, 1.0)?;
    text(g, te, "预览", TextRole::SectionTitle, geo.info_title.x, geo.info_title.y, geo.info_title.w, theme::FG)?;
    let info = format!(
        "玻璃条 {} + 放大余量 28 · {} 个应用",
        lay.t.bar_h.round() as i32,
        shown
    );
    text_aligned_ellipsis(
        g,
        te,
        &info,
        TextRole::Meta,
        1,
        geo.info_meta.x,
        geo.info_meta.y,
        geo.info_meta.w,
        theme::MUTED,
    )?;
    text(g, te, PREVIEW_HINT, TextRole::Hint, geo.info_hint.x, geo.info_hint.y, geo.info_hint.w, theme::MUTED2)?;

    // ── 左卡：8 条两行项，线均在 16px 带里居中 ───────────────────────────────
    fill(g, c.left.x, c.left.y, c.left.w, c.left.h, theme::R_PANEL, theme::PANEL)?;
    stroke(g, c.left.x, c.left.y, c.left.w, c.left.h, theme::R_PANEL, theme::LINE, 1.0)?;
    for row in &geo.left_rows {
        if let Some(sep) = row.separator {
            fill(g, sep.rule.x, sep.rule.y, sep.rule.w, sep.rule.h, 0.0, theme::LINE_SOFT)?;
        }
        text(g, te, row.title, TextRole::Label, row.label.x, row.label.y, row.label.w, theme::FG)?;
        text(g, te, row.hint, TextRole::Hint, row.hint_box.x, row.hint_box.y, row.hint_box.w, theme::MUTED2)?;
        if let (Some(id), Some(sw)) = (row.id, row.switch) {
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
            switch(g, st, id, sw.x, sw.y, on, accent_rgb)?;
            hits.push(Hit { id, rect: sw, clip: None, z: 100 });
        }
    }

    // ── 右卡：两组滑杆 + 尺寸预览 + 系统状态说明 ──────────────────────────────
    let rr = geo.right;
    fill(g, c.right.x, c.right.y, c.right.w, c.right.h, theme::R_PANEL, theme::PANEL)?;
    stroke(g, c.right.x, c.right.y, c.right.w, c.right.h, theme::R_PANEL, theme::LINE, 1.0)?;
    text(g, te, "图标大小", TextRole::SectionTitle, rr.size_title.x, rr.size_title.y, rr.size_title.w, theme::FG)?;
    text_aligned(g, te, &st.dock_size.to_string(), TextRole::Meta, 1, rr.size_value.x, rr.size_value.y, rr.size_value.w, theme::MUTED)?;
    text(g, te, "可选 32、40、48、56 四档", TextRole::Hint, rr.size_hint.x, rr.size_hint.y, rr.size_hint.w, theme::MUTED2)?;

    let track = rr.size_slider.track;
    let size_frac = ((st.dock_size.saturating_sub(32)) as f32 / 24.0).clamp(0.0, 1.0);
    fill(g, track.x, track.y, track.w, track.h, 2.0, theme::TRACK)?;
    if size_frac > 0.0 {
        fill(g, track.x, track.y, (track.w * size_frac).max(4.0), track.h, 2.0, accent_rgb)?;
    }
    let size_hot = st.hover == Some(ID_SIZE) || st.pressed == Some(ID_SIZE);
    for (i, v) in [32u32, 40, 48, 56].iter().enumerate() {
        let fx = track.x + track.w * i as f32 / 3.0;
        let selected = *v == st.dock_size;
        let dia = if selected && size_hot { 10.0 } else { 8.0 };
        let fy = slider_thumb_top(track.y, dia);
        fill(
            g,
            fx - dia * 0.5,
            fy,
            dia,
            dia,
            dia * 0.5,
            if selected { theme::PANEL } else { theme::THUMB_LINE },
        )?;
        stroke(
            g,
            fx - dia * 0.5,
            fy,
            dia,
            dia,
            dia * 0.5,
            if selected { accent_rgb } else { theme::THUMB_LINE },
            1.0,
        )?;
    }
    hits.push(Hit { id: ID_SIZE, rect: rr.size_slider.hit, clip: None, z: 95 });

    text(g, te, "放大强度", TextRole::SectionTitle, rr.mag_title.x, rr.mag_title.y, rr.mag_title.w, theme::FG)?;
    text_aligned(g, te, &st.dock_mag.to_string(), TextRole::Meta, 1, rr.mag_value.x, rr.mag_value.y, rr.mag_value.w, theme::MUTED)?;
    text(g, te, "0 为关闭，50 时中心图标约 1.5 倍", TextRole::Hint, rr.mag_hint.x, rr.mag_hint.y, rr.mag_hint.w, theme::MUTED2)?;
    let mt = rr.mag_slider.track;
    let mag_frac = (st.dock_mag as f32 / 100.0).clamp(0.0, 1.0);
    fill(g, mt.x, mt.y, mt.w, mt.h, 2.0, theme::TRACK)?;
    if mag_frac > 0.0 {
        fill(g, mt.x, mt.y, (mt.w * mag_frac).max(4.0), mt.h, 2.0, accent_rgb)?;
    }
    let mag_hot = st.hover == Some(ID_MAG) || st.pressed == Some(ID_MAG);
    let dia = if mag_hot { 17.0 } else { 15.0 };
    let cx = mt.x + mt.w * mag_frac;
    let ty = slider_thumb_top(mt.y, dia);
    fill(g, cx - dia * 0.5, ty, dia, dia, dia * 0.5, theme::PANEL)?;
    stroke(
        g,
        cx - dia * 0.5,
        ty,
        dia,
        dia,
        dia * 0.5,
        if mag_hot { accent_rgb } else { theme::THUMB_LINE },
        1.0,
    )?;
    hits.push(Hit { id: ID_MAG, rect: rr.mag_slider.hit, clip: None, z: 95 });

    text(g, te, "尺寸预览", TextRole::SectionTitle, rr.preview_title.x, rr.preview_title.y, rr.preview_title.w, theme::FG)?;
    let sz = st.dock_size as f32;
    for (i, item) in data.dock.items.iter().take(4).enumerate() {
        app_icon(
            g,
            te,
            data.dock_icons.get(i).and_then(|o| o.as_deref()),
            &item.name,
            rr.inner_x + i as f32 * (sz + theme::GAP_L),
            rr.preview_icons_top,
            sz,
        )?;
    }
    if data.dock.items.is_empty() {
        text(g, te, "还没有 Dock 应用", TextRole::Hint, rr.inner_x, rr.preview_icons_top, rr.inner_w, theme::MUTED2)?;
    }
    text(g, te, "系统状态格", TextRole::SectionTitle, rr.sys_title.x, rr.sys_title.y, rr.sys_title.w, theme::FG)?;
    for (line, rect) in SYS_LINES.iter().zip(rr.sys_lines) {
        text(g, te, line, TextRole::Hint, rect.x, rect.y, rect.w, theme::MUTED2)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use minicard_core::config::{Dock, DockItem};

    const STAGE: (f32, f32, f32, f32) = (80.0, 98.0, 896.0, 142.0);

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

    #[test]
    fn icon_ids_do_not_overlap_other_controls() {
        let icon_end = ID_ICON0 + MAX_ICONS;
        assert!(ID_ICON0 > ID_MAG);
        assert!(icon_end <= 500);
        assert_eq!(MAX_ICONS, 24);
        assert_eq!(icon_end, 364);
    }

    #[test]
    fn 预览命中逐项落在自己下标上() {
        let d = dock_of(16);
        let lay = preview_layout(&d, 48, 50, false, false, false, false, STAGE);
        assert!(lay.scale < 1.0);
        assert_eq!(lay.geo.cx.len(), 16);
        for i in 0..16 {
            let h = lay.icon_hit_rect(i);
            let (cx, cy) = (h.x + h.w / 2.0, h.y + h.h / 2.0);
            assert_eq!(lay.index_at(cx, cy), Some(i));
        }
        assert_eq!(lay.index_at(STAGE.0 + 4.0, STAGE.1 + 4.0), None);
    }

    #[test]
    fn 预览条不越出舞台() {
        for n in [0usize, 1, 5, 16, 24] {
            let d = dock_of(n);
            let lay = preview_layout(&d, 48, 50, false, false, false, false, STAGE);
            assert!(lay.bar.left >= STAGE.0 - 0.01, "n={n}");
            assert!(lay.bar.right <= STAGE.0 + STAGE.2 + 0.01, "n={n}");
            assert!(lay.bar.top >= STAGE.1 && lay.bar.bottom <= STAGE.1 + STAGE.3);
            assert!((lay.bar.bottom - lay.bar.top - lay.t.bar_h * lay.scale).abs() < 0.01);
        }
    }

    #[test]
    fn 滑杆覆盖只影响预览那份副本() {
        let d = dock_of(5);
        let lay = preview_layout(&d, 56, 80, true, true, true, true, STAGE);
        assert_eq!((lay.dock.size, lay.dock.mag), (56, 80));
        assert!(lay.dock.notify);
        assert_eq!(lay.t.size, 56.0);
        assert!(lay.t.bell);
        assert_eq!((d.size, d.mag), (48, 50));
        assert!(!d.notify);
    }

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
    fn header_is_fixed_and_uses_the_shared_template() {
        let l = Layout::new(992.0, 672.0);
        let c = controls(&l);
        let g = geometry(&l);
        assert_eq!(g.header.title, Rect::new(80.0, 30.0, 896.0, 32.0));
        assert_eq!(g.header.subtitle, Rect::new(80.0, 70.0, 896.0, 20.0));
        assert_eq!(g.header.subtitle.y - g.header.title.bottom(), 8.0);
        assert_eq!(g.header.body_top - g.header.subtitle.bottom(), 8.0);
        assert_eq!(g.header.body_top, 98.0);
        assert_eq!(c.header, l.header_band());
        assert_eq!(c.header, Rect::new(64.0, 30.0, 928.0, 68.0));
        assert_eq!(c.add_button, Rect::new(868.0, 30.0, 108.0, 32.0));
        assert_eq!(c.add_button.y + c.add_button.h * 0.5, g.header.title.y + 16.0);
        assert_eq!(c.add_button.right(), l.right());
        assert_eq!(c.add_button.h, 32.0);
        // 108 - (14 图标 + 8 间距 + 56 文字) = 30 → 两侧各 15，>=12。
        assert!((c.add_button.w - (14.0 + theme::GAP_S + 56.0)) * 0.5 >= theme::GAP_M);
        for h in [670.0_f32, 672.0] {
            let l = Layout::new(992.0, h);
            let s = scroll_spec(&l);
            let m0 = metrics(&l, 0.0);
            let mmax = metrics(&l, s.max());
            assert_eq!(m0.header, mmax.header);
            assert_eq!(m0.add_button, mmax.add_button);
            assert_eq!(m0.controls, mmax.controls);
            assert!(s.max() > 0.0);
            assert_eq!(s.viewport, Rect::new(64.0, 98.0, 928.0, h - 98.0));
        }
    }

    #[test]
    fn dock_geometry_follows_canonical_v4_on_992_and_wide() {
        for width in [992.0_f32, 1280.0, 1920.0] {
            let l = Layout::new(width, 672.0);
            let g = geometry(&l);
            let c = g.controls;
            let rr = g.right;
            // 独立舞台 + 预览信息面板 + 16 间隔；面板上下左右与行距全部合规。
            assert_eq!(g.stage, Rect::new(l.x, 98.0, l.cw, 142.0));
            assert_eq!(g.info_panel.y - g.stage.bottom(), 16.0);
            assert_eq!(g.info_title.y - g.info_panel.y, 12.0);
            assert_eq!(g.info_hint.y - g.info_title.bottom(), 8.0);
            assert_eq!(g.info_panel.bottom() - g.info_hint.bottom(), 12.0);
            assert_eq!(g.info_panel.x, l.x);
            assert_eq!(g.info_panel.w, l.cw);
            assert_eq!(rr.size_title.y, g.info_panel.y + g.info_panel.h + 16.0 + 12.0);
            // 两卡同顶同底、等宽、间隔 16。
            assert_eq!(c.left.y, CARDS_TOP);
            assert_eq!(c.right.y, CARDS_TOP);
            assert_eq!(c.left.bottom(), CARDS_BOTTOM);
            assert_eq!(c.right.bottom(), CARDS_BOTTOM);
            assert_eq!(c.right.x - c.left.right(), 16.0);
            assert_eq!(c.left.w, c.right.w);
            assert_eq!(CARDS_BOTTOM, 836.0);
            // 左卡：8 行两行项，标签/说明 +24、中心 +22、节奏 60；线居中 8/7。
            let rows = g.left_rows;
            assert_eq!(rows[0].label.y - c.left.y, 12.0);
            assert_eq!(c.left.bottom() - rows[7].hint_box.bottom(), 12.0);
            assert_eq!(rows[0].label.x - c.left.x, 16.0);
            for (i, row) in rows.iter().enumerate() {
                assert_eq!(row.hint_box.y - row.label.y, 24.0, "row {i}");
                assert_eq!(row.center_y - row.label.y, 22.0, "row {i}");
                assert_eq!(row.label.h, 20.0);
                assert_eq!(row.hint_box.h, 20.0);
                if i + 1 < rows.len() {
                    assert_eq!(rows[i + 1].label.y - row.label.y, 60.0);
                    let sep = row.separator.expect("前七行应有分隔线");
                    assert_eq!(sep.rule.y - row.hint_box.bottom(), 8.0);
                    assert_eq!(rows[i + 1].label.y - (sep.rule.y + 1.0), 7.0);
                    assert_eq!(sep.rule.x, row.label.x);
                    assert_eq!(sep.rule.right(), c.left.right() - 16.0);
                } else {
                    assert!(row.separator.is_none());
                }
                if let Some(sw) = row.switch {
                    assert_eq!(sw.y + sw.h * 0.5, row.center_y);
                    assert_eq!(sw.right(), c.left.right() - 16.0);
                    assert_eq!(sw.h, 23.0);
                }
            }
            assert_eq!(rows.iter().filter(|r| r.switch.is_some()).count(), 7);
            // 右卡：组标题 24；说明→轨道间隔 12；卡片底部严格到 836。
            assert_eq!(rr.inner_x - c.right.x, 16.0);
            assert_eq!(c.right.right() - rr.inner_right, 16.0);
            assert_eq!(rr.size_title.y - c.right.y, 12.0);
            assert_eq!(rr.size_hint.y - rr.size_title.bottom(), 8.0);
            assert_eq!(rr.size_slider.track.y - rr.size_hint.bottom(), 12.0);
            assert_eq!(rr.size_value.y, rr.size_title.y + 3.0);
            assert_eq!(rr.size_value.right(), rr.inner_right);
            assert_eq!(rr.mag_title.y - rr.size_slider.track.bottom(), 24.0);
            assert_eq!(rr.mag_hint.y - rr.mag_title.bottom(), 8.0);
            assert_eq!(rr.mag_slider.track.y - rr.mag_hint.bottom(), 12.0);
            assert_eq!(rr.mag_value.y, rr.mag_title.y + 3.0);
            assert_eq!(rr.preview_title.y - rr.mag_slider.track.bottom(), 24.0);
            assert_eq!(rr.preview_icons_top - rr.preview_title.bottom(), 12.0);
            assert_eq!(rr.sys_title.y - (rr.preview_icons_top + rr.preview_icons_reserved), 16.0);
            assert_eq!(rr.sys_lines[0].y - rr.sys_title.bottom(), 8.0);
            for i in 1..SYS_LINES.len() {
                assert_eq!(rr.sys_lines[i].y - rr.sys_lines[i - 1].bottom(), 0.0, "同段换行连续排");
            }
            assert_eq!(rr.sys_lines[6].bottom(), 824.0);
            assert_eq!(c.right.bottom() - rr.sys_lines[6].bottom(), 12.0);
            // 滑轨外沿（含 hover 最大半径 8.5）不越过面板左右内边线；命中区晚于说明底。
            for (slider, hint_bottom) in [(rr.size_slider, rr.size_hint.bottom()), (rr.mag_slider, rr.mag_hint.bottom())] {
                let tr = slider.track;
                assert_eq!(tr.x - THUMB_MAX_R, rr.inner_x);
                assert_eq!(tr.right() + THUMB_MAX_R, rr.inner_right);
                assert!(slider.hit.y >= hint_bottom);
                assert_eq!(slider.hit.y + slider.hit.h * 0.5, tr.y + tr.h * 0.5);
                assert!(slider.hit.x >= rr.inner_x && slider.hit.right() <= rr.inner_right);
            }
        }
        // 992 宽度下的关键值。
        let g = geometry(&Layout::new(992.0, 672.0));
        assert_eq!(g.controls.left, Rect::new(80.0, 348.0, 440.0, 488.0));
        assert_eq!(g.controls.right, Rect::new(536.0, 348.0, 440.0, 488.0));
        assert_eq!(g.info_panel, Rect::new(80.0, 256.0, 896.0, 76.0));
    }

    #[test]
    fn scroll_range_is_derived_from_real_cards_and_reaches_bottom_cleanly() {
        for h in [670.0_f32, 672.0] {
            let l = Layout::new(992.0, h);
            let s = scroll_spec(&l);
            assert_eq!(s.max(), CONTENT_BOTTOM - h);
            assert_eq!(s.clamp(0.0), 0.0);
            assert_eq!(s.clamp(9999.0), s.max());
            assert_eq!(s.clamp(f32::NAN), 0.0);
            assert_eq!(s.fade_strength(s.max()), 0.0);
            assert!(s.fade_strength(0.0) > 0.0);
            let dy = -s.max();
            let g = geometry(&l);
            let last = g.left_rows[7];
            for rect in [last.label, last.hint_box, last.switch.unwrap()] {
                let drawn = s.map_rect(rect, dy);
                assert!(drawn.y >= s.viewport.y && drawn.bottom() <= s.viewport.bottom(), "{rect:?} 未完整可见");
            }
            let last_bottom = g.right.sys_lines[6].bottom() + dy;
            assert_eq!(last_bottom, h - 28.0, "末行底之上还需 12 内边距 + 16 底部呼吸");
            assert!(last_bottom <= s.viewport.bottom() - 12.0);
        }
        let tall = Layout::new(992.0, 900.0);
        assert_eq!(scroll_spec(&tall).max(), 0.0);
        assert_eq!(scroll_spec(&tall).fade_strength(0.0), 0.0);
    }

    #[test]
    fn dock_sliders_share_one_track_hit_and_value_model() {
        let l = Layout::new(992.0, 672.0);
        let g = geometry(&l);
        let c = g.controls;
        assert_eq!(c.size_slider, g.right.size_slider);
        assert_eq!(c.mag_slider, g.right.mag_slider);
        for slider in [c.size_slider, c.mag_slider] {
            assert_eq!(slider.track.h, SLIDER_TRACK_H);
            assert_eq!(slider.hit.x, g.right.inner_x);
            assert_eq!(slider.hit.w, g.right.inner_w);
            assert_eq!(slider.hit.y + slider.hit.h * 0.5, slider.track.y + slider.track.h * 0.5);
            assert_eq!(slider.fraction(slider.track.x), 0.0);
            assert_eq!(slider.fraction(slider.track.right()), 1.0);
            assert_eq!(slider.fraction(-9999.0), 0.0);
            assert_eq!(slider.fraction(9999.0), 1.0);
        }
        // 命中表实测：轨道心返回本 ID，左/右越界不命中。
        let mut hits = HitTable::default();
        hits.push(Hit { id: ID_SIZE, rect: c.size_slider.hit, clip: None, z: 95 });
        hits.push(Hit { id: ID_MAG, rect: c.mag_slider.hit, clip: None, z: 95 });
        let s = c.size_slider;
        assert_eq!(hits.hit_at(s.track.x + s.track.w * 0.5, s.track.y + 2.0), Some(ID_SIZE));
        assert_eq!(hits.hit_at(g.right.inner_x - 1.0, s.track.y + 2.0), None);
        assert_eq!(hits.hit_at(g.right.inner_right + 1.0, s.track.y + 2.0), None);
    }

    #[test]
    fn dock_helpers_handle_invalid_legacy_values_and_icon_overflow() {
        for (raw, expect) in [(0, 32), (1, 32), (35, 32), (36, 32), (37, 40), (48, 48), (64, 56), (255, 56)] {
            assert_eq!(normalize_dock_size(raw), expect);
        }
        let d = dock_of(30);
        let lay = preview_layout(&d, 255, 180, false, false, false, false, STAGE);
        assert_eq!(lay.dock.items.len(), MAX_ICONS as usize);
        assert!(lay.geo.cx.len() <= MAX_ICONS as usize);
        assert_eq!((lay.dock.size, lay.dock.mag), (56, 100));
        // 说明文案必须单行落在左卡文字列内：按 14px 全角字宽粗估不超过可用宽。
        let g = geometry(&Layout::new(992.0, 672.0));
        for row in &g.left_rows {
            let rough: f32 = row.hint.chars().map(|c| if c.is_ascii() { 7.5 } else { 14.0 }).sum();
            assert!(rough <= row.hint_box.w, "{} 字符估算 {rough} > {}", row.hint, row.hint_box.w);
            if let Some(sw) = row.switch {
                assert_eq!(row.hint_box.right() + 16.0, sw.x);
            }
        }
    }
}
