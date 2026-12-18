//! Dock → 弹层的统一锚点几何（纯函数）。
//!
//! 四个弹层（通知 / 音频 / 网络 / 电量）只共用这一份定位口径：
//! * 锚点 = Dock **这一帧实际画出来的**槽中心（悬停展开、条宽变化、图标增删、位置/尺寸热载都体现在
//!   `Geo` 与原点里），不是静止态几何；
//! * 水平中线对齐槽中心，底边在条顶上方 `PANEL_GAP`；整窗夹回 Dock 所在显示器的工作区；
//! * 所有落盘位置/尺寸都是取整后的物理像素，弹入缩放锚点用窗内逻辑 DIP 表示，并夹进 `[6, w-6]`；
//! * 目标槽不存在或被禁用 → `None`（调用方据此收起对应弹层）。
//!
//! 本模块不碰窗口/焦点/绘制，便于对 96/120/144/192 DPI、工作区夹紧、悬停展开做纯单测。

use minicard_core::sysstatus::PowerState;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

/// 弹入缩放锚点距面板左右缘的夹取余量（逻辑 DIP）：留一点边，生长原点始终在窗内。
pub(crate) const ANCHOR_INSET: f32 = 6.0;

/// 统一锚点种类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OverlayAnchor {
    /// 铃铛槽（通知面板）
    Notify,
    /// Dock 系统状态区的音频格
    Audio,
    /// Dock 系统状态区的网络格（Wi‑Fi 页）
    Network,
    /// Dock 系统状态区的电量格
    Battery,
}

/// 工作区（物理像素，`(left, top, right, bottom)`）。
pub(crate) type Work = (i32, i32, i32, i32);

/// 一帧 Dock 上某个锚点的物理位置信息：跟随器每帧刷新它，面板改高度时也用它重算底边固定的矩形。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OverlayPlace {
    /// 槽中心（屏幕物理 px，未取整：悬停动画逐帧连续）
    pub slot_cx_px: f32,
    /// 条顶（屏幕物理 px，未取整）
    pub bar_top_px: f32,
    /// Dock 所在显示器工作区（物理 px）
    pub work: Work,
    /// 该显示器的 DPI（面板按这个密度出图）
    pub dpi: f32,
}

/// 弹层最终物理像素矩形 + 弹入缩放锚点。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OverlayRect {
    /// 窗口左上角物理 px
    pub x: i32,
    pub y: i32,
    /// 窗口物理宽高（= round(逻辑宽高 × dpi/96)）
    pub w: i32,
    pub h: i32,
    /// 弹入缩放锚点（窗内逻辑 DIP）：`(x 投影, 逻辑高)`
    pub anchor: (f32, f32),
}

/// 有效矩形的槽中心：disabled 的槽是 `None`，铃铛关闭时 `bell_rect` 是零矩形。
fn slot_center(slot: &D2D_RECT_F) -> Option<f32> {
    if !(slot.left.is_finite()
        && slot.right.is_finite()
        && slot.top.is_finite()
        && slot.bottom.is_finite())
    {
        return None;
    }
    if slot.right <= slot.left || slot.bottom <= slot.top {
        return None;
    }
    Some((slot.left + slot.right) / 2.0)
}

/// 从**当前帧**的 Dock 几何取锚点物理位置。
///
/// `dock_origin` = Dock 窗口左上角屏幕物理 px；`dock_dpi` = Dock 所在显示器 DPI；
/// `geo` = 该帧实际绘制用的布局（槽中心/条顶均为窗内逻辑 DIP）。
pub(crate) fn place_at(
    anchor: OverlayAnchor,
    dock_origin: (i32, i32),
    dock_dpi: f32,
    geo: &minicard_cards::dock::Geo,
    work: Work,
) -> Option<OverlayPlace> {
    if !dock_dpi.is_finite() || dock_dpi <= 0.0 {
        return None;
    }
    let s = dock_dpi / 96.0;
    let slot = match anchor {
        OverlayAnchor::Notify => slot_center(&geo.bell_rect)?,
        OverlayAnchor::Audio => slot_center(geo.audio_rect.as_ref()?)?,
        OverlayAnchor::Network => slot_center(geo.net_rect.as_ref()?)?,
        OverlayAnchor::Battery => slot_center(geo.bat_rect.as_ref()?)?,
    };
    let bar_top = if geo.bar.top.is_finite() {
        geo.bar.top
    } else {
        return None;
    };
    Some(OverlayPlace {
        slot_cx_px: dock_origin.0 as f32 + slot * s,
        bar_top_px: dock_origin.1 as f32 + bar_top * s,
        work,
        dpi: dock_dpi,
    })
}

