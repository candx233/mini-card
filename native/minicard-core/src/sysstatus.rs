//! Dock 系统状态区采样（0.1.7 E 段，`docs/goal-017.md` §4；台架结论见 `docs/bench-e0-report.md`）。
//!
//! 归属与线程：**只有一个所有者——绘制进程 `minicard-bin`**（Dock 在那里画）。
//! 本模块内起一条专用 MTA worker 线程独占全部 COM（`IMMDeviceEnumerator`、
//! `IAudioEndpointVolume`、IPolicyConfig、NLM）；COM 指针不出 worker 线程，
//! 其余线程只能通过 [`SysHandle`] 发命令、读不可变快照。WLAN / IP Helper /
//! 电量是普通系统调用，同线程顺带跑（E0 实测不依赖 apartment）。
//!
//! 节拍（goal E1）：网络/电量 30s 轮询；音量靠滑条回调即时推送（注册失败才
//! 降级 500ms 轻量查询）；端点列表只在面板打开/设备事件/手动刷新时重建；
//! 设备通知洪水（E0 实测 169 条/6s）按 FriendlyName 过滤并 ≥200ms 去抖。
//!
//! 隐私：SSID、设备名只存内存快照，**不落盘、不进日志**——本模块所有错误输出
//! 只带 HRESULT，不带任何名称/id。
//!
//! 关键裁决（E0 真机，照抄不要再猜）：
//! - `CLSID_MMDeviceEnumerator` 在 windows 0.62.2 无常量，手写 GUID（SDK 头核实）；
//! - IPolicyConfig 必须 `CoCreateInstance(CLSID_PolicyConfigClient {870AF99C-…})`
//!   + IID `{F8679F50-850A-41CF-9C72-430F290290C8}`，SetDefaultEndpoint 是 slot13，
//!   调前先 slot3 `GetMixFormat` 验证布局，逐角色写、部分失败回滚已设角色；
//! - 三角色默认设备可以是三个不同 id，切换语义是「目标 id 写进三角色」，禁止假设相同；
//! - 电量充电只认 `BatteryFlag` bit8，不凭插电；`percent=255` 是未知不是 0%。

#![allow(non_snake_case)]

use std::ffi::c_void;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use windows_core::{implement, Interface, GUID, HRESULT, IUnknown, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE, EDataFlow, ERole, IMMDevice, IMMDeviceEnumerator,
    IMMNotificationClient, IMMNotificationClient_Impl, eCapture, eCommunications, eConsole,
    eMultimedia, eRender, DEVICE_STATE_ACTIVE,
};
use windows::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST,
    GAA_FLAG_SKIP_UNICAST,
};
use windows::Win32::NetworkManagement::WiFi::{
    WlanCloseHandle, WlanConnect, WlanDeleteProfile, WlanDisconnect, WlanEnumInterfaces,
    WlanFreeMemory, WlanGetAvailableNetworkList, WlanOpenHandle, WlanQueryInterface,
    WlanRegisterNotification, WlanScan, WlanSetProfile, DOT11_AUTH_ALGO_80211_OPEN,
    DOT11_AUTH_ALGO_RSNA_PSK, DOT11_AUTH_ALGO_WPA3_SAE, DOT11_AUTH_ALGO_WPA_PSK,
    DOT11_CIPHER_ALGO_CCMP, DOT11_CIPHER_ALGO_CCMP_256, DOT11_CIPHER_ALGO_GCMP,
    DOT11_CIPHER_ALGO_GCMP_256, DOT11_CIPHER_ALGO_NONE, DOT11_CIPHER_ALGO_TKIP, DOT11_SSID,
    L2_NOTIFICATION_DATA, WLAN_AVAILABLE_NETWORK_CONNECTED, WLAN_AVAILABLE_NETWORK_HAS_PROFILE,
    WLAN_AVAILABLE_NETWORK_LIST, WLAN_CONNECTION_ATTRIBUTES, WLAN_CONNECTION_NOTIFICATION_DATA,
    WLAN_CONNECTION_PARAMETERS, WLAN_INTERFACE_INFO_LIST, WLAN_NOTIFICATION_SOURCE_ACM,
    WLAN_NOTIFICATION_SOURCE_NONE, WLAN_PROFILE_USER, WLAN_REASON_CODE_ASSOCIATION_TIMEOUT,
    WLAN_REASON_CODE_DISCONNECT_TIMEOUT, WLAN_REASON_CODE_KEY_MISMATCH,
    WLAN_REASON_CODE_MSMSEC_AUTH_START_TIMEOUT, WLAN_REASON_CODE_MSMSEC_AUTH_SUCCESS_TIMEOUT,
    WLAN_REASON_CODE_MSMSEC_CAPABILITY_PROFILE_AUTH,
    WLAN_REASON_CODE_MSMSEC_CAPABILITY_PROFILE_CIPHER,
    WLAN_REASON_CODE_MSMSEC_G1_MISSING_GRP_KEY, WLAN_REASON_CODE_MSMSEC_G1_MISSING_KEY_DATA,
    WLAN_REASON_CODE_MSMSEC_KEY_START_TIMEOUT, WLAN_REASON_CODE_MSMSEC_KEY_SUCCESS_TIMEOUT,
    WLAN_REASON_CODE_MSMSEC_M2_MISSING_IE, WLAN_REASON_CODE_MSMSEC_M2_MISSING_KEY_DATA,
    WLAN_REASON_CODE_MSMSEC_M3_MISSING_IE, WLAN_REASON_CODE_MSMSEC_M3_MISSING_KEY_DATA,
    WLAN_REASON_CODE_MSMSEC_M3_TOO_MANY_RSNIE, WLAN_REASON_CODE_MSMSEC_PROFILE_KEY_LENGTH,
    WLAN_REASON_CODE_MSMSEC_PROFILE_KEYMATERIAL_CHAR,
    WLAN_REASON_CODE_MSMSEC_PROFILE_PASSPHRASE_CHAR, WLAN_REASON_CODE_MSMSEC_PROFILE_PSK_LENGTH,
    WLAN_REASON_CODE_MSMSEC_PROFILE_UNSUPPORTED_AUTH,
    WLAN_REASON_CODE_MSMSEC_PROFILE_UNSUPPORTED_CIPHER,
    WLAN_REASON_CODE_MSMSEC_PSK_MISMATCH_SUSPECTED, WLAN_REASON_CODE_NETWORK_NOT_AVAILABLE,
    WLAN_REASON_CODE_NO_VISIBLE_AP, WLAN_REASON_CODE_SECURITY_TIMEOUT,
    WLAN_REASON_CODE_SUCCESS, WLAN_REASON_CODE_UNSUPPORTED_SECURITY_SET,
    WLAN_REASON_CODE_UNSUPPORTED_SECURITY_SET_BY_OS, dot11_BSS_type_any,
    dot11_BSS_type_infrastructure,
    wlan_connection_mode_discovery_unsecure, wlan_connection_mode_profile,
    wlan_intf_opcode_current_connection, wlan_interface_state_connected,
    wlan_notification_acm_connection_attempt_fail, wlan_notification_acm_connection_complete,
};
use windows::Win32::Networking::NetworkListManager::{
    IEnumNetworkConnections, INetworkConnection, INetworkListManager, NetworkListManager,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Variant::{VARENUM, VT_BSTR, VT_LPWSTR};

// ------------------------------------------------------------------ 状态类型

/// 一个音频端点（UI 列表行）。
#[derive(Debug, Clone, PartialEq)]
pub struct AudioEndpoint {
    /// 系统端点 id（只存内存，不落盘不进日志）
    pub id: String,
    pub name: String,
    pub is_input: bool,
    /// 是否是该 flow 的默认设备（eConsole 口径，与任务栏音量图标跟随的那个一致）
    pub is_default: bool,
}

/// 网络状态（合成结果；采样全失败是 Unknown，不冒充离线）。
#[derive(Debug, Clone, PartialEq, Default)]
pub enum NetState {
    /// 所有探测路径都失败/未定
    #[default]
    Unknown,
    /// 确定无连接
    Offline,
    Wifi {
        /// 当前 SSID；取不到时 None（UI 显示「Wi-Fi（网络名不可用）」）
        ssid: Option<String>,
    },
    Ethernet {
        /// 连接名（NLM 网络名）；取不到时 None
        name: Option<String>,
    },
}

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
    matches!(auth, WifiAuth::WpaPsk | WifiAuth::Wpa2Psk | WifiAuth::Wpa3Sae)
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
pub fn validate_wifi_password(password: &str, auth: WifiAuth) -> std::result::Result<(), &'static str> {
    if !wifi_password_supported(auth) {
        return Err("此网络加密方式暂不支持");
    }
    if !password.chars().all(|c| c.is_ascii() && !c.is_ascii_control()) {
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
        WifiAuth::Wpa2Psk => ("WPA2PSK", if cipher == WifiCipher::Tkip { "TKIP" } else { "AES" }),
        WifiAuth::WpaPsk => ("WPAPSK", if cipher == WifiCipher::Tkip { "TKIP" } else { "AES" }),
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

/// 音频子状态（快照的一部分）。
#[derive(Debug, Clone, Default)]
pub struct AudioState {
    /// worker 已起来且枚举器可用
    pub ready: bool,
    /// 当前默认输出设备名（面板头部的「当前设备」）
    pub out_name: Option<String>,
    pub in_name: Option<String>,
    pub out_id: Option<String>,
    pub in_id: Option<String>,
    /// 默认输出主音量 0..1；None = 还没读到过
    pub volume: Option<f32>,
    pub muted: bool,
    /// 面板打开时才填的完整列表（outputs/inputs 同为该 flow 的 ACTIVE 端点）
    pub outputs: Vec<AudioEndpoint>,
    pub inputs: Vec<AudioEndpoint>,
    /// 完整列表是否已建（建过之后设备事件会保持新鲜；没建过则继续不建，省 COM 调用）
    pub endpoints_loaded: bool,
    /// IPolicyConfig 配对路径是否可用；验证失败后置 false，面板据此隐藏设备行走降级
    pub switch_supported: bool,
    /// 音量回调是否注册成功（false = 走 500ms 兜底轮询）
    pub callback_ok: bool,
}

/// 全状态快照（worker 写、绘制侧读；clone 出来用，不跨线程传 COM 对象）。
#[derive(Debug, Clone, Default)]
pub struct SysSnapshot {
    pub audio: AudioState,
    pub net: NetState,
    pub power: PowerState,
    /// 无线网络页（WLAN 扫描结果；只在打开网络面板时刷新）
    pub wifi: WifiState,
    /// 每次有效更新 +1（面板据此感知命令完成/外部变化）
    pub seq: u64,
    /// 最近一条命令的失败提示（固定文案，不带设备名）：「切换失败」/「音量设置失败」等
    pub last_error: Option<String>,
}

// ------------------------------------------------------------------ 纯逻辑

/// 电量原始字段 → [`PowerState`]（goal E1 口径，E0 §2.4 实测语义）。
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
            PowerState { percent: Some(p), ..next }
        }
        _ => next,
    }
}

