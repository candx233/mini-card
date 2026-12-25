//! 托盘右键菜单（**原生自绘**，0.1.6 P0-5；A1 去 Tauri）。
//!
//! 与 Dock 右键菜单共用 `minicard-menu` 的窗口 / D2D 绘制 / 模态循环；这里只做托盘那一层：
//! 壳窗给的图标矩形（物理 px）→ 按任务栏所在边算锚点（上/下/左/右四向）→
//! 在**专用线程**里跑阻塞模态（不阻塞壳 UI 线程）→ `PostMessage(WM_APP_TRAY_PICK)` 回壳窗执行。
//!
//! 旧 WebView 版（已删除）的实现是 `tray_menu.rs` + `web/menu.html`（WebView2 窗口，0.1.5）；0.1.6 起运行时不再创建
//! 任何 WebView 窗口，菜单文字也统一走 v4 栅格（与卡片/Dock 同一条）。

use std::sync::atomic::{AtomicBool, Ordering};

use minicard_draw::color::Palette;
use minicard_draw::text::TextEngine;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;

use minicard_menu::{Anchor, Item, BOX_W};

/// 菜单项文案（顺序 = 返回下标 = 动作）。
pub const ITEMS: [&str; 2] = ["显示主窗口", "退出 Mini Card"];
/// 菜单盒与托盘图标之间的间隙（DIP，沿用旧 WebView 版（已删除）的 `web/menu.html` 的 `bottom: calc(100% + 8px)`）。
pub const GAP: f32 = 8.0;
/// 菜单项下标（壳窗 `WM_APP_TRAY_PICK` 的 wParam）。
pub const PICK_SHOW: usize = 0;
pub const PICK_QUIT: usize = 1;

/// 防重入：连点托盘只开一个菜单（模态循环在线程里跑，第二个点击直接忽略）。
static OPEN: AtomicBool = AtomicBool::new(false);

/// 托盘右键：弹出菜单。`rect` = `(x, y, w, h)` 物理 px（`Shell_NotifyIconGetRect` 的结果）；
/// `owner` = 壳隐藏窗（只作为 DPI/焦点归属的 owner，不参与阻塞消息循环）。
pub fn toggle(owner: HWND, rect: (i32, i32, i32, i32)) {
    if OPEN.swap(true, Ordering::SeqCst) {
        minicard_shell::mlog!("tray menu：已经在开着，忽略这次右键（连点不叠菜单）");
        return;
    }
    let owner_raw = owner as isize;
    // 阻塞模态循环**不能**跑在壳 UI 线程：起一个专用线程，窗口/Gfx/TextEngine 全在线程里建与释放。
    std::thread::spawn(move || {
        let pick = run_blocking(rect, owner_raw);
        OPEN.store(false, Ordering::SeqCst);
        let Some(idx) = pick else {
            return;
        };
        // 动作回 UI 线程：真正改窗口/退出都只发生在壳消息泵线程，线程安全靠 PostMessage。
        if unsafe {
            PostMessageW(
                owner_raw as HWND,
                crate::shell::WM_APP_TRAY_PICK,
                idx,
                0,
            )
        } == 0
        {
            minicard_shell::mlog!("tray menu：PostMessage(WM_APP_TRAY_PICK) 失败，动作丢弃");
        }
    });
}

/// 在菜单线程里跑一次模态：建 TextEngine / Palette → 算锚点 → 阻塞到选中/取消。
fn run_blocking(rect: (i32, i32, i32, i32), owner: isize) -> Option<usize> {
    // 菜单线程不是壳 UI 线程：DWrite/WIC 用 COM，必须自己初始化。短命工作线程，
    // 沿用旧实现不配对 CoUninitialize（有意吞掉 RPC_E_CHANGED_MODE）。
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
    }
    let te = TextEngine::from_system("Microsoft YaHei").ok()?;
    let cfg = minicard_core::config::Config::load();
    // 菜单与卡片/Dock 同一份有效材质：新刻度厚度档位 + 换算后的实际 σ（DIP）+ 霜白强度 m。
    let profile = cfg.settings.effective_glass_profile();
    let sigma_dip = minicard_core::glass::blur_sigma_dip(profile.blur as f32);
    let frost = minicard_core::glass::frost_strength(profile.thickness as f32);
    let pal = Palette::new(profile.thickness as f32, false)
        .with_dark_text(!cfg.settings.text_light)
        .with_accent(cfg.settings.accent)
        .with_glass_dark(cfg.settings.theme != minicard_core::config::Theme::Light);
    let items = menu_items();
    let icon = (
        rect.0 as f32,
        rect.1 as f32,
        rect.2 as f32,
        rect.3 as f32,
    );
    // 先以「图标顶」为探针点取该屏 DPI / 工作区，再算真正的锚点。
    let probe = Anchor {
        cx: (icon.0 + icon.2 / 2.0).round() as i32,
        bottom: icon.1.round() as i32,
    };
    let (dpi, work) = minicard_menu::dpi_and_work(probe, owner);
    let m = minicard_menu::Metrics::from_items(items.len(), dpi, BOX_W);
    let anchor = anchor_for(icon, dpi, work, m.w_px, m.h_px, m.margin_px);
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
        owner,
        sigma_dip,
        frost,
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

