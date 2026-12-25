//! `store` 单元测试（五段文件 / 所有权 / 意图队列 / 迁移 / 指纹）。
//!
//! 这些单测验证五段文件/inbox 协议，只适用于正常分段模式；回退模式的单文件读写与
//! 指纹由 `tests/legacy_config_hot_reload.rs`（运行期）和 feature-only 集成文件单独覆盖。

use super::inbox::{intent_name, max_seq, scan_max_seq, seq_of};
use super::*;
use crate::config::{CardInstance, CardKind, Config, DockItem, SIZE_VERSION};
use crate::glass::GlassProfile;
use std::fs;
use std::path::{Path, PathBuf};

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "minicard-store-{}-{}-{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

/// 卡在某个临时目录里跑：直接改 MC_CONFIG_DIR（串行化在 FS_LOCK 上）。
fn in_dir<T>(tag: &str, f: impl FnOnce(&Path) -> T) -> T {
    let _g = FS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tmp_dir(tag);
    std::env::set_var("MC_CONFIG_DIR", &d);
    let out = f(&d);
    let _ = fs::remove_dir_all(&d);
    out
}

fn write_legacy_body(dir: &Path, body: &str) {
    fs::write(dir.join(LEGACY_FILE), body).unwrap();
}

/// theme 是用户选择（玻璃深浅），迁移层任何角色都不许改写它（D3 归一已撤销）。
#[test]
fn theme_is_user_choice_migrations_never_touch() {
    for want in [
        crate::config::Theme::Light,
        crate::config::Theme::Dark,
        crate::config::Theme::System,
    ] {
        for role in [Role::Shell, Role::Render, Role::Standalone] {
            let mut cfg = Config::default();
            cfg.settings.theme = want;
            run_version_migrations(&mut cfg, role);
            assert_eq!(cfg.settings.theme, want, "{role:?} 不许改写用户选择");
        }
    }
}

/// 旧单文件 → 五个段文件，字段逐个对得上；旧文件留档不删。
#[test]
fn migration_splits_every_field() {
    in_dir("migrate", |dir| {
        write_legacy_body(
            dir,
            r#"
main_window = [11.0, 22.0, 992.0, 672.0]
main_maxed = true
size_version = 4
ui_version = 1
notify_size_version = 2
notify_dock_version = 1
dock_item_ids_version = 1

[settings]
autostart = true
close_to_tray = false
hotkey = "Ctrl+Alt+Q"
hotkey_on = true
z_order = "Top"
glass_alpha = 42
glass_mode = "acrylic"
glass_blur = 66
theme = "Light"
accent = [1, 2, 3]
update_auto = false
notify_card = true
notify_privacy_ack = true
notify_show_body = false
notify_max_per_app = 3
pending_update = "0.1.7"
snap_on_drag = false
card_gap = 12.0
weather_city = "杭州"
weather_lat = 30.1
weather_lon = 120.2
weather_wxid = "101210101"

[pomodoro]
mode = "run"
dur = 25
remain_ms = 1000.0
end_unix_ms = 1700000000000

[[cards]]
id = "perf-1"
kind = "Performance"
enabled = false
size = [240.0, 120.0]
pos = [100.0, 200.0]
refresh_ms = 2000
pinned = true
show_gpu = false
warn90 = false

[dock]
enabled = true
pinned = true
cx = 960.0
y = 1000.0
size = 56
mag = 70
z = "Desktop"
hide_desktop_icons = true
notify = false
auto_hide = true

[[dock.items]]
id = "d1"
name = "A"
path = "C:\\a.exe"
args = "--x"
icon = "i.png"
divider_before = true
"#,
        );
        let old = {
            let text = fs::read_to_string(dir.join(LEGACY_FILE)).unwrap();
            toml::from_str::<Config>(&text).unwrap()
        };
        assert!(ensure_migrated().unwrap(), "应报告迁移做了事");
        assert!(dir.join(LEGACY_BAK).exists(), "旧文件必须留档");
        assert!(!dir.join(LEGACY_FILE).exists(), "旧文件应改名");
        for s in Section::ALL {
            assert!(dir.join(s.file()).exists(), "{} 没生成", s.file());
        }
        let cfg = load();
        // 逐字段比对（除了「迁移时会重算」的清洗型字段）
        assert_eq!(cfg.settings.autostart, old.settings.autostart);
        assert_eq!(cfg.settings.close_to_tray, old.settings.close_to_tray);
        assert_eq!(cfg.settings.hotkey, old.settings.hotkey);
        assert_eq!(cfg.settings.hotkey_on, old.settings.hotkey_on);
        assert_eq!(cfg.settings.z_order, old.settings.z_order);
        assert_eq!(cfg.settings.glass_alpha, 42);
        assert_eq!(cfg.settings.glass_mode, "acrylic");
        assert_eq!(cfg.settings.glass_blur, 66);
        assert_eq!(cfg.settings.glass_profile, None, "旧配置迁移后仍无显式新档位（纯兼容数据）");
        assert_eq!(
            cfg.settings.effective_glass_profile(),
            GlassProfile::default(),
            "旧配置首次被新版读取时走新默认 30/30"
        );
        assert_eq!(
            cfg.settings.theme, old.settings.theme,
            "theme 是用户选择，拆分迁移原样保留"
        );
        assert_eq!(cfg.settings.accent, [1, 2, 3]);
        assert!(!cfg.settings.update_auto);
        assert!(cfg.settings.notify_card);
        assert!(cfg.settings.notify_privacy_ack);
        assert!(!cfg.settings.notify_show_body);
        assert_eq!(cfg.settings.notify_max_per_app, 3);
        assert_eq!(cfg.settings.pending_update.as_deref(), Some("0.1.7"));
        assert!(!cfg.settings.snap_on_drag);
        assert_eq!(cfg.settings.card_gap, 12.0);
        assert_eq!(cfg.settings.weather_city, "杭州");
        assert_eq!(cfg.settings.weather_lat, Some(30.1));
        assert_eq!(cfg.settings.weather_lon, Some(120.2));
        assert_eq!(cfg.settings.weather_wxid.as_deref(), Some("101210101"));
        assert_eq!(cfg.main_window, [11.0, 22.0, 992.0, 672.0]);
        assert!(cfg.main_maxed);
        assert_eq!(cfg.size_version, 4);
        assert_eq!(cfg.ui_version, 1);
        assert_eq!(cfg.notify_size_version, 2);
        assert_eq!(cfg.notify_dock_version, 1);
        assert_eq!(cfg.dock_item_ids_version, 1);
        assert_eq!(cfg.cards.len(), 1);
        assert_eq!(cfg.cards[0].id, "perf-1");
        assert!(!cfg.cards[0].enabled);
        assert_eq!(cfg.cards[0].pos, [100.0, 200.0]);
        assert_eq!(cfg.cards[0].refresh_ms, 2000);
        assert!(cfg.cards[0].pinned);
        assert!(!cfg.cards[0].show_gpu);
        assert!(!cfg.cards[0].warn90);
        assert!(cfg.dock.enabled);
        assert!(cfg.dock.pinned);
        assert_eq!(cfg.dock.cx, 960.0);
        assert_eq!(cfg.dock.y, 1000.0);
        assert_eq!(cfg.dock.size, 56);
        assert_eq!(cfg.dock.mag, 70);
        assert_eq!(cfg.dock.z, crate::config::ZOrder::Desktop);
        assert!(cfg.dock.hide_desktop_icons);
        assert!(!cfg.dock.notify);
        assert!(cfg.dock.auto_hide);
        assert_eq!(cfg.dock.items.len(), 1);
        assert_eq!(cfg.dock.items[0].id, "d1");
        assert_eq!(cfg.dock.items[0].args, "--x");
        assert!(cfg.dock.items[0].divider_before);
        let pomo = cfg.pomodoro.expect("番茄钟运行态要迁过来");
        assert_eq!(pomo.mode, "run");
        assert_eq!(pomo.dur, 25);
        assert_eq!(pomo.end_unix_ms, Some(1700000000000));
        // 二次迁移必须是 no-op
        assert!(!ensure_migrated().unwrap(), "重复迁移不应再动盘");
    });
}

