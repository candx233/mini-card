//! 托盘右键菜单（**原生自绘**，0.1.6 P0-5）。
//!
//! 与 Dock 右键菜单共用 `minicard-menu` 的窗口 / D2D 绘制 / 模态循环；这里只做托盘那一层：
//! 托盘事件给的图标矩形（物理 px）→ 算锚点（图标上方 8px，上方放不下落到下方）→
//! 在**专用线程**里跑阻塞模态（不能跑 Tauri 主线程）→ 选中项回主线程执行。
//!
//! 0.1.5 的实现是 `tray_menu.rs` + `web/menu.html`（WebView2 窗口）；0.1.6 起运行时不再创建
//! 任何 WebView 窗口，菜单文字也统一走 v4 栅格（与卡片/Dock 同一条）。

use std::sync::atomic::{AtomicBool, Ordering};

use minicard_draw::color::Palette;
use minicard_draw::text::TextEngine;
use tauri::{AppHandle, Position, Rect, Size};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};

use minicard_menu::{Anchor, Item, BOX_W};

/// 菜单项文案（顺序 = 返回下标 = 动作）。
pub const ITEMS: [&str; 2] = ["显示主窗口", "退出 Mini Card"];
/// 菜单盒与托盘图标之间的间隙（DIP，`web/menu.html` 的 `bottom: calc(100% + 8px)`）。
pub const GAP: f32 = 8.0;
/// 菜单项下标。
pub const PICK_SHOW: usize = 0;
pub const PICK_QUIT: usize = 1;

/// 防重入：连点托盘只开一个菜单（模态循环在线程里跑，第二个点击直接忽略）。
static OPEN: AtomicBool = AtomicBool::new(false);

/// 托盘右键：弹出菜单。`rect` = 托盘事件给的图标矩形（Windows 上恒为物理 px）。
pub fn toggle(app: &AppHandle, rect: Rect) {
    if OPEN.swap(true, Ordering::SeqCst) {
        minicard_shell::mlog!("tray menu：已经在开着，忽略这次右键（连点不叠菜单）");
        return;
    }
    let app = app.clone();
    // 阻塞模态循环**不能**跑在 Tauri 主线程：起一个专用线程，窗口/Gfx/TextEngine 全在线程里建与释放。
    std::thread::spawn(move || {
        let pick = run_blocking(rect);
        OPEN.store(false, Ordering::SeqCst);
        let Some(idx) = pick else {
            return;
        };
        // 动作回主线程：显示主窗要碰 Tauri 窗口管理，退出走 app.exit。
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || match idx {
            PICK_SHOW => crate::show_main(&handle),
            PICK_QUIT => handle.exit(0),
            _ => {}
        });
    });
}

/// 在菜单线程里跑一次模态：建 TextEngine / Palette → 算锚点 → 阻塞到选中/取消。
fn run_blocking(rect: Rect) -> Option<usize> {
    // 菜单线程不是 Tauri 的线程：DWrite/WIC 用 COM，必须自己初始化。
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let te = TextEngine::from_system("Microsoft YaHei").ok()?;
    let cfg = minicard_core::config::Config::load();
    // 菜单与卡片同口径：文字/玻璃深浅按 settings
    let pal = Palette::new(cfg.settings.glass_alpha as f32, false)
        .with_dark_text(!cfg.settings.text_light)
        .with_accent(cfg.settings.accent)
        .with_glass_dark(cfg.settings.theme != minicard_core::config::Theme::Light);
    let items = menu_items();
    let icon = rect_phys(rect);
    // 先以「图标顶」为探针点取该屏 DPI / 工作区，再算真正的锚点。
    let probe = Anchor {
        cx: (icon.0 + icon.2 / 2.0).round() as i32,
        bottom: icon.1.round() as i32,
    };
    let (dpi, work) = minicard_menu::dpi_and_work(probe, 0);
    let m = minicard_menu::Metrics::from_items(items.len(), dpi, BOX_W);
    let anchor = anchor_for(icon, dpi, work, m.h_px, m.margin_px);
    minicard_shell::mlog!(
        "tray menu：锚点 cx={} bottom={}（dpi {:.0}，work {:?}）→ {}×{} DIP",
        anchor.cx,
        anchor.bottom,
        dpi,
        work,
        m.w_dip.round(),
        m.h_dip.round()
    );
    minicard_menu::show_with_size(
        anchor,
        &items,
        &te,
        &pal,
        0,
        cfg.settings.glass_blur as f32,
        Some((m.w_dip, m.h_dip)),
    )
}

