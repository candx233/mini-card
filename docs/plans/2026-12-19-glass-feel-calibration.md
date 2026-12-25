# 玻璃体感刻度调整方案：白纱淡霜起步、模糊低端细化

> 状态：**已按本方案实施，完成核心刻度/迁移/门禁与隔离实例实拍验收（2026-12-25）**；未逐面实拍的视觉边界见记录，原定稿正文保留作实施依据。日期：2026-12-19（Asia/Shanghai）。
> 实现落点、门禁结果、实机像素测量与未直接取证边界见 [玻璃体感刻度调整验收记录](../glass-feel-calibration-acceptance.md)。

## 1. 背景与目标

外观页「玻璃」面板目前有两个 0–100 的整数滑杆：白纱厚度、毛玻璃模糊强度。用户的真实体感是：

- 白纱厚度拉到 0，卡面仍然很白，滑杆几乎是在「已经很白」之上再加白。
- 模糊只拉到 5 左右就已经很糊；50、75 等大半行程很难用出区别。

这不是单纯的数值偏好，原因已在当前代码里确认：

- **模糊**：滑杆值被原样当作高斯 σ（DIP）传给 WUC，5 就是 σ=5，30 就是 σ=30，100 就是 σ=100；[外观页绘制](../../native/minicard-mainui/src/appearance.rs) 只按 `/100` 画轨道，[合成器](../../native/minicard-shell/src/composition.rs) 直接使用这个值。σ 对观感的影响不是线性的，低端变化快，高端很快饱和。
- **白纱**：浅色模式下有上下两层。下层是合成器的 `Lift`，只要玻璃深浅是浅色就固定全量生效（[composition.rs](../../native/minicard-shell/src/composition.rs) 的 `LIFT_AMPLITUDE=0.12`、`LIFT_OFFSETS_8=[177.2,179.8,182.3]`），滑杆管不到它；上层才是 [Palette.veil](../../native/minicard-draw/src/color.rs)，纯白、α=`厚度/100×0.30`。所以厚度 0 只是去掉上层，底层仍把黑底抬到约 RGB(177,180,182)，把白底压到约 RGB(208,210,213)。

目标是把两个滑杆都改成符合直觉的「体感刻度」：

| 控件 | 0 | 中间 | 100 |
|---|---|---|---|
| 毛玻璃模糊强度 | 几乎不糊 | 50：一般糊，明显有雾感，但背景大轮廓仍能辨认 | 完全糊掉 |
| 白纱厚度（浅色 / 白纱玻璃） | **不是清透**，只保留一点点淡霜白，壁纸本色仍主导 | 越往右越白、越不透 | 厚白纱，保留现在最白档的观感 |

新装默认值与「恢复默认」统一为 **白纱 30、模糊 30**（新刻度下的 30，不是旧原始 σ=30）。

## 2. 已确认的决定、范围与取舍

### 2.1 已确认

1. 模糊采用「低端细、50 为一般雾感、100 完全糊掉」的体感刻度，不再把滑杆数字当原始像素。
2. 白纱采用用户选定的 **B：最低档仍有淡霜白**，不做真正清透；往右可一直加厚到现有上限。
3. 默认值：新装与恢复默认均为 **白纱 30、模糊 30**。
4. 只讨论并落盘方案，用户明确认可后才实施。

### 2.2 非目标

- 不增加第三条滑杆，不改变外观页布局、字号、行距、轨道长度、数值宽度或滑杆可见的 0–100 显示范围。
- 不改变「玻璃深浅（浅色白纱 / 深色黑纱）」与「文字颜色」彼此独立的产品模型，不恢复旧的 `Frost` 分支。
- **不重标定深色玻璃**：`Darken` 曲线、深色模式的黑 veil 透明度继续按旧口径工作；本方案只重做浅色 `Lift` 的强度曲线。模糊刻度是共享合成参数，两种颜色都使用新刻度。
- 不改壁纸采样方式、WUC 背板采样与限亮/上提链路的基本结构、高斯算法、DPR 物理换算（仍为 DIP × dpi/96）、雾气动画和通知面板的弹入逻辑。
- 不改更新、安装包、发版流程；不借这次调整改其它设置项。

### 2.3 取舍

