# Mini Card 执行路线图

> 日期：2026-12-26（Asia/Shanghai）  
> 状态：**已确认；阶段 0 已于 2026-12-27 完成并收口；阶段 1「液态玻璃视觉样张」经多轮用户否决/迭代后，最终以开源镜头原型与用户指定的有色磨砂控制中心参考获用户确认（“感觉差不多了，可以制作计划了”）；阶段 2 生产实现于 2026-12-28 晚获用户授权开工（“开工开工”）：Gate 0 捕获/共享纹理台架实测 GO（有条件，WGC 静置持续送帧等问题见证据报告）、Gate 1 core 纯数学与配方、Gate 2 独立 HLSL + CPU/GPU golden 已通过；2026-12-29 晚回填：Gate 3 运行时 + weather 卡首通完成，并经 4 轮独立验收/复验无阻塞级问题（修复项全部复验通过，证据见 [Gate 3 README](../evidence/liquid-glass-gate3/README.md)）；默认仍是 `classic`、未改用户配置/运行实例。Gate 3 尚未完全关门（拖拽/跨屏、主题切换视觉实拍、悬停按压视觉、动态壁纸/视频、失败注入实跑、30s 预算/soak、release 运行时实跑未做）；Gate 4（九卡全量，第一轮已首通）、Gate 5（Dock，第一轮已首通）、Gate 6（面板/菜单，第一轮 live 面板 + Dock 菜单已首通、壳托盘菜单桥接代码落地未真机实跑）均尚未关门，Gate 7（主界面预览）、Gate 8（收口发布）未开始。**
> 定位：本文只定执行顺序、阶段产出与验收门槛，不替代各专项方案，也不表示任一后续阶段已经开工或通过验收。

## 1. 已确认的主线

```text
基线收尾 → 液态玻璃视觉样张 → 液态玻璃生产实现 → 音乐胶囊 A 部分 → 任务栏接管 B 部分
```

核心决定：

1. **液态玻璃是当前唯一的功能主线。** 目标是先把新材质做成全产品可复用的地基，再在其上增加新的玻璃表面。
2. **液态玻璃先定观感、再做生产实现。** 样张确认前不写生产管线；台架验证不过不按角色铺开。这两道门不能跳过。
3. **音乐胶囊 A 部分排在液态玻璃生产实现与验收之后，直接使用液态玻璃。** 不再先在现有磨砂材质上单独适配一遍。它的动态圆角几何从液态玻璃实现方案阶段就作为表面角色的设计输入。
4. **任务栏接管 B 部分是更后的独立阶段。** 独立开关、默认关闭，不随音乐胶囊一起实施，也不默认纳入最近一次发布。
5. **音乐胶囊草案里尚未拍板的观感/交互默认值不阻塞液态玻璃。** 它们留到音乐胶囊开工前，用样张和真机帧序列一起锁。

## 2. 基线快照（2026-12-26）

- [BUG-001](../bugs.md) 已修复并完成验证，但对应代码与文档改动仍在工作区，尚未提交。
- [BUG-002](../bugs.md) 仍未解决：`cargo xtask test` 默认并行跑全量时，`minicard-core --lib` 进程偶发访问冲突；串行可全绿，根因未定位。
- [液态玻璃视觉效果标准](2026-12-26-liquid-glass-visual-standard.md) 已定稿的是**视觉标准**；尚未制作样张，未写实现方案，未写生产代码。
- [音乐伴随胶囊与任务栏接管](2026-12-26-music-capsule-and-taskbar.md) 仍是**讨论稿**；首期只含音乐胶囊 A 部分，任务栏接管属于后面的独立 B 部分。

以上是写本文时的状态，只作起点记录；后续进度以仓库、验证证据和专项文档为准。

### 当前进度（2026-12-27 回填）

- **阶段 0 已完成。** BUG-001 已单独提交 `81a5a46`；BUG-002 已定位根因并修复，单独提交 `09b5335`，[缺陷账本](../bugs.md)中两条都已打勾并划掉。最终版默认并行 `cargo xtask test` 连续通过（每次 809 passed / 0 failed / 12 ignored），`cargo xtask check` 通过；修复也已通过 `cargo xtask build-release` 重建并重启应用验证。
- **阶段 1 观感已获用户确认，进入阶段 2.1 计划。** 前几轮手写白乳/烟灰/透明强折射均被用户否定；用户建议直接学 GitHub，并给出 liquidglassdesign.com。主代理实际评估并试跑 `@samasante/liquid-glass@0.1.1`（MIT，仅本地原型）等开源项目，最终用户指定“有色磨砂控制中心”图为**主参考**并说“这个效果我感觉可能是最适合我们的”；参考图仅保存于本地 `.oil-ui/liquid-glass-samples/references/primary-control-center-olive.png`，不进发行。最终本地原型 `.oil-ui/liquid-glass-samples/oss-prototype/` 用真实开源 React 镜头渲染 Mini Card 中文卡片/Dock/面板，调成低色散、较深柔焦、轻微 dome/rim+柔和内亮边的安静灰绿/橄榄色玻璃；用户表示“感觉差不多了，可以制作计划了”。**该确认是观感方向/进入计划的批准，不等于生产实现、性能或独立验收通过；最终拟用 Rust 独立实现，不将 React/npm 运行时带入产品，也未改生产 Rust/打包或进入音乐胶囊。** 评估见 `OSS-EVALUATION.md`，阶段2.1方案见 [`2026-12-28-liquid-glass-production-implementation.md`](2026-12-28-liquid-glass-production-implementation.md)（草案待审、未开工）。

### 当前进度（2026-12-29 晚回填）

