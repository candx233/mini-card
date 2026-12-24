//! Wi-Fi 数据模型、纯规则（认证/加密分类、密码校验、配置 XML、失败文案、列表去重）
//! 与可用网络列表采样（`WlanScan` / `WlanGetAvailableNetworkList`）。

use std::ffi::c_void;

use windows::Win32::NetworkManagement::WiFi::{
    wlan_interface_state_connected, WlanCloseHandle, WlanEnumInterfaces, WlanFreeMemory,
    WlanGetAvailableNetworkList, WlanOpenHandle, WlanScan, DOT11_AUTH_ALGO_80211_OPEN,
    DOT11_AUTH_ALGO_RSNA_PSK, DOT11_AUTH_ALGO_WPA3_SAE, DOT11_AUTH_ALGO_WPA_PSK,
    DOT11_CIPHER_ALGO_CCMP, DOT11_CIPHER_ALGO_CCMP_256, DOT11_CIPHER_ALGO_GCMP,
    DOT11_CIPHER_ALGO_GCMP_256, DOT11_CIPHER_ALGO_NONE, DOT11_CIPHER_ALGO_TKIP,
    WLAN_AVAILABLE_NETWORK_CONNECTED, WLAN_AVAILABLE_NETWORK_HAS_PROFILE,
    WLAN_AVAILABLE_NETWORK_LIST, WLAN_INTERFACE_INFO_LIST, WLAN_REASON_CODE_ASSOCIATION_TIMEOUT,
    WLAN_REASON_CODE_DISCONNECT_TIMEOUT, WLAN_REASON_CODE_KEY_MISMATCH,
    WLAN_REASON_CODE_MSMSEC_AUTH_START_TIMEOUT, WLAN_REASON_CODE_MSMSEC_AUTH_SUCCESS_TIMEOUT,
    WLAN_REASON_CODE_MSMSEC_CAPABILITY_PROFILE_AUTH,
    WLAN_REASON_CODE_MSMSEC_CAPABILITY_PROFILE_CIPHER, WLAN_REASON_CODE_MSMSEC_G1_MISSING_GRP_KEY,
    WLAN_REASON_CODE_MSMSEC_G1_MISSING_KEY_DATA, WLAN_REASON_CODE_MSMSEC_KEY_START_TIMEOUT,
    WLAN_REASON_CODE_MSMSEC_KEY_SUCCESS_TIMEOUT, WLAN_REASON_CODE_MSMSEC_M2_MISSING_IE,
    WLAN_REASON_CODE_MSMSEC_M2_MISSING_KEY_DATA, WLAN_REASON_CODE_MSMSEC_M3_MISSING_IE,
    WLAN_REASON_CODE_MSMSEC_M3_MISSING_KEY_DATA, WLAN_REASON_CODE_MSMSEC_M3_TOO_MANY_RSNIE,
    WLAN_REASON_CODE_MSMSEC_PROFILE_KEYMATERIAL_CHAR, WLAN_REASON_CODE_MSMSEC_PROFILE_KEY_LENGTH,
    WLAN_REASON_CODE_MSMSEC_PROFILE_PASSPHRASE_CHAR, WLAN_REASON_CODE_MSMSEC_PROFILE_PSK_LENGTH,
    WLAN_REASON_CODE_MSMSEC_PROFILE_UNSUPPORTED_AUTH,
    WLAN_REASON_CODE_MSMSEC_PROFILE_UNSUPPORTED_CIPHER,
    WLAN_REASON_CODE_MSMSEC_PSK_MISMATCH_SUSPECTED, WLAN_REASON_CODE_NETWORK_NOT_AVAILABLE,
    WLAN_REASON_CODE_NO_VISIBLE_AP, WLAN_REASON_CODE_SECURITY_TIMEOUT, WLAN_REASON_CODE_SUCCESS,
    WLAN_REASON_CODE_UNSUPPORTED_SECURITY_SET, WLAN_REASON_CODE_UNSUPPORTED_SECURITY_SET_BY_OS,
};
use windows_core::GUID;

use super::win::wide_str;

/// Wi-Fi 的认证方式（决定没有已保存配置时能否用「SSID + 密码」直接连）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiAuth {
    Open,
    WpaPsk,
    Wpa2Psk,
    Wpa3Sae,
    /// 企业认证（802.1X）、WEP 等：只靠密码建不出配置，面板不假装能直接连。
    Unsupported,
}

