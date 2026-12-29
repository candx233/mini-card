# Gate 3 · 液态玻璃运行时 + weather 卡首个接入（首通 + 独立验收修复记录）

> 日期：2026-12-29（Asia/Shanghai）  
> 状态：**首通已跑通；独立验收发现的问题已修复并复验；Gate 3 其余交互/动态/预算项仍未全测，尚不宣称 Gate 3 完全关门、更不宣称生产液态完成。**  
> 验证环境：隔离配置（`MC_CONFIG_DIR=.oil-ui/gate3-config`、`MC_LIVE_INSTANCE=gate3`，debug 构建；不触碰用户正在运行的实例与 `%APPDATA%` 配置），真实 live 进程走通 **WGC 主屏采集 → 变化探针 → 霜化 → 表面着色 → NT 共享纹理 → weather 卡 `Gfx` D2D 呈现**；前景白字清晰、圆角无黑角、捕获帧里没有自有窗（WDA 自采样排除）；空闲门控生效（最终 10s：239 帧到达 / 12 帧变化 / 12 次表面渲染 / 227 帧跳过 / 0 busy / 0 回退）。**默认配置仍为 `classic`，不启动任何捕获/运行时。**
>
> 四轮独立验收（两轮全面 + 两轮聚焦）发现的问题均已修复并复验：第一轮 9 项（旧消费者阻塞重挂、主题 dirty-only 旧霜化、intensity 双重应用、丢帧重试、LUID/退避、WDA 前置与校验、探针 RGB 逐格差、回退强制重画、SetMinUpdateInterval 失败回退）；第二轮新阻塞 N-1（Gfx 不消费时 key 卡 1 → 大量超时误回退）改为**非阻塞 try-lock + 保留 dirty 延后重试、仅非超时硬错误才整类回退**；R-1（changed 遇隐藏/尺寸不符跳过后 dirty 被 `need` 挡死）改为 `have_capture` 门控；R-2 探针由 2×2 加密到 4×4 采样点/格并如实记录采样盲区；第三轮 R-3（越界 fallback + 待消费 key、消费端硬错误不可恢复）给 `Gfx` 加 fallback 态 key 归还，并把「消费端硬错误 `consumer_failed`（3s 重建）」与「合法越界临时 fallback（移回自动恢复、不重建）」分开；第四轮聚焦复验确认 R-3 与最终标准 10s 通过（`116 arrived / 1 changed / 1 render / 115 skipped / 0 busy / fallback=0 / cur_interval_ms=500 / last_error 空`），并指出合法越界 3s 误重建低严重度项，已通过 `consumer_failed` 与 `fallback` 分离修掉（`stop_all` 重置计时、ReleaseSync 失败也置 `consumer_failed`），主线随后自检 832 passed / 0 failed / 12 ignored / 0 warning，并复跑标准 10s：`497 arrived / 21 changed / 21 renders / 476 skipped / 0 busy / healthy=true / fallback=0 / last_error 空`（该轮桌面有动态 UI，`cur_interval_ms=16`）、末帧中心 BGRA=(152,151,120,255)/不透明 60280。全屏遮挡 3.5s 再露出的专项实测：`producer_timeouts` 为 busy 重试、`fallback=0`、`healthy=true`、露出后卡片重新绘制（见 [`covered_card_stats.txt`](covered_card_stats.txt)）。

## 1. 本次改动（产品路径，默认关闭）

