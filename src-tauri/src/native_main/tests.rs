use std::time::Instant;

use minicard_core::config::{CardInstance, CardKind, Op};
use minicard_mainui::data::plan_visibility_intent;
use minicard_mainui::edit;
use minicard_mainui::edit::EditStyle;
use minicard_mainui::PreviewData;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{WM_CLOSE, WM_KEYDOWN};

use super::edit_ime::{
    edit_font_height_px, edit_margin_lparam, edit_popup_wndproc, edit_subclass,
    should_close_edit_on_deactivate,
};
use super::preview::cards_fingerprint;
use super::wndproc::wndproc;
use super::*;

fn hwnd(v: isize) -> HWND {
    HWND(v as *mut core::ffi::c_void)
}

#[test]
fn edit_survives_activation_of_its_own_popup_or_child() {
    let popup = hwnd(1);
    let edit = hwnd(2);
    assert!(!should_close_edit_on_deactivate(popup, popup, edit));
    assert!(!should_close_edit_on_deactivate(edit, popup, edit));
}

#[test]
fn edit_closes_when_another_window_activates() {
    let popup = hwnd(1);
    let edit = hwnd(2);
    assert!(should_close_edit_on_deactivate(hwnd(3), popup, edit));
    assert!(should_close_edit_on_deactivate(
        HWND::default(),
        popup,
        edit
    ));
}

#[test]
fn edit_rect_scales_dip_to_physical_pixels() {
    let r = minicard_ui::Rect::new(100.0, 50.0, 160.0, 30.0);
    // 96dpi：DIP == 物理像素，只减 2px 内缩。
    assert_eq!(edit::popup_rect_px(r, 96.0), (100, 50, 158, 28));
    // 150%：左上和宽高一起乘 1.5。
    assert_eq!(edit::popup_rect_px(r, 144.0), (150, 75, 238, 43));
    // 原生 EDIT 的字号/内边距与静态 EditStyle 同源（14/20、左右 8/12 DIP）。
    assert_eq!(edit_font_height_px(&EditStyle::numeric(), 96.0), -14);
    assert_eq!(edit_margin_lparam(&EditStyle::numeric(), 96.0), 0x0008_0008);
    assert_eq!(edit_margin_lparam(&EditStyle::city(), 96.0), 0x000c_000c);
    assert_eq!(edit_font_height_px(&EditStyle::city(), 144.0), -21);
}

fn card(id: &str, kind: CardKind, enabled: bool) -> CardInstance {
    CardInstance {
        id: id.into(),
        kind,
        enabled,
        size: kind.default_size(),
        pos: [10.0, 20.0],
        refresh_ms: 1000,
        pinned: false,
        show_gpu: true,
        warn90: true,
        todo: Vec::new(),
    }
}

/// 迁到 T1 的纯显隐规划：目标绝对值、按记录 id 精确命中、模板才 card.add。
#[test]
fn visibility_intent_is_absolute_and_exact() {
    let mut cfg = Config::default();
    cfg.cards = vec![
        card("perf-1", CardKind::Performance, true),
        card("weather-1", CardKind::Weather, false),
    ];
    let (target, op) =
        plan_visibility_intent(&cfg, &CardKind::Performance, Some("perf-1"), false, 42).unwrap();
    assert!(!target, "关闭目标必须是绝对值 false，不能读盘取反");
    assert_eq!(
        op,
        Op::CardEnable {
            id: Some("perf-1".into()),
            kind: Some(CardKind::Performance),
            enabled: false,
        }
    );
    let (target, op) =
        plan_visibility_intent(&cfg, &CardKind::Weather, Some("weather-1"), true, 42).unwrap();
    assert!(target);
    assert_eq!(
        op,
        Op::CardEnable {
            id: Some("weather-1".into()),
            kind: Some(CardKind::Weather),
            enabled: true,
        }
    );
    // 已是目标态 / 模板关闭：无操作，重复触发不会反复写。
    assert!(
        plan_visibility_intent(&cfg, &CardKind::Performance, Some("perf-1"), true, 42).is_none()
    );
    assert!(
        plan_visibility_intent(&cfg, &CardKind::Weather, Some("weather-1"), false, 42).is_none()
    );
    assert!(plan_visibility_intent(&cfg, &CardKind::Todo, None, false, 42).is_none());

    // 模板打开：卡种默认尺寸/刷新，恰一条 CardAdd。
    let (target, op) = plan_visibility_intent(&cfg, &CardKind::Todo, None, true, 42).unwrap();
    assert!(target);
    let Op::CardAdd { card, insert } = op else {
        panic!("模板打开必须走 card.add")
    };
    assert_eq!(card.id, "todo-42");
    assert_eq!(card.kind, CardKind::Todo);
    assert!(card.enabled);
    assert_eq!(card.size, CardKind::Todo.default_size());
    assert_eq!(
        card.refresh_ms,
        minicard_mainui::data::default_refresh_ms(&CardKind::Todo)
    );
    assert_eq!(insert, None);
    let (_, op) = plan_visibility_intent(&cfg, &CardKind::Disks, None, true, 7).unwrap();
    match op {
        Op::CardAdd { card, .. } => assert_eq!(card.refresh_ms, 5000),
        other => panic!("磁盘模板打开应走 card.add，实际 {other:?}"),
    }
}