**一句话**：液态玻璃生产实现已完成 Gate 0–2（通过）与 Gate 3 首通（运行时 + 单张 weather 卡；独立验收 4 轮复验通过，无阻塞级问题）；Gate 3 还差交互/异常/预算实拍才能完全关门，**下一步是补 Gate 3 收尾清单，然后进入 Gate 4 九卡铺开**。

| Gate | 状态 | 证据 |
|---|---|---|
| Gate 0 捕获/共享纹理台架 | **GO（有条件）**：WGC 主屏捕获 + WDA 排除自有 WUC 窗（正对照会递归）+ 中央 D3D11 → NT handle + keyed mutex → 现有 `Gfx`/D2D/WUC；静置自适应 500ms 节流下 10s CPU <0.5% 单核；发现 WGC 静置仍持续送帧、`DirtyRegions` 每帧整屏、keyed mutex 超时返回 `0x102` | [Gate 0 报告](../evidence/liquid-glass-gate0/README.md) |
| Gate 1 `minicard-core::liquid_glass` | **通过**：纯 Rust 光学/配方/策略/质量档/`ShaderUniforms` 192B 契约/`[liquid_glass]` serde 配置（缺省 classic、版本不匹配回退）；19 个单测 | 测试 + [Gate 2/3 报告](../evidence/liquid-glass-gate2/README.md) |
| Gate 2 独立 HLSL + golden | **通过**：自写 `surface_ps/blur_ps/fullscreen_vs/probe_ps` 经 SDK fxc 离线编译嵌入（5 个 CSO，18500B）；真实 RTX 4080 上 16 case 与 CPU 参考逐像素比对，内部/边缘最大差 1 码值、alpha 最大 1、0 超差 | [Gate 2 报告](../evidence/liquid-glass-gate2/README.md) |
| Gate 3 运行时 + weather 卡 | **首通 + 修复复验通过；尚未完全关门**：`LiquidGlassRuntime`（WGC 采集→64×36 变化探针→高斯霜化→表面着色→共享纹理→`Gfx` D2D）、`LiquidHost` 配置灰度（`mode=auto` + `enabled_roles` 含 `card` 才启用，仅第一张 weather 卡）、经典背板保留与回退/重挂；隔离 debug 实例实测：静置 10s `239 到达 / 12 变化 / 12 渲染 / 227 跳过 / 0 busy / 0 回退 / 500ms`，独立复跑 `116 / 1 / 1 / 115 / 0 / 0 / 500ms`；`auto→classic→auto` 热切换恢复液态；遮挡 3.5s 仅 busy 重试 0 回退、露出后重绘；全量测试 832 passed / 0 failed / 12 ignored | [Gate 3 记录](../evidence/liquid-glass-gate3/README.md) |
| Gate 4 九卡全量 / Gate 5 Dock / Gate 6 面板菜单 / Gate 7 主界面预览 / Gate 8 收口 | **未开始** | — |

**2026-12-29 已修并复验的独立验收项**（细节见 Gate 3 README §4）：
1. 旧 `Gfx` 液态消费者阻塞重挂（classic→auto / 失败重试后仍停经典）→ `detach_liquid`/通道身份重挂 + `stop_all` 强制重画；
2. 主题 dirty-only 沿用旧 σ 霜化 / 多表面不同 σ → 霜化按 σ 复用与按需重算；
3. `intensity` 被应用两次 → 只在 `ShaderUniforms::from_recipe` 应用一次；
4. 被遮挡/未消费时 key=1 导致大量超时误回退（N-1）→ 非阻塞 try-lock + busy 保留 dirty，仅非超时硬错误才整类回退；
5. changed 帧遇隐藏/尺寸不符后 dirty 被 `need` 挡死（R-1）→ `have_capture` 门控；
6. 探针仅亮度均值漏色相/局部（R-2）→ 逐格 RGB 4×4 采样点、单格 >0.05 或全屏平均 >0.002（注明采样盲区与误报局限）；
7. 越界 fallback + 待消费 key 环形等待 / 消费端硬错误不可恢复（R-3）→ fallback 态仍非阻塞归还 key；`consumer_failed` 与临时越界分开，仅硬错误 3s 后重建运行时/通道；
8. LUID 校验 + 5s 退避、WDA 先于 `StartCapture` 且校验/失败回退、`register` WDA 失败拒绝、`SetMinUpdateInterval` 失败回退、`last_error` 成功清空等。

**下一步（按顺序）**：
1. **先补 Gate 3 收尾清单（不新增角色）**：① 实拍验证卡片拖拽/跨屏几何跟随、Light↔Dark 主题热切换（Clear 9.5 ↔ Deep 10.5 霜化）、hover 指针湿光与按压既有 D2D 反馈；② 实拍背后普通窗口移动/最小化、动态壁纸/视频；③ 注入回退（WGC 拒绝/捕获关闭/设备丢失/TDR/连续超时/越界）与恢复；④ `recover_card_gfx` 重建后重挂；⑤ 30s 静置 CPU/唤醒 + 交互帧时间/GPU pass 预算复测、30 分钟 soak；⑥ 用户退出正在运行的 `mini-card.exe` 后跑一次完整 `cargo xtask build-release`（当前被其进程锁 `os error 5` 阻塞；隔离目录 native+壳 release 构建已通过）并做 release 运行时实拍。通过后才算 Gate 3 完全关门。
2. **Gate 4（桌面内容卡全部九类）**：按方案 §6 逐卡（TextFirst 密集中文小字为主）调 absorption/frost/edge、9 卡同开/重叠/主题切换/快速更新/对比度门禁；内容系统/D2D 契约不改。
3. **Gate 5（Dock）**：IconFirst 更清透 + 明显水线/指针/拖动高光，底边锚定、邻图标沾光、宽 1000↔1056、命中/层级、整类回退。
4. **Gate 6（通知/音频/网络/电量面板与菜单）**：动态尺寸逐帧跟随、输入法/滚动/滑条、菜单禁用项、弹层与 Dock 互不采样。
5. **Gate 7（主界面玻璃预览）**：主窗保持实色/排版，只预览区同源接入。
6. **Gate 8（收口/发布准备）**：清理 dev 配方/探针、用户文档、许可清单（独立实现无需第三方分发）、性能/回退报告与灰度策略、自动门禁；全部角色通过后才宣称生产液态完成，之后才进入音乐胶囊阶段 3。

