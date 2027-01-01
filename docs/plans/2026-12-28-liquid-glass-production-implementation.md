# Mini Card 液态玻璃生产实现方案（阶段 2.1）

> 日期：2026-12-28（Asia/Shanghai）  
> 状态：**已获用户授权开工（2026-12-28 晚）；2026-12-29 晚回填进度见 §10，2026-12-31 续做进度见 §10.4，Dock 第一轮见 §10.5，面板/菜单第一轮见 §10.6，2027-01-01 工程加固轮见 §10.7，Gate 7 主界面预览第一轮见 §10.8，Gate 8 收口/发布准备见 §10.9。** Gate 0 台架实测 GO（有条件；[证据](../evidence/liquid-glass-gate0/README.md)）、Gate 1（`minicard-core::liquid_glass`）与 Gate 2（独立 HLSL 嵌入 + CPU/GPU golden；[证据](../evidence/liquid-glass-gate2/README.md)）已完成并通过；Gate 3 运行时 + weather 卡首通完成，并经 4 轮独立验收/复验无阻塞级问题（[记录](../evidence/liquid-glass-gate3/README.md)）。**Gate 3 尚未完全关门**：拖拽/跨屏、Light↔Dark 主题视觉实拍、动态壁纸/视频、失败注入实跑、30s 预算/30 分钟 soak、完整 release 运行时实拍未做（hover 液态高光已按用户 2026-12-31 指示移除，改为不驱动）；Gate 4（九卡）已做第一轮代码接入 + 受控合成底实拍（[Gate 4 第一轮记录](../evidence/liquid-glass-gate4/README.md)，尚未关门）；Gate 5（Dock）已做第一轮代码接入 + 受控合成底实拍（[Gate 5 第一轮记录](../evidence/liquid-glass-gate5/README.md)，尚未关门）；Gate 6（面板/菜单）已做第一轮：live 通知/音频/网络/电量面板 + Dock 右键菜单液态接入与受控合成底实拍，壳托盘菜单桥接代码 + 单测落地但未真机实跑（[Gate 6 第一轮记录](../evidence/liquid-glass-gate6/README.md)，尚未关门）；Gate 7（主界面预览）、Gate 8（收口发布）未开始。**施工记录（与原文假设的差异）**：Gate 0 实测本机 WGC 静置仍持续送帧、`DirtyRegions` 每帧报整屏、`AcquireSync` 超时返回正数 HRESULT `0x102`；Gate 3 据此改用 `MinUpdateInterval` 500ms↔16ms 自适应 + GPU 端 64×36×4×4 采样派生摘要探针（仅回读「有没有变」，不读回画面原文、不落盘/日志），作为对 §4.2「生产关闭读回」的唯一最小例外（按用户“继续”采纳）。阶段 1 的最终观感方向已获用户认可（“感觉差不多了，可以制作计划了”）。
> 主视觉参考：本地任务区 `.oil-ui/liquid-glass-samples/references/primary-control-center-olive.png`（用户指定，仅研究、不进发行）。开源学习原型：`.oil-ui/liquid-glass-samples/oss-prototype/`，基于 `@samasante/liquid-glass@0.1.1`；最终拟用 Rust/HLSL 独立实现，不把 React/WebView/npm 运行时带入产品。

## 1. 背景与目标

Mini Card 是纯 Win32 + Rust 原生自绘桌面卡片/Dock，坚持零 Tauri/WebView2 依赖。当前生产玻璃由 `minicard-shell` 的 WUC `CreateBackdropBrush` + GaussianBlur + Lift/Darken 色调曲线完成，是实时、低占用的经典磨砂；旧 `minicard-draw::glass` 的 GDI BitBlt/CPU 模糊仅用于探针/历史，不可用作生产主路径。

用户最终选定的视觉目标不是“满屏彩虹、强透镜揉字”，也不是第一轮的白乳中心+透明边，而是 **iOS 控制中心式的有色磨砂液态控件**：自然柔焦背景上，整块玻璃继承背景色相与明暗（绿植上呈灰绿/橄榄绿，蓝色背景上应呈冷蓝灰），细节被柔和融化但颜色鲜活；边缘是干净柔亮水线和淡倒角，白色图标/文字清晰，整体安静、有厚度而不喧闹。参考站中的强折射圆镜/气泡只用于理解光学模型，不作为卡片默认强度。

**完成后应能做到**：用户在支持的 Windows 设备上打开 Mini Card，卡片、Dock、面板、菜单均呈现上述真实随壁纸/背后窗口变化的液态玻璃；交互时高光/轻微折射顺滑，静置低唤醒；任一采集或 GPU 条件不满足时整角色自动回到现有经典磨砂，不黑窗、不清空壁纸。

## 2. 范围、非目标与已确认边界

**范围内**：生产级实时桌面采集/降级、独立 HLSL 液态光学、纯 Rust 配方与自适应、与现有 WUC/Gfx/D2D 前景的集成、配置/迁移、真实角色分阶段上线、性能与可读性门禁、取证文档。

**非目标**：不改音乐胶囊或任务栏接管（阶段 3/4）；不重写卡片/字体/D2D 内容系统；不引入 WebView/React/npm 运行时；不引入 WebGPU/wgpu 新渲染栈；不把 OSS 原型代码或参考图打进发行；不承诺 macOS/其他平台。

**已确认取舍**：

- 最终生产是 Rust。MIT 允许学习/改写；若只按公开光学原理独立实现，不复制其源码，则发行不需携带 React 包或其 MIT 文件。若实现时直接拷贝了第三方源码/着色片段，必须先登记来源并保留对应许可，不能“改成 Rust 就自动免除”。本方案默认**独立 HLSL/Rust 实现，不复制代码**。
- 外观继承背景，不把参考图的橄榄绿写死；绿底应呈橄榄绿，冷底应呈冷灰蓝，暖底应呈暖灰粉。
- 桌面卡片承载密集中文小字，不能把参考里的白图标高亮透底原样套到正文：**图标/胶囊控件可更接近参考的轻盈通透；文本密集表面在亮背景上允许更深的吸收以守住可读性**。这是一条材料角色规则，不是回退成灰板。

## 3. 方案比较与选择

### A（推荐）· 中央 GPU 采集与独立液态渲染服务，复用现有逐窗 WUC/D2D 呈现

一个进程内的 `LiquidGlassService` 对每块显示器建立桌面 GPU 采集源，只把“透过玻璃可见的最终合成背景”留在 GPU；自写 D3D11 计算/像素管线从同一帧生成霜化、曲面位移、染色、色散和边缘光，输出每窗 RGBA 纹理；现有逐窗 `Gfx` 仍负责 WUC 合成/D2D 前景。WUC 经典背板保留作热回退。

**为什么选它**：现有 WUC 内置效果图只提供模糊/颜色矩阵等固定 D2D 效果，不能表达参考所需的连续曲面位移与边缘液唇；同时新方案能100%保留已有 Rust 原生文字/图标、命中、窗口层级的投资，不推倒现有架构。

### B · 只扩展现有 WUC 内置效果链（弱化版，不满足目标）

继续 CreateBackdropBrush + GaussianBlur，调色矩阵、亮度/饱和度可得到接近目标色调的磨砂，但没有空间变化折射/弯唇/真实边缘透光，本质仍是 glassmorphism。**只保留为回退，不作为新液态实现。**

### C · 直接迁入开源 React/WebGL/SVG 库或改用 wgpu/WebView 渲染全套 UI

能最快接近参考，但会给零 WebView 的原生 Rust 产品引入浏览器/React 运行时，并重做现有窗口、字体、命中与层级；与产品架构和性能/维护目标冲突。**不采用**。开源原型只用于确定“目标到底长什么样”和参考光学模型，不进入发行依赖。

## 4. 目标架构

### 4.1 进程与职责

仍是现有两进程：

- **壳进程 `src-tauri`**：只做配置、更新、主界面；液态玻璃不改变它的壳边界、托盘或意图文件协议。
- **原生绘制进程 `minicard-bin/live`**：仍是一个进程、每张启用的卡一个窗口，共用采样快照；各窗口 `Gfx` 继续管 D2D 绘制与 WUC swapchain。新增进程内单例 `LiquidGlassRuntime`（由 live runtime 持有，不随每个 `Gfx` 重复建）。
- **`minicard-shell`**：新增 Windows-only 采集/GPU 设备共享/后端接口；现有 `Gfx::{new_scaled,new_scaled_mode,set_backdrop_sigma_and_frost,resize,...}` 不放新光学公式，只增加材质后端选择与外部背景纹理绑定。
- **`minicard-core`**：新纯计算模块（建议 `liquid_glass.rs`）：角色/主题/质量档配方、参数 clamp、默认值、引用公式的 CPU 参考、可序列化配置。绝不碰 HWND/D3D/WGC，能独立单测。
- **`minicard-bin/live/gfx.rs` 与 `overlay_host.rs`**：所有卡片/面板建窗都经过 `BackdropMaterial`→`LiquidGlassRuntime::register(surface)`；保持 overlay 生命周期的单点入口，不绕过它另建第二个材质系统。
- **D2D 前景不变**：`minicard-draw`、`minicard-cards`、`minicard-ui`、`minicard-mainui` 继续画全部字/图标/行程/进度；它们永远不采样或进入折射位移。

### 4.2 数据流（每帧）