fn menu_items() -> Vec<Item> {
    vec![
        Item::new(ITEMS[PICK_SHOW]),
        Item {
            label: ITEMS[PICK_QUIT].into(),
            danger: true,
            disabled: false,
        },
    ]
}

/// 图标矩形（物理 px）→ 锚点（物理 px，菜单**盒底边**落在哪）。
///
/// 规则：默认图标上方 `GAP`；上方放不下（工作区顶边不够）→ 落到图标下方 `GAP`；
/// 水平中心 = 图标中心（横向夹紧由 `minicard_menu::place` 做）。
/// 单测盯这条：任务栏在底部/顶部两种情形。
pub fn anchor_for(
    icon: (f32, f32, f32, f32),
    dpi: f32,
    work: (i32, i32, i32, i32),
    menu_h_px: i32,
    margin_px: i32,
) -> Anchor {
    let (ix, iy, iw, ih) = icon;
    let s = if dpi.is_finite() && dpi > 0.0 { dpi / 96.0 } else { 1.0 };
    let gap = (GAP * s).round() as i32;
    let cx = (ix + iw / 2.0).round() as i32;
    let above = iy.round() as i32 - gap;
    if above - menu_h_px >= work.1 + margin_px {
        Anchor { cx, bottom: above }
    } else {
        // 上方放不下：菜单顶边贴图标底边 + GAP
        let below_bottom = (iy + ih).round() as i32 + gap + menu_h_px;
        Anchor {
            cx,
            bottom: below_bottom,
        }
    }
}

/// 托盘事件 rect → 物理 px `(x, y, w, h)`。
///
/// Windows 上 `Shell_NotifyIconGetRect` 恒给物理值（`docs/tray-menu-plan.md` 坑 #6）；
/// Logical 分支只是兜底。
fn rect_phys(rect: Rect) -> (f32, f32, f32, f32) {
    let (x, y) = match rect.position {
        Position::Physical(p) => (p.x as f32, p.y as f32),
        Position::Logical(p) => (p.x as f32, p.y as f32),
    };
    let (w, h) = match rect.size {
        Size::Physical(s) => (s.width as f32, s.height as f32),
        Size::Logical(s) => (s.width as f32, s.height as f32),
    };
    (x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1080p / 96 DPI / 任务栏在底部：菜单在图标上方 8px。
    #[test]
    fn 图标上方有地方就往上长() {
        let icon = (1800.0, 1040.0, 24.0, 24.0);
        let a = anchor_for(icon, 96.0, (0, 0, 1920, 1080), 76, 8);
        assert_eq!(a.cx, 1812);
        assert_eq!(a.bottom, 1032);
    }

    /// 任务栏在顶部：上方放不下 → 菜单落到图标下方 8px（顶边 = 图标底边 + 8）。
    #[test]
    fn 上方放不下就落到图标下方() {
        let icon = (1800.0, 0.0, 24.0, 24.0);
        let a = anchor_for(icon, 96.0, (0, 0, 1920, 1080), 76, 8);
        assert_eq!(a.cx, 1812);
        // 菜单底边 = 图标底 24 + 8 + 76 = 108 → 顶边 32 = 24 + 8
        assert_eq!(a.bottom, 108);
        assert_eq!(a.bottom - 76, 32);
    }

    /// 150%：GAP 与尺寸都按 dpi/96 换算（8 DIP = 12 物理）。
    #[test]
    fn 高缩放按_dpi_换算() {
        let icon = (2700.0, 1560.0, 36.0, 36.0);
        let a = anchor_for(icon, 144.0, (0, 0, 2880, 1620), 114, 12);
        assert_eq!(a.cx, 2718);
        assert_eq!(a.bottom, 1548); // 1560 − 12
    }

    /// 菜单项文案与旧版一致（发布说明/验收按这两条点）。
    #[test]
    fn 菜单项文案保持两条() {
        let items = menu_items();
        assert_eq!(items.len(), 2);
        assert_eq!(items[PICK_SHOW].label, "显示主窗口");
        assert_eq!(items[PICK_QUIT].label, "退出 Mini Card");
        assert!(!items[0].danger);
        assert!(items[1].danger);
    }
}