/// 低电量判定（E2 红色 `danger` 口径）：≤20% 且未在充电；未知百分比不算。
pub fn is_low_battery(p: &PowerState) -> bool {
    matches!(p.percent, Some(v) if v <= 20) && !p.charging
}

/// 音量档位（E3 阈值，边界在此钉住）：0=静音，1=低（<33%），2=中（33–66%），3=高（>66%）。
pub fn volume_tier(volume: f32, muted: bool) -> u8 {
    if muted || volume <= 0.0 {
        return 0;
    }
    if volume < 0.33 {
        1
    } else if volume <= 0.66 {
        2
    } else {
        3
    }
}

/// 适配器是否虚拟/要过滤（loopback/蓝牙/Hyper-V/TAP/Wi-Fi Direct 都不许冒充物理网卡）。
pub fn is_virtual_adapter(desc: &str, friendly: &str) -> bool {
    let hay = format!("{desc} {friendly}").to_lowercase();
    ["virtual", "hyper-v", "tap", "bluetooth", "wi-fi direct", "loopback"]
        .iter()
        .any(|k| hay.contains(k))
}

/// 气泡文案（goal E2 原文口径；音频需要名字，放在 cards 侧拼，这里只给网络/电量）。
pub fn net_bubble_text(net: &NetState) -> String {
    match net {
        NetState::Unknown => "网络状态未知".into(),
        NetState::Offline => "未连接".into(),
        NetState::Wifi { ssid: Some(s) } => format!("Wi-Fi · {s}"),
        NetState::Wifi { ssid: None } => "Wi-Fi（网络名不可用）".into(),
        NetState::Ethernet { name: Some(n) } => format!("有线 · {n}"),
        NetState::Ethernet { name: None } => "有线".into(),
    }
}

pub fn power_bubble_text(p: &PowerState) -> String {
    if p.has_battery != Some(true) {
        return String::new();
    }
    match p.percent {
        Some(v) if p.charging => format!("{v}% · 充电中"),
        Some(v) => format!("{v}%"),
        None => "电量未知".into(),
    }
}

// ------------------------------------------------------------------ 命令/回调通道

/// 绘制侧 → worker 的命令。
pub enum SysCmd {
    /// 设默认输出主音量（0..1，worker 内钳位；UI 已节流，这里只执行并回读校准）
    SetVolume(f32),
    SetMuted(bool),
    /// 切换默认设备（flow 由 is_input 决定；三角色全写，部分失败回滚）
    SetDefault { id: String, is_input: bool },
    /// 重建端点列表（面板打开时发；之后设备事件保持新鲜）
    RefreshDevices,
    /// 立刻重采网络+电量（面板打开/手动刷新时用；常规 30s 轮询也在 worker 里）
    RefreshNetPower,
    /// 扫描并重读可用 Wi-Fi 列表（网络面板打开时发）
    RefreshWifi,
    /// 连接指定 Wi-Fi（已有配置走 profile；开放网络走 discovery_unsecure）
    ConnectWifi {
        ssid: String,
        profile: Option<String>,
        secured: bool,
    },
    /// 用「SSID + 密码」为没有保存配置的个人认证网络新建配置并发起连接。
    /// 密码只走命令通道到 worker，不进快照、不落盘、不写日志。
    ConnectWifiWithPassword {
        ssid: String,
        password: String,
        auth: WifiAuth,
        cipher: WifiCipher,
    },
    /// 断开当前 Wi-Fi（保留系统里已保存的配置）。
    DisconnectWifi,
    Shutdown,
}

#[derive(Clone)]
enum CbMsg {
    /// 音量/静音被外部改动（任务栏/媒体键）：回调已带新值，worker 直接入快照
    Volume { volume: f32, muted: bool },
    /// 默认设备变了 / 设备增删 / 状态变化 / 名字属性变了：去抖后重读
    DevicesDirty,
    /// WLAN ACM 通知：只转发连接完成 / 尝试失败两种，带原因码和 SSID 供 worker 对账。
    WifiResult { code: u32, reason: u32, ssid: String },
}

/// 绘制侧句柄：发命令 + 读快照。`Drop` 时尽力停 worker（正常退出走 [`SysHandle::shutdown`]）。
pub struct SysHandle {
    tx: Option<mpsc::Sender<SysCmd>>,
    snap: Arc<Mutex<SysSnapshot>>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl SysHandle {
    /// 起 worker 并立刻开采一次首帧（快照在 100ms 级内被填上；失败路径也返回可用句柄）。
    pub fn start() -> Self {
        let snap = Arc::new(Mutex::new(SysSnapshot::default()));
        let (tx, rx) = mpsc::channel::<SysCmd>();
        let (cb_tx, cb_rx) = mpsc::channel::<CbMsg>();
        let snap_w = snap.clone();
        let join = std::thread::Builder::new()
            .name("sysstatus".into())
            .spawn(move || worker_main(rx, cb_rx, cb_tx, snap_w))
            .ok();
        Self {
            tx: Some(tx),
            snap,
            join,
        }
    }

    pub fn snapshot(&self) -> SysSnapshot {
        self.snap.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn send(&self, cmd: SysCmd) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(cmd);
        }
    }

    pub fn set_volume(&self, v: f32) {
        self.send(SysCmd::SetVolume(v.clamp(0.0, 1.0)));
    }

    pub fn set_muted(&self, m: bool) {
        self.send(SysCmd::SetMuted(m));
    }

    pub fn set_default(&self, id: &str, is_input: bool) {
        self.send(SysCmd::SetDefault {
            id: id.to_string(),
            is_input,
        });
    }

    pub fn refresh_devices(&self) {
        self.send(SysCmd::RefreshDevices);
    }

    pub fn refresh_net_power(&self) {
        self.send(SysCmd::RefreshNetPower);
    }

    pub fn refresh_wifi(&self) {
        self.send(SysCmd::RefreshWifi);
    }

    pub fn connect_wifi(&self, ssid: &str, profile: Option<&str>, secured: bool) {
        self.send(SysCmd::ConnectWifi {
            ssid: ssid.to_string(),
            profile: profile.map(str::to_string),
            secured,
        });
    }

    pub fn connect_wifi_with_password(
        &self,
        ssid: &str,
        password: &str,
        auth: WifiAuth,
        cipher: WifiCipher,
    ) {
        self.send(SysCmd::ConnectWifiWithPassword {
            ssid: ssid.to_string(),
            password: password.to_string(),
            auth,
            cipher,
        });
    }

    pub fn disconnect_wifi(&self) {
        self.send(SysCmd::DisconnectWifi);
    }

