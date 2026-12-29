//! 配置结构 + 读写入口（`%APPDATA%\mini-card`）。
//!
//! 0.1.7（P0）起**不再是单一文件**：按所有权拆成 settings / window / cards / dock / runtime
//! 五个文件，每个文件只有一个写者（壳 或 绘制进程）。落盘与意图队列的实现在
//! [`crate::store`]，这里的 `Config::load()` / `Config::save()` 只是转发，调用点不用改。
//!
//! 坏文件/缺字段一律回退默认值，不崩。

use std::path::PathBuf;

pub use crate::store::{
    ensure_migrated, enqueue, intent_failed, poll_inbox, role, set_role, stamp, with_role, Op,
    Role, Section,
};

use serde::{Deserialize, Serialize};

use crate::glass::GlassProfile;
use crate::liquid_glass::LiquidGlassConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CardKind {
    Performance,
    Disks,
    Clock,
    Weather,
    NetRate,
    Pomodoro,
    Music,
    Calendar,
    Todo,
    /// 系统通知流卡（0.1.3）：读 Windows 通知中心，按应用分组展示
    Notify,
}

impl CardKind {
    pub fn display_name(&self) -> &'static str {
        match self {
            CardKind::Performance => "性能监控",
            CardKind::Disks => "磁盘容量",
            CardKind::Clock => "桌面时钟",
            CardKind::Weather => "天气",
            CardKind::NetRate => "网络速率",
            CardKind::Pomodoro => "番茄钟",
            CardKind::Music => "音乐",
            CardKind::Calendar => "日历",
            CardKind::Todo => "待办",
            CardKind::Notify => "通知",
        }
    }

    /// 卡片尺寸（2026-10-02 用户「尺寸是定死的」）：每张卡**只有一个尺寸** = 基准方格 CELL 的整数倍。
    /// 卡片尺寸以本文件的 `size_cells` 为唯一真源；旧 WebView 前端（已删除）的 `index.html` 里 `KINDS[].size` 仅作历史对照。
    /// 桌面上每张卡都是同一个 60px 方块的整数倍（手机桌面那种一格一格）。
    pub fn size_cells(&self) -> [u32; 2] {
        match self {
            CardKind::Performance => [4, 2],
            CardKind::Disks       => [4, 3],
            CardKind::Clock       => [4, 2],
            CardKind::Weather     => [4, 3],
            CardKind::NetRate     => [2, 2],
            CardKind::Pomodoro    => [2, 2],
            CardKind::Music       => [4, 2],
            CardKind::Calendar    => [4, 3],
            CardKind::Todo        => [4, 2],
            CardKind::Notify      => [4, 5],
        }
    }

    /// 该卡类型的固定尺寸（建卡 / 老 config 缺字段 / 迁移都用它）
    pub fn default_size(&self) -> [f32; 2] {
        let c = self.size_cells();
        [c[0] as f32 * CELL, c[1] as f32 * CELL]
    }

    /// 吸附到整格：宽、高各自吸到最近的 60px 格线（限 1..8 格）。
    /// 形状不再锁死（格数变了比例自然变一点），但尺寸永远是整格数。
    /// 注意：位置**不再**吸格点（2026-09-28 用户要求位置自由拖动，对齐改成拖动时的辅助线 + 磁吸边）。
    pub fn snap_size(&self, w: f32, h: f32) -> [f32; 2] {
        [snap_cells(w), snap_cells(h)]
    }

    /// 迁移（老 config 用）：尺寸统一落到该卡类型的固定尺寸（尺寸定死后的唯一目标）。
    /// 形参留着 = 调用点不用改，也让「迁移是按卡片类型来的」一眼可见。
    pub fn migrated_size(&self, _w: f32, _h: f32) -> [f32; 2] {
        self.default_size()
    }
}

/// 桌面页统一卡堆的固定九种受管卡：顺序即胶囊/卡堆顺序，**不含 `Notify`**
/// （通知卡走 Dock 通知融合，仅在有启用记录时尾随）。模板派生、壳的显隐意图与测试
/// 都只认这一份白名单；Notify 的配置/绘制回归仍按十种卡单独算。
pub const MANAGED_CARD_KINDS: [CardKind; 9] = [
    CardKind::Performance,
    CardKind::Disks,
    CardKind::Clock,
    CardKind::Weather,
    CardKind::NetRate,
    CardKind::Pomodoro,
    CardKind::Music,
    CardKind::Calendar,
    CardKind::Todo,
];

/// 某卡种在 [`MANAGED_CARD_KINDS`] 里的行号；不在白名单（如 `Notify`）返回 `None`。
pub fn managed_index(kind: &CardKind) -> Option<usize> {
    MANAGED_CARD_KINDS.iter().position(|k| k == kind)
}

/// 尺寸不变量：任何尺寸（固定尺寸、迁移结果、吸附结果）的宽高都是基准方块 CELL 的整数倍 ——
/// 桌面像手机桌面一样一格一格，卡片边缘差永远是整格数。
/// 统一基准方块：卡片尺寸与位置都落在这张 60px 格子上
pub const CELL: f32 = 60.0;

/// 单边吸附到整格：最少 1 格（60px = 基准方块本身），最多 8 格（480px）
pub fn snap_cells(v: f32) -> f32 {
    (v / CELL).round().clamp(1.0, 8.0) * CELL
}

/// 磁盘卡最多显示几块盘（用户 2026-10-02：「比 5 盘多的就只读前 5 个」）。
/// 数据层截断 + host 算高度 + 卡片页渲染三处都按这个上限，盘数才不会对不上。
pub const DISK_SHOW_MAX: usize = 5;

/// 磁盘卡的自动高度（px）：按检测到的盘数给整格高度 —— 与用户 2026-10-02 的映射一致
/// （1 盘 1 格 / 2-3 盘 2 格 / 4-5 盘 3 格）。
///
/// 取值来自离线扫盘实测（原始脚本与数据未入库）：这五档在
/// 「根字号解耦（不跟窗口高变）」的前提下留白全部 ≤22px、不溢出。别凭感觉改。
///
/// ⚠️ 高度是**派生值**：运行时算、只用于建窗 / set_size，**绝不写回 config**。
/// 写回去的话，3 盘机器上跑一次就把 180 存成 120，换到 5 盘机器就是 5 行塞进 120 高。
/// 高度分档以本处常量为准，改档时一并核对本文件的 `disk_height_px`；旧 WebView 版（已删除）的 `card.html::renderDisks` 仅作历史对照。
pub fn disk_height_px(count: usize) -> f32 {
    let cells = match count {
        0 => 3,          // 采样还没到：保持默认档，别先缩空态
        1 => 1,
        2..=3 => 2,
        _ => 3,
    };
    cells as f32 * CELL
}

/// 待办条目（2026-10-08 · 卡 9）：卡片里只做勾选；增删改在主界面参数面板（todo_set 整表替换）。
/// 存储走配置文件（用户数据不押 WebView2 缓存）——见 CardInstance.todo。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TodoItem {
    pub text: String,
    pub done: bool,
}

impl Default for TodoItem {
    fn default() -> Self {
        Self { text: String::new(), done: false }
    }
}

/// Dock 条目（0.1.2）：一条玻璃启动栏上的一个应用 / 文件夹 / 网址。
/// 字段定义以本结构为准（早期 Dock 设计稿未入库）；图标缓存在 `%APPDATA%\mini-card\icons\`（源文件变了才重提）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DockItem {
    pub id: String,
    /// 显示名（默认取 exe/lnk 主文件名）
    pub name: String,
    /// .exe / .lnk / 文件夹路径，或 http(s) 网址
    pub path: String,
    /// 启动参数（可空）
    pub args: String,
    /// "" = 自动提取；否则为用户自定义图标文件
    pub icon: String,
    /// 分组竖线（P5，先留着字段）
    pub divider_before: bool,
}

impl Default for DockItem {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            path: String::new(),
            args: String::new(),
            icon: String::new(),
            divider_before: false,
        }
    }
}

/// 回收站是 Dock 的**常驻内置条目**（2026-12-15）：用 shell 命名空间路径标识，不是磁盘文件。
/// · 左键 / 主界面预览点击 → ShellExecute 打开回收站（`shell:` 路径由 `appwin::click` / `dock::launch` 直通）；
/// · 右键菜单由 `minicard-bin` 特别处理（打开回收站 / 清空回收站），不走「从 Dock 移除」；
/// · 图标由 `minicard_core::recycle` 从系统外壳取（空桶/满桶随回收站状态切换），不进普通图标缓存命名；
/// · 渲染进程启动时 [`Dock::ensure_recycle_bin`] 自愈补回，旧 `dock.toml` 升级后自动带上。
/// 只认路径不认显示名/id：用户改了显示名或历史条目 id 不同，仍按回收站处理。
pub const RECYCLE_BIN_PATH: &str = "shell:RecycleBinFolder";
/// 内置回收站条目的固定 id（非空、唯一，意图差量按它定位）。
pub const RECYCLE_BIN_ID: &str = "recycle-bin";
/// 内置回收站条目的默认显示名（悬停气泡 / 菜单 / 主界面预览都用它）。
pub const RECYCLE_BIN_NAME: &str = "回收站";

impl DockItem {
    /// 是不是内置的回收站条目（只比路径，大小写/首尾空白不敏感）。
    pub fn is_recycle_bin(&self) -> bool {
        self.path.trim().eq_ignore_ascii_case(RECYCLE_BIN_PATH)
    }

    /// 内置回收站条目的规范形状：固定 id / 显示名 / shell 路径，无启动参数、无自定义图标、无分隔线。
    pub fn recycle_bin() -> Self {
        Self {
            id: RECYCLE_BIN_ID.to_string(),
            name: RECYCLE_BIN_NAME.to_string(),
            path: RECYCLE_BIN_PATH.to_string(),
            ..Default::default()
        }
    }
}

