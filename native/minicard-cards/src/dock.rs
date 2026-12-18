//! Dock 自绘：玻璃条 + 真图标 + 分组线 + 运行点 + **悬停余弦放大**。
//!
//! 几何口径全部照 `web/dock.html` 抄（那边是验收基准，不是参考）：
//! * 条高 = `size + 16`；条宽 = `n×(size+12) + 24 + 分组线数×8`（16 项/48px/2 线 = 1000）；
//! * 窗口 = 条宽 + 两侧 `side_reserve`、条高 + `TOP_RESERVE`（172，留给气泡/菜单）；
//! * 放大：`u = (rest_i − px)/(5·size) + 0.5`、`b = (1−cos 2πu)/2`（窗口外恒 0）、
//!   `k = 1 + mag/100·b·ease`，上限 `1 + 36/size`；
//! * 布点 = **宽度累加 + 整行居中**（没有锚点，指针只改宽度，行不会漂）；
//! * 条宽 = `bar_w0 ↔ bar_w_max` 按 `ease` 插值、绕窗心；图标以**底边中心**为原点放大。
//!
//! 圆角由窗口区域负责（`Gfx::new(.., radius)`），绘图侧不做路径裁剪。

use minicard_core::config::{Dock, DockItem};
use minicard_draw::color::{oklch, Palette};
use minicard_draw::layout::{Rect, TextSpec};
use minicard_draw::paint::{fill_path, fill_round, set_color, stroke_path, stroke_round};
use minicard_draw::path::Path;
use minicard_draw::text::{draw_text, Mode, TextEngine};
use minicard_shell::gfx::Gfx;
use windows::core::Result;
use windows::Win32::Graphics::Direct2D::Common::{D2D1_COLOR_F, D2D_RECT_F};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_METRICS;

/// 圆角（比卡片 16 更圆）
pub const RADIUS: f32 = 20.0;
/// 图标底边距条底
pub const BOTTOM_PAD: f32 = 8.0;
/// 图标圆角（真图标贴图自己那圈角 = 10px @ 84；兜底色块、拖拽阴影都用它，放大时按 k 等比）
pub const ICON_RADIUS: f32 = 10.0;
/// 兜底色块的字号比例：`size × 0.42`（方块里留足四周边距，中文单字也不挤）
pub const FALLBACK_TEXT_K: f32 = 0.42;
/// 空态（0 条目）条的最小宽度：`Dock::bar_width()` 此时只剩 24（PAD 兜底），放不下提示文案
pub const EMPTY_MIN_W: f32 = 240.0;
/// 空态提示文案（0 条目时画在条心，见 `paint`）
pub const EMPTY_HINT: &str = "把程序拖到这里";
/// 到达提醒（ticker）宽（逻辑 px）；高按三行文字算，见 `ticker_rect`
pub const TICKER_W: f32 = 340.0;
/// 通知面板与条顶的间距（逻辑 px，给底部指向铃铛的小尖角留空间）
pub const PANEL_GAP: f32 = 12.0;

#[derive(Clone, Copy)]
pub struct Tokens {
    /// 窗口宽 = 条宽 + 两侧预留
    pub w: f32,
    /// 窗口高 = 条高 + 顶部预留
    pub h: f32,
    /// 常态条宽（含铃铛槽）
    pub bar_w0: f32,
    /// 悬停态条宽（扫出来的最大行宽 + 2×PAD + 铃铛槽）
    pub bar_w_max: f32,
    pub bar_h: f32,
    pub size: f32,
    pub radius: f32,
    /// 侧向预留（条左缘在窗内的常态 x）
    pub side: f32,
    /// 条顶在窗内的 y（= 顶部预留）
    pub top: f32,
    /// 右端是否常驻通知铃铛（`dock.notify`）
    pub bell: bool,
    /// 铃铛槽的额外占宽（0 = 无铃铛）
    pub bell_extra: f32,
    /// 右端槽总占宽（状态区三格 + 铃铛，与 `Dock::right_extra` 同口径）；
    /// 图标行居中区域 = 条宽 − 本值。三项全关、只铃铛时与改前（只有 bell_extra）一致。
    pub right_extra: f32,
    /// 解析后的可见状态格（电量含运行期 has_battery 结果，见 [`Tokens::dock_with_power`]）
    pub sys_audio: bool,
    pub sys_network: bool,
    pub sys_battery: bool,
}

impl Tokens {
    /// 旧口径入口：电量按「有电池」解析（探针/主界面预览占位用；
    /// 桌面 live 走 [`Tokens::dock_with_power`] 按真实采样解析）。
    pub fn dock(d: &Dock) -> Self {
        Self::dock_with_power(d, &minicard_core::sysstatus::PowerState {
            has_battery: Some(true),
            ..Default::default()
        })
    }

    /// 按运行期电量结果解析可见状态格后建 Tokens（E2）：
    /// 首次采样前 `has_battery=None` → 电量槽不占位（台式机首帧稳定）；
    /// 采样失败时绘制侧沿用上次确认结果传进来，这里只做纯解析。
    pub fn dock_with_power(
        d: &Dock,
        power: &minicard_core::sysstatus::PowerState,
    ) -> Self {
        let side = d.side_reserve();
        // 空态：`Dock::bar_width()` 在 0 条目时只有 24（PAD 兜底）→ 撑到能放下提示文案的宽度。
        // 窗口尺寸也走这里（`live.rs` 用 `t.w/t.h` 建窗），所以条宽与窗口一起变宽。
        let base_bar = if d.items.is_empty() {
            d.bar_width().max(EMPTY_MIN_W)
        } else {
            d.bar_width()
        };
        let bell_extra = if d.notify { d.bell_extra() } else { 0.0 };
        let sys_audio = d.sys_audio;
        let sys_network = d.sys_network;
        let sys_battery = d.sys_battery && power.has_battery == Some(true);
        let right_extra = d.sys_extra(power.has_battery) + bell_extra;
        let bar_w0 = base_bar + right_extra;
        let w = bar_w0 + 2.0 * side;
        // 悬停最大宽：图标行的最大宽 + 右端槽。传 `w - right_extra` 让 `bar_width_max` 内部的
        // 侧向偏移仍等于 `side`（它按「窗口 − 基础条宽」反推 left padding）。
        let base_max = d.bar_width_max((w - right_extra).max(base_bar));
        let bar_w_max = base_max + right_extra;
        let bar_w_max = bar_w_max.max(bar_w0);
        let bar_h = d.bar_height();
        Self {
            w,
            h: bar_h + Dock::TOP_RESERVE,
            bar_w0,
            bar_w_max,
            bar_h,
            size: d.size as f32,
            radius: RADIUS,
            side,
            top: Dock::TOP_RESERVE,
            bell: d.notify,
            bell_extra,
            right_extra,
            sys_audio,
            sys_network,
            sys_battery,
        }
    }

    /// 图标底边在窗内的 y（不随放大变：放大以底边中心为原点）
    pub fn icon_bottom(&self) -> f32 {
        self.h - BOTTOM_PAD
    }

    /// 铃铛槽的中心 x（窗内，静止/放大后由 `Geo` 再给）
    pub fn bell_cx(&self, geo: &Geo) -> f32 {
        geo.bell_cx
    }
}

/// 一帧的放大布局（全部是**窗内**逻辑坐标）
#[derive(Clone)]
pub struct Geo {
    pub ks: Vec<f32>,
    /// 各图标中心 x
    pub cx: Vec<f32>,
    /// 玻璃条
    pub bar: D2D_RECT_F,
    /// 进场进度（0..1）
    pub ease: f32,
    /// 铃铛槽中心 x（`bell == false` 时无意义）
    pub bell_cx: f32,
    /// 铃铛槽（图标视觉框，与图标同高同底边）
    pub bell_rect: D2D_RECT_F,
    /// 系统状态格的槽（`None` = 该格未启用/电量无电池不出现）；顺序口径见 [`SysCell`]
    pub audio_rect: Option<D2D_RECT_F>,
    pub net_rect: Option<D2D_RECT_F>,
    pub bat_rect: Option<D2D_RECT_F>,
    /// 状态格中心 x（bar 悬停缩放时跟着条走；`None` 格的字段无意义）
    pub audio_cx: f32,
    pub net_cx: f32,
    pub bat_cx: f32,
}

/// 系统状态格（右端固定顺序：音频 → 网络 → 电量 → 铃铛）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SysCell {
    Audio,
    Network,
    Battery,
}

impl Tokens {
    /// `px` = 指针在窗内的 x（`None` = 指针不在，按最后位置算但不放大）；
    /// `ease` = 进出场进度（0 → 静止态，1 → 完全进场）。
    pub fn geo(&self, d: &Dock, px: Option<f32>, ease: f32) -> Geo {
        let ease = ease.clamp(0.0, 1.0);
        let n = d.items.len();
        let ks = match px {
            Some(x) => d.scales_at(self.side, x, ease),
            None => vec![1.0; n],
        };
        let bw = self.bar_w0 + (self.bar_w_max - self.bar_w0) * ease;
        let bx = (self.w - bw) / 2.0;
        // 图标在「条去掉右端槽」的那块里居中；右端槽固定贴右端（不参与 hover 放大）
        let area_w = (bw - self.right_extra).max(0.0);
        let mut cx = d.row_centers(area_w, &ks);
        for c in cx.iter_mut() {
            *c += bx;
        }
        // 右端槽自左至右：[音频][网络][电量][铃铛]，整体贴右端 PAD。
        // 第 i 个可见槽（0 起）中心 = 右缘 − PAD − 半槽 −（总数−1−i）×槽步距；
        // 槽步距与 bell_extra 同口径（size + GAP + DIVIDER_EXTRA），
        // 所以只有铃铛时与改前逐项一致。
        let step = self.size + Dock::GAP + Dock::DIVIDER_EXTRA;
        let mut slots: Vec<SysCell> = Vec::new();
        if self.sys_audio {
            slots.push(SysCell::Audio);
        }
        if self.sys_network {
            slots.push(SysCell::Network);
        }
        if self.sys_battery {
            slots.push(SysCell::Battery);
        }
        let total = slots.len() + self.bell as usize;
        let slot_rect = |i: usize| -> (f32, D2D_RECT_F) {
            let c = bx + bw - Dock::PAD - self.size / 2.0 - (total - 1 - i) as f32 * step;
            (
                c,
                D2D_RECT_F {
                    left: c - self.size / 2.0,
                    top: self.icon_bottom() - self.size,
                    right: c + self.size / 2.0,
                    bottom: self.icon_bottom(),
                },
            )
        };
        let (mut audio_cx, mut net_cx, mut bat_cx) = (0.0, 0.0, 0.0);
        let (mut audio_rect, mut net_rect, mut bat_rect) = (None, None, None);
        for (i, cell) in slots.iter().enumerate() {
            let (c, r) = slot_rect(i);
            match cell {
                SysCell::Audio => {
                    audio_cx = c;
                    audio_rect = Some(r);
                }
                SysCell::Network => {
                    net_cx = c;
                    net_rect = Some(r);
                }
                SysCell::Battery => {
                    bat_cx = c;
                    bat_rect = Some(r);
                }
            }
        }
        let (bell_cx, bell_rect) = if self.bell {
            slot_rect(slots.len())
        } else {
            (0.0, D2D_RECT_F::default())
        };
        Geo {
            ks,
            cx,
            bar: D2D_RECT_F {
                left: bx,
                top: self.top,
                right: bx + bw,
                bottom: self.h,
            },
            ease,
            bell_cx,
            bell_rect,
            audio_rect,
            net_rect,
            bat_rect,
            audio_cx,
            net_cx,
            bat_cx,
        }
    }
}

/// 名字气泡：条上方 44px、居中于图标、`2px 8px` 内边距、圆角 8、1px 描边
pub struct Bubble<'a> {
    pub text: &'a str,
    /// 图标视觉中心（窗内 x）
    pub cx: f32,
    /// 锚定图标的视觉顶边（窗内 y）；`None` = 没有锚定图标 → 用设计高度
    pub icon_top: Option<f32>,
    /// 进场进度 0..1（`translateY(2px)` → 0，透明度同步）
    pub alpha: f32,
}