| 位置 | 内容 |
|---|---|
| `native/minicard-core/src/config.rs`、`store/schema.rs` | `Config.liquid_glass: LiquidGlassConfig`；`settings.toml` 顶层独立 `[liquid_glass]` 节（`mode/recipe_version/intensity/enabled_roles`），旧配置缺省 = `classic`，经典 `GlassProfile` 不动 |
| `native/minicard-shell/src/liquid/runtime.rs`（新） | **`LiquidGlassRuntime`**（进程单例，live 持有）：中央 D3D11 + 嵌入 HLSL；WGC 主屏 `CreateFreeThreaded` 采集；WDA 排除本进程全部**可见**顶层窗（先于 `StartCapture`，并每 200ms 重新枚举/设置，结果校验失败即整类回退）；变化探针；精确可分离高斯霜化；每表面 `surface_ps` 输出到 **NT handle + keyed mutex 共享纹理**（BGRA8 预乘）；`MinUpdateInterval` 500ms↔16ms 自适应（设置失败即回退）；设备丢失/捕获关闭/连续超时/健康失败 → 全部通道 `fallback=true` |
| `native/minicard-shell/src/liquid/probe_ps.hlsl` + `compiled/probe_ps.cso`（新） | 64×36 变化探针：每格 4×4=16 个双线性采样点取均值（1080p 下约每 7.5px 一个采样点）；CPU 只读回这 2304 格的 **RGB 三通道派生摘要**，以「单格最大通道差 > 0.05 或 全屏平均 > 0.002」判断是否变化。仍属采样摘要而非整格面积平均：落在采样间隙的极小（约 <8px）变化/极短闪烁可能漏检，采样点上的高对比闪烁可能多触发一次重渲染（见 §5） |
| `native/minicard-shell/src/gfx.rs` | `Gfx::attach_liquid(Arc<SurfaceChannel>)`（`OpenSharedResource1` → keyed mutex → 本地拷贝 + D2D 位图）、`detach_liquid()`、`liquid_channel_id()`、`adapter_luid()`；`begin()` 在基准变换（含 `MC_SS`）下 `pump_liquid()` 满窗绘制（超时/回退/无帧不画 → 经典 WUC 背板）；`resize()` 置回退；`liquid_frame_active()` 供前景让位；`device/ctx11` 改为无条件保留（release 液态消费者也需要） |
| `native/minicard-draw/src/card_chrome.rs` | `liquid_frame_active()` 时跳过经典 veil 与 1px 描边（液态 shader 已产出整块材质），前景内容不动 |
| `native/minicard-bin/src/live/runtime/liquid_host.rs`（新） | 接线层：按 `[liquid_glass]`（`mode=auto` + `enabled_roles` 含 `card` + 版本=1）启停；**只接第一张启用的 weather 卡**；`Light→Clear / 其它→Deep`；hover→指针湿润光斑；`Gfx` 重建/运行时重启（按通道身份判断）重新挂接；新帧 `serial` 增加 → `win.next_draw=now` 重画；LUID 不一致/启动失败/不健康/挂接失败 → 摘掉旧消费者 + 强制重画 + 5s 退避保持经典 |
| `native/minicard-bin/src/live/runtime.rs` | 主循环仅两处：`let mut liquid_host = LiquidHost::new();` 与每拍绘制选择前 `liquid_host.sync(&cfg, &mut wins, now);` |

## 2. 运行与复跑

```powershell
# 隔离配置（weather 单卡，z_order Normal，液态 auto + card；不碰用户 %APPDATA% 配置/运行实例）
$env:MC_CONFIG_DIR      = 'F:\mini-card\.oil-ui\gate3-config'
$env:MC_LIVE_INSTANCE   = 'gate3'                               # 避开用户 live 的单实例 Mutex
$env:MC_LIQUID_DUMP_DIR = 'F:\mini-card\.oil-ui\gate3-dump'     # 仅 dev-hooks：抓帧/统计落盘
cargo build -p minicard-bin --locked
.\target\debug\minicard-bin.exe --live --font C:\Windows\Fonts\msyh.ttc --exit-after 10000
```

- live 日志（[`run_stdout.txt`](run_stdout.txt)）：`live：1 张卡窗口`、`液态玻璃运行时已启动：主屏 1920x1080，WDA 已排除全部自有顶层窗（先于 StartCapture）`、`液态玻璃运行时启动（Gate 3：仅 weather 卡；WGC 采集 + 共享纹理）`、天气刷新正常、退出。
- weather 卡几何：270×224 DIP @ 96 DPI，位于 (1548,230)（盖在桌面右侧面板/头像上，背景有白、粉、橙等颜色）。

## 3. 实测证据（`.oil-ui/gate3-dump` → 本目录副本）

