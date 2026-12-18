//! Dock 页（P1 第三屏）。
//!
//! 几何取自 `rects-0.1.5.json`：stage 85,98.8,878×142；左控制卡 85..509、
//! 右滑杆卡 523..963；底部应用列表从 y=592 开始。视觉继续 self-drawn。

use minicard_draw::color::Palette;
use minicard_draw::image::Image;
use minicard_draw::text::TextEngine;
use minicard_shell::gfx::Gfx;
use minicard_ui::{Hit, HitTable};
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;

use crate::desk::{
    d, fill, mix, r, segmented, slider_thumb_top, stroke, switch, text, SegItem, SLIDER_TRACK_H,
};
use crate::icons::{self, Icon};
use crate::imgcache;
use crate::layout::Layout;
use crate::state::MainState;
use crate::theme;

pub const ID_DOCK_ADD: u32 = 300;
pub const ID_ENABLE: u32 = 301;
pub const ID_PIN: u32 = 302;
pub const ID_LAYER_TOP: u32 = 303;
pub const ID_LAYER_DESK: u32 = 304;
pub const ID_HIDE_ICONS: u32 = 305;
pub const ID_NOTIFY: u32 = 306;
pub const ID_SIZE: u32 = 307;
pub const ID_MAG: u32 = 308;
/// 系统状态区三开关（E 段，与 `config::Dock::sys_*` 一一对应）。
pub const ID_SYS_AUDIO: u32 = 309;
pub const ID_SYS_NETWORK: u32 = 310;
pub const ID_SYS_BATTERY: u32 = 311;
/// Dock 页内容底（左右控制卡底）。E 段三行状态开关加在左卡通知行之后，
/// 高度从 578.5 涨到 754.5；滚动条/渐隐/壳侧 `dock_scroll_max` 共用此常量。
pub const CONTENT_BOTTOM: f32 = 754.5;
pub const ID_ICON0: u32 = 340;
/// 主界面 Dock 页最多画/命中/可点击的图标数。绘制、命中、native 点击共用这一张表；
/// 24 个图标占 `340..364`，与 `ID_DOCK_ADD(300..308)`、设置页 500+ 不重叠。
pub const MAX_ICONS: u32 = 24;

type Rgb = (u8, u8, u8);
const PANEL: Rgb = (255, 255, 255);
const LINE: Rgb = (227, 229, 233);
const LINE_SOFT: Rgb = (239, 241, 244);
const FG: Rgb = (28, 32, 39);
const MUTED: Rgb = theme::MUTED;
const MUTED2: Rgb = theme::MUTED2;