    /// 停 worker（注销回调→drop→CoUninitialize 在 worker 内按 E0 顺序做）并 join。
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(SysCmd::Shutdown);
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for SysHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

// ------------------------------------------------------------------ 小工具（照 E0 探针）

/// windows 0.62.2 无此常量；GUID 在 SDK `um\mmdeviceapi.h` 核实（见 bench-e0-report #1）。
const CLSID_MMDEVICEENUMERATOR: GUID = GUID::from_u128(0xbcde0395_e52f_467c_8e3d_c4579291692e);
/// IPolicyConfig（Win7+ 配对）：CLSID 与 IID 必须配对，枚举器 QI 整条路 E_NOINTERFACE（E0 #8/#9/#10）。
const CLSID_POLICYCONFIGCLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
const IID_IPOLICYCONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

fn wide_str(p: *const u16) -> String {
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

fn fmt_guid(g: &GUID) -> String {
    format!(
        "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        g.data1, g.data2, g.data3, g.data4[0], g.data4[1], g.data4[2], g.data4[3], g.data4[4],
        g.data4[5], g.data4[6], g.data4[7]
    )
}

/// 适配器 GUID 三处写法对齐用：去花括号、统一大写（AdapterName 是 `{5E10…}`，NLM/WLAN 是裸 GUID）。
fn norm_guid(s: &str) -> String {
    s.trim().trim_matches(|c| c == '{' || c == '}').to_uppercase()
}

fn device_id(dev: &IMMDevice) -> Option<String> {
    match unsafe { dev.GetId() } {
        Ok(p) => {
            let s = wide_str(p.0);
            unsafe { CoTaskMemFree(Some(p.0 as *mut c_void)) };
            Some(s)
        }
        Err(_) => None,
    }
}

fn device_name(dev: &IMMDevice) -> Option<String> {
    let store = unsafe { dev.OpenPropertyStore(STGM_READ) }.ok()?;
    let mut pv = unsafe { store.GetValue(&PKEY_Device_FriendlyName) }.ok()?;
    let vt: VARENUM = unsafe { pv.Anonymous.Anonymous.vt };
    let name = if vt == VT_LPWSTR {
        wide_str(unsafe { pv.Anonymous.Anonymous.Anonymous.pwszVal }.0)
    } else if vt == VT_BSTR {
        let b = unsafe { &*pv.Anonymous.Anonymous.Anonymous.bstrVal };
        wide_str(b.as_ptr())
    } else {
        String::new()
    };
    let _ = unsafe { PropVariantClear(&mut pv) };
    if name.is_empty() {
        None
    } else {
        Some(name)
    }
}

fn read_volume(ep: &IAudioEndpointVolume) -> (Option<f32>, Option<bool>) {
    let v = unsafe { ep.GetMasterVolumeLevelScalar() }.ok();
    let m = unsafe { ep.GetMute() }.ok().map(|b| b.0 != 0);
    (v, m)
}

// IPolicyConfig 手写 vtable（无 windows-rs 绑定，E0 §2.2 台架移植）
type GetMixFormatFn = unsafe extern "system" fn(*mut c_void, PCWSTR, *mut *mut c_void) -> HRESULT;
type SetDefaultFn = unsafe extern "system" fn(*mut c_void, PCWSTR, ERole) -> HRESULT;

fn vtbl_slot<T>(obj: *mut c_void, idx: usize) -> T {
    unsafe {
        let vtbl = *(obj as *const *const usize);
        let p = *vtbl.add(idx);
        std::mem::transmute_copy(&p)
    }
}

/// CoCreate IPolicyConfig 并用 slot3 GetMixFormat 验证布局；验证不过返回 None（绝不盲调 slot13）。
fn policy_open(probe_id: &str) -> Option<*mut c_void> {
    let unk: IUnknown =
        unsafe { CoCreateInstance(&CLSID_POLICYCONFIGCLIENT, None, CLSCTX_ALL) }.ok()?;
    let mut out: *mut c_void = std::ptr::null_mut();
    let vtbl = Interface::vtable(&unk);
    let hr = unsafe { (vtbl.QueryInterface)(Interface::as_raw(&unk), &IID_IPOLICYCONFIG, &mut out) };
    if hr.0 != 0 || out.is_null() {
        return None;
    }
    // 护栏：GetMixFormat 成功才认这对象是预期布局（E0 实测 Vista 布局在此返回 NOT_SUPPORTED）
    let wide: Vec<u16> = probe_id.encode_utf16().chain(std::iter::once(0)).collect();
    let f: GetMixFormatFn = vtbl_slot(out, 3);
    let mut fmt_ptr: *mut c_void = std::ptr::null_mut();
    let hr = unsafe { f(out, PCWSTR(wide.as_ptr()), &mut fmt_ptr) };
    if hr.0 == 0 && !fmt_ptr.is_null() {
        unsafe { CoTaskMemFree(Some(fmt_ptr)) };
        Some(out)
    } else {
        unsafe {
            let u = IUnknown::from_raw(out);
            drop(u);
        }
        None
    }
}

fn policy_set(obj: *mut c_void, id: &str, role: ERole) -> bool {
    let wide: Vec<u16> = id.encode_utf16().chain(std::iter::once(0)).collect();
    let f: SetDefaultFn = vtbl_slot(obj, 13);
    unsafe { f(obj, PCWSTR(wide.as_ptr()), role) }.0 == 0
}

fn policy_release(obj: *mut c_void) {
    if !obj.is_null() {
        unsafe {
            let u = IUnknown::from_raw(obj);
            drop(u);
        }
    }
}

// ------------------------------------------------------------------ 回调实现（只投递数值/置脏，绝不回写音量）

#[implement(IAudioEndpointVolumeCallback)]
struct VolCb {
    tx: mpsc::Sender<CbMsg>,
}

impl IAudioEndpointVolumeCallback_Impl for VolCb_Impl {
    fn OnNotify(&self, pnotify: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows_core::Result<()> {
        if !pnotify.is_null() {
            let d = unsafe { &*pnotify };
            let _ = self.tx.send(CbMsg::Volume {
                volume: d.fMasterVolume,
                muted: d.bMuted.0 != 0,
            });
        }
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct NotifCb {
    tx: mpsc::Sender<CbMsg>,
}

impl IMMNotificationClient_Impl for NotifCb_Impl {
    fn OnDeviceStateChanged(
        &self,
        _pwstrdeviceid: &PCWSTR,
        _dwnewstate: DEVICE_STATE,
    ) -> windows_core::Result<()> {
        let _ = self.tx.send(CbMsg::DevicesDirty);
        Ok(())
    }
    fn OnDeviceAdded(&self, _pwstrdeviceid: &PCWSTR) -> windows_core::Result<()> {
        let _ = self.tx.send(CbMsg::DevicesDirty);
        Ok(())
    }
    fn OnDeviceRemoved(&self, _pwstrdeviceid: &PCWSTR) -> windows_core::Result<()> {
        let _ = self.tx.send(CbMsg::DevicesDirty);
        Ok(())
    }
    fn OnDefaultDeviceChanged(
        &self,
        _flow: EDataFlow,
        _role: ERole,
        _pwstrdefaultdeviceid: &PCWSTR,
    ) -> windows_core::Result<()> {
        let _ = self.tx.send(CbMsg::DevicesDirty);
        Ok(())
    }
    fn OnPropertyValueChanged(
        &self,
        _pwstrdeviceid: &PCWSTR,
        key: &windows::Win32::Foundation::PROPERTYKEY,
    ) -> windows_core::Result<()> {
        // 洪水过滤（E0 #7）：只有 FriendlyName 变了才值得重读，其余属性通知一律丢弃
        if key.fmtid == PKEY_Device_FriendlyName.fmtid && key.pid == PKEY_Device_FriendlyName.pid {
            let _ = self.tx.send(CbMsg::DevicesDirty);
        }
        Ok(())
    }
}

// ------------------------------------------------------------------ 网络/电量采样（纯系统调用段）

fn sample_power() -> Option<PowerState> {
    let mut st = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut st) }.ok()?;
    Some(interpret_power(
        st.ACLineStatus,
        st.BatteryFlag,
        st.BatteryLifePercent,
    ))
}

struct AdapterInfo {
    guid_norm: String,
    if_type: u32,
    up: bool,
    virtual_: bool,
}

fn sample_adapters() -> Option<Vec<AdapterInfo>> {
    let mut size: u32 = 0;
    let rc1 = unsafe {
        GetAdaptersAddresses(
            0,
            windows::Win32::NetworkManagement::IpHelper::GET_ADAPTERS_ADDRESSES_FLAGS(0),
            None,
            None,
            &mut size,
        )
    };
    if size == 0 {
        return None;
    }
    let _ = rc1;
    let words = ((size as usize) + 7) / 8;
    let mut buf: Vec<usize> = vec![0; words];
    let ptr = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
    let flags = GAA_FLAG_SKIP_UNICAST | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
    let mut size2: u32 = size;
    let rc2 = unsafe { GetAdaptersAddresses(0, flags, None, Some(ptr), &mut size2) };
    if rc2 != 0 {
        return None;
    }
    let mut out = Vec::new();
    unsafe {
        let mut cur = ptr;
        let mut guard = 0;
        while !cur.is_null() && guard < 64 {
            let a = &*cur;
            let name_bytes = a.AdapterName.0;
            let mut name = String::new();
            let mut i = 0;
            while i < 256 {
                let c = *name_bytes.add(i);
                if c == 0 {
                    break;
                }
                name.push(c as char);
                i += 1;
            }
            let desc = wide_str(a.Description.0);
            let friendly = wide_str(a.FriendlyName.0);
            out.push(AdapterInfo {
                guid_norm: norm_guid(&name),
                if_type: a.IfType,
                up: a.OperStatus.0 == 1,
                virtual_: is_virtual_adapter(&desc, &friendly),
            });
            cur = a.Next;
            guard += 1;
        }
    }
    Some(out)
}

/// WLAN 当前连接：返回 (接口 GUID 规范化, SSID)。任何一步失败 → (None, None)。
fn sample_wlan_ssid() -> (Option<String>, Option<String>) {
    unsafe {
        let mut negotiated: u32 = 0;
        let mut handle = windows::Win32::Foundation::HANDLE(std::ptr::null_mut());
        if WlanOpenHandle(2, None, &mut negotiated, &mut handle) != 0 {
            return (None, None);
        }
        let mut result = (None, None);
        let mut list_ptr: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        if WlanEnumInterfaces(handle, None, &mut list_ptr) == 0 && !list_ptr.is_null() {
            let n = (*list_ptr).dwNumberOfItems;
            for i in 0..n {
                let info = (*list_ptr).InterfaceInfo.as_ptr().add(i as usize);
                let guid = (*info).InterfaceGuid;
                let mut size: u32 = 0;
                let mut data: *mut c_void = std::ptr::null_mut();
                let rc = WlanQueryInterface(
                    handle,
                    &guid,
                    wlan_intf_opcode_current_connection,
                    None,
                    &mut size,
                    &mut data,
                    None,
                );
                if rc == 0 && !data.is_null() {
                    let attrs = &*(data as *const WLAN_CONNECTION_ATTRIBUTES);
                    if attrs.isState == wlan_interface_state_connected {
                        let assoc = &attrs.wlanAssociationAttributes;
                        let len = (assoc.dot11Ssid.uSSIDLength as usize).min(32);
                        let ssid =
                            String::from_utf8_lossy(&assoc.dot11Ssid.ucSSID[..len]).into_owned();
                        result = (Some(norm_guid(&fmt_guid(&guid))), Some(ssid));
                        WlanFreeMemory(data);
                        break;
                    }
                    WlanFreeMemory(data);
                }
            }
            WlanFreeMemory(list_ptr as *const c_void);
        }
        let _ = WlanCloseHandle(handle, None);
        result
    }
}

/// NLM 当前已连接的连接：(adapter GUID 规范化, 网络名)。无连接/失败 → 空 Vec。
fn sample_nlm_connections() -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    let mgr: INetworkListManager =
        match unsafe { CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL) } {
            Ok(m) => m,
            Err(_) => return out,
        };
    let en: IEnumNetworkConnections = match unsafe { mgr.GetNetworkConnections() } {
        Ok(e) => e,
        Err(_) => return out,
    };
    let mut guard = 0;
    loop {
        let mut arr: [Option<INetworkConnection>; 1] = [None];
        let mut fetched: u32 = 0;
        match unsafe { en.Next(&mut arr, Some(&mut fetched)) } {
            Ok(()) => {
                if fetched == 0 || arr[0].is_none() {
                    break;
                }
                let conn = arr[0].take().unwrap();
                let connected = unsafe { conn.IsConnected() }
                    .map(|b| b.0 != 0)
                    .unwrap_or(false);
                if connected {
                    let guid = unsafe { conn.GetAdapterId() }
                        .map(|g| norm_guid(&fmt_guid(&g)))
                        .unwrap_or_default();
                    let name = unsafe { conn.GetNetwork() }.ok().and_then(|net| {
                        unsafe { net.GetName() }
                            .map(|b| wide_str(b.as_ptr()))
                            .ok()
                            .filter(|s| !s.is_empty())
                    });
                    out.push((guid, name));
                }
            }
            Err(_) => break,
        }
        guard += 1;
        if guard > 32 {
            break;
        }
    }
    out
}

/// 三路合成（E0 §4 口径）：IP Helper 定类型（过滤虚拟）→ NLM 定名 → WLAN 定 SSID。
/// 有物理以太网 Up 优先有线；否则 Wi-Fi（WLAN 已连接或 802.11 适配器 Up）；
/// 都无但至少一路探测成功过 → Offline；全失败 → Unknown。
fn sample_net() -> NetState {
    let adapters = sample_adapters();
    let (wlan_guid, ssid) = sample_wlan_ssid();
    let conns = sample_nlm_connections();
    let nlm_name_for = |guid_norm: &str| -> Option<String> {
        conns
            .iter()
            .find(|(g, _)| !guid_norm.is_empty() && g == guid_norm)
            .and_then(|(_, n)| n.clone())
    };
    if let Some(list) = &adapters {
        // 物理以太网 Up（ifType 6，非虚拟）
        for a in list.iter().filter(|a| a.up && a.if_type == 6 && !a.virtual_) {
            return NetState::Ethernet {
                name: nlm_name_for(&a.guid_norm),
            };
        }
        // Wi-Fi：WLAN 已连接优先（SSID 可信），否则看 802.11 适配器 Up 没 Up
        let wifi_up = list.iter().any(|a| a.up && a.if_type == 71 && !a.virtual_);
        if ssid.is_some() {
            return NetState::Wifi { ssid };
        }
        if wifi_up {
            let name = wlan_guid.as_deref().and_then(nlm_name_for);
            return NetState::Wifi { ssid: name };
        }
        return NetState::Offline;
    }
    // IP Helper 整路失败：WLAN SSID 在就报 Wi-Fi，NLM 有连接就报出去，其余 Unknown
    if ssid.is_some() {
        return NetState::Wifi { ssid };
    }
    if let Some((_, name)) = conns.first() {
        return NetState::Ethernet { name: name.clone() };
    }
    NetState::Unknown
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
unsafe fn pick_wlan_interface(list_ptr: *const WLAN_INTERFACE_INFO_LIST) -> Option<GUID> {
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
fn sample_wifi(scan: bool) -> WifiState {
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
                    if name.is_empty() { None } else { Some(name) }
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

/// 发起 Wi-Fi 连接（同步只取 WlanConnect 的返回码；真正关联结果由后续追采的快照体现）。
fn connect_wlan(ssid: &str, profile: Option<&str>, secured: bool) -> std::result::Result<(), &'static str> {
    let kind = wifi_connect_kind(profile.is_some(), secured);
    if kind == WifiConnectKind::NeedPassword {
        return Err("该 Wi-Fi 需要密码");
    }
    if ssid.is_empty() || ssid.len() > 32 {
        return Err("连接失败");
    }
    unsafe {
        let mut negotiated: u32 = 0;
        let mut handle = windows::Win32::Foundation::HANDLE(std::ptr::null_mut());
        if WlanOpenHandle(2, None, &mut negotiated, &mut handle) != 0 {
            return Err("连接失败");
        }
        let mut list_ptr: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
        let rc = WlanEnumInterfaces(handle, None, &mut list_ptr);
        if rc != 0 || list_ptr.is_null() {
            let _ = WlanCloseHandle(handle, None);
            return Err("连接失败");
        }
        let Some(guid) = pick_wlan_interface(list_ptr) else {
            WlanFreeMemory(list_ptr as *const c_void);
            let _ = WlanCloseHandle(handle, None);
            return Err("未检测到无线网卡");
        };
        WlanFreeMemory(list_ptr as *const c_void);

        let mut raw_ssid = DOT11_SSID { uSSIDLength: 0, ucSSID: [0u8; 32] };
        let bytes = ssid.as_bytes();
        raw_ssid.uSSIDLength = bytes.len() as u32;
        raw_ssid.ucSSID[..bytes.len()].copy_from_slice(bytes);
        let profile_wide: Vec<u16> = profile
            .unwrap_or("")
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let (mode, str_profile, p_ssid, bss_type) = match kind {
            WifiConnectKind::SavedProfile => (
                wlan_connection_mode_profile,
                PCWSTR(profile_wide.as_ptr()),
                std::ptr::null_mut(),
                dot11_BSS_type_any,
            ),
            _ => (
                wlan_connection_mode_discovery_unsecure,
                PCWSTR::null(),
                &mut raw_ssid as *mut DOT11_SSID,
                dot11_BSS_type_infrastructure,
            ),
        };
        let params = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: mode,
            strProfile: str_profile,
            pDot11Ssid: p_ssid,
            pDesiredBssidList: std::ptr::null_mut(),
            dot11BssType: bss_type,
            dwFlags: 0,
        };
        let rc = WlanConnect(handle, &guid, &params, None);
        let _ = WlanCloseHandle(handle, None);
        if rc == 0 {
            Ok(())
        } else {
            Err("连接失败")
        }
    }
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 打开 WLAN 客户端并选出要操作的接口（优先已连接的，否则第一个）。
unsafe fn open_wifi_client(
) -> std::result::Result<(windows::Win32::Foundation::HANDLE, GUID), &'static str> {
    let mut negotiated: u32 = 0;
    let mut handle = windows::Win32::Foundation::HANDLE(std::ptr::null_mut());
    if WlanOpenHandle(2, None, &mut negotiated, &mut handle) != 0 {
        return Err("WLAN 服务不可用");
    }
    let mut list_ptr: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
    let rc = WlanEnumInterfaces(handle, None, &mut list_ptr);
    if rc != 0 || list_ptr.is_null() {
        let _ = WlanCloseHandle(handle, None);
        return Err("无法读取 Wi-Fi 列表");
    }
    let picked = pick_wlan_interface(list_ptr);
    WlanFreeMemory(list_ptr as *const c_void);
    match picked {
        Some(guid) => Ok((handle, guid)),
        None => {
            let _ = WlanCloseHandle(handle, None);
            Err("未检测到无线网卡")
        }
    }
}

/// 用「SSID + 密码」给没有保存配置的个人认证网络新建配置并立即连接。
/// 若 WlanSetProfile 成功但 WlanConnect 立刻失败，回滚刚建的配置；异步认证失败由
/// worker 收到 ACM 通知后回滚（见 [`delete_wifi_profile`]）。
fn connect_wlan_with_password(
    ssid: &str,
    password: &str,
    auth: WifiAuth,
    cipher: WifiCipher,
) -> std::result::Result<(), &'static str> {
    let xml = build_wifi_profile_xml(ssid, password, auth, cipher)?;
    unsafe {
        let (handle, guid) = open_wifi_client().map_err(|_| "连接失败")?;
        let xml_w = wide_z(&xml);
        let profile_w = wide_z(ssid);
        let mut reason: u32 = 0;
        let rc = WlanSetProfile(
            handle,
            &guid,
            WLAN_PROFILE_USER,
            PCWSTR(xml_w.as_ptr()),
            PCWSTR::null(),
            true,
            None,
            &mut reason,
        );
        if rc != 0 {
            let _ = WlanCloseHandle(handle, None);
            return Err(match wifi_failure_message(reason) {
                "密码错误，请重试" | "密码格式不正确，请重试" => "密码格式不正确，请重试",
                "此网络加密方式暂不支持" => "此网络加密方式暂不支持",
                _ => "连接失败，请重试",
            });
        }
        let params = WLAN_CONNECTION_PARAMETERS {
            wlanConnectionMode: wlan_connection_mode_profile,
            strProfile: PCWSTR(profile_w.as_ptr()),
            pDot11Ssid: std::ptr::null_mut(),
            pDesiredBssidList: std::ptr::null_mut(),
            dot11BssType: dot11_BSS_type_any,
            dwFlags: 0,
        };
        let rc = WlanConnect(handle, &guid, &params, None);
        if rc != 0 {
            let _ = WlanDeleteProfile(handle, &guid, PCWSTR(profile_w.as_ptr()), None);
            let _ = WlanCloseHandle(handle, None);
            return Err("连接失败，请重试");
        }
        let _ = WlanCloseHandle(handle, None);
    }
    Ok(())
}

/// 删除本面板刚建出来的 profile（认证失败 / 超时回滚用，不动用户原有配置）。
fn delete_wifi_profile(profile: &str) -> bool {
    if profile.is_empty() {
        return false;
    }
    unsafe {
        let Ok((handle, guid)) = open_wifi_client() else {
            return false;
        };
        let name_w = wide_z(profile);
        let rc = WlanDeleteProfile(handle, &guid, PCWSTR(name_w.as_ptr()), None);
        let _ = WlanCloseHandle(handle, None);
        rc == 0
    }
}

/// 断开当前 Wi-Fi（保存的配置保留，之后仍可点行重连）。
fn disconnect_wlan() -> std::result::Result<(), &'static str> {
    unsafe {
        let (handle, guid) = open_wifi_client()?;
        let rc = WlanDisconnect(handle, &guid, None);
        let _ = WlanCloseHandle(handle, None);
        if rc == 0 {
            Ok(())
        } else {
            Err("断开失败，请重试")
        }
    }
}

