//! `sysstatus` 单元测试（纯逻辑 + 两条默认 ignore 的真机冒烟）。

use super::win::norm_guid;
use super::*;
use std::time::Duration;
use windows::Win32::NetworkManagement::WiFi::{
    DOT11_AUTH_ALGO_80211_OPEN, DOT11_AUTH_ALGO_RSNA_PSK, DOT11_AUTH_ALGO_WPA3_SAE,
    DOT11_AUTH_ALGO_WPA_PSK, DOT11_CIPHER_ALGO_CCMP, DOT11_CIPHER_ALGO_GCMP_256,
    DOT11_CIPHER_ALGO_NONE, DOT11_CIPHER_ALGO_TKIP, WLAN_REASON_CODE_ASSOCIATION_TIMEOUT,
    WLAN_REASON_CODE_KEY_MISMATCH, WLAN_REASON_CODE_MSMSEC_AUTH_START_TIMEOUT,
    WLAN_REASON_CODE_MSMSEC_AUTH_SUCCESS_TIMEOUT, WLAN_REASON_CODE_MSMSEC_PROFILE_UNSUPPORTED_AUTH,
    WLAN_REASON_CODE_MSMSEC_PSK_MISMATCH_SUSPECTED, WLAN_REASON_CODE_NO_VISIBLE_AP,
};

// 气泡文案只有本测试模块使用，不是生产 API；口径仍由下面的 `bubble_texts` 钉住。

fn net_bubble_text(net: &NetState) -> String {
    match net {
        NetState::Unknown => "网络状态未知".into(),
        NetState::Offline => "未连接".into(),
        NetState::Wifi { ssid: Some(s) } => format!("Wi-Fi · {s}"),
        NetState::Wifi { ssid: None } => "Wi-Fi（网络名不可用）".into(),
        NetState::Ethernet { name: Some(n) } => format!("有线 · {n}"),
        NetState::Ethernet { name: None } => "有线".into(),
    }
}

fn power_bubble_text(p: &PowerState) -> String {
    if p.has_battery != Some(true) {
        return String::new();
    }
    match p.percent {
        Some(v) if p.charging => format!("{v}% · 充电中"),
        Some(v) => format!("{v}%"),
        None => "电量未知".into(),
    }
}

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
    let near = PowerState {
        percent: Some(73),
        ..prev
    };
    assert_eq!(
        smooth_power(prev, near).percent,
        Some(72),
        "差 1 沿用上次防抖"
    );
    let far = PowerState {
        percent: Some(74),
        ..prev
    };
    assert_eq!(smooth_power(prev, far).percent, Some(74), "差 2 跟新值");
    let charging = PowerState {
        charging: true,
        percent: Some(73),
        ..prev
    };
    assert_eq!(
        smooth_power(prev, charging).percent,
        Some(73),
        "充放电态变了不沿用"
    );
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
        net_bubble_text(&NetState::Wifi {
            ssid: Some("Home".into())
        }),
        "Wi-Fi · Home"
    );
    assert_eq!(
        net_bubble_text(&NetState::Wifi { ssid: None }),
        "Wi-Fi（网络名不可用）"
    );
    assert_eq!(
        net_bubble_text(&NetState::Ethernet {
            name: Some("公司LAN".into())
        }),
        "有线 · 公司LAN"
    );
    assert_eq!(net_bubble_text(&NetState::Ethernet { name: None }), "有线");

    let base = PowerState {
        has_battery: Some(true),
        percent: Some(72),
        charging: false,
        plugged: false,
    };
    assert_eq!(power_bubble_text(&base), "72%");
    assert_eq!(
        power_bubble_text(&PowerState {
            charging: true,
            ..base
        }),
        "72% · 充电中"
    );
    assert_eq!(
        power_bubble_text(&PowerState {
            percent: None,
            ..base
        }),
        "电量未知"
    );
    assert_eq!(
        power_bubble_text(&PowerState {
            has_battery: Some(false),
            ..base
        }),
        ""
    );
}

