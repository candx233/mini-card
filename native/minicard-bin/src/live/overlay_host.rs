//! 弹层窗口宿主的单点生命周期工具（通知 / 音频 / 网络 / 电量共用）。
//!
//! 各面板的业务状态机（音频滑条、Wi-Fi 密码页、通知 Motion…）差异很大，不强行合并；
//! 这里只收口真正相同的部分：
//! - 建窗参数与 `Gfx` 创建（出生即最终 rect、同一份 `BackdropMaterial`）；
//! - 整窗重建时的「旧 Gfx detach → 销毁旧 HWND → 换入新窗」顺序；
//! - 原地改尺寸的 `SetWindowPos + Gfx::resize`、跟随 Dock 的无尺寸搬窗；
//! - 弹入变换/开合动画起止的公共缓存与合成器写入。
//!
//! 材质参数统一由调用方传入 [`BackdropMaterial`]（模式、实际 σ DIP、霜白强度 m），
//! 新建/重建路径不得绕过这里另拼 `new_scaled_*`，也不得退回旧的固定 Lift 全亮。

use super::*;

/// 一扇弹层窗的创建参数：窗口样式由调用方决定（可激活面板不带 `WS_EX_NOACTIVATE`，
/// 通知面板保留它不抢键盘焦点），其余建窗流程完全一致。
pub(super) struct OverlayWindowSpec<'a> {
    pub(super) cls: PCWSTR,
    pub(super) hinst: windows::Win32::Foundation::HMODULE,
    pub(super) title: &'a str,
    pub(super) ex_style: WINDOW_EX_STYLE,
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) w: i32,
    pub(super) h: i32,
    pub(super) dpi_sys: f32,
    pub(super) radius_dip: f32,
    pub(super) material: BackdropMaterial,
}

/// 弹层窗标题 → 以 NUL 结尾的 UTF-16 缓冲。
pub(super) fn window_title_utf16(title: &str) -> Vec<u16> {
    title.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 按 `spec` 在最终矩形建窗并创建一份背板 Gfx（唯一建窗路径）。
///
/// 出生即在最终 rect（同通知面板建法）：先在 (0,0) 建窗再搬动/改尺寸，背板取样区域会
/// 错位、顶角留黑块（2026-12-16 实测：12×12 黑角）；整窗新建无此问题。
/// 创建失败返回 Err，调用方保留旧窗。
pub(super) fn create_overlay_window(spec: &OverlayWindowSpec<'_>) -> Result<(HWND, Gfx, f32)> {
    let title = window_title_utf16(spec.title);
    let w = spec.w.max(1);
    let h = spec.h.max(1);
    let hwnd = unsafe {
        CreateWindowExW(
            spec.ex_style,
            spec.cls,
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            spec.x,
            spec.y,
            w,
            h,
            None,
            None,
            Some(spec.hinst.into()),
            None,
        )?
    };
    let dpi = {
        let d = unsafe { GetDpiForWindow(hwnd) };
        if d == 0 {
            spec.dpi_sys as u32
        } else {
            d
        }
    } as f32;
    let gfx = match new_full_gfx(
        hwnd,
        w as u32,
        h as u32,
        dpi,
        spec.radius_dip,
        spec.material,
    ) {
        Ok(gfx) => gfx,
        Err(e) => {
            // Gfx 建失败时调用方保留旧窗；刚建出的新 HWND 没有任何引用，必须在这里销毁，
            // 否则每次重建失败都会留下一个隐藏孤儿窗口。
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return Err(e);
        }
    };
    Ok((hwnd, gfx, dpi))
}

/// 整窗重建的旧表面清理：先 `detach` 并 drop 旧 `Gfx`，再销毁旧 HWND。
///
/// 顺序不能反：同一 HWND 再建 WUC 目标会报 `WINDOW_ALREADY_COMPOSED`，而旧合成根在
/// 销毁窗口前必须先断开。调用方在**新窗创建成功后**才调用，创建失败时旧窗原样保留。
pub(super) fn retire_overlay_surface(gfx: &mut Option<Gfx>, old_hwnd: HWND) {
    if let Some(old) = gfx.take() {
        old.detach();
    }
    unsafe {
        let _ = DestroyWindow(old_hwnd);
    }
}

/// 原地几何更新的结果：是否搬了位置 / 是否改了尺寸（调用方据此写 trace 与同步缓存）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct OverlayGeometryUpdate {
    pub(super) moved: bool,
    pub(super) size_changed: bool,
}