/// Wi-Fi 的组播/单播加密族（生成个人热点配置时用来选 AES / TKIP）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiCipher {
    None,
    Tkip,
    Aes,
    Other,
}

/// 一个可连接的无线网络（网络面板列表行）。字段都是本机内存快照，不落盘不进日志。
#[derive(Debug, Clone, PartialEq)]
pub struct WifiNetwork {
    pub ssid: String,
    /// 信号质量 0..100（WLAN API `wlanSignalQuality`）
    pub signal: u8,
    /// 需要认证/加密（列表里画锁；有配置走保存配置，没有配置且是个人认证时走密码输入）
    pub secured: bool,
    /// 当前正连接在这个网络上
    pub connected: bool,
    /// 本机已有该网络的配置（可以直接用 `wlan_connection_mode_profile` 发起连接）
    pub has_profile: bool,
    /// 已保存配置的 profile 名（WLAN API 的 `strProfileName`；可能被用户改名，不保证等于 SSID）
    pub profile: Option<String>,
    /// 认证算法（来自 WLAN 可用网络列表的默认认证方式）
    pub auth: WifiAuth,
    /// 加密算法（来自 WLAN 可用网络列表的默认加密方式）
    pub cipher: WifiCipher,
}

/// 无线网络页数据：只有面板打开时才扫描，常规节拍不调用 WLAN 扫描。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WifiState {
    /// 机器上存在 WLAN 接口（无无线网卡的台式机为 false）
    pub supported: bool,
    /// 至少完成过一次列表读取（空列表也是有效结果）
    pub loaded: bool,
    /// 可连接的 Wi-Fi（已去重：同名取最强信号并合并状态；已连接排最前，其余按信号降序）
    pub networks: Vec<WifiNetwork>,
    /// 扫描/枚举失败提示（固定文案，不含 SSID）
    pub sample_error: Option<String>,
    /// 最近一次连接尝试的失败提示（固定文案，不含 SSID；下一次刷新/连接时清掉）
    pub action_error: Option<String>,
}

/// 连接一个 Wi-Fi 的方式（由「是否已有配置 / 是否需要认证」决定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiConnectKind {
    /// 本机已有配置：走 profile 连接
    SavedProfile,
    /// 开放网络且无配置：走无安全发现连接
    OpenDiscovery,
    /// 需要密码但没有配置：面板不假装能连，提示到系统里连接
    NeedPassword,
}

/// 纯逻辑：决定连接方式（也供界面判断该行是否可点击）。
pub fn wifi_connect_kind(has_profile: bool, secured: bool) -> WifiConnectKind {
    if has_profile {
        WifiConnectKind::SavedProfile
    } else if secured {
        WifiConnectKind::NeedPassword
    } else {
        WifiConnectKind::OpenDiscovery
    }
}

/// 一次 Wi-Fi 连接尝试的最长等待（秒）：超过它仍无 ACM 结果就按超时收尾并回滚本次新建的配置。
/// 界面侧的「连接中…」等待比它多留 1 秒，保证能看到 worker 落下来的失败文案。
pub const WIFI_CONNECT_TIMEOUT_SECS: u64 = 12;

/// 没有已保存配置的加密网络，能否用「SSID + 密码」新建配置后直连。
/// 只支持个人认证（WPA/WPA2-PSK、WPA3-SAE）；企业认证 / WEP 需要系统对话框。
pub fn wifi_password_supported(auth: WifiAuth) -> bool {
    matches!(
        auth,
        WifiAuth::WpaPsk | WifiAuth::Wpa2Psk | WifiAuth::Wpa3Sae
    )
}

/// 纯逻辑：把 WLAN API 的认证算法映射成面板口径。
pub fn classify_wifi_auth(algorithm: i32, secured: bool) -> WifiAuth {
    if !secured {
        return WifiAuth::Open;
    }
    if algorithm == DOT11_AUTH_ALGO_80211_OPEN.0 {
        // 安全位开着但默认算法是开放系统（例如仅靠 WEP/上层认证）：不按个人密码处理
        WifiAuth::Unsupported
    } else if algorithm == DOT11_AUTH_ALGO_WPA_PSK.0 {
        WifiAuth::WpaPsk
    } else if algorithm == DOT11_AUTH_ALGO_RSNA_PSK.0 {
        WifiAuth::Wpa2Psk
    } else if algorithm == DOT11_AUTH_ALGO_WPA3_SAE.0 {
        WifiAuth::Wpa3Sae
    } else {
        WifiAuth::Unsupported
    }
}