#[test]
fn virtual_adapter_filter() {
    assert!(is_virtual_adapter(
        "Hyper-V Virtual Ethernet Adapter",
        "vEthernet"
    ));
    assert!(is_virtual_adapter(
        "Bluetooth Device (Personal Area Network)",
        "蓝牙"
    ));
    assert!(is_virtual_adapter("TAP-Windows Adapter V9", "TAP"));
    assert!(is_virtual_adapter(
        "Microsoft Wi-Fi Direct Virtual Adapter",
        "Wi-Fi Direct"
    ));
    assert!(!is_virtual_adapter(
        "Intel(R) Wi-Fi 6E AX211 160MHz",
        "WLAN"
    ));
    assert!(!is_virtual_adapter(
        "Realtek PCIe GbE Family Controller",
        "以太网"
    ));
}

#[test]
fn wifi_list_dedup_and_order() {
    let n =
        |ssid: &str, signal: u8, secured: bool, connected: bool, has_profile: bool| WifiNetwork {
            ssid: ssid.into(),
            signal,
            secured,
            connected,
            has_profile,
            profile: if has_profile {
                Some(format!("profile-{ssid}"))
            } else {
                None
            },
            auth: if secured {
                WifiAuth::Wpa2Psk
            } else {
                WifiAuth::Open
            },
            cipher: if secured {
                WifiCipher::Aes
            } else {
                WifiCipher::None
            },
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
    assert_eq!(
        names,
        vec!["Home", "Office", "Cafe"],
        "已连接最前，其余按信号降序"
    );
    let home = &out[0];
    assert!(home.connected && home.has_profile && home.secured);
    assert_eq!(home.profile.as_deref(), Some("profile-Home"));
    assert_eq!(home.signal, 82, "同名取最强信号");
    let cafe = &out[2];
    assert_eq!(cafe.signal, 55);
    assert!(
        cafe.secured,
        "同名合并时安全标记取或，避免把加密网络显示成开放"
    );
    assert!(out.iter().all(|w| !w.ssid.is_empty()), "空 SSID 不列出");
}

#[test]
fn wifi_connect_kind_by_profile_and_security() {
    assert_eq!(wifi_connect_kind(true, true), WifiConnectKind::SavedProfile);
    assert_eq!(
        wifi_connect_kind(true, false),
        WifiConnectKind::SavedProfile
    );
    assert_eq!(
        wifi_connect_kind(false, false),
        WifiConnectKind::OpenDiscovery
    );
    assert_eq!(
        wifi_connect_kind(false, true),
        WifiConnectKind::NeedPassword
    );
}

#[test]
fn wifi_auth_and_cipher_are_classified_for_profile_generation() {
    assert_eq!(
        classify_wifi_auth(DOT11_AUTH_ALGO_80211_OPEN.0, false),
        WifiAuth::Open
    );
    assert_eq!(
        classify_wifi_auth(DOT11_AUTH_ALGO_80211_OPEN.0, true),
        WifiAuth::Unsupported
    );
    assert_eq!(
        classify_wifi_auth(DOT11_AUTH_ALGO_WPA_PSK.0, true),
        WifiAuth::WpaPsk
    );
    assert_eq!(
        classify_wifi_auth(DOT11_AUTH_ALGO_RSNA_PSK.0, true),
        WifiAuth::Wpa2Psk
    );
    assert_eq!(
        classify_wifi_auth(DOT11_AUTH_ALGO_WPA3_SAE.0, true),
        WifiAuth::Wpa3Sae
    );
    assert_eq!(
        classify_wifi_auth(6, true),
        WifiAuth::Unsupported,
        "WPA2-Enterprise 不能只靠密码"
    );
    assert_eq!(
        classify_wifi_auth(3, true),
        WifiAuth::Unsupported,
        "WPA-Enterprise 不冒充个人热点"
    );
    assert_eq!(
        classify_wifi_cipher(DOT11_CIPHER_ALGO_NONE.0),
        WifiCipher::None
    );
    assert_eq!(
        classify_wifi_cipher(DOT11_CIPHER_ALGO_TKIP.0),
        WifiCipher::Tkip
    );
    assert_eq!(
        classify_wifi_cipher(DOT11_CIPHER_ALGO_CCMP.0),
        WifiCipher::Aes
    );
    assert_eq!(
        classify_wifi_cipher(DOT11_CIPHER_ALGO_GCMP_256.0),
        WifiCipher::Aes
    );
    assert_eq!(classify_wifi_cipher(999), WifiCipher::Other);
    assert!(wifi_password_supported(WifiAuth::Wpa2Psk));
    assert!(wifi_password_supported(WifiAuth::Wpa3Sae));
    assert!(!wifi_password_supported(WifiAuth::Unsupported));
    assert!(!wifi_password_supported(WifiAuth::Open));
}

#[test]
fn wifi_password_validation_rules() {
    assert_eq!(
        validate_wifi_password("1234567", WifiAuth::Wpa2Psk),
        Err("密码至少 8 位")
    );
    assert_eq!(
        validate_wifi_password("12345678", WifiAuth::Wpa2Psk),
        Ok(())
    );
    assert_eq!(
        validate_wifi_password(&"a".repeat(63), WifiAuth::Wpa2Psk),
        Ok(())
    );
    assert_eq!(
        validate_wifi_password(&"z".repeat(64), WifiAuth::Wpa2Psk),
        Err("密码最多 63 位")
    );
    assert_eq!(
        validate_wifi_password(&"0123456789abcdef".repeat(4), WifiAuth::Wpa2Psk),
        Ok(()),
        "64 位十六进制原始密钥合法"
    );
    assert_eq!(
        validate_wifi_password("密码12345678", WifiAuth::Wpa2Psk),
        Err("仅支持英文、数字和符号")
    );
    assert_eq!(
        validate_wifi_password("abc\ndefgh", WifiAuth::Wpa2Psk),
        Err("仅支持英文、数字和符号")
    );
    assert_eq!(
        validate_wifi_password("12345678", WifiAuth::Unsupported),
        Err("此网络加密方式暂不支持")
    );
    assert_eq!(
        validate_wifi_password("with space 123", WifiAuth::Wpa2Psk),
        Ok(()),
        "密码短语可以含空格"
    );
    assert_eq!(
        validate_wifi_password("a&b<c>\"d'567", WifiAuth::Wpa3Sae),
        Ok(())
    );
}

#[test]
fn wifi_profile_xml_picks_schema_auth_and_escapes_text() {
    let xml = build_wifi_profile_xml(
        "Home&5G",
        "a&b<c>d\"e'f",
        WifiAuth::Wpa2Psk,
        WifiCipher::Aes,
    )
    .unwrap();
    assert!(xml.contains("<authentication>WPA2PSK</authentication>"));
    assert!(xml.contains("<encryption>AES</encryption>"));
    assert!(
        xml.contains("<name>Home&amp;5G</name>"),
        "SSID 必须 XML 转义：{xml}"
    );
    assert!(xml.contains("<keyMaterial>a&amp;b&lt;c&gt;d&quot;e&apos;f</keyMaterial>"));
    assert!(xml.contains("<SSID><name>Home&amp;5G</name></SSID>"));
    assert!(!xml.contains("Home&5G"), "原文不能直接漏进 XML");
    let wpa3 =
        build_wifi_profile_xml("Home", "password1", WifiAuth::Wpa3Sae, WifiCipher::Aes).unwrap();
    assert!(wpa3.contains("<authentication>WPA3SAE</authentication>"));
    assert!(wpa3.contains("<encryption>AES</encryption>"));
    let wpa_tkip =
        build_wifi_profile_xml("Old", "password1", WifiAuth::WpaPsk, WifiCipher::Tkip).unwrap();
    assert!(wpa_tkip.contains("<authentication>WPAPSK</authentication>"));
    assert!(wpa_tkip.contains("<encryption>TKIP</encryption>"));
    let wpa2_tkip =
        build_wifi_profile_xml("Old2", "password1", WifiAuth::Wpa2Psk, WifiCipher::Tkip).unwrap();
    assert!(wpa2_tkip.contains("<authentication>WPA2PSK</authentication>"));
    assert!(wpa2_tkip.contains("<encryption>TKIP</encryption>"));
    assert!(
        build_wifi_profile_xml("Ent", "password1", WifiAuth::Unsupported, WifiCipher::Aes).is_err()
    );
    assert!(build_wifi_profile_xml("Home", "short", WifiAuth::Wpa2Psk, WifiCipher::Aes).is_err());
}

#[test]
fn wifi_failure_reasons_are_friendly_fixed_text() {
    assert_eq!(
        wifi_failure_message(WLAN_REASON_CODE_MSMSEC_AUTH_START_TIMEOUT),
        "密码错误，请重试"
    );
    assert_eq!(
        wifi_failure_message(WLAN_REASON_CODE_MSMSEC_PSK_MISMATCH_SUSPECTED),
        "密码错误，请重试"
    );
    assert_eq!(
        wifi_failure_message(WLAN_REASON_CODE_KEY_MISMATCH),
        "密码错误，请重试"
    );
    assert_eq!(
        wifi_failure_message(WLAN_REASON_CODE_ASSOCIATION_TIMEOUT),
        "连接超时，请重试"
    );
    assert_eq!(
        wifi_failure_message(WLAN_REASON_CODE_NO_VISIBLE_AP),
        "网络不可用，请重试"
    );
    assert_eq!(
        wifi_failure_message(WLAN_REASON_CODE_MSMSEC_PROFILE_UNSUPPORTED_AUTH),
        "此网络加密方式暂不支持"
    );
    assert_eq!(
        wifi_failure_message(WLAN_REASON_CODE_MSMSEC_AUTH_SUCCESS_TIMEOUT),
        "密码错误，请重试"
    );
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
    println!(
        "audio ready={} vol={:?} muted={} cb={} endpoints_loaded={}",
        s.audio.ready, s.audio.volume, s.audio.muted, s.audio.callback_ok, s.audio.endpoints_loaded
    );
    println!(
        "net={:?}",
        match &s.net {
            NetState::Wifi { ssid } => format!(
                "Wifi ssid={}（仅本机控制台）",
                ssid.as_deref().unwrap_or("<none>")
            ),
            other => format!("{other:?}"),
        }
    );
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
    let target = if v0 > 0.5 {
        v0 - 0.3
    } else {
        (v0 + 0.3).min(1.0)
    };
    h.set_volume(target);
    std::thread::sleep(Duration::from_millis(800));
    let s1 = h.snapshot();
    let v1 = s1.audio.volume.expect("写入后音量可读");
    println!(
        "volume {v0:.3} -> set {target:.3} -> snapshot {v1:.3} err={:?}",
        s1.last_error
    );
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
        println!(
            "default switched: out_id changed={} err={:?}",
            s4.audio.out_id.as_deref() == Some(other_id.as_str()),
            s4.last_error
        );
        assert_eq!(
            s4.audio.out_id.as_deref(),
            Some(other_id.as_str()),
            "切换后默认应指向目标"
        );
        h.set_default(&orig_id, false);
        std::thread::sleep(Duration::from_millis(1500));
        let s5 = h.snapshot();
        assert_eq!(
            s5.audio.out_id.as_deref(),
            Some(orig_id.as_str()),
            "应能切回原默认"
        );
    } else {
        println!("本机只有一个输出设备，跳过切换往返");
    }
    h.shutdown();
}

#[test]
fn guid_norm_matches_across_writings() {
    assert_eq!(
        norm_guid("{5E109503-B12D-4FC7-967A-FE757E831721}"),
        "5E109503-B12D-4FC7-967A-FE757E831721"
    );
    assert_eq!(
        norm_guid("5e109503-b12d-4fc7-967a-fe757e831721"),
        "5E109503-B12D-4FC7-967A-FE757E831721"
    );
}