**工作树与运行状态（2026-12-29 晚）**：改动均未 commit/push；用户正在运行的 `mini-card.exe`/`minicard-bin.exe` 未被重启或改动，`%APPDATA%\mini-card` 配置未触碰；要预览液态效果需在用户自己的 `settings.toml` 顶层加 `[liquid_glass] mode="auto" recipe_version=1 intensity=1.0 enabled_roles=["card"]` 后重启应用（仅第一张启用的 weather 卡生效；改回 `mode="classic"` 或删除该节即整类回退经典）。接管后建议先 `git diff --check`/`cargo xtask test` 复核，再按上面收尾清单继续。

### 当前进度（2026-12-31 续做回填）

**一句话**：按用户「继续做液态玻璃方案」推进 **Gate 4 第一轮：九类受管桌面卡接入 + 受控合成底首通**；Gate 4 尚未关门，Gate 3 其余收尾项仍未清零；默认配置仍是 `classic`，用户运行中的 release 实例/`%APPDATA%` 未动。

- **九卡接入**：`LiquidHost` 由「仅第一张 Weather」扩为九类受管桌面卡（`MANAGED_CARD_KINDS`，不含独立 `Notify`/Dock 面板）共用单个 `LiquidGlassRuntime`；卡增删/尺寸缩放变化重注册，主题/密度/强度变化走 `update_style`，`Gfx` 重建后立即重挂重画；整卡空态/异常态（`paint_status`）液态帧跳过经典 veil/描边。
- **九卡密度分档**：`minicard-core::liquid_glass::CardDensity::{Dense,Regular,Compact}`（Dense：Disks/Weather/Calendar；Regular：Performance/Clock/Music/Todo；Compact：NetRate/Pomodoro）；九卡全部保持 `TextFirst`，仅对吸收/清晰权重/护栏/边光做有界微调，三档同 `frost_sigma_dip` 共用一次 GPU 霜化。
- **用户指示**：2026-12-31「鼠标移上去不用加高光」→ 卡片不再向液态 shader 传指针/悬停强度（不调用 `set_interaction`，无液态湿润光斑/指针高光）；`Gfx.hover` 仅保留既有 D2D 前景控件态。
- **实跑**：真实交互桌面会话，隔离 debug live + 非产品合成色块底（避免把用户私有桌面画面入库）九卡同开：Clear 10s `106 到达 / 1 变化 / 9 渲染 / 9 注册表面 / 105 跳过 / 0 busy / healthy / 0 回退 / 500ms`；Deep 8s `114 / 1 / 9 / 9 / 113 / 0 / healthy / 0 / 500ms`；9 张卡面均落盘、四角 alpha=0、白字清晰、色相随背景；WGC 捕获帧无自有窗。详见 [Gate 4 第一轮记录](../evidence/liquid-glass-gate4/README.md)（含 Light/Clear、Dark/Deep 九卡总览与逐卡帧）。
- **验证**：core `liquid_glass` 20 passed（新增九卡分档/九卡亮底护栏）；shell GPU golden 新增六例密度分档 Clear/Deep 与 CPU 参考比对通过（max RGB 差 1、alpha 0、超差 0）；bin `liquid_host` 3 passed；`card_chrome` 4 passed；release `cargo check` 0 warning。`cargo xtask test` 受测试桌面固有环境探针阻塞（`minicard-bin` 2 项：可见 explorer 窗口集合、AUMID 图标缓存 `os error 183`；`minicard-core` 回收站图标提取失败），其余已跑包通过；这些失败与本轮液态改动无关，但 **本轮不能宣称全量 `cargo xtask test` 全绿**。
- **Gate 4 未关门**：真实壁纸/照片/文档/动态视频的九卡实拍与最差可读性测量、拖拽/跨屏/混合 DPI/重叠遮挡、主题运行中热切换、`recover_card_gfx` 实跑、30s 预算/交互帧预算/30 分钟 soak、release 运行时实拍、独立复验均待做；Gate 5 Dock / Gate 6 面板菜单 / Gate 7 主界面预览 / Gate 8 收口仍未开始。下一步先在真实桌面复核九卡观感与可读性，再补上述门槛。

### 当前进度（2026-12-31 续做回填 · Gate 5 Dock 第一轮）

**一句话**：按用户「继续做液态玻璃的下一步」推进 **Gate 5 第一轮：Dock 玻璃条以 `SurfaceRole::Dock`（IconFirst）接入现有运行时 + 受控合成底 10 表面（九卡 + Dock）首通**；Gate 5 尚未关门，Gate 4/Gate 3 其余收尾项仍未清零；默认配置仍是 `classic`，用户运行中的 release 实例/`%APPDATA%` 未动，改动未 commit。