/// Dock 通知融合要画的东西（`None` = 本次不画：WebView 回退 / `dock.notify=false`）。
pub struct NotifyDraw<'a> {
    /// 每个 Dock 条目的未读数（长度可短于 items，短的当 0）
    pub badges: &'a [usize],
    /// 每个条目的角标缩放（缺省 1.0；新消息到达时从 0 弹到 1，长度可短于 items）
    pub badge_k: &'a [f32],
    /// 铃铛上的总未读数（0 = 不画角标）
    pub unread: usize,
    /// 铃铛缩放（1 = 静止；hover 1.07、按下 0.90 由 live 侧弹簧补间）
    pub bell_k: f32,
    /// 铃铛摆动的角度（度，新消息到达时阻尼摆动；不摆角标）
    pub bell_rot: f32,
    /// 铃铛角标缩放（弹出/鼓一下，同 `badge_k` 一套曲线）
    pub bell_badge_k: f32,
    /// 指针是否在铃铛上（hover 提亮）
    pub bell_hover: bool,
    /// 通知面板是否由这枚铃铛打开（底/框加深一档）
    pub bell_active: bool,
    /// 到达提醒；`None` = 当前没在提醒
    pub ticker: Option<Ticker<'a>>,
}

/// 到达提醒：新通知在对应图标上方短暂探头（4s，hover 暂停由 live 侧计时）。
pub struct Ticker<'a> {
    /// 第一行：应用名（「微信 · 刚刚」）
    pub meta: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    /// 应用图标（取不到就画首字母色块）
    pub icon: Option<&'a ID2D1Bitmap1>,
    /// 指向的图标中心（窗内 x）
    pub cx: f32,
    /// 进场/退场进度 0..1
    pub alpha: f32,
}

/// 到达提醒的高度（逻辑 px）：上 12 内边距 + 三行（14 + 18 + 16）+ 下 12
pub const TICKER_H: f32 = 74.0;

/// 到达提醒的目标矩形（`alpha` 只影响那 8px 上滑和透明度）
pub fn ticker_rect(t: &Tokens, cx: f32, alpha: f32) -> D2D_RECT_F {
    let w = TICKER_W.min(t.w - 16.0).max(160.0);
    let x = (cx - w / 2.0).clamp(6.0, (t.w - w - 6.0).max(6.0));
    let a = alpha.clamp(0.0, 1.0);
    let bottom = t.top - PANEL_GAP + 8.0 * (1.0 - a);
    D2D_RECT_F {
        left: x,
        top: bottom - TICKER_H,
        right: x + w,
        bottom,
    }
}

/// 铃铛槽命中（比视觉框上下左右各多认 3px，和图标命中同一宽容度）
pub fn hit_bell(t: &Tokens, geo: &Geo, x: f32, y: f32) -> bool {
    if !t.bell {
        return false;
    }
    let r = geo.bell_rect;
    x >= r.left - 3.0 && x <= r.right + 3.0 && y >= r.top - 3.0 && y <= r.bottom + 3.0
}

/// 系统状态格命中（比视觉框上下左右各多认 3px，和铃铛同一宽容度）。
/// 命中优先级由 live 保证：状态格 > 图标/铃铛（状态格矩形互不重叠，顺序无关）。
pub fn hit_sys(t: &Tokens, geo: &Geo, x: f32, y: f32) -> Option<SysCell> {
    let hit = |r: &D2D_RECT_F| {
        x >= r.left - 3.0 && x <= r.right + 3.0 && y >= r.top - 3.0 && y <= r.bottom + 3.0
    };
    if t.sys_audio {
        if let Some(r) = &geo.audio_rect {
            if hit(r) {
                return Some(SysCell::Audio);
            }
        }
    }
    if t.sys_network {
        if let Some(r) = &geo.net_rect {
            if hit(r) {
                return Some(SysCell::Network);
            }
        }
    }
    if t.sys_battery {
        if let Some(r) = &geo.bat_rect {
            if hit(r) {
                return Some(SysCell::Battery);
            }
        }
    }
    None
}

/// 系统状态区要画的东西（E2）。`None` 的字段走占位画法（主界面示意预览）：
/// 音量未知画问号档、网络未知画中性图标、电量未知只画空电池框，不冒充真值。
pub struct SysDraw<'a> {
    /// 默认输出音量 0..1（`None` = 采样未到/示意）
    pub volume: Option<f32>,
    pub muted: bool,
    pub net: &'a minicard_core::sysstatus::NetState,
    pub power: &'a minicard_core::sysstatus::PowerState,
    /// 指针压在哪个状态格上（hover 提亮；音频面板打开时由 `audio_active` 表达）
    pub hover: Option<SysCell>,
    /// 音频面板正开着（音频格描边加深，与铃铛的 bell_active 同一手法）
    pub audio_active: bool,
    /// 网络页面正开着（网络格描边加深）
    pub net_active: bool,
    /// 电量页面正开着（电量格描边加深）
    pub bat_active: bool,
}

/// 预览占位用的 SysDraw（固定中性值，不显示任何真实采样）。
pub fn sys_draw_placeholder<'a>(
    net: &'a minicard_core::sysstatus::NetState,
    power: &'a minicard_core::sysstatus::PowerState,
) -> SysDraw<'a> {
    SysDraw {
        volume: None,
        muted: false,
        net,
        power,
        hover: None,
        audio_active: false,
        net_active: false,
        bat_active: false,
    }
}

/// 到达提醒命中（点 ticker = 打开通知面板 / 激活应用，由 live 决定）
pub fn hit_ticker(t: &Tokens, cx: f32, alpha: f32, x: f32, y: f32) -> bool {
    let r = ticker_rect(t, cx, alpha);
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}


/// 气泡下沿距**图标视觉顶边**的目标间隙（逻辑 px）。
/// 26 = 设计稿 `bar_h + 44` 在默认最大放大（1.55×）下量到的实际间隙；气泡跟着锚定图标走，
/// 图标缩小时气泡一起落下来（用户 2026-11-29 报：点完图标「启动中」定在原地不动）。
pub const BUBBLE_GAP: f32 = 26.0;

/// 气泡的目标矩形（`alpha` 只影响那 2px 位移）。
/// `icon_top` = 锚定图标的**视觉顶边**（窗内 y，随放大变化）；`None` = 没有锚定图标，
/// 退回设计高度。气泡下沿 = `max(设计高度, 图标顶 − 26)`：
/// 图标放大时不高于设计高度（不会压到顶出来的图标），缩小时跟着往下落。
pub fn bubble_rect(
    t: &Tokens,
    text_w: f32,
    cx: f32,
    alpha: f32,
    icon_top: Option<f32>,
) -> D2D_RECT_F {
    let w = (text_w + 18.0).min(t.w * 0.9);
    let x = (cx - w / 2.0).clamp(6.0, (t.w - w - 6.0).max(6.0));
    // 玻璃条下沿就是窗口下沿：`bottom: bar-h + 44` 换算成窗内坐标
    let design = t.h - (t.bar_h + 44.0);
    let bottom = match icon_top {
        Some(top) => (top - BUBBLE_GAP).max(design),
        None => design,
    } + 2.0 * (1.0 - alpha.clamp(0.0, 1.0));
    D2D_RECT_F {
        left: x,
        top: bottom - 24.0,
        right: x + w,
        bottom,
    }
}

/// 拖拽排序时额外要画的东西：被拖的那个图标跟着指针，落点位置画一条强调色竖线
pub struct DragDraw {
    /// 被拖起来的条目下标（它的槽位留空）
    pub from: usize,
    /// 指针在窗内的 x
    pub x: f32,
    /// 插入位次（0..=n，画在 insert-1 与 insert 之间）
    pub insert: usize,
}

/// 插入位次 → 落点竖线的 x（两槽之间的空隙中点）
pub fn insert_mark_x(t: &Tokens, cx: &[f32], insert: usize) -> f32 {
    let n = cx.len();
    if n == 0 {
        return t.w / 2.0;
    }
    if insert == 0 {
        cx[0] - t.size / 2.0 - 6.0
    } else if insert >= n {
        cx[n - 1] + t.size / 2.0 + 6.0
    } else {
        (cx[insert - 1] + cx[insert]) / 2.0
    }
}

/// 第 i 个图标的分组线是否在它左边
fn div_before(d: &Dock, i: usize) -> bool {
    i > 0 && d.items.get(i).map(|it| it.divider_before).unwrap_or(false)
}

/// 第 i 个图标左侧那条分组线的 x（窗内）；**不该画时返回 `None`**：
/// 第 0 项即使 `divider_before = true` 也不画（它左边没有图标，线会悬在条内边距上），
/// 没标的、越界的同理。`paint` 与单测都走这一个判据。
fn divider_x(t: &Tokens, d: &Dock, geo: &Geo, i: usize) -> Option<f32> {
    if !div_before(d, i) || i >= geo.cx.len() {
        return None;
    }
    let a = i - 1;
    let ax = geo.cx[a] + t.size * geo.ks.get(a).copied().unwrap_or(1.0) / 2.0;
    let bx = geo.cx[i] - t.size * geo.ks.get(i).copied().unwrap_or(1.0) / 2.0;
    Some((ax + bx) / 2.0 - 0.5)
}

/// 在 `on(ease)` 进度的基础上跑临界阻尼阶跃（`dock.html` 同一套：τ=50ms、无过冲）。
/// 返回新的 `(ease, 速度)`；调用方按帧 `dt` 推进。
///
/// ⚠️ 用**解析解**而不是显式/半隐式欧拉（2026-11-27 修「图标一帧变大」）：
/// `x'' + 2w·x' + w²·(x − target) = 0` 的通解是 `x(t) = target + (a + b·t)·e^{−wt}`
/// （`a = x₀ − target`、`b = v₀ + w·a`）。欧拉步长一大就不稳：τ=50ms 时 `dt=50ms` 的
/// 显式欧拉正好把 0→1 一步走完（`v=w²·dt=20`、`x=v·dt=1.0`）—— 掉一帧或调用方误把
/// 「没画帧的那段空转」当步长，画面就是「一帧变大」而不是长上去。解析解对任意 `dt`
/// 都精确、且天然不过冲。
pub fn step_ease(ease: f32, vel: f32, target: f32, dt: f32, tau: f32) -> (f32, f32) {
    let w = 1.0 / tau.max(1e-4);
    let dt = dt.max(0.0);
    let a = ease - target;
    let b = vel + w * a;
    let decay = (-w * dt).exp();
    let x = target + (a + b * dt) * decay;
    let v = (b - w * (a + b * dt)) * decay;
    (x.clamp(-0.05, 1.05), v)
}

/// 角标弹出时长（秒）：0→N 时「从无到有」长出来（easeOutBack，过冲约 +10%）
pub const BADGE_POP_S: f32 = 0.24;
/// 铃铛摆动时长（秒）：新消息到达时摆一下，阻尼衰减到 0
pub const BELL_RING_S: f32 = 0.42;
/// 铃铛摆动的最大角度（度）
pub const BELL_RING_DEG: f32 = 9.0;

/// 角标「新出现」曲线：0..1 进度 → 缩放（0 → 1，末帧正好 1.0，中途过冲）。
/// 锚点是药丸中心，所以 0 就是缩没；`count_badge` 会跳过过渡值 ≈0 的帧。
pub fn badge_pop_scale(p: f32) -> f32 {
    let u = p.clamp(0.0, 1.0);
    const C1: f32 = 1.70158;
    const C3: f32 = C1 + 1.0;
    let d = u - 1.0;
    (1.0 + C3 * d * d * d + C1 * d * d).clamp(0.0, 1.2)
}

/// 角标「数量变化」的轻鼓：1.12 → 1.00（与弹出共用一条时间基，不起眼但能感到「加了」）。
pub fn badge_bump_scale(p: f32) -> f32 {
    let u = 1.0 - p.clamp(0.0, 1.0);
    1.0 + 0.12 * u * u
}

/// 铃铛摆动角度（度）：阻尼正弦 `9° · sin(2π·2.5u) · (1−u)²`，`BELL_RING_S` 后归零。
pub fn bell_ring_deg(age_s: f32) -> f32 {
    let u = age_s / BELL_RING_S;
    if !(0.0..1.0).contains(&u) {
        return 0.0;
    }
    let env = (1.0 - u) * (1.0 - u);
    BELL_RING_DEG * (u * std::f32::consts::TAU * 2.5).sin() * env
}

/// 名称哈希：FNV-1a 32 + murmur3 的 `fmix32` 收尾（雪崩）。
/// 不用 std 的 `DefaultHasher`：它不保证跨 Rust 版本稳定，图标颜色会在升级后集体变脸。
fn name_hash(name: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in name.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    // 只差最后几个字节的名字（「应用1」/「应用2」）也必须散开 → 走一遍雪崩混合
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    h ^= h >> 16;
    h
}