/// 单写者：壳的 save 只写 settings/window；cards/dock 的改动走意图，且**不碰**别人的文件。
#[test]
fn shell_never_writes_render_owned_files() {
    in_dir("owner", |dir| {
        ensure_migrated().unwrap();
        let cards_before = fs::read_to_string(dir.join("cards.toml")).unwrap();
        let dock_before = fs::read_to_string(dir.join("dock.toml")).unwrap();
        let stamp_before = max_seq(dir, 0);

        with_role(Role::Shell, || {
            let mut cfg = Config::load();
            cfg.settings.glass_profile = Some(GlassProfile::new(30, 77));
            cfg.cards[0].enabled = false;
            cfg.dock.items.push(DockItem {
                id: "new".into(),
                name: "N".into(),
                path: "C:\\n.exe".into(),
                ..Default::default()
            });
            cfg.save().unwrap();
        });

        assert_eq!(
            fs::read_to_string(dir.join("cards.toml")).unwrap(),
            cards_before,
            "壳不许写 cards.toml"
        );
        assert_eq!(
            fs::read_to_string(dir.join("dock.toml")).unwrap(),
            dock_before,
            "壳不许写 dock.toml"
        );
        assert_eq!(
            Config::load().settings.effective_glass_profile().blur,
            77,
            "自己的段要立刻落盘"
        );
        assert!(max_seq(dir, 0) > stamp_before, "别人的段应变成意图");
        // 绘制进程吃掉意图 → 两边的改动都在
        with_role(Role::Render, || {
            let mut cfg = Config::load();
            assert_eq!(
                cfg.settings.effective_glass_profile().blur,
                77,
                "绘制的 load 要看到壳的设置"
            );
            assert_eq!(poll_inbox(&mut cfg).unwrap(), 2, "两条意图都要生效");
            assert!(cfg.dock.items.iter().any(|i| i.path == "C:\\n.exe"));
        });
        let fin = load();
        assert!(!fin.cards[0].enabled);
        assert!(fin.dock.items.iter().any(|i| i.path == "C:\\n.exe"));
        assert_eq!(fin.settings.effective_glass_profile().blur, 77);
    });
}

