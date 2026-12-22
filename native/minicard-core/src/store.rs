//! 配置存储层（P0）：**拆文件 + 单写者 + 意图队列**。
//!
//! # 为什么拆
//! 0.1.6 里壳（`mini-card.exe`）与绘制进程（`minicard-bin.exe --live`）都做
//! `Config::load()` → 改字段 → `Config::save()`（整文件覆盖）。文件级覆盖意味着
//! **即使改的是不同字段也会互相丢**（现场痕迹 `config.toml.clobbered_2056`）。
//! 0.1.6 的三方合并（见 git 历史 `merge3_*`）把丢更新压到「同一个叶子字段」，
//! 但两个进程仍在同一个文件上互相踩：合并是事后补救，不是所有权。
//!
//! P0 改成：**每个文件只有一个写者**。
//!
//! | 文件 | 唯一写者 | 读者 | 内容 |
//! |---|---|---|---|
//! | `settings.toml` | 壳 | 双方 | `[settings]` + 各迁移版本位 |
//! | `window.toml` | 壳 | 壳 | 主窗几何 / 最大化 |
//! | `cards.toml` | 绘制 | 双方 | `[[cards]]` |
//! | `dock.toml` | 绘制 | 双方 | `[dock]` |
//! | `runtime.toml` | 绘制 | 绘制 | 番茄钟 + `[intent] last_applied_seq` |
//! | `inbox/<seq>-<op>.json` | 壳（一次性） | 绘制（消费后删） | 意图 |
//!
//! 非自己拥有的段：`save()` 不写盘，而是按**载入时的快照（[`Bases`]）与本对象的差量**
//! 生成意图投进 `inbox/`；拥有者下一拍吃掉并落盘。所以调用点仍然是
//! `load → 改 → save`，一行都不用动。
//!
//! # 意图 schema（P0 定死，P3 换命名管道不改）
//! 一条意图就是一个 JSON 文件：
//! ```json
//! { "schema_version": 1, "seq": 42, "op": "card.enable", "body": { "id": "weather-1", "kind": null, "enabled": false } }
//! ```
//! 规则（P0 定下的 7 条消息契约）：
//! 1. `op` 前缀分域（`card.*` / `dock.*` / `settings.*` / `window.*` / `runtime.*`）；
//! 2. `body` 只传值，不传句柄；
//! 3. 命令语义：消费方必须真的生效或进 `inbox/failed/`；
//! 4. 幂等：同 `seq` 不重复生效（`last_applied_seq` 记在 `runtime.toml`）；
//! 5. 丢失：文件还在就说明没生效，下次启动继续吃；
//! 6. 顺序：文件名 `{:010}-<op>.json` 定长 → 字典序 == seq 序；
//! 7. 版本：`schema_version` 不匹配 → 进 `failed/` 并记账，不静默降级。
//!
//! # 迁移
//! 只有旧 `config.toml`：按归属拆成 5 个文件 → 旧文件改名 `config.toml.v016.bak`（**不删**）。
//! 新文件缺失时回退读旧文件（只读）。一次性版本位（`size_version` 等）留在
//! `settings.toml` 里继续用。
//!
//! # 回退
//! 编译期 feature `legacy_config`（或运行期 `MC_LEGACY_CONFIG=1`）→ 完全回到 0.1.6 的
//! 单文件读写（含三方合并），出问题一个开关回去。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

#[cfg(test)]
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::config::{
    sanitize_main_window, CardInstance, CardKind, Config, Dock, DockItem, PomoState, Settings,
    DOCK_ITEM_IDS_VERSION, MAIN_H_LEGACY, MAIN_W_LEGACY, NOTIFY_DOCK_VERSION, NOTIFY_SIZE_VERSION,
    SIZE_VERSION, UI_VERSION,
};

/// 意图 schema 版本（P3 换命名管道时不改）
pub const SCHEMA_VERSION: u32 = 1;

/// 旧单文件配置在主目录里的名字（迁移源 / 回退开关下的真源）
pub const LEGACY_FILE: &str = "config.toml";
/// 迁移后旧文件的留档名
pub const LEGACY_BAK: &str = "config.toml.v016.bak";
/// 意图队列目录
pub const INBOX_DIR: &str = "inbox";

// ─────────────────────────────── 角色（谁拥有哪些文件）───────────────────────────────

/// 进程角色：决定 `save()` 写哪些文件、对哪些段只能发意图。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// 壳进程：拥有 `settings.toml` / `window.toml`
    Shell,
    /// 绘制进程：拥有 `cards.toml` / `dock.toml` / `runtime.toml`
    Render,
    /// 单进程工具 / 测试 / 迁移：五个都写（旧行为）。**不要**用在双进程运行时。
    Standalone,
}

impl Role {
    fn code(self) -> u8 {
        match self {
            Role::Shell => 1,
            Role::Render => 2,
            Role::Standalone => 3,
        }
    }
    fn from_code(c: u8) -> Role {
        match c {
            1 => Role::Shell,
            2 => Role::Render,
            _ => Role::Standalone,
        }
    }
    /// 日志用的短名
    pub fn name(self) -> &'static str {
        match self {
            Role::Shell => "shell",
            Role::Render => "render",
            Role::Standalone => "standalone",
        }
    }
}

/// 进程级默认角色。**默认 Standalone**：没声明角色的工具/测试按 0.1.6 行为写全部文件。
static GLOBAL_ROLE: AtomicU8 = AtomicU8::new(3);

thread_local! {
    /// 单进程内的角色覆盖（只给测试用：同一测试进程里要同时扮演壳与绘制）
    static TL_ROLE: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

struct RoleGuard(u8);
impl Drop for RoleGuard {
    fn drop(&mut self) {
        TL_ROLE.with(|c| c.set(self.0));
    }
}

/// 声明本进程角色。壳在 `setup` 最前面调一次，绘制进程在 `live::start` 最前面调一次。
pub fn set_role(r: Role) {
    GLOBAL_ROLE.store(r.code(), Ordering::Relaxed);
}

/// 当前角色（线程覆盖优先）。
pub fn role() -> Role {
    let tl = TL_ROLE.with(|c| c.get());
    if tl != 0 {
        Role::from_code(tl)
    } else {
        Role::from_code(GLOBAL_ROLE.load(Ordering::Relaxed))
    }
}

/// 在本线程内临时切换角色（panic 安全）。测试专用，生产代码别用。
pub fn with_role<T>(r: Role, f: impl FnOnce() -> T) -> T {
    let prev = TL_ROLE.with(|c| c.replace(r.code()));
    let _g = RoleGuard(prev);
    f()
}

/// 本角色是否拥有该段（能直接写文件）。
pub fn owns(role: Role, sec: Section) -> bool {
    role == Role::Standalone || role == sec.owner()
}

// ─────────────────────────────────── 段 ───────────────────────────────────

/// 一个配置文件 = 一个所有权单元。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Section {
    Settings = 0,
    Window = 1,
    Cards = 2,
    Dock = 3,
    Runtime = 4,
}

impl Section {
    pub const ALL: [Section; 5] = [
        Section::Settings,
        Section::Window,
        Section::Cards,
        Section::Dock,
        Section::Runtime,
    ];
    pub fn file(self) -> &'static str {
        match self {
            Section::Settings => "settings.toml",
            Section::Window => "window.toml",
            Section::Cards => "cards.toml",
            Section::Dock => "dock.toml",
            Section::Runtime => "runtime.toml",
        }
    }
    pub fn owner(self) -> Role {
        match self {
            Section::Settings | Section::Window => Role::Shell,
            Section::Cards | Section::Dock | Section::Runtime => Role::Render,
        }
    }
}

/// 配置目录（与旧实现同口径：`%APPDATA%\mini-card`，`MC_CONFIG_DIR` 可覆盖）。
pub fn store_dir() -> PathBuf {
    crate::config::dir()
}

/// 某个段的文件路径。
pub fn section_path(sec: Section) -> PathBuf {
    store_dir().join(sec.file())
}

/// 旧单文件路径（迁移源；`MC_LEGACY_CONFIG` 下仍是真源）。
pub fn legacy_path() -> PathBuf {
    store_dir().join(LEGACY_FILE)
}

fn legacy_mode() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        if cfg!(feature = "legacy_config") {
            return true;
        }
        match std::env::var_os("MC_LEGACY_CONFIG") {
            Some(v) => v != "0" && !v.is_empty(),
            None => false,
        }
    })
}

// ─────────────────────────────── 载入快照 ───────────────────────────────

/// `save()` 用来算「自己改了什么」的基线：载入时的原文 + 载入时的值。
///
/// 为什么不要 `base_text`（整份原文）了：现在每个文件只有一个写者，
/// 基线只需要回答「我这个进程自己改了哪些段/哪些字段」。
#[derive(Clone, Debug, Default)]
pub struct Bases {
    tables: [Option<toml::Table>; 5],
    pub settings: Settings,
    pub versions: Versions,
    pub window: [f32; 4],
    pub window_maxed: bool,
    pub cards: Vec<CardInstance>,
    pub dock: Dock,
    pub pomodoro: Option<PomoState>,
}

/// 一次性迁移版本位（存在 `settings.toml` 里，壳拥有）。
///
/// 单独成一包是因为它们也要能走 `settings.update` 意图：绘制进程做完卡片迁移后要
/// 把 `size_version` 顶上去，否则下次启动又迁一遍（`notify_dock_version` 那条
/// 非幂等 —— 会把用户手动开回来的通知卡再关掉）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Versions {
    pub size: u32,
    pub ui: u32,
    pub notify_size: u32,
    pub notify_dock: u32,
    pub dock_item_ids: u32,
}