```text
目标显示器最终合成桌面（WGC / 同适配器 GPU 纹理；自己的全部窗口排除）
   │  仅某显示器的单份捕获，不按窗口重复
   ▼
LiquidGlassService（中央硬件 D3D11）
   ├─ 帧有效性/健康检查、GPU-only，不落盘、不读回 CPU
   ├─ 一次建霜化金字塔（按角色质量档的半/全分辨率 Gaussian/dual-filter；不是经典 WUC 的 blur 重跑）
   └─ 对每个注册表面的当帧圆角矩形 PSO：
        SDF → 归一化 dome/液唇采样坐标 → 霜化/清晰采样、轻微 RGB split
        → 环境染色/吸收 → 光学内亮边/sheen → 预乘 RGBA
   ▼  共享 NT-handle + keyed mutex 的 RGBA 纹理（每显示器一帧槽，可复用到多窗）
各窗现有 Gfx（自己的设备/WUC swapchain）
   ├─ 取得该表面背景纹理，作为 D2D 位图底层铺在透明交换链（WUC 圆角 clip 仍生效）
   ├─ 原 D2D 文字/图标/压低内阴影/按钮画在最上层
   └─ WUC DesktopWindowTarget → DWM 合成
```

- **采集只在显示内容变化时工作**：保留 WGC 最后一帧/版本号；同一帧多个窗口共享背景金字塔，不重复采集/模糊。没有可见液态表面时暂停会话与帧池。指针悬停/按压改变的是现有 D2D 光感与角色参数（若需要重渲背景），不重新申请桌面权限。
- **GPU-only 隐私**：捕获纹理/中间霜化纹理不写磁盘、不进入日志、不暴露给配置/网络；窗口被显示器裁掉的部分不渲染。任何读回只允许开发版探针/测试台架，生产关闭。
- **窗口几何**：继续以每表面当帧 `(x_px,y_px,w_px,h_px,radius_px,monitor_id,dpi,scale)` 驱动；Dock 伸缩、卡片拖拽、面板从底部生长只改 rect/radius；DWM/WUC 完成最终显示缩放，纹理坐标用物理像素中心 `+0.5` 防半像素缝。跨屏表面按可见区域切分或整块取当前所在显示器源，规则必须单测。

### 4.3 采集与自采样防护

优先 **Windows.Graphics.Capture（WGC）** 的显示器 capture item，D3D11 free-threaded frame pool 建在中央设备；关闭 cursor capture/边框，Win11 按可用接口设置不要求 border。开始捕获前对全部自有顶层窗口（卡、Dock、面板、菜单、预览、探针）设置 `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)`，确保捕获结果中没有自己的玻璃（不递归）。仅把它当“排除自采样”的技术手段；应用最小化/锁屏/切换安全桌面/会话断开时停止出帧并回退。

**必须先做 Gate 0 捕获台架**，验证且记录：WGC 确实得到动态壁纸/普通窗口/视频的实时变化；自有窗在捕获中消失或至少不形成递归；无黄色捕获边框/光标鬼影；WDA 不造成正常屏幕显示异常；WGC 许可/远程桌面/旧系统行为。若 WDA+WGC 在当前 Windows 构建不能可靠排除自有玻璃，则评估 DXGI Desktop Duplication + 自有窗隐藏/区域遮罩；再不行只能保留经典 WUC（本方案停止在生产铺开，不能带病上线）。

**回退触发**：OS 版本不支持、WGC 拒绝/权限失败、D3D 设备或适配器重置、捕获 item 关闭、帧超时/连续纯黑异常、受保护内容导致关键区域无效、显示器拔出/重排未恢复、远程/软件渲染不达门槛。回退粒度为**该显示器/该角色整类**：切回同几何 WUC 经典背板 + 原色调；回退路径必须已有现成测试，不依赖液态纹理；能自动重试恢复，但不能在坏帧间闪烁或半透黑。

### 4.4 液态光学模型（Rust 独立实现、HLSL 执行）

不复制 npm 源码。以公开几何光学/坐标映射写成自己的 HLSL 像素/计算内核，配方按设备物理像素换算 DIP：

1. **圆角 SDF 与抗锯齿**：每表面半宽半高/radius 逐帧 uniform；输出 alpha 在轮廓 1px 物理像素内抗锯齿；边界外透明，不用方角蒙层。
2. **球冠 dome（主体有色朦胧）**：用球冠弦半宽/拱高 `h = curvature·min(halfW,halfH)`，`R=(a²+h²)/(2h)`，归一化球面梯度 `u/√(R²−u²)`；`depth` 门控主体作用范围。结果是整块有像水滴/磨砂透镜的体积，而不是均匀平面滤镜。默认目标值接近我们已实拍的原型：低 `curvature`、较深霜柔化、低色散，不把 Optical Study 的极限参数当默认。
3. **边缘 meniscus**：在**同一连续位移场**里加一圈靠轮廓的向内采样/压缩项，宽度与强度由 `bend/bendWidth` 控制，使边缘背景绕回、带细柔亮线；中心/边缘的透明度、霜化与染色仍是一套材质，不允许出现“白乳中心 + 透明抛光边”两套管道。
4. **霜化采样**：取已折射位置处的高斯/金字塔霜化，默认较深 blur 让背景细节低对比、色彩仍保留；与清晰样本的 `clarity/frostMix` 可调。与 WUC 经典三盒近似的旧标定解耦，不破坏旧外观。所有 pass 在感知/线性色彩空间的选择需用色卡/渐变台架确认，避免灰化或过曝。
5. **轻微 RGB 色散**：只在需要的区域（强弯液唇）以 R/G/B 小采样差实现；默认目标图是低色散，不能出现上一轮手写的满屏彩虹描边。可作为主题/预览强度，但不上默认卡片的夸张值。
6. **环境 tint/吸收**：先由霜化背景得到局部色相、亮度、饱和度；输出 `mix(refracted/frosted, tint(background), absorption)` 并适度 boost saturation，令绿底呈橄榄绿、冷底呈蓝灰；浅亮区域较轻，暗区域保持深度。不得把橄榄/绿色当固定颜色写死。明亮近白底时按可读性约束吸收亮度；避免第一轮纯白乳块。
7. **高光与水线**：边缘细柔亮线/内倒角随主光与指针轻微移动；可参考 OpenGL/OSS 的 sheen/glow/Fresnel，但默认克制、近似目标图的白色细边而非彩虹环。按压/悬停的亮度反馈仍只在已分配的 luminance headroom 内，不与文字抢对比度。
8. **文字与图形在上层**：所有 D2D 内容保持清晰、光栅与原抗锯齿；不参与 dome/warp/色散。禁止以 canvas 截图替换整窗 UI。

### 4.5 性能实现约束

- 中央设备只做捕获、霜化 pass 和表面着色；D2D 仍在原设备。跨设备共享纹理必须同 adapter LUID、支持 NT shared handle+keyed mutex；每帧 key 获取等待设上限，超时本帧沿用上一张或回退，绝不阻塞 UI 线程。
- 霜化缓存按显示器捕获版本/index 复用；表面 shader 只覆盖可见窗口，不用全屏4K过采样每个卡；默认最终输出 1物理像素:1像素，内部大半径高斯在半/1/4分辨率金字塔计算，随 DPI 缩放后保持相同视觉模糊。
- 不做每窗 WGC、不做每帧 CPU 回读、不做每帧重新编译 shader、不做每窗重新建 D3D 设备。Shader 离线/构建期编译嵌入，运行不依赖 SDK 的 fxc 路径。优先尝试同一中央设备完成 WGC 与纹理，共享 NT handle 只是跨现有多 Gfx 设备的桥；若 Gate 0 证明可行，再决定是否减少每窗 D3D 设备重复（后者不是第一版必需）。
- 捕获/env 变更回调只投递轻量消息到现有主循环；高峰合并到一帧，不堆积 command queue。设备丢失走统一重建路径。

## 5. 配置、迁移、回退

### 5.1 配置边界

- **保留现有 `GlassProfile { thickness, blur }` 与 `effective_glass_profile()` 原语义**，确保经典背板和现有外观页两个滑杆/旧配置校验/跨进程测试不变。它们是**经典磨砂兼容与自动回退的参数**，不再冒充液态的全套参数。
- 新增独立配置节（建议 `[liquid_glass]`，由 `minicard-core` 纯 serde 结构管理，serde 缺省不破坏旧 `config.toml/cards.toml/dock.toml/runtime.toml`）：
  - `mode`: `auto | classic`（默认 alpha 阶段先 `classic`，台架通过后改 `auto`；用户显式 `classic` 是永久手动回退）。
  - `recipe_version`: 初始 `1`；配方表在代码中版本化，不热读任意 shader/脚本。
  - 可选 `intensity`（默认1.0，范围 clamp）只调节吸收/高光/弯折的安全范围，不给普通用户暴露十几个危险光学参数；内部角色配方/实验覆盖走 dev-hooks，不进生产配置UI。
  - 不迁移/删除用户现有 thickness/blur 值；不把经典滑杆数值直接映射为 dome/bend，以免升级后画面跳变。
- 外观页可在液态稳定后增加一个清楚的「液态折射」开/关；默认跟随 `auto`，经典白纱/深色滑杆继续位于兼容区。关闭必须即时整类回退。
- 上线配置按角色灰度：`enabled_roles` 内部由构建/配置策略决定；默认顺序见实施拆分。旧版本读新配置应忽略未知节（保持现有 serde 容错测试）；回退到旧版二进制时走经典玻璃，不要求理解液态字段。

### 5.2 回退

- 自动：见 4.3；任何失败切换到现有 WUC 同窗材质，保持窗口位置/内容/交互不变；只影响该角色/显示器，不能全应用黑窗或崩溃。
- 手动：设置 `mode=classic` 或关闭开关；重启/配置热更新语义沿用现有配置流程。
- 代码回滚：`liquid_glass.enabled` 默认关闭即可让发布退回经典管线；无需回退用户数据/布局。 
- 不保留旧 `minicard-draw::glass` GDI 路径作为生产回退；它仅是探针。