- **Dock 接入**：`enabled_roles = ["card","dock"]` 时九卡 + Dock 10 表面同开；`["card"]` 时 Dock 保持经典 WUC（已隔离验证）；`["dock"]` 仅 Dock 走液态。Dock 用固定最大条宽纹理（`bar_w_max × bar_h`）+ 活动条矩形（`active_rect_px`，随悬停 `ease` 居中展开）；`ShaderUniforms` `g1.xy`=活动半宽高、`g11.xy`=活动中心、`g0.xy`=纹理尺寸，HLSL 重编嵌入；`LiquidSurfaceSpec` 新增 `offset_px / active_rect_px / capture_shift_px`；`Gfx::set_liquid_destination_dip` 只把纹理铺到窗口底部玻璃条；Dock 液态激活时跳过经典 veil/描边。
- **指针/拖拽高光**：卡片仍不驱动液态高光；Dock 在指针压在条内或拖拽排序时把窗内 DIP 指针/`press` 转为纹理物理 px 送 `set_interaction`，驱动 Dock 配方已有的水线/倒角 boost 与指针湿润光斑/镜面；交互值不变不调用/不 signal。
- **运行时修复**：Dock σ（8.0/9.0）与九卡 σ（9.5/10.5）按 σ 排序分组共享霜化（10 表面每变化帧 2 次 blur）；先 Acquire 成功再 blur；Dock 完全下潜（`slide≈1` 且不可交互）撤销表面、回浮重新注册；`stats.txt` 新增 `frost_blur_passes / style_updates / interaction_updates`。
- **实跑**：隔离 debug + 受控合成底（安全裁切，不含真实桌面）10 表面：Clear 8s `145 到达 / 2 变化 / 20 渲染 / 10 注册表面 / 143 跳过 / 4 霜化 pass / 0 样式更新 / 0 交互更新 / 0 busy / healthy / 0 回退 / 500ms`；Deep 7s `134 / 2 / 20 / 10 / 132 / 4 / 0 / 0 / 0 / healthy / 0 / 16（末次变化后退出未落回 500）`；10 份呈现帧落盘。悬停 `MC_DOCK_DEMO=820` 活动条实测 1273→1325 px（+52 px 居中，固定纹理满宽 1325），纹理 y 0..170 全透明；`surface_renders=54 / frost_blur_passes=3 / producer_timeouts=31`（动画期 busy 重试，0 回退）；拖拽 `MC_DOCK_DRAG=2:600` 呈现帧显示图标抬起，`surface_renders=31 / producer_timeouts=17`；全屏前台触发 AutoHide 后静置 9 表面 / 1 次霜化 / 0 busy。详见 [Gate 5 第一轮记录](../evidence/liquid-glass-gate5/README.md)。
- **验证**：core `liquid_glass` 22 passed（新增活动矩形 uniforms/等价小表面逐像素测试）；shell `liquid::tests` 6 passed（新增 4 例 Dock 活动矩形 GPU golden：静止/半展开+指针/全展开+拖拽/Clear×Deep×DPR1.25，原 5 项保持通过）；bin `liquid_host` 5 passed（新增 Dock 布局/规格/交互/回退单测）；`minicard-cards dock` 35 passed；release `cargo check` 0 warning；`cargo check -p minicard-bin --features dev-hooks` 通过。未重跑全量 `cargo xtask test`。
- **Gate 5 未关门**：真实壁纸/照片/视频观感与参数标定（沿用 Gate 1 Dock 配方，指针光斑半径约 17.6px 是否加大待实拍）、真实鼠标悬停/拖拽/点击/弹层锚点逐帧实拍、四档图标尺寸与 100%–200% DPI/多屏/混合 DPI、Dock 重建首帧、自动避让滑入滑出逐帧视觉、性能预算（30s 静置/交互帧/GPU p95/动态背景/30 分钟 soak）、Dock 失败注入、release 运行时实拍与独立复验未完成。Gate 3/4 其余收尾项与 Gate 6–8 仍未完成；下一步在真实桌面复核 Dock/九卡观感与可读性，补真实鼠标/DPI/多屏/性能门槛与独立复验后再进入 Gate 6。

### 当前进度（2026-12-31 续做回填 · Gate 6 面板与菜单第一轮）

**一句话**：推进 **Gate 6 第一轮：live 通知/音频/网络/电量面板（`SurfaceRole::Panel`）与 Dock 右键菜单（`SurfaceRole::Menu`）接入同一运行时 + 壳托盘菜单桥接代码**；受控合成底 Clear/Deep 实拍与 GPU golden 通过；Gate 6 尚未关门，Gate 3/4/5 其余收尾项仍未清零；默认配置仍是 `classic`，用户运行中的 release 实例/`%APPDATA%` 未动，改动未 commit。

