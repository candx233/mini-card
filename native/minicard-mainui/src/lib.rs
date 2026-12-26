//! Mini Card 主界面视图层：四页状态、布局、命中与 Direct2D 自绘。
//!
//! 生产入口由 `src-tauri/src/native_main.rs` 直接驱动 [`MainState`]、[`PreviewData`]
//! 与各页面模块；本 crate 不依赖窗口框架或 Tauri。

pub mod anim;
pub mod app_dialog;
pub mod appearance;
pub mod brand;
pub mod data;
pub mod desk;
pub mod dock;
pub mod edit;
pub mod icons;
pub mod imgcache;
pub mod layout;
pub mod preview;
pub mod rows;
pub mod scroll;
pub mod settings;
pub mod state;
pub mod theme;
pub mod widgets;

pub use data::PreviewData;
pub use layout::Layout;
pub use state::{CardPending, MainState, NavItem, Page, NAV_ITEMS};
