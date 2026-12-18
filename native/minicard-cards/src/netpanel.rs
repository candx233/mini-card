//! Dock 网络页面（点 Dock 网络格弹出）：第一行显示当前连接方式，下面列出可连接的 Wi-Fi。
//!
//! 与音频面板同一套面板口径：340 宽、同圆角、同 `Palette.veil` 玻璃底与 `pal.border` 描边；
//! 文字只用卡片的调色板 token（正文 `fg`、次级 `muted`、错误 `danger`、主按钮 `accent/on_accent`），
//! 分隔线用 `border` 原色。本模块只做布局、绘制、命中（纯函数）；窗口、动画、命令派发在 live 侧。
//!
//! 两种视图共用同一扇窗：
//! - 列表视图：已连接行带「断开」按钮；未连接的已保存/开放网络点行或「连接」直连；
//!   没有保存配置的个人认证加密网络点行进入密码视图，输入密码后新建配置并连接。
//! - 密码视图：网络名、密码输入框（显示/隐藏）、取消/连接；密码明文只在本机内存里用到发命令为止。

use minicard_core::sysstatus::{
    wifi_connect_kind, wifi_password_supported, NetState, WifiConnectKind, WifiNetwork, WifiState,
};
use minicard_draw::color::Palette;
use minicard_draw::layout::TextSpec;
use minicard_draw::paint::{fill_path, fill_round, set_color, stroke_path, stroke_round};
use minicard_draw::path::Path;
use minicard_draw::text::{draw_text, Mode, TextEngine};
use minicard_shell::gfx::Gfx;
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};

/// 面板固定宽（逻辑 px，与音频面板一致）。
pub const PANEL_W: f32 = 340.0;
/// 面板圆角（与通知/Dock/音频面板同口径）。
pub const RADIUS: f32 = 18.0;
const PAD: f32 = 16.0;
/// 列表行高与行间距（含信号格、名称、右侧状态）。
pub const ROW_H: f32 = 32.0;
const ROW_GAP: f32 = 2.0;
/// 列表一屏最多露几行（更多时滚动）。
pub const VIEW_ROWS: usize = 6;
const LABEL_H: f32 = 22.0;
const BOTTOM_PAD: f32 = 14.0;
const SCROLL_THUMB_MIN: f32 = 24.0;
/// 无网络/无网卡/扫描中占位行的高度（与一行列表同高）。
const PLACEHOLDER_H: f32 = ROW_H + ROW_GAP;
/// 行内右侧操作按钮（「连接」/「断开」）尺寸。
const ACTION_BTN_W: f32 = 48.0;
const ACTION_BTN_H: f32 = 24.0;
/// 列表标题行的「刷新」按钮。
const REFRESH_W: f32 = 54.0;
const REFRESH_H: f32 = 22.0;

/// 密码视图的固定几何（输入框 / 提示 / 按钮的位置不随输入变化，避免边打字边换窗）。
pub const FORM_H: f32 = 244.0;
const FORM_DIVIDER_Y: f32 = 54.0;
const FORM_NET_LABEL_Y: f32 = 64.0;
const FORM_SSID_Y: f32 = 79.0;
const FORM_PW_LABEL_Y: f32 = 106.0;
const FORM_INPUT_TOP: f32 = 124.0;
const FORM_INPUT_H: f32 = 36.0;
const FORM_HINT_Y: f32 = 166.0;
const FORM_BTN_TOP: f32 = 194.0;
const FORM_BTN_H: f32 = 34.0;
const FORM_CANCEL_W: f32 = 72.0;
const FORM_SUBMIT_W: f32 = 84.0;
const FORM_BTN_GAP: f32 = 8.0;
const REVEAL_W: f32 = 50.0;

/// 面板当前交互态（live 每帧喂进来；绘制只读）。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Hover {
    #[default]
    None,
    /// 行体（可点：直连已保存/开放网络，或进入密码输入）
    Row(usize),
    Scrollbar,
    /// 列表标题行右侧「刷新」
    Refresh,
    /// 已连接行的「断开」按钮
    Disconnect,
    PasswordReveal,
    PasswordCancel,
    PasswordSubmit,
}

/// 滚动条命中分发（live 侧按下时决定拖手柄还是翻页）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ScrollbarHit {
    Thumb,
    PageUp,
    PageDown,
}

/// 密码视图的输入态（只存在于内存里；不落盘、不进日志、不进快照）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PasswordEdit {
    pub ssid: String,
    pub password: String,
    /// 点「显示」后明文展示，否则画圆点
    pub reveal: bool,
    /// 本地校验或命令失败的固定提示（不含密码）
    pub error: Option<String>,
}

/// 当前正在连接的目标 SSID（灯态；不存进快照，切换/超时后由 live 清掉）。
#[derive(Clone, Debug, Default)]
pub struct Ui {
    pub hover: Hover,
    pub pending_ssid: Option<String>,
    /// 已发「断开」，等快照落定
    pub disconnecting: bool,
    /// Some = 正在密码视图（密码流程进行中）
    pub editing: Option<PasswordEdit>,
    /// 密码输入光标这一拍是否亮（live 按 530ms 闪烁）
    pub caret_on: bool,
    /// 已发刷新扫描，短暂显示「刷新中…」
    pub refresh_busy: bool,
}

/// 密码视图各可点区域（布局与命中/绘制同源）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PasswordLayout {
    pub input: D2D_RECT_F,
    pub reveal: D2D_RECT_F,
    pub cancel: D2D_RECT_F,
    pub submit: D2D_RECT_F,
}