/// 已建好的弹层窗原地搬到新矩形：`SetWindowPos` 改外框 → 尺寸真的变了才 `Gfx::resize`
/// （原地换交换链缓冲 / D2D 目标 / 合成 surface 与圆角裁剪）。不销毁 HWND、不重置动画/输入态。
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_overlay_geometry(
    hwnd: HWND,
    gfx: &mut Option<Gfx>,
    dpi: f32,
    rect: OverlayRect,
    cur_x: i32,
    cur_y: i32,
    cur_w: i32,
    cur_h: i32,
    log_name: &str,
) -> OverlayGeometryUpdate {
    let size_changed = rect.w != cur_w || rect.h != cur_h;
    let moved = rect.x != cur_x || rect.y != cur_y;
    if moved || size_changed {
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                None,
                rect.x,
                rect.y,
                rect.w,
                rect.h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    if size_changed {
        if let Some(g) = gfx.as_mut() {
            if let Err(e) = g.resize(rect.w.max(1) as u32, rect.h.max(1) as u32, dpi) {
                minicard_shell::mlog!("{log_name} Gfx::resize({}×{}) 失败: {e:?}", rect.w, rect.h);
            }
        }
    }
    OverlayGeometryUpdate {
        moved,
        size_changed,
    }
}

/// 弹层跟随 Dock 的公共搬窗步骤：只在目标 x/y 真的变化时才
/// `SetWindowPos(SWP_NOSIZE|SWP_NOZORDER|SWP_NOACTIVATE)`；返回是否移动。
pub(super) fn move_overlay_nosize(hwnd: HWND, rect: OverlayRect, cur_x: i32, cur_y: i32) -> bool {
    if rect.x == cur_x && rect.y == cur_y {
        return false;
    }
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            None,
            rect.x,
            rect.y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    true
}

/// 弹入变换写合成器的公共实现：中间帧容差跳过，终态精确复位恒等变换。
pub(super) fn sync_overlay_pop(
    gfx: &Option<Gfx>,
    anchor: (f32, f32),
    pop_last: &mut (f32, f32),
    scale: f32,
    alpha: f32,
) {
    let target = panel_pop_target(scale, alpha);
    if !panel_pop_should_apply(*pop_last, target) {
        return;
    }
    let Some(g) = gfx.as_ref() else { return };
    if target == (1.0, 1.0) {
        g.reset_pop_transform();
    } else {
        g.set_pop_transform(anchor, target.0, target.1);
    }
    *pop_last = target;
}

/// 弹层打开时的起点 `(进度, 起始透明度)`：
/// 隐藏 = 从 0 / `PANEL_OPEN_ALPHA0` 起播；收起途中反向 = 接当前进度/透明度（不回跳）；
/// 已静止打开 = (1, 1)（不重播）。必须在可能的整窗重建前读，重建换窗会丢动画态。
pub(super) fn panel_open_pose(
    was_visible: bool,
    anim: Option<&PanelAnim>,
    now: Instant,
) -> (f32, f32) {
    if !was_visible {
        (0.0, PANEL_OPEN_ALPHA0)
    } else {
        match anim {
            Some(a) => (panel_anim_progress(a, now), panel_alpha_now(a, now)),
            None => (1.0, 1.0),
        }
    }
}

/// 收起时归还打开前的焦点窗口：窗口已不存在（或已是自己）就不抢焦点。
pub(super) fn restore_previous_foreground(prev_fg: isize, own_hwnd: HWND) {
    unsafe {
        if prev_fg != 0 {
            let prev = HWND(prev_fg as *mut _);
            let alive = IsWindow(Some(prev)).as_bool();
            if alive && prev != own_hwnd {
                let _ = SetForegroundWindow(prev);
            }
        }
    }
}

/// 开合动画推进一拍的纯计算结果（合成器写入由面板按各自缓存落）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PanelAnimTick {
    pub(super) opening: bool,
    pub(super) done: bool,
    /// 玻璃起雾系数（0 = 清晰，1 = 目标 σ）
    pub(super) fog: f32,
    pub(super) scale: f32,
    pub(super) alpha: f32,
}