| 证据 | 内容 |
|---|---|
| [`weather_card_presented_frame.png`](weather_card_presented_frame.png) | `Gfx::write_frame` 读回的 weather 卡实际呈现帧（270×224）：白字“Los Angeles / 14° / 今天 明天 后天 …”清晰、无重影；背景是**有色磨砂液态**——白/灰底被压成柔和中灰玻璃，背后头像的暖橙/粉色透进来成柔和色块；顶部/左上可见细亮水线 + 内倒角；圆角边缘透明 AA、无黑角（四角 RGBA=(0,0,0,0)，不透明 60280 / 半透明 AA 80 / 透明 120 像素）。 |
| [`weather_card_liquid_texture.png`](weather_card_liquid_texture.png) | 同一帧运行时写入共享纹理的**纯液态背景**（不含 D2D 前景）：可单独对照背景继承/折射/水线/高光。 |
| [`wgc_capture_frame.png`](wgc_capture_frame.png) | 运行时捕获到的整屏桌面帧：自己的 weather 卡/其它自有窗**不在画面里**（WDA 生效）；独立验收抽检天气卡屏幕矩形 2250 个采样点仅 11 个（0.16%）与呈现帧像素接近（相近灰背景巧合），不存在自采样递归。 |
| [`stats.txt`](stats.txt) | 最终版 10s 运行最后一拍统计：`frames_arrived=239`、`frames_changed=12`、`surface_renders=12`、`idle_frames_skipped=227`（95.0% 跳过）、`producer_timeouts=0`、`healthy=true`、`fallback_surfaces=0`、`cur_interval_ms=500`、`last_error` 空。变化帧只跑 12 次霜化/表面渲染并递增 12 次 `serial`；`cur_interval_ms=500` 表明无变化后状态机已落回静置档。 |
| [`hot_switch_classic_to_auto_card.png`](hot_switch_classic_to_auto_card.png) | 热切换复验：auto → classic（2s 时改 settings.toml）→ auto（4.5s 改回）；[`hot_switch_stdout.txt`](hot_switch_stdout.txt) 记录“运行时启动 → 线程退出/回退 → 再次启动”，[`hot_switch_stats.txt`](hot_switch_stats.txt) 第二轮统计 `228 arrived / 30 changed / 29 renders / 196 skipped / 16 busy / healthy=true / fallback=0 / last_error 空`；末帧中心 alpha=255、不透明 60280 px —— **已重新铺上液态玻璃**（修复前此处仍是经典半透明纱，中心 alpha=113）。 |
| [`covered_card_recovered_frame.png`](covered_card_recovered_frame.png) + [`covered_card_stats.txt`](covered_card_stats.txt) | N-1 专项：运行中途用 TopMost 小窗完全盖住 weather 卡 3.5s 再移开（live 主循环遮挡闸门跳过绘制 → Gfx 不消费 key）。统计 `256 arrived / 26 changed / 16 renders / 229 skipped / 36 busy / healthy=true / fallback=0 / last_error 空`；遮挡期间只有非阻塞 busy 重试（36 次）不累计失败、不回退；`card_frame.txt` 记录末次呈现于 10.6s（遮挡约 1.8–5.3s，之后重新绘制成功）。 |

**空闲门控证据解读**：WGC 持续送帧（Gate 0 实测），探针只判定真正变化的帧（首帧 + 桌面/窗口/悬停等变化），只有这些帧会跑霜化/表面渲染并递增 `serial` 触发 `Gfx` 重画；其余被跳过，不跑霜化、不重写共享纹理、不 Present —— 打断「Present 排除窗 → WGC 再送帧」自激环。生产只回读 64×36 派生摘要格（仅判断变/没变，不读回画面像素原文、不落盘/日志/网络）；这是相对方案 §4.2「生产关闭读回」的**唯一最小例外**，已向用户说明并按「继续」采纳；若后续要求严格遵守，可改 DXGI Desktop Duplication 或接受静置延迟。

## 4. 独立验收发现并已修复的问题（2026-12-29 复核）