/// 纯逻辑：把 WLAN API 的加密算法映射成配置生成口径。
pub fn classify_wifi_cipher(algorithm: i32) -> WifiCipher {
    if algorithm == DOT11_CIPHER_ALGO_NONE.0 {
        WifiCipher::None
    } else if algorithm == DOT11_CIPHER_ALGO_TKIP.0 {
        WifiCipher::Tkip
    } else if algorithm == DOT11_CIPHER_ALGO_CCMP.0
        || algorithm == DOT11_CIPHER_ALGO_GCMP.0
        || algorithm == DOT11_CIPHER_ALGO_CCMP_256.0
        || algorithm == DOT11_CIPHER_ALGO_GCMP_256.0
    {
        WifiCipher::Aes
    } else {
        WifiCipher::Other
    }
}

/// 纯逻辑：Wi-Fi 密码格式校验（在发命令前就能给明确提示，不把密码带进日志或错误文案）。
/// - 个人认证的密码短语：8–63 个可打印 ASCII（区分大小写）
/// - 例外：64 位十六进制原始 PSK 也合法
pub fn validate_wifi_password(
    password: &str,
    auth: WifiAuth,
) -> std::result::Result<(), &'static str> {
    if !wifi_password_supported(auth) {
        return Err("此网络加密方式暂不支持");
    }
    if !password
        .chars()
        .all(|c| c.is_ascii() && !c.is_ascii_control())
    {
        return Err("仅支持英文、数字和符号");
    }
    let len = password.len();
    if len == 64 && password.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(());
    }
    if len < 8 {
        return Err("密码至少 8 位");
    }
    if len > 63 {
        return Err("密码最多 63 位");
    }
    Ok(())
}

/// XML 文本节点转义（SSID / 密码里可能有 `&`、`<`、引号等字符）。
fn xml_escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// 纯逻辑：根据网络认证/加密方式生成 Windows WLAN 个人热点配置 XML。
/// 只负责构造字符串；真正的 `WlanSetProfile` 在 worker 里调用。
pub fn build_wifi_profile_xml(
    ssid: &str,
    password: &str,
    auth: WifiAuth,
    cipher: WifiCipher,
) -> std::result::Result<String, &'static str> {
    validate_wifi_password(password, auth)?;
    if ssid.is_empty() || ssid.len() > 32 {
        return Err("连接失败");
    }
    let (authentication, encryption) = match auth {
        WifiAuth::Wpa2Psk => (
            "WPA2PSK",
            if cipher == WifiCipher::Tkip {
                "TKIP"
            } else {
                "AES"
            },
        ),
        WifiAuth::WpaPsk => (
            "WPAPSK",
            if cipher == WifiCipher::Tkip {
                "TKIP"
            } else {
                "AES"
            },
        ),
        WifiAuth::Wpa3Sae => ("WPA3SAE", "AES"),
        _ => return Err("此网络加密方式暂不支持"),
    };
    let ssid_x = xml_escape_text(ssid);
    let key_x = xml_escape_text(password);
    Ok(format!(
        concat!(
            "<?xml version=\"1.0\"?>\n",
            "<WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\">\n",
            "<name>{ssid}</name>\n",
            "<SSIDConfig><SSID><name>{ssid}</name></SSID></SSIDConfig>\n",
            "<connectionType>ESS</connectionType>\n",
            "<connectionMode>auto</connectionMode>\n",
            "<MSM><security><authEncryption>\n",
            "<authentication>{auth}</authentication>\n",
            "<encryption>{enc}</encryption>\n",
            "<useOneX>false</useOneX>\n",
            "</authEncryption><sharedKey>\n",
            "<keyType>passPhrase</keyType>\n",
            "<protected>false</protected>\n",
            "<keyMaterial>{key}</keyMaterial>\n",
            "</sharedKey></security></MSM>\n",
            "</WLANProfile>\n"
        ),
        ssid = ssid_x,
        auth = authentication,
        enc = encryption,
        key = key_x,
    ))
}

