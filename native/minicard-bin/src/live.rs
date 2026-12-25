//! 真数据接线：一个进程、每张启用的卡片一个窗口，共用一份采样快照（下文 `card.html`/`dock.html` 均指 0.1.6 起已删除的旧 WebView 版页面，仅作历史口径对照）。
//!
//! 与 `main.rs` 的单窗探针模式分开：探针用写死数据、逐像素对照；这里用 `minicard-core`
//! 的真采样（与 Win32 壳同一份实现），窗口位置/尺寸/开关全部来自配置
//! （0.1.7 起是 `cards.toml` / `dock.toml` / `runtime.toml` 三个文件，见 `minicard_core::store`；
//! 本进程是这三个文件的**唯一写者**，壳改卡片/Dock 只能通过 `inbox/` 意图）。
//!
//! 资源口径：**TextEngine 共享一份**（系统字体引擎只建一次），**Gfx 每窗一份**
//! （D2D 设备上下文是窗口绑定的）。绘制层的笔刷/描边/位图缓存键都带上下文身份，
//! 所以共享 TextEngine 不会串。
//!
//! 子模块一览：
//! - `runtime`：`start`/`run` 主循环；
//! - `gfx`：Gfx 创建/重建与背板材质参数；
//! - `cards` / `draw` / `interact` / `window` / `timing`：卡片状态、整卡绘制、点击拖拽、窗口过程与显示节拍；
//! - `audio` / `aux_panel` / `notify_panel` / `anim` / `overlay` / `ticker` / `notify_service`：音频/网络/电量弹层、通知面板与 Dock 通知提醒；
//! - `dock`：Dock 窗口、交互状态、图标与重建；
//! - `ipc` / `util` / `pomo_state`：意图落盘、时间/坐标小工具、番茄钟持久化；
//! - `tests` / `gfx_tests`：原有单元测试与真窗回归测试。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::Graphics::Direct2D::D2D1_INTERPOLATION_MODE_LINEAR;
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::Graphics::Gdi::HBRUSH;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    keybd_event, GetCapture, GetKeyState, ReleaseCapture, SetCapture, SetFocus, KEYBD_EVENT_FLAGS,
    KEYEVENTF_KEYUP, VK_CONTROL, VK_MENU,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use minicard_cards::{
    calendar, clock, disks, lunar, music, net, notify as notify_card, perf, pomo, todo, weather,
};
use minicard_core::config::{self, CardKind, Config, TodoItem};
use minicard_core::data::{self, SharedSnap};
use minicard_core::glass;
use minicard_core::notify::{NotifyService, NotifySnapshot};
use minicard_core::{media, weather as wx};
use minicard_draw::color::Palette;
use minicard_draw::layout::TextSpec;
use minicard_draw::paint::{fill_round, set_color, stroke_round};
use minicard_draw::text::{draw_text, Mode as TextMode, TextEngine};
use minicard_shell::gfx::{BackdropMode, Gfx};

use crate::autohide;
use crate::display::{advance_deadline, DisplayTiming};
use crate::dock_overlay::{self, OverlayAnchor, OverlayPlace, OverlayRect, Work as OverlayWork};

mod anim;
mod audio;
mod aux_panel;
mod cards;
mod dock;
mod draw;
mod gfx;
mod interact;
mod ipc;
mod notify_panel;
mod notify_service;
mod overlay;
mod overlay_host;
mod pomo_state;
mod runtime;
mod runtime_state;
mod ticker;
mod timing;
mod util;
mod window;

use anim::*;
use audio::*;
use aux_panel::*;
use cards::*;
use dock::*;
use draw::*;
use gfx::*;
use interact::*;
use ipc::*;
use notify_panel::*;
use notify_service::*;
use overlay::*;
use overlay_host::*;
use pomo_state::*;
use runtime_state::*;
use ticker::*;
use timing::*;
use util::*;
use window::*;

// 对 main.rs / probe.rs / 测试保持原有公开入口不变。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub(crate) use anim::panel_pop_seq;
pub use cards::radius_of;
pub(crate) use notify_service::notify_icon_map;
pub use runtime::run;
pub(crate) use util::ss_factor;

