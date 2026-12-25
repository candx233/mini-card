use super::*;

/// 当前玻璃材质：背板曲线模式 + 实际模糊 σ（DIP）+ 霜白强度 m（0.15–1.0）。
///
/// 所有 Gfx 新建/重建路径都只从这一份材质取参数，不再各自拼 `new_scaled_*` 后
/// 漏设模式/σ/霜白强度；创建后一次同步三项，避免多重建一次 brush。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct BackdropMaterial {
    pub(super) mode: BackdropMode,
    pub(super) sigma_dip: f32,
    pub(super) frost: f32,
}

impl BackdropMaterial {
    /// 按当前玻璃深浅、实际 σ（DIP）与霜白强度生成材质（Light=Lift；Dark/System=Darken）。
    pub(super) fn from_theme(
        theme: minicard_core::config::Theme,
        sigma_dip: f32,
        frost: f32,
    ) -> Self {
        Self {
            mode: glass_backdrop_mode(theme),
            sigma_dip,
            frost,
        }
    }
}

/// 全窗背板 Gfx 的唯一创建入口（卡片/通知/音频/状态弹层）。
pub(super) fn new_full_gfx(
    hwnd: HWND,
    w_px: u32,
    h_px: u32,
    dpi: f32,
    radius_dip: f32,
    material: BackdropMaterial,
) -> Result<Gfx> {
    let mut g = Gfx::new_scaled_mode(
        hwnd,
        w_px,
        h_px,
        dpi,
        radius_dip,
        ss_factor(),
        material.mode,
    )?;
    g.text_dx = 0.0;
    // σ 是实际 DIP；m 是霜白强度。同一拍一次落到合成器，模式由建窗参数给出。
    g.set_backdrop_sigma_and_frost(material.sigma_dip, material.frost);
    Ok(g)
}

/// Dock 预留窗 Gfx 的唯一创建入口：背板先不显示（`None`），创建后由调用方
/// `set_backdrop_dip` 补条区域；模式与 σ 与其他窗口同一份当前材质。
pub(super) fn new_dock_gfx(
    hwnd: HWND,
    w_px: u32,
    h_px: u32,
    dpi: f32,
    radius_dip: f32,
    material: BackdropMaterial,
) -> Result<Gfx> {
    let mut g = Gfx::new_scaled_with_backdrop_mode(
        hwnd,
        w_px,
        h_px,
        dpi,
        radius_dip,
        ss_factor(),
        None,
        material.mode,
    )?;
    g.text_dx = 0.0;
    g.set_backdrop_sigma_and_frost(material.sigma_dip, material.frost);
    Ok(g)
}

/// 按窗口几何造一份能画的 `Gfx`（建窗 / 绘制失败重建共用同一条路径，别各写一份）。
///
/// `Gfx` 的 swapchain、D2D 目标位图、layer 池都是按「窗口 + 这一份上下文」建的：
/// 绘制中途报错后 layer 深度可能停在半空、`BeginDraw` 也没有配对的 `EndDraw`，
/// 这份上下文不能再画，只能整份重造（见 `recover_card_gfx`）。
/// 调用前旧的那份必须已经 `detach()` 并 drop 干净（同一 HWND 再建 WUC 目标会撞车）。
pub(super) fn new_card_gfx(
    hwnd: HWND,
    w: f32,
    h: f32,
    dpi: f32,
    kind: CardKind,
    material: BackdropMaterial,
) -> Result<Gfx> {
    let w_px = (w * dpi / 96.0).round().max(1.0) as u32;
    let h_px = (h * dpi / 96.0).round().max(1.0) as u32;
    new_full_gfx(hwnd, w_px, h_px, dpi, radius_of(kind, w, h), material)
}

/// 单卡绘制失败的恢复：把画坏的 `Gfx`（layer 栈 / 未配对的 `BeginDraw`）整份丢掉，
/// 用 `new_card_gfx` 重造这一张，下一拍接着画；日志按卡限流（同码 1 次/秒）。
///
/// 以前帧循环里是 `draw_one(...)?`：任意一张卡报错都冒到 `run()` → 整个 minicard-bin 退出、
/// 主程序再拉起，用户看到所有卡一起消失/闪一下（0.1.6 P1-1）。完整 device-lost（整块
/// D3D 设备没了）的重建不在本版，这里只保证「一张卡不带走全部」。
pub(super) fn recover_card_gfx(
    win: &mut CardWin,
    err: &windows::core::Error,
    material: BackdropMaterial,
    now: Instant,
) {
    let code = err.code().0;
    let code_u = code as u32;
    // 连续失败次数 + 这次要不要打日志：同码 1 次/秒，换码/恢复后再失败立刻打
    let (n, log_it) = match win.draw_err {
        Some((c, t, n)) if c == code => (n + 1, now.duration_since(t) >= Duration::from_secs(1)),
        _ => (1, true),
    };
    win.draw_err = match win.draw_err {
        Some((_, t, _)) if !log_it => Some((code, t, n)),
        _ => Some((code, now, n)),
    };
    // 旧 Gfx 先 detach 再 drop：同一 HWND 再建 WUC 目标会报 WINDOW_ALREADY_COMPOSED
    // （layer 栈也随之丢弃，新 Gfx 的 depth 从 0 起）
    if let Some(old) = win.gfx.take() {
        old.detach();
    }
    let rebuilt = new_card_gfx(win.hwnd, win.w, win.h, win.dpi, win.kind, material);
    if log_it {
        let id = if win.id.is_empty() {
            "-"
        } else {
            win.id.as_str()
        };
        match &rebuilt {
            Ok(_) => minicard_shell::mlog!(
                "卡绘制失败（id {id} kind {:?}，错误 0x{code_u:08X}，第 {n} 次）：已重建该卡 Gfx，下一拍继续",
                win.kind
            ),
            Err(e) => minicard_shell::mlog!(
                "卡绘制失败（id {id} kind {:?}，错误 0x{code_u:08X}，第 {n} 次）：重建 Gfx 也失败（0x{:08X}），1s 后重试",
                win.kind,
                e.code().0 as u32
            ),
        }
    }
    win.gfx = rebuilt.ok();
}

/// 玻璃深浅 → 背板曲线模式（修订八起，全产品同一把尺）：
/// - 深玻璃（Dark/System）→ 限亮 `Darken`（白字保底）；
/// - 浅玻璃（白纱）→ 统一 `Lift` 上提。
///
/// 文字深浅**不参与**：材质只跟玻璃档走，否则切「文字颜色」时浅色底会整块换色
/// （修订六/七的 Frost/Lift 二分就是这么来的，用户实报两次）。
pub(super) fn glass_backdrop_mode(theme: minicard_core::config::Theme) -> BackdropMode {
    match theme {
        minicard_core::config::Theme::Light => BackdropMode::Lift,
        _ => BackdropMode::Darken,
    }
}