/// WLAN ACM 通知回调的上下文：只带一个发送端，回调里只做拷贝 + 发送，不做任何阻塞。
struct WlanNotifyCtx {
    tx: mpsc::Sender<CbMsg>,
}

unsafe extern "system" fn wlan_notify_cb(data: *mut L2_NOTIFICATION_DATA, ctx: *mut c_void) {
    if data.is_null() || ctx.is_null() {
        return;
    }
    let d = &*data;
    let code = d.NotificationCode;
    let complete = wlan_notification_acm_connection_complete.0 as u32;
    let failed = wlan_notification_acm_connection_attempt_fail.0 as u32;
    if code != complete && code != failed {
        return;
    }
    let mut reason: u32 = 0;
    let mut ssid = String::new();
    if !d.pData.is_null()
        && d.dwDataSize as usize >= std::mem::size_of::<WLAN_CONNECTION_NOTIFICATION_DATA>()
    {
        let n = &*(d.pData as *const WLAN_CONNECTION_NOTIFICATION_DATA);
        reason = n.wlanReasonCode;
        let len = (n.dot11Ssid.uSSIDLength as usize).min(32);
        ssid = String::from_utf8_lossy(&n.dot11Ssid.ucSSID[..len]).into_owned();
    }
    let tx = &(*ctx.cast::<WlanNotifyCtx>()).tx;
    let _ = tx.send(CbMsg::WifiResult { code, reason, ssid });
}

/// 常驻 WLAN 通知订阅（只订 ACM：连接完成 / 尝试失败），worker 退出时注销并关句柄。
struct WlanNotify {
    handle: windows::Win32::Foundation::HANDLE,
    ctx: *mut WlanNotifyCtx,
}

impl WlanNotify {
    fn start(tx: mpsc::Sender<CbMsg>) -> Option<Self> {
        unsafe {
            let mut negotiated: u32 = 0;
            let mut handle = windows::Win32::Foundation::HANDLE(std::ptr::null_mut());
            if WlanOpenHandle(2, None, &mut negotiated, &mut handle) != 0 {
                return None;
            }
            let ctx = Box::into_raw(Box::new(WlanNotifyCtx { tx }));
            let rc = WlanRegisterNotification(
                handle,
                WLAN_NOTIFICATION_SOURCE_ACM,
                true,
                Some(wlan_notify_cb),
                Some(ctx as *const c_void),
                None,
                None,
            );
            if rc != 0 {
                drop(Box::from_raw(ctx));
                let _ = WlanCloseHandle(handle, None);
                return None;
            }
            Some(Self { handle, ctx })
        }
    }

