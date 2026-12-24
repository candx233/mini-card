//! 绘制层：与业务无关的可复用件 —— 文本排版、玻璃切片、颜色（oklch）、图元。
//!
//! B 段在这里补场景树与布局（`layout`），M0 验证过的三件（text/glass/color）先搬成 crate。

pub mod blend;
pub mod card_chrome;
pub mod color;
pub mod coverage;
pub mod dw;
pub mod gradient;
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub mod glass;
pub mod image;
pub mod layout;
pub mod metrics;
pub mod path;
pub mod paint;
pub mod quant;
pub mod shadow;
pub mod text;
pub mod weight;