impl Bases {
    /// 某个段在盘上的原始表（写盘时做三方合并用）
    pub fn table(&self, sec: Section) -> Option<&toml::Table> {
        self.tables[sec as usize].as_ref()
    }
    fn set_table(&mut self, sec: Section, t: toml::Table) {
        self.tables[sec as usize] = Some(t);
    }
    /// 以 `cfg` 的当前值为新基线（吃掉意图 / 落盘成功后调用）
    pub fn from_config(cfg: &Config) -> Self {
        let mut b = Bases {
            settings: cfg.settings.clone(),
            versions: Versions {
                size: cfg.size_version,
                ui: cfg.ui_version,
                notify_size: cfg.notify_size_version,
                notify_dock: cfg.notify_dock_version,
                dock_item_ids: cfg.dock_item_ids_version,
            },
            window: cfg.main_window,
            window_maxed: cfg.main_maxed,
            cards: cfg.cards.clone(),
            dock: cfg.dock.clone(),
            pomodoro: cfg.pomodoro.clone(),
            ..Default::default()
        };
        for sec in Section::ALL {
            if let Ok(t) = section_table(cfg, sec) {
                b.set_table(sec, t);
            }
        }
        b
    }
}

// ─────────────────────────── 每段的 serde 形状 ───────────────────────────
//
// 用「段结构体」而不是直接拿整份 `Config` 的 toml::Table 切键，好处：
//   · 解析时就丢掉已删除的历史字段（`dock.native` 这类）；
//   · 投影时字段顺序固定（diff 稳定，意图不会因为键序抖动而重复生成）。

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct SettingsFile {
    settings: Settings,
    size_version: u32,
    ui_version: u32,
    notify_size_version: u32,
    notify_dock_version: u32,
    dock_item_ids_version: u32,
    /// 壳的意图消费游标（壳拥有的文件里存壳自己的游标 —— 每个文件只有一个写者）。
    intent_shell_seq: u64,
}

