//! Win32 文本/GUID 小工具：供音频、网络与 WLAN 子模块共用（照 E0 探针）。

use windows_core::GUID;

pub(super) fn wide_str(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe {
        let mut n = 0usize;
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}

pub(super) fn fmt_guid(g: &GUID) -> String {
    format!(
        "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7]
    )
}

/// 适配器 GUID 三处写法对齐用：去花括号、统一大写（AdapterName 是 `{5E10…}`，NLM/WLAN 是裸 GUID）。
pub(super) fn norm_guid(s: &str) -> String {
    s.trim()
        .trim_matches(|c| c == '{' || c == '}')
        .to_uppercase()
}