/// 未知 op / 坏 schema 不阻塞后面的意图，并进 `failed/`。
#[test]
fn unknown_ops_do_not_block_queue() {
    in_dir("unknown", |dir| {
        ensure_migrated().unwrap();
        // 手写三条：正常、未知 op、正常
        let seqs = [1u64, 2, 3];
        let ops = [
            (
                "dock.item.add",
                serde_json::json!({"item": {"id": "x1", "path": "C:\\x1.exe"}, "insert": null}),
            ),
            ("dock.explode", serde_json::json!({})),
            (
                "dock.item.add",
                serde_json::json!({"item": {"id": "x2", "path": "C:\\x2.exe"}, "insert": null}),
            ),
        ];
        for (i, (op, body)) in ops.into_iter().enumerate() {
            let it = Intent {
                schema_version: SCHEMA_VERSION,
                seq: seqs[i],
                op: op.into(),
                body,
            };
            fs::create_dir_all(dir.join(INBOX_DIR)).unwrap();
            fs::write(
                dir.join(INBOX_DIR).join(intent_name(&it)),
                serde_json::to_string(&it).unwrap(),
            )
            .unwrap();
        }
        let mut cfg = load();
        assert_eq!(poll_inbox(&mut cfg).unwrap(), 2, "未知 op 不能吃掉后面的");
        let ids: Vec<String> = cfg.dock.items.iter().map(|i| i.id.clone()).collect();
        assert!(ids.contains(&"x1".to_owned()) && ids.contains(&"x2".to_owned()));
        assert!(
            dir.join(INBOX_DIR).join("failed").exists(),
            "未知 op 要进 failed/"
        );
        assert_eq!(
            fs::read_dir(dir.join(INBOX_DIR))
                .unwrap()
                .flatten()
                .filter(|e| e.path().extension().map(|x| x == "json").unwrap_or(false))
                .count(),
            0,
            "处理完的意图文件要删掉"
        );
    });
}

/// 应用列表双击/陈旧视图重放：同稳定 id 或同启动路径（大小写/斜杠不同）只插入一条。
#[test]
fn dock_item_add_is_idempotent_by_stable_id_and_normalized_path() {
    let mut cfg = Config::default();
    cfg.dock.items.clear();
    let first = Op::DockItemAdd {
        item: DockItem {
            id: "app-0123456789abcdef".into(),
            name: "演示应用".into(),
            path: r"C:\Apps\Demo.exe".into(),
            args: "--profile work".into(),
            ..Default::default()
        },
        insert: Some(0),
    };
    first.apply(&mut cfg).unwrap();
    first.apply(&mut cfg).unwrap();
    assert_eq!(cfg.dock.items.len(), 1, "同 id 重复提交不新增");
    // 旧调用方生成别的 id、路径写法也不同：规范化后仍是同一条。
    let same_path = Op::DockItemAdd {
        item: DockItem {
            id: "legacy-different-id".into(),
            name: "Demo".into(),
            path: "c:/apps/demo.EXE".into(),
            ..Default::default()
        },
        insert: None,
    };
    same_path.apply(&mut cfg).unwrap();
    assert_eq!(cfg.dock.items.len(), 1, "同路径大小写/斜杠不同仍幂等");
    assert_eq!(cfg.dock.items[0].name, "演示应用");
    assert_eq!(cfg.dock.items[0].id, "app-0123456789abcdef");
    // 不同目标正常加入；insert=0 仍由调用方掌控（主界面传回收站前下标）。
    let other = Op::DockItemAdd {
        item: DockItem {
            id: "app-fedcba9876543210".into(),
            name: "另一个应用".into(),
            path: r"C:\Apps\Other.exe".into(),
            ..Default::default()
        },
        insert: Some(0),
    };
    other.apply(&mut cfg).unwrap();
    assert_eq!(cfg.dock.items.len(), 2);
    assert_eq!(cfg.dock.items[0].name, "另一个应用");
}

/// 幂等：同一批意图重复消费不会生效第二次（模拟「落盘成功、删文件前被杀」）。
#[test]
fn applied_seq_prevents_replay() {
    in_dir("idem", |dir| {
        ensure_migrated().unwrap();
        let mut cfg = load();
        let op = Op::DockItemAdd {
            item: DockItem {
                id: "y".into(),
                path: "C:\\y.exe".into(),
                ..Default::default()
            },
            insert: None,
        };
        let seq = enqueue(op.clone()).unwrap();
        assert_eq!(poll_inbox(&mut cfg).unwrap(), 1);
        // 重新投同一个 seq（模拟文件没删掉）
        let it = Intent {
            schema_version: SCHEMA_VERSION,
            seq,
            op: op.name().into(),
            body: op.body(),
        };
        fs::create_dir_all(dir.join(INBOX_DIR)).unwrap();
        fs::write(
            dir.join(INBOX_DIR).join(intent_name(&it)),
            serde_json::to_string(&it).unwrap(),
        )
        .unwrap();
        let mut cfg2 = load();
        assert_eq!(poll_inbox(&mut cfg2).unwrap(), 0, "已生效的 seq 不许重放");
        assert_eq!(
            cfg2.dock
                .items
                .iter()
                .filter(|i| i.path == "C:\\y.exe")
                .count(),
            1,
            "不能出现第二条"
        );
    });
}

