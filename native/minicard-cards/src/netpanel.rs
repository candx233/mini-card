//! Dock 网络页面（点 Dock 网络格弹出）：同一扇常驻窗口里承载「Wi‑Fi 列表」与「密码输入」两页，
//! 两页之间左右滑动、底边钉住 Dock 上方并同步补间高度（不重建窗口、不硬切、不闪）。
//!
//! 与音频面板同一套面板口径：340 宽、同圆角、同 `Palette.veil` 玻璃底与 `pal.border` 描边；
//! 文字只用卡片的调色板 token（正文 `fg`、次级 `muted`、错误 `danger`、主按钮 `accent/on_accent`），
//! 分隔线用 `border` 原色。本模块只做纯逻辑（布局/分页/高度补间/命中/绘制）；窗口、原地 resize、
//! 动画推进与命令派发在 live 侧。
//!
//! 两种视图共用同一扇窗：
//! - 列表视图：已连接行带「断开」按钮；未连接的已保存/开放网络点行或「连接」直连；
//!   没有保存配置的个人认证加密网络点行进入密码视图，输入密码后新建配置并连接。
//! - 密码视图：网络名、密码输入框（显示/隐藏）、返回箭头（头部左侧，替代原装饰图标位）、连接按钮；
//!   底部不再有「取消」——返回箭头与 Esc 是同一个「返回列表」动作。密码明文只在本机内存里用到发命令为止。
//! - 高度自适应：列表高度继续按内容（0 行占位 / 1–6 行 / 错误行）决定；密码页固定 [`FORM_H`]。

use minicard_core::sysstatus::{
    wifi_connect_kind, wifi_password_supported, NetState, WifiConnectKind, WifiNetwork, WifiState,
};
use minicard_draw::color::Palette;
use minicard_draw::layout::TextSpec;
use minicard_draw::paint::{fill_round, set_color, stroke_path, stroke_round};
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
const FORM_SUBMIT_W: f32 = 84.0;
const REVEAL_W: f32 = 50.0;
/// 返回按钮：头部左侧 32×32 命中区，中心对齐原装饰图标位（用返回箭头替代它）。
const BACK_SIZE: f32 = 32.0;
const BACK_CX: f32 = PAD + 10.0;
const BACK_CY: f32 = 26.0;

/// 单程分页动画（列表 ↔ 密码）标称时长：ease-out cubic、240ms、无回弹。
pub const PAGE_MS: f32 = 240.0;
/// 列表数据自身变化（扫描到新网络 / 错误出现消失 / 清空等）时的原地高度补间。
pub const DATA_HEIGHT_MS: f32 = 160.0;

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
    /// 密码页头部左侧返回箭头（返回列表；与底部原「取消」合并为同一动作）
    PasswordBack,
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
    /// Some = 正在密码视图（密码流程进行中，活动输入态）
    pub editing: Option<PasswordEdit>,
    /// 密码输入光标这一拍是否亮（live 按 530ms 闪烁）
    pub caret_on: bool,
    /// 已发刷新扫描，短暂显示「刷新中…」
    pub refresh_busy: bool,
}

/// 密码视图各可点区域（布局与命中/绘制同源）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PasswordLayout {
    /// 头部左侧返回按钮（≥32×32 逻辑 px）
    pub back: D2D_RECT_F,
    pub input: D2D_RECT_F,
    pub reveal: D2D_RECT_F,
    pub submit: D2D_RECT_F,
}

/// 密码页固定几何（纯常量；`Layout::compute(.., true)` 与绘制共用）。
pub fn password_layout() -> PasswordLayout {
    let input = rect(PAD, FORM_INPUT_TOP, PANEL_W - 2.0 * PAD, FORM_INPUT_H);
    let reveal = rect(input.right - REVEAL_W, input.top, REVEAL_W, FORM_INPUT_H);
    let submit_right = PANEL_W - PAD;
    let submit = rect(submit_right - FORM_SUBMIT_W, FORM_BTN_TOP, FORM_SUBMIT_W, FORM_BTN_H);
    let back = rect(BACK_CX - BACK_SIZE / 2.0, BACK_CY - BACK_SIZE / 2.0, BACK_SIZE, BACK_SIZE);
    PasswordLayout { back, input, reveal, submit }
}

/// 一帧布局（全部是窗内逻辑坐标；行 rect 已扣滚动偏移）。
#[derive(Clone)]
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