/// 色相槽（16 格、22.5° 一格）。槽位 = `hash % 16`，**撞槽的按哈希序顺延到下一个空槽** ——
/// 纯取模 16 个名字撞色概率 ~67%（生日问题），顺延才敢说「16 个图标 16 种色相」。
/// >16 项时盘面不够分，退回直接取模（靠明度/彩度档再拉开）。
fn fallback_slots(hashes: &[u32]) -> Vec<usize> {
    let n = hashes.len();
    if n > 16 {
        return hashes.iter().map(|h| (*h % 16) as usize).collect();
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by_key(|&i| (hashes[i], i));
    let mut taken = [false; 16];
    let mut slots = vec![0usize; n];
    for &i in &order {
        let mut s = (hashes[i] % 16) as usize;
        // n ≤ 16 时最多 n-1 格被占 → 一定有空格，循环必停
        while taken[s] {
            s = (s + 1) % 16;
        }
        taken[s] = true;
        slots[i] = s;
    }
    slots
}

/// 图标取不到时画的**首字母色块**底色（一条 Dock 一批，供 `paint` 直接用）。
/// 色相 = 槽位 × 22.5° + 11.25°（+11.25 避开纯红 0°，一排红方块最难看），
/// 明度三档（0.54/0.58/0.62）与彩度两档（0.14/0.17）取哈希高位 → 同色相也分得开。
/// 颜色只由名字决定（撞槽顺延除外），拖动排序不会换色。
pub fn fallback_colors(items: &[DockItem]) -> Vec<D2D1_COLOR_F> {
    let hashes: Vec<u32> = items.iter().map(|it| name_hash(&it.name)).collect();
    let slots = fallback_slots(&hashes);
    (0..items.len())
        .map(|i| {
            let h = hashes[i];
            let l = [0.54f32, 0.58, 0.62][((h >> 11) % 3) as usize];
            let c = if (h >> 15) & 1 == 0 { 0.14f32 } else { 0.17 };
            oklch(l, c, slots[i] as f32 * 22.5 + 11.25, 0.94)
        })
        .collect()
}

/// 色块上那个字：中文取首字、英文取首字母（跳过空白），空名字给 `?`
fn first_char(name: &str) -> char {
    name.chars().find(|c| !c.is_whitespace()).unwrap_or('?')
}

/// 画一块兜底色块（图标位与拖拽浮起位共用）：`(cx, cy)` = 方块中心，`s` = 边长。
/// 尺寸/位置/圆角都由调用方按「真图标那一格」算好传进来，所以视觉效果与真图标完全重合。
///
/// # Safety
/// 只能在 `paint` 的 `unsafe` 块里调用（历史原因：绘制入口都从那里进）。
#[allow(clippy::too_many_arguments)]
unsafe fn fallback_tile(
    g: &Gfx,
    te: &TextEngine,
    fill: D2D1_COLOR_F,
    cx: f32,
    cy: f32,
    s: f32,
    radius: f32,
    name: &str,
) -> Result<()> {
    let r = Rect {
        x: cx - s / 2.0,
        y: cy - s / 2.0,
        w: s,
        h: s,
    };
    set_color(g, fill)?;
    fill_round(
        g,
        D2D_RECT_F {
            left: r.x,
            top: r.y,
            right: r.x + r.w,
            bottom: r.y + r.h,
        },
        radius,
    )?;
    let fs = s * FALLBACK_TEXT_K;
    let lh = fs * 1.25;
    let spec = TextSpec {
        s: first_char(name).to_string(),
        size: fs,
        line_h: lh,
        weight: 400,
        wrap: false,
        // 0 = 左对齐（单字会贴着色块左缘）；2 = 居中，字才在方块正中
        align: 2,
        tabular: false,
        spacing_em: 0.0,
    };
    // 布局盒宽 = 方块边长：居中后单字正好落在方块中轴；高 = 一行行高，按中心对齐。
    // 统一文字入口 = v4 五段式栅格。色块是中深饱和色（oklch L ≤ 0.62），压白字两套主题都够对比
    draw_text(
        g,
        &spec,
        r.x,
        cy - lh / 2.0,
        s,
        lh,
        Mode::Clip,
        oklch(0.985, 0.0, 0.0, 0.95),
        te,
    )
}

fn with_alpha(c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { a: c.a * a.clamp(0.0, 1.0), ..c }
}

/// 单行文字（裁切，不换行）。Dock 里的角标/ticker 都用它，字号行高由调用方定。
#[allow(clippy::too_many_arguments)]
fn text_line(
    g: &Gfx,
    te: &TextEngine,
    s: &str,
    x: f32,
    y: f32,
    size: f32,
    line_h: f32,
    weight: u16,
    color: D2D1_COLOR_F,
    max_w: f32,
    align: u8,
) -> Result<()> {
    if s.is_empty() || max_w < 4.0 {
        return Ok(());
    }
    let spec = TextSpec {
        s: s.to_string(),
        size,
        line_h,
        weight,
        wrap: false,
        align,
        tabular: false,
        spacing_em: 0.0,
    };
    // 统一文字入口 = v4 五段式栅格（宽高与旧 DrawTextLayout 逐项一致）
    draw_text(g, &spec, x, y, max_w, line_h, Mode::Clip, color, te)
}

/// 未读角标：强调色药丸 + 反色数字（>9 显示 9+）。`(cx, cy)` = 药丸中心。
/// `k` = 弹出缩放（锚点 = 药丸中心；1 = 静止，0 = 缩没）。
fn count_badge(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    cx: f32,
    cy: f32,
    count: usize,
    k: f32,
) -> Result<()> {
    if count == 0 {
        return Ok(());
    }
    let km = k.clamp(0.0, 1.6);
    if km <= 0.02 {
        return Ok(());
    }
    let text = if count > 9 { "9+".to_string() } else { count.to_string() };
    let spec = TextSpec {
        s: text,
        size: 10.0,
        line_h: 13.0,
        weight: 400,
        wrap: false,
        align: 2,
        tabular: true,
        spacing_em: 0.0,
    };
    let probe = te.layout_spec(&spec, 40.0, 13.0, Mode::Clip)?;
    let mut m = DWRITE_TEXT_METRICS::default();
    unsafe {
        let _ = probe.GetMetrics(&mut m);
    }
    let w = (m.widthIncludingTrailingWhitespace + 9.0).max(17.0);
    let h = 17.0;
    let r = D2D_RECT_F {
        left: cx - w / 2.0,
        top: cy - h / 2.0,
        right: cx + w / 2.0,
        bottom: cy + h / 2.0,
    };
    // 弹出：药丸与数字一起绕中心缩放（k=1 时也不设变换，静止帧与旧路径一致）
    let pop = (km - 1.0).abs() > 0.001;
    if pop {
        g.set_anim_transform((cx, cy), km, 0.0, (0.0, 0.0));
    }
    set_color(g, pal.accent)?;
    fill_round(g, r, h / 2.0)?;
    // 数字居中：按最终药丸宽再排一次（左右各留 2px 防贴边）；统一文字入口 = v4 五段式栅格
    let mut centered = spec.clone();
    centered.align = 2;
    draw_text(
        g,
        &centered,
        r.left + 2.0,
        cy - 6.5,
        w - 4.0,
        13.0,
        Mode::Clip,
        pal.on_accent,
        te,
    )?;
    if pop {
        g.reset_transform();
    }
    Ok(())
}

/// 铃铛按钮三层配色：底（圆角面）、1px 描边、铃铛字形（含未读数角标另算）。
#[derive(Clone, Copy, Debug)]
pub struct BellStyle {
    pub bg: D2D1_COLOR_F,
    pub ring: D2D1_COLOR_F,
    pub ink: D2D1_COLOR_F,
}

/// 铃铛按钮的配色：字形用卡片正文色、框用次级灰字色，不用强调色。
///
/// 字形 = `fg`（卡片纯白正文字，白字模式即近纯白、深字模式同步翻深墨，与卡片文字同色）；
/// 框 = `muted`（灰一点的次级文字色）描边；底 = `fg` 淡染。
/// hover / 面板打开只加深底（16%→22%→30%）与框（45%→65%→85%），字形不变。
pub fn bell_style(pal: &Palette, active: bool, hover: bool) -> BellStyle {
    let (face_a, ring_a) = if active {
        (0.30, 0.85)
    } else if hover {
        (0.22, 0.65)
    } else {
        (0.16, 0.45)
    };
    BellStyle {
        bg: with_alpha(pal.fg, face_a),
        ring: with_alpha(pal.muted, ring_a),
        ink: pal.fg,
    }
}

/// 右端常驻铃铛：36×36 圆角面 + 1px 描边 + 线性铃铛图标（Lucide 路径）+ 未读角标。
fn paint_bell(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    geo: &Geo,
    nd: &NotifyDraw,
) -> Result<()> {
    if !t.bell {
        return Ok(());
    }
    let slot = geo.bell_rect;
    let cx = geo.bell_cx;
    let cy = (slot.top + slot.bottom) / 2.0;
    let face = 36.0;
    let face_r = D2D_RECT_F {
        left: cx - face / 2.0,
        top: cy - face / 2.0,
        right: cx + face / 2.0,
        bottom: cy + face / 2.0,
    };
    // hover/按下/到达脉冲：面与字形一起绕槽心缩放（弹簧值由 live 侧补间）。
    // k=1 且不摆时不设变换，静止帧与旧路径逐位一致。
    let k = nd.bell_k.clamp(0.6, 1.35);
    let scaled = (k - 1.0).abs() > 0.001;
    let wobble = nd.bell_rot.abs() > 0.01;
    let style = bell_style(pal, nd.bell_active, nd.bell_hover);
    if scaled {
        g.set_anim_transform((cx, cy), k, 0.0, (0.0, 0.0));
    }
    set_color(g, style.bg)?;
    fill_round(g, face_r, 12.0)?;
    // 那一圈框：静止/hover/打开都画 1px 描边（次级灰字色）。
    set_color(g, style.ring)?;
    stroke_round(g, face_r, 12.0, 1.0)?;
    if scaled {
        g.reset_transform();
    }

    // 铃铛轮廓：只用 `Path` 支持的 M/L/A 命令（Lucide 原路径带 C/S，解析器不认）。
    // 24×24 画布 → 缩到 19px：钟顶圆弧 + 两侧收口 + 底沿 + 钟舌。
    let s = 19.0 / 24.0;
    let ox = cx - 12.0 * s;
    let oy = cy - 12.0 * s;
    set_color(g, style.ink)?;
    let body = Path::polyline(&[(5.0, 17.0), (7.0, 16.0), (7.0, 10.0)])
        .arc(12.0, 10.0, 5.0, 180.0, 180.0)
        .line_to(17.0, 16.0)
        .line_to(19.0, 17.0)
        .close()
        .scale(ox, oy, s);
    let clapper = Path::new()
        .move_to(10.0, 20.0)
        .arc(12.0, 20.0, 2.0, 180.0, -180.0)
        .scale(ox, oy, s);
    // 摆动的旋转只给字形：面是方块，跟着歪会露破绽；角标也不摆
    if scaled || wobble {
        g.set_anim_transform((cx, cy), k, nd.bell_rot, (0.0, 0.0));
    }
    stroke_path(g, &body, 1.8, true)?;
    stroke_path(g, &clapper, 1.8, true)?;
    if scaled || wobble {
        g.reset_transform();
    }

    // 角标贴槽的右上角（和图标角标同一相对位置）
    count_badge(
        g,
        te,
        pal,
        slot.right - 6.0,
        slot.top + 6.0,
        nd.unread,
        nd.bell_badge_k,
    )?;
    Ok(())
}

/// 状态格的底面（与铃铛同一手法：36 圆角面 + 灰框，hover/打开加深）。
fn paint_sys_face(
    g: &Gfx,
    pal: &Palette,
    cx: f32,
    cy: f32,
    hover: bool,
    active: bool,
) -> Result<BellStyle> {
    let face = 36.0;
    let face_r = D2D_RECT_F {
        left: cx - face / 2.0,
        top: cy - face / 2.0,
        right: cx + face / 2.0,
        bottom: cy + face / 2.0,
    };
    let style = bell_style(pal, active, hover);
    set_color(g, style.bg)?;
    fill_round(g, face_r, 12.0)?;
    set_color(g, style.ring)?;
    stroke_round(g, face_r, 12.0, 1.0)?;
    Ok(style)
}

/// 24×24 画布 → 以 (cx,cy) 为心缩到 19px 的变换（与铃铛同一尺度）。
fn glyph_origin(cx: f32, cy: f32) -> (f32, f32, f32) {
    let s = 19.0 / 24.0;
    (cx - 12.0 * s, cy - 12.0 * s, s)
}

/// 音频字形（Lucide volume 系列几何，24 画布）：本体 `M11 5 6 9H2v6h4l5 4V5z`。
/// 波浪弧 2026-12-16 用户选定「宽距三弧」：圆心左移 (11,12)、半径 4.5/8/11.5、±48°，
/// 弧间距 ≈3.5 单位（旧版 2.5 单位在 20px 字形下糊成一片）；描边随字号缩放（2 单位）。
/// Dock 音频格与音频面板静音钮共用这一份。
pub fn paint_audio_glyph(
    g: &Gfx,
    pal: &Palette,
    cx: f32,
    cy: f32,
    glyph_px: f32,
    volume: Option<f32>,
    muted: bool,
) -> Result<()> {
    let s = glyph_px / 24.0;
    let (ox, oy) = (cx - 12.0 * s, cy - 12.0 * s);
    let speaker = Path::polyline(&[(11.0, 5.0), (6.0, 9.0), (2.0, 9.0), (2.0, 15.0), (6.0, 15.0), (11.0, 19.0)])
        .close()
        .scale(ox, oy, s);
    set_color(g, pal.fg)?;
    fill_path(g, &speaker)?;
    match volume {
        None => {
            // 采样未到/示意占位：只画喇叭本体 + 一个淡点，不冒充档位
            let dot = Path::circle(16.5, 12.0, 1.2).scale(ox, oy, s);
            set_color(g, with_alpha(pal.fg, 0.55))?;
            fill_path(g, &dot)?;
        }
        Some(v) => {
            let tier = minicard_core::sysstatus::volume_tier(v, muted);
            if muted || tier == 0 {
                // 静音：叉号用 danger（goal E2 与低电量同一红口径）
                let x1 = Path::polyline(&[(16.0, 9.0), (22.0, 15.0)]).scale(ox, oy, s);
                let x2 = Path::polyline(&[(22.0, 9.0), (16.0, 15.0)]).scale(ox, oy, s);
                set_color(g, pal.danger)?;
                stroke_path(g, &x1, 2.0 * s, true)?;
                stroke_path(g, &x2, 2.0 * s, true)?;
            } else {
                set_color(g, pal.fg)?;
                let radii: &[f32] = match tier {
                    1 => &[4.5],
                    2 => &[4.5, 8.0],
                    _ => &[4.5, 8.0, 11.5],
                };
                for &r in radii {
                    let arc = Path::new().arc(11.0, 12.0, r, -48.0, 96.0).scale(ox, oy, s);
                    stroke_path(g, &arc, 2.0 * s, true)?;
                }
            }
        }
    }
    Ok(())
}

fn paint_audio_cell_glyph(
    g: &Gfx,
    pal: &Palette,
    cx: f32,
    cy: f32,
    sd: &SysDraw,
) -> Result<()> {
    paint_audio_glyph(g, pal, cx, cy, 20.0, sd.volume, sd.muted)
}

/// 网络字形（wifi/wifi-off/有线/未知），Dock 网络格与网络面板第一行共用。
pub fn paint_net_glyph(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    cx: f32,
    cy: f32,
    net: &minicard_core::sysstatus::NetState,
) -> Result<()> {
    use minicard_core::sysstatus::NetState;
    let (ox, oy, s) = glyph_origin(cx, cy);
    match net {
        NetState::Wifi { .. } => {
            set_color(g, pal.fg)?;
            for r in [4.0f32, 7.0, 10.0] {
                let arc = Path::new().arc(12.0, 18.0, r, -140.0, 100.0).scale(ox, oy, s);
                stroke_path(g, &arc, 1.8, true)?;
            }
            let dot = Path::circle(12.0, 18.0, 1.5).scale(ox, oy, s);
            fill_path(g, &dot)?;
        }
        NetState::Offline => {
            set_color(g, with_alpha(pal.fg, 0.45))?;
            for r in [4.0f32, 7.0, 10.0] {
                let arc = Path::new().arc(12.0, 18.0, r, -140.0, 100.0).scale(ox, oy, s);
                stroke_path(g, &arc, 1.8, true)?;
            }
            let slash = Path::polyline(&[(4.5, 4.5), (19.5, 19.5)]).scale(ox, oy, s);
            set_color(g, with_alpha(pal.fg, 0.8))?;
            stroke_path(g, &slash, 1.8, true)?;
        }
        NetState::Ethernet { .. } => {
            let body = Path::rounded_rect(5.0, 9.0, 14.0, 7.0, 2.0).scale(ox, oy, s);
            set_color(g, pal.fg)?;
            stroke_path(g, &body, 1.8, true)?;
            for x in [9.0f32, 15.0] {
                let pin = Path::polyline(&[(x, 9.0), (x, 5.0)]).scale(ox, oy, s);
                stroke_path(g, &pin, 1.8, true)?;
            }
            let inner = Path::polyline(&[(8.5, 12.5), (15.5, 12.5)]).scale(ox, oy, s);
            stroke_path(g, &inner, 1.6, true)?;
        }
        NetState::Unknown => {
            let q = TextSpec {
                s: "?".to_string(),
                size: 14.0,
                line_h: 18.0,
                weight: 400,
                wrap: false,
                align: 2,
                tabular: false,
                spacing_em: 0.0,
            };
            draw_text(g, &q, cx - 9.0, cy - 9.0, 18.0, 18.0, Mode::Clip, with_alpha(pal.fg, 0.6), te)?;
        }
    }
    Ok(())
}

fn paint_power_glyph(
    g: &Gfx,
    pal: &Palette,
    cx: f32,
    cy: f32,
    power: &minicard_core::sysstatus::PowerState,
) -> Result<()> {
    let (ox, oy, s) = glyph_origin(cx, cy);
    let low = minicard_core::sysstatus::is_low_battery(power);
    let frame_color = if low {
        pal.danger
    } else if power.percent.is_none() {
        with_alpha(pal.fg, 0.55)
    } else {
        pal.fg
    };
    let body = Path::rounded_rect(3.0, 8.5, 16.0, 7.0, 2.0).scale(ox, oy, s);
    set_color(g, frame_color)?;
    stroke_path(g, &body, 1.7, true)?;
    let tip = Path::rounded_rect(20.0, 10.8, 1.6, 2.4, 0.8).scale(ox, oy, s);
    fill_path(g, &tip)?;
    if let Some(pct) = power.percent {
        // 内芯宽 13.5（x 4.7..18.2），按百分比填充；0% 时不画芯（只剩空框）
        let w = (pct as f32 / 100.0 * 13.5).max(0.0);
        if w > 0.4 {
            let core = Path::rounded_rect(4.7, 10.2, w, 3.6, 1.2).scale(ox, oy, s);
            set_color(g, if low { pal.danger } else { pal.fg })?;
            fill_path(g, &core)?;
        }
    }
    if power.charging {
        // 充电闪电（强调色小标，压在电池框上沿）
        let bolt = Path::polyline(&[(12.8, 5.0), (10.6, 10.0), (12.1, 10.0), (11.4, 14.5), (14.2, 9.2), (12.6, 9.2)])
            .close()
            .scale(ox, oy, s);
        set_color(g, pal.accent)?;
        fill_path(g, &bolt)?;
    }
    Ok(())
}

/// 系统状态区三格（顺序与几何一致，不参与 hover 放大）。
fn paint_sys(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    geo: &Geo,
    sd: &SysDraw,
) -> Result<()> {
    let cy = t.icon_bottom() - t.size / 2.0;
    if t.sys_audio {
        if let Some(r) = &geo.audio_rect {
            let cx = (r.left + r.right) / 2.0;
            paint_sys_face(g, pal, cx, cy, sd.hover == Some(SysCell::Audio), sd.audio_active)?;
            paint_audio_cell_glyph(g, pal, cx, cy, sd)?;
        }
    }
    if t.sys_network {
        if let Some(r) = &geo.net_rect {
            let cx = (r.left + r.right) / 2.0;
            paint_sys_face(g, pal, cx, cy, sd.hover == Some(SysCell::Network), sd.net_active)?;
            paint_net_glyph(g, te, pal, cx, cy, sd.net)?;
        }
    }
    if t.sys_battery {
        if let Some(r) = &geo.bat_rect {
            let cx = (r.left + r.right) / 2.0;
            paint_sys_face(g, pal, cx, cy, sd.hover == Some(SysCell::Battery), sd.bat_active)?;
            paint_power_glyph(g, pal, cx, cy, sd.power)?;
        }
    }
    Ok(())
}

/// 到达提醒：图标上方一张 340×74 的玻璃窄条（应用名/标题/正文三行）。
fn paint_ticker(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    tk: &Ticker,
) -> Result<()> {
    let a = tk.alpha.clamp(0.0, 1.0);
    if a <= 0.01 {
        return Ok(());
    }
    let r = ticker_rect(t, tk.cx, a);
    // 「从图标上方长出来」：以底边中点为锚点从 0.90 长到 1.0，配合同一条 alpha 的上滑。
    // 只变换绘制，`ticker_rect` 仍是命中盒（压住续命/点击不受影响）。
    let k = 0.90 + 0.10 * a;
    g.set_anim_transform(((r.left + r.right) / 2.0, r.bottom), k, 0.0, (0.0, 0.0));
    set_color(g, with_alpha(pal.bubble_bg, a * 0.96))?;
    fill_round(g, r, 16.0)?;
    set_color(g, with_alpha(pal.border, a))?;
    stroke_round(g, r, 16.0, 1.0)?;

    // 应用图标 30×30（取不到真图标 → 首字母色块，与 Dock 图标同一兜底）
    let icon = 30.0;
    let ix = r.left + 12.0;
    let iy = r.top + 12.0;
    match tk.icon {
        Some(bmp) => {
            let (iw, ih) = unsafe {
                let p = bmp.GetPixelSize();
                (p.width as f32, p.height as f32)
            };
            let k = (icon / iw).min(icon / ih);
            let (dw, dh) = (iw * k, ih * k);
            let src = D2D_RECT_F { left: 0.0, top: 0.0, right: iw, bottom: ih };
            let dst = D2D_RECT_F {
                left: ix + (icon - dw) / 2.0,
                top: iy + (icon - dh) / 2.0,
                right: ix + (icon + dw) / 2.0,
                bottom: iy + (icon + dh) / 2.0,
            };
            minicard_draw::image::draw_linear(g, bmp, src, dst)?;
        }
        None => unsafe {
            fallback_tile(g, te, pal.badge_bg, ix + icon / 2.0, iy + icon / 2.0, icon, 8.0, tk.meta)?;
        },
    }

    let tx = ix + icon + 10.0;
    let max_w = (r.right - 12.0 - tx).max(20.0);
    text_line(
        g, te, tk.meta, tx, r.top + 10.0, 10.5, 14.0, 400,
        with_alpha(pal.fg, a * 0.55), max_w, 0,
    )?;
    text_line(
        g, te, tk.title, tx, r.top + 24.0, 12.5, 17.0, 400,
        with_alpha(pal.fg, a), max_w, 0,
    )?;
    text_line(
        g, te, tk.body, tx, r.top + 42.0, 11.5, 16.0, 400,
        with_alpha(pal.fg, a * 0.62), max_w, 0,
    )?;
    g.reset_transform();
    Ok(())
}

/// 画整条 Dock（**含** `begin()` / `end()`）：桌面 Dock 窗与 `--probe dock` 走这条。
///
/// `icons[i]` 为空 = 该条目没图标（画首字母色块兜底）。
#[allow(clippy::too_many_arguments)]
pub fn paint(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    d: &Dock,
    geo: &Geo,
    icons: &[Option<&ID2D1Bitmap1>],
    running: &[bool],
    glass: Option<(&ID2D1Bitmap1, D2D_RECT_F)>,
    bubble: Option<&Bubble>,
    drag: Option<&DragDraw>,
    notify: Option<&NotifyDraw>,
    sys: Option<&SysDraw>,
) -> Result<()> {
    g.begin()?;
    // 内容画失败也要 end()：否则 swapchain 停在 BeginDraw 里，下一帧 Begin 直接失败/黑帧
    let drawn = paint_inner(g, te, pal, t, d, geo, icons, running, glass, bubble, drag, notify, sys);
    let ended = g.end();
    drawn?;
    ended?;
    Ok(())
}

/// 只画内容（**不** begin/end）：主界面 Dock 页的预览复用同一条绘制路径与同一套像素口径。
///
/// 调用方负责已经 `begin()` 过、并把坐标系摆到「Dock 窗内坐标」。
#[allow(clippy::too_many_arguments)]
pub fn paint_inner(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &Tokens,
    d: &Dock,
    geo: &Geo,
    icons: &[Option<&ID2D1Bitmap1>],
    running: &[bool],
    glass: Option<(&ID2D1Bitmap1, D2D_RECT_F)>,
    bubble: Option<&Bubble>,
    drag: Option<&DragDraw>,
    notify: Option<&NotifyDraw>,
    sys: Option<&SysDraw>,
) -> Result<()> {
    let n = d.items.len().min(geo.cx.len());
    let bar = geo.bar;
    // 兜底色块的颜色一次算好（纯函数、16 个哈希，可以每帧算）
    let fills = fallback_colors(&d.items);
    unsafe {

        // 玻璃只铺在条上：条以外的窗口区域必须透（上面 172 是气泡/菜单预留）
        if let Some((bmp, rect)) = glass {
            // 裁成**条的圆角形状**：整窗圆角只在窗口边界上，条自己那圈角是方的
            // （用户「圆角那边没裁好」就是这里：轴对齐裁剪 = 直角露玻璃）
            g.push_clip_round(bar, t.radius)?;
            g.d2d.DrawBitmap(
                bmp,
                Some(&rect),
                1.0,
                windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
            g.pop_clip_round();
        }
        set_color(g, pal.veil)?;
        fill_round(g, bar, t.radius)?;

        // 空态：条心一行提示（条宽已由 `Tokens::dock` 兜到 `EMPTY_MIN_W`）
        if d.items.is_empty() {
            let spec = TextSpec {
                s: EMPTY_HINT.to_string(),
                size: 13.0,
                line_h: 20.0,
                weight: 400,
                wrap: false,
                align: 2, // 居中（0 = 左、1 = 右、2 = 中）
                tabular: false,
                spacing_em: 0.0,
            };
            let inner = (bar.right - bar.left - 24.0).max(20.0);
            // 提示字比正文淡：`fg 55%`，压在玻璃上不抢眼；统一文字入口 = v4 五段式栅格
            draw_text(
                g,
                &spec,
                bar.left + 12.0,
                // 条高 = size + 16，文案按 20 行高在条内垂直居中
                bar.top + (t.bar_h - 20.0) / 2.0,
                inner,
                20.0,
                Mode::Clip,
                D2D1_COLOR_F { a: 0.55, ..pal.fg },
                te,
            )?;
        }

        // 图标（含首字母兜底）
        for i in 0..n {
            if drag.map(|dg| dg.from == i).unwrap_or(false) {
                continue; // 被拖的那个单独画（跟着指针）
            }
            let k = geo.ks.get(i).copied().unwrap_or(1.0);
            let s = t.size * k;
            let half = s / 2.0;
            let cx = geo.cx[i];
            let cy = t.icon_bottom() - half;

            match icons.get(i).and_then(|o| *o) {
                Some(bmp) => {
                    let (iw, ih) = {
                        let p = bmp.GetPixelSize();
                        (p.width as f32, p.height as f32)
                    };
                    let kk = (s / iw).min(s / ih);
                    let (dw, dh) = (iw * kk, ih * kk);
                    let src = D2D_RECT_F {
                        left: 0.0,
                        top: 0.0,
                        right: iw,
                        bottom: ih,
                    };
                    let dst = D2D_RECT_F {
                        left: cx - dw / 2.0,
                        top: cy - dh / 2.0,
                        right: cx + dw / 2.0,
                        bottom: cy + dh / 2.0,
                    };
                    // 源图在加载时已降到 96（最大视觉尺寸 84）：线性采样足够，别再每帧三次插值
                    minicard_draw::image::draw_linear(g, bmp, src, dst)?;
                }
                None => {
                    // 兜底：跟真图标同尺寸同位置的一块首字母色块
                    // （尺寸/位置/放大动效仍然全部由 `Geo` 决定，这里只接管「画什么」）
                    let fill = fills.get(i).copied().unwrap_or(pal.badge_bg);
                    let name = d.items.get(i).map(|it| it.name.as_str()).unwrap_or("");
                    fallback_tile(g, te, fill, cx, cy, s, ICON_RADIUS * k, name)?;
                }
            }
        }

        // 通知融合：图标未读角标（被拖起来的那个不画，免得角标悬空）
        if let Some(nd) = notify {
            for i in 0..n {
                let count = nd.badges.get(i).copied().unwrap_or(0);
                if count == 0 || drag.map(|dg| dg.from == i).unwrap_or(false) {
                    continue;
                }
                let k = geo.ks.get(i).copied().unwrap_or(1.0);
                let s = t.size * k;
                count_badge(
                    g,
                    te,
                    pal,
                    geo.cx[i] + s / 2.0 - 6.0,
                    t.icon_bottom() - s + 6.0,
                    count,
                    nd.badge_k.get(i).copied().unwrap_or(1.0),
                )?;
            }
        }

        // 落点竖线（强调色 2px）+ 浮起的被拖图标
        if let Some(dg) = drag {
            // `from` 越界 = 外部拖进来（Dock 里没有「被拖的条目」）：
            // 只画落点线，不画浮起图标/阴影（否则会凭空冒出一块 "?" 色块跟着指针）
            let ext = dg.from >= n;
            let k = if ext { 1.0 } else { 1.06 };
            let s = t.size * k;
            let bottom = t.icon_bottom();
            // 阴影 + 浮起图标：只有「Dock 内部拖拽」才有；外部拖进来只画落点线
            if !ext {
                set_color(
                    g,
                    windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F { a: 0.35, ..pal.shadow },
                )?;
                fill_round(
                    g,
                    D2D_RECT_F {
                        left: dg.x - s / 2.0 - 2.0,
                        top: bottom - s + 3.0,
                        right: dg.x + s / 2.0 + 2.0,
                        bottom: bottom + 5.0,
                    },
                    ICON_RADIUS,
                )?;
                match icons.get(dg.from).and_then(|o| *o) {
                    Some(bmp) => {
                        let (iw, ih) = {
                            let p = bmp.GetPixelSize();
                            (p.width as f32, p.height as f32)
                        };
                        let kk = (s / iw).min(s / ih);
                        let (dw, dh) = (iw * kk, ih * kk);
                        let src = D2D_RECT_F { left: 0.0, top: 0.0, right: iw, bottom: ih };
                        let dst = D2D_RECT_F {
                            left: dg.x - dw / 2.0,
                            top: bottom - s + (s - dh) / 2.0,
                            right: dg.x + dw / 2.0,
                            bottom: bottom - s + (s - dh) / 2.0 + dh,
                        };
                        minicard_draw::image::draw_linear(g, bmp, src, dst)?;
                    }
                    None => {
                        // 被拖的条目本来就没图标：色块跟着指针走，不然只剩一团阴影
                        let fill = fills.get(dg.from).copied().unwrap_or(pal.badge_bg);
                        let name = d
                            .items
                            .get(dg.from)
                            .map(|it| it.name.as_str())
                            .unwrap_or("");
                        fallback_tile(g, te, fill, dg.x, bottom - s / 2.0, s, ICON_RADIUS, name)?;
                    }
                }
            }
            // 落点竖线：2px 强调色，竖直占满图标高度
            let mx = insert_mark_x(t, &geo.cx, dg.insert);
            set_color(g, pal.accent)?;
            fill_round(
                g,
                D2D_RECT_F {
                    left: mx - 1.0,
                    top: bottom - t.size,
                    right: mx + 1.0,
                    bottom,
                },
                1.0,
            )?;
        }

        // 分组线：两张图标的**视觉**边沿中点（放大让位时线跟着两边居中）
        // 口径：`fg 26%`、高 = size×0.62、距条底 8 + size×0.19，线本身不缩放
        let sep_h = t.size * 0.62;
        let sep_bottom = BOTTOM_PAD + t.size * 0.19;
        let sep_y2 = t.h - sep_bottom;
        let sep_y1 = sep_y2 - sep_h;
        for i in 1..n {
            // 「前面有没有图标」的判据收在 `divider_x` 里：第 0 项即使标了 `divider_before` 也不画
            let Some(x) = divider_x(t, d, geo, i) else {
                continue;
            };
            set_color(
                g,
                windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F { a: 0.26, ..pal.fg },
            )?;
            let line = Path::polyline(&[(x, sep_y1), (x, sep_y2)]);
            stroke_path(g, &line, 1.0, false)?;
        }
        // 右端槽之间的分组线（与上面图标分组线同一口径）：
        // 最后一个图标 → 第一个可见右端槽（铃铛或状态格），槽间逐对画。
        // notify=None（回退路径）时整组右端槽都不画——与旧「铃铛只在 notify 下出现」一致。
        if notify.is_some() || sys.is_some() {
            let mut right_rects: Vec<D2D_RECT_F> = Vec::new();
            if t.sys_audio {
                if let Some(r) = geo.audio_rect {
                    right_rects.push(r);
                }
            }
            if t.sys_network {
                if let Some(r) = geo.net_rect {
                    right_rects.push(r);
                }
            }
            if t.sys_battery {
                if let Some(r) = geo.bat_rect {
                    right_rects.push(r);
                }
            }
            let bell_shown = t.bell && notify.is_some();
            if bell_shown {
                right_rects.push(geo.bell_rect);
            }
            if n > 0 {
                if let Some(first) = right_rects.first() {
                    // 状态格/铃铛视觉框固定在槽内居中（slot 框 = size 宽，面 36 居中）：
                    // 分组线取「图标行右缘 → 第一槽面左缘」中点，与旧铃铛口径一致
                    // （旧代码用 bell_rect.left = 槽左缘；槽左缘与面左缘差 (size-36)/2，
                    // 48 档差 6px——保持旧口径用 rect.left，不另发明）
                    let last_k = geo.ks.get(n - 1).copied().unwrap_or(1.0);
                    let last_r = geo.cx[n - 1] + t.size * last_k / 2.0;
                    let x = (last_r + first.left) / 2.0 - 0.5;
                    set_color(g, with_alpha(pal.fg, 0.26))?;
                    let line = Path::polyline(&[(x, sep_y1), (x, sep_y2)]);
                    stroke_path(g, &line, 1.0, false)?;
                }
            }
            for w in right_rects.windows(2) {
                let x = (w[0].right + w[1].left) / 2.0 - 0.5;
                set_color(g, with_alpha(pal.fg, 0.26))?;
                let line = Path::polyline(&[(x, sep_y1), (x, sep_y2)]);
                stroke_path(g, &line, 1.0, false)?;
            }
        }
        if let Some(nd) = notify {
            paint_bell(g, te, pal, t, geo, nd)?;
        }
        if let Some(sd) = sys {
            paint_sys(g, te, pal, t, geo, sd)?;
        }

        // 运行中指示点：恒 4px、恒在图标视觉底边下 5px（`--ki = 1/k` 抵掉放大）
        for i in 0..n {
            if !running.get(i).copied().unwrap_or(false) {
                continue;
            }
            let dot = Path::circle(geo.cx[i], t.icon_bottom() + 3.0, 2.0);
            set_color(
                g,
                windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F { a: 0.85, ..pal.fg },
            )?;
            fill_path(g, &dot)?;
        }

        // 名字气泡（在条上方，先垫底再写字）
        if let Some(b) = bubble {
            if b.alpha > 0.01 {
                let spec = TextSpec {
                    s: b.text.to_string(),
                    size: 12.0,
                    line_h: 18.0,
                    weight: 400,
                    wrap: false,
                    // 0 = 左对齐：先按 max_w 排版量宽度，再按量出来的宽度贴气泡左内边距画。
                    // 写 2（居中）会在这条 max_w 的布局盒里居中 → 文字被推到气泡外面去。
                    align: 0,
                    tabular: false,
                    spacing_em: 0.0,
                };
                let max_w = (t.w * 0.9 - 20.0).max(20.0);
                let lay = te.layout_spec(&spec, max_w, 20.0, Mode::Clip)?;
                let mut m = windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_METRICS::default();
                let _ = lay.GetMetrics(&mut m);
                let tw = m.widthIncludingTrailingWhitespace;
                let r = bubble_rect(t, tw, b.cx, b.alpha, b.icon_top);
                set_color(
                    g,
                    windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
                        a: pal.bubble_bg.a * b.alpha,
                        ..pal.bubble_bg
                    },
                )?;
                fill_round(g, r, 8.0)?;
                set_color(
                    g,
                    windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
                        a: b.alpha,
                        ..pal.border
                    },
                )?;
                stroke_round(g, r, 8.0, 1.0)?;
                // 文本在气泡内居中（左右各 9 = padding 8 + 描边 1）
                // 布局盒仍是 20 高（先量宽再贴左内边距画）；统一文字入口 = v4 五段式栅格
                draw_text(
                    g,
                    &spec,
                    r.left + 9.0,
                    r.top + (24.0 - 18.0) / 2.0,
                    max_w,
                    20.0,
                    Mode::Clip,
                    windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
                        a: b.alpha,
                        ..pal.bubble_fg
                    },
                    te,
                )?;
            }
        }

        // 到达提醒画在最上层（盖住名字气泡；live 侧同一时刻只给一个）
        if let Some(nd) = notify {
            if let Some(tk) = &nd.ticker {
                paint_ticker(g, te, pal, t, tk)?;
            }
        }

        // 描边：1px 落整像素，跟着条一起宽
        set_color(g, pal.border)?;
        stroke_round(
            g,
            D2D_RECT_F {
                left: bar.left + 0.5,
                top: bar.top + 0.5,
                right: bar.right - 0.5,
                bottom: bar.bottom - 0.5,
            },
            (t.radius - 0.5).max(0.0),
            1.0,
        )?;
    }
    Ok(())
}