impl OverlayPlace {
    /// 按当前逻辑尺寸（面板宽、当前显示高）算物理矩形：水平对齐槽中心并夹进工作区，
    /// 底边贴条顶 `PANEL_GAP`，上缘顶到工作区时夹在工作区顶。
    pub(crate) fn rect(&self, panel_w: f32, panel_h: f32) -> OverlayRect {
        rect_at(
            self.slot_cx_px,
            self.bar_top_px,
            self.dpi,
            panel_w,
            panel_h,
            self.work,
        )
    }
}

/// 纯几何核心（`OverlayPlace::rect` 的实现，单测可直接调）。
pub(crate) fn rect_at(
    slot_cx_px: f32,
    bar_top_px: f32,
    dpi: f32,
    panel_w: f32,
    panel_h: f32,
    work: Work,
) -> OverlayRect {
    let s = if dpi.is_finite() && dpi > 0.0 { dpi / 96.0 } else { 1.0 };
    let w = ((panel_w * s).round() as i32).max(1);
    let h = ((panel_h * s).round() as i32).max(1);
    let (wl, wt, wr, wb) = work;
    // 横向：中线对准槽中心 → 整窗夹进工作区（工作区比窗还窄时贴左缘）
    let max_x = (wr - w).max(wl);
    let want_x = slot_cx_px - w as f32 / 2.0;
    let x = (want_x.round() as i32).clamp(wl, max_x);
    // 纵向：底边 = 条顶 − PANEL_GAP（gap 取整物理像素）− 窗高；顶到工作区顶就夹住
    let gap_px = (minicard_cards::dock::PANEL_GAP * s).round() as i32;
    let max_y = (wb - h).max(wt);
    let bar_top_i = bar_top_px.round() as i32;
    let want_y = bar_top_i - gap_px - h;
    let y = want_y.clamp(wt, max_y);
    // 弹入缩放锚点：槽中心在窗内的投影（逻辑 DIP），夹进 [6, w−6]，y 恒为当前逻辑高
    let ax = ((slot_cx_px - x as f32) / s).clamp(ANCHOR_INSET, (panel_w - ANCHOR_INSET).max(ANCHOR_INSET));
    OverlayRect {
        x,
        y,
        w,
        h,
        anchor: (ax, panel_h),
    }
}

/// 一步到位的便捷入口：`(锚点, Dock 原点, Dock DPI, 当前帧 Geo, 工作区, 面板宽, 面板高)`。
#[allow(clippy::too_many_arguments)]
pub(crate) fn overlay_rect(
    anchor: OverlayAnchor,
    dock_origin: (i32, i32),
    dock_dpi: f32,
    geo: &minicard_cards::dock::Geo,
    work: Work,
    panel_w: f32,
    panel_h: f32,
) -> Option<OverlayRect> {
    place_at(anchor, dock_origin, dock_dpi, geo, work).map(|p| p.rect(panel_w, panel_h))
}

