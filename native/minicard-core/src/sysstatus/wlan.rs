//! WLAN 控制面：发起/断开连接、用 SSID+密码新建并回滚 profile、ACM 通知订阅。
//!
//! 所有调用都发生在 worker 线程；ACM 回调只做拷贝 + 向 worker 发送 `CbMsg`。

use std::ffi::c_void;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use windows::Win32::NetworkManagement::WiFi::{
    dot11_BSS_type_any, dot11_BSS_type_infrastructure, wlan_connection_mode_discovery_unsecure,
    wlan_connection_mode_profile, wlan_notification_acm_connection_attempt_fail,
    wlan_notification_acm_connection_complete, WlanCloseHandle, WlanConnect, WlanDeleteProfile,
    WlanDisconnect, WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle, WlanRegisterNotification,
    WlanSetProfile, DOT11_SSID, L2_NOTIFICATION_DATA, WLAN_CONNECTION_NOTIFICATION_DATA,
    WLAN_CONNECTION_PARAMETERS, WLAN_INTERFACE_INFO_LIST, WLAN_NOTIFICATION_SOURCE_ACM,
    WLAN_NOTIFICATION_SOURCE_NONE, WLAN_PROFILE_USER,
};
use windows_core::{GUID, PCWSTR};

use super::wifi::{
    build_wifi_profile_xml, pick_wlan_interface, wifi_connect_kind, wifi_failure_message, WifiAuth,
    WifiCipher, WifiConnectKind,
};
use super::CbMsg;

/// 发起 Wi-Fi 连接（同步只取 WlanConnect 的返回码；真正关联结果由后续追采的快照体现）。
pub(super) fn connect_wlan(
    ssid: &str,
    profile: Option<&str>,
    secured: bool,
) -> std::result::Result<(), &'static str> {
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

        let mut raw_ssid = DOT11_SSID {
            uSSIDLength: 0,
            ucSSID: [0u8; 32],
        };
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
pub(super) fn connect_wlan_with_password(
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
                "密码错误，请重试" | "密码格式不正确，请重试" => {
                    "密码格式不正确，请重试"
                }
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
pub(super) fn delete_wifi_profile(profile: &str) -> bool {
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
pub(super) fn disconnect_wlan() -> std::result::Result<(), &'static str> {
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
pub(super) struct WlanNotify {
    handle: windows::Win32::Foundation::HANDLE,
    ctx: *mut WlanNotifyCtx,
}

impl WlanNotify {
    pub(super) fn start(tx: mpsc::Sender<CbMsg>) -> Option<Self> {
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

    pub(super) fn stop(self) {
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
pub(super) struct WifiAttempt {
    pub(super) target: String,
    /// 密码直连时本面板新建的 profile 名；失败/超时要删掉，避免留下坏配置
    pub(super) created_profile: Option<String>,
    pub(super) started: Instant,
}

/// 连接失败/成功/超时后的落定追采：关联失败后 Windows 往往还会自动重连回原网络，
/// 多追几拍让列表的 connected 标记与顶部连接方式尽快跟上，不留旧状态。
pub(super) fn wifi_settle_followups(t: Instant) -> (Vec<Instant>, Vec<Instant>) {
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