/// 意图文件只由 tmp→rename 落盘：进程被强杀也不会留下半截 JSON。
#[test]
fn intent_files_are_never_half_written() {
    in_dir("atomic", |dir| {
        ensure_migrated().unwrap();
        for i in 0..50 {
            let op = Op::DockItemAdd {
                item: DockItem {
                    id: format!("a{i}"),
                    path: format!("C:\\a{i}.exe"),
                    ..Default::default()
                },
                insert: None,
            };
            enqueue(op).unwrap();
        }
        // 所有文件都必须能完整解析
        let mut n = 0;
        for e in fs::read_dir(dir.join(INBOX_DIR)).unwrap().flatten() {
            let p = e.path();
            if p.extension().map(|x| x != "json").unwrap_or(true) {
                continue;
            }
            let t = fs::read_to_string(&p).unwrap();
            let it: Intent = serde_json::from_str(&t).expect("意图文件必须完整");
            assert_eq!(it.schema_version, SCHEMA_VERSION);
            n += 1;
        }
        assert_eq!(n, 50);
        // seq 严格递增、无空洞
        let mut seqs: Vec<u64> = fs::read_dir(dir.join(INBOX_DIR))
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().to_str().and_then(seq_of))
            .collect();
        seqs.sort();
        assert_eq!(seqs, (1..=50).collect::<Vec<u64>>());
    });
}

/// 指纹只看 `inbox/`：失败档案（`failed/`）变化不该引起热载，但队列进出必须看见。
/// 仅分段模式适用；回退模式不消费 inbox，其指纹由独立集成测试覆盖。
#[cfg(not(feature = "legacy_config"))]
#[test]
fn stamp_tracks_inbox_but_not_the_failed_archive() {
    in_dir("stamp-scope", |dir| {
        ensure_migrated().unwrap();
        let inbox = dir.join(INBOX_DIR);
        let failed = inbox.join("failed");
        fs::create_dir_all(&failed).unwrap();
        let base = stamp();
        // 失败档案里多一份（它不会再被谁消费）→ 指纹不动
        fs::write(failed.join("0000000009-dock-explode.json"), "{}").unwrap();
        fs::write(failed.join("0000000009-dock-explode.json.why"), "未知 op").unwrap();
        assert_eq!(base, stamp(), "failed/ 里多一份档案不该触发热载");
        // 队列里多一条 → 指纹必须变（消费者的热载靠它）
        fs::write(inbox.join("0000000012-card-enable.json"), "{}").unwrap();
        assert_ne!(base, stamp(), "inbox/ 里多一条必须让指纹变");
        // 被消费（文件删掉）→ 指纹也要变
        let with_one = stamp();
        fs::remove_file(inbox.join("0000000012-card-enable.json")).unwrap();
        assert_ne!(with_one, stamp(), "意图被删掉同样要让指纹回落");
    });
}

/// 指纹仍然对「投意图 / 吃掉意图」敏感 —— 缓存不许把热载拖成瞎的。
#[cfg(not(feature = "legacy_config"))]
#[test]
fn stamp_follows_intent_enqueue_and_consume() {
    in_dir("stamp-live", |_dir| {
        ensure_migrated().unwrap();
        let s0 = stamp();
        assert_eq!(s0, stamp(), "什么都没变时指纹必须稳定");
        enqueue(Op::DockItemAdd {
            item: DockItem {
                id: "s1".into(),
                path: "C:\\s1.exe".into(),
                ..Default::default()
            },
            insert: None,
        })
        .unwrap();
        let s1 = stamp();
        assert_ne!(s0, s1, "新意图必须让指纹变");
        let mut cfg = load();
        assert_eq!(poll_inbox(&mut cfg).unwrap(), 1);
        let s2 = stamp();
        assert_ne!(s1, s2, "意图被吃掉（文件删除 + 段文件重写）也要让指纹变");
        assert_eq!(s2, stamp(), "吃完之后再查必须稳定");
    });
}

