use super::*;

/// 窗口线程只往里塞事件，动作在主循环里做（这样能正常借用 wins/cfg，不用满地 static mut）
pub(super) enum UiEvent {
    Click {
        hwnd: isize,
        x: i32,
        y: i32,
    },
    /// 鼠标滚轮：通知卡翻组用（delta > 0 向上）
    Wheel {
        hwnd: isize,
        delta: i32,
    },
    DragEnd {
        hwnd: isize,
    },
    /// Dock 图标点击（窗内逻辑坐标）
    DockClick {
        x: f32,
        y: f32,
    },
    /// Dock 拖拽松手（窗内逻辑 x）
    DockDrop {
        x: f32,
    },
    /// Dock 右键（窗内坐标 + 屏幕坐标：TrackPopupMenu 要屏幕点）
    DockMenu {
        x: f32,
        y: f32,
    },
    /// 音频面板按下/拖动/抬手（窗内逻辑坐标；MOVE 只在滑条捕获中入队）
    AudioDown {
        x: f32,
        y: f32,
    },
    AudioMove {
        x: f32,
        y: f32,
    },
    AudioUp,
    /// 音频面板滚轮（只滚列表）
    AudioWheel {
        delta: i32,
    },
    /// 音频面板 Esc / 失焦（收起并归还焦点）
    AudioEsc,
    AudioFocusLost,
    /// 网络 / 电量面板（共用一扇窗，同一套窗口消息走 Aux* 分支）
    AuxDown {
        x: f32,
        y: f32,
    },
    AuxMove {
        x: f32,
        y: f32,
    },
    AuxUp,
    AuxWheel {
        delta: i32,
    },
    AuxEsc,
    AuxFocusLost,
    /// 网络页密码输入：WM_CHAR 可打印字符 / 退格 / 回车 / Ctrl+V
    AuxChar(u32),
    AuxBackspace,
    AuxEnter,
    AuxPaste,
    /// 显示器增删 / DPI 变化（WM_DISPLAYCHANGE / WM_DPICHANGED）：0.1.3 保底重采样
    DisplayChanged,
    /// 关机/退出：把内存态同步落盘（参数只进日志，说明是谁要求的）
    Flush(&'static str),
    /// 落盘之后退出进程；和 `Flush` 一前一后入队，**顺序就是约定**
    Exit,
}

pub(super) static EVENTS: Mutex<Vec<UiEvent>> = Mutex::new(Vec::new());

/// `RegisterWindowMessageW` 的懒注册（名字全系统唯一，注册两次拿到同一个号）。
pub(super) fn reg_msg(name: &str) -> u32 {
    let w: Vec<u16> = format!("{name}\0").encode_utf16().collect();
    unsafe { RegisterWindowMessageW(PCWSTR(w.as_ptr())) }
}

/// 壳发来的「只落盘」（关机握手第一步；名字见 [`minicard_core::FLUSH_MSG_NAME`]）。
pub(super) fn flush_msg() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| reg_msg(minicard_core::FLUSH_MSG_NAME))
}

/// 壳发来的「落盘并退出」（名字见 [`minicard_core::FLUSH_EXIT_MSG_NAME`]）。
pub(super) fn flush_exit_msg() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| reg_msg(minicard_core::FLUSH_EXIT_MSG_NAME))
}

/// 关机/退出前的**同步**落盘：
/// ①先把本段还挂着的意图吃掉（否则「壳投了、还没吃」的那几条会被带到下一个进程），
/// ②再把内存态整段写回（拖到一半的卡片位置就存在 `cfg` 里）。
///
/// 必须同步做完再走：`write_atomic` 每次 write + fsync + rename，几毫秒量级；
/// 交给后台线程的话进程已经 `exit(0)` 了，写没写成没人知道。
pub(super) fn flush_now(cfg: &mut Config, why: &str) {
    match cfg.poll_inbox() {
        Ok(n) if n > 0 => minicard_shell::mlog!("{why}：先应用 {n} 条意图"),
        Ok(_) => {}
        Err(e) => minicard_shell::mlog!("{why}：意图应用失败 {e}"),
    }
    match cfg.save() {
        Ok(()) => minicard_shell::mlog!(
            "{why}：已落盘（卡片 {} 项 / Dock {} 项）",
            cfg.cards.len(),
            cfg.dock.items.len()
        ),
        Err(e) => minicard_shell::mlog!("{why}：落盘失败 {e}"),
    }
}

/// 「这一拍要不要真落盘」：`FLUSH_DEDUPE` 内重复的 `Flush` 直接吞掉。
///
/// 壳是按「绘制进程的每个顶层窗都发一条」来保证不丢的（10 张卡 + Dock + 面板 = 12 个窗），
/// 于是关机时这里会收到 12 条相同的请求。落盘本身幂等，但没必要做 12 遍：
/// 关机预算只有几秒，一遍 `poll_inbox + save` 就够（约几毫秒）。
///
/// 去重时刻由 `run()` 持有的 `LiveRuntime` 保存（原函数内 static）。
pub(super) struct FlushDedupe {
    last: Option<Instant>,
}

impl FlushDedupe {
    pub(super) fn new() -> Self {
        Self { last: None }
    }

    pub(super) fn due(&mut self, now: Instant) -> bool {
        const FLUSH_DEDUPE: Duration = Duration::from_secs(2);
        if self
            .last
            .is_some_and(|t| now.duration_since(t) < FLUSH_DEDUPE)
        {
            return false;
        }
        self.last = Some(now);
        true
    }
}

/// 最近一帧画出来的 Dock 几何（含 Tokens）：点击命中必须走这一份（与绘制同源）
/// 显式收尾：D2D/合成器的窗口资源在进程退出路径上不一定能干净释放，
/// 直接 exit(0) 让脚本/托盘拿到确定的返回码（实测 return Ok 会得到 122/2170 这种怪码）。
pub(super) fn clean_exit() -> ! {
    // sysstatus worker 按 E0 顺序注销回调再退（进程退出前把 COM 干净收掉）
    if let Ok(mut g) = SYS.lock() {
        if let Some(h) = g.take() {
            h.shutdown();
        }
    }
    std::process::exit(0)
}

pub(super) fn save_cfg(cfg: &Config) {
    match cfg.save() {
        Ok(()) => minicard_shell::mlog!("config 已保存（卡片 {} 项）", cfg.cards.len()),
        Err(e) => minicard_shell::mlog!("config 保存失败: {e}"),
    }
}