## 6. 分阶段实施与每步验证

### Gate 0 · 捕获/共享纹理可行性 spike（先做，不写产品代码）

新增仅 dev-hooks/台架可用的最小样本：一个透明 WUC 窗口、WGC 一个显示器、WDA 排除自有窗、中央 D3D11 生成纯色/径向 gradient 背景贴到窗口；动态壁纸/视频/普通窗口在背后变化时窗口内容更新。记录 OS 内部版本、WGC frame stats、适配器 LUID、共享纹理跨设备读写、远程/锁屏/受保护内容/最小化/双屏/DPI 行为。产出 go/no-go 报告与预算基线；若失败停在选型，不写 HLSL 全管线。

### Gate 1 · `minicard-core::liquid_glass` 纯数学与配方

定义 `OpticsRecipe`, `SurfaceRole::{Card,Dock,Panel,Menu}`, `MaterialMode::{Clear,Deep}`、`SurfacePolicy::{IconFirst,TextFirst}`、`QualityTier` 默认/范围；CPU 参考实现 SDF/球冠梯度/液唇/亮度色彩/AA；正常/极端参数、序列化缺省、版本、clamp、确定性测试。配方起始由已批准目标图+OSS原型观感标定，但必须转成桌面卡实际读数，不把网页 CSS/SVG 数字直搬。产出：纯 Rust 测试全绿、参数表/锁文件草案。

### Gate 2 · 独立 HLSL pass 与合成 golden

离线编译（HLSL pixel shader + 共享常量缓冲）→ 中央 D3D11 texture/SRV/RTV；对离线静态测试纹理输出 RGB/A；与 CPU 参考在 sRGB8 容差（目标 ≤1码值，边缘 AA 允许定义统计界）比较。测试：绿/蓝/暖/灰/黑白硬纹、小字/照片、不同半径/尺寸、DPR1/1.25/1.5/1.75/2、clear/deep、icon/text政策。产出可重复 readback 图、无 shader 编译错误/设备丢失。

### Gate 3 · 实时采集服务 + 一个代表桌面卡（weather）

实现 `LiquidGlassRuntime` 生命周期/单显示器、帧有效性与共享；`Gfx` 新后端先仅接入一张平常启用的卡，保留经典背板。验证真实桌面壁纸、背后普通窗口移动/最小化、动态壁纸、卡片拖动、主题切换、鼠标悬停按压、字体清晰、边界无黑角、无自采样。只有这一张卡通过功能/性能/视觉/回退后进入角色铺开。

### Gate 4 · 桌面内容卡全部九类

按九卡实际几何/文字密度分为 IconFirst/TextFirst 调整 `absorption/frost/edge sheen`，验证9卡同时启用、重叠/遮挡关系、主题切换、内容快速更新、颜色/对比度。内容系统/D2D 绘制模块不改契约。记录最差可读性背景与减淡/加深策略。

### Gate 5 · Dock

最贴近目标图的胶囊/圆角控件：更清透、更柔饱和、更明显水线与指针/拖动高光；用真实应用图标与现有拖拽根需验证底边锚定、邻图标沾光、展开宽约1000↔1056、命中与层级。分类整类回退。

### Gate 6 · 通知/音频/网络/电量面板与菜单

这些是 overlay_host 生命周期/互斥/可变高/滚轮的窗口，验证动态尺寸生长时 shader 几何逐帧跟随、输入法/滚动/滑条、通知毛玻璃与消息内容对比度；菜单禁用项有意降权仍保留。需要注意弹层与 Dock 同时聚焦时不重复捕获/不互采样。 

### Gate 7 · 主界面玻璃预览（不重写主窗）

仅在前述全部通过后，把主界面预览/相关区域作为最后角色接入；保持主窗自身实色/现有排版，不改为透明整窗。评估是否只做预览或正式控件，单独门槛；音乐胶囊仍留阶段3。

### Gate 8 · 收口/发布准备

清理 dev 配方/探针、更新用户文档、许可清单（仅自有实现则不需要第三方分发；npm仅开发参考）；性能/回退报告、灰度策略、自动门禁与实拍记录归入正式验收。全部角色通过后才宣称生产液态完成，进入阶段3仍需单独决定。

## 7. 性能、资源与可读性验收口径

### 7.1 初始预算（台架 Gate 0 用现役经典基线校准；目标机=硬件 D3D11 的日常 Windows 11 x64、至少一块1920×1080 60Hz 主屏；4K/多屏另记，不以 SwiftShader/远程桌面当硬件结论）

- **静置**：无指针/内容/壁纸更新 ≥5s 后，应用不主动请求重绘；30s 采样 app CPU ≤0.5% 单逻辑核均值、唤醒 ≤2次/s；若无新桌面帧，捕获不产生连续 GPU 工作。不得靠不断重新捕获维持高光。
- **交互/动画**：1920×1080、九卡+Dock+一个面板全开时，悬停/拖拽/按压缩放 60Hz 目标 p95 呈现间隔 ≤16.7ms 对应帧预算，CPU 主线程液态增量 p95 ≤2.0ms、GPU 液态全部 pass p95 ≤4.0ms（内部霜化半分辨率可作 quality degrade）；连续按压/拖动无 >2 帧的卡顿，拖窗时背景延迟 p95 ≤50ms。若目标机基线更差，先记录基线并调低内部霜化分辨率/gpu tiers，而不是放宽到不可感知的卡顿。
- **资源**：新增 GPU 内存（1080p 捕获槽+霜化缓存+输出）峰值 ≤160MB；4K单屏 ≤320MB；新增 CPU私有内存 ≤40MB；无持续增长的纹理/句柄（30分钟 soak 后句柄/内存无单调泄漏）。 
- **降级**：自动 quality degrade 只减少内部 pass 分辨率/额外光泽，不低于目标材质可识别性；任何后端失败立即回退经典，不允许掉到 CPU 每帧模糊。

### 7.2 可读性与视觉质量

- 既有字体系统/排版规则不变，不改文字内容与位置来迁就玻璃。前景 D2D 不折射/不模糊； `UI-first` 现代码若回归截图 diff 必须为零字体像素，只允许玻璃底改变。
- 文本对比：启用且完全不透明的正文/次级文字/链接/按钮保持 WCAG AA 正常文本≥4.5:1、大字≥3:1；图形控件/焦点态≥3:1；禁用项/过渡半透明按既有口径单列不冒充AA。OS 高对比/减少透明度/远程模式必须回退或关闭液态。
- 目标观感检验（用户给的 `references/primary-control-center-olive.png`）：采集真实绿植/自然底实拍，Dock/图标优先表面应呈全块灰绿/橄榄绿透底、细节低对比柔和、白色图标清晰、柔和细亮边与淡阴影，无灰白块/无夸张彩虹/无字体重影。文本卡允许在极亮背景上更深以保AA，但同一材质语言/连续变形不能分层成白心透明边。
- 取证：1920×1080（若可）真实桌面截图，至少绿植/冷/暖/纯色/动态背景各一组；100%+200%关键边角；与参考并排，不把 Pinterest 图当贴图或直接复制其像素。GPU像素探针验证 SDF/dome/rim 的位移场单调、无折叠/重影/接缝；差分只在允许边缘/折射带，D2D前景层不变。

### 7.3 回归与自动门禁

- `cargo xtask test` 默认并行全量继续全绿（基线809 passed等现状为准），新增 core 单测、shell dev-hooks GPU/纹理测试、布局/配置跨进程测试；`cargo xtask check`、`build-release` 与原生新鲜度流程通过。
- 现有 `glass-feel-calibration-acceptance.md` 的经典白纱刻度/滑杆行为回归：经典模式截图/数值不改；旧配置保存读回/两进程一致；深/浅主题与所有布局几何、卡片交互、Dock拖拽、面板开合、通知/菜单无回归。
- 软硬件矩阵：Win10/11 支持的build、单/多显示器混合DPI、HDR或至少非sRGB色域检查、锁屏/RDP/睡眠恢复/显卡驱动重置/受保护视频应用打开关闭。每项记录“实测支持/明确回退”，不把没跑过的环境写成通过。
- 在本机完成 Gate 0 后再锁定哪些 API/温层成为正式依赖；当前方案未改 `Cargo.toml`/`Cargo.lock`、未跑或声称生产测试已通过。

## 8. 风险与未决项（不阻塞起草，但阻塞生产推进）

| 风险 | 影响 | 处理/决策门 |
|---|---|---|
| WGC + WDA_EXCLUDEFROMCAPTURE 在目标 Windows 构建的排除/无边框行为未实测 | 若捕获到自己→递归/鬼影；黄边/权限弹窗→不可用 | **Gate0首位**；失败寻找 Desktop Duplication/区域遮罩或停用液态，不静默降级为假效果。 |
| 跨设备共享纹理/NT handle 与 WUC/D2D 时序 | 黑帧/卡顿/设备丢失 | Gate0验证同适配器+keyed mutex超时；必要时减少每窗设备或同设备呈现重构，但需新 ADR 与回归。 |
| 捕获帧比 WUC backdrop 多一帧或受 DWM 节流 | 动态壁纸/拖窗略滞后 | 预算 p95≤50ms；若目标机不达标，优先优化复用/降内部霜化，不能假装实时。 |
| 参考控件是高亮白图标，MiniCard 是密集小字 | 直接照搬可能字对比不足 | TextFirst 角色更厚/更深吸收+严格AA，IconFirst贴近参考；参考图本身仅观感标准，不替代对比度门禁。 |
| 小型 React 原型≠生产数值 | 包默认/调参无法直接作为 Rust 参数规格 | Gate1/2用独立Rust CPU参考+HLSL golden重标定原型观感；不调用 npm 构建链生产。 |
| 性能/温升/耗电 | 连续采集使静置/电池不达标 | Gate0测 RTX/核显代表机；预算不过则关闭捕获，保留经典，不以“硬件应该够快”上线。 |
| 法规/隐私/版权 | 采集桌面敏感内容、参考图/OSS许可 | GPU-only、不落盘、不日志、排除自有；参考图只本地；独立实现不夹带第三方源码。 |

