//! Dock 智能避让：只读判定前台窗口，维护 Normal / AutoHide / Immersive 回差。

use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, IsZoomed, GA_ROOT, GWL_EXSTYLE, GWL_STYLE,
    GW_HWNDNEXT, WS_CAPTION, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_MAXIMIZE,
    WS_THICKFRAME,
};

/// 档位探测的最小间隔（主循环约 50ms 一拍，这里是硬限频）。
pub const PROBE_INTERVAL: std::time::Duration = std::time::Duration::from_millis(40);
/// 默认底部热区厚度（物理像素）；大屏同样封顶，不超屏高 0.4%。
pub const HOTZONE_MAX_PX: i32 = 4;
const HOTZONE_RATIO_NUM: i32 = 4;
const HOTZONE_RATIO_DEN: i32 = 1000;
/// 根视觉下滑弹簧：临界阻尼 τ=38ms，约 0.2s 视觉到位，最迟 <0.25s 精确归 1；
/// 留出前台探测最长 40ms 的余量，确保用户触发后 0.3s 内完全不可见（60/200Hz 同速）。
pub const SLIDE_TAU_S: f32 = 0.038;
const SLIDE_SETTLE_EPS: f32 = 0.015;
const SLIDE_SETTLE_VEL: f32 = 0.55;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockMode {
    Normal,
    AutoHide,
    Immersive,
}

