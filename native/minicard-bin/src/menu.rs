//! 自绘右键菜单（Dock 用）—— 0.1.6 P0-5 §5.1 起已提成共享 crate `minicard_menu`，
//! 与 `src-tauri` 的托盘右键菜单共用同一套窗口/绘制/模态。
//!
//! 这里只留一层再导出：历史调用点（`crate::menu::Item / show / Anchor`）不用动，
//! 新代码请直接用 `minicard_menu::`。
//!
//! 迁移内容：`native/minicard-menu/src/lib.rs`（窗口 + 模态 + DPI/多屏 + 几何）、
//! `src/paint.rs`（D2D 绘制 + v4 文字 + Palette 取色）。
pub use minicard_menu::*;