/// 供 `main` 调用的入口：读 config、装字体、跑循环
pub fn start(
    font: &std::path::Path,
    blur: Option<f32>,
    topmost: bool,
    exit_after: Option<u64>,
) -> Result<()> {
    // P0 约定：绘制进程是 cards/dock/runtime 的唯一写者。
    // 先声明角色再迁移/建段 —— 顺序反过来，迁移会按 Standalone 把 settings/window 也写了。
    minicard_core::config::set_role(minicard_core::config::Role::Render);
    if let Err(e) = Config::ensure_migrated() {
        minicard_shell::mlog!("配置迁移失败（继续跑，读到什么用什么）: {e}");
    }
    // 启动时先把上一轮遗留的意图（壳投的卡片/Dock 改动）吃掉：进程重启后指纹不会变，
    // 光靠「指纹变了才吃」会让退出前投的意图一直躺着。
    let mut cfg = Config::load();
    match cfg.poll_inbox() {
        Ok(0) => {}
        Ok(n) => {
            minicard_shell::mlog!("启动：应用 {n} 条遗留意图");
            cfg = Config::load();
        }
        Err(e) => minicard_shell::mlog!("启动：遗留意图应用失败 {e}"),
    }
    // 内置回收站条目（2026-12-15）：Dock 常驻一个回收站，右键可直接清空。
    // 旧 dock.toml 没有它 → 由 dock.toml 的唯一写者（绘制进程）在这里补上并落盘；幂等，已有就不动。
    // 之后它就是普通条目（id/位置/字段都进差量意图），主界面预览、拖拽排序、宽度计算全部自动带上。
    if cfg.dock.ensure_recycle_bin() {
        match cfg.save() {
            Ok(()) => minicard_shell::mlog!(
                "dock：已补上常驻回收站条目（{} 项，id={}）",
                cfg.dock.items.len(),
                minicard_core::config::RECYCLE_BIN_ID
            ),
            Err(e) => minicard_shell::mlog!("dock：保存常驻回收站条目失败：{e}"),
        }
    }
    let _ = font; // 2026-11-19 全栈换系统字体，font 路径参数保留兼容但不再使用
                  // 系统字体集（雅黑）：自带系统回退、无缺字豆腐块。
    let te = Arc::new(TextEngine::from_system("Microsoft YaHei")?);
    // 强调色/压在强调色上的字色按 config；玻璃材质只认 effective_glass_profile() 的新档位。
    // 新档位与旧 glass_alpha/glass_blur 是两把尺，产品路径不得直接读旧字段。
    let profile = cfg.settings.effective_glass_profile();
    let thickness = profile.thickness as f32;
    let dark_glass = cfg.settings.theme != minicard_core::config::Theme::Light;
    let pal = Palette::new(thickness, false)
        .with_dark_text(!cfg.settings.text_light)
        .with_accent(cfg.settings.accent)
        .with_glass_dark(dark_glass);
    // 启动时 `--blur` 实参单位是实际高斯 σ（DIP）；壳按新档位换算后传入，
    // 探针/直接调用若显式给了合法 σ 也保持原义；省略该参数则必须用配置有效档位换算。
    let profile_sigma_dip = glass::blur_sigma_dip(profile.blur as f32);
    let start_sigma_dip = startup_sigma_dip(blur, profile);
    minicard_shell::mlog!(
        "live：强调色 rgb{:?} / 白纱 {:?}档（m={:.3}，纱 α={:.3}）/ 模糊 {:?}档（σ={:.3} DIP，启动 σ={:.3}）/ 玻璃深浅 {:?} / 文字{}",
        cfg.settings.accent,
        profile.thickness,
        glass::frost_strength(thickness),
        glass::light_veil_alpha(thickness, dark_glass),
        profile.blur,
        profile_sigma_dip,
        start_sigma_dip,
        cfg.settings.theme,
        if cfg.settings.text_light { "白字" } else { "深字" }
    );
    run(cfg, te, pal, start_sigma_dip, topmost, exit_after)
}

/// 选择 live 启动时交给合成器的实际 σ（DIP）。
///
/// 壳会显式传 `Some(blur_sigma_dip(profile.blur))`；直接运行 `--live` 不传或传非法值时
/// 回退配置有效档位，避免把历史无参默认 30 当成 σ=30 满档。显式合法σ保持原义，
/// 供探针/旧调用方使用；热载目标始终按配置档位重新换算。
pub(crate) fn startup_sigma_dip(cli_blur: Option<f32>, profile: glass::GlassProfile) -> f32 {
    cli_blur
        .filter(|s| s.is_finite() && *s >= 0.0)
        .unwrap_or_else(|| glass::blur_sigma_dip(profile.blur as f32))
}

#[cfg(test)]
mod tests;

/// 真窗口回归：纯函数测不出的两件事在这里验 ——
/// ① 磁盘卡换高度真的改了窗口物理尺寸、并换了一份能画的 Gfx；
/// ② 空态/异常态那张「整卡一行灰字」真的画出来了（灰度/居中都能查）。
///
/// 没有桌面 / D3D 时整条跳过（`eprintln!` 说明原因），不让 CI/无头环境红。
#[cfg(test)]
mod gfx_tests;