/// 只依赖配置的静止态输入（建窗/尚无绘制帧时的兜底）。返回 `(origin, dpi, tk, geo)`。
pub(crate) fn resting_frame(
    d: &minicard_core::config::Dock,
    power: &PowerState,
    dpi: f32,
) -> ((i32, i32), f32, minicard_cards::dock::Tokens, minicard_cards::dock::Geo) {
    use minicard_core::config::Dock;
    let tk = minicard_cards::dock::Tokens::dock_with_power(d, power);
    let geo = tk.geo(d, None, 0.0);
    let x = (d.cx - tk.w / 2.0).round() as i32;
    let y = (d.y + Dock::MARGIN - tk.top).round() as i32;
    ((x, y), dpi, tk, geo)
}

#[cfg(test)]
mod tests {
    use super::*;
    use minicard_cards::dock::{Geo, Tokens};
    use minicard_core::config::{Dock, DockItem};

    fn sample_dock() -> Dock {
        let mut d = Dock::default();
        d.size = 48;
        d.mag = 55;
        d.cx = 960.0;
        d.y = 975.0;
        d.notify = true;
        d.sys_audio = true;
        d.sys_network = true;
        d.sys_battery = true;
        d.items = (0..17)
            .map(|i| DockItem {
                name: format!("app{i}"),
                ..Default::default()
            })
            .collect();
        d
    }

    fn with_battery() -> PowerState {
        PowerState {
            has_battery: Some(true),
            ..Default::default()
        }
    }

    fn tokens_for(d: &Dock, power: &PowerState) -> Tokens {
        Tokens::dock_with_power(d, power)
    }

    fn origin_at(d: &Dock, tk: &Tokens, dpi: f32) -> (i32, i32) {
        let s = dpi / 96.0;
        (
            (d.cx * s - tk.w * s / 2.0).round() as i32,
            ((d.y + minicard_core::config::Dock::MARGIN) * s - tk.top * s).round() as i32,
        )
    }

    fn work_full_hd() -> Work {
        (0, 0, 1920, 1040)
    }

    /// 96/120/144/192 DPI × 四个锚点：矩形/底边/中线/锚点全部按物理像素落位。
    #[test]
    fn 四档dpi四类锚点的矩形贴槽且底边贴条顶() {
        let d = sample_dock();
        let power = with_battery();
        let tk = tokens_for(&d, &power);
        let geo_rest = tk.geo(&d, None, 0.0);
        let geo_hot = tk.geo(&d, None, 1.0);
        // 大工作区容纳 192 DPI 下按比例放大后的整条 Dock 与面板（避免触发夹紧，专测贴槽换算）
        let work = (0, 0, 3840, 2160);
        let panel_sizes = [
            (OverlayAnchor::Notify, 360.0f32, 460.0f32),
            (OverlayAnchor::Audio, 340.0, 300.0),
            (OverlayAnchor::Network, 340.0, 306.0),
            (OverlayAnchor::Battery, 300.0, 108.0),
        ];
        for dpi in [96.0f32, 120.0, 144.0, 192.0] {
            let s = dpi / 96.0;
            let origin = origin_at(&d, &tk, dpi);
            for (anchor, pw, ph) in panel_sizes {
                for geo in [&geo_rest, &geo_hot] {
                    let r = overlay_rect(anchor, origin, dpi, geo, work, pw, ph)
                        .unwrap_or_else(|| panic!("{anchor:?}@{dpi} 应有锚点"));
                    let (slot_l, slot_r, slot_t) = match anchor {
                        OverlayAnchor::Notify => (geo.bell_rect.left, geo.bell_rect.right, geo.bar.top),
                        OverlayAnchor::Audio => {
                            let q = geo.audio_rect.unwrap();
                            (q.left, q.right, geo.bar.top)
                        }
                        OverlayAnchor::Network => {
                            let q = geo.net_rect.unwrap();
                            (q.left, q.right, geo.bar.top)
                        }
                        OverlayAnchor::Battery => {
                            let q = geo.bat_rect.unwrap();
                            (q.left, q.right, geo.bar.top)
                        }
                    };
                    let center_px = origin.0 as f32 + (slot_l + slot_r) / 2.0 * s;
                    let bar_top_px = origin.1 as f32 + slot_t * s;
                    assert_eq!(r.w, (pw * s).round() as i32, "{anchor:?}@{dpi} 宽");
                    assert_eq!(r.h, (ph * s).round() as i32, "{anchor:?}@{dpi} 高");
                    // 中线对齐槽中心（取整误差 ≤ 0.5 物理 px）
                    let got_center = r.x as f32 + r.w as f32 / 2.0;
                    assert!(
                        (got_center - center_px).abs() <= 0.5 + 1e-4,
                        "{anchor:?}@{dpi}: 中线 {got_center} 偏离槽中心 {center_px}"
                    );
                    // 底边 = 条顶 − gap（取整物理 px）
                    let gap_px = (minicard_cards::dock::PANEL_GAP * s).round() as i32;
                    assert_eq!(
                        r.y + r.h,
                        bar_top_px.round() as i32 - gap_px,
                        "{anchor:?}@{dpi}: 底边没贴条顶"
                    );
                    // 弹入锚点投影回槽中心（未夹紧时）且恒在窗内，y=逻辑高
                    assert_eq!(r.anchor.1, ph);
                    assert!(r.anchor.0 >= 6.0 && r.anchor.0 <= pw - 6.0);
                    let projected = r.x as f32 + r.anchor.0 * s;
                    assert!(
                        (projected - center_px).abs() <= 0.5 + 1e-4
                            || (projected - (r.x as f32 + 6.0 * s)).abs() <= 0.5
                            || (projected - (r.x as f32 + (pw - 6.0) * s)).abs() <= 0.5,
                        "{anchor:?}@{dpi}: 投影 {projected} 与槽中心 {center_px} / 夹边不符"
                    );
                }
            }
        }
    }