- **面板接入**：`enabled_roles` 新增 `panel`（通知/音频/网络/电量，`Panel / TextFirst`，Light→Clear、其它→Deep），只在面板可见/开合动画中注册。通知面板用整窗 360×460；音频/网络/电量用**固定最大高度纹理（360/360/140 DIP）+ 底部活动矩形**：当前窗口高映射到纹理底部，高度变化走 `update_style`（`offset_px` 也变成样式项），运行时越界只检查活动矩形；`Gfx::set_liquid_bottom_anchored` 底边对齐、`Gfx::set_liquid_keep_on_resize` 让面板原地 `resize` 保留液态消费者；`liquid_host.sync` 返回 `need_push` 让面板新帧到达后立即补画。音频/网络/电量 `paint_inner` 液态帧跳过经典 veil/外描边（通知面板经 `card_chrome`）。
- **Dock 右键菜单**：`minicard-menu` 新增 `MenuLiquidHost / MenuLiquidSession / set_liquid_host` 桥接；`show_with_size` 建窗 → 挂接 → Show → 等首帧（≤60ms）→ 模态 → 关闭注销；`paint_sheet` 液态帧跳过 62% 暗纱与 1px 描边，hover/禁用项降权/danger 红字/排版不变。live 用 `LiveMenuLiquidHost` + 每拍发布共享状态（`menu` 角色启用才生效）。
- **壳托盘菜单**：`LiquidGlassRuntime::start_for_menus()`（不批量设全进程 WDA，只对 `register()` 的新表面设 WDA）+ `tray_menu_native::prepare_for_config` 幂等启停 + `ShellMenuLiquidHost`；每次右键前按配置检查，首次启用才创建运行时（不占默认/未用场景）。规格单测 + ignored 真实桌面冒烟通过（壳进程运行时启动 → 168×76 菜单经桥接渲染液态 ≥1 帧 → Esc 关闭注销 → classic 释放运行时；与用户运行中的 live 进程并存）。**真实托盘图标入口与完整壳集成未实跑**。
- **dev-hooks**：新增 `MC_DOCK_MENU="<x_dip>,<y_dip>[,<hold_ms>]"` 自动派发 Dock 右键并延时 Esc 收起，用于无人值守菜单取证（不移动真实鼠标）；面板继续用 `MC_AUX_SCRIPT` 打开。
- **实跑**（隔离 debug + 受控合成底，`enabled_roles=["dock","panel","menu"]`）：Clear 面板序列 9s `235 到达 / 4 变化 / 9 渲染 / 2 在册 / 231 跳过 / 8 霜化 / 0 样式更新 / 0 交互更新 / 1 busy / healthy / 0 回退 / 500ms / last_error 空`；Deep `129 / 2 / 5 / 2 / 127 / 4 / 0 / 0 / 0 / healthy / 0 / 16`；网络 Clear 99/1/2/2、Deep 101/1/2/2，电量 Clear 103/1/2/2、Deep 102/1/2/2；Dock 菜单（1s 后 Esc）Clear 85/2/3/1、Deep 87/2/3/1（退出时菜单已注销、Dock 在册）。角色关闭 `["dock"]` 时面板/菜单均保持经典、无对应 dump 文件。面板/菜单呈现帧落盘（通知 360×460、音频 340×326、网络 340×306、电量 300×108、菜单 140×108）；证据图只归档安全合成底裁切，**网络页画面含真实 Wi-Fi 名称未归档**。详见 [Gate 6 第一轮记录](../evidence/liquid-glass-gate6/README.md)。
- **验证**：core `liquid_glass` 22 passed；shell GPU golden **7 passed**（新增 `golden_panel_and_menu_gate6_variants_match_cpu_reference` 8 例，内部/边缘 maxRGB ≤1、alpha ≤1、超差 0/0）；bin `liquid_host` **8 passed**（新增 3 项）；`minicard-cards` 219 passed / 2 ignored；`minicard-menu` 13 passed / 1 ignored；`mini-card` `tray_menu_native` 8 passed / 1 ignored，ignored 冒烟 `smoke_tray_liquid_menu_registers_renders_and_disables` 实跑 1 passed；release `cargo check -p minicard-shell -p minicard-bin` 0 warning；dev-hooks 与 `mini-card` check 通过。未重跑全量 `cargo xtask test`。
- **Gate 6 未关门**：真实壁纸/照片/视频观感与可读性标定、网络页列表↔密码页/数据行数变化的高度补间逐帧实拍、真实鼠标交互/IME/滚动/失焦、Disabled 项与边缘菜单、100%–200% DPI/多屏、真实托盘图标入口/完整壳集成实跑（首次创建耗时、常驻占用、双进程 WGC 不自采样/不影响 live 捕获）、性能预算/失败注入/soak/release 实拍/独立复验未做；Gate 3/4/5 收尾项与 Gate 7/8 仍未完成。下一步在真实桌面复核面板/菜单观感与可读性，补动态高度/真实交互/托盘路径实跑与独立复验后再评估 Gate 7。

### 当前进度（2027-01-01 回填 · Gate 3–6 工程加固轮）

**一句话**：用户指示「继续做吧 我们视觉效果最后再调整好了」——本轮只做非视觉门槛：故障注入回退/恢复、性能计量实测与优化、壳进程真实托盘菜单入口实跑。**Gate 3–6 仍未关门；渲染线程静置 0.347% 单核、Dock 悬停 CPU p95 0.60ms、GPU p95 0.025ms 均通过；整应用 0.5% 静置绝对值受既有九卡动画基线（classic 也 ~9–11%）拖累未达；默认仍 `classic`，改动未 commit，用户 release 实例/`%APPDATA%` 未动。**

- **改动**：`LiquidGlassRuntime` 新增 debug/dev-hooks 专用 `MC_LIQUID_INJECT`（`start-fail-once` / `register-fail-once` / `die-after-renders:N` / `consumer-fail-once`，one-shot）、`MC_LIQUID_PERF=1`（D3D11 timestamp query 量 GPU pass p50/p95/max；在拿到首个 key 后开始计时，`End(t1)` 后立即 `Flush`；release 不启用不累积）、`runtime_thread_cpu_ms`（`GetThreadTimes` 隔离量渲染线程 CPU）与 `MC_LIQUID_STATS_ONLY=1`（只写 stats.txt 不落画面帧）；静置满 5s 后 `SetMinUpdateInterval` 500→1000ms；静置帧直接从 WGC 帧纹理建 SRV 做探针，不再每帧整张 1920×1080 `CopyResource`，仅 changed 时拷入 `capture_tex`（不可作 SRV 时回退旧路径）。壳进程初始化 `minicard_shell::log`（修复托盘菜单日志在壳进程丢失），仅 debug 新增 `MC_TRAY_MENU_DEMO` / `MC_SHELL_EXIT_AFTER_MS` 验收钩子；`tests.rs` 新增手动 ignored GPU 性能探针。
- **故障注入实跑**（隔离 release+dev-hooks、受控合成底、gate5-config 九卡+Dock 10 表面，14s）：四种注入均按预期回退经典并在 5s 退避后恢复（消费端硬错误先走 3s 宽限），最终均 `surfaces_registered=10 / surface_renders=10 / healthy=true / fallback_surfaces=0 / last_error 空 / cur_interval_ms=1000`。
- **性能实测（最终）**：
  - 口径修正：首轮 GPU p95 8.73ms 是 `End(t1)` 未立即 Flush 把帧间隔计入耗时；修正后与离屏微基准（Dock 1325×170 `surface_ps` p50 0.015/p95 0.056ms；1080p 两次高斯霜化 p50 0.401/p95 0.664ms）同量级。
  - Dock 连续悬停 15s（`MC_DOCK_SWEEP=1`，68 渲染/83 样式更新）：运行线程 CPU 单拍 `p50=0.119 / p95=0.604 / max=3.705ms`（p95 <2.0ms）；GPU 液态 pass `p50=0.012 / p95=0.025 / max=2.058ms`（p95 <4.0ms；max 为首帧含 2 次霜化的 10 表面首渲）。
  - 静置 30s（5s→23s 窗口）：`frames_arrived 90→109`（1.06/s，`cur_interval_ms 500→1000`）、`frames_changed 1→1`、`surface_renders 10→10`、`frost_blur_passes 2→2`、0 busy/0 回退/healthy；**渲染线程自身 CPU 62.5ms/18.006s = 0.347% 单核（≤0.5% 预算）**。进程整体九卡+Dock 约 8.6–11.2% 单核（classic 基线同样高：九卡约 63 次/s 重绘、主循环 busy 5.8–6.2%），§7.1 整应用 0.5% 绝对值属既有基线问题未达。
  - 探针优化回归（每 900ms 换色 9s）：`frames_changed=10 / surface_renders=100 / frost_blur_passes=20 / healthy=true / fallback=0`，无漏检。