impl Default for SettingsFile {
    fn default() -> Self {
        // 缺字段按 0（= 待迁移）处理：与 0.1.6 的字段级 default 同语义。
        // settings.toml 是我们自己整份写的，只有手改才会缺字段。
        Self {
            settings: Settings::default(),
            size_version: 0,
            ui_version: 0,
            notify_size_version: 0,
            notify_dock_version: 0,
            dock_item_ids_version: 0,
            intent_shell_seq: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct WindowFile {
    main_window: [f32; 4],
    main_maxed: bool,
}

impl Default for WindowFile {
    fn default() -> Self {
        Self {
            main_window: Config::default().main_window,
            main_maxed: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct CardsFile {
    cards: Vec<CardInstance>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct DockFile {
    dock: Dock,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct IntentStamp {
    /// 绘制进程的意图消费游标
    render_seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct RuntimeFile {
    pomodoro: Option<PomoState>,
    intent: IntentStamp,
}

/// 把一段投影成 toml 文本再解析成表（保证与「读回来」同构）。
fn section_table(cfg: &Config, sec: Section) -> Result<toml::Table, String> {
    let text = match sec {
        Section::Settings => toml::to_string(&SettingsFile {
            settings: cfg.settings.clone(),
            size_version: cfg.size_version,
            ui_version: cfg.ui_version,
            notify_size_version: cfg.notify_size_version,
            notify_dock_version: cfg.notify_dock_version,
            dock_item_ids_version: cfg.dock_item_ids_version,
            intent_shell_seq: cfg.shell_applied_seq,
        }),
        Section::Window => toml::to_string(&WindowFile {
            main_window: cfg.main_window,
            main_maxed: cfg.main_maxed,
        }),
        Section::Cards => toml::to_string(&CardsFile {
            cards: cfg.cards.clone(),
        }),
        Section::Dock => toml::to_string(&DockFile {
            dock: cfg.dock.clone(),
        }),
        Section::Runtime => toml::to_string(&RuntimeFile {
            pomodoro: cfg.pomodoro.clone(),
            intent: IntentStamp {
                render_seq: cfg.render_applied_seq,
            },
        }),
    }
    .map_err(|e| format!("序列化 {} 失败: {e}", sec.file()))?;
    toml::from_str::<toml::Table>(&text).map_err(|e| format!("{} 投影失败: {e}", sec.file()))
}

/// 把盘上的段表灌进聚合 `Config`（解析失败的字段回退默认，不崩）。
fn apply_section(cfg: &mut Config, sec: Section, t: &toml::Table) {
    let text = match toml::to_string(t) {
        Ok(t) => t,
        Err(_) => return,
    };
    match sec {
        Section::Settings => {
            if let Ok(f) = toml::from_str::<SettingsFile>(&text) {
                cfg.settings = f.settings;
                cfg.size_version = f.size_version;
                cfg.ui_version = f.ui_version;
                cfg.notify_size_version = f.notify_size_version;
                cfg.notify_dock_version = f.notify_dock_version;
                cfg.dock_item_ids_version = f.dock_item_ids_version;
                cfg.shell_applied_seq = f.intent_shell_seq;
            }
        }
        Section::Window => {
            if let Ok(f) = toml::from_str::<WindowFile>(&text) {
                cfg.main_window = f.main_window;
                cfg.main_maxed = f.main_maxed;
            }
        }
        Section::Cards => {
            if let Ok(f) = toml::from_str::<CardsFile>(&text) {
                cfg.cards = f.cards;
            }
        }
        Section::Dock => {
            if let Ok(f) = toml::from_str::<DockFile>(&text) {
                cfg.dock = f.dock;
            }
        }
        Section::Runtime => {
            if let Ok(f) = toml::from_str::<RuntimeFile>(&text) {
                cfg.pomodoro = f.pomodoro;
                cfg.render_applied_seq = f.intent.render_seq;
            }
        }
    }
}

/// 把旧单文件里的某段搬到聚合对象上（迁移 / 只读回退共用）。
fn take_from_legacy(cfg: &mut Config, sec: Section, l: &Config) {
    match sec {
        Section::Settings => {
            cfg.settings = l.settings.clone();
            cfg.size_version = l.size_version;
            cfg.ui_version = l.ui_version;
            cfg.notify_size_version = l.notify_size_version;
            cfg.notify_dock_version = l.notify_dock_version;
            cfg.dock_item_ids_version = l.dock_item_ids_version;
        }
        Section::Window => {
            cfg.main_window = l.main_window;
            cfg.main_maxed = l.main_maxed;
        }
        Section::Cards => cfg.cards = l.cards.clone(),
        Section::Dock => cfg.dock = l.dock.clone(),
        Section::Runtime => cfg.pomodoro = l.pomodoro.clone(),
    }
}

// ─────────────────────────────── 读 ───────────────────────────────

fn read_table(p: &Path) -> Option<toml::Table> {
    let text = fs::read_to_string(p).ok()?;
    match toml::from_str::<toml::Table>(&text) {
        Ok(t) => Some(t),
        Err(_) => {
            // 坏文件：留一份取证副本（下一次 save 才会覆盖它）
            backup_broken(p);
            None
        }
    }
}

/// 旧单文件载入。`migrate` = 是否就地跑一次性迁移并落盘（回退模式下要，只读回退时不要）。
fn load_legacy(migrate: bool) -> Config {
    let p = legacy_path();
    let text = fs::read_to_string(&p).ok();
    let mut cfg = match text.as_deref() {
        Some(t) => match toml::from_str::<Config>(t) {
            Ok(c) => c,
            Err(_) => {
                backup_broken(&p);
                Config::default()
            }
        },
        None => Config::default(),
    };
    sanitize_main_window(&mut cfg.main_window);
    // 回退路径的三方合并靠它（见 save_legacy）
    cfg.base_text = text;
    if migrate {
        let changed = run_version_migrations(&mut cfg, Role::Standalone);
        if changed {
            let _ = save_legacy(&cfg);
        }
    }
    cfg
}

/// 聚合载入：5 个段文件 → 一个 `Config`；缺段回退读旧单文件（只读）。
///
/// **纯读**：不写任何文件、不跑迁移。落盘型动作都在 [`ensure_migrated`]。
pub fn load() -> Config {
    if legacy_mode() {
        return load_legacy(true);
    }
    let dir = store_dir();
    let mut cfg = Config::default();
    let mut bases = Bases::default();
    let mut missing = Vec::new();

    for sec in Section::ALL {
        match read_table(&dir.join(sec.file())) {
            Some(t) => {
                apply_section(&mut cfg, sec, &t);
                bases.set_table(sec, t);
            }
            None => missing.push(sec),
        }
    }
    if !missing.is_empty() {
        // 只在「真的缺段」时才去读旧文件（正常情况下 0 次 IO）
        let legacy = load_legacy(false);
        for sec in missing {
            take_from_legacy(&mut cfg, sec, &legacy);
            if let Ok(t) = section_table(&legacy, sec) {
                bases.set_table(sec, t);
            }
        }
    }

    // 基线要在清洗/迁移之前抓：清洗只动 window（壳自己的段），但基线必须与盘上一致。
    bases.settings = cfg.settings.clone();
    bases.versions = Versions {
        size: cfg.size_version,
        ui: cfg.ui_version,
        notify_size: cfg.notify_size_version,
        notify_dock: cfg.notify_dock_version,
        dock_item_ids: cfg.dock_item_ids_version,
    };
    bases.window = cfg.main_window;
    bases.window_maxed = cfg.main_maxed;
    bases.cards = cfg.cards.clone();
    bases.dock = cfg.dock.clone();
    bases.pomodoro = cfg.pomodoro.clone();

    sanitize_main_window(&mut cfg.main_window);
    cfg.bases = bases;
    cfg
}

// ─────────────────────────────── 写 ───────────────────────────────

/// 原子写：同目录临时文件 → sync → rename 替换。读者永远看不到写了一半的文件。
fn write_atomic(p: &Path, text: &str) -> Result<(), String> {
    let dir = match p.parent() {
        Some(d) => d,
        None => Path::new("."),
    };
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    cleanup_stale_tmp(dir);
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("cfg.toml");
    let tmp = p.with_file_name(format!(".{}.{}.{}.tmp", name, std::process::id(), seq));
    {
        use std::io::Write;
        let mut f = fs::File::create(&tmp).map_err(|e| format!("创建临时配置失败: {e}"))?;
        f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
    }
    // rename 在 Windows 上是「替换」语义；被杀软 / 编辑器短暂占用时重试，仍失败就报错（不降级成非原子写）。
    let mut last = String::new();
    for i in 0..6 {
        match fs::rename(&tmp, p) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = e.to_string();
                std::thread::sleep(std::time::Duration::from_millis(10 * (i + 1) as u64));
            }
        }
    }
    let _ = fs::remove_file(&tmp);
    Err(format!("原子替换失败（{}）: {last}", p.display()))
}

/// 清掉进程被杀时残留的 `.<名>.<pid>.<seq>.tmp`（只清 60 秒前的，避免误删别的进程正在写的）。
fn cleanup_stale_tmp(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(name) = name.to_str() else { continue };
        if !(name.starts_with('.') && name.ends_with(".tmp")) {
            continue;
        }
        let stale = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .map(|d| d.as_secs() > 60)
            .unwrap_or(false);
        if stale {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// 磁盘上是坏文件时的取证副本（只留第一份；下一次 save 会覆盖它）。
fn backup_broken(p: &Path) {
    let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("cfg");
    let bad = p.with_file_name(format!("{name}.bad"));
    if !bad.exists() {
        let _ = fs::copy(p, bad);
    }
}

const CFG_LOCK_TIMEOUT_MS: u32 = 3000;

/// 跨进程配置/意图写锁（命名互斥量，RAII 释放）。非 Windows 直接放行。
struct CfgLock {
    #[cfg(windows)]
    h: windows_sys::Win32::Foundation::HANDLE,
}

impl CfgLock {
    fn acquire() -> Result<Self, String> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::{
                CloseHandle, GetLastError, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT,
            };
            use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
            let name: Vec<u16> = "Local\\MiniCard.Config\0".encode_utf16().collect();
            let h = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
            if h.is_null() {
                return Err(format!("CreateMutexW 失败: {}", unsafe {
                    GetLastError()
                }));
            }
            let w = unsafe { WaitForSingleObject(h, CFG_LOCK_TIMEOUT_MS) };
            if w == WAIT_OBJECT_0 || w == WAIT_ABANDONED {
                Ok(Self { h })
            } else {
                unsafe {
                    let _ = CloseHandle(h);
                }
                Err(if w == WAIT_TIMEOUT {
                    "配置写锁等待超时".to_owned()
                } else {
                    format!("等待配置写锁失败: {w}")
                })
            }
        }
        #[cfg(not(windows))]
        {
            Ok(Self {})
        }
    }
}

impl Drop for CfgLock {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::Threading::ReleaseMutex;
            let _ = ReleaseMutex(self.h);
            let _ = CloseHandle(self.h);
        }
    }
}

// ─────────────────────────── 三方合并（沿用 0.1.6）───────────────────────────
//
// 拆文件后理论上每个文件只有一个写者，合并只剩三种情况在用：
//   · `legacy_config` 回退模式；
//   · 迁移/工具（Standalone）与运行中的进程同时写；
//   · 手改成半截文件的用户。
// 保留它比丢掉便宜：丢字段的代价远大于几十行合并代码。

/// 三方合并的叶子规则：
/// 我没改 → 用盘上的；盘上没改 → 用我的；两边都改了同一个值 → 用我的（唯一会丢的一侧，无法仲裁）。
fn merge3_value(base: &toml::Value, mine: &toml::Value, cur: &toml::Value) -> toml::Value {
    if base == mine {
        return cur.clone();
    }
    if base == cur {
        return mine.clone();
    }
    match (base, mine, cur) {
        (toml::Value::Table(b), toml::Value::Table(m), toml::Value::Table(c)) => {
            toml::Value::Table(merge3_table(b, m, c))
        }
        (toml::Value::Array(b), toml::Value::Array(m), toml::Value::Array(c)) => {
            merge3_array(b, m, c)
        }
        _ => mine.clone(),
    }
}

/// 「带 `id` 的表数组」按 id 合并：卡片列表、Dock 条目都是这个形状。
/// 形状不满足（元素不是表 / 缺 id / id 重复）就整体取 `mine`，与旧行为一致。
fn merge3_array(base: &[toml::Value], mine: &[toml::Value], cur: &[toml::Value]) -> toml::Value {
    fn by_id(vals: &[toml::Value]) -> Option<std::collections::HashMap<&str, &toml::Value>> {
        let mut m = std::collections::HashMap::new();
        for v in vals {
            let id = v.get("id")?.as_str()?;
            if m.insert(id, v).is_some() {
                return None; // id 重复：无法唯一定位，整体退化
            }
        }
        Some(m)
    }
    let (Some(b), Some(m), Some(c)) = (by_id(base), by_id(mine), by_id(cur)) else {
        return toml::Value::Array(mine.to_vec());
    };
    let mut out: Vec<toml::Value> = Vec::with_capacity(mine.len().max(cur.len()));
    for v in mine {
        let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
        match (b.get(id), c.get(id)) {
            (Some(bv), Some(cv)) => out.push(merge3_value(bv, v, cv)),
            (None, _) => out.push(v.clone()), // 新增的条目（双方都新增也算我的）
            (Some(bv), None) => {
                if *bv != v {
                    out.push(v.clone()); // 我改了、对方删了 → 保我的；我没改则尊重删除
                }
            }
        }
    }
    for v in cur {
        let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
        if !m.contains_key(id) && !b.contains_key(id) {
            out.push(v.clone()); // 对方新增、我没有 → 保留
        }
    }
    toml::Value::Array(out)
}

/// 表级合并：逐键递归；数组按 `merge3_array`（带 id 才逐条合并）。
fn merge3_table(base: &toml::Table, mine: &toml::Table, cur: &toml::Table) -> toml::Table {
    let mut out = toml::Table::new();
    for (k, m) in mine {
        match (base.get(k), cur.get(k)) {
            (Some(b), Some(c)) => {
                out.insert(k.clone(), merge3_value(b, m, c));
            }
            (None, Some(_)) => {
                out.insert(k.clone(), m.clone());
            }
            (None, None) => {
                out.insert(k.clone(), m.clone());
            }
            (Some(b), None) => {
                if b != m {
                    out.insert(k.clone(), m.clone());
                }
            }
        }
    }
    for (k, c) in cur {
        if !mine.contains_key(k) && !base.contains_key(k) {
            out.insert(k.clone(), c.clone()); // 对方新增、我这边没有 → 保留
        }
    }
    out
}

/// 把合并结果规范化：与「读回来再写出去」等价（丢掉已删除的历史字段）。
fn normalize(sec: Section, t: toml::Table) -> toml::Table {
    let mut probe = Config::default();
    apply_section(&mut probe, sec, &t);
    match section_table(&probe, sec) {
        Ok(x) => x,
        Err(_) => t,
    }
}

/// 写一个段（单写者语义 + 三方合并兜底）。
fn write_section(cfg: &Config, sec: Section, dir: &Path) -> Result<(), String> {
    let mine = section_table(cfg, sec)?;
    let p = dir.join(sec.file());
    let cur = fs::read_to_string(&p).ok();
    let cur_t = cur
        .as_deref()
        .and_then(|t| toml::from_str::<toml::Table>(t).ok());
    let table = match cur_t {
        Some(cur) if cur != mine => {
            let base = cfg.bases.table(sec).cloned().unwrap_or_default();
            normalize(sec, merge3_table(&base, &mine, &cur))
        }
        Some(_) => return Ok(()), // 盘上已经是这份内容（自己或对方写的就是它）
        None => normalize(sec, mine),
    };
    let text = toml::to_string_pretty(&table).map_err(|e| e.to_string())?;
    // 序列化后再读一遍：保证写出去的文件一定能读回来（否则下一拍就是默认值）
    if toml::from_str::<toml::Table>(&text).is_err() {
        return Err(format!("{} 序列化结果不可回读", sec.file()));
    }
    write_atomic(&p, &text)
}

/// 旧单文件写（`MC_LEGACY_CONFIG` 回退模式）：0.1.6 的实现原样搬过来。
fn save_legacy(cfg: &Config) -> Result<(), String> {
    let text_new = toml::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    let p = legacy_path();
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let _lock = CfgLock::acquire()?;
    let mut text = text_new.clone();
    if let (Some(base), Ok(cur_text)) = (&cfg.base_text, fs::read_to_string(&p)) {
        if base != &cur_text {
            match toml::from_str::<toml::Table>(&cur_text) {
                Err(_) => backup_broken(&p),
                Ok(cur) => {
                    if let (Ok(b), Ok(m)) = (
                        toml::from_str::<toml::Table>(base),
                        toml::from_str::<toml::Table>(&text_new),
                    ) {
                        let merged = merge3_table(&b, &m, &cur);
                        if let Ok(s) = toml::to_string_pretty(&merged) {
                            if let Ok(cfg2) = toml::from_str::<Config>(&s) {
                                if let Ok(t) = toml::to_string_pretty(&cfg2) {
                                    text = t;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    write_atomic(&p, &text)
}

// ─────────────────────────────── 保存 ───────────────────────────────

/// `Config::save()` 的实现：自己拥有的段写盘，别人的段发意图。
pub fn save(cfg: &Config) -> Result<(), String> {
    if legacy_mode() {
        return save_legacy(cfg);
    }
    let _lock = CfgLock::acquire()?;
    save_locked(cfg, role())
}

fn save_locked(cfg: &Config, role: Role) -> Result<(), String> {
    let dir = store_dir();
    let mut first: Option<String> = None;
    for sec in Section::ALL {
        if !owns(role, sec) {
            continue;
        }
        if let Err(e) = write_section(cfg, sec, &dir) {
            first.get_or_insert(e);
        }
    }
    for sec in Section::ALL {
        if owns(role, sec) {
            continue;
        }
        match plan_intents(cfg, sec) {
            Ok(ops) => {
                // seq 下界必须取「盘上两条游标的最大值」：本进程内存里的游标可能是刚才 load
                // 出来的旧值，而对方进程已经往前跑过。取小了会撞上对方已消费的区间 ——
                // 对方会把新意图当成「已生效」直接删掉，意图就凭空消失了。
                let floor = applied_floor(cfg).max(read_cursors(&dir).0);
                for op in ops {
                    if let Err(e) = enqueue_locked(&dir, &op, floor) {
                        first.get_or_insert(e);
                    }
                }
            }
            Err(e) => {
                first.get_or_insert(e);
            }
        }
    }
    match first {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// 以指定角色保存（迁移 / 工具用；运行期请用 `Config::save`）。
pub fn save_as(cfg: &Config, role: Role) -> Result<(), String> {
    if legacy_mode() {
        return save_legacy(cfg);
    }
    let _lock = CfgLock::acquire()?;
    save_locked(cfg, role)
}

// ─────────────────────────────── 迁移 ───────────────────────────────

/// 跑一次性版本迁移（只改内存，不动盘）。返回是否有改动。
///
/// 只做**自己角色拥有**的段：壳不会去改卡片尺寸，绘制进程不会去改主窗几何；
/// 版本位本身归壳所有，绘制进程改到它时走 `settings.update` 意图。
pub fn run_version_migrations(cfg: &mut Config, role: Role) -> bool {
    let mut changed = false;
    // 界面几何：主窗按字号比例放大一档（window 段，壳）
    if owns(role, Section::Window) && cfg.ui_version < UI_VERSION {
        let (w0, h0) = (cfg.main_window[2], cfg.main_window[3]);
        let w = (w0 * crate::config::MAIN_W / MAIN_W_LEGACY).round();
        let h = (h0 * crate::config::MAIN_H / MAIN_H_LEGACY).round();
        cfg.main_window[0] = (cfg.main_window[0] - (w - w0) / 2.0).round();
        cfg.main_window[1] = (cfg.main_window[1] - (h - h0) / 2.0).round();
        cfg.main_window[2] = w;
        cfg.main_window[3] = h;
        cfg.ui_version = UI_VERSION;
        changed = true;
    }
    // 尺寸迁移：老卡片尺寸 → 该卡类型的固定尺寸（2026-10-02 起尺寸定死）
    if owns(role, Section::Cards) && cfg.size_version < SIZE_VERSION {
        for card in cfg.cards.iter_mut() {
            card.size = card.kind.migrated_size(card.size[0], card.size[1]);
        }
        cfg.size_version = SIZE_VERSION;
        changed = true;
    }
    // Dock 条目 id 唯一化：空/重复 id → 确定性唯一 id（双进程算出来是同一批）
    if owns(role, Section::Dock) && cfg.dock_item_ids_version < DOCK_ITEM_IDS_VERSION {
        crate::config::normalize_dock_item_ids(cfg);
        cfg.dock_item_ids_version = DOCK_ITEM_IDS_VERSION;
        changed = true;
    }
    // 通知卡双行骨架（0.1.3）：旧 4×3（240×180）装不下双行条目 → 升到 4×4
    if owns(role, Section::Cards) && cfg.notify_size_version < NOTIFY_SIZE_VERSION {
        for card in cfg.cards.iter_mut() {
            if card.kind == CardKind::Notify
                && ((card.size[0] - 240.0).abs() < 0.5)
                && ((card.size[1] - 180.0).abs() < 0.5 || (card.size[1] - 240.0).abs() < 0.5)
            {
                card.size = CardKind::Notify.default_size();
            }
        }
        cfg.notify_size_version = NOTIFY_SIZE_VERSION;
        changed = true;
    }
    // 通知融合进 Dock（0.1.6）：开了原生 Dock + 融合后，桌面通知卡让位给 Dock 铃铛/面板
    if owns(role, Section::Cards) && cfg.notify_dock_version < NOTIFY_DOCK_VERSION {
        if cfg.dock.enabled && cfg.dock.notify {
            for card in cfg.cards.iter_mut() {
                if card.kind == CardKind::Notify {
                    card.enabled = false;
                }
            }
        }
        cfg.notify_dock_version = NOTIFY_DOCK_VERSION;
        changed = true;
    }
    // 自愈：盘上还有空 id 的 Dock 条目（老版本拖入时一直生成空 id）→ 补成唯一 id。
    // 不补的话差量意图只能退化到整段替换，而整段替换正是有覆盖风险的那条路。
    if owns(role, Section::Dock) && heal_dock_item_ids(cfg) {
        changed = true;
    }
    // settings.theme 是外观页「卡片深浅」的用户选择（Light=白纱浅玻璃 /
    // Dark=黑纱深玻璃），迁移层不再改写它——D3 初版的归一自愈已随选择恢复撤销。
    changed
}

/// 启动时调一次：拆旧单文件 + 补齐缺段 + 跑一次性迁移。返回是否动了盘。
///
/// 两种进程都可以调：迁移/建段是**一次性且串行**的（跨进程锁内做），
/// 只有「版本位升级」按角色分流（别人的段发意图）。
pub fn ensure_migrated() -> Result<bool, String> {
    if legacy_mode() {
        // 回退模式下只剩版本迁移（load_legacy 里已经顺带做过并落盘）
        return Ok(false);
    }
    let dir = store_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let _lock = CfgLock::acquire()?;

    let legacy = dir.join(LEGACY_FILE);
    let all_present = Section::ALL.iter().all(|s| dir.join(s.file()).exists());
    let settings_there = dir.join(Section::Settings.file()).exists();

    // ① 有旧单文件 且 新文件不全 → 拆（缺哪个补哪个，已有文件不覆盖）
    if legacy.exists() && !(all_present && settings_there) {
        let mut cfg = load_legacy(false);
        run_version_migrations(&mut cfg, Role::Standalone);
        for sec in Section::ALL {
            let p = dir.join(sec.file());
            if p.exists() {
                continue;
            }
            write_section(&cfg, sec, &dir)?;
        }
        let bak = dir.join(LEGACY_BAK);
        if bak.exists() {
            let _ = fs::remove_file(&bak);
        }
        if let Err(e) = fs::rename(&legacy, &bak) {
            // 改名失败也不能让程序起不来：留日志由调用方打，配置已经拆好了
            return Err(format!("旧配置留档失败（{}）: {e}", bak.display()));
        }
        return Ok(true);
    }

    // ② 全新安装（连 settings.toml 都没有）：把默认结构整份落盘，给后面两个进程一个稳定基线
    if !settings_there && !legacy.exists() {
        let cfg = load();
        for sec in Section::ALL {
            write_section(&cfg, sec, &dir)?;
        }
        return Ok(true);
    }

    // ③ 已经是新结构：只跑「自己角色能做的」版本迁移
    let mut cfg = load();
    let changed = run_version_migrations(&mut cfg, role());
    if changed {
        save_locked(&cfg, role())?;
    }
    Ok(changed)
}

// ─────────────────────────────── 意图：类型 ───────────────────────────────

/// 一条意图（磁盘上的形状，也是 P3 管道的消息体）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Intent {
    #[serde(default)]
    pub schema_version: u32,
    pub seq: u64,
    pub op: String,
    #[serde(default)]
    pub body: serde_json::Value,
}

/// 意图的语义（`op` 字符串 ↔ 枚举，一一对应）。
#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    /// `card.enable`：按绝对目标值设卡片的启用状态（主界面「显示在桌面」）
    CardEnable {
        id: Option<String>,
        kind: Option<CardKind>,
        enabled: bool,
    },
    /// `card.add`：新建一张卡（模板预览打开「显示在桌面」时用；同 id 重放只替换不重复建）
    CardAdd {
        card: CardInstance,
        insert: Option<usize>,
    },
    /// `card.remove`：物理删除一条卡片记录（当前主界面不会发，留给后续）
    CardRemove {
        id: String,
    },
    /// `card.update`：改卡片字段（位置 / 固定 / 刷新秒数 / 待办…）
    CardUpdate {
        id: String,
        patch: serde_json::Value,
    },
    /// `cards.replace`：整段替换卡片列表。
    ///
    /// 只在「id 不能唯一定位」时用（空 id / 重复 id）：那种配置下按 id 反查会认错条目，
    /// 差量意图会把 A 的字段写到 B 身上。宁可整段替换，也不认错人。
    CardsReplace {
        cards: Vec<CardInstance>,
    },
    /// `dock.update`：改 Dock 的非条目字段（开关 / 尺寸 / 放大 / 层级 / 位置…）
    DockUpdate {
        patch: serde_json::Value,
    },
    /// `dock.replace`：整段替换 Dock（含条目）—— 同样只在 id 不能唯一定位时用。
    DockReplace {
        dock: Dock,
    },
    /// `dock.item.add`：加一个 Dock 条目（主界面「添加应用」/ 拖入）
    DockItemAdd {
        item: DockItem,
        insert: Option<usize>,
    },
    DockItemRemove {
        id: String,
    },
    DockItemUpdate {
        id: String,
        patch: serde_json::Value,
    },
    DockItemMove {
        id: String,
        to: usize,
    },
    /// `settings.update`：绘制进程改到壳owned的设置（罕见，但通道要完整）
    SettingsUpdate {
        patch: serde_json::Value,
    },
    WindowUpdate {
        patch: serde_json::Value,
    },
    /// `runtime.set`：番茄钟运行态
    RuntimeSet {
        pomodoro: Option<PomoState>,
    },
}

impl Op {
    pub fn name(&self) -> &'static str {
        match self {
            Op::CardEnable { .. } => "card.enable",
            Op::CardAdd { .. } => "card.add",
            Op::CardRemove { .. } => "card.remove",
            Op::CardUpdate { .. } => "card.update",
            Op::CardsReplace { .. } => "cards.replace",
            Op::DockUpdate { .. } => "dock.update",
            Op::DockReplace { .. } => "dock.replace",
            Op::DockItemAdd { .. } => "dock.item.add",
            Op::DockItemRemove { .. } => "dock.item.remove",
            Op::DockItemUpdate { .. } => "dock.item.update",
            Op::DockItemMove { .. } => "dock.item.move",
            Op::SettingsUpdate { .. } => "settings.update",
            Op::WindowUpdate { .. } => "window.update",
            Op::RuntimeSet { .. } => "runtime.set",
        }
    }

    pub fn body(&self) -> serde_json::Value {
        match self {
            Op::CardEnable { id, kind, enabled } => {
                serde_json::json!({ "id": id, "kind": kind, "enabled": enabled })
            }
            Op::CardAdd { card, insert } => serde_json::json!({ "card": card, "insert": insert }),
            Op::CardRemove { id } => serde_json::json!({ "id": id }),
            Op::CardUpdate { id, patch } => serde_json::json!({ "id": id, "patch": patch }),
            Op::CardsReplace { cards } => serde_json::json!({ "cards": cards }),
            Op::DockUpdate { patch } => serde_json::json!({ "patch": patch }),
            Op::DockReplace { dock } => serde_json::json!({ "dock": dock }),
            Op::DockItemAdd { item, insert } => {
                serde_json::json!({ "item": item, "insert": insert })
            }
            Op::DockItemRemove { id } => serde_json::json!({ "id": id }),
            Op::DockItemUpdate { id, patch } => serde_json::json!({ "id": id, "patch": patch }),
            Op::DockItemMove { id, to } => serde_json::json!({ "id": id, "to": to }),
            Op::SettingsUpdate { patch } => serde_json::json!({ "patch": patch }),
            Op::WindowUpdate { patch } => serde_json::json!({ "patch": patch }),
            Op::RuntimeSet { pomodoro } => serde_json::json!({ "pomodoro": pomodoro }),
        }
    }

    /// 这条意图改的是哪个段 —— 决定**哪个角色**该吃它。
    ///
    /// 壳只吃 settings/window 的意图，绘制只吃 cards/dock/runtime 的：不是自己的段就
    /// 留在队列里别动（碰了就会变成「壳替绘制写卡片」→ 又要发新意图 → 死循环）。
    pub fn section(&self) -> Section {
        match self {
            Op::CardEnable { .. }
            | Op::CardAdd { .. }
            | Op::CardRemove { .. }
            | Op::CardUpdate { .. }
            | Op::CardsReplace { .. } => Section::Cards,
            Op::DockUpdate { .. }
            | Op::DockItemAdd { .. }
            | Op::DockItemRemove { .. }
            | Op::DockItemUpdate { .. }
            | Op::DockItemMove { .. }
            | Op::DockReplace { .. } => Section::Dock,
            Op::SettingsUpdate { .. } => Section::Settings,
            Op::WindowUpdate { .. } => Section::Window,
            Op::RuntimeSet { .. } => Section::Runtime,
        }
    }

    fn parse(name: &str, body: &serde_json::Value) -> Result<Op, String> {
        let need = |f: &str| format!("{name} 缺少字段 {f}");
        let opt_str = |f: &str| body.get(f).and_then(|v| v.as_str()).map(str::to_owned);
        let patch = |f: &str| {
            body.get(f).cloned().ok_or_else(|| need(f)).and_then(|v| {
                if v.is_object() {
                    Ok(v)
                } else {
                    Err(need(f))
                }
            })
        };
        Ok(match name {
            "card.enable" => Op::CardEnable {
                id: opt_str("id"),
                kind: body
                    .get("kind")
                    .filter(|v| !v.is_null())
                    .cloned()
                    .map(serde_json::from_value)
                    .transpose()
                    .map_err(|e| format!("{name}.kind 非法: {e}"))?,
                enabled: body
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .ok_or_else(|| need("enabled"))?,
            },
            "card.add" => Op::CardAdd {
                card: serde_json::from_value(
                    body.get("card").cloned().ok_or_else(|| need("card"))?,
                )
                .map_err(|e| format!("{name}.card 非法: {e}"))?,
                insert: body
                    .get("insert")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as usize),
            },
            "card.remove" => Op::CardRemove {
                id: opt_str("id").ok_or_else(|| need("id"))?,
            },
            "card.update" => Op::CardUpdate {
                id: opt_str("id").ok_or_else(|| need("id"))?,
                patch: patch("patch")?,
            },
            "cards.replace" => Op::CardsReplace {
                cards: serde_json::from_value(
                    body.get("cards").cloned().ok_or_else(|| need("cards"))?,
                )
                .map_err(|e| format!("{name}.cards 非法: {e}"))?,
            },
            "dock.update" => Op::DockUpdate {
                patch: patch("patch")?,
            },
            "dock.replace" => Op::DockReplace {
                dock: serde_json::from_value(
                    body.get("dock").cloned().ok_or_else(|| need("dock"))?,
                )
                .map_err(|e| format!("{name}.dock 非法: {e}"))?,
            },
            "dock.item.add" => Op::DockItemAdd {
                item: serde_json::from_value(
                    body.get("item").cloned().ok_or_else(|| need("item"))?,
                )
                .map_err(|e| format!("{name}.item 非法: {e}"))?,
                insert: body
                    .get("insert")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as usize),
            },
            "dock.item.remove" => Op::DockItemRemove {
                id: opt_str("id").ok_or_else(|| need("id"))?,
            },
            "dock.item.update" => Op::DockItemUpdate {
                id: opt_str("id").ok_or_else(|| need("id"))?,
                patch: patch("patch")?,
            },
            "dock.item.move" => Op::DockItemMove {
                id: opt_str("id").ok_or_else(|| need("id"))?,
                to: body
                    .get("to")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| need("to"))? as usize,
            },
            "settings.update" => Op::SettingsUpdate {
                patch: patch("patch")?,
            },
            "window.update" => Op::WindowUpdate {
                patch: patch("patch")?,
            },
            "runtime.set" => Op::RuntimeSet {
                pomodoro: serde_json::from_value(
                    body.get("pomodoro")
                        .cloned()
                        .unwrap_or(serde_json::Value::Null),
                )
                .map_err(|e| format!("{name}.pomodoro 非法: {e}"))?,
            },
            other => return Err(format!("未知 op: {other}")),
        })
    }

    /// 把这条意图应用到一个聚合配置上（消费方的唯一入口）。
    pub fn apply(&self, cfg: &mut Config) -> Result<(), String> {
        match self {
            Op::CardEnable { id, kind, enabled } => {
                let pos = match id {
                    Some(id) => cfg.cards.iter().position(|c| &c.id == id),
                    None => None,
                }
                .or_else(|| {
                    kind.as_ref()
                        .and_then(|k| cfg.cards.iter().position(|c| &c.kind == k))
                });
                match pos {
                    Some(i) => cfg.cards[i].enabled = *enabled,
                    // 卡片记录不存在（比如壳首次启动还没建卡）：不报错，等建卡后按默认启用
                    None => {}
                }
            }
            Op::CardAdd { card, insert } => {
                if let Some(i) = cfg.cards.iter().position(|c| c.id == card.id) {
                    cfg.cards[i] = card.clone();
                } else {
                    let at = insert.unwrap_or(cfg.cards.len()).min(cfg.cards.len());
                    cfg.cards.insert(at, card.clone());
                }
            }
            Op::CardRemove { id } => cfg.cards.retain(|c| &c.id != id),
            Op::CardUpdate { id, patch } => {
                let card = cfg
                    .cards
                    .iter_mut()
                    .find(|c| &c.id == id)
                    .ok_or_else(|| format!("card.update: 找不到卡片 {id}"))?;
                apply_patch(card, patch)?;
            }
            Op::CardsReplace { cards } => cfg.cards = cards.clone(),
            Op::DockUpdate { patch } => {
                // items 只走 dock.item.*：这里先摘掉，免得整数组覆盖掉对方刚做的增删
                let mut p = patch.clone();
                if let Some(o) = p.as_object_mut() {
                    o.remove("items");
                }
                apply_patch(&mut cfg.dock, &p)?;
            }
            Op::DockReplace { dock } => cfg.dock = dock.clone(),
            Op::DockItemAdd { item, insert } => {
                // 幂等两层：
                // ① 非空稳定 id 已存在（应用列表按启动目标派生 id，双击/过期视图重放）；
                // ② 同路径已存在——斜杠/大小写/尾部分隔符不影响比较。
                let norm = |p: &str| p.trim().replace('/', "\\").trim_end_matches('\\').to_lowercase();
                let want = norm(&item.path);
                if cfg
                    .dock
                    .items
                    .iter()
                    .any(|it| (!item.id.is_empty() && it.id == item.id)
                        || norm(&it.path) == want)
                {
                    return Ok(());
                }
                let mut it = item.clone();
                if it.id.is_empty() {
                    it.id = dock_item_id(&it, cfg.dock.items.len());
                }
                let at = insert
                    .unwrap_or(cfg.dock.items.len())
                    .min(cfg.dock.items.len());
                cfg.dock.items.insert(at, it);
            }
            Op::DockItemRemove { id } => cfg.dock.items.retain(|it| &it.id != id),
            Op::DockItemUpdate { id, patch } => {
                // `id` == ""（老 config 的空 id 条目，主界面按 index 定位）：按 id 找不到就跳过，
                // 不报错 —— 它不是「失败」，只是这条意图与当前盘上状态已经对不上。
                if let Some(it) = cfg.dock.items.iter_mut().find(|it| &it.id == id) {
                    apply_patch(it, patch)?;
                }
            }
            Op::DockItemMove { id, to } => {
                if let Some(i) = cfg.dock.items.iter().position(|it| &it.id == id) {
                    let it = cfg.dock.items.remove(i);
                    let at = (*to).min(cfg.dock.items.len());
                    cfg.dock.items.insert(at, it);
                }
            }
            Op::SettingsUpdate { patch } => {
                // patch 里混着两类键：`[settings]` 的字段 + 一次性版本位（迁移顶上去的）。
                // 版本位不能塞进 `Settings`（会被 serde 忽略掉），所以先摘出来单独盖。
                let mut rest = patch.as_object().cloned().unwrap_or_default();
                if let Some(s) = rest.remove("settings") {
                    apply_patch(&mut cfg.settings, &s)?;
                }
                let mut take_u32 = |key: &str| -> Option<u32> {
                    rest.remove(key)
                        .and_then(|v| v.as_u64())
                        .map(|v| v.min(u32::MAX as u64) as u32)
                };
                if let Some(v) = take_u32("size_version") {
                    cfg.size_version = v;
                }
                if let Some(v) = take_u32("ui_version") {
                    cfg.ui_version = v;
                }
                if let Some(v) = take_u32("notify_size_version") {
                    cfg.notify_size_version = v;
                }
                if let Some(v) = take_u32("notify_dock_version") {
                    cfg.notify_dock_version = v;
                }
                if let Some(v) = take_u32("dock_item_ids_version") {
                    cfg.dock_item_ids_version = v;
                }
                apply_patch(&mut cfg.settings, &serde_json::Value::Object(rest))?;
            }
            Op::WindowUpdate { patch } => {
                if let Some(v) = patch.get("main_window") {
                    cfg.main_window = serde_json::from_value(v.clone())
                        .map_err(|e| format!("window.update.main_window 非法: {e}"))?;
                }
                if let Some(v) = patch.get("main_maxed").and_then(|v| v.as_bool()) {
                    cfg.main_maxed = v;
                }
            }
            Op::RuntimeSet { pomodoro } => cfg.pomodoro = pomodoro.clone(),
        }
        Ok(())
    }
}

/// 给空 id 的 Dock 条目生成一个确定性 id（与 config::normalize_dock_item_ids 同风格）。
fn dock_item_id(it: &DockItem, idx: usize) -> String {
    let h = crate::config::fnv1a64(format!("{}\0{}\0{}", it.path, it.name, idx).as_bytes());
    format!("{:08x}", (h ^ (h >> 32)) as u32)
}

/// 生成一个确定性、不与 `taken` 冲突的 8 位 id（同 path/name 靠盐值区分）。
fn gen_dock_item_id<'a>(taken: impl Iterator<Item = &'a str>, path: &str, name: &str) -> String {
    let set: std::collections::HashSet<&str> = taken.collect();
    let mut salt = 0u32;
    loop {
        let h = crate::config::fnv1a64(format!("{path}\0{name}\0{salt}").as_bytes());
        let cand = format!("{:08x}", (h ^ (h >> 32)) as u32);
        if !set.contains(cand.as_str()) {
            return cand;
        }
        salt = salt.saturating_add(1);
    }
}

/// 给**新加**的 Dock 条目生成一个确定性、不撞车的 id。
///
/// 拖入 / 右键「添加应用」原来直接用 `DockItem::default()` 的空 id，而
/// `dock_item_ids_version` 那次一次性迁移不会为后来新增的条目补 id ——
/// 空 id 一多，意图里的 `dock.item.*` 就再也定位不到具体条目了（真机踩过）。
pub fn new_dock_item_id(existing: &[DockItem], path: &str, name: &str) -> String {
    gen_dock_item_id(existing.iter().map(|i| i.id.as_str()), path, name)
}

/// 给空的 Dock 条目补 id（**不覆盖已有 id**，也不去重）：只做「空 → 非空」这一件事。
///
/// 与 `config::normalize_dock_item_ids` 的区别：那个是版本位驱动的一次性迁移，
/// 这里是每次启动都能跑的自愈 —— 只要盘上还有空 id 就补上，补完之后的差量意图
/// 就能按 id 唯一定位，不用退化到整段替换。
pub fn heal_dock_item_ids(cfg: &mut Config) -> bool {
    let mut taken: std::collections::HashSet<String> = cfg
        .dock
        .items
        .iter()
        .filter(|i| !i.id.is_empty())
        .map(|i| i.id.clone())
        .collect();
    let mut changed = false;
    for i in 0..cfg.dock.items.len() {
        if !cfg.dock.items[i].id.is_empty() {
            continue;
        }
        let id = gen_dock_item_id(
            taken.iter().map(|s| s.as_str()),
            &cfg.dock.items[i].path,
            &cfg.dock.items[i].name,
        );
        taken.insert(id.clone());
        cfg.dock.items[i].id = id;
        changed = true;
    }
    changed
}

// ─────────────────────────────── 意图：差量 → op ───────────────────────────────

/// 浅层 JSON 差：`mine` 里与 `base` 不同的键。没差异返回 None。
fn json_diff(base: &serde_json::Value, mine: &serde_json::Value) -> Option<serde_json::Value> {
    let (b, m) = (base.as_object()?, mine.as_object()?);
    let mut out = serde_json::Map::new();
    for (k, v) in m {
        if b.get(k) != Some(v) {
            out.insert(k.clone(), v.clone());
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(serde_json::Value::Object(out))
    }
}

fn to_json<T: Serialize>(v: &T) -> Result<serde_json::Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

/// id 是否**能唯一定位**：全部非空且两两不同。
///
/// 空 id / 重复 id 的配置是真实存在的（拖入 Dock 的旧代码一直生成空 id），
/// 这种配置下 `find(|it| it.id == x)` 会命中第一个同 id 的条目 —— 差量意图就会认错人。
fn ids_resolvable<'a>(ids: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = std::collections::HashSet::new();
    ids.into_iter().all(|id| !id.is_empty() && seen.insert(id))
}

/// 把 patch 盖到任意可序列化值上（只做顶层键覆盖）。
fn apply_patch<T: Serialize + serde::de::DeserializeOwned>(
    target: &mut T,
    patch: &serde_json::Value,
) -> Result<(), String> {
    let mut v = to_json(target)?;
    let Some(obj) = v.as_object_mut() else {
        return Err("patch 目标不是对象".to_owned());
    };
    let Some(p) = patch.as_object() else {
        return Ok(());
    };
    for (k, val) in p {
        obj.insert(k.clone(), val.clone());
    }
    *target = serde_json::from_value(v).map_err(|e| format!("patch 应用失败: {e}"))?;
    Ok(())
}

/// 某个段「自 load 以来被本进程改了什么」→ 意图列表。
fn plan_intents(cfg: &Config, sec: Section) -> Result<Vec<Op>, String> {
    let mut ops = Vec::new();
    match sec {
        Section::Cards => {
            let base = &cfg.bases.cards;
            // id 不能唯一定位（空 id / 重复 id）时退化：否则按 id 反查会认错条目，
            // 把一个条目的字段写到另一个身上（真机踩过：Dock 的 OpenCode 被钉钉顶掉）。
            if !ids_resolvable(base.iter().map(|c| c.id.as_str()))
                || !ids_resolvable(cfg.cards.iter().map(|c| c.id.as_str()))
            {
                if to_json(base)? != to_json(&cfg.cards)? {
                    ops.push(Op::CardsReplace {
                        cards: cfg.cards.clone(),
                    });
                }
                return Ok(ops);
            }
            for b in base {
                if !cfg.cards.iter().any(|m| m.id == b.id) {
                    ops.push(Op::CardRemove { id: b.id.clone() });
                }
            }
            for (i, m) in cfg.cards.iter().enumerate() {
                match base.iter().find(|b| b.id == m.id) {
                    None => ops.push(Op::CardAdd {
                        card: m.clone(),
                        insert: Some(i),
                    }),
                    Some(b) => {
                        let mut patch = json_diff(&to_json(b)?, &to_json(m)?);
                        if let Some(o) = patch.as_mut().and_then(|p| p.as_object_mut()) {
                            if o.contains_key("enabled") {
                                o.remove("enabled");
                                ops.push(Op::CardEnable {
                                    id: Some(m.id.clone()),
                                    kind: None,
                                    enabled: m.enabled,
                                });
                                if o.is_empty() {
                                    patch = None;
                                }
                            }
                        }
                        if let Some(patch) = patch {
                            ops.push(Op::CardUpdate {
                                id: m.id.clone(),
                                patch,
                            });
                        }
                    }
                }
            }
        }
        Section::Dock => {
            let base = &cfg.bases.dock;
            let mine = &cfg.dock;
            // 同 Cards：id 不能唯一定位就整段替换（宁可粗一点，也不认错条目）。
            if !ids_resolvable(base.items.iter().map(|i| i.id.as_str()))
                || !ids_resolvable(mine.items.iter().map(|i| i.id.as_str()))
            {
                if to_json(base)? != to_json(mine)? {
                    ops.push(Op::DockReplace { dock: mine.clone() });
                }
                return Ok(ops);
            }
            // 1) 非条目字段：一个 patch
            let bv = to_json(base)?;
            let mv = to_json(mine)?;
            if let Some(mut patch) = json_diff(&bv, &mv) {
                if let Some(o) = patch.as_object_mut() {
                    o.remove("items");
                }
                if patch.as_object().map(|o| !o.is_empty()).unwrap_or(false) {
                    ops.push(Op::DockUpdate { patch });
                }
            }
            // 2) 条目：删 / 增 / 改 / 挪
            for b in &base.items {
                if !mine.items.iter().any(|m| m.id == b.id) {
                    ops.push(Op::DockItemRemove { id: b.id.clone() });
                }
            }
            for (i, m) in mine.items.iter().enumerate() {
                match base.items.iter().find(|b| b.id == m.id) {
                    None => ops.push(Op::DockItemAdd {
                        item: m.clone(),
                        insert: Some(i),
                    }),
                    Some(b) => {
                        if let Some(mut patch) = json_diff(&to_json(b)?, &to_json(m)?) {
                            if let Some(o) = patch.as_object_mut() {
                                // `id` 是定位键，不通过 patch 改
                                o.remove("id");
                            }
                            if patch.as_object().map(|o| !o.is_empty()).unwrap_or(false) {
                                ops.push(Op::DockItemUpdate {
                                    id: m.id.clone(),
                                    patch,
                                });
                            }
                        }
                    }
                }
            }
            ops.extend(plan_item_moves(base, mine));
        }
        Section::Runtime => {
            let b = to_json(&cfg.bases.pomodoro)?;
            let m = to_json(&cfg.pomodoro)?;
            if b != m {
                ops.push(Op::RuntimeSet {
                    pomodoro: cfg.pomodoro.clone(),
                });
            }
        }
        Section::Settings => {
            // 设置段 = `[settings]` + 版本位：两者都可能被非壳角色改动（版本位是迁移顶上去的）。
            // patch 形状：`{ "settings": {<改了的字段>}, "size_version": 4, ... }` —— 嵌套一层
            // 是为了让「设置字段」与「版本位」在意图里一眼能分开。
            let mut patch = serde_json::Map::new();
            if let Some(p) = json_diff(&to_json(&cfg.bases.settings)?, &to_json(&cfg.settings)?) {
                patch.insert("settings".into(), p);
            }
            let b = &cfg.bases.versions;
            for (key, was, now) in [
                ("size_version", b.size, cfg.size_version),
                ("ui_version", b.ui, cfg.ui_version),
                (
                    "notify_size_version",
                    b.notify_size,
                    cfg.notify_size_version,
                ),
                (
                    "notify_dock_version",
                    b.notify_dock,
                    cfg.notify_dock_version,
                ),
                (
                    "dock_item_ids_version",
                    b.dock_item_ids,
                    cfg.dock_item_ids_version,
                ),
            ] {
                if was != now {
                    patch.insert(key.into(), serde_json::json!(now));
                }
            }
            if !patch.is_empty() {
                ops.push(Op::SettingsUpdate {
                    patch: serde_json::Value::Object(patch),
                });
            }
        }
        Section::Window => {
            if cfg.bases.window != cfg.main_window || cfg.bases.window_maxed != cfg.main_maxed {
                let mut o = serde_json::Map::new();
                if cfg.bases.window != cfg.main_window {
                    o.insert("main_window".into(), to_json(&cfg.main_window)?);
                }
                if cfg.bases.window_maxed != cfg.main_maxed {
                    o.insert("main_maxed".into(), serde_json::json!(cfg.main_maxed));
                }
                ops.push(Op::WindowUpdate {
                    patch: serde_json::Value::Object(o),
                });
            }
        }
    }
    Ok(ops)
}

/// 条目顺序差 → `dock.item.move` 序列：模拟「删完、插完」之后的状态，做一遍选择排序。
///
/// 只发真正需要的挪动（顺序没变就一条都不发），消费方按顺序执行一定收敛。
fn plan_item_moves(base: &Dock, mine: &Dock) -> Vec<Op> {
    // 模拟：先按 base 顺序留下双方都有的条目，再把新条目按 mine 的位次插进来
    let mut cur: Vec<(String, String)> = base
        .items
        .iter()
        .filter(|b| mine.items.iter().any(|m| m.id == b.id))
        .map(|b| (b.id.clone(), b.path.clone()))
        .collect();
    for (i, m) in mine.items.iter().enumerate() {
        if !base.items.iter().any(|b| b.id == m.id) {
            let at = i.min(cur.len());
            cur.insert(at, (m.id.clone(), m.path.clone()));
        }
    }
    let mut ops = Vec::new();
    for i in 0..mine.items.len() {
        let want = &mine.items[i].id;
        if cur.get(i).map(|(id, _)| id.as_str()) == Some(want.as_str()) {
            continue;
        }
        let Some(j) = cur.iter().position(|(id, _)| id == want) else {
            continue;
        };
        let it = cur.remove(j);
        let at = i.min(cur.len());
        cur.insert(at, it);
        ops.push(Op::DockItemMove {
            id: want.clone(),
            to: i,
        });
    }
    ops
}

// ─────────────────────────────── 意图：落盘 / 消费 ───────────────────────────────

fn inbox_dir(dir: &Path) -> PathBuf {
    dir.join(INBOX_DIR)
}

/// 某个角色的意图消费游标（本进程角色用；Standalone 按绘制那条算，它拥有全部段）。
pub fn applied_of(cfg: &Config, role: Role) -> u64 {
    match role {
        Role::Shell => cfg.shell_applied_seq,
        Role::Render | Role::Standalone => cfg.render_applied_seq,
    }
}

fn set_applied_of(cfg: &mut Config, role: Role, v: u64) {
    match role {
        Role::Shell => cfg.shell_applied_seq = v,
        Role::Render | Role::Standalone => cfg.render_applied_seq = v,
    }
}

/// 新意图的 seq 下界：两条游标里更大的那个，保证 seq 永远单调不回退。
fn applied_floor(cfg: &Config) -> u64 {
    cfg.shell_applied_seq.max(cfg.render_applied_seq)
}

fn failed_dir(dir: &Path) -> PathBuf {
    inbox_dir(dir).join("failed")
}

fn seq_of(name: &str) -> Option<u64> {
    let head = name.split('-').next()?;
    if head.len() != 10 || !head.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    head.parse().ok()
}

fn intent_name(i: &Intent) -> String {
    format!("{:010}-{}.json", i.seq, i.op.replace('.', "-"))
}

/// 扫**一个**目录拿最大的意图 seq（一次 `read_dir`）。
fn scan_max_seq(d: &Path) -> u64 {
    let mut max = 0u64;
    if let Ok(rd) = fs::read_dir(d) {
        for e in rd.flatten() {
            if let Some(s) = e.file_name().to_str().and_then(seq_of) {
                max = max.max(s);
            }
        }
    }
    max
}

/// 扫 `inbox/`（含 `failed/`）拿最大的 seq；`floor` 是 `last_applied_seq`。
/// **精确**：投意图时用，保证 seq 单调不撞号（走不了缓存）。
fn max_seq(dir: &Path, floor: u64) -> u64 {
    floor
        .max(scan_max_seq(&inbox_dir(dir)))
        .max(scan_max_seq(&failed_dir(dir)))
}

/// 往队列里投一条（调用方已持锁）。
fn enqueue_locked(dir: &Path, op: &Op, floor: u64) -> Result<u64, String> {
    let seq = max_seq(dir, floor) + 1;
    let it = Intent {
        schema_version: SCHEMA_VERSION,
        seq,
        op: op.name().to_owned(),
        body: op.body(),
    };
    let text = serde_json::to_string_pretty(&it).map_err(|e| e.to_string())?;
    write_atomic(&inbox_dir(dir).join(intent_name(&it)), &text)?;
    Ok(seq)
}

/// 投一条意图（自己取锁；`save()` 之外要发意图时用）。
pub fn enqueue(op: Op) -> Result<u64, String> {
    let dir = store_dir();
    let _lock = CfgLock::acquire()?;
    enqueue_locked(&dir, &op, read_cursors(&dir).0)
}

/// 某条意图（按 `enqueue` 返回的 seq）是否已经**失败**（被消费方移进了 `inbox/failed/`）。
///
/// 壳的显隐 pending 拿它做确认的另一半口径：消费成功看渲染游标是否越过 seq，
/// 文件出现在 `failed/` 就是失败、要撤掉目标态并按盘上真值刷新。不读文件内容、
/// 不拿锁，只按文件名前缀判断——失败目录里的意图不会再被任何人等。
pub fn intent_failed(seq: u64) -> bool {
    let prefix = format!("{seq:010}-");
    let d = failed_dir(&store_dir());
    let Ok(rd) = fs::read_dir(&d) else {
        return false;
    };
    rd.flatten().any(|e| {
        e.file_name()
            .to_str()
            .map_or(false, |n| n.starts_with(&prefix) && n.ends_with(".json"))
    })
}

/// 从盘上读两条游标，返回 (floor, render_seq)。
fn read_cursors(dir: &Path) -> (u64, u64) {
    let mut shell = 0u64;
    if let Ok(text) = fs::read_to_string(dir.join(Section::Settings.file())) {
        if let Ok(f) = toml::from_str::<SettingsFile>(&text) {
            shell = f.intent_shell_seq;
        }
    }
    let render = fs::read_to_string(dir.join(Section::Runtime.file()))
        .ok()
        .and_then(|t| toml::from_str::<RuntimeFile>(&t).ok())
        .map(|f| f.intent.render_seq)
        .unwrap_or(0);
    (shell.max(render), render)
}

fn move_failed(dir: &Path, path: &Path, why: &str) {
    let dst_dir = failed_dir(dir);
    let _ = fs::create_dir_all(&dst_dir);
    if let Some(name) = path.file_name() {
        let dst = dst_dir.join(name);
        if dst.exists() {
            // 同名（同 seq 重放）已经失败过：覆盖掉旧的，别堆垃圾
            let _ = fs::remove_file(&dst);
        }
        if fs::rename(path, &dst).is_err() {
            let _ = fs::remove_file(path);
        }
        // 失败原因写在旁边，排障时不用猜
        let _ = fs::write(dst_dir.join(format!("{}.why", name.to_string_lossy())), why);
    }
}

/// 扫 inbox 拿待处理意图（按 seq 升序）。解析不了的文件当场进 `failed/`。
fn scan_pending(dir: &Path) -> Vec<(Intent, PathBuf)> {
    let d = inbox_dir(dir);
    let Ok(rd) = fs::read_dir(&d) else {
        return Vec::new();
    };
    let mut out: Vec<(Intent, PathBuf)> = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !name.ends_with(".json") {
            continue;
        }
        if seq_of(name).is_none() {
            continue; // 不是我们的文件（用户手放的）→ 不碰
        }
        match fs::read_to_string(&p)
            .ok()
            .and_then(|t| serde_json::from_str::<Intent>(&t).ok())
        {
            Some(mut i) => {
                if i.schema_version == 0 {
                    i.schema_version = SCHEMA_VERSION; // 老手写文件没带版本位：按当前版本认
                }
                out.push((i, p));
            }
            None => move_failed(dir, &p, "意图文件不是合法 JSON"),
        }
    }
    out.sort_by_key(|(i, _)| i.seq);
    out
}

/// 消费 inbox：按 seq 升序应用，成功的落盘后删文件，失败的进 `failed/`。
///
/// 幂等来自 `runtime.toml` 的 `intent.last_applied_seq`：已经生效过的 seq 只做清理，
/// 不再应用第二次（扛「落盘成功但删文件前被杀」）。
pub fn poll_inbox(cfg: &mut Config) -> Result<usize, String> {
    if legacy_mode() {
        return Ok(0);
    }
    let dir = store_dir();
    let _lock = CfgLock::acquire()?;
    let pending = scan_pending(&dir);
    if pending.is_empty() {
        return Ok(0);
    }
    let me = role();
    let cursor = applied_of(cfg, me);
    let mut applied = 0usize;
    let mut new_max = cursor;
    let mut done: Vec<PathBuf> = Vec::new();
    for (intent, path) in pending {
        if intent.seq <= cursor {
            done.push(path); // 已经生效过：只清理
            continue;
        }
        if intent.schema_version != SCHEMA_VERSION {
            move_failed(
                &dir,
                &path,
                &format!(
                    "schema_version {} != {SCHEMA_VERSION}",
                    intent.schema_version
                ),
            );
            continue;
        }
        let op = match Op::parse(&intent.op, &intent.body) {
            Ok(op) => op,
            Err(e) => {
                // 未知 op 不阻塞后面的：当场进 failed/
                move_failed(&dir, &path, &e);
                continue;
            }
        };
        if !owns(me, op.section()) {
            // 不是我的段：留在队列里，等拥有者来吃（文件不动、seq 不动）
            continue;
        }
        match op.apply(cfg) {
            Ok(()) => {
                applied += 1;
                new_max = new_max.max(intent.seq);
                done.push(path);
            }
            Err(e) => move_failed(&dir, &path, &e),
        }
    }
    if new_max != cursor {
        set_applied_of(cfg, me, new_max);
        // 先落盘（含 last_applied_seq）再删文件：宁可变慢重放清理，也不重复应用。
        // ⚠️ 落盘**必须**用「载入时的基线」去做三方合并 —— 所以 mark_synced 放在 save 之后：
        // 提前盖基线会被 merge3 判成「我没改」，刚吃进来的意图就被盘上的旧值顶回去了。
        save_locked(cfg, me)?;
        cfg.mark_synced();
    }
    for p in &done {
        let _ = fs::remove_file(p);
    }
    Ok(applied)
}

// ─────────────────────────────── 热载指纹 ───────────────────────────────

fn feed(h: &mut u64, v: u64) {
    *h ^= v;
    *h = h.wrapping_mul(0x0100_0000_01b3);
}

fn feed_path(h: &mut u64, p: &Path) {
    match fs::metadata(p) {
        Ok(md) => {
            let t = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0);
            feed(h, t);
            feed(h, md.len());
        }
        Err(_) => feed(h, 0),
    }
}

/// 配置 + 意图队列的「指纹」：绘制进程每拍比一次，变了就热载。
///
/// 正常模式覆盖 5 个段文件的 mtime/size 与 inbox 的最大 seq —— 壳改设置（含 25Hz 的玻璃拖动）
/// 和投意图都会让指纹变。回退模式（feature 或 `MC_LEGACY_CONFIG=1`）的真源是旧单文件
/// `config.toml`，指纹只看它；否则壳改主题/玻璃/设置后绘制进程永远看不到变化。
pub fn stamp() -> u64 {
    let dir = store_dir();
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    if legacy_mode() {
        feed_path(&mut h, &legacy_path());
        return h;
    }
    for sec in Section::ALL {
        feed_path(&mut h, &dir.join(sec.file()));
    }
    // 队列部分只扫 `inbox/`，不扫 `inbox/failed/`：`failed/` 里是「已作废」的意图，
    // 不会有谁再等它 —— 把它算进指纹只会为「多写了一份 .why」白触发一次热载。
    //
    // 为什么没做成「目录 mtime 缓存」（P0 阶段讨论过的「索引化」方向）：
    // ①Windows 上目录时间戳是延迟写回的，新建/删除条目后**当场**读 `modified()` 常常
    //   还是旧值（实测直接读回 0 条 → 新意图永远看不见），不能当失效信号；
    // ②实测成本：一次扫描空目录 ~24µs、100 条 ~59µs，5 个段文件的 metadata ~38µs，
    //   40Hz 合计 0.35% 单核 —— 不值得为此引入一个新的「漏拍」风险。
    // 真要让这条开销消失，是 P3 的命名管道（事件驱动，不再轮询目录）。
    feed(&mut h, scan_max_seq(&inbox_dir(&dir)));
    h
}

// ─────────────────────────────── 测试 ───────────────────────────────

/// 测试用：串行化所有会碰配置目录的用例（`MC_CONFIG_DIR` 是进程级环境变量）。
#[cfg(test)]
pub(crate) static FS_LOCK: Mutex<()> = Mutex::new(());

/// 这些单测验证五段文件/inbox 协议，只适用于正常分段模式；回退模式的单文件读写与
/// 指纹由 `tests/legacy_config_hot_reload.rs`（运行期）和 feature-only 集成文件单独覆盖。
#[cfg(all(test, not(feature = "legacy_config")))]
mod tests {
    use super::*;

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
            assert_eq!(cfg.settings.theme, old.settings.theme, "theme 是用户选择，拆分迁移原样保留");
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
                cfg.settings.glass_blur = 77;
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
            assert_eq!(Config::load().settings.glass_blur, 77, "自己的段要立刻落盘");
            assert!(max_seq(dir, 0) > stamp_before, "别人的段应变成意图");
            // 绘制进程吃掉意图 → 两边的改动都在
            with_role(Role::Render, || {
                let mut cfg = Config::load();
                assert_eq!(cfg.settings.glass_blur, 77, "绘制的 load 要看到壳的设置");
                assert_eq!(poll_inbox(&mut cfg).unwrap(), 2, "两条意图都要生效");
                assert!(cfg.dock.items.iter().any(|i| i.path == "C:\\n.exe"));
            });
            let fin = load();
            assert!(!fin.cards[0].enabled);
            assert!(fin.dock.items.iter().any(|i| i.path == "C:\\n.exe"));
            assert_eq!(fin.settings.glass_blur, 77);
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
                println!("scan_max_seq {n:>4} 条：{per:>8.2} ns/次 = {:.2} µs（acc {acc}）", per / 1000.0);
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
                cfg.settings.glass_blur = 51;
                cfg.save().unwrap();
                let mut cfg = Config::load();
                assert_eq!(poll_inbox(&mut cfg).unwrap(), 0, "绘制不该吃设置意图");
            });
            with_role(Role::Shell, || {
                let mut cfg = Config::load();
                assert_eq!(poll_inbox(&mut cfg).unwrap(), 1);
                assert_eq!(cfg.settings.glass_blur, 51);
            });
            assert_eq!(load().settings.glass_blur, 51, "壳落盘后是真值");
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
                cfg.settings.glass_blur = 42;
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
                assert!(ensure_migrated().unwrap(), "有空 id 时 ensure_migrated 应补 id");
            });
            let ids: Vec<String> = load().dock.items.iter().map(|i| i.id.clone()).collect();
            assert!(ids.iter().all(|i| !i.is_empty()), "补完不该再有空 id：{ids:?}");
            let mut uniq = std::collections::HashSet::new();
            assert!(ids.iter().all(|i| uniq.insert(i.clone())), "id 必须互不相同：{ids:?}");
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
}