    fn stop(self) {
        unsafe {
            let _ = WlanRegisterNotification(
                self.handle,
                WLAN_NOTIFICATION_SOURCE_NONE,
                true,
                None,
                None,
                None,
                None,
            );
            let _ = WlanCloseHandle(self.handle, None);
            drop(Box::from_raw(self.ctx));
        }
    }
}

/// worker 里正在等待结果的一次 Wi-Fi 连接尝试。
struct WifiAttempt {
    target: String,
    /// 密码直连时本面板新建的 profile 名；失败/超时要删掉，避免留下坏配置
    created_profile: Option<String>,
    started: Instant,
}

/// 连接失败/成功/超时后的落定追采：关联失败后 Windows 往往还会自动重连回原网络，
/// 多追几拍让列表的 connected 标记与顶部连接方式尽快跟上，不留旧状态。
fn wifi_settle_followups(t: Instant) -> (Vec<Instant>, Vec<Instant>) {
    let net = vec![
        t + Duration::from_millis(300),
        t + Duration::from_millis(800),
        t + Duration::from_millis(1800),
        t + Duration::from_millis(3200),
        t + Duration::from_millis(5000),
        t + Duration::from_millis(7500),
    ];
    let wifi = vec![
        t + Duration::from_millis(500),
        t + Duration::from_millis(1200),
        t + Duration::from_millis(2500),
        t + Duration::from_millis(4200),
        t + Duration::from_millis(6500),
        t + Duration::from_millis(9000),
    ];
    (net, wifi)
}

// ------------------------------------------------------------------ worker

fn endpoints_of(
    enumerator: &IMMDeviceEnumerator,
    flow: EDataFlow,
    is_input: bool,
) -> Vec<AudioEndpoint> {
    let mut out = Vec::new();
    let default_id = unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }
        .ok()
        .and_then(|d| device_id(&d))
        .unwrap_or_default();
    let coll = match unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) } {
        Ok(c) => c,
        Err(_) => return out,
    };
    let cnt = unsafe { coll.GetCount() }.unwrap_or(0);
    for i in 0..cnt {
        let dev = match unsafe { coll.Item(i) } {
            Ok(d) => d,
            Err(_) => continue,
        };
        let id = device_id(&dev).unwrap_or_default();
        out.push(AudioEndpoint {
            is_default: !default_id.is_empty() && id == default_id,
            name: device_name(&dev).unwrap_or_else(|| "未知设备".into()),
            id,
            is_input,
        });
    }
    out
}

struct Worker {
    enumerator: Option<IMMDeviceEnumerator>,
    ep: Option<IAudioEndpointVolume>,
    ep_device_id: String,
    vol_cb: Option<IAudioEndpointVolumeCallback>,
    notif_cb: Option<IMMNotificationClient>,
    vol_registered: bool,
    notif_registered: bool,
    endpoints_loaded: bool,
}

impl Worker {
    fn snap_update(&self, snap: &Arc<Mutex<SysSnapshot>>, f: impl FnOnce(&mut SysSnapshot)) {
        if let Ok(mut s) = snap.lock() {
            f(&mut s);
            s.seq = s.seq.wrapping_add(1);
        }
    }

    fn bind_default_render(
        &mut self,
        snap: &Arc<Mutex<SysSnapshot>>,
        cb_tx: &mpsc::Sender<CbMsg>,
    ) {
        let Some(enumerator) = &self.enumerator else {
            return;
        };
        let dev = match unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) } {
            Ok(d) => d,
            Err(hr) => {
                eprintln!("[sysstatus] GetDefaultAudioEndpoint(render) failed 0x{:08X}", hr.code().0 as u32);
                return;
            }
        };
        let id = device_id(&dev).unwrap_or_default();
        let name = device_name(&dev);
        if id == self.ep_device_id && self.ep.is_some() {
            // 同设备：只刷新名字（可能刚被改名）
            self.snap_update(snap, |s| {
                s.audio.out_id = Some(id.clone());
                if let Some(n) = name {
                    s.audio.out_name = Some(n);
                }
            });
            return;
        }
        // 换绑：先注销旧回调（在旧 ep 上），再激活新端点注册
        if self.vol_registered {
            if let (Some(ep), Some(cb)) = (&self.ep, &self.vol_cb) {
                let _ = unsafe { ep.UnregisterControlChangeNotify(cb) };
            }
            self.vol_registered = false;
        }
        self.ep = None;
        self.vol_cb = None;
        self.ep_device_id = id.clone();
        match unsafe { dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) } {
            Ok(ep) => {
                let (v, m) = read_volume(&ep);
                self.ep = Some(ep);
                let cb: IAudioEndpointVolumeCallback = VolCb { tx: cb_tx.clone() }.into();
                let mut ok = false;
                if let Some(ep) = &self.ep {
                    ok = unsafe { ep.RegisterControlChangeNotify(&cb) }.is_ok();
                }
                self.vol_cb = Some(cb);
                self.vol_registered = ok;
                let ep_id = id.clone();
                self.snap_update(snap, |s| {
                    s.audio.ready = true;
                    s.audio.out_id = Some(ep_id);
                    if let Some(n) = name {
                        s.audio.out_name = Some(n);
                    }
                    if let Some(v) = v {
                        s.audio.volume = Some(v);
                    }
                    if let Some(m) = m {
                        s.audio.muted = m;
                    }
                    s.audio.callback_ok = ok;
                });
            }
            Err(hr) => {
                eprintln!("[sysstatus] Activate default render failed 0x{:08X}", hr.code().0 as u32);
                self.snap_update(snap, |s| {
                    s.audio.ready = false;
                    s.audio.callback_ok = false;
                });
            }
        }
    }

    fn refresh_defaults(&mut self, snap: &Arc<Mutex<SysSnapshot>>, cb_tx: &mpsc::Sender<CbMsg>) {
        self.bind_default_render(snap, cb_tx);
        let Some(enumerator) = &self.enumerator else {
            return;
        };
        // 输入默认设备名（只读快照，不动音量）
        let in_name = unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) }
            .ok()
            .and_then(|d| Some((device_id(&d)?, device_name(&d)?)));
        self.snap_update(snap, |s| {
            if let Some((id, nm)) = in_name {
                s.audio.in_id = Some(id);
                s.audio.in_name = Some(nm);
            }
        });
        if self.endpoints_loaded {
            self.refresh_endpoints(snap);
        }
    }

    fn refresh_endpoints(&mut self, snap: &Arc<Mutex<SysSnapshot>>) {
        let Some(enumerator) = &self.enumerator else {
            return;
        };
        let outputs = endpoints_of(enumerator, eRender, false);
        let inputs = endpoints_of(enumerator, eCapture, true);
        self.endpoints_loaded = true;
        self.snap_update(snap, |s| {
            s.audio.outputs = outputs;
            s.audio.inputs = inputs;
            s.audio.endpoints_loaded = true;
        });
    }

    fn refresh_net_power(&self, snap: &Arc<Mutex<SysSnapshot>>) {
        let power = sample_power();
        let net = sample_net();
        self.snap_update(snap, |s| {
            if let Some(p) = power {
                // 采样失败不清空已确认的电池存在状态（goal E2）；真无电池由 None 路径更新，
                // 因为 sample_power 失败返回 None，这里不动旧值。
                s.power = smooth_power(s.power, p);
            }
            s.net = net;
        });
    }

    /// 重读 Wi-Fi 列表（只动列表相关字段；`action_error` 由命令发送时维护）。
    fn refresh_wifi(&self, snap: &Arc<Mutex<SysSnapshot>>, scan: bool) {
        let wifi = sample_wifi(scan);
        self.snap_update(snap, |s| {
            s.wifi.supported = wifi.supported;
            s.wifi.loaded = wifi.loaded;
            s.wifi.networks = wifi.networks;
            s.wifi.sample_error = wifi.sample_error;
        });
    }

    fn set_volume(&mut self, snap: &Arc<Mutex<SysSnapshot>>, v: f32) {
        let Some(ep) = &self.ep else {
            self.snap_update(snap, |s| s.last_error = Some("音量设置失败".into()));
            return;
        };
        let r = unsafe { ep.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), std::ptr::null()) };
        match r {
            Ok(()) => {
                let (rv, rm) = read_volume(ep);
                self.snap_update(snap, |s| {
                    if let Some(rv) = rv {
                        s.audio.volume = Some(rv);
                    }
                    if let Some(rm) = rm {
                        s.audio.muted = rm;
                    }
                    s.last_error = None;
                });
            }
            Err(_) => {
                let (rv, rm) = read_volume(ep);
                self.snap_update(snap, |s| {
                    if let Some(rv) = rv {
                        s.audio.volume = Some(rv);
                    }
                    if let Some(rm) = rm {
                        s.audio.muted = rm;
                    }
                    s.last_error = Some("音量设置失败".into());
                });
            }
        }
    }

    fn set_muted(&mut self, snap: &Arc<Mutex<SysSnapshot>>, muted: bool) {
        let Some(ep) = &self.ep else {
            self.snap_update(snap, |s| s.last_error = Some("静音设置失败".into()));
            return;
        };
        match unsafe { ep.SetMute(muted, std::ptr::null()) } {
            Ok(()) => self.snap_update(snap, |s| {
                s.audio.muted = muted;
                s.last_error = None;
            }),
            Err(_) => self.snap_update(snap, |s| {
                s.last_error = Some("静音设置失败".into());
            }),
        }
    }

    /// 切换默认设备：三角色逐个写目标 id，部分失败回滚已设角色（E0 §2.2 语义）。
    fn set_default(&mut self, snap: &Arc<Mutex<SysSnapshot>>, cb_tx: &mpsc::Sender<CbMsg>, target: &str, is_input: bool) {
        let fail = |w: &Worker, snap: &Arc<Mutex<SysSnapshot>>, msg: &str, supported: Option<bool>| {
            w.snap_update(snap, |s| {
                s.last_error = Some(msg.into());
                if let Some(v) = supported {
                    s.audio.switch_supported = v;
                }
            });
        };
        let Some(enumerator) = &self.enumerator else {
            fail(self, snap, "切换失败", Some(false));
            return;
        };
        let flow = if is_input { eCapture } else { eRender };
        let roles = [eConsole, eMultimedia, eCommunications];
        // 切换前的 per-role 默认（回滚用；三角色未必相同）
        let mut before: [String; 3] = Default::default();
        for (i, role) in roles.iter().enumerate() {
            if let Ok(d) = unsafe { enumerator.GetDefaultAudioEndpoint(flow, *role) } {
                before[i] = device_id(&d).unwrap_or_default();
            }
        }
        let Some(obj) = policy_open(target) else {
            // 配对/布局验证失败：本机切换路径不可用，面板降级为「打开系统声音设置」
            fail(self, snap, "切换失败", Some(false));
            return;
        };
        let mut done: Vec<usize> = Vec::new();
        let mut ok_all = true;
        for (i, role) in roles.iter().enumerate() {
            if policy_set(obj, target, *role) {
                done.push(i);
            } else {
                ok_all = false;
                break;
            }
        }
        if !ok_all {
            // 回滚已成功的角色到切换前默认
            for &i in &done {
                if !before[i].is_empty() {
                    let _ = policy_set(obj, &before[i], roles[i]);
                }
            }
        }
        policy_release(obj);
        if ok_all {
            self.snap_update(snap, |s| {
                s.audio.switch_supported = true;
                s.last_error = None;
            });
        } else {
            fail(self, snap, "切换失败", None);
        }
        // 成败都重读（OnDefaultDeviceChanged 也会触发，但不等它——面板要立刻看到结果）
        self.refresh_defaults(snap, cb_tx);
        if self.endpoints_loaded {
            self.refresh_endpoints(snap);
        }
    }

    fn shutdown(&mut self) {
        // E0 实测干净退出序：注销回调 → drop → CoUninitialize（CoUninit 在 worker_main 末尾）
        if self.vol_registered {
            if let (Some(ep), Some(cb)) = (&self.ep, &self.vol_cb) {
                let _ = unsafe { ep.UnregisterControlChangeNotify(cb) };
            }
            self.vol_registered = false;
        }
        if self.notif_registered {
            if let (Some(en), Some(cb)) = (&self.enumerator, &self.notif_cb) {
                let _ = unsafe { en.UnregisterEndpointNotificationCallback(cb) };
            }
            self.notif_registered = false;
        }
        self.ep = None;
        self.vol_cb = None;
        self.notif_cb = None;
        self.enumerator = None;
    }
}

