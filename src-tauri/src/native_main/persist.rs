use std::time::Instant;

use minicard_core::config::Config;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic, IsZoomed};

use super::*;

impl NativeMain {
    pub(super) fn save_state(&mut self) {
        // 页面/悬停/滚动等 UI 字段不落盘；没有真正变更时连 Config::load 都不做。
        if !self.state.persisted_diff(&self.baseline) {
            return;
        }
        let mut cfg = Config::load();
        self.state.apply_diff_to_config(&self.baseline, &mut cfg);
        let card_changed = self.state.show_on_desk != self.baseline.show_on_desk
            || self.state.pin != self.baseline.pin
            || self.state.x != self.baseline.x
            || self.state.y != self.baseline.y
            || self.state.rate_secs != self.baseline.rate_secs
            || self.state.gap != self.baseline.gap;
        // 外观（强调色/玻璃/模糊/主题/层级/通知）**不再重启绘制进程**：
        // `minicard-bin --live` 已按 config mtime 热载这些设置（白纱/模糊还带逐帧补间）。
        // 旧逻辑在松手时 stop + ensure 整个进程，桌面卡片会整体消失再出现（2026-12-06 反馈）。
        match cfg.save() {
            Ok(()) => {
                self.config = cfg;
                self.rebuild_preview();
                self.baseline = self.state.clone();
                if card_changed {
                    crate::sync_cards(&self.config);
                }
            }
            Err(e) => log(&format!("save_state ERR {e}")),
        }
    }

    /// 稳态用：拖动/移动时 250ms 最多写一次（否则每个 WM_MOVE 都在做磁盘 IO）
    pub(super) fn save_bounds(&mut self) {
        if self.last_bounds_save.elapsed().as_millis() < 250 {
            return;
        }
        self.save_bounds_now();
    }

    /// 立刻写（关机 / 退出）：**绕过 250ms 节流**。
    ///
    /// 关机钩子里必须拿到「此刻」的几何：走节流版会被上一拍挡掉，
    /// 用户看到的就是「上次来关机的窗口位置」。
    pub(super) fn save_bounds_now(&mut self) {
        self.last_bounds_save = Instant::now();
        let hwnd = HWND(HWND_MAIN.load(Ordering::Relaxed) as *mut core::ffi::c_void);
        unsafe {
            if IsIconic(hwnd).as_bool() {
                return;
            }
            let maxed = IsZoomed(hwnd).as_bool();
            let mut cfg = Config::load();
            cfg.main_maxed = maxed;
            if !maxed {
                let mut wr = RECT::default();
                let _ = GetWindowRect(hwnd, &mut wr);
                let s = self.dpi / 96.0;
                cfg.main_window = [
                    (wr.left as f32 / s).round(),
                    (wr.top as f32 / s).round(),
                    ((wr.right - wr.left) as f32 / s).round(),
                    ((wr.bottom - wr.top) as f32 / s).round(),
                ];
            }
            let _ = cfg.save();
        }
    }
}