- 淡霜/薄纱时卡面更接近壁纸本色，文字对比度更依赖壁纸。深字遇暗壁纸、白字遇亮壁纸时可能不足；这是把白度交给用户控制的明示代价，不再暗中用固定 `Lift` 保底。现有以「浅玻璃始终全量 Lift」为前提的对比度断言必须改为按霜白强度区分，不能为了旧断言把曲线钉死。
- 参数先取下面给出的标定值。真机验收发现体感偏差时，只允许按 §6 的证据微调标定常量并同步测试；语义、默认档位和数据流不变。

## 3. 选中方案

### 3.1 模糊：指数增长的体感强度

滑杆强度记为 `s ∈ [0,100]`（可带小数用于补间），实际交给合成器的高斯标准差为：

```text
σ(s) = 2 × (4^(s/50) − 1)   DIP
```

也就是 `σ = 2 × (exp(s × ln4 / 50) − 1)`；`s` 先夹到 `[0,100]`。比例增长让低档每走一步都有细粒度，高档仍能到达完全糊掉。

| 新强度 s | 实际 σ（DIP） | 验收体感 |
|---:|---:|---|
| 0 | 0 | 几乎不糊，等同无高斯模糊 |
| 5 | 0.297 | 只微微软边，几乎仍是清晰原图 |
| 10 | 0.639 | 轻微柔化 |
| 20 | 1.482 | 轻雾感出现，背景细节清楚 |
| 25 | 2.000 | 轻雾更明确 |
| 30 | 2.595 | 柔雾；**新默认**，轮廓与细节都清楚 |
| 40 | 4.063 | 雾感较强，但仍克制 |
| 50 | 6.000 | **一般糊：明显有雾，背景大轮廓还在** |
| 75 | 14.000 | 很糊，轮廓明显变弱 |
| 100 | 30.000 | **完全糊掉：只剩大块色彩与明暗的雾，不再辨认细节** |

补充：

- 100% 缩放下 DIP 与物理像素 1:1；其它缩放仍由现有 `sigma_px = sigma_dip × dpi/96` 换算，不改变相对观感。
- 旧 `glass_blur` 是原始 σ，旧 30 是当前默认的满档重糊；新 30 是轻雾，两者不可混用。新强度用小数算 σ 后再交给 WUC，不能先四舍五入到整数 σ，否则低档会空滑、跳档。
- 未选「新 0–100 直接等于 σ 0–100」：低端太陡且 50 已远超「轮廓还在」；也未选平方曲线：最低一段接近死区，低端不如指数增长细腻。

### 3.2 白纱（浅色）：整套霜白从 15% 起步

滑杆厚度记为 `t ∈ [0,100]`。定义霜白强度：

```text
m(t) = 0.15 + 0.85 × clamp(t,0,100) / 100
```

`m` 同时驱动浅色玻璃的两层：

1. **底层 Lift 按 m 从「原样」向现有全量 Lift 插值**
   ```text
   输出通道 C_out = amp(m) × C_in + offset(m)
   amp(m)    = 1 − m × (1 − 0.12) = 1 − 0.88m
   offset(m) = m × LIFT_OFFSETS_8[c] / 255
   ```
   `m=1` 精确等于现在的 `Lift`（幅度 0.12、冷白偏移 177.2/179.8/182.3）；`m` 变小时幅度回到 1、偏移回到 0，即更接近壁纸原色。**不能只把偏移调小、却保留 0.12 的幅度**，否则中间调会被压暗，不是「少一点白」。
2. **表层纯白纱的 α 跟着 m 走**
   ```text
   α = 0.30 × m
   ```
   0 档不是 α=0，而是约 4.5% 的极淡纯白叠加，和弱 Lift 一起形成淡霜。

关键档位（中性灰壁纸原始灰度约 128 时的模型估算，用于校准方向，不代替真机截图）：

| 白纱档位 t | m | 白纱 α | 合成后灰度约值 |
|---:|---:|---:|---:|
| 0 | 0.1500 | 4.50% | 143（原图 128；旧 0 档约 195） |
| 30 | 0.4050 | 12.15% | 167（**新默认**，轻霜白） |
| 50 | 0.5750 | 17.25% | 182 |
| 75 | 0.7875 | 23.63% | 198 |
| 100 | 1.0000 | 30.00% | 213（与旧最厚档同级） |