/// 台架（默认 ignore）：量一下 `scan_max_seq` 的真实成本 —— 决定值不值得给目录做索引。
/// `cargo test --release --lib bench_scan_max_seq -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_scan_max_seq() {
    in_dir("bench-scan", |dir| {
        let inbox = dir.join(INBOX_DIR);
        fs::create_dir_all(&inbox).unwrap();
        for n in [0usize, 8, 100, 1000] {
            // 补到 n 条（只增不减：n 是递增的）
            let cur = fs::read_dir(&inbox).unwrap().count();
            for i in cur..n {
                fs::write(
                    inbox.join(format!("{i:010}-card-enable.json")),
                    "{\"schema_version\":1,\"seq\":1,\"op\":\"card.enable\",\"body\":{\"id\":null,\"kind\":null,\"enabled\":true}}",
                )
                .unwrap();
            }
            let iters = 2000;
            let t = std::time::Instant::now();
            let mut acc = 0u64;
            for _ in 0..iters {
                acc = acc.wrapping_add(scan_max_seq(&inbox));
            }
            let per = t.elapsed().as_nanos() as f64 / iters as f64;
            println!(
                "scan_max_seq {n:>4} 条：{per:>8.2} ns/次 = {:.2} µs（acc {acc}）",
                per / 1000.0
            );
        }
        // 顺带量「5 个段文件的 metadata」这一半
        let iters = 2000;
        let t = std::time::Instant::now();
        let mut acc = 0u64;
        for _ in 0..iters {
            for sec in Section::ALL {
                if let Ok(md) = fs::metadata(dir.join(sec.file())) {
                    acc = acc.wrapping_add(md.len());
                }
            }
        }
        println!(
            "5 个段文件 metadata：{:.2} µs/次（acc {acc}）",
            (t.elapsed().as_nanos() as f64 / iters as f64) / 1000.0
        );
    });
}

/// 段文件写坏 → 回退默认 + 留 `.bad` 取证，不崩。
#[test]
fn broken_section_falls_back_and_keeps_evidence() {
    in_dir("broken", |dir| {
        ensure_migrated().unwrap();
        fs::write(dir.join("cards.toml"), "[[cards]\nid = ").unwrap();
        let cfg = load();
        assert_eq!(cfg.cards.len(), 2, "坏文件回退默认（含两张种子卡）");
        assert!(dir.join("cards.toml.bad").exists(), "坏文件要留取证副本");
    });
}

/// `with_role` 是线程局部覆盖：同一进程里两个「进程」互不串味。
#[test]
fn role_override_is_thread_local() {
    in_dir("role", |_dir| {
        let a = with_role(Role::Shell, || role());
        let b = with_role(Role::Render, || role());
        assert_eq!(a, Role::Shell);
        assert_eq!(b, Role::Render);
        assert_eq!(role(), Role::Standalone, "覆盖退出后回到进程默认");
    });
}

fn count_json(dir: &Path) -> usize {
    fs::read_dir(dir.join(INBOX_DIR))
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().extension().map(|x| x == "json").unwrap_or(false))
                .count()
        })
        .unwrap_or(0)
}

fn json_names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| e.file_name().to_str().map(str::to_owned))
                .filter(|n| n.ends_with(".json"))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// 每个角色只吃自己的段：卡片意图不能被壳顺手清掉，设置意图也不能被绘制吃掉。
///
/// 这条同时钉住「两条游标各记各的文件」—— 共用一个游标时会出这种事：壳跳过卡片意图
/// 却把游标顶高，绘制进程上来就把那条意图当成「已生效」直接删了。
#[test]
fn each_role_only_consumes_its_own_sections() {
    in_dir("scope", |dir| {
        ensure_migrated().unwrap();
        // 壳改卡片 + Dock → 两条意图
        with_role(Role::Shell, || {
            let mut cfg = Config::load();
            cfg.cards[0].enabled = false;
            cfg.dock.size = 56;
            cfg.save().unwrap();
        });
        assert_eq!(count_json(dir), 2, "壳的两处改动都要变成意图");
        // 壳吃自己的 inbox：两条都不是它的段 → 一条都不能少
        with_role(Role::Shell, || {
            let mut cfg = Config::load();
            assert_eq!(poll_inbox(&mut cfg).unwrap(), 0, "壳不该吃卡片/Dock 意图");
            assert!(cfg.cards[0].enabled, "更不该把改动应用进内存");
        });
        assert_eq!(count_json(dir), 2, "不是自己的意图必须原样留在队列里");
        // 绘制吃：两条都生效
        with_role(Role::Render, || {
            let mut cfg = Config::load();
            assert_eq!(poll_inbox(&mut cfg).unwrap(), 2);
            assert!(!cfg.cards[0].enabled);
            assert_eq!(cfg.dock.size, 56);
        });
        assert_eq!(count_json(dir), 0, "生效后要删文件");

        // 反方向：绘制改设置 → 壳吃
        with_role(Role::Render, || {
            let mut cfg = Config::load();
            cfg.settings.glass_profile = Some(GlassProfile::new(51, 64));
            cfg.save().unwrap();
            let mut cfg = Config::load();
            assert_eq!(poll_inbox(&mut cfg).unwrap(), 0, "绘制不该吃设置意图");
        });
        with_role(Role::Shell, || {
            let mut cfg = Config::load();
            assert_eq!(poll_inbox(&mut cfg).unwrap(), 1);
            assert_eq!(
                cfg.settings.effective_glass_profile(),
                GlassProfile { thickness: 51, blur: 64 }
            );
        });
        assert_eq!(
            load().settings.effective_glass_profile(),
            GlassProfile { thickness: 51, blur: 64 },
            "壳落盘后是真值"
        );
    });
}

