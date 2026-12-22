//! P0 验收：**配置拆文件 + 壳↔绘制意图队列**的进程级验收。
//!
//! 三个用例都真的起子进程（测试二进制 spawn 自己，靠环境变量进 worker 分支），
//! 因为要验的东西（丢更新 / 半截文件）只在**两个真实进程并发**时才出现：
//!
//! | 用例 | 原验收条目 | 验什么 |
//! |---|---|---|
//! | `two_processes_200_rounds_keep_both_sides` | 第 1 条 | 绘制 200 轮写位置（自己的 cards.toml）+ 壳 200 轮切启用（只能发 inbox 意图），结束后两边改动都在、队列已清空 |
//! | `old_single_file_structure_does_lose_updates` | 第 2 条 | 同一场景走 0.1.5 的「整文件读-改-写」必然丢更新 —— 证明第 1 条不是自证 |
//! | `killed_writer_leaves_no_half_written_file` | 第 4 条 | 写到一半被强杀也不会留下半截 `*.toml`（`tmp → rename` 生效），也不会有 `*.toml.bad` 取证文件 |
//!
//! `MC_CONFIG_DIR` 是**进程级**环境变量，所以三个用例在文件级 `LOCK` 上串行化；
//! 子进程是独立进程，各自用自己的 `MC_CONFIG_DIR`，不碰这把锁。

// 本文件验收的是分段文件 + inbox 意图队列；回退到旧单文件后这些协议不启用，由两个
// legacy_config_*_hot_reload 集成文件分别覆盖运行期与 feature 模式。
#![cfg(not(feature = "legacy_config"))]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use minicard_core::config::{
    ensure_migrated, set_role, with_role, CardInstance, CardKind, Config, Role,
};
use minicard_core::store::{INBOX_DIR, LEGACY_FILE};

/// 三个用例都会改进程级 `MC_CONFIG_DIR` → 必须串行。
/// 子进程里不要碰它（它们各自有独立的进程环境）。
static LOCK: Mutex<()> = Mutex::new(());

/// 用例 1 / 用例 2 的轮数（两条验收都要求「200 轮」）
const ROUNDS: usize = 200;
/// 用例 2 每个子进程的轮数
const OLD_ROUNDS: u32 = 200;

const T_TWO_PROC: &str = "two_processes_200_rounds_keep_both_sides";
const T_OLD: &str = "old_single_file_structure_does_lose_updates";
const T_KILL: &str = "killed_writer_leaves_no_half_written_file";

// ─────────────────────────────── 公共小工具 ───────────────────────────────

/// 每个用例自己的临时目录（进程号 + 纳秒时间戳，避免并行 / 连续跑时撞名）。
fn unique_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let d = std::env::temp_dir().join(format!("minicard-p0-{tag}-{}-{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("建临时目录失败");
    d
}

/// 子进程里取配置目录（父进程通过 `MC_CONFIG_DIR` 传下来）。
fn config_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("MC_CONFIG_DIR").expect("子进程缺少 MC_CONFIG_DIR"))
}

/// 子进程里按环境变量取一个标记文件路径（父子进程之间的起跑 / 收尾信号）。
fn env_path(key: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(key).unwrap_or_else(|| panic!("子进程缺少 {key}")))
}

/// 用例 1 里「壳已跑完」的标记文件路径（绘制进程靠它知道什么时候开始收尾）。
fn done_path() -> PathBuf {
    env_path("MC_P0_DONE")
}

/// 用例 2 的起跑标记：父进程在两个子进程都起来之后才写它。
fn go_path() -> PathBuf {
    env_path("MC_P0_GO")
}

