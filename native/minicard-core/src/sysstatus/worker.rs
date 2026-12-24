//! 专用 MTA worker：独占全部 COM 对象，按命令/回调/节拍更新共享快照。
//!
//! 线程归属：`SysHandle::start` 只起这一条 `sysstatus` 线程；COM 初始化/释放、
//! 音频回调注册/注销、WLAN 通知订阅/注销全部在该线程内完成。

use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::Endpoints::{IAudioEndpointVolume, IAudioEndpointVolumeCallback};
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eMultimedia, eRender, IMMDeviceEnumerator,
    IMMNotificationClient,
};
use windows::Win32::NetworkManagement::WiFi::{
    wlan_notification_acm_connection_attempt_fail, wlan_notification_acm_connection_complete,
    WLAN_REASON_CODE_SUCCESS,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};

use super::audio::{
    device_id, device_name, endpoints_of, policy_open, policy_release, policy_set, read_volume,
    NotifCb, VolCb, CLSID_MMDEVICEENUMERATOR,
};
use super::net::sample_net;
use super::power::{sample_power, smooth_power};
use super::wifi::{sample_wifi, wifi_failure_message, WIFI_CONNECT_TIMEOUT_SECS};
use super::wlan::{
    connect_wlan, connect_wlan_with_password, delete_wifi_profile, disconnect_wlan,
    wifi_settle_followups, WifiAttempt, WlanNotify,
};
use super::{CbMsg, SysCmd, SysSnapshot};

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

    fn bind_default_render(&mut self, snap: &Arc<Mutex<SysSnapshot>>, cb_tx: &mpsc::Sender<CbMsg>) {
        let Some(enumerator) = &self.enumerator else {
            return;
        };
        let dev = match unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) } {
            Ok(d) => d,
            Err(hr) => {
                eprintln!(
                    "[sysstatus] GetDefaultAudioEndpoint(render) failed 0x{:08X}",
                    hr.code().0 as u32
                );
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
                eprintln!(
                    "[sysstatus] Activate default render failed 0x{:08X}",
                    hr.code().0 as u32
                );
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
                // 采样失败不清空已确认的电池存在状态；真无电池由 None 路径更新，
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

    /// 切换默认设备：三角色逐个写目标 id，部分失败回滚已设角色（E0 台架实测语义）。
    fn set_default(
        &mut self,
        snap: &Arc<Mutex<SysSnapshot>>,
        cb_tx: &mpsc::Sender<CbMsg>,
        target: &str,
        is_input: bool,
    ) {
        let fail =
            |w: &Worker, snap: &Arc<Mutex<SysSnapshot>>, msg: &str, supported: Option<bool>| {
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

pub(super) fn worker_main(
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
        match unsafe {
            CoCreateInstance::<_, IMMDeviceEnumerator>(&CLSID_MMDEVICEENUMERATOR, None, CLSCTX_ALL)
        } {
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
                eprintln!(
                    "[sysstatus] CoCreate IMMDeviceEnumerator failed 0x{:08X}",
                    hr.code().0 as u32
                );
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
            Ok(SysCmd::SetDefault { id, is_input }) => w.set_default(&snap, &cb_tx, &id, is_input),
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
            Ok(SysCmd::ConnectWifi {
                ssid,
                profile,
                secured,
            }) => {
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
            Ok(SysCmd::ConnectWifiWithPassword {
                ssid,
                password,
                auth,
                cipher,
            }) => {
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