impl DockMode {
    pub fn as_str(self) -> &'static str {
        match self {
            DockMode::Normal => "Normal",
            DockMode::AutoHide => "AutoHide",
            DockMode::Immersive => "Immersive",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PixelRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PixelRect {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self { left, top, right, bottom }
    }

    pub fn from_rect(r: RECT) -> Self {
        Self { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
    }

    pub fn width(self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    pub fn height(self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    pub fn is_empty(self) -> bool {
        self.width() <= 0 || self.height() <= 0
    }

    /// 可见外框是否盖满目标矩形四边（用于 rcMonitor / rcWork 的物理像素比较）。
    pub fn covers(self, target: Self) -> bool {
        self.left <= target.left
            && self.top <= target.top
            && self.right >= target.right
            && self.bottom >= target.bottom
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotzone {
    pub left: i32,
    pub right: i32,
    pub monitor_bottom: i32,
    pub band: i32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DockSignals {
    pub hotzone: bool,
    pub on_dock: bool,
    pub dragging: bool,
    pub overlay_open: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModeUpdate {
    pub previous: DockMode,
    pub mode: DockMode,
    pub previous_revealed: bool,
    pub revealed: bool,
}

impl ModeUpdate {
    pub fn mode_changed(self) -> bool {
        self.previous != self.mode
    }

}

pub struct AutoHideState {
    mode: DockMode,
    revealed: bool,
}

impl Default for AutoHideState {
    fn default() -> Self {
        Self {
            mode: DockMode::Normal,
            revealed: false,
        }
    }
}

impl AutoHideState {
    pub fn mode(&self) -> DockMode {
        self.mode
    }

    pub fn revealed(&self) -> bool {
        self.revealed
    }

    pub fn update(&mut self, probed: DockMode, signals: DockSignals) -> ModeUpdate {
        let previous = self.mode;
        let previous_revealed = self.revealed;
        let keep = signals.hotzone || signals.on_dock || signals.dragging || signals.overlay_open;
        match probed {
            DockMode::Normal => {
                self.mode = DockMode::Normal;
                self.revealed = false;
            }
            DockMode::Immersive => {
                self.mode = DockMode::Immersive;
                self.revealed = false;
            }
            DockMode::AutoHide => match previous {
                DockMode::Normal => {
                    self.mode = DockMode::AutoHide;
                    self.revealed = keep;
                }
                DockMode::Immersive => {
                    // AutoHide ↔ Immersive：直接保持隐藏，不先浮回再下潜。
                    self.mode = DockMode::AutoHide;
                    self.revealed = false;
                }
                DockMode::AutoHide => {
                    if self.revealed {
                        if !keep {
                            self.revealed = false;
                        }
                    } else if signals.hotzone {
                        self.revealed = true;
                    }
                }
            },
        }
        ModeUpdate {
            previous,
            mode: self.mode,
            previous_revealed,
            revealed: self.revealed,
        }
    }
}

pub fn is_framed_window(style: u32) -> bool {
    style & WS_CAPTION.0 != 0 && style & WS_THICKFRAME.0 != 0
}

pub fn classify_window(
    style: u32,
    zoomed: bool,
    visible_frame: PixelRect,
    monitor: PixelRect,
    work: PixelRect,
) -> DockMode {
    let framed = is_framed_window(style);
    let taskbar_visible = monitor != work;
    if framed && zoomed {
        if visible_frame.covers(monitor) && taskbar_visible {
            DockMode::Immersive
        } else {
            DockMode::AutoHide
        }
    } else if visible_frame.covers(monitor) {
        DockMode::Immersive
    } else if !framed && (zoomed || visible_frame.covers(work)) {
        DockMode::Immersive
    } else {
        DockMode::Normal
    }
}

pub fn hotzone_height(monitor_height: i32) -> i32 {
    ((monitor_height.max(0) as i64 * HOTZONE_RATIO_NUM as i64 / HOTZONE_RATIO_DEN as i64) as i32)
        .clamp(1, HOTZONE_MAX_PX)
}

pub fn cursor_in_bottom_hotzone(cursor: (i32, i32), zone: Hotzone) -> bool {
    zone.band > 0
        && cursor.0 >= zone.left
        && cursor.0 <= zone.right
        && cursor.1 >= zone.monitor_bottom.saturating_sub(zone.band)
        && cursor.1 < zone.monitor_bottom
}

/// 已唤出时，玻璃条底边到屏幕底边之间的狭窄通道也算激活区：鼠标从贴底热区上移到 Dock 条
/// 途中经过这里时不能因既不在热区也不在条内而误判离开。完全隐藏时调用方不得用它触发现身。
pub fn cursor_in_reveal_bridge(cursor: (i32, i32), zone: Hotzone, bar_bottom_px: i32) -> bool {
    zone.band > 0
        && cursor.0 >= zone.left
        && cursor.0 <= zone.right
        && cursor.1 >= bar_bottom_px
        && cursor.1 < zone.monitor_bottom
}

pub fn slide_offset_px(bar_h_dip: f32, dpi: f32, progress: f32) -> f32 {
    let scale = if dpi > 0.0 { dpi / 96.0 } else { 1.0 };
    let distance = bar_h_dip.max(0.0) * scale + 2.0;
    if progress.is_nan() || progress <= 0.0 {
        0.0
    } else if progress >= 1.0 {
        distance
    } else {
        distance * progress
    }
}

pub fn slide_target(mode: DockMode, revealed: bool) -> f32 {
    match mode {
        DockMode::Normal => 0.0,
        DockMode::AutoHide if revealed => 0.0,
        DockMode::AutoHide | DockMode::Immersive => 1.0,
    }
}

pub fn step_slide(progress: f32, vel: f32, target: f32, dt: f32) -> (f32, f32) {
    let target = target.clamp(0.0, 1.0);
    let (mut p, mut v) =
        minicard_cards::dock::step_ease(progress, vel, target, dt.max(0.0), SLIDE_TAU_S);
    if (p - target).abs() <= SLIDE_SETTLE_EPS && v.abs() <= SLIDE_SETTLE_VEL {
        return (target, 0.0);
    }
    if p < 0.0 {
        p = 0.0;
        v = 0.0;
    } else if p > 1.0 {
        p = 1.0;
        v = 0.0;
    }
    (p, v)
}

pub fn is_shell_class(class: &str) -> bool {
    matches!(
        class,
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Core.CoreWindow"
            | "MultitaskingViewFrame"
            | "ForegroundStaging"
            | "Shell_InputSwitchTopLevelWindow"
            | "NotifyIconOverflowWindow"
    )
}

struct Candidate {
    hwnd: HWND,
    style: u32,
    zoomed: bool,
    frame: PixelRect,
}

fn class_name(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 256];
        let n = GetClassNameW(hwnd, &mut buf);
        if n <= 0 {
            String::new()
        } else {
            String::from_utf16_lossy(&buf[..n as usize])
        }
    }
}

fn is_own_process(hwnd: HWND, own_pid: u32) -> bool {
    if own_pid == 0 {
        return false;
    }
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid == own_pid
    }
}

/// DWM 可见外框；只有查询失败才退回 GetWindowRect（普通最大化的旧矩形含不可见缩放边）。
fn visible_frame(hwnd: HWND) -> Option<PixelRect> {
    let mut r = RECT::default();
    unsafe {
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut RECT as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        )
        .is_ok()
        {
            return Some(PixelRect::from_rect(r));
        }
        GetWindowRect(hwnd, &mut r).ok()?;
        Some(PixelRect::from_rect(r))
    }
}

/// 只读收集一个可能代表前台的应用窗口；任一条资格不满足就跳过。
fn query_candidate(hwnd: HWND, own_pid: u32) -> Option<Candidate> {
    if hwnd.0.is_null() {
        return None;
    }
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return None;
        }
        if GetAncestor(hwnd, GA_ROOT) != hwnd {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || pid == own_pid {
            return None;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let excluded = WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_TRANSPARENT.0;
        if ex & excluded != 0 {
            return None;
        }
        if is_shell_class(&class_name(hwnd)) {
            return None;
        }
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut c_void,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return None;
        }
        let frame = visible_frame(hwnd)?;
        if frame.is_empty() {
            return None;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let zoomed = IsZoomed(hwnd).as_bool() || style & WS_MAXIMIZE.0 != 0;
        Some(Candidate { hwnd, style, zoomed, frame })
    }
}

/// 只读取窗口所在显示器的 (rcMonitor, rcWork)，物理像素。
pub fn monitor_rects(hwnd: HWND) -> Option<(PixelRect, PixelRect)> {
    let mon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if mon.is_invalid() {
        return None;
    }
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(mon, &mut mi) }.as_bool() {
        return None;
    }
    Some((PixelRect::from_rect(mi.rcMonitor), PixelRect::from_rect(mi.rcWork)))
}

/// 只读查询当前前台；自己的窗口在 Z 序上向后找到第一个合格外部应用窗口。
pub fn probe(dock: HWND) -> DockMode {
    let Some((monitor, work)) = monitor_rects(dock) else {
        return DockMode::Normal;
    };
    let dock_mon = unsafe { MonitorFromWindow(dock, MONITOR_DEFAULTTONEAREST) };
    let fg = unsafe { GetForegroundWindow() };
    if fg.0.is_null() {
        return DockMode::Normal;
    }
    let own_pid = unsafe { GetCurrentProcessId() };
    let found = if is_own_process(fg, own_pid) {
        // 面板（音频/网络/电量）会把本进程窗口提到前台：沿 Z 序找它后面的真实应用，
        // 这样打开面板不会被误判为“回到桌面”，Dock 也不会提前上浮。
        let mut cur = fg;
        let mut hit = None;
        for _ in 0..4096 {
            let Ok(next) = (unsafe { GetWindow(cur, GW_HWNDNEXT) }) else {
                break;
            };
            if next.0.is_null() || next == cur {
                break;
            }
            cur = next;
            if let Some(c) = query_candidate(cur, own_pid) {
                hit = Some(c);
                break;
            }
        }
        hit
    } else {
        // 前台是任务栏/开始菜单/通知中心/工具浮层时按 Normal；不越过它继续找后面的最大化窗。
        query_candidate(fg, own_pid)
    };
    let Some(c) = found else {
        return DockMode::Normal;
    };
    let fg_mon = unsafe { MonitorFromWindow(c.hwnd, MONITOR_DEFAULTTONEAREST) };
    if fg_mon.is_invalid() || fg_mon != dock_mon {
        return DockMode::Normal;
    }
    classify_window(c.style, c.zoomed, c.frame, monitor, work)
}

#[cfg(test)]
#[allow(non_snake_case)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        WS_CAPTION, WS_MAXIMIZE, WS_POPUP, WS_THICKFRAME,
    };

    fn monitor() -> PixelRect {
        PixelRect { left: 0, top: 0, right: 1920, bottom: 1080 }
    }

    fn work_with_bottom_taskbar() -> PixelRect {
        PixelRect { left: 0, top: 0, right: 1920, bottom: 1040 }
    }

    fn framed_style() -> u32 {
        WS_CAPTION.0 | WS_THICKFRAME.0
    }

    #[test]
    fn 普通带框最大化且有任务栏_自动下潜() {
        let mode = classify_window(
            framed_style() | WS_MAXIMIZE.0,
            true,
            work_with_bottom_taskbar(),
            monitor(),
            work_with_bottom_taskbar(),
        );
        assert_eq!(mode, DockMode::AutoHide);
    }

    #[test]
    fn 带框最大化且任务栏自动隐藏_仍自动下潜而不是沉浸() {
        let full = monitor();
        let mode = classify_window(framed_style() | WS_MAXIMIZE.0, true, full, full, full);
        assert_eq!(mode, DockMode::AutoHide);
    }

    #[test]
    fn 带框全屏盖过任务栏_沉浸让位() {
        let mode = classify_window(framed_style(), false, monitor(), monitor(), work_with_bottom_taskbar());
        assert_eq!(mode, DockMode::Immersive);
        let zoomed = classify_window(
            framed_style() | WS_MAXIMIZE.0,
            true,
            monitor(),
            monitor(),
            work_with_bottom_taskbar(),
        );
        assert_eq!(zoomed, DockMode::Immersive);
    }

    #[test]
    fn 无边框全屏_沉浸让位() {
        let mode = classify_window(WS_POPUP.0, false, monitor(), monitor(), work_with_bottom_taskbar());
        assert_eq!(mode, DockMode::Immersive);
    }

    #[test]
    fn 无边框铺满工作区_沉浸让位() {
        let mode = classify_window(
            WS_POPUP.0,
            false,
            work_with_bottom_taskbar(),
            monitor(),
            work_with_bottom_taskbar(),
        );
        assert_eq!(mode, DockMode::Immersive);
    }

    #[test]
    fn 无边框小窗和普通还原窗_保持显示() {
        let small = PixelRect { left: 100, top: 100, right: 900, bottom: 700 };
        assert_eq!(classify_window(WS_POPUP.0, false, small, monitor(), work_with_bottom_taskbar()), DockMode::Normal);
        assert_eq!(
            classify_window(framed_style(), false, work_with_bottom_taskbar(), monitor(), work_with_bottom_taskbar()),
            DockMode::Normal
        );
    }

    #[test]
    fn 有标题栏但无厚边框不算带框() {
        assert!(is_framed_window(framed_style()));
        assert!(!is_framed_window(WS_CAPTION.0));
        assert!(!is_framed_window(WS_THICKFRAME.0));
        assert!(!is_framed_window(WS_POPUP.0));
    }

    #[test]
    fn 只有标题栏且最大化或铺满工作区_按无边框规则沉浸() {
        let maximized = classify_window(WS_CAPTION.0 | WS_MAXIMIZE.0, true, work_with_bottom_taskbar(), monitor(), work_with_bottom_taskbar());
        assert_eq!(maximized, DockMode::Immersive);
        let filled = classify_window(WS_CAPTION.0, false, work_with_bottom_taskbar(), monitor(), work_with_bottom_taskbar());
        assert_eq!(filled, DockMode::Immersive);
    }

    #[test]
    fn 外框必须盖满目标矩形所有边() {
        let work = work_with_bottom_taskbar();
        let miss_right = PixelRect { right: 1919, ..work };
        assert_eq!(classify_window(WS_POPUP.0, false, miss_right, monitor(), work), DockMode::Normal);
        let miss_top = PixelRect { top: 1, ..monitor() };
        assert_eq!(classify_window(WS_POPUP.0, false, miss_top, monitor(), work), DockMode::Normal);
    }

    #[test]
    fn 热区只认屏幕底边带并且横向限制在Dock范围内() {
        let zone = Hotzone { left: 100, right: 200, monitor_bottom: 1080, band: 4 };
        assert!(cursor_in_bottom_hotzone((150, 1076), zone));
        assert!(cursor_in_bottom_hotzone((150, 1079), zone));
        assert!(cursor_in_bottom_hotzone((100, 1079), zone));
        assert!(cursor_in_bottom_hotzone((200, 1079), zone));
        assert!(!cursor_in_bottom_hotzone((150, 1075), zone));
        assert!(!cursor_in_bottom_hotzone((150, 1080), zone));
        assert!(!cursor_in_bottom_hotzone((99, 1079), zone));
        assert!(!cursor_in_bottom_hotzone((201, 1079), zone));
    }

    #[test]
    fn 已唤出时条底到屏幕底边的通道保持唤出但自身不触发热区() {
        let zone = Hotzone { left: 100, right: 200, monitor_bottom: 1080, band: 4 };
        assert!(cursor_in_reveal_bridge((150, 1068), zone, 1068));
        assert!(cursor_in_reveal_bridge((150, 1075), zone, 1068));
        assert!(cursor_in_reveal_bridge((100, 1079), zone, 1068));
        assert!(!cursor_in_reveal_bridge((150, 1067), zone, 1068));
        assert!(!cursor_in_reveal_bridge((99, 1075), zone, 1068));
        assert!(!cursor_in_reveal_bridge((201, 1075), zone, 1068));
        assert!(!cursor_in_reveal_bridge((150, 1080), zone, 1068));
        // 通道不是独立触发源：完全隐藏时仍只认底边热区。
        assert!(!cursor_in_bottom_hotzone((150, 1075), zone));
    }

    #[test]
    fn 热区高度默认四像素且不超过屏高千分之四() {
        assert_eq!(hotzone_height(1080), 4);
        assert_eq!(hotzone_height(720), 2);
        assert_eq!(hotzone_height(768), 3);
        assert_eq!(hotzone_height(2160), 4);
        assert_eq!(hotzone_height(100), 1);
        for h in [100, 480, 720, 768, 900, 1080, 1440, 2160, 4320] {
            let band = hotzone_height(h);
            assert!((1..=4).contains(&band), "h={h} band={band}");
            if h >= 250 {
                assert!(band * 1000 <= h * 4, "h={h} band={band} 超过 0.4% 屏高");
            }
        }
    }

    #[test]
    fn 下滑距离是条高按DPI缩放再加两像素且端点精确() {
        assert_eq!(slide_offset_px(80.0, 96.0, 0.0), 0.0);
        assert_eq!(slide_offset_px(80.0, 96.0, 1.0), 82.0);
        assert_eq!(slide_offset_px(80.0, 120.0, 1.0), 102.0);
        assert_eq!(slide_offset_px(80.0, 144.0, 1.0), 122.0);
        assert!((slide_offset_px(80.0, 96.0, 0.5) - 41.0).abs() < 1e-6);
        assert_eq!(slide_offset_px(80.0, 96.0, -2.0), 0.0);
        assert_eq!(slide_offset_px(80.0, 96.0, 3.0), 82.0);
    }

    #[test]
    fn 下滑弹簧视觉到位不超过三百毫秒且终态精确() {
        let mut p = 0.0f32;
        let mut v = 0.0f32;
        let mut elapsed = 0.0f32;
        let dt = 1.0 / 60.0;
        for _ in 0..30 {
            if p == 1.0 && v == 0.0 {
                break;
            }
            (p, v) = step_slide(p, v, 1.0, dt);
            elapsed += dt;
            assert!(p.is_finite() && v.is_finite());
            assert!((0.0..=1.0).contains(&p));
        }
        assert_eq!((p, v), (1.0, 0.0), "elapsed={elapsed}");
        assert!(elapsed <= 0.3 + 1e-6, "elapsed={elapsed}");
        assert!(elapsed >= 0.16, "不应一帧到点 elapsed={elapsed}");
        assert_eq!(slide_offset_px(80.0, 96.0, p), 82.0);
    }

    #[test]
    fn 下滑弹簧在六十与二百赫兹下视觉时长一致() {
        let settle = |hz: u32| {
            let dt = 1.0 / hz as f32;
            let (mut p, mut v, mut t) = (0.0f32, 0.0f32, 0.0f32);
            while !(p == 1.0 && v == 0.0) && t < 1.0 {
                (p, v) = step_slide(p, v, 1.0, dt);
                t += dt;
            }
            assert_eq!((p, v), (1.0, 0.0), "hz={hz}");
            t
        };
        let t60 = settle(60);
        let t200 = settle(200);
        // 60Hz 的吸附判定本身以 16.7ms 为一格：差距不应超过一个 60Hz 显示帧。
        assert!(
            (t60 - t200).abs() <= 1.0 / 60.0 + 1e-3,
            "60Hz {t60}s vs 200Hz {t200}s"
        );
    }

    #[test]
    fn 下滑途中反向_连续无瞬移并精确回到原位() {
        let mut p = 0.0f32;
        let mut v = 0.0f32;
        let dt = 1.0 / 120.0;
        for _ in 0..18 {
            (p, v) = step_slide(p, v, 1.0, dt);
        }
        assert!(p > 0.3 && p < 0.98, "反转测试起点应还在途中 p={p}");
        let before = p;
        let (mut p, mut v) = step_slide(p, v, 0.0, dt);
        // 临界阻尼带惯性：反转首帧先被减速，位移必须连续，不能瞬间跳回原位。
        assert!((p - before).abs() < 0.1, "反转首帧跳变 {before} -> {p}");
        let mut went_back = false;
        for _ in 0..90 {
            if p == 0.0 && v == 0.0 {
                break;
            }
            let prev = p;
            (p, v) = step_slide(p, v, 0.0, dt);
            if p < prev {
                went_back = true;
            }
            assert!((0.0..=1.0).contains(&p));
        }
        assert!(went_back, "弹簧应在惯性耗尽后反向回浮");
        assert_eq!((p, v), (0.0, 0.0));
        assert_eq!(slide_offset_px(80.0, 96.0, p), 0.0);
    }

    #[test]
    fn 档位目标_只有普通显示和自动唤出停在原位() {
        assert_eq!(slide_target(DockMode::Normal, false), 0.0);
        assert_eq!(slide_target(DockMode::Normal, true), 0.0);
        assert_eq!(slide_target(DockMode::AutoHide, false), 1.0);
        assert_eq!(slide_target(DockMode::AutoHide, true), 0.0);
        assert_eq!(slide_target(DockMode::Immersive, false), 1.0);
        assert_eq!(slide_target(DockMode::Immersive, true), 1.0);
    }

    #[test]
    fn 进入自动隐藏_鼠标不在底部或条上就先下潜() {
        let mut st = AutoHideState::default();
        let u = st.update(DockMode::AutoHide, DockSignals::default());
        assert_eq!(st.mode(), DockMode::AutoHide);
        assert!(!st.revealed());
        assert!(u.mode_changed());
        assert_eq!(slide_target(st.mode(), st.revealed()), 1.0);
    }

    #[test]
    fn 进入自动隐藏_鼠标已在底部热区或Dock上则保持原位的唤出态() {
        for sig in [
            DockSignals { hotzone: true, ..Default::default() },
            DockSignals { on_dock: true, ..Default::default() },
            DockSignals { dragging: true, ..Default::default() },
            DockSignals { overlay_open: true, ..Default::default() },
        ] {
            let mut st = AutoHideState::default();
            st.update(DockMode::AutoHide, sig);
            assert!(st.revealed(), "sig={sig:?}");
            assert_eq!(slide_target(st.mode(), st.revealed()), 0.0);
        }
    }

    #[test]
    fn 自动隐藏时_只有碰底热区能唤出_离开热区和Dock和面板拖拽才重新下潜() {
        let mut st = AutoHideState::default();
        st.update(DockMode::AutoHide, DockSignals::default());
        st.update(DockMode::AutoHide, DockSignals { on_dock: true, ..Default::default() });
        assert!(!st.revealed(), "隐藏时不能因条内悬停假象唤出");

        let u = st.update(DockMode::AutoHide, DockSignals { hotzone: true, ..Default::default() });
        assert!(st.revealed());
        assert!(u.previous_revealed != u.revealed);
        assert!(!u.mode_changed());

        let keeps = [
            DockSignals { hotzone: true, ..Default::default() },
            DockSignals { on_dock: true, ..Default::default() },
            DockSignals { dragging: true, ..Default::default() },
            DockSignals { overlay_open: true, ..Default::default() },
            DockSignals { on_dock: true, overlay_open: true, ..Default::default() },
        ];
        for sig in keeps {
            let u = st.update(DockMode::AutoHide, sig);
            assert!(st.revealed(), "应保持唤出 sig={sig:?}");
            assert!(!u.mode_changed());
            assert_eq!(u.previous_revealed, u.revealed);
        }

        let u = st.update(DockMode::AutoHide, DockSignals::default());
        assert!(!st.revealed());
        assert!(u.previous_revealed != u.revealed);
        assert_eq!(slide_target(st.mode(), st.revealed()), 1.0);
    }

    #[test]
    fn 还原到普通显示_自动唤出态立即清零且目标回原位() {
        for enter in [
            DockSignals::default(),
            DockSignals { hotzone: true, ..Default::default() },
            DockSignals { overlay_open: true, ..Default::default() },
        ] {
            let mut st = AutoHideState::default();
            st.update(DockMode::AutoHide, enter);
            let u = st.update(DockMode::Normal, DockSignals::default());
            assert_eq!(st.mode(), DockMode::Normal);
            assert!(!st.revealed());
            assert!(u.mode_changed());
            assert_eq!(slide_target(st.mode(), st.revealed()), 0.0);
        }
    }

    #[test]
    fn 沉浸让位清掉唤出态且保持隐藏_切到自动隐藏也不先浮回() {
        let mut st = AutoHideState::default();
        st.update(DockMode::AutoHide, DockSignals { on_dock: true, ..Default::default() });
        assert!(st.revealed());
        let u = st.update(DockMode::Immersive, DockSignals { hotzone: true, on_dock: true, ..Default::default() });
        assert_eq!(st.mode(), DockMode::Immersive);
        assert!(!st.revealed());
        assert!(u.mode_changed());
        for _ in 0..3 {
            let u = st.update(DockMode::Immersive, DockSignals { hotzone: true, on_dock: true, dragging: true, overlay_open: true });
            assert!(!st.revealed());
            assert_eq!(slide_target(st.mode(), st.revealed()), 1.0);
            assert!(!u.mode_changed());
        }
        let u = st.update(DockMode::AutoHide, DockSignals { hotzone: true, on_dock: true, ..Default::default() });
        assert_eq!(st.mode(), DockMode::AutoHide);
        assert!(!st.revealed(), "AutoHide ↔ Immersive 应直接保持隐藏");
        assert_eq!(slide_target(st.mode(), st.revealed()), 1.0);
        assert!(u.mode_changed());
    }

    #[test]
    fn 全屏结束回普通显示或自动隐藏按新档位处理() {
        let mut st = AutoHideState::default();
        st.update(DockMode::Immersive, DockSignals::default());
        let u = st.update(DockMode::Normal, DockSignals::default());
        assert_eq!(st.mode(), DockMode::Normal);
        assert!(!st.revealed());
        assert_eq!(slide_target(st.mode(), st.revealed()), 0.0);
        assert!(u.mode_changed());
        let u = st.update(DockMode::Normal, DockSignals::default());
        assert!(!u.mode_changed());
        assert_eq!(u.previous_revealed, u.revealed);
    }

    #[test]
    fn 壳层类名被排除且普通应用类名不受影响() {
        for c in [
            "Progman",
            "WorkerW",
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
            "Windows.UI.Core.CoreWindow",
            "MultitaskingViewFrame",
            "ForegroundStaging",
        ] {
            assert!(is_shell_class(c), "{c}");
        }
        for c in ["Chrome_WidgetWin_1", "Notepad", "UnityWndClass", "ApplicationFrameWindow"] {
            assert!(!is_shell_class(c), "{c}");
        }
    }
}