/// 纯逻辑：把 WLAN 失败原因码归并成固定文案（不含 SSID、不含系统原始错误）。
pub fn wifi_failure_message(reason: u32) -> &'static str {
    match reason {
        WLAN_REASON_CODE_SUCCESS => "连接失败，请重试",
        WLAN_REASON_CODE_MSMSEC_AUTH_START_TIMEOUT
        | WLAN_REASON_CODE_MSMSEC_AUTH_SUCCESS_TIMEOUT
        | WLAN_REASON_CODE_MSMSEC_KEY_START_TIMEOUT
        | WLAN_REASON_CODE_MSMSEC_KEY_SUCCESS_TIMEOUT
        | WLAN_REASON_CODE_MSMSEC_M2_MISSING_IE
        | WLAN_REASON_CODE_MSMSEC_M2_MISSING_KEY_DATA
        | WLAN_REASON_CODE_MSMSEC_M3_MISSING_IE
        | WLAN_REASON_CODE_MSMSEC_M3_MISSING_KEY_DATA
        | WLAN_REASON_CODE_MSMSEC_M3_TOO_MANY_RSNIE
        | WLAN_REASON_CODE_MSMSEC_G1_MISSING_GRP_KEY
        | WLAN_REASON_CODE_MSMSEC_G1_MISSING_KEY_DATA
        | WLAN_REASON_CODE_MSMSEC_PSK_MISMATCH_SUSPECTED
        | WLAN_REASON_CODE_KEY_MISMATCH => "密码错误，请重试",
        WLAN_REASON_CODE_MSMSEC_PROFILE_PSK_LENGTH
        | WLAN_REASON_CODE_MSMSEC_PROFILE_KEY_LENGTH
        | WLAN_REASON_CODE_MSMSEC_PROFILE_KEYMATERIAL_CHAR
        | WLAN_REASON_CODE_MSMSEC_PROFILE_PASSPHRASE_CHAR => "密码格式不正确，请重试",
        WLAN_REASON_CODE_MSMSEC_CAPABILITY_PROFILE_AUTH
        | WLAN_REASON_CODE_MSMSEC_CAPABILITY_PROFILE_CIPHER
        | WLAN_REASON_CODE_MSMSEC_PROFILE_UNSUPPORTED_AUTH
        | WLAN_REASON_CODE_MSMSEC_PROFILE_UNSUPPORTED_CIPHER
        | WLAN_REASON_CODE_UNSUPPORTED_SECURITY_SET
        | WLAN_REASON_CODE_UNSUPPORTED_SECURITY_SET_BY_OS => "此网络加密方式暂不支持",
        WLAN_REASON_CODE_ASSOCIATION_TIMEOUT
        | WLAN_REASON_CODE_SECURITY_TIMEOUT
        | WLAN_REASON_CODE_DISCONNECT_TIMEOUT => "连接超时，请重试",
        WLAN_REASON_CODE_NETWORK_NOT_AVAILABLE | WLAN_REASON_CODE_NO_VISIBLE_AP => {
            "网络不可用，请重试"
        }
        _ => "连接失败，请重试",
    }
}

/// 去重 + 排序（纯逻辑）：同名 SSID 合并为一行（取最高信号，连接/配置/加密状态取或），
/// 已连接排最前，其余按信号从强到弱，再按名称稳定排序。
pub fn normalize_wifi_networks(raw: Vec<WifiNetwork>) -> Vec<WifiNetwork> {
    let mut out: Vec<WifiNetwork> = Vec::new();
    for n in raw {
        if n.ssid.is_empty() {
            continue;
        }
        if let Some(e) = out.iter_mut().find(|e| e.ssid == n.ssid) {
            e.signal = e.signal.max(n.signal);
            if !e.secured && n.secured {
                e.auth = n.auth;
                e.cipher = n.cipher;
            } else if e.auth == WifiAuth::Unsupported && n.auth != WifiAuth::Unsupported {
                e.auth = n.auth;
                e.cipher = n.cipher;
            }
            e.secured |= n.secured;
            e.connected |= n.connected;
            e.has_profile |= n.has_profile;
            if e.profile.is_none() {
                e.profile = n.profile;
            }
        } else {
            out.push(n);
        }
    }
    out.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| b.signal.cmp(&a.signal))
            .then_with(|| a.ssid.to_lowercase().cmp(&b.ssid.to_lowercase()))
            .then_with(|| a.ssid.cmp(&b.ssid))
    });
    out
}