0 档的 `m0=0.15` 是标定起点，可在 `0.10–0.20` 内按真机效果微调；默认档位 30/30 不变。上端保持 `m(100)=1、α=30%`，即用户已确认的「上端仍保留厚白纱」。

### 3.3 深色玻璃与旧口径

- 深色（`Theme::Dark`/按现有规则走 `Darken` 的主题）：合成器继续用固定 `Darken`（`0.42·C^1.1`），黑纱 α 继续是旧公式 `0.30 × t/100`，不套 `m(t)`。因此同一数字厚度在深/浅模式下不再共享同一个 α，这是有意的：浅色重定标，深色不动。
- `BackdropMode::Standard` 与探针旧常量不变。
- 文字颜色仍只决定墨色，不决定霜白强度。

### 3.4 被否决的方向

- **只改文案/把「白纱厚度」叫「额外白纱」**：解释得通，但 0 档仍然很白，没解决诉求。
- **A 方案：0 档彻底清透**：用户明确选 B，要最低档带一点磨砂白。
- **拆成「底雾浓度」「白纱叠加」两根杆**：更自由但概念多、面板拥挤，收益不抵成本。
- **只把滑杆上限缩小，不改界面刻度**：旧配置、显示值和体感仍混在一起，低端精度也未必够。

## 4. 架构落点与数据流

### 4.1 单一数值来源：`minicard-core::glass`

新增纯函数模块（建议 `native/minicard-core/src/glass.rs`，在 `lib.rs` 导出），不碰 Windows API、不做 I/O，供 UI、绘制调色板和合成器共同依赖：

```rust
pub const GLASS_DEFAULT_THICKNESS: u8 = 30;
pub const GLASS_DEFAULT_BLUR: u8 = 30;
pub const FROST_MIN: f32 = 0.15;
pub const VEIL_ALPHA_MAX: f32 = 0.30;
pub const BLUR_SIGMA_MAX_DIP: f32 = 30.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlassProfile { pub thickness: u8, pub blur: u8 } // 两个新刻度，0..100
// 手写 Default：30/30；构造/反序列化后经夹紧访问器规整到 0..100

pub fn frost_strength(thickness: f32) -> f32;      // m(t)，夹到 1 档边界
pub fn light_veil_alpha(thickness: f32, dark: bool) -> f32; // 浅色 0.30m；深色旧公式
pub fn blur_sigma_dip(strength: f32) -> f32;       // 2×(4^(s/50)−1)
pub fn lift_tone(frost_strength: f32) -> LiftTone;  // amp、逐通道 offset、exp=1
```

- `GlassProfile::default()` = 30/30；构造/读取时两个字段都 `clamp(0,100)`。
- 把 `LIFT_AMPLITUDE` 与 `LIFT_OFFSETS_8` 的权威定义放到这个纯模块，`minicard-shell::composition` 可重导出保留原路径；`Darken` 的 `ADAPTIVE_*` 仍归合成器。
- `minicard-draw` 增加对 `minicard-core` 的普通依赖（目前只有 dev-dependency），用同一 `light_veil_alpha`；`minicard-shell` 增加对 core 的依赖以取得 tone。core 不反向依赖它们，无环。
- 不要在两个地方各写一套常数。测试直接钉住本模块，其它层只做接线和渲染。

### 4.2 配置：新增校准后的 `glass_profile`，旧字段只留作兼容

`GlassProfile` 定义在 core 的纯模型模块里，不重复定义。在 [Settings](../../native/minicard-core/src/config.rs) 中新增字段：

```rust
// Settings 内，必须字段级 default，不能吃结构体级 default 的新值
#[serde(default)]
pub glass_profile: Option<GlassProfile>,
```