**计划阶段没有阻塞起草的未决用户问题**：最终 Rust、目标观感、阶段范围已明确。生产开工前只需用户审阅本方案与预算；实施中 Gate0 的实测结论若要求更换采集/呈现路线，必须先报告再改架构，不假装按原计划通过。

## 9. 交付与停止规则

- 本文件是阶段 2.1 方案，落盘后**停在此处**；不自动写生产代码、不建分支、不启动阶段3。用户确认本计划后才按 Gate0→…→Gate8 分小步实施，每步单独可回滚/可验证。
- 阶段1最终确认记录：用户认可开源原型方向并指定 `.oil-ui/liquid-glass-samples/references/primary-control-center-olive.png` 为主参考，随后表示“感觉差不多了，可以制作计划了”。阶段1产物是本地过程样张，不因阶段2方案存在而变成生产代码或发行资产。

## 10. 实施进度与下一步（2026-12-29 晚回填）

> 本节为开工后的进度快照，记录已落地内容、实测证据、与原文假设的差异以及下一步顺序；不修改前文原方案正文。详细证据以 `docs/evidence/liquid-glass-gate*/README.md` 为准。

### 10.1 逐 Gate 状态

| Gate | 状态 | 落地 / 证据 |
|---|---|---|
| Gate 0 · 捕获/共享纹理台架 | **GO（有条件）** | `native/minicard-bin/src/bin/liquid_bench.rs`（仅 dev-hooks；`liquid-bench` bin）。WGC 主屏采集 + WDA 排除自有 WUC 窗（正对照递归被检出）+ 跨设备 NT handle/keyed mutex 共享纹理 → 现有 `Gfx`/D2D/WUC。release 台架 10s 静置 CPU 0.000–0.312% 单核（自适应 500ms 节流），动态 50.6fps、延迟 p95 3.01ms、GPU 内存 15→56MB。未测：双屏、HDR、锁屏/DRM/TDR、真动态壁纸、无黄边肉眼确认等（见 Gate 0 README §4）。 |
| Gate 1 · `minicard-core::liquid_glass` | **通过** | 纯 Rust：SDF/球冠 dome/液唇/AA、环境继承与饱和度/吸收/亮度护栏（TextFirst）、sheen/bevel/glow/指针光、四角色×Clear/Deep×IconFirst/TextFirst×质量档配方、`intensity` clamp、`LiquidGlassConfig`（`mode=auto|classic`，默认 `classic`，版本不匹配回退）、`ShaderUniforms` 192 字节契约、CPU `evaluate_pixel`；19 个单测。 |
| Gate 2 · 独立 HLSL + CPU golden | **通过** | `native/minicard-shell/src/liquid/{surface_ps,blur_ps,fullscreen_vs,probe_ps}.hlsl` → `tools/shaders/compile_liquid_glass.ps1`（SDK fxc `/O3`）→ `compiled/*.cso`（5 个，18500B）`include_bytes!` 嵌入。RTX 4080 上 16 case（绿/蓝/暖/灰/硬纹/小字/照片、DPR 1–2、clear/deep、icon/text、指针按压、奇尺寸、Low 档）：内部/边缘最大 RGB 差 1 码值、alpha 最大 1、超差 0、霜化 float 最大差 <1e-5，`GetDeviceRemovedReason` 正常。 |
| Gate 3 · 运行时 + weather 首卡 | **首通 + 4 轮独立验收修复复验通过；尚未完全关门** | `minicard-shell/src/liquid/runtime.rs` 的 `LiquidGlassRuntime`（独立渲染线程：WGC 主屏 → 64×36 变化探针 → 按 σ 复用的精确高斯霜化 → 每表面 `surface_ps` → BGRA8 NT 共享纹理；500ms↔16ms 自适应；失败整类回退）；`gfx.rs` 的 `attach_liquid/detach_liquid/liquid_channel_id/adapter_luid/pump_liquid`（`begin()` 铺液态底、回退不画、超时复用上一帧）；`card_chrome.rs` 液态帧激活时跳过经典 veil/描边；`live/runtime/liquid_host.rs`（配置灰度、仅第一张 weather 卡、主题/hover/新帧重画/重挂/退避/LUID/消费端硬错误重建）；`config.rs`+`store/schema.rs` 的 `[liquid_glass]` 节。隔离 debug 实测见 [Gate 3 记录](../evidence/liquid-glass-gate3/README.md)：静置 10s `239 到达 / 12 变化 / 12 渲染 / 227 跳过 / 0 busy / 0 回退 / 500ms`（独立复跑 `116/1/1/115/0/0/500ms`）；`auto→classic→auto` 热切换恢复液态；全屏遮挡 3.5s 仅非阻塞 busy 重试 0 回退、露出后重绘；WDA 抽检 0.16%、无自采样；四角透明无黑角。**未关门项见 §10.3。** |
| Gate 4 · 九卡全量 | **第一轮进行中，尚未关门** | 2026-12-31：九卡接入 + 密度分档 + GPU golden + 合成底 Light/Clear、Dark/Deep 实拍，见 §10.4 与 [Gate 4 第一轮记录](../evidence/liquid-glass-gate4/README.md)。 |
| Gate 5 · Dock | **第一轮进行中，尚未关门** | 2026-12-31：`SurfaceRole::Dock`（IconFirst）接入同一运行时；固定最大条宽纹理 + 活动条矩形（`SurfaceFrame::active_rect_px` / `g1.xy` 半宽高 / `g11.xy` 中心）、`Gfx::set_liquid_destination_dip` 只盖玻璃条、避让采样偏移、指针/按住/拖拽交互、同 σ 分组霜化、先 Acquire 再 blur、完全下潜撤销表面；Clear/Deep 10 表面受控合成底实拍与 GPU golden，见 §10.5 与 [Gate 5 第一轮记录](../evidence/liquid-glass-gate5/README.md)。 |
| Gate 6 · 面板/菜单 | **第一轮进行中，尚未关门** | 2026-12-31：live 通知/音频/网络/电量面板（`SurfaceRole::Panel`，固定最大高度纹理 + 底部活动矩形 + `Gfx` resize 保留消费者）与 Dock 右键菜单（`SurfaceRole::Menu`，`minicard_menu` 桥接、模态期间注册/等待首帧/注销）接入；壳托盘菜单独立按需运行时 + 桥接代码 + 规格单测（未真机实跑）；受控合成底 Clear/Deep 面板与菜单实拍、GPU golden 8 例，见 §10.6 与 [Gate 6 第一轮记录](../evidence/liquid-glass-gate6/README.md)。 |
| Gate 7 · 主界面预览 | **未开始** | — |
| Gate 8 · 收口发布 | **未开始** | — |

### 10.2 已落地的实施决定 / 与原文假设的差异

1. **WGC 静置持续送帧（与 §4.2 假设相反）**：本机实测桌面静止时 WGC 仍约 50fps 送帧，`DirtyRegions` 每帧报告整屏，不能当内容变化门控；且 Present 排除窗会触发 WGC 再送帧形成自激环。实施采用：`SetMinUpdateInterval` 静置 500ms / 变化后 2s 内 16ms（不设 0）；GPU 端 64×36 探针把捕获帧降采样成派生摘要（每格 4×4 采样点 RGB 均值），CPU 只读回摘要判断「变/没变」（单格最大通道差 >0.05 或全屏平均 >0.002），未变则跳过霜化/表面 pass/重画。**这是对 §4.2「生产关闭读回」的唯一最小例外**：只回读派生摘要格、不读回/落盘原始画面（`MC_LIQUID_DUMP_DIR` 取证落盘仅在 dev-hooks/debug 编译）；已知局限：极小（约 <8px）局部变化/短闪烁可能漏检，采样点上的高对比闪烁可能多触发一次；30s 静置/唤醒预算与 1Hz 闪烁误报待实测；“无可见表面暂停会话/帧池”未实现。
2. **keyed mutex 超时返回正数 HRESULT `0x00000102`（非文档的 `DXGI_ERROR_WAIT_TIMEOUT`）**：全部走原始 vtable HRESULT 判断；`0x102`/`S_FALSE`/`DXGI_ERROR_WAIT_TIMEOUT` 按超时/未就绪处理。生产者用非阻塞 `AcquireSync(0,0)`，消费端未取走上一帧时仅 busy 重试并保留 dirty，不累计失败；仅非超时 Acquire/Release、blur 失败等硬错误才整类回退。
3. **Gate 3 只接第一张启用的 weather 卡**；其它九卡/Dock/面板/菜单/主界面仍走经典 WUC；`[liquid_glass]` 在 `settings.toml` 顶层；`mode` 缺省/`classic` 不启动运行时、不建线程、不设 WDA。主题 `Light→Clear`、其它→`Deep`，hover 接指针湿润光斑，按压仍保留既有 D2D 反馈。
4. **可读性取舍**：TextFirst 亮度护栏（`luma_guard` 0.122/0.095 → 与白字对比约 ≥4.5–5.5:1）在真实亮底上把液态底压成偏深中灰；观感偏向参考图“浅灰绿/橄榄透底”的进一步调参需在真实绿植/壁纸底按 §7.2 实拍迭代。
5. **dev-hooks 边界**：`liquid-bench` 仅在 `--features dev-hooks` 编译；`MC_LIQUID_DUMP_DIR` 抓帧/统计与 `Gfx::write_frame` 仅 debug/dev-hooks；release 二进制已扫描不含这些字符串；`Gfx.device/ctx11` 因 Gate 3 消费者改为无条件保留。
6. **当前未 commit**：全部改动在工作树（含既有未提交 docs）；未重启/改动用户运行中的 `mini-card.exe`（target/release）与 `minicard-bin.exe`（安装版），未动 `%APPDATA%\mini-card`；`cargo xtask build-release` 因 `target\release\mini-card.exe` 正被用户运行锁住停在 shell 替换（`os error 5`，非编译失败）；隔离目标目录下 native+壳 release 构建已通过。
7. **独立验收记录**：`accept-gate0-3` 共 4 轮（两轮全面 + 两轮聚焦）未发现剩余阻塞级问题；残余应修（越界与消费端硬错误分开计时 `consumer_failed`）已落地并自检通过；完整记录见 Gate 3 README §4 与 §5（未验证项如实列出，Gate 3 不写成已完全关门）。