fn worker_main(
    rx: mpsc::Receiver<SysCmd>,
    cb_rx: mpsc::Receiver<CbMsg>,
    cb_tx: mpsc::Sender<CbMsg>,
    snap: Arc<Mutex<SysSnapshot>>,
) {
    let hr0 = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    // S_OK(0) / S_FALSE(1, 已初始化过) 都算可继续；其余（RPC_E_CHANGED_MODE 等）记一笔但不退出：
    // WLAN/IPHelper/电量不依赖 apartment，至少状态簇的网络电量还能工作。
    let com_ok = hr0.0 == 0 || hr0.0 == 1;
    if !com_ok {
        eprintln!("[sysstatus] CoInitializeEx(MTA) = 0x{:08X}", hr0.0 as u32);
    }

    let mut w = Worker {
        enumerator: None,
        ep: None,
        ep_device_id: String::new(),
        vol_cb: None,
        notif_cb: None,
        vol_registered: false,
        notif_registered: false,
        endpoints_loaded: false,
    };
    if com_ok {
        match unsafe { CoCreateInstance::<_, IMMDeviceEnumerator>(&CLSID_MMDEVICEENUMERATOR, None, CLSCTX_ALL) } {
            Ok(en) => {
                w.enumerator = Some(en);
                let cb: IMMNotificationClient = NotifCb { tx: cb_tx.clone() }.into();
                let ok = w
                    .enumerator
                    .as_ref()
                    .map(|en| unsafe { en.RegisterEndpointNotificationCallback(&cb) }.is_ok())
                    .unwrap_or(false);
                w.notif_cb = Some(cb);
                w.notif_registered = ok;
                w.snap_update(&snap, |s| {
                    s.audio.switch_supported = true;
                });
            }
            Err(hr) => {
                eprintln!("[sysstatus] CoCreate IMMDeviceEnumerator failed 0x{:08X}", hr.code().0 as u32);
            }
        }
    }
    w.refresh_defaults(&snap, &cb_tx);
    w.refresh_net_power(&snap);

    // WLAN ACM 通知订阅（连接完成 / 尝试失败）；没有无线服务时订阅失败也不影响主链路。
    let mut wlan_notify = WlanNotify::start(cb_tx.clone());
    let mut last_net_power = Instant::now();
    let mut last_vol_poll = Instant::now();
    let mut dirty_since: Option<Instant> = None;
    // 打开 Wi-Fi 页 / 发起连接后的追采时刻（WlanScan 与关联都是异步的，靠后续几次重读落定）
    let mut wifi_followups: Vec<Instant> = Vec::new();
    let mut net_followups: Vec<Instant> = Vec::new();
    let mut wifi_attempt: Option<WifiAttempt> = None;

    loop {
        let mut shutdown = false;
        // 命令优先（面板交互跟手）；通道空了就等回调/超时
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(SysCmd::Shutdown) => shutdown = true,
            Ok(SysCmd::SetVolume(v)) => w.set_volume(&snap, v),
            Ok(SysCmd::SetMuted(m)) => w.set_muted(&snap, m),
            Ok(SysCmd::SetDefault { id, is_input }) => {
                w.set_default(&snap, &cb_tx, &id, is_input)
            }
            Ok(SysCmd::RefreshDevices) => {
                w.refresh_endpoints(&snap);
                w.refresh_defaults(&snap, &cb_tx);
            }
            Ok(SysCmd::RefreshNetPower) => {
                w.refresh_net_power(&snap);
                last_net_power = Instant::now();
            }
            Ok(SysCmd::RefreshWifi) => {
                w.snap_update(&snap, |s| s.wifi.action_error = None);
                w.refresh_wifi(&snap, true);
                let t = Instant::now();
                wifi_followups = vec![
                    t + Duration::from_millis(800),
                    t + Duration::from_millis(1800),
                    t + Duration::from_millis(3400),
                    t + Duration::from_millis(5200),
                ];
            }
            Ok(SysCmd::ConnectWifi { ssid, profile, secured }) => {
                let res = connect_wlan(&ssid, profile.as_deref(), secured);
                w.snap_update(&snap, |s| {
                    s.wifi.action_error = res.as_ref().err().map(|e| e.to_string());
                });
                if res.is_ok() {
                    let t = Instant::now();
                    wifi_attempt = Some(WifiAttempt {
                        target: ssid.clone(),
                        created_profile: None,
                        started: t,
                    });
                    // 关联 + DHCP 通常 1–4s：多追几次，让面板尽快看到新的连接类型/SSID
                    net_followups = vec![
                        t + Duration::from_millis(350),
                        t + Duration::from_millis(1000),
                        t + Duration::from_millis(2200),
                        t + Duration::from_millis(4500),
                    ];
                    wifi_followups = vec![
                        t + Duration::from_millis(900),
                        t + Duration::from_millis(2200),
                        t + Duration::from_millis(4200),
                    ];
                } else {
                    wifi_attempt = None;
                }
            }
            Ok(SysCmd::ConnectWifiWithPassword { ssid, password, auth, cipher }) => {
                let res = connect_wlan_with_password(&ssid, &password, auth, cipher);
                // 密码只在这里用完即丢：不写日志、不进快照、不回传 UI 错误文案
                drop(password);
                w.snap_update(&snap, |s| {
                    s.wifi.action_error = res.as_ref().err().map(|e| e.to_string());
                });
                if res.is_ok() {
                    let t = Instant::now();
                    wifi_attempt = Some(WifiAttempt {
                        target: ssid.clone(),
                        created_profile: Some(ssid.clone()),
                        started: t,
                    });
                    net_followups = vec![
                        t + Duration::from_millis(350),
                        t + Duration::from_millis(1000),
                        t + Duration::from_millis(2200),
                        t + Duration::from_millis(4500),
                    ];
                    wifi_followups = vec![
                        t + Duration::from_millis(900),
                        t + Duration::from_millis(2200),
                        t + Duration::from_millis(4200),
                    ];
                } else {
                    wifi_attempt = None;
                }
            }
            Ok(SysCmd::DisconnectWifi) => {
                let res = disconnect_wlan();
                wifi_attempt = None;
                let ok = res.is_ok();
                w.snap_update(&snap, |s| {
                    s.wifi.action_error = res.as_ref().err().map(|e| e.to_string());
                });
                if ok {
                    let t = Instant::now();
                    net_followups = vec![
                        t + Duration::from_millis(200),
                        t + Duration::from_millis(650),
                        t + Duration::from_millis(1400),
                        t + Duration::from_millis(2600),
                    ];
                    wifi_followups = vec![
                        t + Duration::from_millis(500),
                        t + Duration::from_millis(1400),
                        t + Duration::from_millis(2800),
                    ];
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => shutdown = true,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if shutdown {
            break;
        }
        // 回调抽干（不阻塞）
        while let Ok(msg) = cb_rx.try_recv() {
            match msg {
                CbMsg::Volume { volume, muted } => {
                    w.snap_update(&snap, |s| {
                        s.audio.volume = Some(volume);
                        s.audio.muted = muted;
                    });
                }
                CbMsg::DevicesDirty => {
                    if dirty_since.is_none() {
                        dirty_since = Some(Instant::now());
                    }
                }
                CbMsg::WifiResult { code, reason, ssid } => {
                    let complete = wlan_notification_acm_connection_complete.0 as u32;
                    let failed = wlan_notification_acm_connection_attempt_fail.0 as u32;
                    let success = code == complete && reason == WLAN_REASON_CODE_SUCCESS;
                    if success {
                        // 成功通知可能来自本面板发起的连接，也可能是尝试失败后 Windows 自动重连回原网络；
                        // 两种情况都要清掉旧错误并追采列表/连接方式，避免列表的 connected 标记停在旧状态。
                        if wifi_attempt
                            .as_ref()
                            .is_some_and(|a| a.target == ssid || ssid.is_empty())
                        {
                            wifi_attempt = None;
                        }
                        w.snap_update(&snap, |s| s.wifi.action_error = None);
                        let (nf, wf) = wifi_settle_followups(Instant::now());
                        net_followups = nf;
                        wifi_followups = wf;
                    } else if code == failed || code == complete {
                        let ours = wifi_attempt
                            .as_ref()
                            .is_some_and(|a| a.target == ssid || ssid.is_empty());
                        if !ours {
                            continue;
                        }
                        let attempt = wifi_attempt.take();
                        let created = attempt.and_then(|a| a.created_profile);
                        // 先落错误让面板立刻收掉「连接中…」，再回滚本次新建的坏配置并重读列表
                        w.snap_update(&snap, |s| {
                            s.wifi.action_error = Some(wifi_failure_message(reason).into());
                        });
                        if let Some(prof) = created {
                            let _ = delete_wifi_profile(&prof);
                            w.refresh_wifi(&snap, false);
                        }
                        let (nf, wf) = wifi_settle_followups(Instant::now());
                        net_followups = nf;
                        wifi_followups = wf;
                    }
                }
            }
        }
        // 设备事件去抖 ≥200ms 后重读默认（+ 已加载的列表保持新鲜）
        if let Some(t) = dirty_since {
            if t.elapsed() >= Duration::from_millis(200) {
                dirty_since = None;
                w.refresh_defaults(&snap, &cb_tx);
            }
        }
        // 音量回调注册失败才启用的 500ms 兜底轻量查询（只读默认端点，不枚举）
        let cb_ok = snap.lock().map(|s| s.audio.callback_ok).unwrap_or(false);
        if !cb_ok && last_vol_poll.elapsed() >= Duration::from_millis(500) {
            last_vol_poll = Instant::now();
            if let Some(ep) = &w.ep {
                let (v, m) = read_volume(ep);
                w.snap_update(&snap, |s| {
                    if let Some(v) = v {
                        s.audio.volume = Some(v);
                    }
                    if let Some(m) = m {
                        s.audio.muted = m;
                    }
                });
            }
        }
        // 网络/电量 30s 轮询
        if last_net_power.elapsed() >= Duration::from_secs(30) {
            last_net_power = Instant::now();
            w.refresh_net_power(&snap);
        }
        // 网络面板打开后的 Wi-Fi 追采 / 连接后的网络态追采
        let due_now = Instant::now();
        while wifi_followups.first().is_some_and(|t| *t <= due_now) {
            wifi_followups.remove(0);
            w.refresh_wifi(&snap, false);
        }
        if net_followups.iter().any(|t| *t <= due_now) {
            net_followups.retain(|t| *t > due_now);
            w.refresh_net_power(&snap);
            last_net_power = Instant::now();
        }
        // 没等到 ACM 通知（或通知订阅不可用）时兜底：超时清掉状态，并回滚本次新建的配置
        if wifi_attempt
            .as_ref()
            .is_some_and(|a| a.started.elapsed() > Duration::from_secs(WIFI_CONNECT_TIMEOUT_SECS))
        {
            if let Some(attempt) = wifi_attempt.take() {
                w.snap_update(&snap, |s| {
                    s.wifi.action_error = Some("连接超时，请重试".into());
                });
                if let Some(prof) = attempt.created_profile {
                    let _ = delete_wifi_profile(&prof);
                    w.refresh_wifi(&snap, false);
                }
                let (nf, wf) = wifi_settle_followups(Instant::now());
                net_followups = nf;
                wifi_followups = wf;
            }
        }
        if shutdown {
            break;
        }
    }

    if let Some(n) = wlan_notify.take() {
        n.stop();
    }
    w.shutdown();
    if com_ok {
        unsafe { CoUninitialize() };
    }
}

// ------------------------------------------------------------------ 测试（纯逻辑）

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_interpretation() {
        // 本机 E0 实测形：有电池、80%、插电但未充电位
        let p = interpret_power(1, 0x01, 80);
        assert_eq!(p.has_battery, Some(true));
        assert_eq!(p.percent, Some(80));
        assert!(!p.charging && p.plugged);
        // 充电位只认 bit8
        assert!(interpret_power(1, 0x09, 50).charging);
        assert!(!interpret_power(0, 0x01, 50).charging);
        // 无电池：255 全位 / 128 位
        assert_eq!(interpret_power(1, 255, 255).has_battery, Some(false));
        assert_eq!(interpret_power(1, 128, 0).has_battery, Some(false));
        assert_eq!(interpret_power(0, 255, 0).percent, None);
        // 百分比未知不是 0%
        let u = interpret_power(0, 0x02, 255);
        assert_eq!(u.has_battery, Some(true));
        assert_eq!(u.percent, None);
        // 真 0%
        assert_eq!(interpret_power(0, 0x01, 0).percent, Some(0));
    }

    #[test]
    fn power_hysteresis() {
        let prev = PowerState {
            has_battery: Some(true),
            percent: Some(72),
            charging: false,
            plugged: false,
        };
        let near = PowerState { percent: Some(73), ..prev };
        assert_eq!(smooth_power(prev, near).percent, Some(72), "差 1 沿用上次防抖");
        let far = PowerState { percent: Some(74), ..prev };
        assert_eq!(smooth_power(prev, far).percent, Some(74), "差 2 跟新值");
        let charging = PowerState { charging: true, percent: Some(73), ..prev };
        assert_eq!(smooth_power(prev, charging).percent, Some(73), "充放电态变了不沿用");
    }

    #[test]
    fn low_battery_rule() {
        let p = |percent, charging| PowerState {
            has_battery: Some(true),
            percent,
            charging,
            plugged: true,
        };
        assert!(is_low_battery(&p(Some(20), false)));
        assert!(is_low_battery(&p(Some(0), false)));
        assert!(!is_low_battery(&p(Some(21), false)));
        assert!(!is_low_battery(&p(Some(10), true)), "充电中不红");
        assert!(!is_low_battery(&p(None, false)), "未知不红");
    }

    #[test]
    fn volume_tier_boundaries() {
        assert_eq!(volume_tier(0.0, false), 0);
        assert_eq!(volume_tier(0.5, true), 0, "静音优先");
        assert_eq!(volume_tier(0.01, false), 1);
        assert_eq!(volume_tier(0.329, false), 1);
        assert_eq!(volume_tier(0.33, false), 2, "33% 起中");
        assert_eq!(volume_tier(0.66, false), 2, "66% 仍中");
        assert_eq!(volume_tier(0.661, false), 3);
        assert_eq!(volume_tier(1.0, false), 3);
    }

    #[test]
    fn bubble_texts() {
        assert_eq!(net_bubble_text(&NetState::Unknown), "网络状态未知");
        assert_eq!(net_bubble_text(&NetState::Offline), "未连接");
        assert_eq!(
            net_bubble_text(&NetState::Wifi { ssid: Some("Home".into()) }),
            "Wi-Fi · Home"
        );
        assert_eq!(
            net_bubble_text(&NetState::Wifi { ssid: None }),
            "Wi-Fi（网络名不可用）"
        );
        assert_eq!(
            net_bubble_text(&NetState::Ethernet { name: Some("公司LAN".into()) }),
            "有线 · 公司LAN"
        );
        assert_eq!(net_bubble_text(&NetState::Ethernet { name: None }), "有线");

        let base = PowerState { has_battery: Some(true), percent: Some(72), charging: false, plugged: false };
        assert_eq!(power_bubble_text(&base), "72%");
        assert_eq!(power_bubble_text(&PowerState { charging: true, ..base }), "72% · 充电中");
        assert_eq!(power_bubble_text(&PowerState { percent: None, ..base }), "电量未知");
        assert_eq!(
            power_bubble_text(&PowerState { has_battery: Some(false), ..base }),
            ""
        );
    }

    #[test]
    fn virtual_adapter_filter() {
        assert!(is_virtual_adapter("Hyper-V Virtual Ethernet Adapter", "vEthernet"));
        assert!(is_virtual_adapter("Bluetooth Device (Personal Area Network)", "蓝牙"));
        assert!(is_virtual_adapter("TAP-Windows Adapter V9", "TAP"));
        assert!(is_virtual_adapter("Microsoft Wi-Fi Direct Virtual Adapter", "Wi-Fi Direct"));
        assert!(!is_virtual_adapter("Intel(R) Wi-Fi 6E AX211 160MHz", "WLAN"));
        assert!(!is_virtual_adapter("Realtek PCIe GbE Family Controller", "以太网"));
    }

    #[test]
    fn wifi_list_dedup_and_order() {
        let n = |ssid: &str, signal: u8, secured: bool, connected: bool, has_profile: bool| WifiNetwork {
            ssid: ssid.into(),
            signal,
            secured,
            connected,
            has_profile,
            profile: if has_profile { Some(format!("profile-{ssid}")) } else { None },
            auth: if secured { WifiAuth::Wpa2Psk } else { WifiAuth::Open },
            cipher: if secured { WifiCipher::Aes } else { WifiCipher::None },
        };
        let out = normalize_wifi_networks(vec![
            n("Cafe", 40, false, false, false),
            n("Home", 30, true, false, true),
            n("Home", 82, true, true, true),
            n("", 99, false, false, false),
            n("Office", 65, true, false, true),
            n("Cafe", 55, true, false, false),
        ]);
        let names: Vec<&str> = out.iter().map(|w| w.ssid.as_str()).collect();
        assert_eq!(names, vec!["Home", "Office", "Cafe"], "已连接最前，其余按信号降序");
        let home = &out[0];
        assert!(home.connected && home.has_profile && home.secured);
        assert_eq!(home.profile.as_deref(), Some("profile-Home"));
        assert_eq!(home.signal, 82, "同名取最强信号");
        let cafe = &out[2];
        assert_eq!(cafe.signal, 55);
        assert!(cafe.secured, "同名合并时安全标记取或，避免把加密网络显示成开放");
        assert!(out.iter().all(|w| !w.ssid.is_empty()), "空 SSID 不列出");
    }

    #[test]
    fn wifi_connect_kind_by_profile_and_security() {
        assert_eq!(wifi_connect_kind(true, true), WifiConnectKind::SavedProfile);
        assert_eq!(wifi_connect_kind(true, false), WifiConnectKind::SavedProfile);
        assert_eq!(wifi_connect_kind(false, false), WifiConnectKind::OpenDiscovery);
        assert_eq!(wifi_connect_kind(false, true), WifiConnectKind::NeedPassword);
    }

    #[test]
    fn wifi_auth_and_cipher_are_classified_for_profile_generation() {
        assert_eq!(classify_wifi_auth(DOT11_AUTH_ALGO_80211_OPEN.0, false), WifiAuth::Open);
        assert_eq!(classify_wifi_auth(DOT11_AUTH_ALGO_80211_OPEN.0, true), WifiAuth::Unsupported);
        assert_eq!(classify_wifi_auth(DOT11_AUTH_ALGO_WPA_PSK.0, true), WifiAuth::WpaPsk);
        assert_eq!(classify_wifi_auth(DOT11_AUTH_ALGO_RSNA_PSK.0, true), WifiAuth::Wpa2Psk);
        assert_eq!(classify_wifi_auth(DOT11_AUTH_ALGO_WPA3_SAE.0, true), WifiAuth::Wpa3Sae);
        assert_eq!(classify_wifi_auth(6, true), WifiAuth::Unsupported, "WPA2-Enterprise 不能只靠密码");
        assert_eq!(classify_wifi_auth(3, true), WifiAuth::Unsupported, "WPA-Enterprise 不冒充个人热点");
        assert_eq!(classify_wifi_cipher(DOT11_CIPHER_ALGO_NONE.0), WifiCipher::None);
        assert_eq!(classify_wifi_cipher(DOT11_CIPHER_ALGO_TKIP.0), WifiCipher::Tkip);
        assert_eq!(classify_wifi_cipher(DOT11_CIPHER_ALGO_CCMP.0), WifiCipher::Aes);
        assert_eq!(classify_wifi_cipher(DOT11_CIPHER_ALGO_GCMP_256.0), WifiCipher::Aes);
        assert_eq!(classify_wifi_cipher(999), WifiCipher::Other);
        assert!(wifi_password_supported(WifiAuth::Wpa2Psk));
        assert!(wifi_password_supported(WifiAuth::Wpa3Sae));
        assert!(!wifi_password_supported(WifiAuth::Unsupported));
        assert!(!wifi_password_supported(WifiAuth::Open));
    }

    #[test]
    fn wifi_password_validation_rules() {
        assert_eq!(validate_wifi_password("1234567", WifiAuth::Wpa2Psk), Err("密码至少 8 位"));
        assert_eq!(validate_wifi_password("12345678", WifiAuth::Wpa2Psk), Ok(()));
        assert_eq!(validate_wifi_password(&"a".repeat(63), WifiAuth::Wpa2Psk), Ok(()));
        assert_eq!(validate_wifi_password(&"z".repeat(64), WifiAuth::Wpa2Psk), Err("密码最多 63 位"));
        assert_eq!(validate_wifi_password(&"0123456789abcdef".repeat(4), WifiAuth::Wpa2Psk), Ok(()), "64 位十六进制原始密钥合法");
        assert_eq!(validate_wifi_password("密码12345678", WifiAuth::Wpa2Psk), Err("仅支持英文、数字和符号"));
        assert_eq!(validate_wifi_password("abc\ndefgh", WifiAuth::Wpa2Psk), Err("仅支持英文、数字和符号"));
        assert_eq!(validate_wifi_password("12345678", WifiAuth::Unsupported), Err("此网络加密方式暂不支持"));
        assert_eq!(validate_wifi_password("with space 123", WifiAuth::Wpa2Psk), Ok(()), "密码短语可以含空格");
        assert_eq!(validate_wifi_password("a&b<c>\"d'567", WifiAuth::Wpa3Sae), Ok(()));
    }

    #[test]
    fn wifi_profile_xml_picks_schema_auth_and_escapes_text() {
        let xml = build_wifi_profile_xml("Home&5G", "a&b<c>d\"e'f", WifiAuth::Wpa2Psk, WifiCipher::Aes).unwrap();
        assert!(xml.contains("<authentication>WPA2PSK</authentication>"));
        assert!(xml.contains("<encryption>AES</encryption>"));
        assert!(xml.contains("<name>Home&amp;5G</name>"), "SSID 必须 XML 转义：{xml}");
        assert!(xml.contains("<keyMaterial>a&amp;b&lt;c&gt;d&quot;e&apos;f</keyMaterial>"));
        assert!(xml.contains("<SSID><name>Home&amp;5G</name></SSID>"));
        assert!(!xml.contains("Home&5G"), "原文不能直接漏进 XML");
        let wpa3 = build_wifi_profile_xml("Home", "password1", WifiAuth::Wpa3Sae, WifiCipher::Aes).unwrap();
        assert!(wpa3.contains("<authentication>WPA3SAE</authentication>"));
        assert!(wpa3.contains("<encryption>AES</encryption>"));
        let wpa_tkip = build_wifi_profile_xml("Old", "password1", WifiAuth::WpaPsk, WifiCipher::Tkip).unwrap();
        assert!(wpa_tkip.contains("<authentication>WPAPSK</authentication>"));
        assert!(wpa_tkip.contains("<encryption>TKIP</encryption>"));
        let wpa2_tkip = build_wifi_profile_xml("Old2", "password1", WifiAuth::Wpa2Psk, WifiCipher::Tkip).unwrap();
        assert!(wpa2_tkip.contains("<authentication>WPA2PSK</authentication>"));
        assert!(wpa2_tkip.contains("<encryption>TKIP</encryption>"));
        assert!(build_wifi_profile_xml("Ent", "password1", WifiAuth::Unsupported, WifiCipher::Aes).is_err());
        assert!(build_wifi_profile_xml("Home", "short", WifiAuth::Wpa2Psk, WifiCipher::Aes).is_err());
    }

    #[test]
    fn wifi_failure_reasons_are_friendly_fixed_text() {
        assert_eq!(wifi_failure_message(WLAN_REASON_CODE_MSMSEC_AUTH_START_TIMEOUT), "密码错误，请重试");
        assert_eq!(wifi_failure_message(WLAN_REASON_CODE_MSMSEC_PSK_MISMATCH_SUSPECTED), "密码错误，请重试");
        assert_eq!(wifi_failure_message(WLAN_REASON_CODE_KEY_MISMATCH), "密码错误，请重试");
        assert_eq!(wifi_failure_message(WLAN_REASON_CODE_ASSOCIATION_TIMEOUT), "连接超时，请重试");
        assert_eq!(wifi_failure_message(WLAN_REASON_CODE_NO_VISIBLE_AP), "网络不可用，请重试");
        assert_eq!(wifi_failure_message(WLAN_REASON_CODE_MSMSEC_PROFILE_UNSUPPORTED_AUTH), "此网络加密方式暂不支持");
        assert_eq!(wifi_failure_message(WLAN_REASON_CODE_MSMSEC_AUTH_SUCCESS_TIMEOUT), "密码错误，请重试");
        assert_eq!(wifi_failure_message(0), "连接失败，请重试");
        assert_eq!(wifi_failure_message(123456789), "连接失败，请重试");
    }

    /// 真机冒烟（默认不跑）：`cargo test -p minicard-core sysstatus_real -- --ignored --nocapture`
    /// 本机（E0 台架机）应为：音频 ready、音量可读、网络非 Unknown、电量=有电池 80% 附近。
    #[test]
    #[ignore]
    fn sysstatus_real_machine_smoke() {
        let h = SysHandle::start();
        std::thread::sleep(Duration::from_millis(1500));
        let s = h.snapshot();
        println!("audio ready={} vol={:?} muted={} cb={} endpoints_loaded={}",
            s.audio.ready, s.audio.volume, s.audio.muted, s.audio.callback_ok, s.audio.endpoints_loaded);
        println!("net={:?}", match &s.net {
            NetState::Wifi { ssid } => format!("Wifi ssid={}（仅本机控制台）", ssid.as_deref().unwrap_or("<none>")),
            other => format!("{other:?}"),
        });
        println!("power={:?}", s.power);
        assert!(s.audio.ready, "音频枚举器应可用");
        assert!(s.audio.volume.is_some(), "默认输出音量应可读");
        assert_ne!(s.net, NetState::Unknown, "本机网络三路应至少一路成功");
        assert_eq!(s.power.has_battery, Some(true), "本机有电池（E0 实测）");
        h.shutdown();
    }

    /// 真机命令链（默认不跑）：`cargo test -p minicard-core sysstatus_real_commands -- --ignored`
    /// 验目标：SetVolume/SetMuted 写入后快照回读一致（自改同样触发 OnNotify，兼证回调路）；
    /// SetDefault 往返：切到第二输出再切回原设备，snap.out_id 应随之变化并还原。
    /// 注意：这会真实改本机音量并短暂切换默认输出设备（无声播放时无感），跑前请确认。
    #[test]
    #[ignore]
    fn sysstatus_real_machine_commands() {
        let h = SysHandle::start();
        std::thread::sleep(Duration::from_millis(1200));
        let s0 = h.snapshot();
        let v0 = s0.audio.volume.expect("初始音量可读");
        let m0 = s0.audio.muted;
        // 音量往反方向拨 0.3（避开已在 0/1 端点的平凡情形），回读应跟上
        let target = if v0 > 0.5 { v0 - 0.3 } else { (v0 + 0.3).min(1.0) };
        h.set_volume(target);
        std::thread::sleep(Duration::from_millis(800));
        let s1 = h.snapshot();
        let v1 = s1.audio.volume.expect("写入后音量可读");
        println!("volume {v0:.3} -> set {target:.3} -> snapshot {v1:.3} err={:?}", s1.last_error);
        assert!((v1 - target).abs() < 0.02, "写后回读应一致");
        // 静音往返
        h.set_muted(!m0);
        std::thread::sleep(Duration::from_millis(800));
        let s2 = h.snapshot();
        assert_eq!(s2.audio.muted, !m0, "静音应翻转");
        h.set_muted(m0);
        h.set_volume(v0);
        std::thread::sleep(Duration::from_millis(800));
        // 设备切换往返（先建列表）
        h.refresh_devices();
        std::thread::sleep(Duration::from_millis(1200));
        let s3 = h.snapshot();
        assert!(s3.audio.endpoints_loaded, "列表应建好");
        assert!(s3.audio.switch_supported, "本机切换路径应可用（E0 结论）");
        let orig_id = s3.audio.out_id.clone().expect("原默认输出 id");
        if let Some(other) = s3.audio.outputs.iter().find(|e| e.id != orig_id) {
            let other_id = other.id.clone();
            h.set_default(&other_id, false);
            std::thread::sleep(Duration::from_millis(1500));
            let s4 = h.snapshot();
            println!("default switched: out_id changed={} err={:?}", s4.audio.out_id.as_deref() == Some(other_id.as_str()), s4.last_error);
            assert_eq!(s4.audio.out_id.as_deref(), Some(other_id.as_str()), "切换后默认应指向目标");
            h.set_default(&orig_id, false);
            std::thread::sleep(Duration::from_millis(1500));
            let s5 = h.snapshot();
            assert_eq!(s5.audio.out_id.as_deref(), Some(orig_id.as_str()), "应能切回原默认");
        } else {
            println!("本机只有一个输出设备，跳过切换往返");
        }
        h.shutdown();
    }

    #[test]
    fn guid_norm_matches_across_writings() {
        assert_eq!(norm_guid("{5E109503-B12D-4FC7-967A-FE757E831721}"), "5E109503-B12D-4FC7-967A-FE757E831721");
        assert_eq!(norm_guid("5e109503-b12d-4fc7-967a-fe757e831721"), "5E109503-B12D-4FC7-967A-FE757E831721");
    }
}