- 新装 `Settings::default()`：`glass_profile = Some(GlassProfile { thickness: 30, blur: 30 })`。
- 旧配置没有该字段 → 反序列化为 `None`；`Settings::effective_glass_profile()` 在 `None` 时返回**新默认 30/30**，`Some` 时返回夹紧后的值。读取必须是纯计算，不在 `Config::load()` 里写盘。
- 现有 `glass_alpha`、`glass_blur` 字段保留原名、原类型、原默认值，仅作为旧版本兼容/回退数据。**新产品的任何渲染、UI、托盘、预览都不能再直接读它们当有效值**，一律走 `effective_glass_profile()`。旧版本二进制回退时仍能读这两个旧字段。
- `MainState::apply_to_config`、`apply_diff_to_config`、拖动流式写盘，只写/首次写入 `glass_profile = Some(...)`；不再用新值覆盖旧字段。新装配置会同时有旧字段和 `glass_profile`。
- `SettingsFile` 只是包一层 `settings` 再序列化，嵌套结构可自然往返；检查分文件存储、差量写入与 `Config::save()` 的合并测试，确保另一个进程只更新 `glass_profile` 时不会覆盖其它设置。

**存量策略（明确决定）**：旧配置首次被新版本读取时，玻璃参数直接采用新默认 30/30，不把旧原始 σ 或旧厚度值换算成新档位。原因：旧默认正是「30 已完全糊」和「0 已很白」的来源，且旧厚度只控制上层而新厚度控制整套霜白，两个尺度不存在既保观感又保默认体感的映射。升级后用户可用新滑杆重新调；旧字段原样保留供回退。首次保存玻璃设置后 `glass_profile` 落盘，此后生效值就是磁盘上的显式值。

### 4.3 合成器：让 `Lift` 带上霜白强度

在 [composition.rs](../../native/minicard-shell/src/composition.rs) 把固定 `tone(mode)` 改为接受当前霜白强度的 tone 计算：

- `BackdropMode::Standard`、`Darken` 完全沿用旧参数。
- `Lift` 用 `lift_tone(m)` 的 `amp/offset/exp=1` 填 `GammaTransferNode`；首选链不变。
- 第二级 `ColorMatrix` 兜底也必须从同一 `lift_tone(m)` 生成矩阵（逐通道 amp/offset），第三级仍回落普通模糊链。三条路径的参数必须同源，测试验证两级解析式在多个 m 下逐通道一致。
- `WucRoot` 保存当前霜白强度 `frost: Cell<f32>`（建议默认 1.0 以保旧探针行为），`Gfx` 暴露类似 `set_backdrop_frost(m)` 的薄封装。仅 `Lift` 用它；其它模式只记录不参与计算，但**切换回 Lift 或重建 brush 时必须复用最后记录的值**，不能退回 1.0。
- `set_sigma_dip`、`set_mode`、`set_backdrop_frost` 与初始化 brush 都从「当前 σ、模式、霜白强度」重建。工厂缓存键必须加入霜白强度（量化或用小容差比较，例如 1e-4），不能只按 `(σ, mode)` 缓存，否则只改白度会拿到旧曲线。同一次更新同时改 σ 与 m 时避免无谓的连续两次重建；补间静止后不再调用/重建。
- [minicard-shell/src/gfx.rs](../../native/minicard-shell/src/gfx.rs) 的公开入口保持薄：只把设置转发给 WucRoot，不在这里复制公式。

### 4.4 调色板：浅色 veil 用新 α，深色保持旧 α

[Palette](../../native/minicard-draw/src/color.rs)：

- `Palette::new(thickness, debug_alpha)` 的实参语义变为新厚度档位（0–100，可带补间小数）。浅色默认下 `veil.a = light_veil_alpha(thickness, false) = 0.30·m`；`veil` 仍为纯白。
- 需要记住 `thickness`，`with_glass_dark(true)` 翻黑纱时同时把 α 设为旧公式 `0.30 × thickness / 100`；`with_glass_dark(false)` 设回浅色新公式。深色在 t=0 仍是 α=0，不能被淡霜起点影响。
- `with_theme(false)` 等历史探针入口只保留现有用途；若使用它，不额外改已算好的 veil α。
- `veil` 仍由调用方在上层画卡面，`Palette` 不负责底层 `Lift`；两者都调用 core 的同一个 `frost_strength`，禁止调色板自己另写 `0.15 + 0.85t`。
- 对比度测试按新 α 与新背景重算：全厚档与旧 `Lift` 上限仍保持原结论；薄档不再承诺旧的最坏底对比度，注释与断言写清适用档位，不保留伪装成全程保证的旧测试。

