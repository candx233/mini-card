/// 超采样倍率（环境变量控制，默认 **1×**）。
///
/// 2026-12-06 起卡片/Dock 文字改走 **FreeType 1× 栅格 + 覆盖率 LUT**，不再靠窗口级
/// 超采样补墨或抹毛刺：2× 的加墨来自合成器降采样，代价是边缘更软（实测在
/// 当时的本地未入库实测：小字墨量 +31%，
/// 边缘能量 114.5→102.8）。
/// 1× 下的字形质量由栅格器保证，所以 `ss` 回到 1，`MC_SS=2` 保留作 A/B。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub(crate) fn ss_factor() -> u32 {
    std::env::var("MC_SS")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(1)
        .clamp(1, 4)
}

#[cfg(not(any(debug_assertions, feature = "dev-hooks")))]
pub(crate) fn ss_factor() -> u32 {
    1
}

/// 当前 unix 毫秒（番茄钟持久化用绝对时刻，跨进程/跨重启都对得上）
pub(super) fn unix_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// unix 毫秒（与 `DataSnapshot.at` 同一时钟）
pub(super) fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 把窗口左上角夹进工作区（物理 px）。显示器被拔掉 / 改主屏后窗口可能整个落在屏外。
pub(super) fn clamp_pos(pos: (i32, i32), size: (i32, i32), work: crate::guide::R4) -> (i32, i32) {
    let max_x = (work.2 - size.0).max(work.0);
    let max_y = (work.3 - size.1).max(work.1);
    (pos.0.clamp(work.0, max_x), pos.1.clamp(work.1, max_y))
}