/// 一帧布局（全部是窗内逻辑坐标；行 rect 已扣滚动偏移）。
pub struct Layout {
    /// 面板高（宽恒 [`PANEL_W`]）
    pub h: f32,
    /// 头部与列表之间的分隔线 y（有连接错误提示时下移一点）
    pub divider_y: f32,
    /// 列表区标题的 y
    pub list_top: f32,
    /// 列表行视口（绘制裁剪 + 命中先验范围）
    pub rows_view: D2D_RECT_F,
    /// 行：(下标, 已滚动后的 rect)；在视口外的行 rect 仍给出（命中先查视口）
    pub rows: Vec<(usize, D2D_RECT_F)>,
    pub scroll_max: f32,
    pub scroll: f32,
    /// 滚动条手柄 rect（仅溢出时有；绘制与拖拽命中同源）
    pub scroll_thumb: Option<D2D_RECT_F>,
    /// 列表标题行的「刷新」按钮（仅列表视图且有无线网卡时有）
    pub refresh_btn: Option<D2D_RECT_F>,
    /// 已连接行的「断开」按钮（仅列表视图且当前有已连接 Wi-Fi 时有）
    pub disconnect_btn: Option<D2D_RECT_F>,
    /// Some = 密码视图（无列表/滚动条）
    pub form: Option<PasswordLayout>,
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

fn in_rect(r: &D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

/// 行内右侧小按钮 rect（「连接」和「断开」同位置同尺寸）。
fn row_button_rect(row: D2D_RECT_F) -> D2D_RECT_F {
    let right = row.right - 10.0;
    rect(
        right - ACTION_BTN_W,
        row.top + (ROW_H - ACTION_BTN_H) / 2.0,
        ACTION_BTN_W,
        ACTION_BTN_H,
    )
}

/// 密码输入框内实际可写文字的宽度：左侧留 12px，右侧让出「显示/隐藏」和光标余量。
fn password_text_metrics(form: &PasswordLayout) -> (f32, f32) {
    let text_x = form.input.left + 12.0;
    let max_w = (form.reveal.left - 8.0 - text_x - 2.0).max(10.0);
    (text_x, max_w)
}

impl Layout {
    /// 由网络/无线快照算布局（纯函数）。`scroll` 会被钳到 [0, scroll_max]。
    /// `editing` = 密码视图（布局固定为 [`FORM_H`]，不显示列表和滚动条）。
    pub fn compute(wifi: &WifiState, scroll: f32, editing: bool) -> Self {
        if editing {
            let input = rect(PAD, FORM_INPUT_TOP, PANEL_W - 2.0 * PAD, FORM_INPUT_H);
            let reveal = rect(input.right - REVEAL_W, input.top, REVEAL_W, FORM_INPUT_H);
            let submit_right = PANEL_W - PAD;
            let submit = rect(submit_right - FORM_SUBMIT_W, FORM_BTN_TOP, FORM_SUBMIT_W, FORM_BTN_H);
            let cancel = rect(
                submit.left - FORM_BTN_GAP - FORM_CANCEL_W,
                FORM_BTN_TOP,
                FORM_CANCEL_W,
                FORM_BTN_H,
            );
            return Self {
                h: FORM_H,
                divider_y: FORM_DIVIDER_Y,
                list_top: 0.0,
                rows_view: rect(PAD, 0.0, PANEL_W - 2.0 * PAD, 0.0),
                rows: Vec::new(),
                scroll_max: 0.0,
                scroll: 0.0,
                scroll_thumb: None,
                refresh_btn: None,
                disconnect_btn: None,
                form: Some(PasswordLayout { input, reveal, cancel, submit }),
            };
        }
        // 头部：标题 24 行 + 可选错误行；有错误时把分隔线让出错误行的高度
        let divider_y = if wifi.action_error.is_some() { 66.0 } else { 54.0 };
        let list_top = divider_y + 12.0;
        let rows_top = list_top + LABEL_H;
        let n = wifi.networks.len();
        let row_step = ROW_H + ROW_GAP;
        let content_h = if n == 0 { PLACEHOLDER_H } else { n as f32 * row_step };
        let view_h = content_h.min(VIEW_ROWS as f32 * row_step);
        let scroll_max = (content_h - view_h).max(0.0);
        let scroll = scroll.clamp(0.0, scroll_max);
        let mut rows = Vec::with_capacity(n);
        for i in 0..n {
            let y = rows_top + i as f32 * row_step - scroll;
            rows.push((i, rect(PAD, y, PANEL_W - 2.0 * PAD, ROW_H)));
        }
        let scroll_thumb = if scroll_max > 0.0 && view_h > 0.0 {
            let th = (view_h * view_h / (view_h + scroll_max)).clamp(SCROLL_THUMB_MIN, view_h);
            let ty = rows_top + scroll / scroll_max * (view_h - th);
            Some(rect(PANEL_W - 10.0, ty, 4.0, th))
        } else {
            None
        };
        let refresh_btn = if wifi.supported {
            Some(rect(PANEL_W - PAD - REFRESH_W, list_top - 3.5, REFRESH_W, REFRESH_H))
        } else {
            None
        };
        let disconnect_btn = wifi
            .networks
            .iter()
            .position(|n| n.connected)
            .and_then(|i| rows.get(i).map(|(_, r)| row_button_rect(*r)));
        Self {
            h: rows_top + view_h + BOTTOM_PAD,
            divider_y,
            list_top,
            rows_view: rect(PAD, rows_top, PANEL_W - 2.0 * PAD, view_h),
            rows,
            scroll_max,
            scroll,
            scroll_thumb,
            refresh_btn,
            disconnect_btn,
            form: None,
        }
    }

    /// 鼠标在滚动条带上（手柄本体或轨道）：返回命中供 hover/拖拽分发。
    pub fn scrollbar_at(&self, x: f32, y: f32) -> Option<ScrollbarHit> {
        let th = self.scroll_thumb?;
        let rv = self.rows_view;
        if x < PANEL_W - 14.0 || y < rv.top || y > rv.bottom {
            return None;
        }
        if y >= th.top && y <= th.bottom {
            Some(ScrollbarHit::Thumb)
        } else if y < th.top {
            Some(ScrollbarHit::PageUp)
        } else {
            Some(ScrollbarHit::PageDown)
        }
    }

    /// 指针落在哪一行（先验视口；滚动后视口外的行不命中）。
    pub fn row_at(&self, x: f32, y: f32) -> Option<usize> {
        if !in_rect(&self.rows_view, x, y) {
            return None;
        }
        self.rows
            .iter()
            .find(|(_, r)| in_rect(r, x, y))
            .map(|(i, _)| *i)
    }

    /// 统一 hover 判定：密码视图只认三个按钮；列表视图里刷新/断开按钮优先，
    /// 其次滚动条，最后才是可操作的行。
    pub fn hover_at(&self, x: f32, y: f32, wifi: &WifiState, ui: &Ui) -> Hover {
        if let Some(form) = &self.form {
            if in_rect(&form.reveal, x, y) {
                return Hover::PasswordReveal;
            }
            if in_rect(&form.cancel, x, y) {
                return Hover::PasswordCancel;
            }
            if in_rect(&form.submit, x, y) {
                return Hover::PasswordSubmit;
            }
            return Hover::None;
        }
        if let Some(rb) = &self.refresh_btn {
            if in_rect(rb, x, y) {
                return if ui.refresh_busy { Hover::None } else { Hover::Refresh };
            }
        }
        if let Some(db) = &self.disconnect_btn {
            if in_rect(&self.rows_view, x, y) && in_rect(db, x, y) {
                return if ui.pending_ssid.is_none() && !ui.disconnecting {
                    Hover::Disconnect
                } else {
                    Hover::None
                };
            }
        }
        if self.scrollbar_at(x, y).is_some() {
            return Hover::Scrollbar;
        }
        let Some(idx) = self.row_at(x, y) else {
            return Hover::None;
        };
        if ui.disconnecting {
            return Hover::None;
        }
        let Some(n) = wifi.networks.get(idx) else {
            return Hover::None;
        };
        if row_actionable(n, ui.pending_ssid.as_deref()) {
            Hover::Row(idx)
        } else {
            Hover::None
        }
    }
}

/// 该行点击是否真的会发起动作：
/// - 已连接行不靠点行触发（断开走独立按钮）
/// - 任一项连接中时不接新连接
/// - 需密码的新网络：个人认证（WPA/WPA2-PSK、WPA3-SAE）可点开密码视图；企业认证等不可点
pub fn row_actionable(net: &WifiNetwork, pending: Option<&str>) -> bool {
    if net.connected || pending.is_some() {
        return false;
    }
    match wifi_connect_kind(net.has_profile, net.secured) {
        WifiConnectKind::NeedPassword => wifi_password_supported(net.auth),
        _ => true,
    }
}

/// 密码显示文案：默认用圆点遮蔽；点「显示」后原样显示。
pub fn password_display(password: &str, reveal: bool) -> String {
    if reveal {
        password.to_string()
    } else {
        "●".repeat(password.chars().count())
    }
}

/// 从尾部取能塞进 `max_w` 的最长子串（输入框只有尾端可见，光标始终在末尾）。
/// 返回 `(可见子串, 实测宽)`；`width_of` 由绘制侧用 TextEngine 实测注入。
fn tail_fitting<'a>(
    s: &'a str,
    max_w: f32,
    mut width_of: impl FnMut(&str) -> f32,
) -> (&'a str, f32) {
    if s.is_empty() {
        return (s, 0.0);
    }
    let full = width_of(s);
    if full <= max_w {
        return (s, full);
    }
    for (idx, ch) in s.char_indices() {
        let candidate = &s[idx + ch.len_utf8()..];
        let w = width_of(candidate);
        if w <= max_w {
            return (candidate, w);
        }
    }
    ("", 0.0)
}

/// 网络页第一行的连接方式标题。
pub fn connection_title(net: &NetState) -> &'static str {
    match net {
        NetState::Wifi { .. } => "Wi-Fi",
        NetState::Ethernet { .. } => "有线网络",
        NetState::Offline => "未连接",
        NetState::Unknown => "网络状态未知",
    }
}