/// 第 `i` 个图标的命中盒（**窗内**坐标）：图标视觉框（`size·k` 见方、底边贴 `icon_bottom`），
/// 再往下多认 6px 让运行点也能点。绘制、桌面 Dock 命中、主界面预览命中同源。
pub fn hit_rect(t: &Tokens, geo: &Geo, i: usize) -> D2D_RECT_F {
    let bottom = t.icon_bottom();
    let k = geo.ks.get(i).copied().unwrap_or(1.0);
    let half = t.size * k / 2.0;
    let cx = geo.cx.get(i).copied().unwrap_or(0.0);
    D2D_RECT_F {
        left: cx - half,
        top: bottom - t.size * k,
        right: cx + half,
        bottom: bottom + 6.0,
    }
}

/// 窗内坐标 (x, y) 命中哪个图标（用**画出来的**那一帧 `Geo`，与绘制同源）。
pub fn hit(t: &Tokens, geo: &Geo, x: f32, y: f32) -> Option<usize> {
    (0..geo.cx.len()).find(|&i| {
        let r = hit_rect(t, geo, i);
        x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
    })
}


#[cfg(test)]
mod tests {
    use super::*;
    use minicard_core::config::DockItem;

    fn dock_of(n: usize, divs: &[usize]) -> Dock {
        let mut d = Dock::default();
        d.size = 48;
        d.mag = 50;
        // 浏览器真值基线与 Dock 通知/状态区无关：固定不带铃铛与状态格，逐项几何单独测
        d.notify = false;
        d.sys_audio = false;
        d.sys_network = false;
        d.sys_battery = false;
        d.items = (0..n)
            .map(|i| DockItem {
                name: format!("应用{i}"),
                path: format!("C:/x/{i}.exe"),
                divider_before: divs.contains(&i),
                ..Default::default()
            })
            .collect();
        d
    }