/// 开合动画推进一拍的公共步骤（通知面板另行驱动 `CardWin::panel_anim`，音频/网络/电量
/// 共用本函数）：首拍预跑一帧（第一帧就不是全透明）、按开/收方向算雾度与弹入变换、
/// 到点判定 `done`。只改 `anim.anchored/t0`，不改面板其他状态。
pub(super) fn step_panel_anim(anim: &mut Option<PanelAnim>, now: Instant) -> Option<PanelAnimTick> {
    let a = anim.as_mut()?;
    if !a.anchored {
        a.t0 = now
            .checked_sub(Duration::from_secs_f32(PANEL_PREROLL_S))
            .unwrap_or(now);
        a.anchored = true;
    }
    let opening = a.to >= 0.5;
    let u = (now.duration_since(a.t0).as_secs_f32() / a.secs.max(1e-4)).clamp(0.0, 1.0);
    let p = panel_anim_progress(a, now);
    // 玻璃起雾：开 = 时间正走（清晰→磨砂），收 = 反走（磨砂→清晰），与通知面板同曲线
    let fog = panel_fog_k(if opening { u } else { 1.0 - u });
    let done = if opening { p >= 0.999 } else { p <= 0.001 };
    let (scale, alpha) = panel_pop_at(a, now);
    Some(PanelAnimTick {
        opening,
        done,
        fog,
        scale,
        alpha,
    })
}

/// 把动画这一刻的雾度与当前霜白强度作为**一次**背板更新写进合成器。
///
/// 动画每一拍雾度都可能变；若同拍白纱档位也在补间，分开调 `set_backdrop_frost`
/// 与 `set_backdrop_sigma` 会连续重建两次 effect brush。这里统一走合并入口，
/// σ = 当前目标 blur × 动画雾度，m 取当前霜白强度；WucRoot 自己按 σ/m 容差判断
/// 是否真需要重建，静止值不重复重建。无 Gfx（重建间隙）仍推进缓存，下一帧补写。
pub(super) fn apply_panel_fog(
    gfx: &Option<Gfx>,
    fog_k: &mut f32,
    last_sigma: &mut f32,
    blur: f32,
    fog: f32,
    frost: f32,
) {
    let sigma = blur * fog;
    if let Some(g) = gfx.as_ref() {
        g.set_backdrop_sigma_and_frost(sigma, frost);
    }
    *fog_k = fog;
    *last_sigma = sigma;
}

/// 开合动画本拍要提交的雾度系数。展开到点判定是 p≥0.999，可能比 440ms 早一帧，
/// 此拍 `step.fog` 还差最后一点（200Hz 约0.9915）；到点帧直接把系数取精确1.0，
/// 让 `apply_panel_fog` 用一次合并提交把 σ 落到配置值，不再先写近似值再单独回写。
pub(super) fn panel_fog_for_update(opening: bool, done: bool, fog: f32) -> f32 {
    if opening && done {
        1.0
    } else {
        fog
    }
}

/// 通知面板本拍是否要写合并背板参数。
/// `was_animating` 必须取 `panel_anim_step` 清动画之前的快照：展开完成帧动画已清空，
/// 但这一拍仍须把 σ 从上一拍的 `blur×k` 回正到精确 `blur×1.0`。
pub(super) fn panel_backdrop_write_needed(
    animating: bool,
    was_animating: bool,
    deferred_from_tween: bool,
    material_moving: bool,
    fog_delta: f32,
) -> bool {
    (animating || was_animating || deferred_from_tween)
        && (material_moving || fog_delta.abs() > 0.002)
}

/// 通知面板的“刚完成”帧必须按动画弹层绕过 Dock 让帧/遮挡闸门：
/// `panel_anim_step` 已清空 `panel_anim`，但最终 σ=blur×1.0 的合并写还没提交。
/// 若完成帧被让帧跳过，下一拍 `was_animating` 已为 false，就没有机会回正了。
pub(super) fn panel_completion_bypasses_yield(
    panel: bool,
    was_animating: bool,
    anim_present: bool,
) -> bool {
    panel && was_animating && !anim_present
}

/// 音频/状态面板的内容层是否需要因材质调色板变化而重绘。
/// 打开可见或正在收起淡出（`anim.is_some()`）都要跟上新的 veil/墨色；隐藏静置不唤醒。
pub(super) fn panel_content_palette_dirty(
    palette_dirty: bool,
    open: bool,
    animating: bool,
) -> bool {
    palette_dirty && (open || animating)
}