### 4.5 各入口怎么把同一个值送到位

所有「白纱材质」表面必须同时拿到三件事：模式、实际 σ、霜白强度 m。缺一层都会出现主界面预览很淡、桌面卡仍很白的错觉。

1. **绘制进程 `minicard-bin --live`（桌面卡、Dock、通知/状态面板）**
   - 启动读 `effective_glass_profile()`；`blur` 初值/目标为 `blur_sigma_dip(profile.blur)`，`glass_target` 为 `profile.thickness`（f32），`glass_cur` 从目标起步。命令行 `--blur` 仍表示实际 σ DIP；[src-tauri/src/main.rs](../../src-tauri/src/main.rs) 的 `ensure_native_cards` 要把 `blur_sigma_dip(profile.blur)` 算好作为参数传入，`live::start` 继续把该参数当实际 σ 使用，不能继续传新强度原值。
   - 配置热载比较 `effective_glass_profile()` 的两个字段：厚度变 → 更新 `glass_target`；模糊变 → 更新 `blur_target = blur_sigma_dip(新强度)`。日志写新档位及换算后的 σ/m，别再把 σ 叫「像素强度」混着打印。
   - 每帧补间仍是现有 `approach(..., tau=0.07s)`：`glass_cur` 是介于新旧档位间的厚度，`blur` 是介于新旧实际 σ 间的值。`glass_tweening` 时用当前 `glass_cur` 重算 `pal`，并对所有可见的卡片/Dock/调用面板的 Gfx 调 `set_backdrop_frost(frost_strength(glass_cur))`；`blur_moved` 时继续对它们设新 σ。两者任一变化都驱动必要重绘，静止即停。
   - 新建/重建窗口的每条路径都带当前材质：[`new_card_gfx`/恢复](../../native/minicard-bin/src/live.rs)、`dock_rebuild`、通知与辅助面板的 rebuild/recreate、DPI 重建、窗口尺寸变更后的回滚路径。不要只改初始创建而漏掉恢复路径。不要为改白纱重建 swapchain 或 Gfx（会闪）；只换 effect brush 与调色板并重绘。
   - 模式切换：主题改变仍走 `set_backdrop_mode`；WucRoot 记录的霜白强度保留，切回浅色立即按当前 m 显示。文字颜色变化仍只换墨色。
2. **主界面预览（`src-tauri` 的 `NativeApp::paint` 与 minicard-mainui）**
   - [`native_main.rs`](../../src-tauri/src/native_main.rs) 的预览背景 σ 从 `blur_sigma_dip(state.glass_blur)` 得；除了现有 `backdrop_sigma` 缓存，也跟踪当前霜白强度，在厚度/主题变化时调用 `set_backdrop_frost(frost_strength(state.glass_thickness))`。模式仍是浅色 Lift / 深色 Darken。若同时更新 σ 与 m，顺序不影响最终结果。
   - [minicard-mainui/src/preview.rs](../../native/minicard-mainui/src/preview.rs)、`desk.rs`、`dock.rs` 调 `Palette::new` 时传的是 state 的新档位；调色板新 α 自动生效，不改几何。更新那条「预览与 live 走同一材质」的模块注释。
3. **托盘 / 原生菜单**
   - [tray_menu_native.rs](../../src-tauri/src/tray_menu_native.rs) 用 `effective_glass_profile()` 构造调色板，并把实际 σ 与当前霜白强度传给 [minicard-menu](../../native/minicard-menu/src/lib.rs)。菜单入口现在的 `blur` 实参仍是旧原始值，**必须改成传实际 σ，并新增/透传 `frost_strength(profile.thickness)`**，不能只改一个调用点。
   - [live.rs](../../native/minicard-bin/src/live.rs) 里 Dock 的右键菜单（回收站、条目、空白区三处 `crate::menu::show(...)`）同样传当前 `blur` 与当前 `frost_strength(glass_cur)`，不是传目标档位或常量。
   - 菜单创建 Gfx 后、首次绘制前同时设实际 σ 与霜白强度；其浅色 Lift 必须与卡片同样淡、厚档同样白。深色仍 Darken + 旧黑纱。
