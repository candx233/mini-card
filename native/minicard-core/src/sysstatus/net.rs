//! 网络状态模型与采样：IP Helper 定网卡类型 / NLM 定网络名 / WLAN 定当前 SSID。

use std::ffi::c_void;

use windows::Win32::NetworkManagement::IpHelper::{
    GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST, GAA_FLAG_SKIP_UNICAST,
    IP_ADAPTER_ADDRESSES_LH,
};
use windows::Win32::NetworkManagement::WiFi::{
    wlan_interface_state_connected, wlan_intf_opcode_current_connection, WlanCloseHandle,
    WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle, WlanQueryInterface,
    WLAN_CONNECTION_ATTRIBUTES, WLAN_INTERFACE_INFO_LIST,
};
use windows::Win32::Networking::NetworkListManager::{
    IEnumNetworkConnections, INetworkConnection, INetworkListManager, NetworkListManager,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

use super::win::{fmt_guid, norm_guid, wide_str};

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

/// 适配器是否虚拟/要过滤（loopback/蓝牙/Hyper-V/TAP/Wi-Fi Direct 都不许冒充物理网卡）。
pub fn is_virtual_adapter(desc: &str, friendly: &str) -> bool {
    let hay = format!("{desc} {friendly}").to_lowercase();
    [
        "virtual",
        "hyper-v",
        "tap",
        "bluetooth",
        "wi-fi direct",
        "loopback",
    ]
    .iter()
    .any(|k| hay.contains(k))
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

/// 三路合成（E0 台架验证的口径）：IP Helper 定类型（过滤虚拟）→ NLM 定名 → WLAN 定 SSID。
/// 有物理以太网 Up 优先有线；否则 Wi-Fi（WLAN 已连接或 802.11 适配器 Up）；
/// 都无但至少一路探测成功过 → Offline；全失败 → Unknown。
pub(super) fn sample_net() -> NetState {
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
        for a in list
            .iter()
            .filter(|a| a.up && a.if_type == 6 && !a.virtual_)
        {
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
