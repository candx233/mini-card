//! 电量：纯规则（解释 / 回差 / 低电量判定）与 `GetSystemPowerStatus` 采样。

use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

/// 电量状态。`has_battery=None` = 首次采样前未知（Dock 不占位）；确认后记住结果。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PowerState {
    pub has_battery: Option<bool>,
    /// `None` = 有电池但百分比未知（255）：不画 %、不自动隐藏、更不当 0%
    pub percent: Option<u8>,
    /// 只认 BatteryFlag 充电位（bit8），不凭 AC 线
    pub charging: bool,
    pub plugged: bool,
}

/// 电量原始字段 → [`PowerState`]（E0 台架实测确定的语义）。
pub fn interpret_power(ac_line: u8, battery_flag: u8, percent_raw: u8) -> PowerState {
    if battery_flag == 255 || battery_flag & 128 != 0 {
        return PowerState {
            has_battery: Some(false),
            percent: None,
            charging: false,
            plugged: ac_line == 1,
        };
    }
    PowerState {
        has_battery: Some(true),
        percent: if percent_raw == 255 {
            None
        } else {
            Some(percent_raw.min(100))
        },
        charging: battery_flag & 8 != 0,
        plugged: ac_line == 1,
    }
}

/// 百分比 ±1 回差：新读数与上次只差 ≤1 且充放电态没变时，沿用上次值防闪烁。
pub fn smooth_power(prev: PowerState, next: PowerState) -> PowerState {
    match (prev.percent, next.percent) {
        (Some(p), Some(n))
            if prev.charging == next.charging
                && prev.plugged == next.plugged
                && (p as i16 - n as i16).abs() <= 1 =>
        {
            PowerState {
                percent: Some(p),
                ..next
            }
        }
        _ => next,
    }
}

/// 低电量判定（E2 红色 `danger` 口径）：≤20% 且未在充电；未知百分比不算。
pub fn is_low_battery(p: &PowerState) -> bool {
    matches!(p.percent, Some(v) if v <= 20) && !p.charging
}

pub(super) fn sample_power() -> Option<PowerState> {
    let mut st = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut st) }.ok()?;
    Some(interpret_power(
        st.ACLineStatus,
        st.BatteryFlag,
        st.BatteryLifePercent,
    ))
}