/// 第一行右侧的连接详情（Wi-Fi SSID / 有线连接名）；没有就不画。
pub fn connection_detail(net: &NetState) -> Option<&str> {
    match net {
        NetState::Wifi { ssid: Some(s) } if !s.is_empty() => Some(s.as_str()),
        NetState::Ethernet { name: Some(n) } if !n.is_empty() => Some(n.as_str()),
        _ => None,
    }
}

/// 列表为空时显示的占位说明（无 Wi-Fi 列表时不会留白）。
pub fn wifi_notice(wifi: &WifiState) -> String {
    if !wifi.networks.is_empty() {
        return String::new();
    }
    if let Some(e) = &wifi.sample_error {
        return e.clone();
    }
    if wifi.loaded {
        if wifi.supported {
            "未发现可连接的 Wi-Fi".into()
        } else {
            "未检测到无线网卡".into()
        }
    } else {
        "正在扫描 Wi-Fi…".into()
    }
}

fn with_alpha(c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { a: c.a * a, ..c }
}

#[allow(clippy::too_many_arguments)]
fn text_mode(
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
    mode: Mode,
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
    draw_text(g, &spec, x, y, w, lh, mode, color, te)
}

#[allow(clippy::too_many_arguments)]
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
    text_mode(g, te, s, size, lh, weight, x, y, w, align, color, Mode::Clip)
}