    fn dock_bell() -> Dock {
        let mut d = dock_of(16, &[0, 5, 10]);
        d.notify = true;
        d
    }

    /// 常驻铃铛：条宽 = 图标区 1000 + 铃铛槽 68；图标行位置与浏览器基线**逐项不变**，
    /// 铃铛贴条右端（右内边距 18）。
    #[test]
    fn 铃铛加宽条但不移动图标() {
        let d = dock_bell();
        let t = Tokens::dock(&d);
        assert_eq!(t.bell_extra, 68.0);
        assert_eq!(t.bar_w0, 1068.0);
        assert_eq!(t.w, 1136.0);
        assert!(t.bar_w_max > t.bar_w0);
        let g = t.geo(&d, None, 0.0);
        // 图标仍是浏览器基线（条左 34 + item_center_x）
        for i in 0..16 {
            assert!((g.cx[i] - (34.0 + d.item_center_x(i))).abs() < 0.01, "cx[{i}]");
        }
        // 铃铛：条右缘 − PAD − 半图标
        assert!((g.bell_cx - (34.0 + 1068.0 - 18.0 - 24.0)).abs() < 0.01);
        assert!((g.bell_rect.right - (g.bar.right - 18.0)).abs() < 0.01);
    }

    /// 铃铛槽命中：图标位置上不误判，铃铛框内（含 3px 宽容）命中
    #[test]
    fn 铃铛命中与图标互不干扰() {
        let d = dock_bell();
        let t = Tokens::dock(&d);
        let g = t.geo(&d, None, 0.0);
        let cx = g.bell_cx;
        let cy = (g.bell_rect.top + g.bell_rect.bottom) / 2.0;
        assert!(hit_bell(&t, &g, cx, cy));
        assert!(hit_bell(&t, &g, g.bell_rect.left - 2.0, cy));
        assert!(!hit_bell(&t, &g, g.bell_rect.left - 8.0, cy));
        assert!(hit(&t, &g, g.cx[15], t.icon_bottom() - 24.0).is_some());
        assert!(hit(&t, &g, cx, t.icon_bottom() - 24.0).is_none(), "铃铛位置不该命成第 16 个图标");
    }