- **壳真实托盘入口**：隔离 debug 壳（`MC_ALLOW_MULTI=1` + `enabled_roles=["menu"]` + `MC_TRAY_MENU_DEMO=2200,1200`）实跑真实 `WM_APP_TRAY → on_tray_callback → tray_icon_rect → toggle → run_blocking`：菜单表面模式运行时启动 → 真实托盘图标矩形锚点 `cx=1540 bottom=116` 168×76 DIP → 注册液态菜单并渲染（`renders=2 / blur_passes=2`）→ Esc 关闭注销（`registered=0 / fallback=0 / healthy=true`）→ 正常退出码 0；用户 release 实例仍在跑。`producer_timeouts=94` 为模态期 busy 重试（非失败）。入口为同路径消息模拟（非物理鼠标点击）。
- **非 dev release 冒烟**：隔离 target 构建 `cargo build --release -p minicard-bin --locked`（不带 dev-hooks，不覆盖 `target/release` 正式产物）+ 受控合成底 + `gate5-config` 跑 10s：日志显示运行时启动与 10 表面共享采集，退出码 0，无回退/失败/线程退出；未做 release 像素实拍/观感。
- **自动化**：core `liquid_glass` 22 passed；shell `liquid::runtime` 1 passed、GPU golden `liquid::tests` 7 passed / 1 ignored（手动性能探针实跑 1 passed）；bin `liquid_host` 8 passed；mini-card `tray_menu_native` 8 passed / 1 ignored；release `cargo check` 0 warning；dev-hooks / mini-card check 通过；未重跑全量 `cargo xtask test`。
- **证据**：[Gate 3–6 工程加固轮](../evidence/liquid-glass-gate3-6-hardening/README.md)（注入日志与统计、微基准/交互/静置性能统计、探针回归、壳托盘日志、release 冒烟日志）。下一步：继续非视觉门槛（30 分钟 soak、DPI/多屏、动态高度实拍、独立复验）与既有九卡动画基线降频；视觉观感/参数标定按用户指示留到最后统一调整。

### 当前进度（2027-01-01 回填 · Gate 7 主界面预览第一轮 + Gate 8 收口/发布准备）

**一句话**：按用户「一直做到 Gate7/8 做完」推进：Gate 7 主界面预览第一轮落地（`preview` 角色、主窗实色不变、Desk 卡堆/Dock 预览条同源液态、关闭角色仍经典、隔离 debug 壳首帧经典→后继液态对比帧/统计/指针交互实证）；Gate 8 收口/发布准备完成文档、清理审计、灰度与回退策略、性能/门禁汇总。**真实壁纸/视频人工观感、30 分钟 soak、DPI/多屏、物理鼠标/IME、独立复验仍未做，Gate 3–7 未完全关门，Gate 8 未宣称生产液态完成/未发布；默认仍 `classic`，改动未 commit，用户 release 实例/%APPDATA% 未动。**

