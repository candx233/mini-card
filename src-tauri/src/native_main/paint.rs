use std::time::Instant;

use minicard_mainui::desk::{self, Anim};
use minicard_mainui::Page;
use minicard_shell::gfx::BackdropMode;
use windows::Win32::UI::WindowsAndMessaging::{
    IsZoomed, KillTimer, PostMessageW, SetTimer, WM_PAINT,
};

use super::*;

/// `MC_PAINT_LOG` 只用于 debug 取证；release 完全忽略该环境变量。
fn paint_log_enabled() -> bool {
    #[cfg(debug_assertions)]
    {
        std::env::var_os("MC_PAINT_LOG").is_some()
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

/// 切页过渡：0.18s 内同时做「新页淡入 + 6px 上移」和「侧栏选中块滑动」。
pub(super) struct PageAnim {
    t0: Instant,
    from: f32,
    to: f32,
}

const PAGE_ANIM_SECS: f32 = 0.18;
pub(super) const PAGE_TIMER: usize = 3;
const SCROLLBAR_HOT_SECS: f32 = 0.8;

fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

impl NativeMain {
    pub(super) fn current_page_dy(&self) -> f32 {
        match &self.anim {
            Some(a) => {
                let t = a.t0.elapsed().as_secs_f32() / PAGE_ANIM_SECS;
                if t >= 1.0 {
                    0.0
                } else {
                    6.0 * (1.0 - ease_out(t))
                }
            }
            None => 0.0,
        }
    }

    pub(super) fn paint(&mut self) -> windows::core::Result<()> {
        self.sync_app_dialog_view();
        let paint_t0 = Instant::now();
        // 主窗背板（WUC 合成根）= 预览区里的「当前背景」：模糊档位先换算为实际 σ（DIP），
        // 霜白强度由厚度档位换算成 m；与桌面卡/Dock/菜单同源。滑条一变，预览区背景立刻跟手。
        let sigma = minicard_core::glass::blur_sigma_dip(self.state.glass_blur as f32);
        let frost = minicard_core::glass::frost_strength(self.state.glass_thickness as f32);
        let sigma_changed = (self.backdrop_sigma.get() - sigma).abs() > 0.01;
        let frost_changed = (self.backdrop_frost.get() - frost).abs() > 1e-4;
        if sigma_changed || frost_changed {
            // 同一拍 σ 与 m 都变了只重建一次 brush；若只变一项，另一项保持当前值。
            self.gfx.set_backdrop_sigma_and_frost(sigma, frost);
            self.backdrop_sigma.set(sigma);
            self.backdrop_frost.set(frost);
        }
        // 预览洞背板曲线与桌面卡/Dock 同一把尺：材质只跟玻璃深浅走（修订八），
        // 深玻璃=限亮；浅玻璃=按当前 m 的 Lift。文字深浅只换墨色，不换材料。
        let want_mode = if self.state.theme_dark {
            BackdropMode::Darken
        } else {
            BackdropMode::Lift
        };
        if self.gfx.backdrop_mode() != want_mode {
            self.gfx.set_backdrop_mode(want_mode);
        }
        let (page, nav) = if let Some(a) = &self.anim {
            let t = a.t0.elapsed().as_secs_f32() / PAGE_ANIM_SECS;
            if t >= 1.0 {
                (1.0, a.to)
            } else {
                let e = ease_out(t);
                (e, a.from + (a.to - a.from) * e)
            }
        } else {
            (1.0, self.state.page.nav_index() as f32)
        };
        let scroll_hot = self
            .last_scroll
            .is_some_and(|t| t.elapsed().as_secs_f32() < SCROLLBAR_HOT_SECS)
            || self.is_scroll_strip(self.mouse.0, self.mouse.1);
        // Gate 7：绘制前对齐主界面预览液态表面（Desk 卡堆 / Dock 预览条）。不满足条件/回退时
        // 预览仍走下方原经典 WUC 透底路径；成功铺上的预览表由 draw_preview_liquid 逐卡置位。
        self.preview_liquid_sync();
        self.gfx.begin()?;
        // 整窗 18px 圆角：透明窗没有 DWM 圆角可借，四角由整窗几何遮罩裁出来
        // （最大化时 WM_SIZE 会把半径设成 0，见 `set_radius`）。
        self.gfx.push_clip()?;
        self.hits.clear();
        let paint_res = desk::paint_body(
            &self.gfx,
            &self.te,
            &self.state,
            &self.preview,
            &mut self.hits,
            Anim {
                page,
                nav,
                scroll_hot,
                maxed: unsafe { IsZoomed(self.hwnd).as_bool() },
            },
        );
        // 内容画到一半失败时，layer 栈可能还有没弹的层：先清回本帧开始时的深度，
        // 再 end()。否则一次失败会让 layer 计数永久抬高、之后每帧多堆一层。
        if paint_res.is_ok() {
            self.gfx.pop_clip();
        } else {
            self.gfx.reset_layers();
        }
        // begin() 成功后无论绘制成败都要 end()：否则 swapchain 停在 BeginDraw 里，之后每帧都黑。
        let end_res = self.gfx.end();
        self.preview_liquid_after_paint();
        self.update_preview_timer();
        paint_res?;
        end_res?;
        // 绘制变换与命中变换共用同一显示偏移；滚动/补间后指针即使没动也要按新命中重算
        // hover。变了就再请求一帧把新 hover/补间画出来，不能高亮留在旧行。
        let now_hover = self.hits.hit_at(self.mouse.0, self.mouse.1);
        if now_hover != self.hover {
            self.hover = now_hover;
            self.state.hover = now_hover;
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_PAINT, WPARAM(0), LPARAM(0));
            }
        }
        self.frame_count += 1;
        if self.frame_count <= 8 || paint_log_enabled() {
            log(&format!(
                "paint #{} {:.2} ms（{}{}）",
                self.frame_count,
                paint_t0.elapsed().as_secs_f64() * 1000.0,
                "DW",
                if self.gfx.scale > 1.5 { " 2×" } else { " 1×" }
            ));
        }
        if self
            .anim
            .as_ref()
            .is_some_and(|a| a.t0.elapsed().as_secs_f32() >= PAGE_ANIM_SECS)
        {
            self.anim = None;
        }
        // 切页 + 页面内补间（hover/开关/选中块）共用这一个 15ms timer；没有动画就立刻停。
        let need_timer = self.anim.is_some() || desk::anim_active();

        unsafe {
            if need_timer && !self.ui_anim_timer_on {
                let _ = SetTimer(Some(self.hwnd), PAGE_TIMER, 15, None);
                self.ui_anim_timer_on = true;
            } else if !need_timer && self.ui_anim_timer_on {
                let _ = KillTimer(Some(self.hwnd), PAGE_TIMER);
                self.ui_anim_timer_on = false;
            }
        }
        Ok(())
    }

    /// 切页（带动画）；同页重复点击不重播。导航、托盘切页都走这里。
    pub(super) fn go_page(&mut self, page: Page) {
        if self.state.page == page {
            return;
        }
        let from = self.state.page.nav_index() as f32;
        self.state.page = page;
        let to = page.nav_index() as f32;
        self.anim = Some(PageAnim {
            t0: Instant::now(),
            from,
            to,
        });
        // 旧页的 hover 补间不带进新页。
        desk::anim_reset();
    }
}