    /// 铃铛关上 = 老几何（回退开关真的能回到浏览器基线）
    #[test]
    fn 关掉铃铛回到旧几何() {
        let mut d = dock_bell();
        d.notify = false;
        let t = Tokens::dock(&d);
        assert_eq!(t.bar_w0, 1000.0);
        assert_eq!(t.w, 1068.0);
        assert_eq!(t.bell_extra, 0.0);
    }

    /// E2 状态区几何表：四档 × 开关组合，条宽 = 图标区 + 可见槽数 × (size+20)；
    /// 三项全关（+铃铛开/关）与改前逐项一致；has_battery=None 时电量槽不占位。
    #[test]
    fn 状态区几何表四档全组合() {
        for size in [32u8, 40, 48, 56] {
            let base = 3.0 * (size as f32 + 12.0) + 24.0;
            for (audio, net, bat, bell) in [
                (false, false, false, false),
                (false, false, false, true),
                (true, true, true, true),
                (true, false, true, false),
                (false, true, false, true),
                (true, true, false, false),
            ] {
                let mut d = dock_of(3, &[]);
                d.size = size;
                d.sys_audio = audio;
                d.sys_network = net;
                d.sys_battery = bat;
                d.notify = bell;
                let step = size as f32 + 20.0;
                let slots = (audio as usize) + (net as usize) + (bat as usize) + (bell as usize);
                let t = Tokens::dock(&d);
                assert_eq!(t.right_extra, slots as f32 * step, "size={size} a={audio} n={net} b={bat} bell={bell}");
                assert!((t.bar_w0 - (base + slots as f32 * step)).abs() < 0.01, "size={size}");
                // 未知电池：电量槽不占位（其余不变）
                let t2 = Tokens::dock_with_power(&d, &minicard_core::sysstatus::PowerState::default());
                let slots2 = slots - (bat as usize);
                assert_eq!(t2.right_extra, slots2 as f32 * step, "未知电池 size={size}");
                assert!(!t2.sys_battery);
                // 无电池确认：同样不占位
                let t3 = Tokens::dock_with_power(&d, &minicard_core::sysstatus::PowerState {
                    has_battery: Some(false),
                    ..Default::default()
                });
                assert_eq!(t3.right_extra, slots2 as f32 * step);
            }
        }
    }

    /// E2 右端顺序：[音频][网络][电量][铃铛] 自左至右贴右端，图标行仍在剩余区居中不漂。
    #[test]
    fn 状态区顺序与贴右() {
        let mut d = dock_bell();
        d.sys_audio = true;
        d.sys_network = true;
        d.sys_battery = true;
        let t = Tokens::dock(&d);
        let g = t.geo(&d, None, 0.0);
        let step = 48.0 + 20.0;
        assert!(g.audio_cx < g.net_cx && g.net_cx < g.bat_cx && g.bat_cx < g.bell_cx, "顺序");
        assert!((g.bell_cx - g.bat_cx - step).abs() < 0.01);
        assert!((g.bat_cx - g.net_cx - step).abs() < 0.01);
        assert!((g.net_cx - g.audio_cx - step).abs() < 0.01);
        // 铃铛仍贴右端 PAD；音频槽左缘 = 条右缘 − PAD − right_extra + GAP+DIV(20)
        assert!((g.bell_rect.right - (g.bar.right - 18.0)).abs() < 0.01);
        let audio_l = g.audio_rect.unwrap().left;
        assert!((audio_l - (g.bar.right - 18.0 - t.right_extra + 20.0)).abs() < 0.01);
        // 图标行在「条 − right_extra」里居中：首图标心 = 条左 + item_center_x（静止态）
        assert!((g.cx[0] - (g.bar.left + d.item_center_x(0))).abs() < 0.01);
        // 命中：各格中心命中自己，槽间空隙不误判，图标区不误判成状态格
        let cy = t.icon_bottom() - 24.0;
        assert_eq!(hit_sys(&t, &g, g.audio_cx, cy), Some(SysCell::Audio));
        assert_eq!(hit_sys(&t, &g, g.net_cx, cy), Some(SysCell::Network));
        assert_eq!(hit_sys(&t, &g, g.bat_cx, cy), Some(SysCell::Battery));
        let gap_x = (g.audio_cx + g.net_cx) / 2.0;
        assert_eq!(hit_sys(&t, &g, gap_x, cy), None, "槽间空隙 20px 的中点不命中（两侧各 3px 宽容除外）");
        assert_eq!(hit_sys(&t, &g, g.cx[0], cy), None);
        assert!(hit_bell(&t, &g, g.bell_cx, cy));
        assert_eq!(hit_sys(&t, &g, g.bell_cx, cy), None, "铃铛位置不命成状态格");
    }

    /// 静止态：图标中心 = `side + Dock::item_center_x`，条 = 窗心居中、宽 = bar_w0
    #[test]
    fn 静止态与_dock_同口径() {
        let d = dock_of(16, &[0, 5, 10]);
        let t = Tokens::dock(&d);
        let g = t.geo(&d, None, 0.0);
        for i in 0..16 {
            assert!(
                (g.cx[i] - (t.side + d.item_center_x(i))).abs() < 0.01,
                "第 {i} 个"
            );
            assert!((g.ks[i] - 1.0).abs() < 1e-6);
        }
        assert!((g.bar.right - g.bar.left - t.bar_w0).abs() < 0.01);
        assert!((g.bar.left + g.bar.right) / 2.0 - t.w / 2.0 < 0.01);
        assert!((g.bar.top - Dock::TOP_RESERVE).abs() < 1e-6);
        assert!((g.bar.bottom - t.h).abs() < 1e-6);
    }

    /// 放大窗口是**紧凑支撑**：离指针 ≥ 2.5 个图标就恒 1.0（没有高斯尾巴）
    #[test]
    fn 放大只在五个图标窗口内() {
        let d = dock_of(16, &[0, 5, 10]);
        let t = Tokens::dock(&d);
        let px = t.side + d.item_center_x(8);
        let g = t.geo(&d, Some(px), 1.0);
        // 指针正压第 8 个 → k = 1 + mag/100
        assert!((g.ks[8] - 1.5).abs() < 1e-4, "{}", g.ks[8]);
        // 第 8±3 个（180px 外）在窗口外 → 1.0
        for i in [5usize, 11] {
            assert_eq!(g.ks[i], 1.0, "第 {i} 个");
        }
        // 第 ±1 个在窗口内但明显衰减
        assert!(g.ks[7] > 1.2 && g.ks[7] < 1.4, "{}", g.ks[7]);
    }

    /// 放大上限 1 + 36/48 = 1.75（mag 再大也不会乱长）
    #[test]
    fn 放大上限封顶() {
        let mut d = dock_of(16, &[0, 5, 10]);
        d.mag = 255;   // u8 上限
        let t = Tokens::dock(&d);
        let px = t.side + d.item_center_x(4);
        let g = t.geo(&d, Some(px), 1.0);
        assert!((g.ks[4] - 1.75).abs() < 1e-4);
    }

    /// 进场进度 0.5 → 放大一半；ease 0 = 完全静止
    #[test]
    fn 进场进度线性作用在放大上() {
        let d = dock_of(16, &[0, 5, 10]);
        let t = Tokens::dock(&d);
        let px = t.side + d.item_center_x(4);
        let half = t.geo(&d, Some(px), 0.5);
        assert!((half.ks[4] - 1.25).abs() < 1e-4, "{}", half.ks[4]);
        assert!((half.bar.right - half.bar.left - (t.bar_w0 + t.bar_w_max) / 2.0).abs() < 0.01);
    }

    /// 行始终居中：放大后首尾图标外沿对窗心对称（误差 < 0.02）
    #[test]
    fn 放大后整行仍居中() {
        let d = dock_of(16, &[0, 5, 10]);
        let t = Tokens::dock(&d);
        for probe in [0.0f32, 200.0, 500.0, 900.0, 1200.0] {
            let g = t.geo(&d, Some(probe), 1.0);
            let l = g.cx[0] - t.size * g.ks[0] / 2.0;
            let r = g.cx[15] + t.size * g.ks[15] / 2.0;
            assert!(
                ((l + r) / 2.0 - t.w / 2.0).abs() < 0.02,
                "probe {probe}: {l} {r}"
            );
        }
    }