/// 从 WLAN 接口列表选一个用来扫网/连接的接口：优先已连接的，否则第一个。
/// 调用方保证 `list_ptr` 是 `WlanEnumInterfaces` 返回的有效列表。
pub(super) unsafe fn pick_wlan_interface(
    list_ptr: *const WLAN_INTERFACE_INFO_LIST,
) -> Option<GUID> {
    if list_ptr.is_null() {
        return None;
    }
    let n = (*list_ptr).dwNumberOfItems;
    let mut first: Option<GUID> = None;
    for i in 0..n {
        let info = &*(*list_ptr).InterfaceInfo.as_ptr().add(i as usize);
        if first.is_none() {
            first = Some(info.InterfaceGuid);
        }
        if info.isState == wlan_interface_state_connected {
            return Some(info.InterfaceGuid);
        }
    }
    first
}

/// 读一次可用 Wi-Fi 列表。`scan` = 先发 WlanScan 触发新扫描（结果异步返回，调用方随后追采）。
/// 失败只给固定文案，不带任何 SSID / 错误码细节。
pub(super) fn sample_wifi(scan: bool) -> WifiState {
    let mut st = WifiState::default();
    unsafe {
        let mut negotiated: u32 = 0;
        let mut handle = windows::Win32::Foundation::HANDLE(std::ptr::null_mut());
        if WlanOpenHandle(2, None, &mut negotiated, &mut handle) != 0 {
            st.loaded = true;
            st.sample_error = Some("WLAN 服务不可用".into());
            return st;
        }
        let mut list_ptr: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        let rc = WlanEnumInterfaces(handle, None, &mut list_ptr);
        if rc != 0 || list_ptr.is_null() {
            st.loaded = true;
            st.sample_error = Some("无法读取 Wi-Fi 列表".into());
            let _ = WlanCloseHandle(handle, None);
            return st;
        }
        let Some(guid) = pick_wlan_interface(list_ptr) else {
            // 没有 WLAN 接口：不是错误，是这台机器没有无线网卡
            st.loaded = true;
            WlanFreeMemory(list_ptr as *const c_void);
            let _ = WlanCloseHandle(handle, None);
            return st;
        };
        st.supported = true;
        if scan {
            // 扫描失败（位置权限/服务忙）不算整页失败：下面仍读系统缓存的可用列表
            let _ = WlanScan(handle, &guid, None, None, None);
        }
        let mut avail_ptr: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
        let rc = WlanGetAvailableNetworkList(handle, &guid, 0, None, &mut avail_ptr);
        if rc != 0 || avail_ptr.is_null() {
            st.loaded = true;
            st.sample_error = Some("无法读取 Wi-Fi 列表".into());
        } else {
            let cnt = (*avail_ptr).dwNumberOfItems;
            let items = (*avail_ptr).Network.as_ptr();
            let mut raw = Vec::new();
            for i in 0..cnt {
                let item = &*items.add(i as usize);
                let len = (item.dot11Ssid.uSSIDLength as usize).min(32);
                if len == 0 {
                    continue;
                }
                let ssid = String::from_utf8_lossy(&item.dot11Ssid.ucSSID[..len]).into_owned();
                if ssid.trim().is_empty() {
                    continue;
                }
                let connected = item.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0;
                let connectable = item.bNetworkConnectable.0 != 0;
                if !connectable && !connected {
                    continue;
                }
                let has_profile = item.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE != 0;
                let profile = if has_profile {
                    let name = wide_str(item.strProfileName.as_ptr());
                    if name.is_empty() {
                        None
                    } else {
                        Some(name)
                    }
                } else {
                    None
                };
                let secured = item.bSecurityEnabled.0 != 0;
                raw.push(WifiNetwork {
                    ssid,
                    signal: item.wlanSignalQuality.min(100) as u8,
                    secured,
                    connected,
                    has_profile,
                    profile,
                    auth: classify_wifi_auth(item.dot11DefaultAuthAlgorithm.0, secured),
                    cipher: classify_wifi_cipher(item.dot11DefaultCipherAlgorithm.0),
                });
            }
            WlanFreeMemory(avail_ptr as *const c_void);
            st.networks = normalize_wifi_networks(raw);
            st.loaded = true;
        }
        WlanFreeMemory(list_ptr as *const c_void);
        let _ = WlanCloseHandle(handle, None);
    }
    st
}