/// 四格信号条：信号质量 0..100 → 亮几格（至少一格）。
pub fn signal_bars(signal: u8) -> usize {
    match signal {
        0..=24 => 1,
        25..=49 => 2,
        50..=74 => 3,
        _ => 4,
    }
}

fn paint_signal(g: &Gfx, pal: &Palette, x: f32, cy: f32, signal: u8) -> Result<()> {
    let lit = signal_bars(signal);
    let heights = [4.0f32, 7.0, 10.0, 13.0];
    let bottom = cy + 6.5;
    for (i, h) in heights.iter().enumerate() {
        let bx = x + i as f32 * 5.5;
        set_color(g, if i < lit { pal.fg } else { with_alpha(pal.fg, 0.24) })?;
        fill_round(g, rect(bx, bottom - h, 3.0, *h), 1.0)?;
    }
    Ok(())
}

/// 小锁：加密网络的标记（不参与点击，只是状态标记）。
fn paint_lock(g: &Gfx, cx: f32, cy: f32, color: D2D1_COLOR_F) -> Result<()> {
    set_color(g, color)?;
    let shackle = Path::new().move_to(cx - 2.9, cy - 0.5).arc(cx, cy - 0.5, 2.9, 180.0, 180.0);
    stroke_path(g, &shackle, 1.5, true)?;
    let body = Path::rounded_rect(cx - 4.8, cy - 1.2, 9.6, 7.4, 2.0);
    fill_path(g, &body)?;
    Ok(())
}

/// 行内小胶囊按钮（「连接」/「断开」）：中性底，hover 提亮；禁用时整体减淡。
fn paint_pill_button(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    r: D2D_RECT_F,
    label: &str,
    hot: bool,
    enabled: bool,
) -> Result<()> {
    let bg_a = if !enabled { 0.04 } else if hot { 0.20 } else { 0.09 };
    set_color(g, with_alpha(pal.fg, bg_a))?;
    fill_round(g, r, 8.0)?;
    let color = if enabled { pal.fg } else { with_alpha(pal.fg, 0.42) };
    text(
        g, te, label, 11.5, 18.0, 400,
        r.left, r.top + (r.bottom - r.top - 18.0) / 2.0, r.right - r.left, 2, color,
    )
}

/// 主按钮（强调色底 + on_accent 字）。
fn paint_primary_button(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    r: D2D_RECT_F,
    label: &str,
    hot: bool,
) -> Result<()> {
    set_color(g, pal.accent)?;
    fill_round(g, r, 9.0)?;
    if hot {
        set_color(g, with_alpha(pal.on_accent, 0.55))?;
        stroke_round(g, r, 9.0, 1.0)?;
    }
    text(
        g, te, label, 12.5, 18.0, 600,
        r.left, r.top + (r.bottom - r.top - 18.0) / 2.0, r.right - r.left, 2, pal.on_accent,
    )
}

/// 次按钮（中性胶囊）。
fn paint_secondary_button(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    r: D2D_RECT_F,
    label: &str,
    hot: bool,
) -> Result<()> {
    set_color(g, with_alpha(pal.fg, if hot { 0.20 } else { 0.09 }))?;
    fill_round(g, r, 9.0)?;
    text(
        g, te, label, 12.5, 18.0, 400,
        r.left, r.top + (r.bottom - r.top - 18.0) / 2.0, r.right - r.left, 2, pal.fg,
    )
}

/// 画整页（含 begin/end，与 `audiopanel::paint` 同一口径）。
pub fn paint(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    net: &NetState,
    wifi: &WifiState,
    lay: &Layout,
    ui: &Ui,
) -> Result<()> {
    g.begin()?;
    let drawn = paint_inner(g, te, pal, net, wifi, lay, ui);
    let ended = g.end();
    drawn?;
    ended?;
    Ok(())
}