    /// 窗口够宽：任何指针位置下图标都不越出窗口左右边（否则被区域裁掉）
    #[test]
    fn 放大后不越出窗口() {
        let d = dock_of(16, &[0, 5, 10]);
        let t = Tokens::dock(&d);
        let mut px = 0.0f32;
        while px <= t.w {
            let g = t.geo(&d, Some(px), 1.0);
            let l = g.cx[0] - t.size * g.ks[0] / 2.0;
            let r = g.cx[15] + t.size * g.ks[15] / 2.0;
            assert!(
                l >= -0.01 && r <= t.w + 0.01,
                "px {px}: {l}..{r} of {}",
                t.w
            );
            px += 7.0;
        }
        // 条也不会越界
        assert!(t.bar_w_max <= t.w + 0.01);
    }


    // ── 浏览器真值（`docs/verify/_cdp.mjs` 驱动 dock.html 的 `__setMag(x)`，读 `__getMag()`）──
    // 真值来源：16 项 / 48px / mag=50 / 分组线在 0、5、10；窗口 1068×236、侧留 34、条 1000↔1048。
    // 坐标**写死**，不与 Rust 共享任何计算 —— 一旦算法分叉这条必挂。
    fn dock_real() -> Dock {
        let mut d = dock_of(16, &[0, 5, 10]);
        d.mag = 50;
        d
    }


    /// 静置态（mag=0）图标中心真值：`web/dock.html` 里 `.item` 的 rect 实测
    /// left = 18,78,138,198,258,326,386,446,506,566,634,694,754,814,874,934（相对 .dock），
    /// 宽 48 → 中心 = left + 24 + 条左 34。
    #[test]
    fn 静置态图标中心与浏览器一致() {
        let d = dock_real();
        let t = Tokens::dock(&d);
        let g = t.geo(&d, None, 0.0);
        let want = [
            76.0, 136.0, 196.0, 256.0, 316.0, 384.0, 444.0, 504.0, 564.0, 624.0, 692.0, 752.0,
            812.0, 872.0, 932.0, 992.0,
        ];
        assert_eq!(g.cx.len(), want.len());
        for (i, w) in want.iter().enumerate() {
            assert!((g.cx[i] - w).abs() < 0.01, "cx[{i}] = {} 应为 {w}", g.cx[i]);
        }
    }

    #[test]
    fn 窗口几何与浏览器一致() {
        let d = dock_real();
        let t = Tokens::dock(&d);
        assert_eq!(t.w, 1068.0);            // 页面 innerWidth
        assert_eq!(t.side, 34.0);           // 侧向预留
        assert_eq!(t.bar_w0, 1000.0);
        assert_eq!(t.bar_w_max, 1048.0);    // 页面 barWMax
        assert_eq!(t.h, 236.0);             // 页面 innerHeight
        assert_eq!(t.icon_bottom(), 228.0); // 页面 rect[15].top + 48
    }

    /// x=300：k = [.., 1.0216, 1.3517, 1.4784, 1.1031, ..]，pos[0]=53.0863 / pos[4]=322.4859 / pos[15]=1014.9137
    #[test]
    fn 放大真值_x300() {
        let d = dock_real();
        let t = Tokens::dock(&d);
        let g = t.geo(&d, Some(300.0), 1.0);
        let want_k = [(2usize, 1.0216f32), (3, 1.3517), (4, 1.4784), (5, 1.1031)];
        for (i, k) in want_k {
            assert!((g.ks[i] - k).abs() < 0.0002, "k[{i}] = {} 应为 {k}", g.ks[i]);
        }
        let want_p = [(0usize, 53.0863f32), (4, 322.4859), (15, 1014.9137)];
        for (i, p) in want_p {
            assert!((g.cx[i] - p).abs() < 0.002, "pos[{i}] = {} 应为 {p}", g.cx[i]);
        }
        assert!((g.bar.right - g.bar.left - 1048.0).abs() < 0.01);
        assert!((g.bar.left - 10.0).abs() < 0.01);      // 页面 barX = 10
        assert!((g.bar.top - 172.0).abs() < 1e-6);
        assert!((g.bar.bottom - 236.0).abs() < 1e-6);
    }

    /// x=600：k[7..10] = 1.0477 / 1.3969 / 1.4523 / 1.0642，pos[7]=482.0781 / pos[9]=633.1315
    #[test]
    fn 放大真值_x600() {
        let d = dock_real();
        let t = Tokens::dock(&d);
        let g = t.geo(&d, Some(600.0), 1.0);
        let want_k = [(7usize, 1.0477f32), (8, 1.3969), (9, 1.4523), (10, 1.0642)];
        for (i, k) in want_k {
            assert!((g.ks[i] - k).abs() < 0.0002, "k[{i}] = {} 应为 {k}", g.ks[i]);
        }
        let want_p = [(7usize, 482.0781f32), (9, 633.1315), (15, 1015.0678)];
        for (i, p) in want_p {
            assert!((g.cx[i] - p).abs() < 0.002, "pos[{i}] = {} 应为 {p}", g.cx[i]);
        }
    }

    /// x=820：k[11..14] = 1.1980 / 1.4945 / 1.3020 / 1.0055，pos[12]=809.3739 / pos[15]=1016.0
    #[test]
    fn 放大真值_x820() {
        let d = dock_real();
        let t = Tokens::dock(&d);
        let g = t.geo(&d, Some(820.0), 1.0);
        let want_k = [(11usize, 1.1980f32), (12, 1.4945), (13, 1.3020), (14, 1.0055)];
        for (i, k) in want_k {
            assert!((g.ks[i] - k).abs() < 0.0002, "k[{i}] = {} 应为 {k}", g.ks[i]);
        }
        let want_p = [(12usize, 809.3739f32), (15, 1016.0)];
        for (i, p) in want_p {
            assert!((g.cx[i] - p).abs() < 0.002, "pos[{i}] = {} 应为 {p}", g.cx[i]);
        }
    }

    /// 命中测试：静止态点每个图标中心都命中自己，落在两图标之间返回 None
    #[test]
    fn 命中测试与绘制同源() {
        let d = dock_real();
        let t = Tokens::dock(&d);
        let g = t.geo(&d, None, 0.0);
        for i in 0..16 {
            let hit = hit(&t, &g, g.cx[i], t.icon_bottom() - t.size / 2.0);
            assert_eq!(hit, Some(i), "第 {i} 个中心");
        }
        // 两个图标正中间的空隙（静止态 gap 12，中心右侧 24+6 = 30 处必然是空隙）
        assert_eq!(hit(&t, &g, g.cx[3] + 30.0, t.icon_bottom() - t.size / 2.0), None);
        // 条上方 40px（放大预留区）不该命中
        assert_eq!(hit(&t, &g, g.cx[5], t.icon_bottom() - t.size - 40.0), None);
    }

    /// 放大态：点放大后的图标边缘也算命中（盒子跟着 k 变）
    #[test]
    fn 放大态命中跟着视觉盒子() {
        let d = dock_real();
        let t = Tokens::dock(&d);
        let px = t.side + d.item_center_x(8);
        let g = t.geo(&d, Some(px), 1.0);
        let k = g.ks[8];
        assert!(k > 1.4, "{k}");
        let half = t.size * k / 2.0;
        // 视觉框右沿内 1px：命中
        assert_eq!(hit(&t, &g, g.cx[8] + half - 1.0, t.icon_bottom() - 8.0), Some(8));
        // 视觉框右沿外 3px：不命中（放大后邻居已经让开）
        assert_eq!(hit(&t, &g, g.cx[8] + half + 3.0, t.icon_bottom() - 8.0), None);
    }

    /// 落点竖线：首位在一格外侧、末位在末格外侧、中间卡在两槽中点
    #[test]
    fn 落点线位置() {
        let d = dock_real();
        let t = Tokens::dock(&d);
        let g = t.geo(&d, None, 0.0);
        assert!((insert_mark_x(&t, &g.cx, 0) - (g.cx[0] - 24.0 - 6.0)).abs() < 1e-4);
        let n = g.cx.len();
        assert!((insert_mark_x(&t, &g.cx, n) - (g.cx[n - 1] + 24.0 + 6.0)).abs() < 1e-4);
        assert!((insert_mark_x(&t, &g.cx, 4) - (g.cx[3] + g.cx[4]) / 2.0).abs() < 1e-4);
    }

    /// 气泡几何：高 24、无锚点时在设计高度（条上方 44）、左右夹紧、进场时下移 2px
    #[test]
    fn 气泡位置与夹紧() {
        let d = dock_real();
        let t = Tokens::dock(&d);
        let r = bubble_rect(&t, 60.0, t.w / 2.0, 1.0, None);
        assert!((r.bottom - (t.h - t.bar_h - 44.0)).abs() < 1e-4, "{}", r.bottom);
        assert!((r.bottom - r.top - 24.0).abs() < 1e-4);
        assert!((r.right - r.left - 78.0).abs() < 1e-4); // 60 + 18
        // 进场中：底部低 2px
        let r0 = bubble_rect(&t, 60.0, t.w / 2.0, 0.0, None);
        assert!((r0.bottom - r.bottom - 2.0).abs() < 1e-4);
        // 靠左/靠右都不越出窗口
        let l = bubble_rect(&t, 60.0, 0.0, 1.0, None);
        assert!(l.left >= 5.99);
        let rr = bubble_rect(&t, 60.0, t.w, 1.0, None);
        assert!(rr.right <= t.w - 5.99);
    }

    /// 气泡跟着锚定图标：放大到 1.55× 时仍停在设计高度（不压图标），缩回 1× 时跟着图标落下来 26px
    #[test]
    fn 气泡跟着图标顶边缩放() {
        let d = dock_real();
        let t = Tokens::dock(&d);
        let design = t.h - t.bar_h - 44.0;
        let bottom = t.icon_bottom();
        // 默认 mag=55 → 悬停图标 k=1.55：气泡仍在设计高度
        let big = bubble_rect(&t, 60.0, t.w / 2.0, 1.0, Some(bottom - t.size * 1.55));
        assert!((big.bottom - design).abs() < 1e-4, "放大态 {} 应贴设计高度", big.bottom);
        // 图标缩回 1×（点完启动、指针离开）：气泡下沿 = 图标顶 − 26，比设计高度低 26
        let small = bubble_rect(&t, 60.0, t.w / 2.0, 1.0, Some(bottom - t.size));
        assert!(
            (small.bottom - (design + 26.0)).abs() < 1e-4,
            "缩回态 {} 应跟着图标下落 26",
            small.bottom
        );
        // 跟着落下来以后仍然不压图标（气泡下沿在图标顶之上 26）
        assert!((bottom - t.size - small.bottom - 26.0).abs() < 1e-4);
        // 极端放大（1.75×）气泡也不会高过设计高度（设计高度就是防压图标的上限）
        let huge = bubble_rect(&t, 60.0, t.w / 2.0, 1.0, Some(bottom - t.size * 1.75));
        assert!((huge.bottom - design).abs() < 1e-4);
    }

    /// 临界阻尼：单步不会过冲，约 3τ 到 95%
    #[test]
    fn 进场不冲过头() {
        let mut e = 0.0f32;
        let mut v = 0.0f32;
        let mut max = 0.0f32;
        for _ in 0..120 {
            let (ne, nv) = step_ease(e, v, 1.0, 1.0 / 120.0, 0.05);
            e = ne;
            v = nv;
            max = max.max(e);
        }
        assert!((e - 1.0).abs() < 0.01, "{e}");
        assert!(max < 1.001, "过冲 {max}");
    }

    /// 单步步长再大也不许「一帧到位」（2026-11-27 用户报「鼠标一移上去图标一帧就变大」）：
    /// τ=50ms 时 dt=50ms 只该走解析解的 26.4%（`1 − 2·e^{−1}`），
    /// 旧显式欧拉在这里正好走成 100%（v=τ⁻²·dt=20、x=v·dt=1.0）。
    #[test]
    fn 大dt不一步到位() {
        let (e, v) = step_ease(0.0, 0.0, 1.0, 0.05, 0.05);
        assert!((e - 0.2642).abs() < 0.002, "50ms 一步走了 {e}（应 ≈0.264）");
        assert!(v > 0.0 && v < 20.0, "速度 {v} 不该一步到 20");
        // 反方向（收起）同理：一帧只掉到 0.736，不是 0
        let (b, _) = step_ease(1.0, 0.0, 0.0, 0.05, 0.05);
        assert!((b - 0.7358).abs() < 0.002, "50ms 一步掉到 {b}（应 ≈0.736）");
        // 小步长 = 线性起步：一个显示帧（5ms）只吃掉约 0.5% 行程
        let (s, _) = step_ease(0.0, 0.0, 1.0, 0.005, 0.05);
        assert!(s > 0.0 && s < 0.006, "5ms 一步走了 {s}");
    }