    /// Dock 居中 / 靠左 / 靠右三种落位：整窗始终夹进工作区；未触边时中线对齐真实槽中心，
    /// 触边被夹时弹入锚点仍投影回真实按钮中线（并夹在窗内 `[6, w−6]`）。
    #[test]
    fn 居中贴左贴右三种位置都整窗夹进工作区() {
        let power = with_battery();
        let (pw, ph) = (360.0f32, 460.0f32);
        let tk = tokens_for(&sample_dock(), &power);
        let geo = tk.geo(&sample_dock(), None, 0.0);
        // (屏幕工作区, 该屏的 Dock 窗原点)：中屏居中、屏左靠边、屏右边带（Dock 右缘贴工作区右缘）
        let dock_w = tk.w.round() as i32;
        let cases = [
            ((0, 0, 1920, 1040), ((1920 - dock_w) / 2, 850)),
            ((-1920, 0, 0, 1040), (-1920, 850)),
            ((0, 0, 1400, 1040), (900, 850)), // Dock 本身大部分在工作区右侧之外 → 面板必须整窗夹回
        ];
        for (work, origin) in cases {
            let place = place_at(OverlayAnchor::Notify, origin, 96.0, &geo, work)
                .expect("铃铛槽应可投放");
            let r = place.rect(pw, ph);
            assert!(
                r.x >= work.0 && r.x + r.w <= work.2,
                "work={work:?} origin={origin:?}: 面板横向越界 x={} w={}",
                r.x,
                r.w
            );
            assert!(
                r.y >= work.1 && r.y + r.h <= work.3,
                "work={work:?}: 面板纵向越界 y={} h={}",
                r.y,
                r.h
            );
            let bell_px = origin.0 as f32 + geo.bell_cx;
            let center = r.x as f32 + r.w as f32 / 2.0;
            let clamped = r.x == work.0 || r.x + r.w == work.2;
            if !clamped {
                assert!(
                    (center - bell_px).abs() <= 0.5 + 1e-4,
                    "未触边时面板中线 {center} 应等于铃铛中线 {bell_px}"
                );
                assert!((r.anchor.0 - pw / 2.0).abs() < 1e-4, "未触边时锚点=底边正中");
            } else {
                // 被夹：锚点仍投影回真实按钮中线（只夹到窗内 [6, w−6]），不留在未夹时的位置
                let projected = r.x as f32 + r.anchor.0;
                let want = bell_px.clamp(r.x as f32 + 6.0, r.x as f32 + pw - 6.0);
                assert!(
                    (projected - want).abs() < 0.01,
                    "被夹时投影 {projected} 应回到按钮中线夹位 {want}（铃铛 px={bell_px}）"
                );
                assert!(r.anchor.0 >= 6.0 && r.anchor.0 <= pw - 6.0);
            }
            // 贴左/贴右的极端情况直接验整窗夹紧（工作区任意位置都成立）
            let right = rect_at(work.2 as f32 + 500.0, 400.0, 96.0, pw, ph, work);
            assert_eq!(right.x, work.2 - pw as i32);
            assert_eq!(right.anchor.0, pw - 6.0, "槽中心在窗右侧之外 → 锚点夹到右缘 −6");
            let left = rect_at(work.0 as f32 - 500.0, 400.0, 96.0, pw, ph, work);
            assert_eq!(left.x, work.0);
            assert_eq!(left.anchor.0, 6.0, "槽中心在窗左侧之外 → 锚点夹到左缘 +6");
        }
        let _ = tk.w;
    }