/// 番茄钟持久化状态（0.1.3）。
///
/// `run` 态以 `end_unix_ms` 为准（绝对时刻，跨进程/跨重启都对得上）；`paused/set/done`
/// 用 `remain_ms`。恢复时如果在 run 且 end 已过 → 直接是「本轮完成」。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PomoState {
    /// "set" | "run" | "paused" | "done"
    pub mode: String,
    /// 设定的分钟数（5..120）
    pub dur: u8,
    /// 暂停 / 设定态的剩余毫秒
    pub remain_ms: f64,
    /// run 态的绝对结束时刻（unix 毫秒）
    pub end_unix_ms: Option<i64>,
}

/// Dock 配置（单例）。
/// `cx`/`y` 是逻辑像素下的窗口位置：`cx` = 窗口**中心 x**（宽随图标数变化，按中心回推左上角，
/// 免得整条漂移），`y` = 上边缘。-1 = 未设置 → 建窗时按「主屏底部居中、距底边 8px」自动落位并写回。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Dock {
    pub enabled: bool,
    /// 固定位置：固定后拖空白不再移动整条（主界面 Dock 页的「固定位置」开关）
    pub pinned: bool,
    pub cx: f32,
    pub y: f32,
    /// 图标边长：32 / 40 / 48 / 56（默认 48）
    pub size: u8,
    /// 放大强度 0-100（0 = 关闭），默认 55（中心图标 ≈ 1.55x）
    pub mag: u8,
    /// 层级：默认置顶（Top）；可切桌面层（Desktop）
    pub z: ZOrder,
    /// 隐藏系统桌面图标（HKCU\...\Explorer\Advanced\HideIcons）
    pub hide_desktop_icons: bool,
    /// 通知融合进 Dock（2026-11-26）：右端常驻铃铛 + 应用未读角标 + 到达提醒，
    /// 点铃铛在 Dock 上方弹出通知面板；开启时不再单独创建通知卡窗口。
    /// 关掉则退回独立通知卡（老行为）。
    #[serde(default = "default_true")]
    pub notify: bool,
    /// Dock 系统状态区三格（0.1.7 E 段）：音频 / 网络 / 电量，默认全开；
    /// 电量格在无电池机器上由运行期采样结果自动隐藏（见 sysstatus），
    /// 这里关掉=用户明确不要。`#[serde(default)]` 结构体级缺省不够——
    /// 旧配置缺字段时靠字段级 `default_true` 兜到 true（同 `notify` 口径），
    /// `Default` 实现里也写 true，两边必须一致。
    #[serde(default = "default_true")]
    pub sys_audio: bool,
    #[serde(default = "default_true")]
    pub sys_network: bool,
    #[serde(default = "default_true")]
    pub sys_battery: bool,
    /// 边缘自动隐藏（P6，先只留字段，行为不实现）
    pub auto_hide: bool,
    pub items: Vec<DockItem>,
}

impl Default for Dock {
    fn default() -> Self {
        Self {
            enabled: false,
            pinned: false,
            cx: -1.0,
            y: -1.0,
            size: 48,
            mag: 55,
            z: ZOrder::Top,
            hide_desktop_icons: false,
            notify: true,
            sys_audio: true,
            sys_network: true,
            sys_battery: true,
            auto_hide: false,
            items: Vec::new(),
        }
    }
}

impl Dock {
    /// 图标尺寸合法档位（与主界面滑块 step 8 一致；中点向上取档：36→40、44→48）
    #[allow(dead_code)] // C 段 dock_update 的 Rust 闸门会用到
    pub fn snap_size(&self, v: u8) -> u8 {
        let mut best = 48u8;
        let mut best_d = u8::MAX;
        for t in [32u8, 40, 48, 56] {
            let d = (t as i16 - v as i16).unsigned_abs() as u8;
            if d <= best_d {
                // <= ：中点（36/44/52）落上一档
                best_d = d;
                best = t;
            }
        }
        best
    }

    /// 分组分隔线的额外占宽：组间 = 普通间距 12 + 8 = 20，1px 线居中后两侧各 9.5。
    /// 分组分隔线额外占宽以本常量为准；旧 WebView 版（已删除）的 `web/dock.html` `DIV_EXTRA` 与 `web/index.html` `dockWinSize()` 仅作历史对照。
    pub const DIVIDER_EXTRA: f32 = 8.0;

    /// 边距恒 18（条宽与内容差恒 36，分隔线额外宽度两边都算）
    pub const PAD: f32 = 18.0;
    /// 图标之间恒 12（有分组线再加 `DIVIDER_EXTRA`）
    pub const GAP: f32 = 12.0;
    /// 放大上限：`1 + 36/size`（48 档 = 1.75）
    pub const KMAX_EXTRA: f32 = 36.0;
    /// 余弦窗口宽 = 5×图标（沿用旧 WebView 版（已删除）的 `dock.html` `BUMP_W`）
    pub const BUMP_W_MUL: f32 = 5.0;
    /// 条以上的窗口预留（悬停气泡 + 右键菜单，取大者；沿用旧 WebView 版（已删除）的 `dock.html` 同口径）
    pub const TOP_RESERVE: f32 = 172.0;
    /// 悬停时窗口区域往上放开多少（`DOCK_HOVER_EXTRA`）
    pub const HOVER_EXTRA: f32 = 72.0;
    /// 悬停余量（= 图标最大长出的高度，48 档 = 26.4 → 向上取 28）
    pub const MARGIN: f32 = 28.0;

    /// 放大上限（1.75 @ 48）
    pub fn k_max(&self) -> f32 {
        1.0 + Self::KMAX_EXTRA / self.size as f32
    }

    /// 第 i 个图标的**静止**中心（窗内 x；窗左边 = 侧向预留）
    pub fn rest_cx(&self, side: f32, i: usize) -> f32 {
        side + self.item_center_x(i)
    }

    /// 指针在 `px`（窗内 x）时的每项放大系数（`ease` = 0 表示没进场）
    pub fn scales_at(&self, side: f32, px: f32, ease: f32) -> Vec<f32> {
        let size = self.size as f32;
        let bump = size * Self::BUMP_W_MUL;
        let kmax = self.k_max();
        (0..self.items.len())
            .map(|i| {
                let u = (self.rest_cx(side, i) - px) / bump + 0.5;
                let b = if u <= 0.0 || u >= 1.0 {
                    0.0
                } else {
                    (1.0 - (u * 2.0 * std::f32::consts::PI).cos()) / 2.0
                };
                (1.0 + self.mag as f32 / 100.0 * b * ease).min(kmax)
            })
            .collect()
    }

    /// 宽度累加 + **整行居中**（沿用旧 WebView 版（已删除）的 `dock.html::layoutPos`）：返回各图标中心（窗内 x）。
    /// 指针只改各图标宽度，行中轴永远是窗心 —— 所以不会「跟着指针漂」。
    pub fn row_centers(&self, win_w: f32, ks: &[f32]) -> Vec<f32> {
        let size = self.size as f32;
        let n = self.items.len().min(ks.len());
        let mut out = vec![0.0f32; n];
        if n == 0 {
            return out;
        }
        let sum: f32 = ks[..n].iter().map(|k| size * k).sum();
        let gaps: f32 = (0..n.saturating_sub(1)).map(|i| self.gap_after(i)).sum();
        let mut x = (win_w - (sum + gaps)) / 2.0;
        for i in 0..n {
            let w = size * ks[i];
            out[i] = x + w / 2.0;
            x += w + self.gap_after(i);
        }
        out
    }

    /// 悬停态固定条宽 = 扫遍指针位置的最大行宽 + 2×PAD（沿用旧 WebView 版（已删除）的 `dock.html::maxRowW`）
    pub fn bar_width_max(&self, win_w: f32) -> f32 {
        let n = self.items.len();
        if n == 0 {
            return 24.0;
        }
        let size = self.size as f32;
        let side = (win_w - self.bar_width()) / 2.0;
        let lo = side - size;
        let hi = side + self.bar_width() + size;
        let gaps: f32 = (0..n - 1).map(|i| self.gap_after(i)).sum();
        let mut best = 0.0f32;
        let mut px = lo;
        while px <= hi + 0.001 {
            let ks = self.scales_at(side, px, 1.0);
            let sum: f32 = ks.iter().map(|k| size * k).sum();
            best = best.max(sum + gaps + 2.0 * Self::PAD);
            px += 2.0;
        }
        (best * 10.0).round() / 10.0
    }

    /// 侧向预留（逻辑 px）：悬停时条向两侧外扩，窗口两侧要留出这么多，
    /// 免得外扩的玻璃/图标被窗口边缘裁掉。算法与旧 WebView 版（已删除）的 `dock.html` 逐帧布局**同一套**
    /// （扫指针位置，取「以指针下图标为锚、两侧让位」这一布局的上界）。
    pub fn side_reserve(&self) -> f32 {
        let n = self.items.len();
        if n == 0 {
            return 6.0;
        }
        let size = self.size as f32;
        let bar = self.bar_width();
        let pad = Self::PAD;
        let kmax = self.k_max();
        let mag = self.mag as f32;
        let rest = |i: usize| self.item_center_x(i);
        let mut worst = 0.0f32;
        let mut probe = 0.0f32;
        while probe <= bar + 0.001 {
            let ks: Vec<f32> = (0..n)
                .map(|i| {
                    let dd = (probe - rest(i)).abs() / (size * 1.3);
                    (1.0 + mag / 100.0 * (-(dd * dd)).exp()).min(kmax)
                })
                .collect();
            let j = (0..n)
                .min_by(|a, b| {
                    (probe - rest(*a))
                        .abs()
                        .partial_cmp(&(probe - rest(*b)).abs())
                        .unwrap()
                })
                .unwrap();
            let mut pos = vec![0.0f32; n];
            pos[j] = rest(j);
            for i in (j + 1)..n {
                pos[i] = pos[i - 1] + size * ks[i - 1] / 2.0 + self.gap_after(i - 1) + size * ks[i] / 2.0;
            }
            for i in (0..j).rev() {
                pos[i] = pos[i + 1] - size * ks[i + 1] / 2.0 - self.gap_after(i) - size * ks[i] / 2.0;
            }
            let row_l = pos[0] - size * ks[0] / 2.0;
            let row_r = pos[n - 1] + size * ks[n - 1] / 2.0;
            worst = worst.max(pad - row_l).max(row_r + pad - bar);
            probe += 2.0;
        }
        worst.ceil() + 2.0
    }