### 10.3 下一步（按顺序）

1. **Gate 3 收尾（先于 Gate 4）**：补做并记录：① weather 卡拖拽/跨屏/DPI 的几何跟随；② Light↔Dark 主题热切换实拍（Clear 9.5 ↔ Deep 10.5 霜化重算已代码修复，需视觉+像素验证）；③ hover 指针湿光与按压既有反馈实拍；④ 背后普通窗口移动/最小化、动态壁纸/视频；⑤ 回退注入实跑（WGC 拒绝/捕获关闭/设备丢失/TDR/连续超时/越界后回到主屏）与恢复；⑥ `recover_card_gfx` 重建后重挂；⑦ 30s 静置 CPU/唤醒、交互帧时间/GPU pass 预算、30 分钟 soak；⑧ 用户退出运行中的应用后执行完整 `cargo xtask build-release` 并做 release 运行时实拍；⑨ 把 Gate 3 README §5 的未验证项清单清零/如实记录后，才把 Gate 3 标为完全关门。
2. **Gate 4 · 桌面内容卡全部九类**：TextFirst 密集中文小字为主，按九卡实际几何/文字密度调 `absorption/frost/edge`；9 卡同开、重叠/遮挡、主题切换、快速更新、最差可读性背景与减淡/加深策略；D2D 内容系统契约不改；`enabled_roles` 灰度扩到全部卡片。
3. **Gate 5 · Dock**：IconFirst，最清透、柔饱和、明显水线与指针/拖动高光；底边锚定、邻图标沾光、宽度 1000↔1056、命中与层级；整类回退。
4. **Gate 6 · 通知/音频/网络/电量面板与菜单**：动态尺寸/生长几何逐帧跟随、输入法/滚动/滑条、通知与消息对比度、菜单禁用项降权；弹层与 Dock 并发不重复捕获/互不采样。
5. **Gate 7 · 主界面玻璃预览**：仅预览/相关区域同源接入，主窗自身保持实色与既有排版。
6. **Gate 8 · 收口/发布准备**：清理 dev 配方/探针，更新用户文档、许可清单（独立实现无需第三方分发）、性能/回退报告、灰度策略与自动门禁；全部角色通过后才宣称生产液态完成，之后才进入路线图的阶段 3（音乐胶囊）。

**启用/回退方式（当前代码）**：用户自己的 `settings.toml` 顶层加：

```toml
[liquid_glass]
mode = "auto"          # 改回 "classic" 即永久整类回退
recipe_version = 1
intensity = 1.0        # 安全范围 0.6–1.3，只缩放吸收/高光/弯折
enabled_roles = ["card"]
```

（§10.3 是 2026-12-29 的快照：当时仅第一张启用的 weather 卡生效；2026-12-31 起同一开关已扩到九类受管桌面卡，见 §10.4。）删除该节/缺省即经典 WUC。隔离调试见 `docs/development.md` 的液态玻璃台架小节。

### 10.4 2026-12-31 续做（Gate 4 第一轮：九卡接入 + 受控合成底首通）

> 本节只记录本轮增量；证据细节、图片与未验证清单以 [Gate 4 第一轮记录](../evidence/liquid-glass-gate4/README.md) 为准。**Gate 4 尚未关门、Gate 3 其余收尾项仍未全部完成；默认配置仍是 `classic`，未动用户运行中的 release 实例/`%APPDATA%` 配置。**

1. **九卡全部接入**：`LiquidHost` 从「仅第一张 Weather」改为按 hwnd 管理九类受管桌面卡的多个表面（`MANAGED_CARD_KINDS`，不含独立 `Notify` 与 Dock 面板），共享单个 `LiquidGlassRuntime` 的一次 WGC 采集与一次霜化；卡增删/几何变化自动重注册，主题/密度/强度变化走 `update_style`，`Gfx` 重建后强制立即重画。开关仍是一个 `[liquid_glass] mode="auto" enabled_roles=["card"]`。
2. **九卡密度分档（核心）**：`CardDensity::{Dense,Regular,Compact}` 按几何/文字密度映射——Dense：Disks/Weather/Calendar；Regular：Performance/Clock/Music/Todo；Compact：NetRate/Pomodoro。九卡全部保持 `Card / TextFirst`，在基础配方上做吸收/清晰权重/护栏/边光的有界微调；三档 `frost_sigma_dip` 相同，**九卡共用一次高斯霜化**。正则档与既有 Card 配方逐位一致。与 §6 原句「分 IconFirst/TextFirst」的差异：九卡都有密集中文小字/单位/日期，全部用 TextFirst 守护栏更稳，密度差异改由有界分档表达。
3. **整卡空态/异常态**：`draw.rs::paint_status` 在液态帧激活时跳过经典 veil/描边（与 `paint_card_chrome` 同口径），避免「等待数据…/数据异常」整卡被洗回灰白纱。
4. **用户指示落地（鼠标悬停不加高光）**：卡片不再把指针位置/悬停强度送进液态 shader（`set_interaction` 不调用，pointer/hover/press 保持 0）；`Gfx.hover` 仅保留既有 D2D 前景重绘，不产生液态湿润光斑/指针高光。§10.2 第 3 条「hover 接指针湿润光斑」与 §10.3 第 1 条③的 hover 实拍项自本条起作废/改为不驱动。
5. **实跑验证（隔离 debug + 非产品合成色块底）**：真实交互桌面会话里 `--live --live-topmost --exit-after` 九卡同开，WGC 实际采集合成底（无自有窗），Clear 10s：`frames_arrived=106 / frames_changed=1 / surface_renders=9 / surfaces_registered=9 / idle_frames_skipped=105 / producer_timeouts=0 / healthy=true / fallback_surfaces=0 / cur_interval_ms=500 / last_error=空`；Deep 8s：`114 / 1 / 9 / 9 / 113 / 0 / true / 0 / 500 / 空`；九张卡各自 `Gfx::write_frame` 均成功落盘，四角 alpha=0，白字清晰、色相随底（绿叶→灰绿/青绿、蓝→冷蓝、橙/浅→暖橄榄、近白→护栏中灰）。合成底只用于避免把用户私有桌面画面纳入仓库，证据见 [Gate 4 记录](../evidence/liquid-glass-gate4/README.md)。
6. **自动化**：core `liquid_glass` 20 passed（新增九卡分档/九卡亮底护栏）；shell GPU golden 新增六例密度分档 Clear/Deep 与 CPU 参考比对通过（max RGB 差 1、alpha 0、超差 0）；bin `liquid_host` 3 passed；release `cargo check` 0 warning；`mini-card` 73 passed。`cargo xtask test` 在 `minicard-bin` 被两项既有环境探针卡住（受限桌面不可见 explorer 窗口、AUMID 图标缓存临时文件已存在 `os error 183`），其余 117 passed，详见 Gate 4 记录。
7. **Gate 4 仍未关门**：合成底之外的真实壁纸/照片/文档/动态视频实拍与最差可读性测量、拖拽/跨屏/混合 DPI/重叠遮挡、主题运行中热切、`recover_card_gfx` 实跑、30s 静置预算/交互帧预算/30 分钟 soak、release 运行时实拍与独立复验均未完成；Gate 3 其余收尾项也仍未清零。下一步先在真实桌面复核九卡观感/可读性（近白底压成中灰是否需再调参由用户实拍确认），再补上述门槛后进入 Gate 5 Dock。

### 10.5 2026-12-31 续做（Gate 5 第一轮：Dock 液态接入 + 受控合成底首通）

> 本节只记录本轮增量；证据细节、图片与未验证清单以 [Gate 5 第一轮记录](../evidence/liquid-glass-gate5/README.md) 为准。**Gate 5 尚未关门、Gate 4/Gate 3 其余收尾项仍未完成；默认配置仍是 `classic`，未动用户运行中的 release 实例/`%APPDATA%` 配置。**