fn paint_inner(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    net: &NetState,
    wifi: &WifiState,
    lay: &Layout,
    ui: &Ui,
) -> Result<()> {
    let full = D2D_RECT_F { left: 0.0, top: 0.0, right: PANEL_W, bottom: lay.h };
    set_color(g, pal.veil)?;
    fill_round(g, full, RADIUS)?;

    if let (Some(form), Some(edit)) = (&lay.form, ui.editing.as_ref()) {
        paint_password_form(g, te, pal, net, lay, form, edit, ui)?;
    } else {
        paint_list(g, te, pal, net, wifi, lay, ui)?;
    }

    // 描边（与卡片/音频面板同一口径，落整像素）。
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

fn paint_list(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    net: &NetState,
    wifi: &WifiState,
    lay: &Layout,
    ui: &Ui,
) -> Result<()> {
    // 第一行：当前连接方式（图标 + 标题）+ 右侧连接名（SSID / 有线连接名）。
    crate::dock::paint_net_glyph(g, te, pal, PAD + 10.0, 26.0, net)?;
    text(g, te, connection_title(net), 16.0, 24.0, 600, PAD + 32.0, 14.0, 150.0, 0, pal.fg)?;
    if let Some(detail) = connection_detail(net) {
        // 长 SSID/连接名末尾省略，不越过标题区
        text_mode(
            g, te, detail, 12.0, 17.0, 400,
            152.0, 18.0, PANEL_W - PAD - 152.0, 1, pal.muted, Mode::Ellipsis,
        )?;
    }
    if let Some(err) = &wifi.action_error {
        text(g, te, err, 11.0, 15.0, 400, PAD, 38.5, PANEL_W - 2.0 * PAD, 0, pal.danger)?;
    }

    // 分隔线：与卡片/音频面板同口径，直接用调色板 border。
    set_color(g, pal.border)?;
    let line = Path::polyline(&[(PAD, lay.divider_y), (PANEL_W - PAD, lay.divider_y)]);
    stroke_path(g, &line, 1.0, false)?;

    // 列表区标题（固定不滚；与音频面板的组标题同字号、同 muted 色）。
    text(g, te, "可连接的 Wi-Fi", 11.0, 15.0, 400, PAD, lay.list_top + 1.0, 200.0, 0, pal.muted)?;

    // 刷新按钮：扫一次并重读列表；刷新中短暂显示「刷新中…」
    if let Some(rb) = lay.refresh_btn {
        let hot = ui.hover == Hover::Refresh && !ui.refresh_busy;
        if hot {
            set_color(g, with_alpha(pal.fg, 0.10))?;
            fill_round(g, rb, 6.0)?;
        }
        let label = if ui.refresh_busy { "刷新中…" } else { "刷新" };
        let color = if ui.refresh_busy { pal.muted } else if hot { pal.fg } else { pal.muted };
        text(
            g, te, label, 11.0, 15.0, 400,
            rb.left, rb.top + (rb.bottom - rb.top - 15.0) / 2.0, rb.right - rb.left, 2, color,
        )?;
    }

    if lay.rows.is_empty() {
        let msg = wifi_notice(wifi);
        let color = if wifi.sample_error.is_some() { pal.danger } else { pal.muted };
        let y = lay.rows_view.top + (lay.rows_view.bottom - lay.rows_view.top - 18.0) / 2.0;
        text(g, te, &msg, 12.0, 18.0, 400, PAD, y, PANEL_W - 2.0 * PAD, 2, color)?;
    } else {
        g.push_clip_round(lay.rows_view, 0.0)?;
        let pending = ui.pending_ssid.as_deref();
        for (idx, r) in &lay.rows {
            let Some(n) = wifi.networks.get(*idx) else { continue };
            let connecting = pending.is_some_and(|p| p == n.ssid);
            let hot_row = ui.hover == Hover::Row(*idx);
            let disconnecting_here = n.connected && ui.disconnecting;
            let kind = wifi_connect_kind(n.has_profile, n.secured);
            let pw_supported = wifi_password_supported(n.auth);
            let has_connect_ui = !n.connected && !connecting && !(kind == WifiConnectKind::NeedPassword && !pw_supported);
            let connect_enabled = has_connect_ui && row_actionable(n, pending) && !ui.disconnecting;
            let btn = row_button_rect(*r);

            if hot_row {
                set_color(g, with_alpha(pal.fg, 0.10))?;
                fill_round(g, *r, 8.0)?;
            }
            let cy = (r.top + r.bottom) / 2.0;
            paint_signal(g, pal, r.left + 10.0, cy, n.signal)?;
            let name_x = r.left + 38.0;
            let right = r.right - 10.0;
            // 名称区域按右侧实际占位让宽，再末尾省略：任何状态都不会越过按钮/状态字。
            let name_end = if connecting {
                right - 76.0
            } else if n.connected {
                if disconnecting_here { right - 90.0 } else { btn.left - 6.0 - 38.0 - 6.0 }
            } else if has_connect_ui {
                if n.secured { btn.left - 24.0 } else { btn.left - 8.0 }
            } else {
                right - 74.0
            };
            let name_w = (name_end - name_x).max(20.0);
            text_mode(
                g, te, &n.ssid, 13.0, 18.0, 400,
                name_x, r.top + 7.0, name_w, 0, pal.fg, Mode::Ellipsis,
            )?;

            if connecting {
                text(g, te, "连接中…", 11.0, 15.0, 400, right - 70.0, r.top + 8.5, 70.0, 1, pal.muted)?;
            } else if n.connected {
                if disconnecting_here {
                    text(g, te, "正在断开…", 11.0, 15.0, 400, right - 84.0, r.top + 8.5, 84.0, 1, pal.muted)?;
                } else {
                    let actionable = pending.is_none();
                    let status_color = if actionable { pal.fg } else { with_alpha(pal.fg, 0.55) };
                    text(
                        g, te, "已连接", 11.0, 15.0, 400,
                        btn.left - 6.0 - 38.0, r.top + 8.5, 38.0, 1, status_color,
                    )?;
                    paint_pill_button(
                        g, te, pal, btn, "断开",
                        ui.hover == Hover::Disconnect && actionable, actionable,
                    )?;
                }
            } else if has_connect_ui {
                if n.secured {
                    let lock_color = if connect_enabled { pal.muted } else { with_alpha(pal.muted, 0.5) };
                    paint_lock(g, btn.left - 14.0, cy, lock_color)?;
                }
                paint_pill_button(
                    g, te, pal, btn, "连接",
                    hot_row, connect_enabled,
                )?;
            } else {
                // 企业认证 / WEP 等：本面板不能只靠密码连接，提示走系统
                text(g, te, "需系统连接", 11.0, 15.0, 400, right - 68.0, r.top + 8.5, 68.0, 1, pal.muted)?;
            }
        }
        g.pop_clip_round();
        if let Some(th) = lay.scroll_thumb {
            let hot = ui.hover == Hover::Scrollbar;
            set_color(g, with_alpha(pal.fg, if hot { 0.5 } else { 0.25 }))?;
            fill_round(g, th, 2.0)?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn paint_password_form(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    net: &NetState,
    lay: &Layout,
    form: &PasswordLayout,
    edit: &PasswordEdit,
    ui: &Ui,
) -> Result<()> {
    // 头部：Wi-Fi 图标 + 标题（目标网络名在下面单独一行，给足宽度并省略过长尾巴）
    crate::dock::paint_net_glyph(g, te, pal, PAD + 10.0, 26.0, net)?;
    text(g, te, "连接到 Wi-Fi", 16.0, 24.0, 600, PAD + 32.0, 14.0, 220.0, 0, pal.fg)?;

    set_color(g, pal.border)?;
    let line = Path::polyline(&[(PAD, lay.divider_y), (PANEL_W - PAD, lay.divider_y)]);
    stroke_path(g, &line, 1.0, false)?;

    text(g, te, "网络", 11.0, 15.0, 400, PAD, FORM_NET_LABEL_Y, 200.0, 0, pal.muted)?;
    text_mode(
        g, te, &edit.ssid, 13.5, 20.0, 600,
        PAD, FORM_SSID_Y, PANEL_W - 2.0 * PAD, 0, pal.fg, Mode::Ellipsis,
    )?;

    text(g, te, "密码", 11.0, 15.0, 400, PAD, FORM_PW_LABEL_Y, 200.0, 0, pal.muted)?;

    // 输入框：淡底 + 强调色描边（始终聚焦：打开即在输入态）
    set_color(g, with_alpha(pal.fg, 0.06))?;
    fill_round(g, form.input, 9.0)?;
    set_color(g, with_alpha(pal.accent, 0.85))?;
    stroke_round(g, form.input, 9.0, 1.0)?;

    let (text_x, max_w) = password_text_metrics(form);
    let text_y = form.input.top + (FORM_INPUT_H - 18.0) / 2.0;
    let shown = password_display(&edit.password, edit.reveal);
    let spec_of = |s: &str| TextSpec {
        s: s.to_string(),
        size: 13.5,
        line_h: 18.0,
        weight: 400,
        wrap: false,
        align: 0,
        tabular: false,
        spacing_em: 0.0,
    };
    let (tail, tail_w) = {
        let mut width_of = |part: &str| te.measure(&spec_of(part), 0.0).0;
        let (tail, tw) = tail_fitting(&shown, max_w, &mut width_of);
        (tail.to_string(), tw)
    };
    if !tail.is_empty() {
        text(g, te, &tail, 13.5, 18.0, 400, text_x, text_y, tail_w + 1.0, 0, pal.fg)?;
    }
    if ui.caret_on {
        let caret_x = text_x + tail_w + 1.0;
        set_color(g, pal.accent)?;
        fill_round(g, rect(caret_x, form.input.top + 10.0, 1.5, FORM_INPUT_H - 20.0), 0.75)?;
    }

    // 「显示 / 隐藏」切换（输入框右侧内嵌）
    let reveal_hot = ui.hover == Hover::PasswordReveal;
    let reveal_label = if edit.reveal { "隐藏" } else { "显示" };
    text(
        g, te, reveal_label, 11.0, 15.0, 400,
        form.reveal.left, form.reveal.top + (FORM_INPUT_H - 15.0) / 2.0, form.reveal.right - form.reveal.left,
        2, if reveal_hot { pal.fg } else { pal.muted },
    )?;

    // 提示 / 错误共用一行：高度固定，错误出现不会把窗口顶高或抖一下
    let (hint, hint_color) = match &edit.error {
        Some(e) => (e.as_str(), pal.danger),
        None => ("8–63 位密码，区分大小写", pal.muted),
    };
    text_mode(
        g, te, hint, 11.5, 17.0, 400,
        PAD, FORM_HINT_Y, PANEL_W - 2.0 * PAD, 0, hint_color, Mode::Ellipsis,
    )?;

    paint_secondary_button(
        g, te, pal, form.cancel, "取消", ui.hover == Hover::PasswordCancel,
    )?;
    paint_primary_button(
        g, te, pal, form.submit, "连接", ui.hover == Hover::PasswordSubmit,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use minicard_core::sysstatus::{WifiAuth, WifiCipher};

    fn net(ssid: &str, signal: u8, secured: bool, connected: bool, has_profile: bool) -> WifiNetwork {
        WifiNetwork {
            ssid: ssid.into(),
            signal,
            secured,
            connected,
            has_profile,
            profile: if has_profile { Some(ssid.into()) } else { None },
            auth: if secured { WifiAuth::Wpa2Psk } else { WifiAuth::Open },
            cipher: if secured { WifiCipher::Aes } else { WifiCipher::None },
        }
    }

    fn wifi(networks: Vec<WifiNetwork>) -> WifiState {
        WifiState { supported: true, loaded: true, networks, ..Default::default() }
    }

    fn ui<'a>(pending: Option<&'a str>) -> Ui {
        Ui { pending_ssid: pending.map(str::to_string), caret_on: true, ..Default::default() }
    }

    #[test]
    fn 第一行按连接方式给标题和详情() {
        assert_eq!(connection_title(&NetState::Wifi { ssid: Some("Home".into()) }), "Wi-Fi");
        assert_eq!(
            connection_detail(&NetState::Wifi { ssid: Some("Home".into()) }),
            Some("Home")
        );
        assert_eq!(connection_title(&NetState::Wifi { ssid: None }), "Wi-Fi");
        assert_eq!(connection_detail(&NetState::Wifi { ssid: None }), None);
        assert_eq!(connection_title(&NetState::Ethernet { name: Some("公司LAN".into()) }), "有线网络");
        assert_eq!(
            connection_detail(&NetState::Ethernet { name: Some("公司LAN".into()) }),
            Some("公司LAN")
        );
        assert_eq!(connection_title(&NetState::Offline), "未连接");
        assert_eq!(connection_title(&NetState::Unknown), "网络状态未知");
        assert_eq!(connection_detail(&NetState::Unknown), None);
    }

    #[test]
    fn 列表高度随可连接数量增长并在一屏后滚动() {
        let small = Layout::compute(&wifi(vec![net("A", 80, true, true, true)]), 0.0, false);
        let many: Vec<WifiNetwork> =
            (0..10).map(|i| net(&format!("网{i}"), 80 - i as u8 * 3, true, false, true)).collect();
        let big = Layout::compute(&wifi(many), 0.0, false);
        assert!(big.h > small.h, "更多 Wi-Fi 面板更高");
        assert!(small.scroll_max <= 0.0, "一行不滚");
        assert!(big.scroll_max > 0.0, "10 项溢出可滚");
        let shown_h = big.rows_view.bottom - big.rows_view.top;
        assert!(shown_h <= VIEW_ROWS as f32 * (ROW_H + ROW_GAP) + 0.01, "一屏最多露 6 行");
        let bottom = Layout::compute(
            &wifi((0..10).map(|i| net(&format!("网{i}"), 50, false, false, false)).collect()),
            big.scroll_max,
            false,
        );
        let last = bottom.rows.last().unwrap().1;
        assert!(last.bottom <= bottom.rows_view.bottom + 0.01, "滚到底最后一行在视口内");
    }

    #[test]
    fn 行命中只认视口内且可操作的行() {
        let mut locked_new = net("LockedNew", 40, true, false, false);
        locked_new.auth = WifiAuth::Wpa3Sae;
        let list = wifi(vec![
            net("Home", 90, true, true, true),
            net("Office", 70, true, false, true),
            net("OpenNet", 55, false, false, false),
            locked_new,
        ]);
        let lay = Layout::compute(&list, 0.0, false);
        let center = |i: usize| {
            let r = lay.rows[i].1;
            ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0)
        };
        let u0 = ui(None);
        assert_eq!(lay.hover_at(center(1).0, center(1).1, &list, &u0), Hover::Row(1));
        assert_eq!(lay.hover_at(center(2).0, center(2).1, &list, &u0), Hover::Row(2));
        assert_eq!(lay.hover_at(center(0).0, center(0).1, &list, &u0), Hover::None, "已连接不显示可点");
        assert_eq!(lay.hover_at(center(3).0, center(3).1, &list, &u0), Hover::Row(3), "个人认证的新网络点开密码输入");
        assert_eq!(
            lay.hover_at(center(1).0, center(1).1, &list, &ui(Some("Office"))),
            Hover::None,
            "连接中不再可点"
        );
        assert_eq!(
            lay.hover_at(center(1).0, center(1).1, &list, &ui(Some("Other"))),
            Hover::None,
            "另一项连接中先不接新请求"
        );
        // 企业认证：没有已保存配置时只靠密码连不上 → 不可点
        let mut ent = net("Corp", 60, true, false, false);
        ent.auth = WifiAuth::Unsupported;
        let list2 = wifi(vec![ent]);
        let lay2 = Layout::compute(&list2, 0.0, false);
        let r = lay2.rows[0].1;
        assert_eq!(
            lay2.hover_at((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0, &list2, &u0),
            Hover::None
        );
        // 断开是独立按钮，点行体不触发断开
        let r0 = lay.rows[0].1;
        let btn = lay.disconnect_btn.expect("已连接行应有断开按钮");
        assert!(in_rect(&btn, (btn.left + btn.right) / 2.0, (btn.top + btn.bottom) / 2.0));
        assert_eq!(
            lay.hover_at((btn.left + btn.right) / 2.0, (btn.top + btn.bottom) / 2.0, &list, &u0),
            Hover::Disconnect
        );
        assert_eq!(lay.hover_at(r0.left + 60.0, (r0.top + r0.bottom) / 2.0, &list, &u0), Hover::None);
    }

    #[test]
    fn 刷新按钮只在列表视图有且可点() {
        let list = wifi(vec![net("Home", 80, true, true, true)]);
        let lay = Layout::compute(&list, 0.0, false);
        let rb = lay.refresh_btn.expect("有无线网卡时列表标题行应有刷新按钮");
        assert!(rb.right <= PANEL_W - PAD + 0.01 && rb.top < lay.rows_view.top);
        let (cx, cy) = ((rb.left + rb.right) / 2.0, (rb.top + rb.bottom) / 2.0);
        assert_eq!(lay.hover_at(cx, cy, &list, &ui(None)), Hover::Refresh);
        let busy = Ui { refresh_busy: true, ..ui(None) };
        assert_eq!(lay.hover_at(cx, cy, &list, &busy), Hover::None, "刷新中不重复触发");
        let mut no_card = wifi(vec![]);
        no_card.supported = false;
        assert!(Layout::compute(&no_card, 0.0, false).refresh_btn.is_none());
        let form = Layout::compute(&list, 0.0, true);
        assert!(form.refresh_btn.is_none() && form.disconnect_btn.is_none());
    }

    #[test]
    fn 密码视图有独立布局与三个命中区() {
        let list = wifi(vec![net("Home", 80, true, false, false)]);
        let lay = Layout::compute(&list, 12.0, true);
        let form = lay.form.expect("密码视图应有表单区域");
        assert!(lay.rows.is_empty() && lay.rows_view.bottom == lay.rows_view.top);
        assert_eq!(lay.h, FORM_H);
        assert_eq!(lay.scroll, 0.0, "密码视图不保留列表滚动");
        assert!(in_rect(&form.input, PAD + 1.0, FORM_INPUT_TOP + 1.0));
        assert!(
            !in_rect(&form.reveal, form.input.left + 1.0, form.input.top + 1.0),
            "显示/隐藏按钮在输入框右侧"
        );
        assert!(in_rect(&form.reveal, form.reveal.left + 2.0, form.reveal.top + 2.0));
        let mut u = ui(None);
        u.editing = Some(PasswordEdit { ssid: "Home".into(), password: String::new(), reveal: false, error: None });
        let center = |r: D2D_RECT_F| ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0);
        let (x, y) = center(form.reveal);
        assert_eq!(lay.hover_at(x, y, &list, &u), Hover::PasswordReveal);
        let (x, y) = center(form.cancel);
        assert_eq!(lay.hover_at(x, y, &list, &u), Hover::PasswordCancel);
        let (x, y) = center(form.submit);
        assert_eq!(lay.hover_at(x, y, &list, &u), Hover::PasswordSubmit);
        let (x, y) = center(form.input);
        assert_eq!(lay.hover_at(x, y, &list, &u), Hover::None);
        // 按钮互不重叠且都落在面板内
        assert!(form.cancel.right < form.submit.left && form.submit.right <= PANEL_W - PAD + 0.01);
        assert!(form.reveal.right <= form.input.right + 0.01);
        assert!(form.submit.bottom <= FORM_H);
    }

    #[test]
    fn 密码遮蔽与尾端裁剪保留最后输入的字符() {
        assert_eq!(password_display("abc", false), "●●●");
        assert_eq!(password_display("abc", true), "abc");
        assert_eq!(password_display("", false), "");
        // 假设每个字符宽 10：只放得下后 3 个
        let (tail, w) = tail_fitting("abcdefgh", 30.0, |s| s.chars().count() as f32 * 10.0);
        assert_eq!(tail, "fgh");
        assert!((w - 30.0).abs() < 0.01);
        let (tail, w) = tail_fitting("abc", 100.0, |s| s.chars().count() as f32 * 10.0);
        assert_eq!(tail, "abc");
        assert!((w - 30.0).abs() < 0.01);
        assert_eq!(tail_fitting("", 30.0, |_| 0.0), ("", 0.0));
    }

    #[test]
    fn 无网卡和扫描占位有明确文案() {
        assert_eq!(wifi_notice(&WifiState::default()), "正在扫描 Wi-Fi…");
        assert_eq!(
            wifi_notice(&WifiState { supported: false, loaded: true, ..Default::default() }),
            "未检测到无线网卡"
        );
        assert_eq!(
            wifi_notice(&WifiState { supported: true, loaded: true, ..Default::default() }),
            "未发现可连接的 Wi-Fi"
        );
        assert_eq!(
            wifi_notice(&WifiState {
                loaded: true,
                sample_error: Some("WLAN 服务不可用".into()),
                ..Default::default()
            }),
            "WLAN 服务不可用"
        );
        let has = wifi(vec![net("Home", 60, true, true, true)]);
        assert_eq!(wifi_notice(&has), "", "有网络时不显示占位文案");
    }

    #[test]
    fn 信号条按质量分四档() {
        assert_eq!(signal_bars(0), 1);
        assert_eq!(signal_bars(24), 1);
        assert_eq!(signal_bars(25), 2);
        assert_eq!(signal_bars(49), 2);
        assert_eq!(signal_bars(50), 3);
        assert_eq!(signal_bars(74), 3);
        assert_eq!(signal_bars(75), 4);
        assert_eq!(signal_bars(100), 4);
    }

    #[test]
    fn 错误行占位会把分隔线下移() {
        let ok = Layout::compute(&wifi(vec![net("A", 80, false, false, false)]), 0.0, false);
        let mut w = wifi(vec![net("A", 80, false, false, false)]);
        w.action_error = Some("连接失败".into());
        let err = Layout::compute(&w, 0.0, false);
        assert!(err.divider_y > ok.divider_y);
        assert!(err.h > ok.h);
    }
}