| 问题（严重度） | 修复 | 复验 |
|---|---|---|
| `Gfx` 旧消费者阻塞重挂：classic→auto / 不健康重试后仍停经典（阻塞，已复现） | `Gfx::detach_liquid()`、`liquid_channel_id()`；`stop_all` 摘消费者 + `win.next_draw=now` 立即重画；sync 按通道身份判断重挂，不再只看 `Some` | 热切换实测恢复液态（见上表）；不健康路径同源 |
| dirty-only 样式变化（主题切换）沿用旧 σ 霜化；多表面不同 σ 串用（阻塞） | 霜化缓存按 σ 复用：`need_blur = frost 的 σ 与本表面 σ 不同或缺失`；changed 时清空缓存后逐表面按需重算；删除空块 | 代码复核 + 全量测试通过（未单独在静态桌面做主题切换视觉抓帧，列入未验证） |
| `intensity` 被应用两次（非默认值平方缩放） | `LiquidSurfaceSpec::recipe()` 只取基础配方，`ShaderUniforms::from_recipe` 统一乘一次 | 代码复核；默认 1.0 证据/测试不受影响 |
| changed 帧遇 keyed mutex 超时/隐藏/尺寸不符被丢且不重试（第一轮初版）→ 第二轮 N-1/R-1 再修正 | 第一轮先加 `dirty=true` 重试；第二轮把生产者改为 `AcquireSync(0,0)` 非阻塞 busy 重试并删除连续超时回退，并用 `have_capture` 解除 `need` 对 `frost_sigma.is_some()` 的依赖 | 最终：标准 10s `producer_timeouts=0`；遮挡 3.5s 专项 36 busy、0 回退、露出后重绘（见 §4 第二轮条目与 §3 遮挡证据） |
| LUID 未校验；attach/register 失败每拍重试刷日志 | `LiquidGlassRuntime::adapter_luid()` 与 `Gfx::adapter_luid()` 比对，不同 → 整类回退 + 5s 退避；挂接/注册失败同样 `stop_all` + 5s 退避 | 代码复核；本机两侧同卡（enabled 检查通过） |
| WDA 首次应用晚于 `StartCapture`、失败被忽略；HWND 复用漏窗 | WDA 枚举前置到 `StartCapture` 之前；每 200ms 对全部自有可见顶层窗重新设置并校验结果，失败 → 回退；跳过不支持 WDA 的 `PseudoConsoleWindow`（测试启动器重定向 stdio 的伪控制台，非产品窗口） | 本次 10s 运行日志“已排除全部自有顶层窗（先于 StartCapture）”；自采样抽检 0.16%；调试中 WDA 失败路径也确实触发了整类回退并保持经典（未黑窗） |
| 探针仅用全屏平均亮度：局部小变化/等亮度色相变化漏检（第一轮初版改为逐格 RGB，阈值 >0.02；第二轮再收紧为 4×4 采样 + 单格 >0.05/全屏平均 >0.002，见下方 R-2 行） | 改为逐格 RGB 三通道最大差比较；最终版见 R-2 行 | 标准 10s 最终运行 12 changed / 12 renders / 227 of 239 skipped，`cur_interval_ms=500` |
| 运行时不健康时未强制重画，静置卡可能长时间停留旧液态帧 | `stop_all` 对所有已注册表面的窗口 `detach_liquid()` + `next_draw=now` | 同阻塞-1修复；WDA 失败调试运行中日志显示立即回退经典 |
| `SetMinUpdateInterval` 结果被忽略 | 设置失败 → `record_error` + 线程退出整类回退；成功才更新 `cur_interval_ms` | 代码复核 |
| 消费者超时判定未包含 S_FALSE(1)；`MC_SS>1` 下液态只铺 1/ss；`register` 失败泄漏共享句柄 | `pump_liquid` 判定统一 `0x102/1/DXGI_ERROR_WAIT_TIMEOUT`；`pump_liquid()` 移到基准 ss 变换之后按 DIP 满窗绘制；`register` 先建 RTV 再导出 NT handle | 代码复核；默认 release `ss=1` 不受影响 |
| 根目录残留 `capture_frame.png`/`card_frame.png`、台架退出码怪值、若干文档过时 | 删除残留；`liquid-bench` 成功路径显式 `exit(0)`；更新文档 | `git status` 无多余文件；Gate 2 字节码数量/大小更正为 5 个（probe 改 4×4 后 18500B） |
| **第二轮 N-1**：Gfx 不消费（被遮挡/跳过绘制）时 producer 持 key 1 等待，4ms 超时累计 200 次后误回退并刷错误 | 生产者改 `AcquireSync(0, 0)` 非阻塞尝试：超时=消费端未取走上一帧，保留 `dirty` 下一拍重试（计入 `busy` 统计，**不计失败/不回退**）；仅非超时 Acquire/Release 失败、blur 失败等硬错误才置 `stop` → 线程退出整类回退 + 宿主 `stop_all`；成功渲染清空 `last_error`；宿主 LUID 读不到也按不一致回退 | 标准 10s：`producer_timeouts=0`、`last_error` 空；遮挡 3.5s 专项：36 busy、`fallback=0`、露出后 10.6s 重新绘制（见证据表） |
| **第二轮 R-1**：changed 帧遇隐藏/最小化/尺寸不符/越界跳过后 `frost_sigma` 已清空，`need` 被挡死不再重试 | 增加 `have_capture` 状态；`need = (changed || dirty || !ever_rendered) && have_capture`，dirty 重试不再依赖 frost 已存在（`need_blur` 会按需重算） | 代码复核；`gpu_blur` 失败改致命回退；遮挡/尺寸不符路径保留 dirty |
| **第二轮 R-2**：探针每格仅 4 个采样点，极小局部/短闪烁可能漏检或误触发 | 探针 `probe_ps.hlsl` 改为每格 4×4=16 个采样点（约每 7.5px 一个），阈值调为单格 RGB 最大通道差 > 0.05 或全屏平均 > 0.002；文档如实写明“派生采样摘要，非面积平均，极小(<~8px)变化/极短闪烁仍可能漏检/多渲染一次” | 重新 fxc 编译 5 个 CSO 一致；标准运行 12 changed / 12 renders、227/239 帧跳过 |
| 其它小项：`register` 时 WDA 返回值被忽略；`last_error` 成功后不清；LUID 读不到被跳过 | `register` 的 `SetWindowDisplayAffinity` 失败即拒绝注册；成功渲染清 `last_error`；`gfx.adapter_luid() != Some(rt.adapter_luid())` → 回退 + 5s 退避 | 代码复核；本机运行 `last_error` 空 |
| **第三轮 R-3**：越界回退（`fallback=true`）叠加「已产出未消费（key=1）」可能环形等待；`Gfx` 消费者硬错误 `failed` 后不可恢复 | `Gfx::pump_liquid`：fallback 状态下仍对 `serial > seen` 做一次非阻塞 `Acquire(1,0)/Release(0)` 归还 key（不拷贝、不绘制、不置 `has_frame`）；`Acquire`/`Release` 非超时失败置 `failed + fallback + channel.consumer_failed`；`LiquidHost` 仅在 `consumer_failed` 持续 3s 时 `stop_all`（摘消费者、强制重画）+ 重建运行时/通道（5s 退避）；合法越界只置 `fallback`（临时经典，移回屏内自动恢复）不触发重建；`stop_all` 重置计时 | 复验通过（代码审查 + 最终标准 10s：116 arrived / 1 changed / 1 render / 115 skipped / 0 busy / fallback=0 / 500ms / last_error 空）；越界竞态未实跑（列入未验证） |