4. **探针/测试入口**
   - 老 `--theme-light`/`--glass` 等取证入口可保留旧原始参数语义，不把它们的产品默认改成新档位；产品 `--live` 路径不得从旧字段取有效值。相关测试若模拟产品设置，改用显式新 profile。

### 4.6 UI 状态、默认与实时写盘

- [MainState](../../native/minicard-mainui/src/state.rs)：`glass_thickness`、`glass_blur` 仍是 `u32`，语义改为新档位 0–100。`from_config` 读 `effective_glass_profile()`；`Default` 从旧 45/5 改为 **30/30**；`apply_to_config`、`apply_diff_to_config`、`persisted_diff` 改为差量写 `glass_profile`。
- [外观页](../../native/minicard-mainui/src/appearance.rs) 不改几何与 `frac = 档位/100`。显示仍是整数档位；标签保持「白纱厚度」「毛玻璃模糊强度」。提示文案改为用户已确认的体感：
  - 白纱厚度：例如「最低档带一点淡霜，数值越大越白」。
  - 毛玻璃模糊强度：例如「0 几乎不糊，50 明显有雾但保留轮廓，100 完全糊掉」。
  - 文案放不下时优先缩短措辞，不改字号/间距/面板 canonical v4 几何。
- [native_main.rs](../../src-tauri/src/native_main.rs) 的滑块 `apply_drag` 仍输出 0–100 整数；`stream_glass_live` 写 `glass_profile = Some(GlassProfile { thickness, blur })`，节流与补间不变。`ID_RESET_GLASS` 改为 `glass_thickness=30、glass_blur=30`，随后按普通改动写盘/重绘。
- 拖动回写保持「只在值变化时写、只改玻璃字段」，不碰旧字段、不碰其它设置，不引入一次整份覆盖。

## 5. 实施顺序（每步可独立验证）

1. **纯模型先落地**：新增 `minicard-core::glass` 与 `GlassProfile`，写锚点、边界、单调性、冷白逐通道偏移、深浅 α 分流测试；此时不接 UI。产出：所有公式只有一个来源。
2. **配置语义与兼容**：加可选字段、默认/夹紧/effective 访问器，改 `Settings::default`；补序列化往返、旧配置缺字段→None→新默认、旧字段不被新产品覆盖、跨进程保存测试。产出：新旧配置读法确定。
3. **调色板与对比度口径**：`Palette` 接新浅色 α、深色旧 α；改旧测试并补 t=0/30/50/100 与深色回归。产出：上层 veil 正确。
4. **合成器参数化**：`lift_tone(m)` 接 GammaTransfer 与 ColorMatrix、WucRoot/Gfx 跟踪霜白强度、缓存键含 m；补 m=1 等同旧常量、m=0.15/0.405/0.575 参数、兜底同源、缓存/切模式测试。产出：底层白度可连续变。
5. **live 全链路**：启动初值、热载检测、双补间、卡片/Dock/面板的创建与重建、主题切换全部接上；更新日志与模块注释。产出：桌面实际效果跟手且各表面一致。
6. **主界面与菜单**：状态映射/默认/重置/差量写盘/stream、预览 Gfx、托盘菜单、启动参数与提示文案。产出：UI 控制与预览、桌面、菜单闭环。
7. **真机校准与回归**：按 §6 在真实壁纸与多 DPI 下检查锚点和默认值；只调标定常量或措辞，记录截图/像素估算与结果；再跑相关自动化与手工主路径。产出：可交付验收记录。未通过前不宣称完成。

建议每步结束运行相关 crate 测试（`minicard-core`、`minicard-shell`、`minicard-draw`、`minicard-mainui`、`minicard-bin`、`src-tauri`）；配置跨进程验收保留现有隔离方式，不碰正式用户配置。

## 6. 验收清单

### 6.1 自动化与数值