1. **Dock 角色接入**：`LiquidHost::sync` 在 `enabled_roles` 含 `dock` 且 Dock 窗口启用时注册 `SurfaceRole::Dock`（`IconFirst / Balanced`，Light→Clear、其它→Deep）表面；`enabled_roles = ["card","dock"]` 九卡 + Dock 共 10 表面，`["card"]` 时 Dock 保持经典（已隔离验证），`["dock"]` 仅 Dock 走液态。Dock/卡片共享一次 WGC 采集与 WDA 排除。
2. **固定最大条宽纹理 + 活动条矩形**：Dock 窗口含顶部气泡/菜单预留（172 DIP），玻璃只是底部一条且悬停时宽度按 `ease` 在 `bar_w0 ↔ bar_w_max` 变化。本轮不改「几何变化就重建共享纹理」原则：`LiquidSurfaceSpec` 用 `offset_px` 把 `bar_w_max × bar_h` 纹理定位到窗口底部条区域，用 `active_rect_px` 表示当前 `ease` 下的居中活动条；`SurfaceFrame`/shader 改为 `g1.xy`=活动矩形半宽高、`g11.xy`=活动矩形中心、`g0.xy`=纹理尺寸，`update_style` 可逐帧更新活动矩形与避让采样偏移（`capture_shift_px`）而**不重建纹理**。整纹理表面输出与旧版逐像素一致（原 5 个 golden 保持通过）。`Gfx::set_liquid_destination_dip` 让 D2D 只把纹理画到玻璃条区域；`minicard_cards::dock::paint_inner` 在液态帧激活时跳过经典 veil/描边。
3. **指针/按住/拖拽高光**：卡片仍不驱动液态高光（沿用用户 2026-12-31 指示）；Dock 例外：`tick_dock` 记录压在玻璃条内或拖拽中的窗内 DIP 指针与 press，`liquid_host` 转为纹理局部物理 px 调 `set_interaction`，驱动 Dock 配方已有的水线/倒角 boost、指针湿润光斑与镜面高光。交互值不变时不调用 runtime、不 `signal`（静置零额外唤醒）。
4. **运行时多 σ 与 busy 修复**：Dock σ（Clear 8.0 / Deep 9.0）与九卡（9.5 / 10.5）不同，候选表面按 σ 排序后同 σ 共享一次高斯霜化（10 表面每变化帧 2 次 blur）；**先非阻塞 Acquire 成功再 blur**，避免 busy 重试交错切换 σ 反复重算；Dock 完全下潜（`slide≈1` 且不可交互）时撤销其表面（滑入/滑出中保留并由 `liquid_sliding` 允许重画消费），避免隐藏窗产生无人消费的 key=1 帧与 busy 堆积。`stats.txt` 增加 `frost_blur_passes / style_updates / interaction_updates`。
5. **实跑验证（隔离 debug + 受控合成底，沿用 Gate 4 合成底图）**：九卡 + Dock 10 表面同开，Dock 16 项（15 系统 exe + 常驻回收站，48px，含铃铛与音频/网络/电量格；本机有电池重建后窗口 1346×236）。Clear 8s：`frames_arrived=145 / frames_changed=2 / surface_renders=20 / surfaces_registered=10 / idle_frames_skipped=143 / frost_blur_passes=4 / style_updates=0 / interaction_updates=0 / producer_timeouts=0 / healthy=true / fallback_surfaces=0 / cur_interval_ms=500 / last_error=空`；Deep 7s：`134 / 2 / 20 / 10 / 132 / 4 / 0 / 0 / 0 / true / 0 / 16（末次变化后退出未落回 500）/ 空`；10 份呈现帧（9 卡 + `dock_frame.bgra`）全部落盘。悬停（`MC_DOCK_DEMO=820`）5s：活动条实测宽 1273→1325 px（固定纹理满宽 1325、居中、+52 px），`texture y 0..170` 全透明；`surface_renders=54 / frost_blur_passes=3 / producer_timeouts=31`（动画期 busy 重试，0 回退）。拖拽（`MC_DOCK_DRAG=2:600`）1.5s：`surface_renders=31 / producer_timeouts=17`、呈现帧显示被拖图标抬起。全屏前台触发 AutoHide 后静置 5s：9 表面 / 1 次霜化 / 0 busy。以上两次交互统计抓取早于 `style_updates/interaction_updates` 字段加入。证据图片只用合成底夹具 client 区域内的安全裁切，不含真实桌面。
6. **自动化**：core `liquid_glass` **22 passed**（新增活动矩形 uniforms/等价小表面逐像素测试）；shell `liquid::tests` **6 passed**（真实 D3D11 硬件；新增 `golden_dock_active_rect_variants_match_cpu_reference` 四例 Dock 静止/半展开+指针/全展开+拖拽/Clear×Deep×DPR1.25，maxRGB=1、alphaMax=1、超差 0/0；原 5 项全部保持通过）；`liquid_host` **5 passed**（新增 Dock 布局/规格/交互/回退单测）；`minicard-cards dock` **35 passed**；`cargo check --release -p minicard-shell -p minicard-bin` **0 warning**；`cargo check -p minicard-bin --features dev-hooks` 通过。未重跑全量 `cargo xtask test`（Gate 4 记录的环境探针仍在）。
7. **Gate 5 仍未关门**：真实壁纸/照片/视频上的 Dock 观感与参数标定（仍沿用 Gate 1 Dock 配方，未重新调参；指针光斑半径约 17.6px 是否加大待实拍）、真实鼠标悬停/拖拽/点击/弹层锚点逐帧实拍、四档图标尺寸与 100%–200% DPI/多屏/混合 DPI、Dock 重建首帧、自动避让滑入滑出逐帧视觉（`liquid_sliding` 干净序列）、性能预算（30s 静置/交互帧/GPU p95/动态背景/30 分钟 soak；本轮用机期间有真实光标/前台活动污染过若干次试跑，未计入证据）、Dock 失败注入、release 运行时实拍与独立复验均未完成；Gate 3/4 其余收尾项与 Gate 6–8 也未完成。下一步：真实桌面复核 Dock/九卡观感与可读性（按需调 Dock 参数）、补真实鼠标与 DPI/多屏/性能门槛、独立复验后再进入 Gate 6。

### 10.6 2026-12-31 续做（Gate 6 第一轮：面板与菜单液态接入 + 受控合成底首通）

> 本节只记录本轮增量；证据细节、图片与未验证清单以 [Gate 6 第一轮记录](../evidence/liquid-glass-gate6/README.md) 为准。**Gate 6 尚未关门、Gate 3/4/5 其余收尾项仍未完成；默认配置仍是 `classic`，未动用户运行中的 release 实例/`%APPDATA%` 配置。**

1. **面板接入（live 进程）**：`LiquidHost` 新增 `enabled_roles` 的 `panel` 角色（通知/音频/网络/电量面板，`SurfaceRole::Panel / TextFirst / Balanced`，Light→Clear、其它→Deep），只在面板可见/开合动画中注册，关闭即摘除。通知面板固定 360×460 整窗纹理；音频/网络/电量使用**固定最大高度纹理 + 底部活动矩形**（音频 360 DIP、网络 360 DIP、电量 140 DIP 上限；当前窗口高映射为纹理底部 `active_rect_px`、`offset_px.y = cur_h_px − tex_h_px`）。
2. **动态尺寸逐帧跟随**：`LiquidSurfaceSpec::offset_px` 进入 `update_style` 可更新项（不再触发重建）；`Gfx::set_liquid_bottom_anchored` 让固定高度纹理底边自动对齐窗口底边；`Gfx::set_liquid_keep_on_resize` 让面板 `Gfx::resize` 保留液态消费者/本地纹理；运行时越界检查改为只看**活动矩形**（固定纹理可向窗口上方超出）；`liquid_host.sync` 返回 `need_push`，面板新液态帧到达后主循环下一拍立即重画（`paint_pending`）。音频/网络/电量 `paint_inner` 在 `liquid_frame_active()` 时跳过经典 veil 与外描边（通知面板经 `card_chrome` 自动跳过）。
3. **Dock 右键菜单**：`minicard-menu` 新增 `MenuLiquidHost/MenuLiquidSession` 桥接，`show_with_size` 建窗 → 挂接 → `ShowWindow` → 等首帧（≤60ms，超时经典底 + 首帧就绪后补画）→ 模态 → 关闭前注销；`paint_sheet` 液态帧跳过 62% 暗纱与 1px 描边，hover/禁用项降权/danger 红字/排版不变。live 的 `LiveMenuLiquidHost` 通过每拍发布的共享状态（`Arc<LiquidGlassRuntime>` + enabled/mode/intensity）服务模态菜单；`enabled_roles` 含 `menu` 才生效。Dock 菜单的注册/注销都在菜单自己的模态期间完成，不进入 `LiquidHost.surfaces`。
4. **壳托盘菜单**：新增 `LiquidGlassRuntime::start_for_menus()`（不批量对本进程全部窗口设 WDA，只对 `register()` 的新表面逐个 WDA，避免把常驻主窗永久排除出 live 捕获）；`src-tauri` 的 `tray_menu_native::prepare_for_config` 在每次托盘右键前按 `cfg` 幂等启停该运行时（首次启用时才创建，之后沿用；关闭角色即停）并安装 `ShellMenuLiquidHost`。规格单测与 ignored 真实桌面冒烟测试通过（壳进程运行时启动 → 168×76 菜单注册/渲染液态 ≥1 帧 → Esc 关闭注销 → classic 释放运行时；测试进程与用户运行中的 live 并存）；**真实托盘图标右键入口与完整壳进程集成未实跑**。
5. **实跑验证（隔离 debug + 受控合成底，`enabled_roles=["dock","panel","menu"]`）**：Clear 面板序列 9s：`235 到达 / 4 变化 / 9 渲染 / 2 在册 / 231 跳过 / 8 霜化 / 0 样式更新 / 0 交互更新 / 1 busy / healthy / 0 回退 / 500ms / last_error 空`；Deep 同序列：`129 / 2 / 5 / 2 / 127 / 4 / 0 / 0 / 0 / true / 0 / 16（末尾刚有桌面变化）`。网络页 Clear/Deep：`99/1/2/2/98/2/…/500` 与 `101/1/2/2/100/2/…/500`；电量页 Clear/Deep：`103/1/2/2/102/2/…/500` 与 `102/1/2/2/101/2/…/500`。Dock 菜单（`MC_DOCK_MENU=650,200,1000`，1s 后 Esc 收起）Clear/Deep：`85/2/3/1/83/3/…` 与 `87/2/3/1/85/3/…`（`surfaces_registered=1` 退出：菜单已注销，Dock 仍在册）。面板呈现帧 360×460 / 340×326 / 300×108、菜单帧 140×108 落盘，底图色相随合成底、白字与控件清晰、液态帧跳过经典纱/描边。角色关闭（`enabled_roles=["dock"]`）时面板与菜单均保持经典（无 `panel_*_frame` / `menu_frame` 落盘；面板运行 0 回退，菜单运行 105 次 busy 为模态阻塞期 Dock 未消费，非失败）。证据图只归档安全合成底裁切；**网络页画面含真实 Wi-Fi 名称未归档**（仅统计）。
6. **自动化**：core `liquid_glass` 22 passed；shell GPU golden `liquid::tests` **7 passed**（新增 `golden_panel_and_menu_gate6_variants_match_cpu_reference` 8 例，内部/边缘 maxRGB ≤1、alphaMax ≤1、超差 0/0）；bin `liquid_host` **8 passed**（新增通知面板/固定高度面板/菜单规格 3 项，`geometry_changed` 改为 offset 不重建）；`minicard-cards` **219 passed / 2 ignored**；`minicard-menu` **13 passed / 1 ignored**；`mini-card` `tray_menu_native` **8 passed / 1 ignored**（新增托盘菜单液态规格），ignored 冒烟 `smoke_tray_liquid_menu_registers_renders_and_disables` 实跑 **1 passed**（壳进程运行时 + 菜单桥接渲染/关闭注销/classic 释放）；release `cargo check -p minicard-shell -p minicard-bin` 0 warning；`cargo check -p minicard-bin --features dev-hooks` 与 `cargo check -p mini-card` 通过。未重跑全量 `cargo xtask test`。
7. **Gate 6 仍未关门**：真实壁纸/照片/视频上的面板与菜单观感/可读性标定、网络页列表↔密码页及数据行数变化的高度补间逐帧实拍、真实鼠标 hover/点击/滑动/滚动/密码输入法/失焦、Disabled 项与边缘夹紧菜单实拍、100%–200% DPI/多屏/混合 DPI、真实托盘图标入口/完整壳集成实跑（首次创建耗时、常驻空闲占用、双进程 WGC 下托盘菜单不自采样且不影响 live 对主窗捕获）、性能预算（动画帧时间/GPU p95/30s 静置/30 分钟 soak）、面板/菜单失败注入、release 运行时实拍、独立复验均未完成；Gate 3/4/5 其余收尾项与 Gate 7/8 也未完成。下一步：真实桌面复核面板/菜单观感与可读性并补动态高度/真实交互/托盘路径实跑，独立复验后再评估 Gate 7。