- **Gate 7 改动**：core `SurfaceRole::Preview`（与 Card 同配方，serde `"preview"`）；`Gfx` 多预览消费者 `bind_preview_liquid/draw_preview_liquid`（复用 `pump_liquid_consumer` keyed mutex/回退逻辑，成功铺上时 `card_chrome`/Dock `paint_inner` 跳过经典 veil，失败逐卡保持经典）；mainui 预览 key + `paint_card`/Dock 预览条铺液态钩子；壳进程 `native_main/preview_liquid.rs` 宿主（Desk 最多 3 张可见卡 `Preview+CardDensity`、Dock 预览条 `Dock`；偏移/主题/密度走 `update_style`，仅纹理尺寸重建；指针 `set_interaction`；40ms timer 只在 serial/fallback 更新时重画；隐藏/离开预览页/关闭角色停运行时并恢复主窗 WDA）；`tray_menu_native` 壳运行时作用域 `MenuOnly`/`PreviewAll` 协调（菜单模态期不切换，5s 退避）。
- **Gate 7 实证**（隔离 debug 壳 + 非产品合成底主窗帧，不碰用户配置）：Desk 页期望 2 个预览表面，`frames_arrived=12/changed=1/surface_renders=2/frost=1/producer_timeouts=0/healthy=true/fallback=0`，主窗首帧经典→后继液态（`desk_classic_first_frame.png`→`desk_liquid_frame.png`，另归档 336×168 纯液态卡纹理）；Dock 页（`MC_MAINUI_PAGE=dock`）1 个表面 `surface_renders=1/frost=1/healthy=true/fallback=0`（`dock_classic_first_frame.png`→`dock_liquid_frame.png`）；指针 `WM_MOUSEMOVE` 注入 5 点 `interaction_updates=10/surface_renders=53`；关闭 `preview` 角色（`enabled_roles=["card"]`）无预览运行时/统计，主窗经典路径不变；真实桌面会话复跑 2 次出帧正常（仅统计入库）。**已知边界**：`PreviewAll` 的 WDA 为窗口级全局属性，预览开启且主窗可见期间 live 的 WGC 也看不到主窗（停预览/隐藏/离开预览页恢复），需最终验收确认。
- **Gate 8 收口/准备**：dev 探针/配方/落盘/台架钩子全部仅 debug/dev-hooks/测试；隔离非 dev release 构建与字符串扫描审计（结果见 Gate 8 记录）；根 README 增补可选液态玻璃配置/回退与限制说明；`docs/development.md` 记录 `preview` 角色/壳运行时作用域；性能/回退报告、灰度顺序 `card → dock → panel → menu → preview`、许可清单（无新增第三方依赖/独立实现）与证据索引汇总于 [Gate 8 记录](../evidence/liquid-glass-gate8/README.md)。未改版本号/未打包/未发布/未 commit。
- **自动化**：core `liquid_glass` 22 passed；mainui `liquid_preview_keys` 1 passed；shell GPU golden `liquid::tests` 7 passed / 1 ignored；bin `liquid_host` 8 passed；mini-card `tray_menu_native` 8 passed / 1 ignored；release check 0 warning；未重跑全量 `cargo xtask test`（既有环境探针）。
- **仍未关门/发布前外部验收**：真实壁纸/照片/视频人工观感与可读性（按用户指示留最后）、30 分钟 soak、DPI/多屏/混合 DPI、真实鼠标/IME/滚动/失焦、动态高度补间逐帧、release 像素实拍、独立复验、`cargo xtask test` 环境探针清理；整应用 0.5% 静置绝对值受既有九卡动画基线拖累未达；Gate 7 WDA 边界待确认。

## 3. 分阶段执行

### 阶段 0：基线收尾与测试门禁（2026-12-27 已完成）

**目的**：让后续每一批开发都从干净、可信的基线出发。

1. 把 BUG-001 的代码修复、缺陷记录与索引更新单独收口提交，不和新方案或后续功能混成一批。
2. 定位 BUG-002 的根因，让默认并行全量测试可重复全绿。根因未明前，不把偶发崩溃当噪声；临时串行只能是明确记录的缓解手段，不能冒充已修复，也不能悄悄降低门禁。

**退出门槛**：BUG-001 已收口；BUG-002 已定位并修复，或已有经用户确认的显式门禁方案与继续追查项。

### 阶段 1：液态玻璃视觉样张（定观感门）

**目的**：在投入生产管线之前，用真实渲染帧把「看起来必须是什么样」变成用户和评审都能直接确认的样张与数值。