- [ ] `σ(0)=0`；`σ(5)≈0.2974`、`σ(10)≈0.6390`、`σ(25)=2`、`σ(30)≈2.5948`、`σ(50)=6`、`σ(75)=14`、`σ(100)=30`（浮点容差内），0–100 严格递增；负数/超界夹紧；DPI 125% 时 σ_px=1.25×σ_dip。
- [ ] `m(0)=0.15`、`m(30)=0.405`、`m(50)=0.575`、`m(100)=1`；浅色 `α=0.30m`，深色 `α=0.30t/100`，深色 t=0 仍为 0。
- [ ] 浅色 `m=1` 时 `lift_tone` 与旧 Lift 数值逐位/容差一致（amp=0.12、偏移逐通道相同）；`m=.15` 时 amp=.868、offset 为全量的15%；GammaTransfer 与 ColorMatrix 解析式在多个 m 下输出一致，Alpha 恒等。
- [ ] 旧 Lift 冻结常量测试继续保留；新增 m<1 参数测试。旧 `Palette::new(0).veil.a==0` 等旧断言按新口径更新，不通过缩小常数来蒙混。
- [ ] 新装 `Settings::default().effective_glass_profile()==30/30`，并实际序列化为显式 `glass_profile`；缺字段旧配置 effective 也是30/30；显式挡位往返后不变；越界夹紧；跨进程/分文件保存后玻璃字段不丢、不覆盖其它设置。
- [ ] 状态默认、外观页初始值、恢复默认、恢复后落盘/重启都是30/30；`apply_diff_to_config` 只写确实改动的 profile，不写旧字段。
- [ ] 所有曾直接使用 `settings.glass_alpha`/`glass_blur` 的产品入口已清除；grep 结果只剩兼容定义、迁移/回退测试、探针或明确注释。合成器缓存测试证明只改 m 或只改 σ 都会取到新参数，m 往返切换不会用错缓存。

### 6.2 真机 / UI（须实际观察，不以单测代替）

- [ ] 用同时带细线/图标、渐变、明暗区的壁纸（另测动态壁纸），在100%及至少一个高分缩放档拖动模糊：0 基本清晰；5、10 能区分出越来越轻的柔化；50 清楚看到雾感但大轮廓仍可辨；100 完全糊成色雾。低档不是空滑，50附近不是一拉就满糊，松手无闪窗、重启保持。
- [ ] 浅色白纱在暗、中、亮三种底色上：0 档只带很淡的霜感，仍明显透出壁纸本色与颜色（中性灰模型约143，旧0档约195）；不是清透，也不能回到旧的白底。30档为轻霜白；向右连续加厚；100档与旧最厚档同级。拖到0后等待补间落位，底层提亮也必须退到15%，不能只淡了上层白纱、底层仍全亮。
- [ ] 同一时刻主界面预览、桌面卡、Dock、托盘/右键菜单的浅色材质一致；通知/状态面板如使用白纱也一致。主题浅→深→浅、DPI改变、窗口重建/恢复后仍取当前档位，不退回全亮。
- [ ] 深色玻璃：同档黑纱透明度与旧版一致，没有被淡霜起点带亮；模糊仍按新刻度。文字深浅切换只换墨色，不改白度/模糊。
- [ ] 快速拖动或连续点恢复默认：写盘约25Hz、画面平滑补间，不重建 swapchain、不重启绘制进程；停止后不再持续重绘/重建，无明显卡顿或异常 CPU/内存增长。记录至少一次拖动后的日志/占用观察。
- [ ] 外观页排版仍满足 canonical v4 行/面板几何测试，新提示不截断、不挤压滑轨/数值；四页与原有主题、强调色、Dock等主路径回归通过。

## 7. 风险与未决项

- **无阻塞开工的未决产品问题**：方向、0档淡霜、上端保留最厚、默认30/30均已确认。`m0=0.15` 与曲线是指标合适的起点，最终以真机锚点验收；微调不改变契约。
- 白纱补间期间 m 每帧变化会重建 effect brush；现有 σ 补间实测换 brush 很便宜，但这是新增调用量。若出现掉帧，优先合并同帧 σ/m 参数更新、减少重复重建，不得用关闭补间或跳帧掩盖。
- 薄档对比度下降是已接受取舍，必须同步更新旧文档注释与对比度断言，避免测试和产品口径互相矛盾。
- 旧原始字段与新 profile 并存是刻意的回退兼容；后续维护者不得再直接读取旧字段，否则会造成「UI与预览新刻度、桌面/菜单旧刻度」的分叉。
- 本次不更新版本号、更新说明、安装包或发布清单；是否发布由用户后续决定。