/// 同卡种有历史重复启用记录时仍只指向第一条启用的记录 id；绝不误写第二条。
#[test]
fn visibility_intent_targets_only_first_enabled_duplicate() {
    let mut cfg = Config::default();
    cfg.cards = vec![
        card("clock-off", CardKind::Clock, false),
        card("clock-1", CardKind::Clock, true),
        card("clock-2", CardKind::Clock, true),
    ];
    // 统一卡堆定位第一条启用记录 clock-1。
    let preview = PreviewData::build(
        &cfg,
        &minicard_core::data::DataSnapshot::default(),
        None,
        None,
        None,
        "test",
        Instant::now(),
    );
    let selected = preview
        .desk_cards()
        .iter()
        .find(|c| c.kind() == &CardKind::Clock)
        .unwrap();
    assert_eq!(selected.view.id, "clock-1");
    let (target, op) = plan_visibility_intent(
        &cfg,
        &CardKind::Clock,
        Some(selected.view.id.as_str()),
        false,
        1,
    )
    .unwrap();
    assert!(!target);
    assert_eq!(
        op,
        Op::CardEnable {
            id: Some("clock-1".into()),
            kind: Some(CardKind::Clock),
            enabled: false,
        }
    );
    let mut after = cfg.clone();
    op.apply(&mut after).unwrap();
    assert!(
        after.cards[2].enabled,
        "第二条重复启用记录本轮不整理、不被误关"
    );
    assert!(!after.cards[1].enabled);
}

/// 指纹只对卡片集合变化敏感：同集合恒等，翻启用态/挪位置必须变
/// （poll_card_pending 靠它察觉绘制进程已落盘）。
#[test]
fn cards_fingerprint_tracks_membership_and_enabled() {
    let a = vec![card("perf-1", CardKind::Performance, true)];
    assert_eq!(cards_fingerprint(&a), cards_fingerprint(&a));
    let b = vec![card("perf-1", CardKind::Performance, false)];
    assert_ne!(cards_fingerprint(&a), cards_fingerprint(&b));
    let mut c = a.clone();
    c[0].pos = [99.0, 20.0];
    assert_ne!(cards_fingerprint(&a), cards_fingerprint(&c));
    assert_ne!(
        cards_fingerprint(&a),
        cards_fingerprint(&[]),
        "空集合不能和非空集合撞指纹"
    );
}

/// 可注入 panic：主窗/EDIT 浮窗/EDIT 子类化三个 `extern "system"` 入口各自把 panic 拦在 FFI 内。
#[test]
fn injected_panics_in_native_callbacks_are_contained() {
    let h = hwnd(0);
    crate::ffi_test::arm("native.edit_popup");
    assert_eq!(
        unsafe { edit_popup_wndproc(h, 0, WPARAM(0), LPARAM(0)) },
        LRESULT(0)
    );
    crate::ffi_test::arm("native.edit_subclass");
    assert_eq!(
        unsafe { edit_subclass(h, WM_KEYDOWN, WPARAM(0x41), LPARAM(0), 0, 0) },
        LRESULT(0)
    );
    crate::ffi_test::arm("native.wndproc");
    assert_eq!(
        unsafe { wndproc(h, WM_CLOSE, WPARAM(0), LPARAM(0)) },
        LRESULT(0)
    );
}
