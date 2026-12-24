//! Dock 系统状态区采样（0.1.7 E 段；结论来自当时的本地台架实测，原始记录未入库）。
//!
//! 归属与线程：**只有一个所有者——绘制进程 `minicard-bin`**（Dock 在那里画）。
//! 本模块内起一条专用 MTA worker 线程独占全部 COM（`IMMDeviceEnumerator`、
//! `IAudioEndpointVolume`、IPolicyConfig、NLM）；COM 指针不出 worker 线程，
//! 其余线程只能通过 [`SysHandle`] 发命令、读不可变快照。WLAN / IP Helper /
//! 电量是普通系统调用，同线程顺带跑（E0 实测不依赖 apartment）。
//!
//! 节拍：网络/电量 30s 轮询；音量靠滑条回调即时推送（注册失败才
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

//!
//! # 子模块（Batch 4 机械拆分；`minicard_core::sysstatus::*` 公开路径不变）
//! - `audio`  —— 音频端点/状态类型、COM 胶水（MMDevice / IPolicyConfig）、回调与端点枚举；
//! - `net`    —— [`NetState`] 与 IP Helper / NLM / WLAN SSID 采样；
//! - `power`  —— [`PowerState`]、纯电量规则与 `GetSystemPowerStatus` 采样；
//! - `wifi`   —— Wi-Fi 数据模型、纯规则（分类/校验/XML/去重）与可用网络列表扫描；
//! - `wlan`   —— WLAN 连接/断开、profile 新建/回滚、ACM 通知订阅；
//! - `worker` —— 独占 COM 的 MTA worker 线程与命令/回调/节拍循环；
//! - `win`    —— UTF-16 / GUID 小工具；`tests` —— 纯逻辑单测。

#![allow(non_snake_case)]

mod audio;
mod net;
mod power;
mod wifi;
mod win;
mod wlan;
mod worker;

#[cfg(test)]
mod tests;

use std::sync::{mpsc, Arc, Mutex};

pub use audio::{volume_tier, AudioEndpoint, AudioState};
pub use net::{is_virtual_adapter, NetState};
pub use power::{interpret_power, is_low_battery, smooth_power, PowerState};
pub use wifi::{
    build_wifi_profile_xml, classify_wifi_auth, classify_wifi_cipher, normalize_wifi_networks,
    validate_wifi_password, wifi_connect_kind, wifi_failure_message, wifi_password_supported,
    WifiAuth, WifiCipher, WifiConnectKind, WifiNetwork, WifiState, WIFI_CONNECT_TIMEOUT_SECS,
};

use worker::worker_main;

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

// ------------------------------------------------------------------ 命令/回调通道

/// 绘制侧 → worker 的命令。
pub enum SysCmd {
    /// 设默认输出主音量（0..1，worker 内钳位；UI 已节流，这里只执行并回读校准）
    SetVolume(f32),
    SetMuted(bool),
    /// 切换默认设备（flow 由 is_input 决定；三角色全写，部分失败回滚）
    SetDefault {
        id: String,
        is_input: bool,
    },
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
    WifiResult {
        code: u32,
        reason: u32,
        ssid: String,
    },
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