/// 版本位也要能走意图：绘制进程做完卡片迁移把 `size_version` 顶上去，
/// 但它不拥有 settings.toml，只能发 `settings.update` 给壳。
///
/// 反例是这条的动机：版本位顶不上去 → 每次启动都重跑迁移，而
/// `notify_dock_version` 那条会把用户手动开回来的通知卡再关掉。
#[test]
fn version_bump_flows_through_intent() {
    in_dir("verintent", |_dir| {
        ensure_migrated().unwrap();
        // 人为退回版本位 + 卡尺寸（模拟「只还原了一份老的 settings.toml」）
        with_role(Role::Shell, || {
            let mut cfg = Config::load();
            cfg.size_version = 0;
            cfg.cards[0].size = [320.0, 190.0];
            cfg.save().unwrap();
        });
        // 绘制进程启动：先吃掉「尺寸退回」的意图，再跑自己那段迁移
        with_role(Role::Render, || {
            let mut cfg = Config::load();
            assert_eq!(cfg.poll_inbox().unwrap(), 1, "壳投的卡尺寸要生效");
            assert_eq!(cfg.cards[0].size, [320.0, 190.0]);
            assert!(ensure_migrated().unwrap(), "版本位老了 → 必须迁一次");
        });
        let c = load();
        assert_eq!(
            c.cards[0].size,
            c.cards[0].kind.default_size(),
            "迁移后卡尺寸落到该类型的固定尺寸"
        );
        assert_eq!(
            c.size_version, 0,
            "绘制进程不拥有 settings.toml：版本位还在等壳"
        );
        with_role(Role::Shell, || {
            let mut cfg = Config::load();
            assert_eq!(
                cfg.poll_inbox().unwrap(),
                1,
                "版本位要变成 settings.update 意图"
            );
            assert_eq!(cfg.size_version, SIZE_VERSION);
        });
        assert_eq!(load().size_version, SIZE_VERSION, "壳落盘后版本位是真值");
        // 再跑一次迁移必须 no-op
        with_role(Role::Render, || {
            assert!(!ensure_migrated().unwrap(), "版本位已顶上去，不该再迁一遍");
        });
    });
}

/// seq 下界必须看盘上游标，不能信内存里的旧值。
///
/// 场景：壳 load 出一份配置（当时绘制进程的游标还是 0），随后绘制进程把 inbox 吃到 4；
/// 壳这时保存卡片改动 —— 如果只按内存游标算，新意图会拿到 seq=1，落在对方
/// 「已消费」的区间里，对方下次一扫就把它当已生效删掉，改动凭空消失。
#[test]
fn seq_floor_follows_disk_cursors() {
    in_dir("floor", |dir| {
        ensure_migrated().unwrap();
        fs::create_dir_all(dir.join(INBOX_DIR)).unwrap();
        for seq in 1..=4u64 {
            let it = Intent {
                schema_version: SCHEMA_VERSION,
                seq,
                op: "dock.item.add".into(),
                body: serde_json::json!({
                    "item": {"id": format!("s{seq}"), "path": format!("C:\\s{seq}.exe")},
                    "insert": null
                }),
            };
            fs::write(
                dir.join(INBOX_DIR).join(intent_name(&it)),
                serde_json::to_string(&it).unwrap(),
            )
            .unwrap();
        }
        // 绘制进程吃光 → 盘上游标 = 4
        with_role(Role::Render, || {
            let mut cfg = Config::load();
            assert_eq!(poll_inbox(&mut cfg).unwrap(), 4);
        });
        // 壳拿一份「游标还是 0」的旧快照来改卡片
        with_role(Role::Shell, || {
            let mut stale = Config::load();
            stale.render_applied_seq = 0; // 模拟：这份快照是在绘制消费之前载入的
            stale.cards[0].enabled = false;
            stale.save().unwrap();
        });
        // 新意图必须是 seq=5，而不是从 1 重新数
        let names: Vec<String> = fs::read_dir(dir.join(INBOX_DIR))
            .unwrap()
            .flatten()
            .filter_map(|e| e.file_name().to_str().map(str::to_owned))
            .filter(|n| n.ends_with(".json"))
            .collect();
        assert_eq!(names.len(), 1, "只该有一条新意图：{names:?}");
        assert!(
            names[0].starts_with("0000000005-"),
            "seq 必须接着盘上的游标往下发，实际 {}",
            names[0]
        );
        // 绘制进程必须真的吃到这条
        with_role(Role::Render, || {
            let mut cfg = Config::load();
            assert_eq!(poll_inbox(&mut cfg).unwrap(), 1);
            assert!(!cfg.cards[0].enabled, "壳的改动要落到卡片上");
        });
    });
}