    /// 悬停展开把铃铛/状态格向右推：跟随用的是「当前帧 Geo」，不是静止态几何。
    #[test]
    fn 悬停展开时锚点跟着右移的槽走() {
        let d = sample_dock();
        let power = with_battery();
        let tk = tokens_for(&d, &power);
        let work = (0, 0, 3840, 2160);
        let origin = origin_at(&d, &tk, 120.0);
        let rest = tk.geo(&d, None, 0.0);
        let hot = tk.geo(&d, None, 1.0);
        assert!(hot.bell_cx > rest.bell_cx + 1.0, "展开应把铃铛向右推");
        for anchor in [OverlayAnchor::Notify, OverlayAnchor::Audio, OverlayAnchor::Network, OverlayAnchor::Battery] {
            let a = overlay_rect(anchor, origin, 120.0, &rest, work, 340.0, 244.0).unwrap();
            let b = overlay_rect(anchor, origin, 120.0, &hot, work, 340.0, 244.0).unwrap();
            assert!(b.x > a.x, "{anchor:?}: 悬停展开后应右移（静止 {} / 展开 {}）", a.x, b.x);
            assert_eq!(b.anchor.1, 244.0);
        }
        // 指针压在铃铛/状态格上时 live 用 px=None 抑制图标放大、但 ease 仍展开：两种几何都要能算
        let mid = tk.geo(&d, None, 0.5);
        let a = overlay_rect(OverlayAnchor::Audio, origin, 120.0, &rest, work, 340.0, 300.0).unwrap();
        let b = overlay_rect(OverlayAnchor::Audio, origin, 120.0, &mid, work, 340.0, 300.0).unwrap();
        assert!(b.x > a.x && b.x < overlay_rect(OverlayAnchor::Audio, origin, 120.0, &hot, work, 340.0, 300.0).unwrap().x);
    }

