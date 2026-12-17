//! 天气：**外壳适配层**（实现在 `minicard_core::weather`，自绘卡进程共用同一份）。
//!
//! 0.1.6 起没有 WebView 页面订阅 `weather` 事件：这里只保留 30 分钟轮询线程，
//! 结果写进 `SharedWeather`（`native_main` 的进程内静态 OnceLock 持有），原生主窗/卡片直接读。

pub use minicard_core::weather::*;

use std::thread;

/// 开机：先贴上次落盘的值（卡片立刻有数），再起 30 分钟轮询线程
pub fn spawn(shared: SharedWeather) {
    seed(&shared);
    thread::spawn(move || loop {
        // 失败时保留旧值（卡片自己按 35 分钟判「数据源异常」）
        let _ = refresh_local(&shared);
        thread::sleep(PERIOD);
    });
}