/// 空 id / 重复 id 的 Dock 条目**不能**用 id 反查：没有改动时必须一条意图都不发。
///
/// 真机事故（2026-12-13 换装首跑）：配置里两条空 id 的条目（OpenCode / 钉钉），
/// `find(|it| it.id == "")` 永远命中第一条 → 第二条被当成「改成了它自己」→
/// 无故发一条 `dock.item.update{id:""}`，绘制进程把它盖到第一条上，OpenCode 变成了钉钉。
#[test]
fn ambiguous_dock_ids_never_emit_phantom_intents() {
    in_dir("dupid", |dir| {
        ensure_migrated().unwrap();
        let seed = vec![
            DockItem {
                id: String::new(),
                name: "OpenCode".into(),
                path: "C:\\a.lnk".into(),
                ..Default::default()
            },
            DockItem {
                id: String::new(),
                name: "钉钉".into(),
                path: "C:\\b.lnk".into(),
                ..Default::default()
            },
        ];
        with_role(Role::Standalone, || {
            let mut cfg = Config::load();
            cfg.dock.items = seed.clone();
            cfg.save().unwrap();
        });
        // 只改自己的段（触发一次 save），Dock 一个字节都没动
        with_role(Role::Shell, || {
            let mut cfg = Config::load();
            cfg.settings.glass_profile = Some(GlassProfile::new(30, 42));
            cfg.save().unwrap();
        });
        assert_eq!(
            count_json(dir),
            0,
            "Dock 没改动却发出了意图（空 id 反查认错了条目）：{:?}",
            json_names(&dir.join(INBOX_DIR))
        );
        // 盘上两个条目都还在、都没被改名
        let fin = load();
        assert_eq!(fin.dock.items.len(), 2);
        assert_eq!(fin.dock.items[0].name, "OpenCode");
        assert_eq!(fin.dock.items[1].name, "钉钉");
    });
}

/// 空 id 配置下真的改了 Dock → 退化成整段替换，且能原样落地（不丢条目）。
#[test]
fn ambiguous_dock_ids_fall_back_to_whole_replace() {
    in_dir("duprep", |dir| {
        ensure_migrated().unwrap();
        with_role(Role::Standalone, || {
            let mut cfg = Config::load();
            cfg.dock.items = vec![
                DockItem {
                    id: String::new(),
                    name: "OpenCode".into(),
                    path: "C:\\a.lnk".into(),
                    ..Default::default()
                },
                DockItem {
                    id: String::new(),
                    name: "钉钉".into(),
                    path: "C:\\b.lnk".into(),
                    ..Default::default()
                },
            ];
            cfg.save().unwrap();
        });
        // 壳改名第一条（空 id，无法按 id 定位）
        with_role(Role::Shell, || {
            let mut cfg = Config::load();
            cfg.dock.items[0].name = "OpenCode2".into();
            cfg.save().unwrap();
        });
        let names = json_names(&dir.join(INBOX_DIR));
        assert_eq!(names.len(), 1, "应只有一条意图：{names:?}");
        assert!(
            names[0].contains("dock-replace"),
            "空 id 的 Dock 改动必须退化成 dock.replace，实际 {}",
            names[0]
        );
        with_role(Role::Render, || {
            let mut cfg = Config::load();
            assert_eq!(poll_inbox(&mut cfg).unwrap(), 1);
            assert_eq!(cfg.dock.items.len(), 2, "整段替换不能把第二条吃掉");
            assert_eq!(cfg.dock.items[0].name, "OpenCode2");
            assert_eq!(cfg.dock.items[1].name, "钉钉");
        });
        // 自愈：启动迁移给空 id 补上了唯一 id
        with_role(Role::Render, || {
            assert!(
                ensure_migrated().unwrap(),
                "有空 id 时 ensure_migrated 应补 id"
            );
        });
        let ids: Vec<String> = load().dock.items.iter().map(|i| i.id.clone()).collect();
        assert!(
            ids.iter().all(|i| !i.is_empty()),
            "补完不该再有空 id：{ids:?}"
        );
        let mut uniq = std::collections::HashSet::new();
        assert!(
            ids.iter().all(|i| uniq.insert(i.clone())),
            "id 必须互不相同：{ids:?}"
        );
    });
}