    /// 图标底边 = 窗高 − 8（放大以底边为原点，视觉上「往上长」）
    #[test]
    fn 放大往上长() {
        let d = dock_of(16, &[0, 5, 10]);
        let t = Tokens::dock(&d);
        assert!((t.icon_bottom() - (t.h - 8.0)).abs() < 1e-6);
        let g = t.geo(&d, Some(t.side + 24.0), 1.0);
        let top = t.icon_bottom() - t.size * g.ks[0];
        assert!(top < t.top, "放大后图标顶 {top} 没长过条顶 {}", t.top);
        assert!(top > 0.0, "放大后图标顶 {top} 跑出窗口");
    }

    // ── 兜底色块 / 空态 / 分组线（都只测 dock.rs 里的纯函数，不建 Gfx）──

    /// 名称哈希：同名字稳定；只差一个字的两个名字（「微信」/「微博」）也得散开
    #[test]
    fn 名称哈希稳定且散得开() {
        assert_eq!(name_hash("微信"), name_hash("微信"));
        assert_ne!(name_hash("微信"), name_hash("微博"));
        assert_ne!(name_hash(""), name_hash(" "));
        // 「应用0..15」这种只差末尾 1~2 字节的名字：原始槽位也得覆盖大半盘面
        let slots: Vec<usize> = (0..16)
            .map(|i| (name_hash(&format!("应用{i}")) % 16) as usize)
            .collect();
        let uniq: std::collections::HashSet<_> = slots.iter().collect();
        assert!(
            uniq.len() >= 8,
            "16 个名字只散到 {} 个色相槽：{slots:?}",
            uniq.len()
        );
    }

    /// 色相槽撞了要顺延：三个哈希都落在槽 0 → 必须分到 0/1/2（谁哈希小谁占原槽）
    #[test]
    fn 兜底色撞槽时顺延() {
        assert_eq!(fallback_slots(&[0, 16, 32]), vec![0, 1, 2]);
        assert_eq!(fallback_slots(&[32, 0, 16]), vec![2, 0, 1]);
        // >16 项时盘面不够分：不 panic、长度对得上
        assert_eq!(fallback_slots(&[0u32; 17]).len(), 17);
    }

    /// 16 个条目 → 16 个色相槽两两不同、颜色两两不同；同一批名字取两次颜色一致
    #[test]
    fn 兜底色块16项不撞色() {
        let d = dock_of(16, &[0, 5, 10]);
        let a = fallback_colors(&d.items);
        let b = fallback_colors(&d.items);
        assert_eq!(a.len(), 16);
        for i in 0..16 {
            assert_eq!(
                (a[i].r, a[i].g, a[i].b),
                (b[i].r, b[i].g, b[i].b),
                "第 {i} 项两次取色不一致（颜色必须只由名字决定）"
            );
        }
        let hashes: Vec<u32> = d.items.iter().map(|it| name_hash(&it.name)).collect();
        let mut slots = fallback_slots(&hashes);
        slots.sort_unstable();
        slots.dedup();
        assert_eq!(slots.len(), 16, "16 个条目应占满 16 个色相槽：{slots:?}");
        for i in 0..16 {
            for j in (i + 1)..16 {
                let dd = (a[i].r - a[j].r).abs() + (a[i].g - a[j].g).abs() + (a[i].b - a[j].b).abs();
                assert!(dd > 0.02, "第 {i}/{j} 项颜色几乎一样（{dd}）");
            }
        }
    }

    /// 色块上的字：中英都取首个非空白字符，空名字给 `?`
    #[test]
    fn 兜底色块取首字符() {
        assert_eq!(first_char("微信"), '微');
        assert_eq!(first_char("WeChat"), 'W');
        assert_eq!(first_char("  记事本"), '记');
        assert_eq!(first_char(""), '?');
        assert_eq!(first_char("  "), '?');
    }

    /// 空态：条宽兜到 `EMPTY_MIN_W`、进场不许变窄、`geo/hit` 不 panic 也不命中
    #[test]
    fn 空态条宽与命中() {
        let mut d = Dock::default();
        assert!(d.items.is_empty());
        d.size = 48;
        let t = Tokens::dock(&d);
        assert!(t.bar_w0 >= EMPTY_MIN_W, "空态条宽 {} < {EMPTY_MIN_W}", t.bar_w0);
        assert!((t.w - (t.bar_w0 + 2.0 * t.side)).abs() < 1e-6);
        assert!(t.bar_w_max >= t.bar_w0, "进场不许把空态的条缩窄");
        let g = t.geo(&d, Some(t.w / 2.0), 1.0);
        assert!(g.cx.is_empty() && g.ks.is_empty());
        assert!((g.bar.right - g.bar.left - t.bar_w0).abs() < 0.01);
        assert!(g.bar.left >= -0.01 && g.bar.right <= t.w + 0.01);
        assert!((g.bar.bottom - t.h).abs() < 1e-6);
        // 空态点哪儿都不命中（否则右键菜单会拿到不存在的下标）
        for (x, y) in [
            (0.0, 0.0),
            (t.w / 2.0, t.icon_bottom() - 20.0),
            (t.w, t.h),
        ] {
            assert_eq!(hit(&t, &g, x, y), None, "({x},{y})");
        }
        // 落点线退化成窗口中心（不是 NaN）
        assert!((insert_mark_x(&t, &g.cx, 0) - t.w / 2.0).abs() < 1e-4);
    }

    /// 分组线只在「前面有图标」时画：第 0 项标了 `divider_before` 也不画，单条目一条线都没有
    #[test]
    fn 分组线只在前面有图标时画() {
        let d = dock_of(4, &[0, 2]); // 第 0 项故意也标 true
        let t = Tokens::dock(&d);
        let g = t.geo(&d, None, 0.0);
        assert!(!div_before(&d, 0));
        assert!(div_before(&d, 2));
        assert_eq!(divider_x(&t, &d, &g, 0), None, "第 0 项左边没图标，不许画线");
        assert_eq!(divider_x(&t, &d, &g, 1), None, "第 1 项没标 divider_before");
        let x2 = divider_x(&t, &d, &g, 2).expect("第 2 项标了且前面有图标 → 要画");
        let want = (g.cx[1] + t.size / 2.0 + g.cx[2] - t.size / 2.0) / 2.0 - 0.5;
        assert!((x2 - want).abs() < 1e-4, "{x2} 应为 {want}");
        assert_eq!(divider_x(&t, &d, &g, 3), None, "第 3 项没标");
        assert_eq!(divider_x(&t, &d, &g, 99), None, "越界不许 panic");
        // 整条只画 1 条线 = `Dock::divider_count()` 的口径（首个不算）
        let drawn = (1..4).filter(|&i| divider_x(&t, &d, &g, i).is_some()).count();
        assert_eq!(drawn, 1);
        assert_eq!(drawn, d.divider_count());
        // 单条目 + divider_before：前面反正没图标，一条线都不画
        let one = dock_of(1, &[0]);
        let t1 = Tokens::dock(&one);
        let g1 = t1.geo(&one, None, 0.0);
        assert_eq!(divider_x(&t1, &one, &g1, 0), None);
        assert_eq!(divider_x(&t1, &one, &g1, 1), None);
    }

    // ── 动效曲线（纯函数） ──

    /// 角标弹出：0 起步、末帧正好 1，中途有可见过冲（easeOutBack，约 +10%），别过头。
    #[test]
    fn 角标弹出曲线首尾正确且过冲有上限() {
        assert!(badge_pop_scale(0.0).abs() < 1e-5, "起点必须是 0（从无到有）");
        assert!((badge_pop_scale(1.0) - 1.0).abs() < 1e-5, "末帧必须正好 1");
        let mut peak = 0.0f32;
        for i in 0..=100 {
            let k = badge_pop_scale(i as f32 / 100.0);
            peak = peak.max(k);
            assert!(k >= 0.0, "不许出现负缩放");
        }
        assert!(peak > 1.02, "要看得出来「弹」一下，峰值 {peak}");
        assert!(peak < 1.2, "过冲不能过头，峰值 {peak}");
        // 越界输入要夹住（动画收尾那一帧可能略超 1）
        assert!((badge_pop_scale(1.7) - 1.0).abs() < 1e-5);
        assert!(badge_pop_scale(-0.3).abs() < 1e-5);
    }

    /// 数量变化只轻鼓：1.12 起步、末帧 1.0（不是从 0 长出来）
    #[test]
    fn 角标数量变化是轻鼓不是重弹() {
        assert!((badge_bump_scale(0.0) - 1.12).abs() < 1e-5);
        assert!((badge_bump_scale(1.0) - 1.0).abs() < 1e-5);
        let mid = badge_bump_scale(0.5);
        assert!(mid > 1.0 && mid < 1.12, "{mid}");
    }

    /// 铃铛摆动：0 起步、0.42s 后归零，幅度不超过标称值（阻尼衰减，不越摆越大）
    #[test]
    fn 铃铛摆动会衰减到零() {
        assert!(bell_ring_deg(0.0).abs() < 1e-5);
        assert!(bell_ring_deg(BELL_RING_S).abs() < 1e-5);
        assert!(bell_ring_deg(BELL_RING_S + 1.0).abs() < 1e-5);
        let mut peak = 0.0f32;
        let mut early = 0.0f32;
        for i in 0..=200 {
            let age = i as f32 / 200.0 * BELL_RING_S;
            let d = bell_ring_deg(age);
            peak = peak.max(d.abs());
            if age < BELL_RING_S * 0.5 {
                early = early.max(d.abs());
            }
        }
        assert!(peak <= BELL_RING_DEG + 1e-3, "峰值 {peak} 超过标称 {}", BELL_RING_DEG);
        assert!(early > 2.0, "前半程要看得出来在摆，实测 {early}°");
        // 后半程衰减：0.75 处的包络必须明显小于 0.25 处（(1-u)² 的 1/9）
        let quarter = bell_ring_deg(BELL_RING_S * 0.25).abs();
        let three_quarter = bell_ring_deg(BELL_RING_S * 0.75).abs();
        assert!(three_quarter < quarter * 0.35, "{three_quarter} 应远小于 {quarter}");
    }

    /// 铃铛配色跟随卡片文字：字形 = 正文色 `fg`（白字模式近纯白）、框 = 次级灰字色
    /// `muted`、底 = `fg` 淡染；强调色（粉）一律不用。hover / 打开只加深底与框的 α。
    #[test]
    fn 铃铛配色跟随卡片文字色不用强调色() {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        for (glass_dark, dark_text) in [(false, false), (false, true), (true, false), (true, true)] {
            let p = Palette::new(30.0, false)
                .with_dark_text(dark_text)
                .with_accent([241, 151, 194])
                .with_glass_dark(glass_dark);
            let rest = bell_style(&p, false, false);
            let hover = bell_style(&p, false, true);
            let active = bell_style(&p, true, false);
            // 三层都不沾强调色：字形与底 = fg（白字模式即纯白正文字色）、框 = muted 灰字色。
            for s in [rest, hover, active] {
                for c in [s.bg, s.ring, s.ink] {
                    assert!(
                        !(near(c.r, 241.0 / 255.0) && near(c.g, 151.0 / 255.0) && near(c.b, 194.0 / 255.0)),
                        "铃铛不该再用粉色强调色"
                    );
                }
                assert!(near(s.ink.r, p.fg.r) && near(s.ink.g, p.fg.g) && near(s.ink.b, p.fg.b));
                assert!(near(s.ring.r, p.muted.r) && near(s.ring.g, p.muted.g) && near(s.ring.b, p.muted.b));
                assert!(near(s.bg.r, p.fg.r) && near(s.bg.g, p.fg.g) && near(s.bg.b, p.fg.b));
            }
            assert!(near(rest.bg.a, 0.16), "静止底 α 应为 0.16，实际 {}", rest.bg.a);
            assert!(near(rest.ring.a, 0.45), "静止圈 α 应为 0.45，实际 {}", rest.ring.a);
            assert!(near(rest.ink.a, 1.0), "字形用实色正文色");
            // 悬停 / 打开只加深底（22%→30%）与框（65%→85%），字形不变。
            assert!(near(hover.bg.a, 0.22) && near(hover.ring.a, 0.65));
            assert!(near(active.bg.a, 0.30) && near(active.ring.a, 0.85));
            assert!(rest.bg.a < hover.bg.a && hover.bg.a < active.bg.a);
            assert!(rest.ring.a < hover.ring.a && hover.ring.a < active.ring.a);
            assert!(near(active.ink.r, rest.ink.r) && near(active.ink.a, 1.0));
        }
    }
}
