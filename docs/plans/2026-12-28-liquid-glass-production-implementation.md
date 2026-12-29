# Mini Card 液态玻璃生产实现方案（阶段 2.1）

> 日期：2026-12-28（Asia/Shanghai）  
> 状态：**已获用户授权开工（2026-12-28 晚）；2026-12-29 晚回填最终进度见 §10。** Gate 0 台架实测 GO（有条件；[证据](../evidence/liquid-glass-gate0/README.md)）、Gate 1（`minicard-core::liquid_glass`）与 Gate 2（独立 HLSL 嵌入 + CPU/GPU golden；[证据](../evidence/liquid-glass-gate2/README.md)）已完成并通过；Gate 3 运行时 + weather 卡首通完成，并经 4 轮独立验收/复验无阻塞级问题（[记录](../evidence/liquid-glass-gate3/README.md)）。**Gate 3 尚未完全关门**：拖拽/跨屏、Light↔Dark 主题视觉实拍、hover/按压视觉、动态壁纸/视频、失败注入实跑、30s 预算/30 分钟 soak、完整 release 运行时实拍未做；Gate 4（九卡）、Gate 5（Dock）、Gate 6（面板/菜单）、Gate 7（主界面预览）、Gate 8（收口发布）未开始。**施工记录（与原文假设的差异）**：Gate 0 实测本机 WGC 静置仍持续送帧、`DirtyRegions` 每帧报整屏、`AcquireSync` 超时返回正数 HRESULT `0x102`；Gate 3 据此改用 `MinUpdateInterval` 500ms↔16ms 自适应 + GPU 端 64×36×4×4 采样派生摘要探针（仅回读「有没有变」，不读回画面原文、不落盘/日志），作为对 §4.2「生产关闭读回」的唯一最小例外（按用户“继续”采纳）。阶段 1 的最终观感方向已获用户认可（“感觉差不多了，可以制作计划了”）。  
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
| Gate 4 · 九卡全量 | **未开始** | — |
| Gate 5 · Dock | **未开始** | — |
| Gate 6 · 面板/菜单 | **未开始** | — |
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

重启应用后仅第一张启用的 weather 卡生效；删除该节/缺省即经典 WUC。隔离调试见 `docs/development.md` 的液态玻璃台架小节。