    /// 顶到工作区上沿/左右边时整窗夹紧，不飞出屏；工作区比窗还小时贴左上。
    #[test]
    fn 工作区越界时整窗夹紧() {
        let work = (0, 0, 800, 600);
        // 槽在右边：夹到右缘
        let r = rect_at(780.0, 590.0, 96.0, 340.0, 300.0, work);
        assert_eq!(r.x, 800 - 340);
        // 条顶 590 → 底边 = 590 − gap 12 = 578，顶边 = 578 − 300 = 278（仍在工作区内，未触上沿）
        assert_eq!(r.y + r.h, 590 - 12);
        assert_eq!(r.y, 278);
        assert!(r.x >= 0 && r.x + r.w <= 800 && r.y >= 0 && r.y + r.h <= 600);
        // 槽在左外侧：夹到左缘
        let r = rect_at(-50.0, 590.0, 96.0, 340.0, 300.0, work);
        assert_eq!(r.x, 0);
        // 条顶靠上：窗口高 300 > 条顶 120 → 上缘被顶到工作区顶，不越出
        let r = rect_at(400.0, 120.0, 96.0, 340.0, 300.0, work);
        assert_eq!(r.y, work.1);
        assert!(r.y + r.h <= work.3);
        // 多屏负原点：用全局坐标工作区，中线仍对齐
        let neg = (-1920, 0, 0, 1040);
        let r = rect_at(-960.0, 1000.0, 120.0, 340.0, 300.0, neg);
        assert!(r.x >= -1920 && r.x + r.w <= 0 && r.y >= 0 && r.y + r.h <= 1040);
        assert!((r.x as f32 + r.w as f32 / 2.0 - (-960.0)).abs() <= 0.5 + 1e-4);
        // 工作区比窗还小：贴左上，不 panic、不产生大于下限的负区间
        let tiny = (100, 100, 200, 200);
        let r = rect_at(150.0, 190.0, 96.0, 340.0, 300.0, tiny);
        assert_eq!((r.x, r.y), (100, 100));
        assert!(r.anchor.0 >= 6.0 && r.anchor.0 <= 340.0 - 6.0);
    }

    /// 目标槽不存在/被禁用 → None（调用方据此只收起对应弹层）。
    #[test]
    fn 槽缺失或被禁用时返回none() {
        let work = work_full_hd();
        let mut d = sample_dock();
        d.notify = false;
        d.sys_audio = false;
        d.sys_network = false;
        d.sys_battery = true;
        let power = with_battery();
        let tk = tokens_for(&d, &power);
        let geo = tk.geo(&d, None, 0.0);
        assert!(geo.audio_rect.is_none() && geo.net_rect.is_none());
        assert!(geo.bat_rect.is_some(), "电量仍有电池 → 槽存在");
        let origin = origin_at(&d, &tk, 96.0);
        assert!(overlay_rect(OverlayAnchor::Notify, origin, 96.0, &geo, work, 360.0, 460.0).is_none());
        assert!(overlay_rect(OverlayAnchor::Audio, origin, 96.0, &geo, work, 340.0, 300.0).is_none());
        assert!(overlay_rect(OverlayAnchor::Network, origin, 96.0, &geo, work, 340.0, 306.0).is_none());
        assert!(overlay_rect(OverlayAnchor::Battery, origin, 96.0, &geo, work, 300.0, 108.0).is_some());
        // 无电池（未知/确认无电池）：电量槽不出现
        for p in [
            PowerState::default(),
            PowerState { has_battery: Some(false), ..Default::default() },
        ] {
            let tk2 = tokens_for(&d, &p);
            let geo2 = tk2.geo(&d, None, 0.0);
            assert!(geo2.bat_rect.is_none());
            assert!(overlay_rect(OverlayAnchor::Battery, origin, 96.0, &geo2, work, 300.0, 108.0).is_none());
        }
        // 只有音频开：其余三个仍在 None，音频可用
        let mut d2 = sample_dock();
        d2.notify = false;
        d2.sys_network = false;
        d2.sys_battery = false;
        let tk3 = tokens_for(&d2, &power);
        let geo3 = tk3.geo(&d2, None, 0.0);
        assert!(overlay_rect(OverlayAnchor::Audio, origin, 96.0, &geo3, work, 340.0, 300.0).is_some());
        assert!(overlay_rect(OverlayAnchor::Notify, origin, 96.0, &geo3, work, 360.0, 460.0).is_none());
        // 非法 DPI 同样拒绝
        assert!(place_at(OverlayAnchor::Audio, origin, 0.0, &geo3, work).is_none());
        assert!(place_at(OverlayAnchor::Audio, origin, f32::NAN, &geo3, work).is_none());
    }