1. 严格按[视觉标准 §4、§6](2026-12-26-liquid-glass-visual-standard.md#L51-L140)制作只用于定观的本地样张/实验原型，覆盖固定评审场景 A/B/C/D，以及各表面角色的观感起点。
2. 把标准里的起始范围锁成具体数值：主体霜度、折射带宽度与峰值位移、通道错位、高光与内阴影、自动适应、指针与按压响应。
3. 留齐证据：目标尺寸 100% 原始帧、关键部位 200% 放大与差分、动效关键帧或实际交互序列、静置观察；由未参与制作的独立评审按标准复评。
4. 样张过程文件留在本地任务区，不当作产品代码或发版资产。

**退出门槛**：用户明确确认样张观感，并有独立评审记录；随后才允许编写生产实现方案。观感未过就继续改样张，不得用「先写出来再看」跳过此门。

**当前状态（2026-12-29 晚）**：阶段 1 已关闭；用户于 2026-12-28 晚授权开工，生产实现进度、证据与下一步见上文「当前进度（2026-12-29 晚回填）」（Gate 0–2 通过、Gate 3 首通并修复复验通过、Gate 3 收尾与 Gate 4+ 待做）。

### 阶段 2：液态玻璃生产实现（先计划 → 台架验证 → 再铺开）

#### 2.1 正式实现方案

样张确认后，先写独立的生产实现方案，至少定清：

- 桌面采集 API、自研着色器与编译方式、交换链与呈现路径；
- 多窗口/多进程的数据流、自采样防护、多显示器与 DPI 处理；
- 可量化的性能预算：静置低唤醒、指针移动、按压与展开动画期间的帧时间/资源上限；
- 不可安全采集或设备异常时的自动整类回退触发条件、恢复路径与验收方式；
- 原白纱/模糊滑杆等经典磨砂兼容项的保留、隐藏或迁移决定；
- 各表面角色的配方档位、上线顺序与逐角色验收口径；
- 表面几何契约：材质按当帧圆角矩形 `(x, y, w, h, radius)` 工作，前景文字与图标不参与变形。**音乐胶囊必须作为未来的动态尺寸表面角色纳入设计输入**，不能只按固定尺寸卡片设计。

#### 2.2 台架验证门

先在目标机器上打通并测量「真实桌面采集 → 自研着色器折射/色散/高光 → 交换链呈现」，覆盖性能预算及受保护内容、捕获被拒、远程/会话限制、GPU 设备丢失等回退路径。

**门槛**：达到实现方案写明的帧时间、资源与画面稳定指标，回退可自动生效并可恢复。不通过就停在这里，回到实现方案或样张复评；不得靠铺开更多表面掩盖问题。

#### 2.3 核心管线与首个代表角色

先让核心管线和一个代表表面端到端通过功能、画面与性能验收，证明同一套光学模型能稳定工作，再扩展角色。

#### 2.4 按角色铺开

默认顺序：**桌面内容卡 → Dock → 通知/音频/网络/电量面板 → 托盘与 Dock 菜单 → 主界面玻璃预览**。实现方案可细化或合并相邻小步，但不能跳过未被验收覆盖的角色，也不能提前带入音乐胶囊。

每个角色都必须用真实桌面/真实卡片测量，不允许只交静态效果图。回退时整类生效，不允许一部分表面保留旧灰板却宣称统一完成。

#### 2.5 总验收

- 所有已纳入的角色均按视觉标准通过 A–D 场景验收、独立复评与对比度/排版零回归检查；
- 留下自动化门禁、隔离实拍测量、动效序列、帧时间/资源数据与未取证边界；
- 形成正式验收记录；现有磨砂材质只作为自动回退保留，不冒充液态效果已在该环境生效。

**退出门槛**：液态玻璃生产实现通过验收并形成记录，表面角色接口稳定。此前不进入音乐胶囊正式实现。

### 阶段 3：音乐胶囊 A 部分

**前置**：阶段 2 通过验收。

1. 开工前把[音乐胶囊草案](2026-12-26-music-capsule-and-taskbar.md)升级为定稿：锁定 Dock 关闭时停用还是回退、右侧空间不足时的降级形态，以及样张后确定的圆角、时长、弹簧与换场阈值等。任务栏相关的待确认项留到阶段 4，不混入本期。
2. 首期实现**直接运行在液态玻璃材质上**，不再按现有磨砂材质单独配色或定稿；音乐胶囊作为液态玻璃的一个动态表面角色接入，圆角矩形、背板、光学层与文字层同帧使用同一几何。
3. 仍按音乐方案内部顺序推进：**M1 纯布局样张 → M2 状态机与纯逻辑 → M3 并排与窗口集成 → M4 连续帧与回归**。其中 M1 的收起/半开/展开样张以液态玻璃呈现；M3 接通 Dock 当前实际条几何、让位、原地变高与液态玻璃角色渲染。

**退出门槛**：M1–M4 全部通过，收起/展开/折返/切歌/命中/主题/DPI/多屏/自动隐藏等验收与动画帧间隔记录齐全；胶囊在液态玻璃下无旧帧、文字叠影或文字被光学变形。不包含任务栏接管 B 部分。

### 阶段 4：任务栏接管 B 部分

**前置**：阶段 3 完成，Dock 与音乐伴随胶囊已稳定。B 部分可整体延后，不阻塞 A 部分交付。

按[音乐胶囊与任务栏方案 §4](2026-12-26-music-capsule-and-taskbar.md)作为独立开关的 Shell 集成功能推进，默认关闭。路线已确认为**学习思路、独立实现**：不复制或逐行改写 MacDock 源码，不注入、不修补原生任务栏。内部顺序：

1. 状态保存与恢复先行：正常退出、panic/受控失败、残留标记恢复、独立恢复命令与失败提示。
2. 最小隐藏/恢复闭环：隔离测试环境先验，默认不进日常桌面试错。
3. 自建 AppBar 工作区预留：最大化、自动隐藏、主副任务栏与多显示器。
4. 原生入口替代评估：开始菜单、搜索、托盘图标、时钟日历、音量/网络/电池、显示桌面等逐项列清；通知/音频/网络/电量四个弹层按「能力迁移」处理，先保留复用，新入口通过回归才撤旧壳。
5. 托盘接管最后单列：是否纳入顶部菜单栏与第三方托盘、首版开关默认等未决项在开工前确认；出现兼容问题可关闭接管回到系统任务栏。

**退出门槛**：正常与异常路径都能恢复原生任务栏；功能开关默认关闭；替代入口逐项有结论；是否随某次发布由用户单独决定。

## 4. 并行边界与停止规则

- **可以并行**：音乐胶囊的纸面决策可随时讨论；独立评审可在样张/实现就绪时并行进行。BUG-002 的测试基础设施排查已随阶段 0 收口，不再占用并行轨道。
- **不允许同时开工**：阶段 2 的生产实现与阶段 3 的音乐胶囊实现。前者要一次性收进新表面需求，后者要长在稳定材质上；同时推进会重新引入两遍适配与返工。
- **样张未过**：停留在阶段 1 迭代样张，不写生产代码。
- **台架未过**：停在阶段 2，不全面铺开；是否调整技术路线由用户根据实测证据决定。不得静默把音乐胶囊改回旧磨砂先做——那等于推翻本文已确认的顺序，需要重新拍板并记入决策记录。
- **阶段 2 未整体验收**：不把音乐胶囊提前塞进某一角色的施工中。

## 5. 决策记录

| 日期 | 决定 | 说明 |
|---|---|---|
| 2026-12-26 | 执行顺序定为「收尾止血 → 液态玻璃视觉样张 → 液态玻璃生产实现 → 音乐胶囊 A → 任务栏接管 B」 | 用户确认：先把液态玻璃做成全产品地基，避免音乐胶囊先在旧材质上做一遍、之后返工。 |
| 2026-12-26 | 音乐胶囊 A 首期直接使用液态玻璃 | 取代音乐草案原先「当前阶段先用既有磨砂材质、后续再接入」的过渡表述；音乐草案 §3.5 与 M1/M3 已同步修订。 |
| 2026-12-26 | 保留两道硬门：样张经用户确认才进生产；台架可行才按角色铺开 | 来自液态玻璃视觉标准；是路线成立的前提，不因进度压力跳过。 |
| 2026-12-26 | 任务栏接管放最后，独立开关默认关闭 | 音乐草案已确认走独立实现路线；B 部分不随音乐胶囊或最近一次发布捆绑。 |