impl Layout {
    /// 由网络/无线快照算布局（纯函数）。`scroll` 会被钳到 [0, scroll_max]。
    /// `editing` = 密码视图（布局固定为 [`FORM_H`]，不显示列表和滚动条）。
    ///
    /// 列表页高度继续按内容自适应：`rows_top + min(行数,6) 的视口高 + BOTTOM_PAD`，
    /// 0 行时按占位行高；错误提示出现时分隔线下移 12px、高度随内容行一起变化。
    pub fn compute(wifi: &WifiState, scroll: f32, editing: bool) -> Self {
        if editing {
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
                form: Some(password_layout()),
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

    /// 统一 hover 判定（只针对本布局对应那一页）：
    /// 密码视图只认输入框右侧显示/隐藏、头部返回、底部连接；
    /// 列表视图里刷新/断开按钮优先，其次滚动条，最后才是可操作的行。
    pub fn hover_at(&self, x: f32, y: f32, wifi: &WifiState, ui: &Ui) -> Hover {
        if let Some(form) = &self.form {
            if in_rect(&form.reveal, x, y) {
                return Hover::PasswordReveal;
            }
            if in_rect(&form.back, x, y) {
                return Hover::PasswordBack;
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

// ───────────────────────────── 分页 & 高度补间（纯逻辑） ─────────────────────────────

/// 两页之一。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    List,
    Password,
}

impl Page {
    fn target_pos(self) -> f32 {
        match self {
            Page::List => 0.0,
            Page::Password => 1.0,
        }
    }
}

/// ease-out cubic：单程 240ms 的缓动曲线，无回弹（t 线性 0..1 → 视觉进度 0..1）。
pub fn ease_out_cubic(t: f32) -> f32 {
    let u = t.clamp(0.0, 1.0);
    1.0 - (1.0 - u).powi(3)
}

/// 由「视觉位置」算两页的水平位移（逻辑 px）：0 = 列表完全在位 → `(0, +W)`；
/// 1 = 密码页完全在位 → `(-W, 0)`。中间位置 `(-p·W, (1-p)·W)`，两页始终首尾相接、互不重叠。
pub fn page_offsets_at(position: f32) -> (f32, f32) {
    let p = position.clamp(0.0, 1.0);
    let list_dx = if p == 0.0 { 0.0 } else { -p * PANEL_W };
    let form_dx = (1.0 - p) * PANEL_W;
    (list_dx, form_dx)
}

/// 页面高度补间：`from_h + (target_h - from_h) * leg_eased`（与水平位移共用同一条 leg 进度）。
pub fn page_height_at(from_h: f32, target_h: f32, leg_eased: f32) -> f32 {
    let e = leg_eased.clamp(0.0, 1.0);
    from_h + (target_h - from_h) * e
}

/// 分页状态机（纯逻辑，无时钟/无窗口）：列表 ↔ 密码的视觉位置、缓动段与方向。
///
/// * 单程 240ms ease-out cubic；`position()` 是已经缓动后的视觉位置（0 列表在窗内，1 密码页在窗内）。
/// * 动画中反向/再次进入：从当前 `pos` 连续折返、时长按剩余距离 `240ms × |to − pos|` 缩短，
///   不回跳、不叠两段动画（`leg` 始终只有一段）。
/// * `target()` 立即给出目标页：鼠标命中/键盘路由以它为准。
#[derive(Clone, Debug)]
pub struct Pager {
    pos: f32,
    target: Page,
    leg: Option<PageLeg>,
}

#[derive(Clone, Copy, Debug)]
struct PageLeg {
    from: f32,
    to: f32,
    elapsed_ms: f32,
    total_ms: f32,
}

impl Default for Pager {
    fn default() -> Self {
        Self::new()
    }
}

impl Pager {
    pub fn new() -> Self {
        Self { pos: 0.0, target: Page::List, leg: None }
    }

    /// 目标页（进入/返回一开口就确定；动画途中不变）。
    pub fn target(&self) -> Page {
        self.target
    }

    /// 当前视觉位置 0..1（已缓动；端点精确 0.0 / 1.0）。
    pub fn position(&self) -> f32 {
        self.pos
    }

    pub fn is_animating(&self) -> bool {
        self.leg.is_some()
    }

    /// 当前这一段 leg 已走过的缓动比例（0 在段起点，1 在段终点；无动画时视为 1）。
    pub fn leg_eased(&self) -> f32 {
        match self.leg {
            Some(l) => ease_out_cubic((l.elapsed_ms / l.total_ms.max(1e-4)).clamp(0.0, 1.0)),
            None => 1.0,
        }
    }

    /// 当前两页的水平位移（逻辑 px）。
    pub fn offsets(&self) -> (f32, f32) {
        page_offsets_at(self.pos)
    }

    /// 走向 `page`。同向已在途/已在目标页是 no-op；反向时从当前位置连续折返并按剩余距离缩短时长。
    pub fn go(&mut self, page: Page) {
        let to = page.target_pos();
        self.target = page;
        if let Some(l) = self.leg {
            if (l.to - to).abs() < 0.5 {
                // 已经在走向同一目标：绝不重启/叠加一段
                return;
            }
        } else if (self.pos - to).abs() <= 1e-6 {
            self.pos = to;
            self.leg = None;
            return;
        }
        let dist = (to - self.pos).abs();
        if dist <= 1e-6 {
            self.pos = to;
            self.leg = None;
            return;
        }
        let total_ms = (PAGE_MS * dist).max(1.0);
        self.leg = Some(PageLeg { from: self.pos, to, elapsed_ms: 0.0, total_ms });
    }

    /// 推进 `dt_ms`。返回本拍是否在动画（leg 在跑或刚跑完这一拍）。
    pub fn advance(&mut self, dt_ms: f32) -> bool {
        let Some(l) = self.leg.as_mut() else {
            return false;
        };
        l.elapsed_ms += dt_ms.max(0.0);
        let u = (l.elapsed_ms / l.total_ms.max(1e-4)).clamp(0.0, 1.0);
        let e = ease_out_cubic(u);
        self.pos = l.from + (l.to - l.from) * e;
        if u >= 1.0 {
            let to = l.to;
            self.leg = None;
            self.pos = if to >= 0.5 { 1.0 } else { 0.0 };
            self.target = if to >= 0.5 { Page::Password } else { Page::List };
        }
        true
    }

    /// 立刻落到目标页（换屏/DPI 重建或关闭时用）：位置与目标精确一致，不重播动画。
    pub fn finish(&mut self) {
        if let Some(l) = self.leg.take() {
            self.pos = if l.to >= 0.5 { 1.0 } else { 0.0 };
        }
    }

    /// 回到初始态（列表在位、无动画）。
    pub fn reset(&mut self) {
        self.pos = 0.0;
        self.target = Page::List;
        self.leg = None;
    }
}

/// 通用高度补间（ease-out cubic）：用于「列表数据自身变化」导致的 160ms 原地高度过渡。
/// `retarget` 始终从当前显示值出发，半途改目标连续折返；到点精确等于目标。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HeightTween {
    from: f32,
    to: f32,
    elapsed_ms: f32,
    total_ms: f32,
    active: bool,
}

impl HeightTween {
    pub fn new(h: f32) -> Self {
        Self { from: h, to: h, elapsed_ms: 0.0, total_ms: 0.0, active: false }
    }

    pub fn value(&self) -> f32 {
        if !self.active {
            self.to
        } else {
            let u = (self.elapsed_ms / self.total_ms.max(1e-4)).clamp(0.0, 1.0);
            self.from + (self.to - self.from) * ease_out_cubic(u)
        }
    }

    pub fn target(&self) -> f32 {
        self.to
    }

    pub fn animating(&self) -> bool {
        self.active
    }

    pub fn snap(&mut self, h: f32) {
        self.from = h;
        self.to = h;
        self.elapsed_ms = 0.0;
        self.total_ms = 0.0;
        self.active = false;
    }

    /// 从当前显示值出发补间到 `to`，`total_ms` 内走完。目标与当前几乎相同 → 直接吸附返回 false。
    pub fn retarget(&mut self, to: f32, total_ms: f32) -> bool {
        let cur = self.value();
        if (to - cur).abs() < 0.01 {
            self.snap(to);
            return false;
        }
        self.from = cur;
        self.to = to;
        self.elapsed_ms = 0.0;
        self.total_ms = total_ms.max(1.0);
        self.active = true;
        true
    }

    /// 推进 `dt_ms`；返回本拍是否有变化（含刚好到点那拍）。
    pub fn advance(&mut self, dt_ms: f32) -> bool {
        if !self.active {
            return false;
        }
        self.elapsed_ms += dt_ms.max(0.0);
        if self.elapsed_ms >= self.total_ms {
            self.snap(self.to);
        }
        true
    }
}

/// 把逻辑像素位移落到设备像素网格（`dpi/96 × ss`），避免滑动中文字/图形停在亚像素上发虚。
pub fn quantize_dx(dx: f32, dpi: f32, ss: f32) -> f32 {
    let s = (if dpi.is_finite() && dpi > 0.0 { dpi / 96.0 } else { 1.0 }) * ss.max(1.0);
    let q = (dx * s).round() / s;
    if q == 0.0 { 0.0 } else { q }
}

// ───────────────────────────── 绘制入口 ─────────────────────────────

/// 弹层内绘制按钮用的小胶囊（「连接」/「断开」）：中性底，hover 提亮；禁用时整体减淡。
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

/// 一帧渲染所需的全部输入（由 live 每拍组装）。
pub struct View<'a> {
    pub ui: &'a Ui,
    /// 列表页布局（恒为列表模式 [`Layout::compute(.., false)`]，高度随内容/错误自适应）
    pub list: &'a Layout,
    /// 密码页布局与内容：活动输入态，或返回/提交后仍在滑出的暂存快照
    pub form: Option<(&'a PasswordLayout, &'a PasswordEdit)>,
    /// 当前窗口显示的逻辑高度（圆角底卡与描边按它画；底边由窗口贴住 Dock，顶边随高度移动）
    pub height: f32,
    /// 列表页水平位移（逻辑 px，来自 [`Pager::offsets`]）
    pub list_dx: f32,
    /// 密码页水平位移（逻辑 px）
    pub form_dx: f32,
}

/// 画整页（含 begin/end，与 `audiopanel::paint` 同一口径）。
///
/// 先按当前显示高度画圆角玻璃底卡；再把列表页/密码页按各自水平位移、裁在圆角底卡内绘制。
/// 水平位移先按设备像素取整再交给 `Gfx::set_anim_transform` 平移；画完统一 `reset_transform`，
/// 终态目标页位移精确 0（不设临时变换）、另一页完全在窗外不绘制。
pub fn paint(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    net: &NetState,
    wifi: &WifiState,
    v: &View,
) -> Result<()> {
    g.begin()?;
    let drawn = paint_inner(g, te, pal, net, wifi, v);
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
    v: &View,
) -> Result<()> {
    let height = v.height.max(1.0);
    let full = D2D_RECT_F { left: 0.0, top: 0.0, right: PANEL_W, bottom: height };
    set_color(g, pal.veil)?;
    fill_round(g, full, RADIUS)?;

    let pages = (|| -> Result<()> {
        g.push_clip_round(full, RADIUS)?;
        let drawn = (|| -> Result<()> {
            // 列表页：dx ∈ (−W, W) 才在卡片内可见。位移量化到设备像素后平移，0 时不设变换。
            if v.list_dx > -PANEL_W + 0.01 && v.list_dx < PANEL_W - 0.01 {
                let q = quantize_dx(v.list_dx, g.dpi, g.scale);
                let moved = q != 0.0;
                if moved {
                    g.set_anim_transform((0.0, 0.0), 1.0, 0.0, (q, 0.0));
                }
                let r = paint_list(g, te, pal, net, wifi, v.list, v.ui);
                if moved {
                    g.reset_transform();
                }
                r?;
            }
            // 密码页：同样只画落在卡片范围内的；终态（dx=0）不设临时变换。
            if let Some((form, edit)) = v.form {
                if v.form_dx > -PANEL_W + 0.01 && v.form_dx < PANEL_W - 0.01 {
                    let q = quantize_dx(v.form_dx, g.dpi, g.scale);
                    let moved = q != 0.0;
                    if moved {
                        g.set_anim_transform((0.0, 0.0), 1.0, 0.0, (q, 0.0));
                    }
                    let r = paint_password_form(g, te, pal, net, form, edit, v.ui);
                    if moved {
                        g.reset_transform();
                    }
                    r?;
                }
            }
            Ok(())
        })();
        g.pop_clip_round();
        // 无论绘制成功与否都精确回到恒等变换（不残留滑动位移）
        g.reset_transform();
        drawn
    })();
    pages?;

    // 描边（与卡片/音频面板同一口径，落整像素，跟随当前显示高度）。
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
            crate::glyphs::paint_signal_bars(g, pal, r.left + 10.0, cy, n.signal)?;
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
                    crate::glyphs::paint_lock(g, pal, btn.left - 14.0, cy, lock_color)?;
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

/// 密码页内容（不画底卡/描边，由 [`paint_inner`] 负责）：头部左侧是返回箭头按钮（替代原装饰图标位），
/// 底部只有「连接」主按钮；无「取消」。
fn paint_password_form(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    net: &NetState,
    form: &PasswordLayout,
    edit: &PasswordEdit,
    ui: &Ui,
) -> Result<()> {
    let _ = net;
    // 头部：返回箭头按钮（hover 淡底、常态透明）+ 标题。箭头替代原 Wi-Fi 装饰图标位。
    let back_hot = ui.hover == Hover::PasswordBack;
    if back_hot {
        set_color(g, with_alpha(pal.fg, 0.10))?;
        fill_round(g, form.back, 9.0)?;
    }
    let bcx = (form.back.left + form.back.right) / 2.0;
    let bcy = (form.back.top + form.back.bottom) / 2.0;
    crate::glyphs::paint_back_arrow(g, pal, bcx, bcy, pal.fg)?;
    text(g, te, "连接到 Wi-Fi", 16.0, 24.0, 600, PAD + 32.0, 14.0, 220.0, 0, pal.fg)?;

    set_color(g, pal.border)?;
    let line = Path::polyline(&[(PAD, FORM_DIVIDER_Y), (PANEL_W - PAD, FORM_DIVIDER_Y)]);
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

    // 底部只有「连接」唯一主按钮（原底部「取消」已并入头部返回箭头）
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

    fn center(r: D2D_RECT_F) -> (f32, f32) {
        ((r.left + r.right) / 2.0, (r.top + r.bottom) / 2.0)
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

    /// 任务 3：列表高度按 0/1/5/6/12 行 × 错误有/无继续自适应；密码页固定 244。
    #[test]
    fn 列表高度按内容自适应且密码页固定244() {
        // (行数, 无错误高, 有错误高)
        // 无错误：divider 54 + 12 + LABEL 22 = rows_top 88；视口 = min(行数×34, 204)，0 行按 1 行占位 34；
        // 有错误：divider 下移 12 → rows_top 100，其余同。底部 14。
        let cases = [
            (0usize, 136.0f32, 148.0f32),
            (1, 136.0, 148.0),
            (5, 272.0, 284.0),
            (6, 306.0, 318.0),
            (12, 306.0, 318.0),
        ];
        for (n, ok_h, err_h) in cases {
            let nets: Vec<WifiNetwork> =
                (0..n).map(|i| net(&format!("n{i}"), 60, true, false, true)).collect();
            let ok = Layout::compute(&wifi(nets.clone()), 0.0, false);
            assert!((ok.h - ok_h).abs() < 0.01, "{n} 行无错误：h={} 期望 {ok_h}", ok.h);
            assert_eq!(ok.form, None);
            let mut w = wifi(nets);
            w.action_error = Some("连接失败".into());
            let err = Layout::compute(&w, 0.0, false);
            assert!((err.h - err_h).abs() < 0.01, "{n} 行有错误：h={} 期望 {err_h}", err.h);
            assert_eq!(err.divider_y - ok.divider_y, 12.0, "错误行把分隔线下移 12px");
            assert_eq!(err.h - ok.h, 12.0, "错误行让列表整体高 12px");
            // 同一份 wifi 的密码页高度恒为 FORM_H，与行数/错误无关
            let form = Layout::compute(&w, 0.0, true);
            assert_eq!(form.h, FORM_H);
            assert_eq!(FORM_H, 244.0);
            assert!(form.rows.is_empty() && form.rows_view.bottom == form.rows_view.top);
            assert_eq!(form.scroll, 0.0);
        }
        // 1/5/6 行各自紧凑，不共用固定大卡片
        let h1 = Layout::compute(&wifi((0..1).map(|i| net(&format!("a{i}"), 50, true, false, true)).collect()), 0.0, false).h;
        let h5 = Layout::compute(&wifi((0..5).map(|i| net(&format!("a{i}"), 50, true, false, true)).collect()), 0.0, false).h;
        let h6 = Layout::compute(&wifi((0..6).map(|i| net(&format!("a{i}"), 50, true, false, true)).collect()), 0.0, false).h;
        assert!(h1 < h5 && h5 < h6 && h6 < 400.0);
    }

    /// 密码页（含返回按钮）所有 rect 都在面板内、互不重叠；底部无「取消」。
    #[test]
    fn 密码页几何在面板内且互不重叠() {
        let lay = Layout::compute(&wifi(vec![net("Home", 80, true, false, false)]), 0.0, true);
        let form = lay.form.expect("密码视图应有表单区域");
        // 返回按钮 ≥32×32、位于头部左侧、不越界也不压标题起点
        assert!((form.back.right - form.back.left) >= 32.0 && (form.back.bottom - form.back.top) >= 32.0);
        assert!(form.back.left >= 0.0 && form.back.top >= 0.0);
        assert!(form.back.right < PAD + 32.0 + 1.0, "返回按钮右缘应在标题文字起点之前");
        assert!(form.back.bottom < FORM_DIVIDER_Y, "返回按钮在头部区域、不跨分隔线");
        assert!((form.back.left + form.back.right) / 2.0 == BACK_CX);
        assert!((form.back.top + form.back.bottom) / 2.0 == BACK_CY);
        let within = |r: D2D_RECT_F| {
            r.left >= 0.0 && r.top >= 0.0 && r.right <= PANEL_W + 0.01 && r.bottom <= FORM_H + 0.01
        };
        for (name, r) in [("back", form.back), ("input", form.input), ("reveal", form.reveal), ("submit", form.submit)] {
            assert!(within(r), "{name} 越出面板: {r:?}");
        }
        // reveal 嵌在 input 右端内
        assert!(form.reveal.left > form.input.left && form.reveal.right <= form.input.right + 0.01);
        assert_eq!(form.reveal.top, form.input.top);
        assert_eq!(form.reveal.bottom, form.input.bottom);
        // 输入框与返回按钮/分隔线/提示行/底部按钮不重叠
        assert!(form.input.top > FORM_DIVIDER_Y && form.back.bottom < form.input.top);
        assert!(form.input.bottom < FORM_HINT_Y && FORM_HINT_Y + 17.0 < form.submit.top);
        // 连接按钮在底部右侧、唯一主按钮；原「取消」位置不再有按钮
        assert!(form.submit.right <= PANEL_W - PAD + 0.01);
        assert!(form.submit.top > form.input.bottom);
        assert!(form.submit.left > PAD + 100.0, "底部左侧原有取消位置应留空");
        let no_overlap = |a: D2D_RECT_F, b: D2D_RECT_F| {
            a.right <= b.left || b.right <= a.left || a.bottom <= b.top || b.bottom <= a.top
        };
        for (a, b, name) in [
            (form.back, form.input, "back/input"),
            (form.back, form.submit, "back/submit"),
            (form.input, form.submit, "input/submit"),
        ] {
            assert!(no_overlap(a, b), "{name} 重叠");
        }
        // 密码页不显示网络图标/列表按钮
        assert!(lay.rows.is_empty() && lay.refresh_btn.is_none() && lay.disconnect_btn.is_none() && lay.scroll_thumb.is_none());
    }

    #[test]
    fn 列表非文本矩形都在面板内且互不重叠() {
        let list = wifi(vec![
            net("Home", 90, true, true, true),
            net("Office", 70, true, false, true),
            net("OpenNet", 55, false, false, false),
        ]);
        let lay = Layout::compute(&list, 0.0, false);
        let within = |r: D2D_RECT_F| {
            r.left >= 0.0 && r.top >= 0.0 && r.right <= PANEL_W + 0.01 && r.bottom <= lay.h + 0.01
        };
        assert!(within(lay.rows_view));
        for (_, r) in &lay.rows {
            assert!(within(*r));
        }
        if let Some(rb) = lay.refresh_btn {
            assert!(within(rb));
            assert!(rb.left >= PAD && rb.top < lay.rows_view.top);
        }
        if let Some(db) = lay.disconnect_btn {
            assert!(within(db));
            let row0 = lay.rows[0].1;
            assert!(db.top >= row0.top && db.bottom <= row0.bottom && db.right <= row0.right);
            for (_, r) in lay.rows.iter().skip(1) {
                assert!(db.bottom <= r.top || db.top >= r.bottom);
            }
        }
        for w in lay.rows.windows(2) {
            assert!(w[0].1.bottom <= w[1].1.top + 0.01, "行间不重叠");
        }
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
        // 连接按钮（未连接行右侧）命中：默认不 hover 行体，但点按钮仍走 Row
        let r1 = lay.rows[1].1;
        let b1 = row_button_rect(r1);
        assert!(in_rect(&b1, r1.left + 1.0, r1.top + 1.0) || (b1.left >= r1.left && b1.right <= r1.right));
        let (bx, by) = ((b1.left + b1.right) / 2.0, (b1.top + b1.bottom) / 2.0);
        assert_eq!(lay.hover_at(bx, by, &list, &u0), Hover::Row(1));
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
    fn 密码页命中为返回显示隐藏与连接且取消已移除() {
        let list = wifi(vec![net("Home", 80, true, false, false)]);
        let lay = Layout::compute(&list, 12.0, true);
        let form = lay.form.unwrap();
        let mut u = ui(None);
        u.editing = Some(PasswordEdit { ssid: "Home".into(), password: String::new(), reveal: false, error: None });
        let (x, y) = center(form.reveal);
        assert_eq!(lay.hover_at(x, y, &list, &u), Hover::PasswordReveal);
        // 头部返回按钮：中心与四角内缩命中
        let (x, y) = center(form.back);
        assert_eq!(lay.hover_at(x, y, &list, &u), Hover::PasswordBack);
        assert_eq!(lay.hover_at(form.back.left + 0.5, form.back.top + 0.5, &list, &u), Hover::PasswordBack);
        assert_eq!(lay.hover_at(form.back.right - 0.5, form.back.bottom - 0.5, &list, &u), Hover::PasswordBack);
        assert_eq!(lay.hover_at(form.back.left - 1.0, y, &list, &u), Hover::None);
        // 连接提交
        let (x, y) = center(form.submit);
        assert_eq!(lay.hover_at(x, y, &list, &u), Hover::PasswordSubmit);
        // 输入框本体不产生按钮命中
        let (x, y) = center(form.input);
        assert_eq!(lay.hover_at(x, y, &list, &u), Hover::None);
        // 原来底部左侧「取消」的位置不再命中任何按钮（返回已并入头部）
        let former_cancel_center = (form.submit.left - 8.0 - 72.0 / 2.0, form.submit.top + 17.0);
        assert_eq!(lay.hover_at(former_cancel_center.0, former_cancel_center.1, &list, &u), Hover::None);
        // 但该位置在列表页布局下不是控件区（避免漏网）
        let list_lay = Layout::compute(&list, 0.0, false);
        assert_eq!(list_lay.hover_at(former_cancel_center.0, former_cancel_center.1, &list, &u), Hover::None);
    }

    #[test]
    fn 密码遮蔽与尾端裁剪保留最后输入的字符() {
        assert_eq!(password_display("abc", false), "●●●");
        assert_eq!(password_display("abc", true), "abc");
        assert_eq!(password_display("", false), "");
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

    // ── 分页状态机 ──────────────────────────────────────────────────────

    #[test]
    fn 分页缓动与位移端点正确且无回弹() {
        // ease-out cubic：起步快、尾段贴位、无过冲
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert!((ease_out_cubic(0.5) - 0.875).abs() < 1e-6);
        let mut last = 0.0f32;
        for i in 0..=1000 {
            let e = ease_out_cubic(i as f32 / 1000.0);
            assert!(e >= last - 1e-7 && (0.0..=1.0).contains(&e), "缓动回头/越界 e={e} < {last}");
            last = e;
        }
        // 位移端点：p=0 → (0, +W)，p=1 → (−W, 0)（带符号的 +0.0）
        let (l0, f0) = page_offsets_at(0.0);
        assert_eq!(l0, 0.0);
        assert!(l0.is_sign_positive(), "p=0 列表位移应是 +0.0");
        assert_eq!(f0, PANEL_W);
        let (l1, f1) = page_offsets_at(1.0);
        assert_eq!(l1, -PANEL_W);
        assert_eq!(f1, 0.0);
        // 中间始终两页首尾相接、合起来正好一宽、不重叠
        for i in 0..=100 {
            let p = i as f32 / 100.0;
            let (lx, fx) = page_offsets_at(p);
            assert!((fx - lx - PANEL_W).abs() < 1e-4, "p={p}: 两页应首尾相接 ({lx},{fx})");
            assert!((0.0..=PANEL_W).contains(&fx) && (-PANEL_W..=0.0).contains(&lx));
        }
        // 越界输入钳位（不外弹）
        assert_eq!(page_offsets_at(-0.5), page_offsets_at(0.0));
        assert_eq!(page_offsets_at(1.5), page_offsets_at(1.0));
    }

    #[test]
    fn pager正向单程240ms缓出且终态精确() {
        let mut p = Pager::new();
        assert_eq!(p.target(), Page::List);
        assert!(!p.is_animating());
        assert_eq!(p.offsets(), (0.0, PANEL_W));
        // 进入密码页：立即确定目标页，位置从 0 起步
        p.go(Page::Password);
        assert_eq!(p.target(), Page::Password);
        assert!(p.is_animating());
        assert_eq!(p.position(), 0.0);
        assert_eq!(p.offsets(), (0.0, PANEL_W));
        // 半程（120ms）：ease-out cubic(0.5)=0.875 → 列表已左移 87.5%，密码页从右滑到只剩 12.5% 在窗内
        p.advance(120.0);
        assert!((p.position() - 0.875).abs() < 1e-6, "pos={}", p.position());
        let (lx, fx) = p.offsets();
        assert!((lx + 0.875 * PANEL_W).abs() < 1e-4);
        assert!((fx - 0.125 * PANEL_W).abs() < 1e-4);
        assert!(p.is_animating(), "120ms 还没到");
        // 239ms 仍未完成；240ms 整到点，位置/偏移精确落地、不再动画
        p.advance(119.0);
        assert!(p.is_animating());
        assert!(p.position() <= 1.0);
        p.advance(1.0);
        assert!(!p.is_animating());
        assert_eq!(p.position(), 1.0);
        assert_eq!(p.target(), Page::Password);
        assert_eq!(p.offsets(), (-PANEL_W, 0.0));
        // 已在密码页再 go(Password) 是 no-op
        p.go(Page::Password);
        assert!(!p.is_animating());
        assert_eq!(p.position(), 1.0);
        // 反向单程同样 240ms
        p.go(Page::List);
        assert_eq!(p.target(), Page::List);
        assert!(p.is_animating());
        p.advance(239.0);
        assert!(p.is_animating(), "返回单程 240ms：239ms 还没到");
        p.advance(1.0);
        assert!(!p.is_animating());
        assert_eq!(p.position(), 0.0);
        assert_eq!(p.offsets(), (0.0, PANEL_W));
    }

    #[test]
    fn pager逐帧推进连续无跳变无回弹() {
        // 60fps 推进：全程单调、位移连续、绝不越出 [0,1]
        let mut p = Pager::new();
        p.go(Page::Password);
        let mut last_pos = p.position();
        let mut last_fx = p.offsets().1;
        let mut frames = 0;
        // 200Hz 更接近真机渲染节奏
        while p.is_animating() && frames < 200 {
            p.advance(5.0);
            frames += 1;
            let pos = p.position();
            assert!(pos >= last_pos - 1e-7 && pos <= 1.0 + 1e-7, "回头/越界 pos={pos} < {last_pos}");
            let fx = p.offsets().1;
            assert!(fx <= last_fx + 1e-4, "密码页回弹 fx={fx} > {last_fx}");
            // ease-out cubic 起点速度 = 3W/240ms；5ms 步长的位移须 ≤ 该连续曲线本拍增量（≈21px），
            // 不出现比缓动曲线更快的跳变，且首帧之后逐帧变小
            let bound = 3.0 * PANEL_W * (5.0 / PAGE_MS) + 0.05;
            assert!(
                (fx - last_fx).abs() <= bound,
                "单帧跳变 {} > 缓动曲线允许 {bound}",
                (fx - last_fx).abs()
            );
            last_pos = pos;
            last_fx = fx;
        }
        assert!(!p.is_animating());
        assert_eq!(p.position(), 1.0);
        assert_eq!(p.offsets(), (-PANEL_W, 0.0));
        assert!(frames >= 2, "必须有中间帧（actual {frames}）");
    }

    #[test]
    fn pager半途反向从当前进度连续折返且时长按剩余距离缩短() {
        let mut p = Pager::new();
        p.go(Page::Password);
        p.advance(120.0);
        let mid = p.position();
        assert!((mid - 0.875).abs() < 1e-6);
        // 半途按返回：位置不跳，目标立刻变回列表
        p.go(Page::List);
        assert_eq!(p.target(), Page::List);
        assert!(p.is_animating());
        assert_eq!(p.position(), mid, "折返瞬间位置必须连续，不回跳");
        // 剩余距离 0.875 → 时长 240×0.875 = 210ms（小于整程 240ms）
        p.advance(0.0);
        assert_eq!(p.position(), mid);
        p.advance(105.0); // 半程：ease_out_cubic(0.5)=0.875 → pos=0.875*(1−0.875)=0.109375
        assert!((p.position() - 0.109375).abs() < 1e-6, "pos={}", p.position());
        assert!(p.position() < mid && p.position() >= 0.0);
        p.advance(104.0);
        assert!(p.is_animating(), "105+104=209ms 还未到点");
        p.advance(1.0);
        assert!(!p.is_animating());
        assert_eq!(p.position(), 0.0);
        assert_eq!(p.offsets(), (0.0, PANEL_W));

        // 再次进入：半途（比如反向 105ms 处 pos≈0.109375）又点「连接」→ 从当前进度连续反向
        let mut q = Pager::new();
        q.go(Page::Password);
        q.advance(120.0);
        q.go(Page::List);
        q.advance(105.0);
        let turn = q.position();
        assert!((turn - 0.109375).abs() < 1e-6);
        q.go(Page::Password);
        assert_eq!(q.target(), Page::Password);
        assert_eq!(q.position(), turn, "再次进入瞬间位置连续");
        // 剩余距离 1−turn=0.890625 → 时长 ≈ 240×0.890625 ≈ 213.75ms
        q.advance(106.0);
        assert!(q.is_animating() && q.position() > turn);
        q.advance(108.0);
        assert!(!q.is_animating(), "按剩余距离缩短的时长应已到点");
        assert_eq!(q.position(), 1.0);
        assert_eq!(q.offsets(), (-PANEL_W, 0.0));
    }

    #[test]
    fn pager同向重复调用不叠两段动画() {
        let mut p = Pager::new();
        p.go(Page::Password);
        p.advance(100.0);
        let before = p.position();
        // 连点/重入同向：不重置时间基、不叠加速
        p.go(Page::Password);
        assert_eq!(p.position(), before);
        p.advance(20.0);
        let after = p.position();
        // 120ms 时的位置必须等于一次干净单程的 120ms：0.875
        assert!((after - 0.875).abs() < 1e-6, "重复调用后时间基被重置了: {after}");
        p.advance(120.0);
        assert!(!p.is_animating());
        assert_eq!(p.position(), 1.0);
        // 已经到点后再调用同一页：无动画
        p.go(Page::Password);
        assert!(!p.is_animating());
    }

    #[test]
    fn pager完成与重置精确落到端点() {
        let mut p = Pager::new();
        p.go(Page::Password);
        p.advance(50.0);
        assert!(p.position() > 0.0 && p.position() < 1.0);
        p.finish(); // 换屏/DPI 重建：直接落到目标页，不重播
        assert!(!p.is_animating());
        assert_eq!(p.position(), 1.0);
        assert_eq!(p.target(), Page::Password);
        assert_eq!(p.offsets(), (-PANEL_W, 0.0));
        p.go(Page::List);
        p.advance(30.0);
        p.reset(); // 重新打开：回列表在位
        assert!(!p.is_animating());
        assert_eq!(p.target(), Page::List);
        assert_eq!(p.position(), 0.0);
        assert_eq!(p.offsets(), (0.0, PANEL_W));
    }

    /// 滑动中目标页决定命中：正向滑动只认密码页控件、反向滑动只认列表页控件。
    #[test]
    fn 滑动中hover只作用于目标页控件() {
        let list = wifi(vec![
            net("Home", 90, true, true, true),
            net("Office", 70, true, false, true),
        ]);
        let list_lay = Layout::compute(&list, 0.0, false);
        let form_lay = Layout::compute(&list, 0.0, true);
        let form = form_lay.form.unwrap();
        let row_pt = center(list_lay.rows[1].1);
        let back_pt = center(form.back);
        let submit_pt = center(form.submit);
        let mut u = ui(None);
        let mut p = Pager::new();
        // 列表态
        assert_eq!(p.target(), Page::List);
        assert_eq!(list_lay.hover_at(row_pt.0, row_pt.1, &list, &u), Hover::Row(1));
        assert_eq!(list_lay.hover_at(back_pt.0, back_pt.1, &list, &u), Hover::None);
        // 正向滑动中（目标已是密码页）：目标页控件可 hover，旧列表行不再命中
        p.go(Page::Password);
        p.advance(60.0);
        assert!(p.is_animating());
        assert_eq!(p.target(), Page::Password);
        u.editing = Some(PasswordEdit { ssid: "Office".into(), password: String::new(), reveal: false, error: None });
        let target_lay = match p.target() { Page::List => &list_lay, Page::Password => &form_lay };
        assert_eq!(target_lay.hover_at(back_pt.0, back_pt.1, &list, &u), Hover::PasswordBack);
        assert_eq!(target_lay.hover_at(submit_pt.0, submit_pt.1, &list, &u), Hover::PasswordSubmit);
        assert_eq!(target_lay.hover_at(row_pt.0, row_pt.1, &list, &u), Hover::None, "旧列表行不在目标页");
        // 反向滑动中（目标变回列表）：只认列表页控件，密码页按钮不再命中
        p.go(Page::List);
        p.advance(40.0);
        assert!(p.is_animating());
        assert_eq!(p.target(), Page::List);
        let target_lay = match p.target() { Page::List => &list_lay, Page::Password => &form_lay };
        assert_eq!(target_lay.hover_at(row_pt.0, row_pt.1, &list, &u), Hover::Row(1));
        assert_eq!(target_lay.hover_at(back_pt.0, back_pt.1, &list, &u), Hover::None);
        // 滑动结束后目标页控件照常命中
        p.advance(240.0);
        assert!(!p.is_animating());
        assert_eq!(p.target(), Page::List);
        assert_eq!(list_lay.hover_at(row_pt.0, row_pt.1, &list, &u), Hover::Row(1));
    }

    // ── 高度补间 ────────────────────────────────────────────────────────

    #[test]
    fn 高度补间端点等于布局高度且中点连续有界() {
        let small = Layout::compute(&wifi(vec![net("A", 80, false, false, false)]), 0.0, false);
        let many = Layout::compute(
            &wifi((0..6).map(|i| net(&format!("n{i}"), 60, true, false, true)).collect()),
            0.0,
            false,
        );
        assert!(small.h < many.h);
        // 164ms 补间：起止等于两页布局高度
        let mut tw = HeightTween::new(small.h);
        assert!(!tw.animating());
        assert_eq!(tw.value(), small.h);
        // 数据变化：从小列表到大列表，160ms ease-out
        assert!(tw.retarget(many.h, DATA_HEIGHT_MS));
        assert_eq!(tw.value(), small.h);
        assert!(tw.animating());
        // 中点：ease_out_cubic(0.5)=0.875
        tw.advance(80.0);
        let mid = tw.value();
        let expect = small.h + (many.h - small.h) * 0.875;
        assert!((mid - expect).abs() < 1e-3, "中点 {mid} 期望 {expect}");
        assert!(mid > small.h && mid < many.h);
        assert!(tw.animating());
        // 到点精确等于目标，且不再动画
        tw.advance(80.0);
        assert!(!tw.animating());
        assert_eq!(tw.value(), many.h);
        assert_eq!(tw.target(), many.h);
        // 已到目标再 retarget 同值：不启动动画
        assert!(!tw.retarget(many.h, DATA_HEIGHT_MS));
        assert!(!tw.animating());

        // 半途改目标（例如错误又消失）：从当前显示高度连续折返，不跳变
        let mut t2 = HeightTween::new(small.h);
        t2.retarget(many.h, DATA_HEIGHT_MS);
        t2.advance(40.0);
        let at_turn = t2.value();
        assert!(at_turn > small.h && at_turn < many.h);
        assert!(t2.retarget(small.h, DATA_HEIGHT_MS));
        assert_eq!(t2.value(), at_turn, "改目标那一瞬高度必须连续");
        assert!(t2.animating());
        let mut last = at_turn;
        for _ in 0..40 {
            t2.advance(5.0);
            let v = t2.value();
            assert!(v <= last + 1e-4 && v >= small.h - 1e-4, "下折途中有界单调 {v} / {last} / {}", small.h);
            last = v;
        }
        assert!(!t2.animating());
        assert_eq!(t2.value(), small.h);
    }

    #[test]
    fn 页面切换高度与水平进度同一条缓动且端点等于各页布局高() {
        // 列表页（2 行）→ 密码页：同一 leg 进度驱动水平位移与高度
        let list = Layout::compute(&wifi(vec![net("A", 80, false, false, false), net("B", 70, true, false, true)]), 0.0, false);
        let form_h = Layout::compute(&wifi(vec![]), 0.0, true).h;
        assert_eq!(form_h, 244.0);
        let from_h = list.h;
        // 端点
        assert_eq!(page_height_at(from_h, form_h, 0.0), from_h);
        assert_eq!(page_height_at(from_h, form_h, 1.0), form_h);
        // 与 Pager 的 leg_eased 同步：逐帧 pos 与高度使用同一个 e
        let mut p = Pager::new();
        p.go(Page::Password);
        let mut last_h = from_h;
        let mut last_dx = 0.0f32;
        let mut steps = 0;
        while p.is_animating() && steps < 100 {
            p.advance(5.0);
            steps += 1;
            let e = p.leg_eased();
            let h = page_height_at(from_h, form_h, e);
            let (lx, _) = p.offsets();
            assert!(h >= from_h - 1e-4 && h <= form_h + 1e-4, "高度越界 {h}");
            assert!(h >= last_h - 1e-4 && h <= form_h, "高度回溯 {h} < {last_h}");
            let progress = (h - from_h) / (form_h - from_h);
            assert!((progress - e).abs() < 1e-4, "高度与水平进度不是同一条缓动 {progress} vs {e}");
            assert!(lx <= last_dx + 1e-4);
            last_h = h;
            last_dx = lx;
        }
        assert!(!p.is_animating());
        assert_eq!(page_height_at(from_h, form_h, p.leg_eased()), form_h);
        // 半途反向：从当前显示高度折返（非从目标高跳回）
        let mut p2 = Pager::new();
        p2.go(Page::Password);
        p2.advance(80.0);
        let h_mid = page_height_at(from_h, form_h, p2.leg_eased());
        assert!(h_mid > from_h && h_mid < form_h);
        p2.go(Page::List);
        let h_turn = page_height_at(h_mid, from_h, p2.leg_eased());
        assert!((h_turn - h_mid).abs() < 1e-4, "折返起点 = 当前显示高度");
        p2.advance(60.0);
        let h_after = page_height_at(h_mid, from_h, p2.leg_eased());
        assert!(h_after < h_mid && h_after >= from_h);
        p2.advance(300.0);
        assert!(!p2.is_animating());
        assert_eq!(page_height_at(h_mid, from_h, p2.leg_eased()), from_h);
    }

    #[test]
    fn 滑动位移量化到设备像素且端点精确零() {
        // 96dpi：整逻辑像素；150% (144dpi)：1/1.5 逻辑像素；125%：0.8 逻辑 px
        for (dpi, ss) in [(96.0f32, 1.0f32), (120.0, 1.0), (144.0, 1.0), (192.0, 1.0), (96.0, 2.0)] {
            let s = dpi / 96.0 * ss;
            // 零位移保持正零（终态不设临时变换）
            let q0 = quantize_dx(0.0, dpi, ss);
            assert!(q0 == 0.0 && q0.is_sign_positive());
            // 任意中间位移量化后 ×s 是整数（落整设备像素）
            for dx in [-333.3333f32, -187.5, -61.2, -1.7, 41.25, 173.9, 299.99] {
                let q = quantize_dx(dx, dpi, ss);
                let dev = q * s;
                assert!((dev - dev.round()).abs() < 1e-3, "dx={dx} dpi={dpi} ss={ss}: {dev} 不是整设备像素");
                assert!((q - dx).abs() <= 0.5 / s + 1e-4, "量化误差过大 {q} vs {dx}");
            }
            // 端点 ±PANEL_W：在 96/120/144/192 & ss=1/2 下都是整设备像素（340×1.5=510 等）
            for dx in [PANEL_W, -PANEL_W] {
                let q = quantize_dx(dx, dpi, ss);
                assert_eq!(q, dx, "端点位移 {dx} 在 {dpi}dpi×{ss} 下应精确不偏移");
            }
        }
    }

    /// paint 的可见性门槛：到位那一帧只有目标页在窗内（另一页 dx=±W 不画），中间帧两页都在 (±0~W)。
    #[test]
    fn 分页端点只留目标页中间帧两页都在镜头内() {
        let in_frame = |dx: f32| dx > -PANEL_W + 0.01 && dx < PANEL_W - 0.01;
        let mut p = Pager::new();
        let (lx, fx) = p.offsets();
        assert!(in_frame(lx) && !in_frame(fx), "列表静止：只画列表");
        p.go(Page::Password);
        p.advance(96.0); // 40%
        let (lx, fx) = p.offsets();
        assert!(in_frame(lx) && in_frame(fx), "滑动中两页同时在卡片内 ({lx},{fx})");
        assert!(lx < 0.0 && fx > 0.0, "列表左滑、密码页从右滑入");
        p.advance(144.0);
        let (lx, fx) = p.offsets();
        assert_eq!((lx, fx), (-PANEL_W, 0.0));
        assert!(!in_frame(lx) && in_frame(fx), "终态只画密码页且位移精确 0");
        p.go(Page::List);
        p.advance(120.0);
        let (lx, fx) = p.offsets();
        assert!(in_frame(lx) && in_frame(fx), "返回中途两页同时在卡片内");
        assert!(fx > 0.0, "密码页向右滑出");
        p.advance(120.0);
        let (lx, fx) = p.offsets();
        assert_eq!((lx, fx), (0.0, PANEL_W));
        assert!(in_frame(lx) && !in_frame(fx), "回到列表终态只画列表且位移精确 0");
    }

}