    /// 四档状态格/铃铛的矩形互不重叠，且都在条内：保证按槽中心算出的锚点不会互相串。
    #[test]
    fn 右端各槽矩形互不重叠且锚点中心各自独立() {
        let d = sample_dock();
        let power = with_battery();
        let tk = tokens_for(&d, &power);
        let geo: Geo = tk.geo(&d, None, 0.0);
        let slots = [
            geo.audio_rect.unwrap(),
            geo.net_rect.unwrap(),
            geo.bat_rect.unwrap(),
            geo.bell_rect,
        ];
        for w in slots.windows(2) {
            assert!(w[0].right <= w[1].left, "状态槽应按音频→网络→电量→铃铛排列且不重叠");
        }
        for r in slots {
            assert!(r.left >= geo.bar.left && r.right <= geo.bar.right);
            assert!(r.top >= geo.bar.top && r.bottom <= geo.bar.bottom);
        }
    }

    /// 面板改高度时用同一个 OverlayPlace 重算：底边恒不动，水平位置与锚点 x 不漂。
    #[test]
    fn 同一锚点改面板高度底边不动() {
        let d = sample_dock();
        let power = with_battery();
        let tk = tokens_for(&d, &power);
        let geo = tk.geo(&d, None, 0.0);
        let origin = origin_at(&d, &tk, 144.0);
        let place = place_at(OverlayAnchor::Audio, origin, 144.0, &geo, work_full_hd()).unwrap();
        let a = place.rect(340.0, 136.0);
        let b = place.rect(340.0, 244.0);
        let c = place.rect(340.0, 190.25);
        assert_eq!(a.x, b.x);
        assert_eq!(a.x, c.x);
        assert_eq!(a.y + a.h, b.y + b.h);
        assert_eq!(a.y + a.h, c.y + c.h);
        assert_eq!(a.anchor.0, b.anchor.0);
        assert_eq!(a.anchor.0, c.anchor.0);
        assert_eq!(a.anchor.1, 136.0);
        assert_eq!(b.anchor.1, 244.0);
        assert_eq!(c.anchor.1, 190.25);
        assert!(b.y < a.y, "变高 → 顶边上移、底边不动");
    }

    #[test]
    fn 静止兜底帧与显式构造同源() {
        let d = sample_dock();
        let power = with_battery();
        let ((x, y), dpi, tk, geo) = resting_frame(&d, &power, 120.0);
        let explicit = tokens_for(&d, &power);
        let eg = explicit.geo(&d, None, 0.0);
        assert_eq!(tk.w, explicit.w);
        assert_eq!(tk.bar_w0, explicit.bar_w0);
        assert_eq!(geo.bell_cx, eg.bell_cx);
        // 兜底原点与 live 建窗同口径：round(cx − w/2), round(y + MARGIN − top)；大工作区不触发夹紧
        assert_eq!(x, (d.cx - tk.w / 2.0).round() as i32);
        assert_eq!(y, (d.y + minicard_core::config::Dock::MARGIN - tk.top).round() as i32);
        let work = (0, 0, 3840, 2160);
        let r = overlay_rect(OverlayAnchor::Audio, (x, y), dpi, &geo, work, 340.0, 300.0).unwrap();
        // 槽物理中心 = Dock 原点 + 槽逻辑中心 × dpi/96；面板中线对齐它
        let slot_px = x as f32 + geo.audio_cx * (dpi / 96.0);
        assert!((r.x as f32 + r.w as f32 / 2.0 - slot_px).abs() <= 0.5 + 1e-4);
        assert_eq!((r.w, r.h), ((340.0 * dpi / 96.0).round() as i32, (300.0 * dpi / 96.0).round() as i32));
        // 与显式 rect_at 逐项一致（同一 DPI 口径）
        let bar_top_px = y as f32 + geo.bar.top * (dpi / 96.0);
        let r2 = rect_at(slot_px, bar_top_px, dpi, 340.0, 300.0, work);
        assert_eq!((r.x, r.y, r.w, r.h), (r2.x, r2.y, r2.w, r2.h));
    }
}