### 10.7 2027-01-01 工程加固轮（故障注入 / 性能计量 / 壳托盘入口实跑）

> 用户指示「继续做吧 我们视觉效果最后再调整好了」：本轮只做非视觉门槛，真实桌面观感/参数标定统一留到最后。证据细节见 [Gate 3–6 工程加固轮记录](../evidence/liquid-glass-gate3-6-hardening/README.md)。**默认仍 `classic`；改动未 commit；用户运行中的 release 实例/`%APPDATA%` 未动。**

1. **故障注入（仅 debug/dev-hooks，one-shot）**：`LiquidGlassRuntime` 新增 `MC_LIQUID_INJECT`：`start-fail-once` / `register-fail-once` / `die-after-renders:N` / `consumer-fail-once`（置 `consumer_failed`，走 3s 宽限重建）。隔离 release+dev-hooks + 受控合成底、`gate5-config`（九卡+Dock 10 表面）四例实跑：分别经历启动失败→5.03s 重试成功、渲染 5 表面后线程失败→宿主回退→5.04s 恢复、首次注册失败→4.95s 重试成功、消费端硬错误→3.03s 宽限重建→5.03s 恢复；最终均为 `surfaces_registered=10 / surface_renders=10 / healthy=true / fallback_surfaces=0 / last_error 空`，证明「失败整类回退经典 + 5s 退避恢复」链路可用。
2. **性能计量、口径修正与优化**：新增 `MC_LIQUID_PERF=1`（D3D11 timestamp query 量液态 GPU pass p50/p95/max；运行线程单拍 CPU 工作段；只在 debug/dev-hooks 生效）、`runtime_thread_cpu_ms`（`GetThreadTimes` 隔离量渲染线程 CPU）与 `MC_LIQUID_STATS_ONLY=1`（只写 stats.txt、不落画面帧）。首轮 GPU 报 p95 8.73ms 经查是 `End(t1)` 未立即 Flush 把帧间隔/等待计进耗时；修正后复测通过。另做两项静置优化：静置满 5s 后 `SetMinUpdateInterval` 500→1000ms；静置帧直接从 WGC 帧纹理建 SRV 做探针，不再每帧 `CopyResource` 整张 1920×1080，仅 changed 才拷入 `capture_tex`。最终实测（隔离 release+dev-hooks）：
   - 静置 30s（10 表面）：5s→23s 窗口 `frames_arrived 90→109`（1.06/s，`cur_interval_ms 500→1000`）、`frames_changed` 1→1、`surface_renders` 10→10、`frost_blur_passes` 2→2、`style_updates/interaction_updates/producer_timeouts=0`、`healthy=true/fallback=0`；**渲染线程自身 CPU 62.5ms/18.006s = 0.347% 单核（≤0.5% 预算）**。进程整体 9 卡+Dock 约 8.6–11.2% 单核（classic 基线同样高：九卡动画约 63 次/s 重绘、主循环 busy 5.8–6.2%），§7.1「整应用 0.5%」绝对值属既有基线问题未达，需另行优化卡动画/刷新节拍。
   - Dock 连续悬停（`MC_DOCK_SWEEP=1`，15s，68 渲染/83 样式更新）：运行线程 CPU 单拍 `p50=0.119 / p95=0.604 / max=3.705ms`（**p95 <2.0ms 预算**）；GPU 液态 pass `p50=0.012 / p95=0.025 / max=2.058ms`（**p95 <4.0ms 预算**；max 为首帧含 2 次霜化的 10 表面首渲）。纯离屏微基准（`perf_probe_surface_and_blur_gpu_time`，ignored）：Dock 1325×170 `surface_ps` 稳态 p50 0.015 / p95 0.056ms，1920×1080 两次高斯霜化 p50 0.401 / p95 0.664ms，与运行时计量同量级。
   - 探针优化回归（`closure-fixture-anim.ps1` 每 900ms 换色，9s）：`frames_changed=10 / surface_renders=100 / frost_blur_passes=20 / healthy=true / fallback=0`，变化检测正常、无漏检。
3. **壳进程真实托盘菜单入口**：壳进程 main 现初始化 `minicard_shell::log::init`（修复 `minicard_shell::mlog!` 在壳进程无 sink、release 下托盘日志丢失）；仅 debug 新增 `MC_TRAY_MENU_DEMO`（投递与真实托盘右键相同的 `WM_APP_TRAY` 消息，走真实 `on_tray_callback → tray_icon_rect → toggle → run_blocking` 路径）与 `MC_SHELL_EXIT_AFTER_MS`。隔离 debug 壳（`MC_ALLOW_MULTI=1` + 隔离配置 `enabled_roles=["menu"]`）实跑：启动菜单表面模式运行时 → 取真实托盘图标矩形锚点 168×76 DIP → 注册 `SurfaceRole::Menu` 并渲染（`renders=2 / blur_passes=2`）→ Esc 关闭注销（`registered=0 / fallback=0 / healthy=true / last_error 空`）→ 正常退出码 0；用户 release 实例仍在运行未受影响。限制：入口为同路径消息模拟而非物理鼠标点击；模态期间 `producer_timeouts=88`（消费端未取帧的 busy 重试，非失败）。
4. **自动化**：core `liquid_glass` 22 passed；shell `liquid::runtime` 1 passed（新增注入解析单测）、GPU golden `liquid::tests` 7 passed、手动性能探针 `perf_probe_surface_and_blur_gpu_time` 1 passed；`minicard-bin liquid_host` 8 passed；`mini-card tray_menu_native` 8 passed / 1 ignored；`cargo check --release -p minicard-shell -p minicard-bin` 0 warning；`--features dev-hooks` 与 `mini-card` check 通过；未重跑全量 `cargo xtask test`（既有环境探针）。
5. **非 dev-hooks 正式 release 冒烟**：隔离 target 构建 `cargo build --release -p minicard-bin --locked`（不带 dev-hooks，不覆盖 `target/release` 正式产物）+ 受控合成底 + `gate5-config` 跑 10s：日志显示运行时启动与 10 表面共享采集，退出码 0，无回退/失败/线程退出日志（见证据 README §4.1；未做 release 像素实拍与观感）。
6. **仍未关门**：渲染线程静置 0.347% 单核、Dock 悬停 CPU p95 0.60ms、GPU p95 0.025ms 均通过；整应用 0.5% 静置绝对值受既有九卡动画基线拖累未达（classic 同样 ~9–11%，需另行优化卡动画）。Gate 3–6 原未关门项（真实壁纸/视频观感按用户指示留到最后、动态高度逐帧、真实鼠标/IME、DPI/多屏、30 分钟 soak、非 dev release 像素实拍、面板/菜单 WGC/设备级失败注入、独立复验）与 Gate 7/8 仍未完成。

