//! `run()` 持有的 live 运行期可变状态（增量迁移自各子模块的模块级 static）。
//!
//! 只收「主循环自己创建、或由主循环和它启动的常驻线程共享」的状态；窗口过程
//! （`wndproc`）需要在消息回调里直接访问的窗口/交互状态（`DOCK_HWND`、`DOCK_PRESS`、
//! `EVENTS` 等）仍保留在各自子模块，避免把回调改成携带上下文的大重写。
//!
//! 线程可见性：`DockTasks` 以 `Arc` 克隆给点击执行线程与运行点扫描线程，内部仍是
//! `Mutex`/`Atomic`；其余三组只在 GUI 主线程读写，迁成 `LiveRuntime` 的普通字段后
//! 不再需要锁，语义与原来「主线程串行访问」一致。

use super::*;

/// live 运行期状态容器：由 `run()` 持有并传给需要的函数。
pub(super) struct LiveRuntime {
    /// Dock 点击派活 / 运行点扫描共享状态（原 `dock.rs` 的 9 个 static）。
    pub(super) dock_tasks: Arc<DockTasks>,
    /// 显示器变化事件 300ms 合并去重（原 `handle_display_changed` 内 static）。
    pub(super) display_debounce: DisplayDebounce,
    /// 退出落盘 2s 去重（原 `flush_due` 内 static）。
    pub(super) flush_dedupe: FlushDedupe,
    /// 到达提醒 400ms 轮询节流（原 `ticker.rs` 的 2 个 static）。
    pub(super) ticker_poll: TickerPollState,
}

impl LiveRuntime {
    pub(super) fn new() -> Self {
        Self {
            dock_tasks: Arc::new(DockTasks::new()),
            display_debounce: DisplayDebounce::new(),
            flush_dedupe: FlushDedupe::new(),
            ticker_poll: TickerPollState::new(),
        }
    }
}