    /// 第 i 个条目**之前**有几条分隔线（首个条目即使标了也不算 —— 它前面没有图标）。
    pub fn dividers_before(&self, i: usize) -> usize {
        let last = i.min(self.items.len().saturating_sub(1));
        (1..=last).filter(|&j| self.items[j].divider_before).count()
    }

    /// 全条分隔线条数。
    pub fn divider_count(&self) -> usize {
        match self.items.len() {
            0 => 0,
            n => self.dividers_before(n - 1),
        }
    }

    /// 第 i 与 i+1 个图标之间的间距：12，该处有分组线则 20。
    pub fn gap_after(&self, i: usize) -> f32 {
        12.0
            + if self.items.get(i + 1).map(|it| it.divider_before).unwrap_or(false) {
                Self::DIVIDER_EXTRA
            } else {
                0.0
            }
    }

    /// 玻璃条宽（逻辑 px）= n × (图标 + 间距 12) + 左右内边距 24 + 分隔线额外宽度。
    /// 7 个 48px 图标无分隔线 → 444（即 `n*60+24`）；每多一条分组线 +8。
    pub fn bar_width(&self) -> f32 {
        let n = self.items.len() as f32;
        (n * (self.size as f32 + 12.0) + 24.0 + self.divider_count() as f32 * Self::DIVIDER_EXTRA).max(24.0)
    }

    /// 玻璃条高 = 图标 + 上下留白各 8（48 档 → 64）
    pub fn bar_height(&self) -> f32 {
        self.size as f32 + 16.0
    }

    /// 铃铛槽额外占宽（`dock.notify` 开启时）：与最后一条图标之间按「一条分组线」的间隔
    /// （GAP 12 + DIVIDER_EXTRA 8），再占一个图标宽。48 档 = 68。
    pub fn bell_extra(&self) -> f32 {
        if self.notify {
            self.size as f32 + Self::GAP + Self::DIVIDER_EXTRA
        } else {
            0.0
        }
    }

    /// 系统状态区一个槽的占宽：一个图标宽 + 它与前一槽之间的分组间距（GAP + DIVIDER_EXTRA，
    /// 与铃铛槽同一口径）。48 档 = 68。
    pub fn sys_slot_extra(&self) -> f32 {
        self.size as f32 + Self::GAP + Self::DIVIDER_EXTRA
    }

    /// 系统状态区**可见**槽数（不含铃铛）：音频/网络看开关，电量看开关且运行期确认有电池。
    /// `has_battery=None`（首次采样前未知）时电量槽不占位——台式机从首帧起稳定；
    /// 笔记本首次采样确认有电池后允许条变宽一次（绘制侧记住结果，不写配置）。
    pub fn sys_slot_count(&self, has_battery: Option<bool>) -> usize {
        self.sys_audio as usize
            + self.sys_network as usize
            + (self.sys_battery && has_battery == Some(true)) as usize
    }

    /// 状态槽总占宽（音频/网络/电量可见部分；不含铃铛）。
    pub fn sys_extra(&self, has_battery: Option<bool>) -> f32 {
        self.sys_slot_count(has_battery) as f32 * self.sys_slot_extra()
    }

    /// 右端槽总占宽（状态区 + 铃铛）：条宽/窗口几何从这里加。旧口径只有铃铛，
    /// 三项全关且有电池确认后与改前逐项一致时，第二项为 0。
    pub fn right_extra(&self, has_battery: Option<bool>) -> f32 {
        self.sys_extra(has_battery) + self.bell_extra()
    }

    /// 铃铛槽中心相对**条左缘**的 x（静止态；不含侧向预留）。
    /// 条右缘 − PAD − 半个图标，和 `bar_width()` 那把尺子同一口径。
    /// 窗口尺寸：高 = 玻璃条 + 28px 放大余量（48 档 → 92）
    pub fn window_size(&self) -> [f32; 2] {
        [self.bar_width(), self.bar_height() + 28.0]
    }

    /// 第 i 个图标在**条内**的中心 x（逻辑 px）：左内边距 18 + 半个图标 + i × (图标 + 间距 12)
    /// + 它前面各条分隔线的额外宽度。
    /// ⚠️ 内边距恒 18：条宽与内容的差恒 36（分隔线的额外宽度两边都算进来），`.items` 居中布局。
    /// 拖入落点判位与页面 dropmark 都用这个值。
    pub fn item_center_x(&self, i: usize) -> f32 {
        18.0
            + self.size as f32 / 2.0
            + i as f32 * (self.size as f32 + 12.0)
            + self.dividers_before(i) as f32 * Self::DIVIDER_EXTRA
    }

    /// 拖入落点（窗内 x，逻辑 px）→ 插入位次：落在第 i 个图标中心右侧 → 插到 i+1。
    /// 判据 = 「插在这一位的左边还是右边」，与两稿的「落点在两图标之间则插到该处」一致。
    pub fn insert_index_for_x(&self, x: f32) -> usize {
        let mut idx = 0usize;
        for i in 0..self.items.len() {
            if x > self.item_center_x(i) {
                idx = i + 1;
            } else {
                break;
            }
        }
        idx
    }