## 5. 未做 / 未验证（Gate 3 关闭前仍需补）

- **交互/动态实拍未做**：卡片拖动（窗口移动/跨屏）、严格主题切换（Light↔Dark）的视觉抓帧、悬停/按压光感抓帧（hover→湿光已接；按压仍只有既有 D2D 反馈）、动态壁纸/视频/背后普通窗口移动最小化、`recover_card_gfx` 重建后重挂实拍、失败注入回退（WGC 拒绝/捕获关闭/设备丢失/TDR）的正式实跑、30s 静置 CPU/唤醒与交互帧时间/GPU 预算复测、30 分钟 soak。
- **探针局限（R-2）**：64×36 格 × 每格 4×4 采样点是采样摘要而非整格面积平均——落在采样间隙的极小（约 <8px）局部变化/极短闪烁可能漏检；采样点上的高对比闪烁可能触发一次额外重渲染并把活跃期延长 2s（1Hz 光标类闪烁可能让静置回不到 500ms）。未做误报率与静置唤醒预算实测；后续可换更密探针/整格面积平均或把静置窗口调长。
- **遮挡暂停**：卡片被全屏窗口完全遮挡时运行时仍会做 WGC 探针与（未遮挡表面才需要的）渲染尝试，只是不产新帧/不回退；方案 §4.2 的“没有可见液态表面时暂停会话与帧池”尚未实现。
- 仅 **debug 构建 + 单显示器 1920×1080@96DPI + 单张 weather 卡** 跑通；release 运行时实跑未做（`cargo check --release -p minicard-shell -p minicard-bin` 无 warning/error；`cargo xtask build-release` 的 native 已成功，整包 shell 因用户正在运行的 `target\release\mini-card.exe` 进程锁 `os error 5` 未能替换——环境锁，不是编译失败）。多屏/混合 DPI/HDR、锁屏/RDP/受保护内容/TDR、真实动态壁纸未验证。
- Gate 4（九卡全量）、Gate 5（Dock）、Gate 6（面板/菜单）、Gate 7（主界面预览）未开始；性能上目前是全分辨率精确高斯（与 Gate 2 golden 同式），未做半分辨率/金字塔优化。
- 当前配方（Gate 1 草案）在真实白底上因 TextFirst 亮度护栏把背景压成偏深中灰（白字可读性优先）；是否更接近目标参考图“浅灰绿/橄榄透底”的观感，需要真实壁纸/绿植底实拍后按方案 §7.2 调参验收。
- `MC_LIQUID_DUMP_DIR` 落盘（capture_frame/surface_shared_frame/card_frame/stats）只在 dev-hooks/debug 编译；独立验收对 release 二进制 ASCII 扫描确认不含这些字符串与 `liquid-bench`。

## 6. 复验命令（debug）

```powershell
cargo test -p minicard-core --lib liquid_glass --locked          # 19 个 core 单测
cargo test -p minicard-shell --lib liquid::tests --locked -- --nocapture --test-threads=1   # Gate 2 golden（约 50s）
cargo xtask check                                               # workspace 全 targets（debug）
cargo check --release -p minicard-shell -p minicard-bin --locked  # release cfg 编译检查
cargo xtask test                                                # 全量并行（832 passed / 0 failed / 12 ignored）
```