/// 模板预览打开时的 `card.add`：壳直接投意图（不经 load→改→save 差量），
/// 绘制进程消费后卡片真的落盘；同一条意图重放（同 id 再投一次）只替换、不重复建卡；
/// 随后 `card.enable{enabled:false}` 按 id 把它关掉。顺带钉住 `intent_failed` 的口径。
#[test]
fn card_add_intent_applies_once_and_replay_is_idempotent() {
    in_dir("cardadd", |dir| {
        ensure_migrated().unwrap();
        let new_card = CardInstance {
            id: "weather-adhoc-1".into(),
            kind: CardKind::Weather,
            enabled: true,
            size: CardKind::Weather.default_size(),
            pos: [80.0, 80.0],
            refresh_ms: 60_000,
            pinned: false,
            show_gpu: true,
            warn90: true,
            todo: Vec::new(),
        };
        // 壳：缺记录 → 投 card.add；模拟「确认超时后重投」把同一条原样再投一次。
        let (seq1, seq2) = with_role(Role::Shell, || {
            let s1 = enqueue(Op::CardAdd {
                card: new_card.clone(),
                insert: None,
            })
            .unwrap();
            let s2 = enqueue(Op::CardAdd {
                card: new_card.clone(),
                insert: None,
            })
            .unwrap();
            (s1, s2)
        });
        assert!(seq2 > seq1, "两条意图 seq 必须递增：{seq1} → {seq2}");
        assert!(!intent_failed(seq1), "还没消费不该算失败");
        // 绘制：两条都吃掉，但同 id 只留一张（重放幂等，不建出两张天气卡）
        with_role(Role::Render, || {
            let mut cfg = Config::load();
            assert_eq!(poll_inbox(&mut cfg).unwrap(), 2);
            assert!(
                cfg.render_applied_seq >= seq2,
                "渲染游标必须越过两条意图：{} < {seq2}",
                cfg.render_applied_seq
            );
        });
        let fin = load();
        let matches: Vec<_> = fin
            .cards
            .iter()
            .filter(|c| c.id == "weather-adhoc-1")
            .collect();
        assert_eq!(matches.len(), 1, "同 id 重放只能建一张卡：{matches:?}");
        assert!(matches[0].enabled, "新卡应直接启用");
        assert_eq!(matches[0].kind, CardKind::Weather);
        // 壳再按 id 设绝对目标「隐藏」：只关这一张，不误关同类其它卡
        let seq3 = with_role(Role::Shell, || {
            enqueue(Op::CardEnable {
                id: Some("weather-adhoc-1".into()),
                kind: Some(CardKind::Weather),
                enabled: false,
            })
            .unwrap()
        });
        with_role(Role::Render, || {
            let mut cfg = Config::load();
            assert_eq!(poll_inbox(&mut cfg).unwrap(), 1);
        });
        let fin = load();
        let card = fin
            .cards
            .iter()
            .find(|c| c.id == "weather-adhoc-1")
            .expect("关掉也只是 enabled=false，记录不能删");
        assert!(!card.enabled, "card.enable=false 必须生效（seq {seq3}）");
        assert!(!intent_failed(seq3), "已成功的意图不该出现在 failed 里");
        // failed 口径：failed/ 里出现该 seq 前缀的 .json 就算失败
        let failed = dir.join(INBOX_DIR).join("failed");
        fs::create_dir_all(&failed).unwrap();
        fs::write(failed.join(format!("{seq3:010}-card-enable.json")), "{}").unwrap();
        assert!(intent_failed(seq3), "failed/ 里有前缀应判失败");
        assert!(!intent_failed(seq1), "别的 seq 不该被误判（seq1={seq1}）");
    });
}

/// 新装：内存默认与实际落盘都显式带 `glass_profile`；写入新档位不覆盖旧兼容字段。
#[test]
fn new_glass_profile_is_written_explicitly_and_legacy_fields_stay_untouched() {
    in_dir("glass-profile-save", |dir| {
        ensure_migrated().unwrap();
        let mut cfg = Config::load();
        assert_eq!(cfg.settings.effective_glass_profile(), GlassProfile::default());
        assert_eq!(
            cfg.settings.glass_profile,
            Some(GlassProfile { thickness: 30, blur: 30 }),
            "新装内存默认必须显式 Some(30/30)"
        );
        let fresh_raw = fs::read_to_string(dir.join("settings.toml")).unwrap();
        assert!(fresh_raw.contains("glass_profile"), "新装 settings.toml 要显式写档位:\n{fresh_raw}");
        assert!(fresh_raw.contains("thickness = 30") && fresh_raw.contains("blur = 30"));

        cfg.settings.glass_alpha = 111;
        cfg.settings.glass_blur = 88;
        cfg.settings.glass_profile = Some(GlassProfile::new(12, 64));
        cfg.save().unwrap();
        let raw = fs::read_to_string(dir.join("settings.toml")).unwrap();
        assert!(raw.contains("glass_alpha = 111"), "旧厚度字段应原样保留供回退");
        assert!(raw.contains("glass_blur = 88"), "旧模糊字段应原样保留供回退");
        let back = load();
        assert_eq!(
            back.settings.effective_glass_profile(),
            GlassProfile { thickness: 12, blur: 64 }
        );
        assert_eq!((back.settings.glass_alpha, back.settings.glass_blur), (111, 88));
    });
}

/// 存量：缺 `glass_profile` 的 settings.toml 读起来有效值为 30/30，且读取不写盘。
#[test]
fn legacy_settings_without_profile_load_does_not_write_disk() {
    in_dir("glass-profile-readonly", |dir| {
        let raw = "[settings]\nglass_alpha = 120\nglass_blur = 80\ntheme = \"Dark\"\n";
        fs::write(dir.join("settings.toml"), raw).unwrap();
        let cfg = load();
        assert_eq!(cfg.settings.glass_profile, None);
        assert_eq!(cfg.settings.effective_glass_profile(), GlassProfile::default());
        assert_eq!((cfg.settings.glass_alpha, cfg.settings.glass_blur), (120, 80));
        assert_eq!(
            fs::read_to_string(dir.join("settings.toml")).unwrap(),
            raw,
            "Config::load 必须纯读，不能顺手把新默认写回旧配置"
        );
    });
}