/// 起一个「测试二进制自己跑指定用例」的子进程；输出收进管道，失败时由父进程打出来。
fn spawn_child(test_name: &str, envs: &[(&str, OsString)]) -> Child {
    let exe = std::env::current_exe().expect("取 current_exe 失败");
    let mut cmd = Command::new(exe);
    cmd.args(["--exact", test_name, "--nocapture"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.spawn().expect("spawn 子进程失败")
}

/// 等子进程结束；非零退出时先把它的 stdout / stderr 全部打出来（否则只剩一句 else 无从排查）。
fn wait_and_dump(child: Child, label: &str) -> Output {
    let out = child.wait_with_output().expect("wait 子进程失败");
    if !out.status.success() {
        eprintln!("[{label}] 子进程退出码：{:?}", out.status.code());
        eprintln!(
            "[{label}] stdout:\n{}",
            String::from_utf8_lossy(&out.stdout)
        );
        eprintln!(
            "[{label}] stderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    out
}

fn assert_child_ok(out: &Output, label: &str) {
    assert!(
        out.status.success(),
        "{label} 子进程失败（退出码 {:?}），完整输出见上面的 stderr",
        out.status.code()
    );
}

// ─────────────────────── 意图队列的观测工具 ───────────────────────

/// 文件名前缀的 10 位 seq（与 `store` 里的落盘命名同口径）。
fn seq_of_name(name: &str) -> Option<u64> {
    let head = name.split('-').next()?;
    if head.len() == 10 && head.bytes().all(|b| b.is_ascii_digit()) {
        head.parse().ok()
    } else {
        None
    }
}

fn json_names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(".json"))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// `inbox/` 里待处理的意图文件名（`failed/` 不算待处理）。
fn inbox_names(dir: &Path) -> Vec<String> {
    json_names(&dir.join(INBOX_DIR))
}

fn pending_json(dir: &Path) -> usize {
    inbox_names(dir).len()
}

/// 一份配置文件里「键名含 `seq` 的整数」的最大值。
///
/// 游标字段叫什么名字是 `store` 的内部细节（现在是 `settings.toml` 的 `intent_shell_seq`、
/// `runtime.toml` 的 `[intent] render_seq`），这里只认「水位」语义：键名带 seq 的整数。
fn seq_values_in(path: &Path) -> u64 {
    fn walk(v: &toml::Value, max: &mut u64) {
        match v {
            toml::Value::Table(t) => {
                for (k, v) in t {
                    if k.to_ascii_lowercase().contains("seq") {
                        if let Some(i) = v.as_integer() {
                            *max = (*max).max(i as u64);
                        }
                    }
                    walk(v, max);
                }
            }
            toml::Value::Array(a) => {
                for v in a {
                    walk(v, max);
                }
            }
            _ => {}
        }
    }
    let Ok(text) = fs::read_to_string(path) else {
        return 0;
    };
    let Ok(t) = toml::from_str::<toml::Table>(&text) else {
        return 0;
    };
    let mut max = 0u64;
    walk(&toml::Value::Table(t), &mut max);
    max
}

/// 意图队列的「水位」= max(文件名里的 seq, 两份配置文件里的消费游标)。
///
/// 为什么不能光数 `inbox/*.json`：绘制进程每拍吃掉就删文件，文件数会掉回去；
/// 但它的消费游标在删文件**之前**落盘、且只增不减。所以水位单调递增，
/// 「壳每轮 save 后水位必须涨」就等价于「这一轮确实多出一条意图文件」。
fn watermark(dir: &Path) -> u64 {
    let mut max = 0u64;
    for sub in [dir.join(INBOX_DIR), dir.join(INBOX_DIR).join("failed")] {
        if let Ok(rd) = fs::read_dir(&sub) {
            for e in rd.flatten() {
                if let Some(s) = e.file_name().to_str().and_then(seq_of_name) {
                    max = max.max(s);
                }
            }
        }
    }
    for f in ["settings.toml", "runtime.toml"] {
        max = max.max(seq_values_in(&dir.join(f)));
    }
    max
}

// ─────────────────────────── 用例 1：两边改动都在 ───────────────────────────

fn seed_card(id: &str, kind: CardKind) -> CardInstance {
    CardInstance {
        id: id.to_owned(),
        kind,
        enabled: true,
        size: kind.default_size(),
        pos: [0.0, 0.0],
        ..Default::default()
    }
}

/// 壳子进程：200 轮「切换卡片启用」。角色是 `Role::Shell` —— 它**没有** cards.toml 的写权，
/// `save()` 只能把差量写成 `inbox/<seq>-card.enable.json`。
fn shell_worker() {
    set_role(Role::Shell);
    let dir = config_dir();
    for i in 0..ROUNDS {
        // 水位取在 save 之前：本轮 save 之后必须比它大（= 真多了一条意图）。
        let before = watermark(&dir);
        let mut c = Config::load();
        assert_eq!(
            c.cards.len(),
            3,
            "壳第 {i} 轮 load 到的卡片数：期望 3，实际 {}（基线被谁动了？）",
            c.cards.len()
        );
        let j = i % 3;
        // 验收条款 1：「一边循环切换卡片启用（壳写 inbox）」。
        // 必须是「翻到与刚读到的值相反」：`enabled = true` 落在已经启用的卡上没有差量，
        // 产不出意图（意图 = 载入快照 → 当前值的差量），那就证明不了壳走的是意图。
        c.cards[j].enabled = !c.cards[j].enabled;
        c.save().expect("壳 save 失败");
        let after = watermark(&dir);
        assert!(
            after > before,
            "壳第 {i} 轮：save 后意图水位没涨（期望 > {before}，实际 {after}）—— \
             这次「切换启用」没有变成 inbox 意图（要么没有差量，要么壳偷写了 cards.toml）。\
             inbox 待处理文件：{:?}，inbox/failed：{:?}",
            inbox_names(&dir),
            json_names(&dir.join(INBOX_DIR).join("failed"))
        );
    }
    // 收尾：200 轮翻面之后状态是乱的；把三张卡都置回启用（每条仍是壳 → inbox 的意图）。
    // 这一步同时是「两边改动都在」里「壳那一侧」的最终状态，父进程会断言 enabled 全 true。
    settle_all_enabled(&dir);
    fs::write(done_path(), b"done").expect("写 shell.done 失败");
    eprintln!("[壳] {ROUNDS} 轮切换完成，收尾已把三张卡置为启用");
}

/// 壳收尾：等队列里没有未处理意图时，把三张卡都置为启用。
///
/// 注意不能只看「盘上是不是全 true 就收工」：壳最后几轮投的 `card.enable`（可能是
/// `enabled = false`）可能还排在队列里没被绘制进程吃掉，直接收工会让父进程看到
/// 「全 true 的盘 + 一条 pending 的 false 意图」这种半稳态。所以条件是
/// **队列空 且 盘上全启用**（队列空 = 不会再有已排队的改动落下来）。
fn settle_all_enabled(dir: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if pending_json(dir) == 0 {
            let mut c = Config::load();
            if c.cards.iter().all(|x| x.enabled) {
                return;
            }
            for card in c.cards.iter_mut() {
                card.enabled = true;
            }
            c.save().expect("壳收尾 save 失败");
        }
        assert!(
            Instant::now() < deadline,
            "壳收尾 10s 内没能把三张卡都置为启用（inbox 还堆着待处理意图：{:?}）—— \
             绘制进程可能没在吃队列",
            inbox_names(dir)
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// 绘制子进程：200 轮写位置（它拥有 cards.toml，直接落盘），每轮再吃一次 inbox。
fn render_worker() {
    set_role(Role::Render);
    let mut applied_total = 0usize;
    for i in 0..ROUNDS {
        let mut c = Config::load();
        assert_eq!(
            c.cards.len(),
            3,
            "绘制第 {i} 轮 load 到的卡片数：期望 3，实际 {}（基线被谁动了？）",
            c.cards.len()
        );
        c.cards[i % 3].pos = [i as f32, (i % 2) as f32];
        c.save().expect("绘制 save 失败");
        // 模拟绘制进程每拍热载：每轮吃一次 inbox。
        let mut c2 = Config::load();
        applied_total += c2.poll_inbox().expect("绘制 poll_inbox 失败");
    }
    // 尾巴：壳收尾还会再投「置启用」意图。等壳写完 done 标记，再吃干净，
    // 让父进程看到的是「消费完」的稳态而不是「刚好还差一条」。
    let done = done_path();
    let deadline = Instant::now() + Duration::from_secs(15);
    while !done.exists() && Instant::now() < deadline {
        let mut c = Config::load();
        applied_total += c.poll_inbox().expect("绘制 poll_inbox 失败");
        std::thread::sleep(Duration::from_millis(2));
    }
    // done 之后可能还差最后一两条：再吃几拍到稳定（连续一拍 0 条就收）。
    for _ in 0..50 {
        let mut c = Config::load();
        let n = c.poll_inbox().expect("绘制 poll_inbox 失败");
        applied_total += n;
        if n == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    eprintln!("[绘制] {ROUNDS} 轮写位置完成，共吃掉 {applied_total} 条意图");
}

/// 验收条款 1：两个真实进程并发 200 轮，**两边改动都在**。
#[test]
fn two_processes_200_rounds_keep_both_sides() {
    // ── 子进程分支 ──
    if std::env::var("MC_P0_CHILD").as_deref() == Ok("shell") {
        shell_worker();
        return;
    }
    if std::env::var("MC_P0_CHILD").as_deref() == Ok("render") {
        render_worker();
        return;
    }

    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let base = unique_dir("two-proc");
    let dir = base.join("cfg");
    fs::create_dir_all(&dir).expect("建配置目录失败");
    std::env::set_var("MC_CONFIG_DIR", &dir);
    set_role(Role::Standalone);

    // 基线：五段文件 + 3 张启用的卡（id c0/c1/c2，kind 各不相同，pos 都是 [0,0]）
    ensure_migrated().expect("首次建段失败");
    let mut seed = Config::load();
    seed.cards = vec![
        seed_card("c0", CardKind::Performance),
        seed_card("c1", CardKind::Disks),
        seed_card("c2", CardKind::Clock),
    ];
    seed.save().expect("种卡失败");
    assert_eq!(
        Config::load().cards.len(),
        3,
        "基线应是 3 张卡（实际 {}），否则后面的断言无从谈起",
        Config::load().cards.len()
    );

    let done = base.join("shell.done");
    let cfg_env = dir.clone().into_os_string();
    let shell = spawn_child(
        T_TWO_PROC,
        &[
            ("MC_P0_CHILD", OsString::from("shell")),
            ("MC_CONFIG_DIR", cfg_env.clone()),
            ("MC_P0_DONE", done.clone().into_os_string()),
        ],
    );
    let render = spawn_child(
        T_TWO_PROC,
        &[
            ("MC_P0_CHILD", OsString::from("render")),
            ("MC_CONFIG_DIR", cfg_env),
            ("MC_P0_DONE", done.into_os_string()),
        ],
    );
    // 两个子进程已经在并行跑；这里只是按顺序收尸（先起的那个不会挡住后起的）。
    let shell_out = wait_and_dump(shell, "壳");
    let render_out = wait_and_dump(render, "绘制");
    assert_child_ok(&shell_out, "壳");
    assert_child_ok(&render_out, "绘制");

    // 绘制进程最后一拍可能没赶上壳收尾的意图：父进程以绘制角色补吃一次（模拟「下一拍」），
    // 这样下面的「队列已清空」断言验的是最终一致的稳态，而不是时序巧合。
    let leftover = with_role(Role::Render, || {
        let mut c = Config::load();
        c.poll_inbox()
    })
    .expect("父进程补吃 inbox 失败");
    eprintln!("[父进程] 补吃剩余意图 {leftover} 条");

    // ── 断言 1：聚合视图（Config::load = 两个进程实际会看到的状态）──
    let fin = Config::load();
    assert_eq!(
        fin.cards.len(),
        3,
        "结束时卡片数：期望 3，实际 {}",
        fin.cards.len()
    );
    let find = |id: &str| {
        fin.cards.iter().find(|c| c.id == id).unwrap_or_else(|| {
            panic!(
                "结束时找不到卡片 {id}（实际有 {:?}）",
                fin.cards.iter().map(|c| c.id.clone()).collect::<Vec<_>>()
            )
        })
    };
    for id in ["c0", "c1", "c2"] {
        let card = find(id);
        assert!(
            card.enabled,
            "§3.5-1 失败：卡 {id} 的启用状态丢了（期望 true，实际 false）—— \
             壳那 {ROUNDS} 条 card.enable 意图没被绘制进程吃掉/生效"
        );
    }
    // 绘制进程最后一轮写的是：i=198→c0、i=199→c1、i=197→c2（pos = [i, i % 2]）
    for (id, want) in [
        ("c0", [198.0f32, 0.0f32]),
        ("c1", [199.0, 1.0]),
        ("c2", [197.0, 1.0]),
    ] {
        let card = find(id);
        assert_eq!(
            card.pos, want,
            "§3.5-1 失败：卡 {id} 的位置丢了（期望 {want:?} = 绘制进程最后写的值，实际 {:?}）",
            card.pos
        );
    }

    // ── 断言 2：直接读 cards.toml（不经 Config，证明盘上文件本身就是对的）──
    let cards_path = dir.join("cards.toml");
    let text = fs::read_to_string(&cards_path).expect("cards.toml 必须存在");
    let table: toml::Table =
        toml::from_str(&text).unwrap_or_else(|e| panic!("cards.toml 不能被完整解析：{e}\n{text}"));
    let cards = table
        .get("cards")
        .and_then(|v| v.as_array())
        .expect("cards.toml 里应有 [[cards]] 数组");
    assert_eq!(
        cards.len(),
        3,
        "cards.toml 里的卡片数：期望 3，实际 {}",
        cards.len()
    );
    for (id, want_pos) in [
        ("c0", [198.0f64, 0.0]),
        ("c1", [199.0, 1.0]),
        ("c2", [197.0, 1.0]),
    ] {
        let card = cards
            .iter()
            .find(|v| v.get("id").and_then(|x| x.as_str()) == Some(id))
            .unwrap_or_else(|| panic!("cards.toml 里找不到卡片 {id}"));
        let enabled = card
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| panic!("卡片 {id} 没有 enabled 字段"));
        assert!(
            enabled,
            "§3.5-1 失败：cards.toml 里卡 {id} 的 enabled 是 false（期望 true）"
        );
        let pos = card
            .get("pos")
            .and_then(|v| v.as_array())
            .unwrap_or_else(|| panic!("卡片 {id} 没有 pos 数组"));
        let got: Vec<f64> = pos
            .iter()
            .map(|v| {
                v.as_float()
                    .or_else(|| v.as_integer().map(|i| i as f64))
                    .unwrap_or(f64::NAN)
            })
            .collect();
        assert_eq!(
            got, want_pos,
            "§3.5-1 失败：cards.toml 里卡 {id} 的 pos 是 {got:?}，期望 {want_pos:?}"
        );
    }

    // ── 断言 3：意图队列已清空（消费成功即删；不该有 failed）──
    let pending = inbox_names(&dir);
    assert!(
        pending.is_empty(),
        "结束后 inbox 里还有 {} 条待处理意图：{pending:?}（消费成功应当删掉）",
        pending.len()
    );
    let failed = json_names(&dir.join(INBOX_DIR).join("failed"));
    assert!(
        failed.is_empty(),
        "inbox/failed 里不该有条目（说明有意图没被正确消费/应用）：{failed:?}"
    );

    let _ = fs::remove_dir_all(&base);
}

// ─────────────────── 用例 2：旧结构必然丢更新（对照）───────────────────

/// 旧结构（0.1.5 之前）的写路径：**整份读 → 改一个数 → 整份写回**。
/// 没有锁、没有临时文件、没有三方合并 —— 两个进程的读-写窗口一交叠就互相整份覆盖。
fn old_worker(field: &str) {
    let dir = config_dir();
    let path = dir.join(LEGACY_FILE);
    let key = if field == "a" {
        "glass_alpha"
    } else {
        "glass_blur"
    };
    // 等父进程的起跑标记：两个子进程必须**同时**开始读-改-写，200 轮的读写窗口才会真正交错。
    // 少了这个标记，启动慢的那个可能在前一个跑完之后才开始 —— 那两段就不争了，丢更新会被掩盖。
    let go = go_path();
    for _ in 0..10_000 {
        if go.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(go.exists(), "等不到父进程的起跑标记 {}", go.display());
    for round in 0..OLD_ROUNDS {
        // 0.1.5 之前的写路径：整份读 → 改一个数 → 整份写回。
        let mut table = read_legacy_retry(&path, round);
        let settings = table
            .get_mut("settings")
            .and_then(|v| v.as_table_mut())
            .unwrap_or_else(|| panic!("旧结构 config.toml 缺 [settings]"));
        let cur = settings.get(key).and_then(|v| v.as_integer()).unwrap_or(0);
        settings.insert(key.to_owned(), toml::Value::Integer(cur + 1));
        // 读完先睡 1ms 再写：保证两个进程的「读 … 写」窗口必然交叠（旧结构就是这里丢更新）。
        std::thread::sleep(Duration::from_millis(1));
        fs::write(&path, toml::to_string(&table).expect("旧结构序列化失败"))
            .expect("旧结构整份写回失败");
    }
}

/// 旧结构的 `fs::write` 不是原子的：对端可能正写到一半（甚至读到空文件 —— 空串也是
/// 合法 TOML，会解析成空表），所以要求解析结果里必须有 `[settings]` 才算读到完整内容，
/// 否则重试（这条用例要证明的是**丢更新**，不是「读到了半截」）。
fn read_legacy_retry(path: &Path, round: u32) -> toml::Table {
    for _ in 0..200 {
        if let Ok(text) = fs::read_to_string(path) {
            if let Ok(t) = toml::from_str::<toml::Table>(&text) {
                if t.get("settings").and_then(|v| v.as_table()).is_some() {
                    return t;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("第 {round} 轮：200ms 内没读到一份完整的旧结构 config.toml");
}

/// 验收条款 2：同样两个进程、同样 200 轮，旧结构**必须**丢更新。
///
/// 这条是**对照**：如果旧结构这一轮居然一个更新都没丢，说明本文件里的「丢更新」用例
/// 对竞态不敏感，第 1 条的通过就没有说服力 —— 所以这种情况要判失败。
#[test]
fn old_single_file_structure_does_lose_updates() {
    if let Ok(field) = std::env::var("MC_P0_OLD") {
        old_worker(&field);
        return;
    }

    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = unique_dir("old-single");
    std::env::set_var("MC_CONFIG_DIR", &dir);
    set_role(Role::Standalone);
    // 旧结构：目录里只有一个手写的 config.toml（不进 5 文件结构）。
    fs::write(
        dir.join(LEGACY_FILE),
        "[settings]\nglass_alpha = 0\nglass_blur = 0\n",
    )
    .expect("写旧结构 config.toml 失败");

    let go = dir.join("go");
    let cfg_env = dir.clone().into_os_string();
    let a = spawn_child(
        T_OLD,
        &[
            ("MC_P0_OLD", OsString::from("a")),
            ("MC_CONFIG_DIR", cfg_env.clone()),
            ("MC_P0_GO", go.clone().into_os_string()),
        ],
    );
    let b = spawn_child(
        T_OLD,
        &[
            ("MC_P0_OLD", OsString::from("b")),
            ("MC_CONFIG_DIR", cfg_env),
            ("MC_P0_GO", go.clone().into_os_string()),
        ],
    );
    // 两个子进程都起来了再放行：保证它们的 200 轮读-改-写是真正交错跑的。
    fs::write(&go, b"go").expect("写起跑标记失败");
    let out_a = wait_and_dump(a, "旧结构 a（glass_alpha）");
    let out_b = wait_and_dump(b, "旧结构 b（glass_blur）");
    assert_child_ok(&out_a, "旧结构 a");
    assert_child_ok(&out_b, "旧结构 b");

    // 父进程用 Standalone 读：5 段文件不存在 → 只读回退到旧 config.toml（不迁移、不写盘）。
    let fin = Config::load();
    let alpha = fin.settings.glass_alpha;
    let blur = fin.settings.glass_blur;
    eprintln!(
        "[对照] 旧结构最终值：glass_alpha={alpha}，glass_blur={blur}（两边各 {OLD_ROUNDS} 轮）"
    );
    assert!(
        alpha < OLD_ROUNDS as u8 || blur < OLD_ROUNDS as u8,
        "旧结构这轮**没有**复现丢更新（glass_alpha={alpha}，glass_blur={blur}，\
         期望至少有一个 < {OLD_ROUNDS}）—— 说明这个对照用例对丢更新不敏感，\
         不能拿它证明第 1 条的通过不是碰巧"
    );

    let _ = fs::remove_dir_all(&dir);
}

// ─────────────────── 用例 3：被强杀不留半截文件 ───────────────────

/// 永不结束的写者：每轮改一个数再整份 `save()`（五段文件、原子写路径）。
fn spam_worker() {
    set_role(Role::Standalone);
    let mut i: usize = 0;
    loop {
        let mut c = Config::load();
        c.settings.glass_blur = (i % 100) as u8;
        c.save().expect("spam save 失败");
        i += 1;
    }
}

/// 递归收集目录下所有普通文件（配置目录里只有顶层文件 + `inbox/`）。
fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_files(&p, out);
        } else {
            out.push(p);
        }
    }
}

/// 验收条款 4：进程在 `save()` 中途被强杀，**不许留下半截 toml**（`tmp → rename`）。
///
/// 判据：
/// 1. 目录里每个 `*.toml` 都能被 `toml` 完整解析（半截文件会解析失败）；
/// 2. 没有 `*.toml.bad` 取证副本（有就说明有读者读到过坏文件）；
/// 3. `.tmp` 残留不判失败（`.名.pid.seq.tmp` 是原子写的临时文件，被杀时可能留下；
///    它们不是正式配置文件）。
#[test]
fn killed_writer_leaves_no_half_written_file() {
    if std::env::var("MC_P0_SPAM").is_ok() {
        spam_worker();
        return;
    }

    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = unique_dir("killed");
    std::env::set_var("MC_CONFIG_DIR", &dir);
    set_role(Role::Standalone);
    ensure_migrated().expect("首次建段失败");

    let settings_path = dir.join("settings.toml");
    let mtime_before = fs::metadata(&settings_path)
        .and_then(|m| m.modified())
        .expect("读 settings.toml 的 mtime 失败");

    let mut child = spawn_child(
        T_KILL,
        &[
            ("MC_P0_SPAM", OsString::from("1")),
            ("MC_CONFIG_DIR", dir.clone().into_os_string()),
        ],
    );
    // 让它连写 500ms（每轮 5 个段文件的原子写，足够让 kill 落在某次 save 的中途）。
    std::thread::sleep(Duration::from_millis(500));
    child.kill().expect("kill 子进程失败");
    let killed = child.wait_with_output().expect("wait 子进程失败");
    assert!(
        !killed.status.success(),
        "子进程不该正常退出（它是被强杀的）"
    );

    let mtime_after = fs::metadata(&settings_path)
        .and_then(|m| m.modified())
        .expect("读 settings.toml 的 mtime 失败");
    assert!(
        mtime_after > mtime_before,
        "500ms 里子进程一次都没写盘（settings.toml mtime：{mtime_before:?} → {mtime_after:?}），\
         这条用例等于没跑"
    );

    let mut files = Vec::new();
    collect_files(&dir, &mut files);
    let mut tomls: Vec<PathBuf> = Vec::new();
    let mut bads: Vec<PathBuf> = Vec::new();
    let mut tmps: Vec<PathBuf> = Vec::new();
    for p in &files {
        let name = p
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        if name.ends_with(".toml.bad") {
            bads.push(p.clone());
        } else if name.ends_with(".toml") {
            tomls.push(p.clone());
        } else if name.starts_with('.') && name.ends_with(".tmp") {
            tmps.push(p.clone());
        }
    }
    assert!(
        !tomls.is_empty(),
        "配置目录里一个 *.toml 都没有（应该至少有五个段文件），没法验原子写"
    );

    // 1) 每个正式配置文件都必须是完整、可解析的（半截 → 解析失败）
    for p in &tomls {
        let text =
            fs::read_to_string(p).unwrap_or_else(|e| panic!("{} 读不出来：{e}", p.display()));
        if let Err(e) = toml::from_str::<toml::Table>(&text) {
            panic!(
                "§3.5-4 失败：{} 是被强杀时留下的半截文件（解析失败：{e}）\n--- 文件内容 ---\n{text}",
                p.display()
            );
        }
    }
    // 2) 不许出现「坏文件取证副本」：有 .bad 就说明有读者读到过坏文件
    assert!(
        bads.is_empty(),
        "不该出现 *.toml.bad 取证文件（说明有人读到过坏配置）：{bads:?}"
    );
    // 3) .tmp 残留只报告、不判失败（原子写的中间文件，不是正式配置）
    eprintln!(
        "[原子写] 完整 *.toml 共 {} 个，全部可解析；*.toml.bad 0 个；.tmp 残留 {} 个：{:?}",
        tomls.len(),
        tmps.len(),
        tmps
    );

    let _ = fs::remove_dir_all(&dir);
}