### 10.8 2027-01-01 续做（Gate 7 主界面玻璃预览第一轮）

> 证据见 [Gate 7 记录](../evidence/liquid-glass-gate7/README.md)。**主窗仍实色/原排版，不透明整窗；默认仍 `classic`，改动未 commit，用户 release 实例/配置未动。**

1. **新角色**：`SurfaceRole::Preview`（serde `"preview"`，`default_policy=TextFirst`，`base_recipe` 与 `Card` 共用 Clear/Deep）；`enabled_roles` 可单列 `"preview"` 实现主界面预览灰度；未列/`classic` 完全不启动壳进程预览运行时。
2. **预览区同源接入**：壳进程 `native_main::preview_liquid` 宿主按当前页/几何注册表面——Desk 页可见卡堆卡片（最多 3 张）用 `SurfaceRole::Preview` + `CardDensity` 分档，Dock 页预览条用 `SurfaceRole::Dock`（显示尺寸/圆角/模式按界面实际矩形与主题；偏移随页面滚动/切页/窗口移动用 `update_style` 更新，不重建纹理）。`Gfx` 新增多预览消费者（`bind_preview_liquid`/`draw_preview_liquid`），在现有圆角 clip 与卡片缩放变换内铺同源纹理；成功时 `card_chrome`/Dock `paint_inner` 自动跳过经典 veil/描边；失败/回退/无帧时返回 false，保持原经典 WUC 预览。
3. **运行时与生命周期**：壳进程运行时协调扩为 `MenuOnly`（Gate 6 `start_for_menus()`）与 `PreviewAll`（Gate 7 `start()`，批量 WDA 排除本进程可见顶层窗防自采样）；菜单模态会话期间不切换作用域；停止 `PreviewAll`（离开预览页/主窗隐藏/关闭角色/异常退避）即停线程并 `SetWindowDisplayAffinity(主窗, WDA_NONE)` 恢复主窗可捕获；5s 失败退避。指针在预览卡/条内移动经 `set_interaction` 驱动湿润光斑/高光；40ms 预览 timer 只在 serial/fallback 更新或重试到点时重画主窗（静置不重绘）。
4. **实跑（隔离 debug 壳 + 非产品合成底主窗帧）**：Desk 页 `preview liquid 期望 2 个预览表面`，`surface_renders=2 / frost_blur_passes=1 / frames_changed=1 / producer_timeouts=0 / healthy=true / fallback=0`；Dock 页（`MC_MAINUI_PAGE=dock`）`期望 1 个预览表面`，`surface_renders=1 / frost_blur_passes=1 / healthy=true / fallback=0`；首帧经典→后继同源液态对比图归档（`desk_liquid_frame.png` / `dock_liquid_frame.png`）。指针注入 5 点 `interaction_updates=10 / surface_renders=53`。关闭 `preview` 角色（`enabled_roles=["card"]`）无预览运行时/统计，主窗保持经典。真实桌面会话复跑 2 次也正常出帧（仅统计入库）。
5. **自动化**：core `liquid_glass` 22 passed（新增 Preview 与 Card 配方相等断言）；`minicard-mainui liquid_preview_keys` 1 passed；shell GPU golden `liquid::tests` 7 passed / 1 ignored；`minicard-bin liquid_host` 8 passed；mini-card `tray_menu_native` 8 passed / 1 ignored；release check 0 warning。
6. **Gate 7 未完全关门**：真实壁纸/照片/视频观感与预览指针逐帧视觉（按用户指示留到最后）、DPI/多屏、窗口拖动缩放/切页滚动动画逐帧、30 分钟 soak、release 像素实拍、独立复验；**已知边界**：`PreviewAll` 的 WDA 是窗口级全局属性，预览开启且主窗可见期间 live 进程的 WGC 也看不到主窗（停预览/隐藏/离开预览页即恢复），需最终验收确认可接受或评估分区遮罩；预览指针 `press` 未接。

### 10.9 2027-01-01 续做（Gate 8 收口 / 发布准备）

> 证据与清单见 [Gate 8 记录](../evidence/liquid-glass-gate8/README.md)。**本轮不改版本号、不打包、不发布、不 commit。**

1. **清理审计**：仅 debug/dev-hooks 的注入/计量/落盘/壳托盘台架钩子与 `MC_MAINUI_DUMP_SEQ` 等全部 cfg 门控；非 dev release 二进制不含 `MC_LIQUID_INJECT / MC_LIQUID_PERF / MC_LIQUID_DUMP_DIR / MC_LIQUID_STATS_ONLY / MC_TRAY_MENU_DEMO / MC_MAINUI_DUMP_SEQ` 等字符串（扫描记录见 Gate 8）；`.oil-ui` 本地脚本/合成底/证据草稿被 `.gitignore` 忽略、不进发行；无新增第三方依赖/无第三方液态玻璃代码分发。
2. **用户文档与回退**：根 `README.md` 新增「可选：液态玻璃（开发/灰度，默认关闭）」配置示例与回退开关；`docs/development.md` 记录 `preview` 角色、壳进程运行时作用域/WDA 边界与台架入口；默认 `classic` 与 0.1.7 已发布说明不改。
3. **性能/回退报告**：汇总于 Gate 3–6 加固轮与 Gate 7 记录（渲染线程静置 0.347% 单核 / Dock 悬停 CPU p95 0.60ms / GPU p95 0.025ms；故障注入 4 例 + preview 关闭角色回退 + 非 dev release 冒烟通过；整应用 0.5% 绝对值受既有九卡动画基线未达；WDA 边界见 §10.8）。
4. **灰度顺序**：建议按 `card → dock → panel → menu → preview` 逐角色写入 `enabled_roles`；任一角色异常仅该角色不生效/回退经典，删除该角色或改 `mode="classic"` 可整类手动回退；`intensity` 仅在 [0.6,1.3] 生效；配方版本不匹配自动回退经典。
5. **发布前仍需完成的外部验收项**（Gate 8 未宣称生产液态完成）：30 分钟 soak、真实壁纸/视频下人工观感与可读性确认、真实鼠标/IME/滚动/失焦、多屏与高 DPI、`cargo xtask test` 既有测试环境探针清理后的全量门禁、正式版本号/打包/发布说明/独立复验；用户明确要求继续后已尽量完成可自动化部分，未触碰运行中的 release 实例与 `%APPDATA%`。

### 10.10 2027-01-01 续做（主界面行槽/去说明、卡片配方首轮调校、Dock 悬停高光）

> 证据见 [行槽与卡片调校记录](../evidence/row-slot-and-card-tuning-2027-01-01/README.md)；规则同步到 [typography-system.md](../../typography-system.md)。默认仍 `classic`，未改用户 release 实例/配置。

1. **外观/设置去说明**：删除玻璃两滑杆说明、强调色说明、启动/通知三项说明、全局热键说明；保留页头副标题和天气城市/软件更新动态状态行（保留两行堆叠 44）。
2. **行槽量距（四页统一）**：单行行项按可见控件最高外框向上取偶做行槽（文字/滑杆 20、开关 24、输入 30、分段/按钮/色点 32、两行堆栈 44），同面板单行列表统一取最高槽；分割线仍在 16px 带正中（`B+8` / `B+16`）但从行槽量，32px 控件到线由 2/1px 修正为 8/7px；面板上下留白 12 从行槽算；标题带 32px 按钮时标题槽 32。外观三面板 98..298 / 314..458 / 474..570；设置面板 98/266/434/566、内容底 690；桌面显示 214..414、位置 430..616；Dock 左卡 320..648、右卡 60 组间留白等高，Dock 在 670/672 窗内仍无需滚动。新增/更新纯几何测试并实拍外观、设置（含滚到底）截图。
3. **卡片 Card/Preview 配方首轮**：`clarity` 0.42/0.36→0.12/0.08、`absorption` 0.16/0.34→0.06/0.22、`saturation` 1.22/1.26→1.36/1.32、`brightness` 0.012/0.0→0.022/0.012、`scatter` 0.10/0.05→0.025/0.02、`luma_guard` 0.122/0.095→0.155/0.115、柔化水线/倒角（`sheen` 0.80/0.68、宽 1.65/1.45、falloff 1.45/1.50；`bevel` 0.26/0.22、宽 11/10；`highlight_max` 0.74/0.70）；`frost_sigma`、几何光学、策略/强度不变。核心护栏测试全过（白字仍 ≥4.5:1）；隔离 live 合成底九卡 Clear/Deep 实拍：旧版清晰细线消失，绿底橄榄/蓝底冷蓝/橙底暖琥珀，白字清晰。
4. **Dock 悬停湿润高光**：`tick_dock` 改由 `hover_pt` 驱动 `liquid_ptr_dip` 并夹到条内（覆盖悬停放大图标/条上方放开区/状态格与 dev-hooks `MC_DOCK_DEMO`），新增 `dock_liquid_pointer` 纯函数与单测；Dock 配方提高 `glow`/`specular`、降低 `glow_falloff`（Clear 0.34/0.90/0.72，Deep 0.28/0.82/0.72）。实拍 rest/hover 对比帧显示指针处湿润高光随展开条更新，hover 运行 `interaction_updates=1 / style_updates=76 / healthy=true / fallback=0`。
5. **验证**：`minicard-mainui` 118 passed；core `liquid_glass` 22 passed；全量门禁与 shell GPU golden 结果见提交说明/证据 README；真实鼠标悬停逐帧未实拍，仍待最终人工观感复验。
