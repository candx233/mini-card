//! 热载指纹 `stamp()`：五段文件 mtime/size + inbox 最大 seq；legacy 模式只看旧单文件。

use std::fs;
use std::path::Path;

use super::inbox::{inbox_dir, scan_max_seq};
use super::paths::{legacy_mode, legacy_path, store_dir};
use super::role::Section;

// ─────────────────────────────── 热载指纹 ───────────────────────────────

fn feed(h: &mut u64, v: u64) {
    *h ^= v;
    *h = h.wrapping_mul(0x0100_0000_01b3);
}

fn feed_path(h: &mut u64, p: &Path) {
    match fs::metadata(p) {
        Ok(md) => {
            let t = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0);
            feed(h, t);
            feed(h, md.len());
        }
        Err(_) => feed(h, 0),
    }
}

/// 配置 + 意图队列的「指纹」：绘制进程每拍比一次，变了就热载。
///
/// 正常模式覆盖 5 个段文件的 mtime/size 与 inbox 的最大 seq —— 壳改设置（含 25Hz 的玻璃拖动）
/// 和投意图都会让指纹变。回退模式（feature 或 `MC_LEGACY_CONFIG=1`）的真源是旧单文件
/// `config.toml`，指纹只看它；否则壳改主题/玻璃/设置后绘制进程永远看不到变化。
pub fn stamp() -> u64 {
    let dir = store_dir();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    if legacy_mode() {
        feed_path(&mut h, &legacy_path());
        return h;
    }
    for sec in Section::ALL {
        feed_path(&mut h, &dir.join(sec.file()));
    }
    // 队列部分只扫 `inbox/`，不扫 `inbox/failed/`：`failed/` 里是「已作废」的意图，
    // 不会有谁再等它 —— 把它算进指纹只会为「多写了一份 .why」白触发一次热载。
    //
    // 为什么没做成「目录 mtime 缓存」（P0 阶段讨论过的「索引化」方向）：
    // ①Windows 上目录时间戳是延迟写回的，新建/删除条目后**当场**读 `modified()` 常常
    //   还是旧值（实测直接读回 0 条 → 新意图永远看不见），不能当失效信号；
    // ②实测成本：一次扫描空目录 ~24µs、100 条 ~59µs，5 个段文件的 metadata ~38µs，
    //   40Hz 合计 0.35% 单核 —— 不值得为此引入一个新的「漏拍」风险。
    // 真要让这条开销消失，是 P3 的命名管道（事件驱动，不再轮询目录）。
    feed(&mut h, scan_max_seq(&inbox_dir(&dir)));
    h
}