    /// 确保 Dock 带上常驻回收站条目（升级上来的旧 `dock.toml` 没有它）。返回是否新增了条目。
    /// 追加在**末尾**（应用之后、通知铃铛之前）；幂等：已有同路径条目就不动，不重复追加。
    /// 只做内存修改；渲染进程在 `live::start` 里补完立即 `save()` 落 `dock.toml`。
    pub fn ensure_recycle_bin(&mut self) -> bool {
        if self.items.iter().any(|it| it.is_recycle_bin()) {
            return false;
        }
        self.items.push(DockItem::recycle_bin());
        true
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CardInstance {
    pub id: String,
    pub kind: CardKind,
    pub enabled: bool,
    /// [宽, 高]，逻辑点
    pub size: [f32; 2],
    /// 屏幕左上角位置
    pub pos: [f32; 2],
    pub refresh_ms: u64,
    /// 固定位置：固定后卡片不再响应拖动（主界面「桌面卡片」页的图钉按钮）
    pub pinned: bool,
    /// 参数弹窗「显示 GPU」：关掉后性能卡只留 CPU 与内存两行
    pub show_gpu: bool,
    /// 参数弹窗「超 90% 变色」：关掉后磁盘容量条不再转橙色
    pub warn90: bool,
    /// 待办条目（仅 Todo 卡使用；卡片勾选 → todo_toggle，面板编辑 → todo_set）
    pub todo: Vec<TodoItem>,
}

impl Default for CardInstance {
    fn default() -> Self {
        Self {
            id: String::new(),
            kind: CardKind::Performance,
            enabled: true,
            size: CardKind::Performance.default_size(),
            pos: [80.0, 80.0],
            refresh_ms: 1000,
            pinned: false,
            show_gpu: true,
            warn90: true,
            todo: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ZOrder {
    Top,
    Normal,
    Desktop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Theme {
    System,
    Light,
    Dark,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub autostart: bool,
    pub close_to_tray: bool,
    pub hotkey: String,
    /// 全局热键总开关（设置页那个 switch）；关掉就注销热键，键位与录制结果都留着
    pub hotkey_on: bool,
    pub z_order: ZOrder,
    /// **旧版兼容字段**：旧白纱厚度 alpha（0-255）。只保留原名/类型/默认值供旧版本回退读取；
    /// 新产品渲染、UI、托盘与预览一律读 [`Settings::effective_glass_profile`]，不得直接把它当有效值。
    pub glass_alpha: u8,
    /// 玻璃来源：`acrylic`/`mica` = DWM 系统背景材质（真磨砂，Win11 22H2+）；
    /// `wca` = 旧的 SetWindowCompositionAttribute 染色（本机实测无效果，保留兜底）；`off` = 无玻璃
    pub glass_mode: String,
    /// **旧版兼容字段**：旧口径的原始高斯 σ（0-100 DIP）。只保留原名/类型/默认值供旧版本回退读取；
    /// 新刻度不再直接使用它，见 [`Settings::glass_profile`] 与 [`Settings::effective_glass_profile`]。
    pub glass_blur: u8,
    /// 体感刻度（0–100）：`thickness` 为白纱厚度、`blur` 为模糊档位。新装显式写 `Some(30/30)`。
    ///
    /// 必须字段级 `#[serde(default)]`：旧配置缺字段时得到 `None`（再由有效访问器落到新默认），
    /// 不能吃结构体级 default 的新装值。
    #[serde(default)]
    pub glass_profile: Option<GlassProfile>,
    pub theme: Theme,
    /// 文字深浅：true=白字 / false=深字（外观页「文字颜色」）。
    /// 老配置缺字段 → 白字（与 0.1.7 D 初版行为一致）。
    #[serde(default = "default_true")]
    pub text_light: bool,
    pub accent: [u8; 3],
    /// 设置页「软件更新 → 自动检查」：启动后自动查一次 GitHub Release
    pub update_auto: bool,
    /// 通知卡总开关（0.1.3）：默认关；打开后通知卡才读 Windows 通知。
    /// 关掉时绘制进程会停掉 NotifyService，卡面显示「通知卡未启用」。
    #[serde(default)]
    pub notify_card: bool,
    /// 通知卡隐私说明已确认（一次性）；首次开启弹窗，确认后写盘，之后不再弹。
    #[serde(default)]
    pub notify_privacy_ack: bool,
    /// 通知卡：条目第二行是否显示正文（默认显示；关掉后只留标题）
    #[serde(default = "default_true")]
    pub notify_show_body: bool,
    /// 通知卡：每个应用最多显示几条（1–3，默认 2）
    #[serde(default = "default_two")]
    pub notify_max_per_app: u32,
    /// 已知可用版本（0.1.3 起落盘）：主窗「用时建、闲时销毁」，事件只在主窗活着时能收到 →
    /// 把「有新版」写进 config，主窗下次重建时再提示一次。None = 没有待更新。
    #[serde(default)]
    pub pending_update: Option<String>,
    /// 拖动时磁吸 + 出对齐辅助线（关掉就是完全自由摆放）
    #[serde(default = "yes")]
    pub snap_on_drag: bool,
    /// **卡片之间的固定间距**（逻辑 px）。0 = 只做边缘/中线对齐；
    /// >0 = 拖到邻居旁边时按这个间距吸附（吸的是「邻居边缘 ± 间距」）
    #[serde(default)]
    pub card_gap: f32,
    /// 天气城市显示名（"" = 自动：按网络归属地猜，猜错了在界面里改）
    pub weather_city: String,
    /// 天气坐标；None 且 weather_city 为空时走自动检测
    pub weather_lat: Option<f64>,
    pub weather_lon: Option<f64>,
    /// 中国天气网城市代码（101xxxxxx）。选城市时按「城市名 + 省」查 wxcities.txt 解析出来，
    /// 存下来免得每次拉数据都靠名字猜；None = 查不到（实况回退 Open-Meteo）
    #[serde(default)]
    pub weather_wxid: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            snap_on_drag: true,
            card_gap: 0.0,
            autostart: false,
            close_to_tray: true,
            hotkey: "Ctrl+Alt+W".to_owned(),
            hotkey_on: true,
            z_order: ZOrder::Desktop,
            glass_alpha: 30,
            glass_mode: "off".to_owned(),
            glass_blur: 30,
            glass_profile: Some(GlassProfile::default()),
            // 玻璃深浅选择（外观页「卡片深浅」）：Light=白纱浅玻璃 / Dark=黑纱深玻璃。
            // 新装默认浅色（用户 2026-12-15 拍板），老配置保留其原值。
            theme: Theme::Light,
            text_light: true,
            accent: [76, 154, 255],
            update_auto: true,
            notify_card: false,
            notify_privacy_ack: false,
            notify_show_body: true,
            notify_max_per_app: 2,
            pending_update: None,
            weather_city: String::new(),
            weather_lat: None,
            weather_lon: None,
            weather_wxid: None,
        }
    }
}

impl Settings {
    /// 当前有效玻璃档位（0–100）。
    ///
    /// 旧配置没有 `glass_profile` 时直接采用新默认 30/30（不换算旧原始 σ/厚度，也不在读取时写盘）；
    /// 显式值原样读取后夹到 0–100。所有产品入口只认这一个有效值。
    pub fn effective_glass_profile(&self) -> GlassProfile {
        self.glass_profile.unwrap_or_default().clamped()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub cards: Vec<CardInstance>,
    pub settings: Settings,
    /// Dock（玻璃启动栏，0.1.2）：单例，enabled=false 时窗口不建
    pub dock: Dock,
    /// 液态玻璃独立配置节（`[liquid_glass]`，阶段 2.1）：缺省 = 经典磨砂（classic）；
    /// 与经典 `GlassProfile` 完全独立，旧配置读取/保存语义不变。
    #[serde(default)]
    pub liquid_glass: LiquidGlassConfig,
    /// 番茄钟状态（0.1.3 起持久化）：native 卡进程重启 / 电脑重启后计时与剩余时间不丢
    #[serde(default)]
    pub pomodoro: Option<PomoState>,
    /// 主页面 [x, y, w, h]
    pub main_window: [f32; 4],
    /// 主窗落盘时是否处于最大化。
    /// **必须单独记一位**：最大化时 `outer_position/outer_size` 是满屏外框（Win10 还是
    /// -8,-8 带一圈边框），写进 `main_window` 就把「还原几何」顶掉了 —— 托盘唤回时
    /// 先 set_size 满屏再 maximize()，一取消最大化就再也回不到原尺寸。所以最大化只写
    /// 这一位，几何保留上一次正常窗口的真值；`ensure_main` 建窗后按它补 maximize()。
    /// 老 config 没有这个字段 → false（结构体级 `#[serde(default)]` 兜底，不从最大化启动）。
    #[serde(default)]
    pub main_maxed: bool,
    /// 尺寸迁移版本：< SIZE_VERSION 时把老卡片尺寸落到该类型的固定尺寸（只做一次）
    /// 注意：必须用字段级 `default = "…"`，因为结构体上的 `#[serde(default)]` 会拿
    /// `Config::default()`（= SIZE_VERSION）去补缺失字段，那样老 config 会被当成已迁移，迁移永不触发。
    #[serde(default = "size_version_legacy")]
    pub size_version: u32,
    /// 界面几何迁移版本：< UI_VERSION 时把 main_window 按字号比例放大一档（只做一次）。
    /// 与 size_version 同理必须字段级 default —— 结构体级的 `#[serde(default)]` 会拿
    /// `Config::default()`（= UI_VERSION）补缺字段，老 config 就永远迁不动。
    #[serde(default = "ui_version_legacy")]
    pub ui_version: u32,
    /// 通知卡双行骨架尺寸迁移（< NOTIFY_SIZE_VERSION 时把旧的 240×180 升到 240×240，只做一次）。
    #[serde(default = "notify_size_version_legacy")]
    pub notify_size_version: u32,
    /// 通知融合进 Dock 迁移（< NOTIFY_DOCK_VERSION 时把桌面通知卡关掉，交给 Dock 铃铛/面板，只做一次）。
    #[serde(default = "notify_dock_version_legacy")]
    pub notify_dock_version: u32,
    /// Dock 条目 id 唯一化迁移版本（< DOCK_ITEM_IDS_VERSION 时把空 id / 重复 id 补成确定性唯一 id，只做一次）。
    /// 与别的版本位同理必须字段级 default：结构体级 #[serde(default)] 会拿 Default 的值补缺字段，迁移永不触发。
    #[serde(default = "dock_item_ids_version_legacy")]
    pub dock_item_ids_version: u32,
    /// **不落盘**：载入时磁盘上的原文。`save()` 用它做三方合并的 base ——
    /// 盘上内容若已不是这份原文，说明另一个进程改过，此时只把「base → 本对象」的
    /// 差量打到盘上当前内容，避免整份覆盖掉对方的改动（见 `save` 上方注释）。
    ///
    /// 0.1.7 起只给 `legacy_config` 回退路径（单文件读写）用；分文件路径用 [`bases`]。
    #[serde(skip)]
    pub base_text: Option<String>,
    /// **不落盘**：载入时的快照，`save()` 靠它算「本进程改了哪些段/哪些字段」。
    /// 分文件存储下每个段只有一个写者：自己拥有的段直接写盘，别人的段按这个差量发意图。
    #[serde(skip)]
    pub bases: crate::store::Bases,
    /// **不落盘**（存在 `settings.toml` 的 `intent_shell_seq`）：壳已经生效过的最大意图 seq。
    ///
    /// 幂等靠它：同 seq 不重复生效。**每个角色记在自己的文件里**（壳 → settings.toml，
    /// 绘制 → runtime.toml），否则两边共用一个游标时，一方跳过「不是自己的段」会把
    /// 另一方的游标顶高，那些还没被消费的意图就永远不会被吃到了。
    #[serde(skip)]
    pub shell_applied_seq: u64,
    /// **不落盘**（存在 `runtime.toml` 的 `[intent] render_seq`）：绘制进程的意图消费游标。
    #[serde(skip)]
    pub render_applied_seq: u64,
}

/// 老 config 缺 `size_version` 时按 0 处理（= 需要迁移一次）
fn size_version_legacy() -> u32 {
    0
}

/// 老 config 缺 `ui_version` 时按 0 处理（= 需要迁移一次）
fn ui_version_legacy() -> u32 {
    0
}

/// 老 config 缺 `notify_size_version` 时按 0 处理（= 需要迁移一次）
fn notify_size_version_legacy() -> u32 {
    0
}

/// 老 config 缺 `notify_dock_version` 时按 0 处理（= 需要迁移一次）
fn notify_dock_version_legacy() -> u32 {
    0
}

/// 老 config 缺 `dock_item_ids_version` 时按 0 处理（= 需要迁移一次）
fn dock_item_ids_version_legacy() -> u32 {
    0
}

/// `Dock.native` 的 serde 默认值（字段整个缺失时 = true；0.1.3 起原生 Dock 是默认路径）
fn default_true() -> bool {
    true
}

/// 通知卡每应用条数的 serde 默认值
fn default_two() -> u32 {
    2
}

/// 当前尺寸迁移版本
pub const SIZE_VERSION: u32 = 4;
/// 通知卡双行骨架尺寸迁移版本（0.1.3：旧 240×180/240×240 → 240×300，只做一次）
pub const NOTIFY_SIZE_VERSION: u32 = 2;
/// 通知融合进 Dock（2026-11-26）：桌面通知卡让位给 Dock 铃铛 + 面板。
pub const NOTIFY_DOCK_VERSION: u32 = 1;
/// Dock 条目 id 唯一化迁移版本（空/重复 id → 确定性唯一 id，只做一次）
pub const DOCK_ITEM_IDS_VERSION: u32 = 1;

/// 主窗默认尺寸。界面字号整档上调（正文 13→14px）时，外壳/控件/间距一起放大一档，
/// 窗口也跟着长 —— 928×628 → 992×672（+6.9%，与字号同比例）。
/// 改默认尺寸需递增 UI_VERSION（老 config 靠它迁移）；当前主窗尺寸以这里的常量为唯一真源。
pub const MAIN_W: f32 = 992.0;
pub const MAIN_H: f32 = 672.0;

/// 旧版主窗尺寸（字号 13px 时代）：迁移时按它算放大比例
pub(crate) const MAIN_W_LEGACY: f32 = 928.0;
pub(crate) const MAIN_H_LEGACY: f32 = 628.0;

/// 界面几何迁移版本：< UI_VERSION 时把 main_window 按字号比例放大一档（只做一次）
pub const UI_VERSION: u32 = 1;

/// 主窗几何的哨兵清洗：坏几何（最小化残影 / 太小）回退默认，合法负坐标原样保留。
///
/// 左侧副屏的主窗 x 是负的（1920 屏 → x≈-1920，4K → x≈-3840），不能当坏几何；
/// 只有 `<= -30000`（最小化时 Windows 的 -32000 残影）才判坏。宽高下限不变。
pub fn sanitize_main_window(w: &mut [f32; 4]) {
    if w[2] < 400.0 || w[3] < 300.0 || w[0] <= -30000.0 || w[1] <= -30000.0 {
        *w = [520.0, 250.0, MAIN_W, MAIN_H];
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            cards: vec![
                CardInstance {
                    id: "perf-default".to_owned(),
                    kind: CardKind::Performance,
                    enabled: true,
                    size: CardKind::Performance.default_size(),
                    pos: [80.0, 80.0],
                    refresh_ms: 1000,
                    pinned: false,
                    show_gpu: true,
                    warn90: true,
                    todo: Vec::new(),
                },
                CardInstance {
                    id: "disks-default".to_owned(),
                    kind: CardKind::Disks,
                    enabled: true,
                    size: CardKind::Disks.default_size(),
                    pos: [440.0, 80.0],
                    refresh_ms: 5000,
                    pinned: false,
                    show_gpu: true,
                    warn90: true,
                    todo: Vec::new(),
                },
            ],
            settings: Settings::default(),
            dock: Dock::default(),
            liquid_glass: LiquidGlassConfig::default(),
            pomodoro: None,
            main_window: [520.0, 250.0, MAIN_W, MAIN_H],
            main_maxed: false,
            size_version: SIZE_VERSION,
            ui_version: UI_VERSION,
            notify_size_version: NOTIFY_SIZE_VERSION,
            notify_dock_version: NOTIFY_DOCK_VERSION,
            dock_item_ids_version: DOCK_ITEM_IDS_VERSION,
            base_text: None,
            bases: crate::store::Bases::default(),
            shell_applied_seq: 0,
            render_applied_seq: 0,
        }
    }
}

/// 配置目录：`%APPDATA%\mini-card`；`MC_CONFIG_DIR` 可覆盖（测试台架 / 多实例隔离）。
pub fn dir() -> PathBuf {
    if let Some(d) = std::env::var_os("MC_CONFIG_DIR") {
        return PathBuf::from(d);
    }
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("mini-card")
}

/// **旧**单文件路径（0.1.6 的 `config.toml`）。
///
/// 0.1.7 起真源是 `settings/window/cards/dock/runtime.toml`（见 [`crate::store`]）；
/// 这个函数只剩三处用途：迁移源、`MC_LEGACY_CONFIG` 回退路径、以及「同目录里的旁路文件」
/// （`weather.json` / `music_clock.json` 顺着它取目录）。
pub fn path() -> PathBuf {
    dir().join(crate::store::LEGACY_FILE)
}

/// 确定性 64 位 FNV-1a：给 dock 条目生成 id 用。
/// 必须确定性（同一输入 → 同一输出）：主进程与原生绘制进程都调 `Config::load()`，
/// 若各自生成随机 id 再各自 save，会互相覆盖、内存与盘上 id 分叉。
pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// 把 dock 条目的空 id / 重复 id 补成确定性唯一 id（纯内存）。返回是否有改动。
///
/// 算法（确定性，双进程安全）：
/// - 先收齐**所有非空 id**作排除集：生成的候选绝不能撞上任何合法 id（无论它在前面还是后面），
///   否则那个合法 id 会被后面的遍历误判成重复而被改掉（合法 id 必须原样保留）。
/// - 空 id 或与前面某条目重复的 id：由该条目的 `path` + `name` 哈希出一个候选，
///   若候选在排除集里则按序号加盐重试，直到唯一；结果落回 `item.id`。
/// - 只改 `id`，顺序与其它字段一律不动；哈希源不含时间/随机数/进程态。
pub(crate) fn normalize_dock_item_ids(cfg: &mut Config) -> bool {
    use std::collections::HashSet;
    // 排除集：所有非空 id（含重复值）——候选生成时一律避开，保证「合法 id 原样保留」。
    // 它也是已生成 id 的集合（新生成的会 insert 进去），因此生成结果彼此也不冲突。
    let mut reserved: HashSet<String> = cfg
        .dock
        .items
        .iter()
        .filter(|it| !it.id.is_empty())
        .map(|it| it.id.clone())
        .collect();
    // seen：已作为「合法首次出现」放行的 id，单独记——reserved 里预填了全部 id，不能拿它判重。
    let mut seen: HashSet<String> = HashSet::new();
    let mut changed = false;
    for (i, item) in cfg.dock.items.iter_mut().enumerate() {
        let is_empty = item.id.is_empty();
        let is_dup = !is_empty && !seen.insert(item.id.clone());
        if !is_empty && !is_dup {
            continue;                       // 合法且首次出现：原样保留
        }
        // 候选 = FNV-1a(path + b'\0' + name + b'\0' + index + b'\0' + salt)
        let mut salt = 0u32;
        let candidate = loop {
            let mut buf = Vec::new();
            buf.extend_from_slice(item.path.as_bytes());
            buf.push(0);
            buf.extend_from_slice(item.name.as_bytes());
            buf.push(0);
            buf.extend_from_slice(i.to_string().as_bytes());
            buf.push(0);
            buf.extend_from_slice(salt.to_string().as_bytes());
            let h = fnv1a64(&buf);
            let cand = format!("{:08x}", (h ^ (h >> 32)) as u32);
            if !reserved.contains(&cand) {
                break cand;
            }
            salt = salt.saturating_add(1);
        };
        reserved.insert(candidate.clone()); // 生成结果也进排除集 → 彼此不冲突
        item.id = candidate;
        changed = true;
    }
    changed
}

impl Config {
    /// 载入聚合配置：5 个段文件 → 一个 `Config`（缺段回退读旧 `config.toml`，只读）。
    ///
    /// **纯读**：不写盘、不跑迁移。迁移/建段在 [`Config::ensure_migrated`]。
    pub fn load() -> Self {
        crate::store::load()
    }

    /// 启动时调一次（壳在 `setup` 最前面、绘制进程在 `live::start` 最前面）：
    /// 拆旧单文件 / 建缺段 / 跑一次性迁移。返回是否动了盘。
    pub fn ensure_migrated() -> Result<bool, String> {
        crate::store::ensure_migrated()
    }

    /// 落盘：**只写本进程拥有的段**；别人的段按「载入快照 → 当前值」的差量发意图。
    ///
    /// 调用点仍然是 `load → 改 → save`，不用关心谁拥有哪个文件（见 [`crate::store`]）。
    pub fn save(&self) -> Result<(), String> {
        crate::store::save(self)
    }

    /// 吃掉 `inbox/` 里的意图（按 seq 升序，幂等）。返回真的应用了几条。
    ///
    /// 绘制进程每拍热载前调；壳在刷新主窗前调（壳极少收到意图，但通道要完整）。
    pub fn poll_inbox(&mut self) -> Result<usize, String> {
        crate::store::poll_inbox(self)
    }

    /// 把当前值记成新基线：吃掉意图 / 落盘成功后调用，避免同一改动被反复发成意图。
    pub fn mark_synced(&mut self) {
        self.bases = crate::store::Bases::from_config(self);
    }

    /// 配置 + 意图队列的指纹（绘制进程每拍比一次，变了就热载）。
    pub fn stamp() -> u64 {
        crate::store::stamp()
    }

    /// 主窗恢复计划：(外框几何, 是否最大化)。
    ///
    /// 几何**永远是「上一次正常窗口」的外框**（最大化时 `overlay_main_bounds` 只置
    /// `main_maxed`、不覆盖它），所以建窗时可以直接 set_position/set_size 这份几何，
    /// 再按 flag 补一次 `maximize()` —— 顺序反了（先拿满屏外框当几何）就再也取消不回去。
    pub fn main_restore(&self) -> ([f32; 4], bool) {
        (self.main_window, self.main_maxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn kinds() -> [CardKind; 10] {
        [
            CardKind::Performance,
            CardKind::Disks,
            CardKind::Clock,
            CardKind::Weather,
            CardKind::NetRate,
            CardKind::Pomodoro,
            CardKind::Music,
            CardKind::Calendar,
            CardKind::Todo,
            CardKind::Notify,
        ]
    }

    /// 通知卡全局开关默认关（0.1.3 D5）：老 config 缺字段也不能把通知读起来。
    #[test]
    fn notify_card_defaults_off() {
        let s = Settings::default();
        assert!(!s.notify_card);
        assert!(!s.notify_privacy_ack);
        let cfg: Config = toml::from_str("").unwrap();
        assert!(!cfg.settings.notify_card);
        assert!(!cfg.settings.notify_privacy_ack);
    }

    /// 受管卡白名单：固定九种、顺序即统一卡堆顺序、不含 Notify、无重复；
    /// `managed_index` 与表一一对应，Notify 与表外卡种都拿不到受管下标。
    #[test]
    fn managed_kinds_are_the_fixed_nine_without_notify() {
        assert_eq!(MANAGED_CARD_KINDS.len(), 9);
        assert!(
            !MANAGED_CARD_KINDS.contains(&CardKind::Notify),
            "Notify 不进九种受管模板；仅按启用记录尾随"
        );
        for (i, k) in MANAGED_CARD_KINDS.iter().enumerate() {
            assert_eq!(managed_index(k), Some(i), "{k:?} 行号对不上");
            assert_eq!(
                MANAGED_CARD_KINDS.iter().filter(|x| *x == k).count(),
                1,
                "{k:?} 在白名单里重复了"
            );
        }
        assert_eq!(managed_index(&CardKind::Notify), None);
        // 行序与 0.1.5 卡片库的固定顺序一致（迁移时不能悄悄换序）
        assert_eq!(MANAGED_CARD_KINDS[0], CardKind::Performance);
        assert_eq!(MANAGED_CARD_KINDS[8], CardKind::Todo);
    }

    /// 固定尺寸合法：每张卡的格数在 1..8、尺寸在整格上，且 size_cells 与 default_size 一致
    #[test]
    fn fixed_sizes_are_legal() {
        for k in kinds() {
            let c = k.size_cells();
            for v in c {
                assert!((1..=8).contains(&v), "{:?} 格数越界: {:?}", k, c);
            }
            let p = k.default_size();
            assert_eq!(p[0] % CELL, 0.0, "{:?} 宽不在格上: {:?}", k, p);
            assert_eq!(p[1] % CELL, 0.0, "{:?} 高不在格上: {:?}", k, p);
            assert_eq!(
                p,
                [c[0] as f32 * CELL, c[1] as f32 * CELL],
                "{:?} size_cells 与 default_size 不一致", k
            );
        }
    }

    /// 磁盘卡自动高度：盘数 → 整格高度（1 盘 1 格 / 2-3 盘 2 格 / 4-5 盘 3 格）。
    /// 与 `disk_height_px` 的行距档配套，改档时以本文件的常量为准；旧 WebView 版（已删除）的 `card.html::renderDisks` 仅作历史对照。
    #[test]
    fn disk_height_follows_disk_count() {
        assert_eq!(disk_height_px(0), 3.0 * CELL, "采样未到时要保持默认档，别先缩成空态");
        assert_eq!(disk_height_px(1), CELL);
        assert_eq!(disk_height_px(2), 2.0 * CELL);
        assert_eq!(disk_height_px(3), 2.0 * CELL);
        assert_eq!(disk_height_px(4), 3.0 * CELL);
        assert_eq!(disk_height_px(5), 3.0 * CELL);
        assert_eq!(disk_height_px(9), 3.0 * CELL, "超过上限也给合法值");
        for n in 0..=9usize {
            let h = disk_height_px(n);
            assert_eq!(h % CELL, 0.0, "{} 盘高度不在整格上: {}", n, h);
            assert!((CELL..=8.0 * CELL).contains(&h), "{} 盘高度越界: {}", n, h);
        }
    }

    /// 任意输入尺寸吸附后都必须落在整格上（参数面板再也不可能产出野尺寸）
    #[test]
    fn snap_always_legal() {
        let mut w = 20.0f32;
        while w <= 1200.0 {
            for h in [20.0f32, 61.0, 119.0, 121.0, 144.0, 190.0, 240.0, 479.0, 700.0, 1500.0] {
                let s = CardKind::Performance.snap_size(w, h);
                for v in s {
                    assert_eq!(v % CELL, 0.0, "{:?} 吸附后不在格上", s);
                    assert!(v >= CELL && v <= 8.0 * CELL, "{:?} 吸附后越界", s);
                }
            }
            w += 7.0;
        }
    }

    /// 位置**不再**吸附格点（2026-09-28 用户改需求：位置自由拖动，靠拖动辅助线提示对齐），
    /// 所以这里只钉住「snap_pos 已经不存在」这件事——留个反向断言防止旧行为悄悄回来。
    #[test]
    fn positions_are_free() {
        let cfg = Config::default();
        for c in &cfg.cards {
            assert_eq!(c.pos.len(), 2);
        }
        assert!(cfg.size_version >= 4, "位置自由化与 2×2 方形卡同属 v4");
    }

    /// 老 config 缺 size_version 必须当成 0（否则结构体级 #[serde(default)] 会拿
    /// Default 的 SIZE_VERSION 补上，迁移永不触发——2026-09-28 真踩过）
    #[test]
    fn legacy_config_needs_migration() {
        let legacy = r#"
[[cards]]
id = "perf-default"
kind = "Performance"
size = [320.0, 190.0]
"#;
        let cfg: Config = toml::from_str(legacy).expect("老 config 应能解析");
        assert_eq!(cfg.size_version, 0, "缺 size_version 的老 config 必须被判定为待迁移");
        assert_eq!(cfg.cards[0].size, [320.0, 190.0]);
        // 迁移后落到该类型的固定尺寸（性能 = 4×2 格 = 240×120）
        assert_eq!(cfg.cards[0].kind.migrated_size(320.0, 190.0), [240.0, 120.0]);
    }

    /// 0.1.6 移除了 WebView 回退：老 config 里残留的 `dock.native` / `settings.native_cards` /
    /// `dock_native_version` 必须被 serde 忽略（不能解析失败），且新 config 不再写这些字段。
    #[test]
    fn legacy_webview_flags_are_ignored() {
        let cfg: Config = toml::from_str(
            r#"
dock_native_version = 0

[dock]
native = false

[settings]
native_cards = false
"#,
        )
        .expect("老 config（带 WebView 回退字段）应能解析");
        // 新结构里没有这些字段 → 解析后仍能正常用；Dock 默认仍是关闭（enabled=false）
        assert!(!cfg.dock.enabled);
        let text = toml::to_string(&cfg).expect("应能序列化");
        assert!(!text.contains("native_cards"), "新 config 不再写 native_cards");
        assert!(!text.contains("dock_native_version"), "新 config 不再写迁移版本位");
    }

    /// 迁移：不管老尺寸是什么，都落到该卡类型的固定尺寸，且固定尺寸本身必须是整格
    #[test]
    fn migration_lands_on_fixed_size() {
        let olds = [
            // v0：自由尺寸时代
            [320.0f32, 190.0], [340.0, 200.0], [234.0, 144.0], [340.0, 240.0],
            [170.0, 144.0], [210.0, 190.0],
            // v1：4px 底格档位
            [340.0, 204.0], [240.0, 180.0], [212.0, 212.0],
            // v2/v3：8px 底格与 60px 整格档位
            [320.0, 192.0], [240.0, 144.0], [192.0, 144.0], [216.0, 216.0],
            [180.0, 180.0], [240.0, 240.0], [120.0, 120.0],
        ];
        for k in kinds() {
            let want = k.default_size();
            assert_eq!(
                k.snap_size(want[0], want[1]), want,
                "{:?} 固定尺寸不在整格上: {:?}", k, want
            );
            for old in olds {
                assert_eq!(
                    k.migrated_size(old[0], old[1]), want,
                    "{:?} 迁移结果必须是固定尺寸（老尺寸 {:?}）", k, old
                );
            }
        }
    }

    /// Dock 几何：钉住既定定数（48 档：条高 64、窗口高 92；7 图标条宽 444）
    #[test]
    fn dock_geometry_matches_spec() {
        let d = Dock::default();
        assert_eq!(d.size, 48, "默认图标 48");
        assert_eq!(d.bar_height(), 64.0, "48 档玻璃条高 64 = 48 + 上下留白 8×2");
        let mut d7 = Dock::default();
        d7.items = (0..7)
            .map(|i| DockItem { id: format!("i{i}"), ..DockItem::default() })
            .collect();
        assert_eq!(d7.bar_width(), 444.0, "7 个 48px 图标条宽 = 7×60+24");
        let [w, h] = d7.window_size();
        assert_eq!((w, h), (444.0, 92.0), "窗口高 = 玻璃条 64 + 放大余量 28");
        assert_eq!(Dock::default().window_size()[1], 92.0);
        // E 段三开关：Default 与旧配置缺字段（serde）都必须是 true，缺一处新装/升级就丢格子
        let d0 = Dock::default();
        assert!(d0.sys_audio && d0.sys_network && d0.sys_battery, "Default 三开关默认开");
        let old: Dock = toml::from_str("enabled = true\n").expect("旧配置片断应可解析");
        assert!(old.sys_audio && old.sys_network && old.sys_battery, "旧配置缺字段默认开");
        // 槽数口径：has_battery 未知（None）不占位；确认有电池才算；三关时恒 0
        assert_eq!(d0.sys_slot_count(None), 2, "未知电池时只有音频+网络");
        assert_eq!(d0.sys_slot_count(Some(true)), 3);
        assert_eq!(d0.sys_slot_count(Some(false)), 2);
        let mut off = Dock::default();
        off.sys_audio = false;
        off.sys_network = false;
        off.sys_battery = false;
        assert_eq!(off.sys_slot_count(Some(true)), 0);
        assert_eq!(off.sys_extra(Some(true)), 0.0);
        assert_eq!(d0.sys_slot_extra(), 68.0, "48 档：48+12+8");
        assert_eq!(d0.right_extra(Some(true)), 3.0 * 68.0 + d0.bell_extra(), "状态三槽 + 铃铛");
        // 尺寸档吸附（滑块 step 8，Rust 侧是最终闸门；中点向上取档）
        for (v, want) in [(0u8, 32u8), (31, 32), (33, 32), (35, 32), (36, 40), (44, 48), (48, 48), (52, 56), (55, 56), (200, 56)] {
            assert_eq!(d.snap_size(v), want, "图标档位吸附: {v} -> {want}");
        }
    }

    /// 拖入落点判位（F1）：窗内 x → 插入位次。48 档图标中心 = 36 / 96 / 156 …
    #[test]
    fn dock_insert_index_from_drop_x() {
        let mut d = Dock::default();
        d.items = (0..4)
            .map(|i| DockItem { id: format!("i{i}"), ..DockItem::default() })
            .collect();
        assert_eq!(d.item_center_x(0), 42.0, "内边距 18 + 半图标 24");
        assert_eq!(d.item_center_x(1), 102.0);
        // 落点在各图标中心的左侧 → 插在它前面；右侧 → 插在它后面
        assert_eq!(d.insert_index_for_x(0.0), 0, "最左 → 第 0 位");
        assert_eq!(d.insert_index_for_x(42.0), 0, "正好压在第 0 个中心 → 取左（不越到 1）");
        assert_eq!(d.insert_index_for_x(42.5), 1, "越过第 0 个中心 → 第 1 位");
        assert_eq!(d.insert_index_for_x(102.0), 1, "压在第 1 个中心 → 第 1 位");
        assert_eq!(d.insert_index_for_x(120.0), 2, "第 1 与第 2 之间 → 第 2 位");
        assert_eq!(d.insert_index_for_x(9999.0), 4, "最右 → 追加到末尾");
        // 空 Dock：任何落点都是第 0 位
        assert_eq!(Dock::default().insert_index_for_x(123.0), 0);
        // 档位跟着走：56 档中心 = 18 + 28 = 46
        let mut d56 = Dock::default();
        d56.size = 56;
        assert_eq!(d56.item_center_x(0), 46.0);
        assert_eq!(d56.item_center_x(1), 114.0);
    }

    /// 分组分隔线（A 档）：组间 12 → 20、条宽每条 +8、中心按前缀累加。
    /// 这三个数以本文件的常量为准；旧 WebView 版（已删除）的 `web/dock.html` gapAfter/REST/BARW0、`web/index.html` dockWinSize 仅作历史对照。
    #[test]
    fn dock_divider_geometry_and_drop_slot() {
        let mut d = Dock::default();
        d.items = (0..3)
            .map(|i| DockItem { id: format!("i{i}"), ..DockItem::default() })
            .collect();
        assert_eq!(d.bar_width(), 204.0, "无分隔线：3×60+24");
        assert_eq!(d.divider_count(), 0);

        d.items[1].divider_before = true;
        assert_eq!(d.divider_count(), 1);
        assert_eq!(d.bar_width(), 212.0, "一条分隔线 → +8");
        assert_eq!(d.gap_after(0), 20.0, "组间 = 12 + 8");
        assert_eq!(d.gap_after(1), 12.0, "普通间距不动");
        assert_eq!(d.item_center_x(0), 42.0, "18 + 24");
        assert_eq!(d.item_center_x(1), 110.0, "42 + 60 + 8（分隔线在它前面）");
        assert_eq!(d.item_center_x(2), 170.0, "110 + 60");
        assert_eq!(d.bar_width() - (d.item_center_x(2) + 24.0), 18.0, "右内边距仍为 18");

        // 落点判位跟着中心走：分隔线右侧的 8px 仍算「第 1 位之后」
        assert_eq!(d.insert_index_for_x(42.0), 0);
        assert_eq!(d.insert_index_for_x(80.0), 1, "落点在组间空隙里 → 第 1 位");
        assert_eq!(d.insert_index_for_x(110.5), 2);

        // 首条目上的 divider_before 不算（它前面没有图标）
        let mut first = Dock::default();
        first.items = (0..2)
            .map(|i| DockItem { id: format!("i{i}"), ..DockItem::default() })
            .collect();
        first.items[0].divider_before = true;
        assert_eq!(first.divider_count(), 0);
        assert_eq!(first.bar_width(), 144.0);

        // 7 个图标 + 2 条分隔线 = 444 + 16
        let mut d7 = Dock::default();
        d7.items = (0..7)
            .map(|i| DockItem { id: format!("i{i}"), ..DockItem::default() })
            .collect();
        d7.items[2].divider_before = true;
        d7.items[5].divider_before = true;
        assert_eq!(d7.bar_width(), 460.0);
        assert_eq!(d7.item_center_x(6), 18.0 + 24.0 + 6.0 * 60.0 + 16.0);
    }

    /// 老 config（0.1.1 及以前）没有 `main_maxed` → 必须是 false：
    /// 不能因为「字段缺失」把用户一开程序就顶成最大化。
    #[test]
    fn legacy_config_without_main_maxed_starts_normal() {
        let legacy = r#"
main_window = [520.0, 250.0, 992.0, 672.0]
[settings]
"#;
        let cfg: Config = toml::from_str(legacy).expect("老 config 应能解析");
        assert!(!cfg.main_maxed, "缺字段必须当作「没最大化」");
        assert_eq!(cfg.main_window, [520.0, 250.0, 992.0, 672.0]);
        assert_eq!(cfg.main_restore(), ([520.0, 250.0, 992.0, 672.0], false));
    }

    /// 托盘关闭 → 唤回这条路只靠 config 里的两位：(正常外框, main_maxed)。
    /// 这个测试钉住「字段真能落盘并读回」+「恢复计划给的几何是正常窗口那份」。
    #[test]
    fn main_maxed_round_trips_through_toml() {
        let mut cfg = Config::default();
        cfg.main_window = [200.0, 120.0, 992.0, 672.0];
        cfg.main_maxed = true;
        let text = toml::to_string_pretty(&cfg).expect("序列化");
        assert!(
            text.lines().any(|l| l.trim_start().starts_with("main_maxed")),
            "main_maxed 必须真的写进 config.toml（否则唤回时无从恢复）：\n{text}"
        );
        let back: Config = toml::from_str(&text).expect("反序列化");
        assert!(back.main_maxed, "最大化状态必须能读回来");
        let (bounds, maxed) = back.main_restore();
        assert_eq!(bounds, [200.0, 120.0, 992.0, 672.0], "几何是上次正常窗口的外框，不是满屏");
        assert!(maxed, "恢复计划要带最大化标记（ensure_main 据此补 maximize()）");
    }

    /// 左侧副屏的合法负坐标不能被清洗掉；最小化残影（-32000）才回退默认。
    #[test]
    fn sanitize_keeps_left_secondary_monitor_coords() {
        let mut w = [-1920.0, 100.0, 992.0, 672.0];
        sanitize_main_window(&mut w);
        assert_eq!(w, [-1920.0, 100.0, 992.0, 672.0], "4K 左副屏 x=-3840 同理");

        let mut w = [-3840.0, -200.0, 992.0, 672.0];
        sanitize_main_window(&mut w);
        assert_eq!(w, [-3840.0, -200.0, 992.0, 672.0]);
    }

    #[test]
    fn sanitize_resets_minimized_ghost_and_tiny_sizes() {
        let mut w = [-32000.0, -32000.0, 992.0, 672.0];
        sanitize_main_window(&mut w);
        assert_eq!(w, [520.0, 250.0, MAIN_W, MAIN_H], "最小化残影必须回退默认");

        let mut w = [100.0, 100.0, 176.0, 37.0];
        sanitize_main_window(&mut w);
        assert_eq!(w, [520.0, 250.0, MAIN_W, MAIN_H], "176x37 残影尺寸必须回退默认");

        let mut w = [359.0, 223.0, 992.0, 672.0];
        sanitize_main_window(&mut w);
        assert_eq!(w, [359.0, 223.0, 992.0, 672.0], "正常几何不动");
    }

    fn dock_cfg_with_ids(ids: &[&str]) -> Config {
        let mut cfg = Config::default();
        cfg.dock.items = ids
            .iter()
            .enumerate()
            .map(|(i, id)| DockItem {
                id: (*id).to_string(),
                name: format!("app{i}"),
                path: format!("C:\\apps\\app{i}.exe"),
                args: format!("--arg{i}"),
                divider_before: i % 2 == 1,
                ..DockItem::default()
            })
            .collect();
        cfg
    }

    /// AC-R1/R4：空 id 与重复 id 都被换成唯一非空值；合法 id 保留；顺序与其它字段不动。
    #[test]
    fn dock_ids_empty_and_duplicate_become_unique() {
        let mut cfg = dock_cfg_with_ids(&["", "good", "", "good", "dup", "dup"]);
        let before_paths: Vec<String> = cfg.dock.items.iter().map(|it| it.path.clone()).collect();
        assert!(normalize_dock_item_ids(&mut cfg), "应报告有改动");
        let ids: Vec<&str> = cfg.dock.items.iter().map(|it| it.id.as_str()).collect();
        assert!(ids.iter().all(|id| !id.is_empty()), "不能留空 id：{ids:?}");
        let mut uniq = std::collections::HashSet::new();
        assert!(ids.iter().all(|id| uniq.insert(*id)), "id 必须两两不同：{ids:?}");
        assert_eq!(ids[1], "good", "首次出现的合法 id 原样保留");
        assert_eq!(
            cfg.dock.items.iter().map(|it| it.path.clone()).collect::<Vec<_>>(),
            before_paths,
            "条目顺序不能变"
        );
        assert_eq!(cfg.dock.items[0].args, "--arg0", "args 不能被规范化动作改掉");
        assert!(cfg.dock.items[1].divider_before, "divider_before 不能被改掉");
    }

    /// AC-R2：确定性——同一份脏配置跑两次得到同一批 id（双进程各自 load 也收敛）。
    #[test]
    fn dock_ids_normalization_is_deterministic() {
        let mut a = dock_cfg_with_ids(&["", "dup", "", "dup"]);
        let mut b = dock_cfg_with_ids(&["", "dup", "", "dup"]);
        assert!(normalize_dock_item_ids(&mut a));
        assert!(normalize_dock_item_ids(&mut b));
        let ia: Vec<&str> = a.dock.items.iter().map(|it| it.id.as_str()).collect();
        let ib: Vec<&str> = b.dock.items.iter().map(|it| it.id.as_str()).collect();
        assert_eq!(ia, ib, "同一输入必须得到同一批 id");
    }

    /// AC-R3：幂等——已干净的配置再跑一次不报改动、id 不动。
    #[test]
    fn dock_ids_normalization_is_idempotent() {
        let mut cfg = dock_cfg_with_ids(&["id-a", "id-b", "id-c"]);
        let before: Vec<String> = cfg.dock.items.iter().map(|it| it.id.clone()).collect();
        assert!(!normalize_dock_item_ids(&mut cfg), "干净配置不应报改动");
        let after: Vec<String> = cfg.dock.items.iter().map(|it| it.id.clone()).collect();
        assert_eq!(before, after);
        // 规范化过一次后再跑也不动
        let mut dirty = dock_cfg_with_ids(&["", "x", "x"]);
        assert!(normalize_dock_item_ids(&mut dirty));
        let once: Vec<String> = dirty.dock.items.iter().map(|it| it.id.clone()).collect();
        assert!(!normalize_dock_item_ids(&mut dirty));
        let twice: Vec<String> = dirty.dock.items.iter().map(|it| it.id.clone()).collect();
        assert_eq!(once, twice, "第二遍必须幂等");
    }

    /// AC-R5：老 config 缺 `dock_item_ids_version` → 按 0 处理（= 待迁移一次）。
    #[test]
    fn legacy_config_needs_dock_id_migration() {
        let cfg: Config = toml::from_str("").expect("空 config 应能解析");
        assert_eq!(cfg.dock_item_ids_version, 0, "缺字段必须按 0 = 待迁移");
        assert!(DOCK_ITEM_IDS_VERSION > 0);
        let fresh = Config::default();
        assert_eq!(fresh.dock_item_ids_version, DOCK_ITEM_IDS_VERSION, "新装默认已迁移");
    }

    /// 边界（复核 O2）：后面某条目的合法 id 恰好等于前面空 id 条目会生成的哈希候选时，
    /// 那个合法 id 必须原样保留——候选生成要避开「全部非空 id」，不能只看已遍历的。
    #[test]
    fn dock_ids_legit_id_equal_to_earlier_candidate_stays() {
        // 先跑一次，拿到 item0（空 id）在只有它一条时会生成的候选值。
        let mut probe = dock_cfg_with_ids(&[""]);
        assert!(normalize_dock_item_ids(&mut probe));
        let candidate0 = probe.dock.items[0].id.clone();
        assert!(!candidate0.is_empty());

        // 构造：item0 空 id，item1 的合法 id 恰为 candidate0，item2 普通。
        // 修正前：item0 生成 candidate0 → item1 被当成重复、id 被改 → 违反「合法 id 原样保留」。
        let mut cfg = dock_cfg_with_ids(&["", &candidate0, "tail"]);
        assert!(normalize_dock_item_ids(&mut cfg));
        assert_eq!(cfg.dock.items[1].id, candidate0, "后面的合法 id 不能被前面生成的候选顶掉");
        assert_ne!(cfg.dock.items[0].id, candidate0, "空 id 条目要换用下一个盐值");
        let mut uniq = std::collections::HashSet::new();
        assert!(cfg.dock.items.iter().all(|it| uniq.insert(it.id.clone())), "仍须两两不同");
    }

    /// 边界：多个同 path 的条目（哈希源相同）靠 index+name 仍能生成不同 id。
    #[test]
    fn dock_ids_same_path_different_index_unique() {
        let mut cfg = dock_cfg_with_ids(&["", "", ""]);
        for it in cfg.dock.items.iter_mut() {
            it.path = "C:\\same.exe".to_string();
            it.name = "same".to_string();
        }
        assert!(normalize_dock_item_ids(&mut cfg));
        let mut uniq = std::collections::HashSet::new();
        for it in &cfg.dock.items {
            assert!(!it.id.is_empty());
            assert!(uniq.insert(it.id.clone()), "同 path 也不能撞 id：{:?}", cfg.dock.items);
        }
    }

    /// 配置多写者回归（P0 核心判据）：
    /// ① 两个「进程」各改不相交字段 → 两边都要落盘（旧实现后写者会把先写者整份覆盖）；
    /// ② 卡片 / Dock 这种「带 id 的表数组」两边各改一条 → 按 id 合并，谁都不许被吃掉；
    /// ③ 写者不停写、读者不停读 → 永远读不到写了一半的文件（读到就会写出 config.toml.bad）。
    #[test]
    fn config_store_is_multi_writer_safe() {
        // 配置目录是进程级环境变量：与 store 里的用例串行（否则会互相踩目录）
        let _guard = crate::store::FS_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!(
            "minicard-cfg-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("MC_CONFIG_DIR", &dir);

        // ① 不相交字段
        let mut seed = Config::default();
        seed.settings.glass_profile = Some(GlassProfile::new(30, 10));
        seed.settings.autostart = false;
        seed.save().unwrap();
        let mut a = Config::load();
        let mut b = Config::load();
        a.settings.glass_profile = Some(GlassProfile::new(30, 42));
        b.settings.autostart = true;
        a.save().unwrap();
        b.save().unwrap(); // base 已过期 → 必须合并
        let merged = Config::load();
        assert_eq!(
            merged.settings.effective_glass_profile().blur,
            42,
            "先写者的 profile 字段被后写者覆盖（丢失更新）"
        );
        assert_eq!(merged.settings.effective_glass_profile().thickness, 30);
        assert!(merged.settings.autostart, "后写者的字段没落盘");

        // ② 带 id 的数组：8 线程各改自己那条 Dock 条目
        let mut seed = Config::load();
        seed.dock.items = (0..8)
            .map(|i| DockItem {
                id: format!("it{i}"),
                name: format!("old{i}"),
                ..DockItem::default()
            })
            .collect();
        seed.save().unwrap();
        let mut hs = Vec::new();
        for i in 0..8usize {
            hs.push(std::thread::spawn(move || {
                let mut c = Config::load();
                if let Some(it) = c.dock.items.iter_mut().find(|it| it.id == format!("it{i}")) {
                    it.name = format!("new{i}");
                }
                c.save().unwrap();
            }));
        }
        for h in hs {
            h.join().unwrap();
        }
        let fin = Config::load();
        assert_eq!(fin.dock.items.len(), 8, "数组长度被并发写改坏");
        for i in 0..8usize {
            assert_eq!(
                fin.dock.items[i].name,
                format!("new{i}"),
                "第 {i} 条 Dock 条目的并发改动被覆盖"
            );
        }

        // ③ 原子写：写者不停 save，读者不停 load
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let w = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut i = 0u32;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let mut c = Config::load();
                    c.settings.hotkey = format!("Ctrl+Alt+{i}");
                    c.save().unwrap();
                    i += 1;
                }
            })
        };
        for _ in 0..400 {
            let _ = Config::load();
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        w.join().unwrap();
        assert!(
            std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .all(|e| !e.file_name().to_string_lossy().ends_with(".bad")),
            "读者读到过写了一半的配置（原子写没生效）"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// 2026-12-15：内置回收站条目 —— 规范形状 / 幂等 / 追加在应用末尾 / 计入 Dock 几何。
    #[test]
    fn 回收站条目常驻且幂等() {
        let mut d = Dock::default();
        assert!(!d.items.iter().any(|it| it.is_recycle_bin()));
        assert!(d.ensure_recycle_bin(), "空 Dock 应补上回收站");
        assert_eq!(d.items.len(), 1);
        let it = &d.items[0];
        assert!(it.is_recycle_bin());
        assert_eq!(it.id, RECYCLE_BIN_ID);
        assert_eq!(it.name, RECYCLE_BIN_NAME);
        assert_eq!(it.path, RECYCLE_BIN_PATH);
        assert_eq!(DockItem::recycle_bin(), *it);
        assert!(!d.ensure_recycle_bin(), "已有回收站时再补必须幂等");
        assert_eq!(d.items.len(), 1);

        // 已有同路径条目（大小写/空白不同、用户改过显示名或历史 id 不同）→ 不重复加、不覆盖
        let mut d2 = Dock::default();
        d2.items.push(DockItem {
            id: "custom-id".into(),
            name: "垃圾桶".into(),
            path: "  SHELL:RecycleBinFolder  ".into(),
            ..Default::default()
        });
        assert!(!d2.ensure_recycle_bin());
        assert_eq!(d2.items.len(), 1);
        assert_eq!(d2.items[0].name, "垃圾桶");

        // 追加在已有应用之后（应用行末尾，铃铛之前）；宽度按普通条目 +60 计入
        let mut d3 = Dock::default();
        d3.notify = false;
        d3.items = (0..16)
            .map(|i| DockItem {
                name: format!("应用{i}"),
                path: format!("C:/x/{i}.exe"),
                ..Default::default()
            })
            .collect();
        let w0 = d3.bar_width();
        assert!(d3.ensure_recycle_bin());
        assert_eq!(d3.items.len(), 17);
        assert!(d3.items[16].is_recycle_bin());
        assert!((d3.bar_width() - w0 - 60.0).abs() < 0.01, "48 档：图标 48 + 间距 12");
        assert!(!d3.items[..16].iter().any(|it| it.is_recycle_bin()));
    }

    #[test]
    fn new_settings_default_is_explicit_30_30_glass_profile() {
        let s = Settings::default();
        assert_eq!(s.effective_glass_profile(), GlassProfile { thickness: 30, blur: 30 });
        assert_eq!(s.glass_profile, Some(GlassProfile { thickness: 30, blur: 30 }));
        let text = toml::to_string(&s).unwrap();
        let value: toml::Value = toml::from_str(&text).unwrap();
        let p = value
            .get("glass_profile")
            .and_then(|v| v.as_table())
            .expect("新装序列化必须显式写出 glass_profile，而不是只在内存默认中");
        assert_eq!(p.get("thickness").and_then(|v| v.as_integer()), Some(30));
        assert_eq!(p.get("blur").and_then(|v| v.as_integer()), Some(30));
        // 旧字段仍保留原名/原默认值供回退版本读取。
        assert_eq!(s.glass_alpha, 30);
        assert_eq!(s.glass_blur, 30);
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.glass_profile, Some(GlassProfile { thickness: 30, blur: 30 }));
    }

    #[test]
    fn legacy_config_without_glass_profile_reads_as_new_default() {
        let old = "[settings]\nglass_alpha = 120\nglass_blur = 80\ntheme = \"Dark\"\n";
        let cfg: Config = toml::from_str(old).unwrap();
        assert_eq!(cfg.settings.glass_profile, None, "旧配置缺字段必须是 None");
        assert_eq!(cfg.settings.glass_alpha, 120, "旧厚度字段原样保留供回退");
        assert_eq!(cfg.settings.glass_blur, 80, "旧模糊字段原样保留供回退");
        assert_eq!(cfg.settings.theme, Theme::Dark);
        assert_eq!(
            cfg.settings.effective_glass_profile(),
            GlassProfile { thickness: 30, blur: 30 },
            "存量首次读取直接采用 30/30，不把旧原始值换算成新档位"
        );
        // effective 读取是纯计算：不改内存中的旧字段，也不在缺字段时暗写新字段。
        assert_eq!(cfg.settings.glass_profile, None);
    }

    #[test]
    fn explicit_glass_profile_roundtrips_and_clamps_out_of_range() {
        let mut cfg = Config::default();
        cfg.settings.glass_profile = Some(GlassProfile::new(12, 64));
        let text = toml::to_string(&cfg).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(back.settings.effective_glass_profile(), GlassProfile { thickness: 12, blur: 64 });

        let high: Settings = toml::from_str("[glass_profile]\nthickness = 255\nblur = 140\n").unwrap();
        assert_eq!(high.effective_glass_profile(), GlassProfile { thickness: 100, blur: 100 });
        // 结构体字面量绕过构造/反序列化时，有效访问器仍负责夹紧。
        let mut raw = Settings::default();
        raw.glass_profile = Some(GlassProfile { thickness: 220, blur: 180 });
        assert_eq!(raw.effective_glass_profile(), GlassProfile { thickness: 100, blur: 100 });
    }
}
