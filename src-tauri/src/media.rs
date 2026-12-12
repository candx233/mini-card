//! 音乐：**外壳适配层**（实现在 `minicard_core::media`，自绘卡进程共用同一份）。
//!
//! 0.1.6 起没有 WebView 页面订阅 `music` 事件：这里只保留轮询线程
//! （`minicard_core::media` 的全局快照靠它更新，原生主窗/卡片直接读 `music_state()`）。

pub use minicard_core::media::*;

/// 启动轮询线程（setup 里调用一次）。会话消失 → present:false（保留管理器，下次直接复用）。
pub fn spawn() {
    std::thread::spawn(move || {
        let mut sampler = Sampler::new();
        loop {
            let _ = sampler.tick();
            std::thread::sleep(std::time::Duration::from_millis(TICK_MS));
        }
    });
}

/// 卡片首帧 / 预览轮询取数（原生主窗 tick 直接调用）
pub fn music_state() -> Option<MusicSnap> {
    snapshot()
}
