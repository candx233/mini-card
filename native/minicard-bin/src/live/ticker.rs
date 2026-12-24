use super::*;

/// 点击反馈气泡（「启动中… / 已启动 / 已切到前台 …」）。
///
/// `anchor` = **被点的那条图标下标**：气泡 x 每帧按它的视觉中心重算 —— 指针离开、整排
/// 放大/收缩时图标中心会平移，气泡必须跟着走（用户：点完图标「启动中」定在原地不动）。
/// 与已删除的旧 WebView 版 `dock.html` 的 `bubbleItem + placeBubble()` 同一口径。
pub(super) struct Flash {
    pub(super) text: String,
    pub(super) t0: Instant,
    pub(super) anchor: Option<usize>,
}

/// 到达提醒轮询的节流状态（原 `ticker.rs` 的 2 个模块级 static），由 `run()` 经
/// `LiveRuntime` 持有并传给 `poll_ticker`；只在主循环线程读写。
pub(super) struct TickerPollState {
    /// 上一次看到的通知 id（`None` = 还没初始化，启动时的旧通知不弹提醒）
    last_notify_id: Option<u32>,
    /// 下一次查通知新 id 的时刻（400ms 一次，别每帧查快照）
    next_check: Option<Instant>,
}

impl TickerPollState {
    pub(super) fn new() -> Self {
        Self {
            last_notify_id: None,
            next_check: None,
        }
    }
}
/// 到达提醒（滚出来的 ticker）：同一时刻最多一条
pub(super) struct TickerState {
    pub(super) item_id: u32,
    /// 「微信 · 刚刚」
    pub(super) meta: String,
    pub(super) title: String,
    pub(super) body: String,
    /// 指向的 Dock 条目（None = 该应用不在 Dock 里 → 指铃铛）
    pub(super) icon_idx: Option<usize>,
    pub(super) until: Instant,
    pub(super) a: f32,
    pub(super) target: f32,
}
pub(super) static TICKER: Mutex<Option<TickerState>> = Mutex::new(None);
/// 到达提醒是否在屏上：Dock 激活区要跟着往上多放开一截，否则 ticker 点不到
pub(super) static TICKER_VISIBLE: AtomicBool = AtomicBool::new(false);

/// 读系统剪贴板的 Unicode 文本（密码框 Ctrl+V 用）。失败/非文本返回 None。
pub(super) fn clipboard_text() -> Option<String> {
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    unsafe {
        if OpenClipboard(None).is_err() {
            return None;
        }
        let result = (|| {
            // CF_UNICODETEXT = 13
            let h = GetClipboardData(13).ok()?;
            let hglobal = HGLOBAL(h.0);
            let ptr = GlobalLock(hglobal) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let max_units = GlobalSize(hglobal) / 2;
            let mut len = 0usize;
            while len < max_units && *ptr.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            let _ = GlobalUnlock(hglobal);
            Some(s)
        })();
        let _ = CloseClipboard();
        result
    }
}

/// 查一次「有没有新通知」：只在总开关打开时读服务；启动时先记下当前最新 id（旧通知不弹）。
/// 返回 true = 这一次真的弹出/更新了一条到达提醒（Dock 据此让铃铛摆一下）。
pub(super) fn poll_ticker(poll: &mut TickerPollState, cfg: &Config, now: Instant) -> bool {
    if !notify_enabled() {
        poll.last_notify_id = None;
        if TICKER.lock().unwrap().take().is_some() {
            TICKER_VISIBLE.store(false, Ordering::Relaxed);
        }
        return false;
    }
    let due = match poll.next_check {
        Some(t) if now < t => false,
        _ => {
            poll.next_check = Some(now + Duration::from_millis(400));
            true
        }
    };
    if !due {
        return false;
    }
    let snap = notify_service().snapshot();
    let top = snap.items.first().cloned();
    let prev = poll.last_notify_id;
    poll.last_notify_id = top.as_ref().map(|i| i.id);
    if let (Some(prev), Some(item)) = (prev, top) {
        if item.id != prev && item.unread {
            // 同一条已经在提醒里就不重播（新快照每 500ms 会重复给同一个 top id）
            if TICKER
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|st| st.item_id == item.id)
            {
                return false;
            }
            // 面板开着时不再弹（面板里已经能看到）；关着才探头
            if PANEL_OPEN.load(Ordering::Relaxed) {
                return false;
            }
            let icon_idx = dock_item_for_app(&cfg.dock.items, &item.app);
            let mut tk = TICKER.lock().unwrap();
            *tk = Some(TickerState {
                item_id: item.id,
                meta: format!("{} · 刚刚", item.app),
                title: item.title.clone(),
                body: item.body.clone(),
                icon_idx,
                until: now + Duration::from_secs(4),
                a: 0.0,
                target: 1.0,
            });
            TICKER_VISIBLE.store(true, Ordering::Relaxed);
            return true;
        }
    }
    false
}

/// ticker 每帧推进：到点淡出、鼠标压着就续命；完全退场后清掉。
pub(super) fn tick_ticker(now: Instant, dt: f32, hover: bool) {
    let mut guard = TICKER.lock().unwrap();
    let Some(st) = guard.as_mut() else { return };
    if hover {
        st.until = now + Duration::from_millis(800);
    }
    if now >= st.until {
        st.target = 0.0;
    }
    st.a = approach(st.a, st.target, dt, 0.06);
    if st.target <= 0.0 && st.a <= 0.02 {
        *guard = None;
        TICKER_VISIBLE.store(false, Ordering::Relaxed);
    }
}
