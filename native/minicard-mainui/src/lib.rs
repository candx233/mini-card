//! Mini Card 主界面视图层：四页状态、布局、命中与 Direct2D 自绘。
//!
//! 不依赖窗口框架或 Tauri；生产入口由 `src-tauri/src/native_main.rs` 直接驱动
//! `MainState` 与各页面模块。下面的 `Host` / `UiMsg` / `probe` 是迁移期遗留的旧命令桥，
//! 目前仅自身单测仍在引用，待后续清理；新代码不要接入。

use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

pub mod anim;
pub mod app_dialog;
pub mod appearance;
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

pub use data::PreviewData;
pub use layout::Layout;
pub use state::{CardPending, MainState, NavItem, Page, NAV_ITEMS};

/// 异步任务回 UI 线程的消息（正式版会扩展成滚动/更新/progress 等）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiMsg {
    WeatherOk(usize),
    WeatherErr(String),
}

/// 迁移期遗留的命令桥；产品路径不经过这里，仅旧单测仍在引用。
/// 同步调用必须短，慢活走 `request_weather` 这类异步方法。
pub trait Host {
    fn config_card_count(&self) -> usize;
    fn app_version(&self) -> String;
    /// 真实 config → 四页状态；供迁移期旧 probe / 单测使用，默认 `None`。
    fn main_state(&self) -> Option<MainState> {
        None
    }
    /// 页面改动写回 config；迁移期旧实现会走 `Config::load → apply → save`，默认 no-op。
    fn save_state(&self, _state: &MainState) -> Result<(), String> {
        Ok(())
    }
    /// 异步：实现方应在 worker 线程/async runtime 里跑，结果用 `tx` 发回。
    fn request_weather(&self, q: &str, tx: Sender<UiMsg>);
}

/// 迁移期遗留探针：一次同步 + 一次异步 + 一次 channel 回包。
/// 返回一行可直接落日志的结论。
pub fn probe(host: &dyn Host, timeout: Duration) -> String {
    let cards = host.config_card_count();
    let version = host.app_version();
    let (tx, rx): (Sender<UiMsg>, Receiver<UiMsg>) = std::sync::mpsc::channel();
    host.request_weather("绍兴", tx);
    let weather = match rx.recv_timeout(timeout) {
        Ok(UiMsg::WeatherOk(n)) => format!("ok({n})"),
        Ok(UiMsg::WeatherErr(e)) => format!("err({e})"),
        Err(e) => format!("timeout({e})"),
    };
    let state = host
        .main_state()
        .map(|s| {
            format!(
                "cards_on_desk={} accent={:?} dock={} gap={} city={}",
                s.cards_on_desk, s.accent, s.dock_enabled, s.gap, s.city
            )
        })
        .unwrap_or_else(|| "state=none".into());
    format!("cards={cards} version={version} weather={weather} {state}")
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockHost;

    impl Host for MockHost {
        fn config_card_count(&self) -> usize {
            9
        }
        fn app_version(&self) -> String {
            "0.1.6".into()
        }
        fn main_state(&self) -> Option<MainState> {
            Some(MainState {
                accent: [241, 151, 194],
                city: "绍兴市".into(),
                ..MainState::default()
            })
        }
        fn request_weather(&self, q: &str, tx: Sender<UiMsg>) {
            assert_eq!(q, "绍兴");
            let _ = tx.send(UiMsg::WeatherOk(3));
        }
    }

    #[test]
    fn probe_returns_sync_and_async_results() {
        let s = probe(&MockHost, Duration::from_millis(50));
        assert!(s.contains("cards=9"), "{s}");
        assert!(s.contains("version=0.1.6"), "{s}");
        assert!(s.contains("weather=ok(3)"), "{s}");
    }
}