fn app_icon(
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

#[allow(clippy::too_many_arguments)]
fn row(
    g: &Gfx,
    te: &TextEngine,
    st: &MainState,
    x: f32,
    y: f32,
    title: &str,
    hint: &str,
    on: bool,
    accent: Rgb,
    switch_x: f32,
    id: u32,
    sep_y: Option<f32>,
    hits: &mut HitTable,
) -> Result<()> {
    text(g, te, title, theme::FS_LABEL, theme::LH_LABEL, 400, x, y, 340.0, theme::LH_LABEL, FG)?;
    text(
        g,
        te,
        hint,
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        x,
        y + 21.0,
        360.0,
        theme::LH_HINT,
        MUTED2,
    )?;
    switch(g, st, id, switch_x, y + 9.0, on, accent)?;
    hits.push(Hit {
        id,
        rect: r(switch_x, y + 9.0, 38.0, 23.0),
        clip: None,
        z: 100,
    });
    if let Some(sy) = sep_y {
        fill(g, x - 16.0, sy, 392.0, 1.0, 0.0, LINE_SOFT)?;
    }
    Ok(())
}

/// 预览舞台（页内坐标）：`(x, y, w, h)`。
///
/// `desk::paint_body` 进滚动图层**之前**要用它把这块挖成透明洞，让主窗 WUC 背板
/// （当前桌面 + 同一档 blur）透上来；`paint_content` 自己不再挖洞 —— 在
/// `push_clip_round` 图层里用 COPY 只会清图层，合成时又被页面底色盖回去。
pub fn preview_stage(l: &Layout) -> (f32, f32, f32, f32) {
    (l.panel_x(), 98.8, l.panel_w(), 142.0)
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
    dock.size = size.clamp(32, 56) as u8;
    dock.mag = mag.min(100) as u8;
    dock.notify = notify;
    dock.sys_audio = sys_audio;
    dock.sys_network = sys_network;
    dock.sys_battery = sys_battery;
    // 预览电量格按「有电池」占位（示意图，不读真实 has_battery）：Tokens::dock 内部如此解析
    let t = minicard_cards::dock::Tokens::dock(&dock);
    // 预览是**静止态**：与桌面 Dock 静置（指针不在）那一帧同口径，不做放大
    let geo = t.geo(&dock, None, 0.0);
    let scale = (stage.2 / t.w).min(1.0);
    let bar_w = (geo.bar.right - geo.bar.left) * scale;
    let bar_h = t.bar_h * scale;
    let bar_left = stage.0 + (stage.2 - bar_w) / 2.0;
    let bar_top = stage.1 + 49.2 + 32.0 - bar_h / 2.0;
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

/// 只画内容；rail/标题栏已由 `desk::paint_body` 画好。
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

    text(
        g,
        te,
        "Dock",
        theme::FS_PAGE_TITLE,
        theme::LH_PAGE_TITLE,
        400,
        l.x,
        30.0,
        300.0,
        theme::LH_PAGE_TITLE,
        FG,
    )?;
    text(
        g,
        te,
        "桌面底部的一条玻璃启动栏",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        l.x,
        60.0,
        360.0,
        21.0,
        MUTED,
    )?;
    let add_x = l.dock_add_btn_x();
    let add_h = crate::anim::hover(ID_DOCK_ADD, st.hover == Some(ID_DOCK_ADD));
    let add_bg = mix(
        theme::primary_bg(accent),
        (255, 255, 255),
        0.10 * add_h,
    );
    let add_bg = if st.pressed == Some(ID_DOCK_ADD) {
        mix(add_bg, (20, 26, 34), 0.18)
    } else {
        add_bg
    };
    fill(g, add_x, 38.9, 109.0, 34.0, 8.0, add_bg)?;
    icons::draw(g, Icon::Plus, add_x + 12.0, 48.9, 14.0, (255, 255, 255), 1.6)?;
    text(
        g,
        te,
        "添加应用",
        theme::FS_BUTTON,
        theme::LH_BUTTON,
        400,
        add_x + 32.0,
        46.0,
        72.0,
        theme::LH_BUTTON,
        (255, 255, 255),
    )?;
    hits.push(Hit {
        id: ID_DOCK_ADD,
        rect: r(add_x, 38.9, 109.0, 34.0),
        clip: None,
        z: 90,
    });

    // ── 预览舞台（P0-1）：数据/几何/绘制/命中全部复用桌面 Dock ──
    // stage 是**透明洞**：透出主窗 WUC 背板（窗口背后的当前桌面 + 同一档模糊），
    // 面板白底只铺 stage 以下的 meta 区。洞由 `desk::paint_body` 在滚动图层外挖。
    let stage = preview_stage(l);
    g.push_clip_round(d(px, 98.8, dw, 193.2), 14.0)?;
    fill(g, px, 98.8 + 142.0, dw, 193.2 - 142.0, 0.0, PANEL)?;
    g.pop_clip_round();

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
    // 浅色白纱：Dock 页是浅色稿；**避开 Dock 条**——条自己走真 Dock 的玻璃材质
    // （WUC 背板 + `pal.veil`），再垫一层白纱会双倍发白、模糊被冲淡，与桌面上的真条对不上。
    g.push_clip_round_hole(
        d(stage.0, stage.1, stage.2, stage.3),
        12.0,
        lay.bar,
        (lay.t.radius * lay.scale).max(0.0),
    )?;
    theme::fill_a(
        g,
        d(stage.0, stage.1, stage.2, stage.3),
        12.0,
        (245, 248, 252),
        0.24,
    )?;
    g.pop_clip_round();
    stroke(g, px, 98.8, dw, 193.2, 14.0, LINE, 1.0)?;
    stroke(g, stage.0, stage.1, stage.2, stage.3, 12.0, LINE, 1.0)?;

    // 与桌面 Dock 同一套材质/图标/运行点/铃铛：直接调 `paint_inner`（它不含 begin/end）
    let pal = Palette::new(st.glass_thickness as f32, false)
        .with_dark_text(!st.text_light)
        .with_accent([accent.0, accent.1, accent.2])
        .with_glass_dark(st.theme_dark);
    let bitmaps: Vec<Option<ID2D1Bitmap1>> = data
        .dock_icons
        .iter()
        .map(|o| {
            o.as_ref()
                .and_then(|img| minicard_draw::image::bitmap(g, img).ok())
        })
        .collect();
    let refs: Vec<Option<&ID2D1Bitmap1>> = bitmaps.iter().map(|o| o.as_ref()).collect();
    let shown = lay.geo.cx.len();
    let badges = vec![0usize; shown];
    let badge_k = vec![1.0f32; shown];
    // 预览拿不到每应用未读数（视图层不碰通知数据）→ 角标全 0、铃铛只表达「开着」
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
    // 窗内 → 页内：等比缩放 + 平移。`set_anim_transform` 会把 ss 基础变换一起乘进去，
    // 文字也按有效设备像素重新栅格（缩小预览不会先把字糊掉再缩）。
    g.set_anim_transform((0.0, 0.0), lay.scale, 0.0, lay.origin);
    // 状态格只画占位图标：不显示真实 SSID/音量/电量（视图层不碰采样数据，
    // 也不新建绘制→壳反向通道；见 goal E4）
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

    // 命中：盒子与桌面 Dock 同源（`dock::hit_rect`），只做一次窗内→页内变换；
    // `ID_ICON0 + i` 只代表「第 i 个图标」，点击按 index 启动（不再靠 id 反查）。
    for i in 0..shown.min(MAX_ICONS as usize) {
        hits.push(Hit {
            id: ID_ICON0 + i as u32,
            rect: lay.icon_hit_rect(i),
            clip: None,
            z: 40 + i as u32,
        });
    }
    text(
        g,
        te,
        "预览",
        theme::FS_SECTION,
        theme::LH_SECTION,
        400,
        px + 16.0,
        255.5,
        80.0,
        theme::LH_SECTION,
        FG,
    )?;
    text(
        g,
        te,
        &format!(
            "玻璃条 {} + 放大余量 28 · {} 个应用",
            lay.t.bar_h.round() as i32,
            shown
        ),
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        px + dw - 288.0,
        255.5,
        280.0,
        theme::LH_HINT,
        MUTED2,
    )?;
    text(
        g,
        te,
        "示意图标，实际数据以桌面 Dock 为准",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        px + 16.0,
        274.0,
        280.0,
        theme::LH_HINT,
        MUTED2,
    )?;

    // 左控制卡（0.1.5：302..578.5；E 段三行状态开关后底边到 CONTENT_BOTTOM=754.5）
    let left_x = l.dock_left_x();
    let card_h = CONTENT_BOTTOM - 302.0;
    fill(g, left_x, 302.0, 424.0, card_h, 14.0, PANEL)?;
    stroke(g, left_x, 302.0, 424.0, card_h, 14.0, LINE, 1.0)?;
    let switch_x = left_x + 378.0;
    row(
        g,
        te,
        st,
        left_x + 16.0,
        309.0,
        "启用 Dock",
        "在桌面底部显示玻璃启动栏",
        st.dock_enabled,
        accent,
        switch_x,
        ID_ENABLE,
        Some(356.0),
        hits,
    )?;
    row(
        g,
        te,
        st,
        left_x + 16.0,
        363.0,
        "固定位置",
        "固定后拖动不会移动 Dock",
        st.dock_pin,
        accent,
        switch_x,
        ID_PIN,
        Some(411.0),
        hits,
    )?;
    text(
        g,
        te,
        "层级",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        left_x + 16.0,
        418.0,
        200.0,
        21.0,
        FG,
    )?;
    text(
        g,
        te,
        "桌面层只在看桌面时出现",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        left_x + 16.0,
        440.0,
        260.0,
        theme::LH_HINT,
        MUTED2,
    )?;
    // 层级：与设置页同一套分段控件（选中块会滑动）
    let top = st.dock_layer_top;
    let ox1 = left_x + 297.5;
    segmented(
        g,
        te,
        st,
        accent,
        theme::MUTED,
        ID_LAYER_TOP,
        ox1,
        424.6,
        28.0,
        &[
            SegItem {
                id: ID_LAYER_TOP,
                label: "置顶",
                on: top,
                w: 51.0,
            },
            SegItem {
                id: ID_LAYER_DESK,
                label: "桌面层",
                on: !top,
                w: 65.5,
            },
        ],
        hits,
    )?;
    fill(g, left_x + 16.0, 465.0, 392.0, 1.0, 0.0, LINE_SOFT)?;
    row(
        g,
        te,
        st,
        left_x + 16.0,
        472.0,
        "隐藏系统桌面图标",
        "让 Dock 代替桌面那堆快捷方式",
        st.dock_hide_icons,
        accent,
        switch_x,
        ID_HIDE_ICONS,
        Some(520.0),
        hits,
    )?;
    row(
        g,
        te,
        st,
        left_x + 16.0,
        527.0,
        "通知融合",
        "右端常驻铃铛；新通知在 Dock 上方提示，点铃铛查看",
        st.dock_notify,
        accent,
        switch_x,
        ID_NOTIFY,
        Some(580.5),
        hits,
    )?;
    // 系统状态区三格（E 段）：行距与上方开关同一节拍（55/行），最终排版归 B3
    row(
        g,
        te,
        st,
        left_x + 16.0,
        588.0,
        "音频状态",
        "右端显示音量格；点按打开声音面板调音量与设备",
        st.dock_sys_audio,
        accent,
        switch_x,
        ID_SYS_AUDIO,
        Some(635.5),
        hits,
    )?;
    row(
        g,
        te,
        st,
        left_x + 16.0,
        643.0,
        "网络状态",
        "右端显示 Wi-Fi / 有线 / 未连接",
        st.dock_sys_network,
        accent,
        switch_x,
        ID_SYS_NETWORK,
        Some(690.5),
        hits,
    )?;
    row(
        g,
        te,
        st,
        left_x + 16.0,
        698.0,
        "电量状态",
        "只在笔记本上出现；台式机自动隐藏",
        st.dock_sys_battery,
        accent,
        switch_x,
        ID_SYS_BATTERY,
        None,
        hits,
    )?;

    // 右滑杆卡（与左卡同高到 CONTENT_BOTTOM；0.1.5 的控件 y 全部保留）
    let rx2 = l.dock_right_x();
    let rw2 = l.dock_right_w();
    let track_x = rx2 + 24.0;
    let track_w = rw2 - 40.0;
    fill(g, rx2, 302.0, rw2, card_h, 14.0, PANEL)?;
    stroke(g, rx2, 302.0, rw2, card_h, 14.0, LINE, 1.0)?;
    text(
        g,
        te,
        "图标大小",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        track_x,
        315.0,
        200.0,
        21.0,
        FG,
    )?;
    text(
        g,
        te,
        &st.dock_size.to_string(),
        theme::FS_META,
        theme::LH_META,
        400,
        rx2 + rw2 - 30.0,
        315.3,
        30.0,
        theme::LH_META,
        FG,
    )?;
    fill(g, track_x, 345.8, track_w, SLIDER_TRACK_H, 2.0, (229, 232, 237))?;
    fill(
        g,
        track_x,
        345.8,
        track_w * (st.dock_size.saturating_sub(32) as f32 / 24.0),
        SLIDER_TRACK_H,
        2.0,
        accent,
    )?;
    let size_hot = st.hover == Some(ID_SIZE) || st.pressed == Some(ID_SIZE);
    for (i, v) in [32u32, 40, 48, 56].iter().enumerate() {
        let fx = track_x + track_w * i as f32 / 3.0;
        let selected = *v == st.dock_size;
        let d = if selected && size_hot { 10.0 } else { 8.0 };
        // 圆心落在轨道中心（以前多加了 4px，圆点整体压在条下方）。
        let fy = slider_thumb_top(345.8, d);
        fill(
            g,
            fx - d * 0.5,
            fy,
            d,
            d,
            d * 0.5,
            if selected { PANEL } else { (205, 211, 219) },
        )?;
        stroke(
            g,
            fx - d * 0.5,
            fy,
            d,
            d,
            d * 0.5,
            if selected { accent } else { (205, 211, 219) },
            1.0,
        )?;
    }
    hits.push(Hit {
        id: ID_SIZE,
        rect: r(track_x - 8.0, 338.0, track_w + 16.0, 24.0),
        clip: None,
        z: 95,
    });
    // 0.1.5 在两档滑杆之间有一条分隔线
    fill(g, rx2 + 16.0, 362.0, rw2 - 32.0, 1.0, 0.0, LINE_SOFT)?;
    text(
        g,
        te,
        "放大强度",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        track_x,
        375.0,
        200.0,
        21.0,
        FG,
    )?;
    text(
        g,
        te,
        &st.dock_mag.to_string(),
        theme::FS_META,
        theme::LH_META,
        400,
        rx2 + rw2 - 30.0,
        375.5,
        30.0,
        theme::LH_META,
        FG,
    )?;
    fill(g, track_x, 408.0, track_w, SLIDER_TRACK_H, 2.0, (229, 232, 237))?;
    fill(
        g,
        track_x,
        408.0,
        track_w * st.dock_mag as f32 / 100.0,
        SLIDER_TRACK_H,
        2.0,
        accent,
    )?;
    let mag_hot = st.hover == Some(ID_MAG) || st.pressed == Some(ID_MAG);
    let md = if mag_hot { 17.0 } else { 15.0 };
    let mx = track_x + track_w * st.dock_mag as f32 / 100.0 - md * 0.5;
    fill(g, mx, slider_thumb_top(408.0, md), md, md, md * 0.5, PANEL)?;
    stroke(
        g,
        mx,
        slider_thumb_top(408.0, md),
        md,
        md,
        md * 0.5,
        if mag_hot { accent } else { (201, 207, 216) },
        1.0,
    )?;
    hits.push(Hit {
        id: ID_MAG,
        rect: r(track_x - 8.0, 400.0, track_w + 16.0, 24.0),
        clip: None,
        z: 95,
    });
    text(
        g,
        te,
        "0 = 关闭放大；50 时中心图标约 1.5 倍",
        theme::FS_HINT,
        theme::LH_HINT,
        400,
        track_x,
        425.0,
        track_w,
        theme::LH_HINT,
        MUTED2,
    )?;
    fill(g, rx2 + 16.0, 460.0, rw2 - 32.0, 1.0, 0.0, LINE_SOFT)?;
    text(
        g,
        te,
        "尺寸预览",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        track_x,
        474.0,
        200.0,
        theme::LH_LABEL,
        FG,
    )?;
    let sz = (st.dock_size as f32).clamp(32.0, 56.0);
    for (i, item) in data.dock.items.iter().take(4).enumerate() {
        app_icon(
            g,
            te,
            data.dock_icons.get(i).and_then(|o| o.as_deref()),
            &item.name,
            track_x + i as f32 * (sz + 18.0),
            507.0,
            sz,
        )?;
    }
    if data.dock.items.is_empty() {
        text(
            g,
            te,
            "还没有 Dock 应用",
            theme::FS_HINT,
        theme::LH_HINT,
        400,
            track_x,
            520.0,
            track_w,
            theme::LH_HINT,
            MUTED2,
        )?;
    }

    // 系统状态区说明（E 段）：开关在左卡，数值只在桌面 Dock 上是真的
    fill(g, rx2 + 16.0, 588.0, rw2 - 32.0, 1.0, 0.0, LINE_SOFT)?;
    text(
        g,
        te,
        "系统状态格",
        theme::FS_LABEL,
        theme::LH_LABEL,
        400,
        track_x,
        602.0,
        200.0,
        theme::LH_LABEL,
        FG,
    )?;
    for (i, line) in [
        "左边的三项开关决定 Dock 右端常驻哪些格子：",
        "音频看音量档位，网络看 Wi-Fi / 有线 / 未连接，",
        "电量看剩余百分比（无电池的机器不出现）。",
        "点音频、网络、电量格可打开对应页面并操作。",
        "上面的预览只是示意图，不显示真实数值。",
    ]
    .iter()
    .enumerate()
    {
        text(
            g,
            te,
            line,
            theme::FS_HINT,
            theme::LH_HINT,
            400,
            track_x,
            628.0 + i as f32 * 19.0,
            track_w,
            theme::LH_HINT,
            MUTED2,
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
}