/// 图标矩形（物理 px）→ 锚点（物理 px；`cx` = 菜单盒水平中心，`bottom` = 菜单盒底边）。
///
/// 四向规则（任务栏所占边由图标中心和该屏**工作区**的位置判定）：
/// - 顶/底任务栏：图标在工作区横向范围内 → 默认向上贴着图标 `GAP`；上方放不下就落到下方 `GAP`；
/// - 左任务栏：图标中心在工作区左边之外 → 菜单弹到工作区左侧内沿（向右），纵向以图标为中心并夹在工作区；
/// - 右任务栏：图标中心在工作区右边之外 → 菜单弹到工作区右侧内沿（向左），纵向同样居中并夹紧。
///
/// 横向最终仍由 `minicard_menu::place` 夹进 `[work.left+margin, work.right-menu_w-margin]`；
/// 纵向在竖向任务栏分支这里先夹好，避免靠近底角的托盘图标把菜单顶出工作区底部。
pub fn anchor_for(
    icon: (f32, f32, f32, f32),
    dpi: f32,
    work: (i32, i32, i32, i32),
    menu_w_px: i32,
    menu_h_px: i32,
    margin_px: i32,
) -> Anchor {
    let (ix, iy, iw, ih) = icon;
    let s = if dpi.is_finite() && dpi > 0.0 {
        dpi / 96.0
    } else {
        1.0
    };
    let gap = (GAP * s).round() as i32;
    let cx = (ix + iw / 2.0).round() as i32;
    let cy = (iy + ih / 2.0).round() as i32;
    let (wl, wt, wr, wb) = work;
    let min_x = wl + margin_px;
    let max_x = (wr - menu_w_px - margin_px).max(min_x);
    let min_y = wt + margin_px;
    let max_y = (wb - menu_h_px - margin_px).max(min_y);

    if cx < wl {
        // 任务栏贴左：菜单从工作区左沿向右弹出，纵向中心对齐托盘图标。
        let x = (wl + gap).clamp(min_x, max_x);
        let y = (cy - menu_h_px / 2).clamp(min_y, max_y);
        return Anchor {
            cx: x + menu_w_px / 2,
            bottom: y + menu_h_px,
        };
    }
    if cx >= wr {
        // 任务栏贴右：菜单从工作区右沿向左弹出，纵向中心对齐托盘图标。
        let x = (wr - gap - menu_w_px).clamp(min_x, max_x);
        let y = (cy - menu_h_px / 2).clamp(min_y, max_y);
        return Anchor {
            cx: x + menu_w_px / 2,
            bottom: y + menu_h_px,
        };
    }

    // 顶/底任务栏：保持 0.1.6 的纵向规则与期望 cx。
    let above = iy.round() as i32 - gap;
    if above - menu_h_px >= wt + margin_px {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 1080p / 96 DPI / 任务栏在底部：菜单在图标上方 8px。
    #[test]
    fn 图标上方有地方就往上长() {
        let icon = (1800.0, 1040.0, 24.0, 24.0);
        let a = anchor_for(icon, 96.0, (0, 0, 1920, 1080), 140, 76, 8);
        assert_eq!(a.cx, 1812);
        assert_eq!(a.bottom, 1032);
    }

    /// 任务栏在顶部：上方放不下 → 菜单落到图标下方 8px（顶边 = 图标底边 + 8）。
    #[test]
    fn 上方放不下就落到图标下方() {
        let icon = (1800.0, 0.0, 24.0, 24.0);
        let a = anchor_for(icon, 96.0, (0, 0, 1920, 1080), 140, 76, 8);
        assert_eq!(a.cx, 1812);
        // 菜单底边 = 图标底 24 + 8 + 76 = 108 → 顶边 32 = 24 + 8
        assert_eq!(a.bottom, 108);
        assert_eq!(a.bottom - 76, 32);
    }

    /// 150%：GAP 与尺寸都按 dpi/96 换算（8 DIP = 12 物理）。
    #[test]
    fn 高缩放按_dpi_换算() {
        let icon = (2700.0, 1560.0, 36.0, 36.0);
        let a = anchor_for(icon, 144.0, (0, 0, 2880, 1620), 210, 114, 12);
        assert_eq!(a.cx, 2718);
        assert_eq!(a.bottom, 1548); // 1560 − 12
    }

    /// 左侧竖向任务栏：图标在 work.left 之外 → 菜单从工作区左沿向右 8px，纵向以图标为中心。
    #[test]
    fn 左侧任务栏向右弹出并纵向居中() {
        let icon = (0.0, 500.0, 24.0, 24.0);
        let work = (80, 0, 1840, 1040);
        let a = anchor_for(icon, 96.0, work, 140, 76, 8);
        let (x, y) = minicard_menu::place(a, 140, 76, work, 8);
        assert_eq!(x, 88); // work.left + gap
        assert_eq!(y, 474); // 图标中心 512 − 76/2
        assert_eq!(a.bottom, 550);
    }

    /// 右侧竖向任务栏：菜单从工作区右沿向左 8px，纵向居中；底角图标夹在工作区底边内。
    #[test]
    fn 右侧任务栏向左弹出并夹在底部工作区内() {
        let icon = (1896.0, 1000.0, 24.0, 24.0);
        let work = (0, 0, 1840, 1040);
        let a = anchor_for(icon, 96.0, work, 140, 76, 8);
        let (x, y) = minicard_menu::place(a, 140, 76, work, 8);
        assert_eq!(x, 1692); // work.right 1840 − gap 8 − menu_w 140
        assert_eq!(y, 956); // 1040 − margin 8 − menu_h 76（未越出工作区）
        assert!(x + 140 <= work.2 - 8);
        assert!(y + 76 <= work.3 - 8);
    }

    /// 竖向任务栏 150%：GAP 12 物理像素；菜单宽同按 DPI 放大。
    #[test]
    fn 左侧任务栏150百分比按dpi换算() {
        let icon = (0.0, 740.0, 36.0, 36.0);
        let work = (120, 0, 2880, 1620);
        let a = anchor_for(icon, 144.0, work, 210, 114, 12);
        let (x, y) = minicard_menu::place(a, 210, 114, work, 12);
        assert_eq!(x, 132); // 120 + gap 12
        assert_eq!(y, 701); // 758 − 57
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
