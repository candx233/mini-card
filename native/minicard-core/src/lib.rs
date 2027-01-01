//! mini-card 卡片端共享内核。
//!
//! 迁移动机（0.1.2 自绘卡阶段确定）：`config.toml`、采样快照、
//! 天气与媒体数据的抓取**必须外壳与自绘卡进程共用同一份实现**（0.1.7 起外壳是纯 Win32，旧 Tauri 主界面已删除），
//! 否则字段一旦漂移就是「配置莫名回退」那类事故。
//!
//! 这里只放**跟 UI 框架无关**的代码；广播（`emit`）、窗口、托盘等全在各自外壳里：
//!   · `config`  —— 配置结构与读写（纯 std + serde + toml）
//!   · `data`    —— CPU/内存/磁盘/网络/GPU 采样（sysinfo + PDH）
//!   · `weather` —— 天气抓取与文案映射；`refresh_local` 只取数不广播
//!   · `media`   —— SMTC 音乐会话；`Sampler::tick()` 只出 payload，广播由外壳做
//!   · `notify`  —— 系统通知读取（0.1.3 通知卡）：500ms 轮询 + 启动快照去重 + 内存 ring buffer
//!   · `notify_launch` —— 点通知时复刻 toast 自己的激活（protocol → ShellExecute(launch)）
//!   · `recycle` —— Windows 回收站：只读查询 / 系统确认清空 / 打开 / 空满状态图标（Dock 常驻条目）
//!   · `dock_backend` —— Dock 后端纯逻辑：路径/URL 规范化、`.lnk` 解析缓存、`same_app`/`item_running`/`match_key`
//!   · `icon_cache` —— 图标缓存键、PNG 头校验、HICON → 预乘 BGRA、原子写与普通文件/`.lnk` 的唯一提取器
//!   · `util`    —— base64 等小工具

pub mod com_guard;
pub mod config;
pub mod data;
pub mod dock_backend;
pub mod glass;
pub mod icon_cache;
pub mod liquid_glass;
pub mod media;
pub mod notify;
pub mod notify_launch;
pub mod recycle;
pub mod store;
pub mod sysstatus;
pub mod util;
pub mod weather;

pub use util::base64_encode;

/// 壳 → 绘制进程：**只落盘、别退出**（`RegisterWindowMessageW`，全系统唯一）。
///
/// 关机握手的第一步（P0 定下的退出协议）：系统发
/// `WM_QUERYENDSESSION` 时壳据此让绘制进程把内存态写盘，但**不**杀进程 ——
/// 会话结束是可以被别的应用取消的，取消了就还得接着跑，所以「落盘」和「退出」
/// 必须拆成两条消息。
pub const FLUSH_MSG_NAME: &str = "MiniCardFlush";

/// 壳 → 绘制进程：**落盘并退出**（同上）。
///
/// 退出顺序的最后一步：绘制进程同步落盘后自己走 `clean_exit()`；壳最多等
/// [`FLUSH_EXIT_WAIT_MS`] 再强杀（真挂住才走这条路）。
///
/// 两个名字都放在共享内核里，是因为**两个进程必须取到同一个字符串**：一边改一边没改，
/// 消息就会静默失配 —— `RegisterWindowMessageW` 对没注册过的名字是「就地注册」，
/// 发出去没人接，也不会报任何错。
pub const FLUSH_EXIT_MSG_NAME: &str = "MiniCardFlushAndExit";

/// 壳等绘制进程「落盘 + 自行退出」的上限；超时才强杀。
///
/// 取值依据：一次落盘 = 最多两次 `write_atomic`（每次 write + fsync + rename，实测
/// 个位数毫秒）+ 最多 100ms 的帧循环等待；1500ms 已经是 10 倍余量。再长就会拖慢
/// 用户点「退出」后的观感（壳要等它等完才退）。
pub const FLUSH_EXIT_WAIT_MS: u64 = 1500;
