# EVIDENCE · 日历卡节日底边与年月标题底边对齐

日期：2026-11-23 · 本机 96 DPI / 100% 缩放 · 桌面卡 240×180 · native_cards=true · live ss=2（日志已确认）

## 1. AC 对照表（结论先行）

| AC | 结论 | 证据（命令 → 输出摘要） |
|---|---|---|
| AC1 原生 ss=2（生产口径）底边差 ≤0.15px | **通过** | `a240_ss2.bgra`（release 构建）→ 标题 29.07 / 节日 29.10 → **−0.03px**；最后满覆盖行同为 29 |
| AC2 DWrite 几何底边差 ≤0.15px | **通过** | `cargo test -p minicard-cards calendar::ink_bottom_tests` → 节日 2.220 vs 标题 2.164 → 0.056px（30 个节日全部 ≤0.15；最差 建党节 0.145） |
| AC3 交付尺寸与缩放口径 | **通过** | 交付尺寸 240×180 ss=2 → **−0.03px**；4:3 最大档 480×360 ss=2 → **+0.04px**；token 线性测试通过（`0.03125r`）；手改非 4:3 尺寸的残差见 §5.6 |
| AC4 Web DSF=1 / DSF=4 | **通过** | DSF=1：28.00 vs 28.00 → **0.00px**；DSF=4：28.76 vs 28.88 → **−0.12px**；`_holiday_final.html` 计算样式 top=0.5px |
| AC5 回归 | **通过** | 无节日（2026-10-29）ss=2 与修改前 **逐字节相同**（SHA 相同）；music/todo/disks/net/weather/notify 与旧 release 逐字节相同（music 是时间相关，连跑两次旧版也不同，已单独判定）；标题/节日/‹› 布局矩形与修改前逐值相同（见 §3） |
| AC6 工程门 | **通过** | `cargo test -p minicard-cards` 130 passed；`-p minicard-draw` 59 passed；`-p minicard-bin` 47 passed / 1 ignored；`cargo build --release -p minicard-bin` 通过；release 与 debug 出图逐字节相同 |
| AC7 范围门 | **通过** | `git diff --stat` 仅 4 个文件 + 探针；未改字体/字号/颜色/行高/水平布局/节日数据/动画曲线 |

## 2. 修复前后像素（同一测量脚本、同一天 2026-11-23「下元节」）

`python .engineering\cal-holiday-ink-bottom\measure_ink.py <dump> --ss <n>`：
底边 = 最后一个有墨行 + 该行墨量/满墨中位数（0..1 覆盖），单位 = 设计 px（240 卡）。

| 口径 | 修复前 标题/节日 | 差 | 修复后 标题/节日 | 差 |
|---|---|---|---|---|
| 原生 240×180 ss=2 盒降采样（用户所见） | 29.07 / 28.44 | +0.63 | **29.07 / 29.10** | **−0.03** |
| 原生 360×270 ss=2（1.5× 验证） | 43.08 / 42.18 | +0.90 | **43.08 / 43.18** | **−0.07**（design px） |
| 原生 240×180 ss=2 · 春节 2026-02-17 | — | — | 29.08 / 29.21 | −0.13 |
| 原生 240×180 ss=2 · 国庆节 2026-10-01 | — | — | 29.07 / 29.09 | −0.02 |
| 原生 240×180 ss=2 · 元旦 2026-01-01 | — | — | 29.07 / 29.00 | +0.07 |
| 原生 240×180 ss=2 · 寒衣节 2026-11-09 | — | — | 29.07 / 29.11 | −0.04 |
| 原生 240×180 ss=2 · 建军节 2026-08-01 | — | — | 29.07 / 29.12 | −0.05 |
| 原生 240×180 ss=2 · 感恩节 2026-11-26 | — | — | 29.07 / 29.03 | +0.04 |
| Web Edge DSF=1（240×180） | 28.00 / 27.00 | +1.00 | **28.00 / 28.00** | **0.00** |
| Web Edge DSF=4 | 28.76 / 28.38 | +0.38 | **28.76 / 28.88** | **−0.12** |

尺寸 sweep（原生 ss=2，2026-11-23，单位 = design px；底边差 = 标题−节日）：

**交付尺寸（UI 固定 4×3 格，尺寸面板已移除）**

| 卡片尺寸 | 修前 | 修后 |
|---|---|---|
| 240×180（1×，用户卡） | +0.63 | **−0.03** |

**4:3 手改档抽验（非 UI 固定尺寸，只能改 config 到达；仅抽验，不承诺）**

| 卡片尺寸 | 修前 | 修后 |
|---|---|---|
| 480×360（2×，8×6 格最大档） | +0.54 | **+0.04**（独立检验者复测 +0.09/+0.14） |

**诊断尺寸（4:3 等比，`--w/--h` 手传；非 60 格合法档，仅用于看趋势）**

| 卡片尺寸 | 修前 | 修后 |
|---|---|---|
| 180×135（0.75×） | +0.49 | **+0.04** |
| 300×225（1.25×） | +0.61 | **+0.02** |
| 360×270（1.5×） | +0.90 | **−0.07** |

**手改 config 才可达的非 4:3 合法尺寸（60 格整数倍；独立检验者按 layout 窗口复测）**

| 尺寸 | 修前 | 修后 | 说明 |
|---|---|---|---|
| 120×120（0.5×） | +1.15 | +1.15 | token 0.25 DIP 低于 DWrite 0.5 DIP 取整步进 → 不生效；非用户可达路径 |
| 180×120（0.667×） | +0.19 | +0.19 | 同上（token 0.333 被吞）；残差本身已 <0.25 |
| 360×240（1.333×） | +0.79 | −0.21 | 过冲到另一侧，仍 <0.25；非交付尺寸 |

> 注：上表非 4:3 数字来自独立检验者（按 `--debug-layout` 真实矩形开窗测量）；本目录 `measure_ink.py`
> 的 x 区间按 4:3 缩放，只对 4:3 档精确，非 4:3 档不要用它的绝对值下结论。

浅色主题（`--theme-light`，240×180 ss=2）：修后标题 29.04 / 节日 29.10 → **−0.06px**（几何与深色一致）。
Web 浅色主题（DSF=1/4）：两者最后墨迹行相同（28/29），无异常。

截图：`native_before_head9x.png` / `native_after_head9x.png`（原生 ss=2 降采样后 9× 放大）、
`web_final_4x_head.png`（Web DSF=4 头部）。

## 3. 回归明细

- 无节日：`before_noholi_ss2.bgra` 与 `a_noholi_ss2.bgra` SHA-256 相同
  （`D543E23E…015B78`）——节日为空时 `holiday_dy` 不参与绘制。
- 其它卡（旧 release vs 新 debug，同参数 ss=2）逐字节相同：
  `todo` / `disks` / `net` / `weather` / `notify`；`music` 两次运行旧版也不相同（时间驱动 marquee/封面），
  与本次改动无关，已用旧版自比对排除。
- 布局矩形（`--debug-layout`，修改后）：标题 `x=12 y=10 91.20×20.80`、节日 `x=110.20 y=13.14 39.00×16.90`、
  ‹ › `186,10.4 / 208,10.4` —— 与修改前日志逐值相同（本次只在绘制层加 y 偏移，没有动 layout）。
- 滚动裁切带：clip bottom = title.y + title_lh = **30.80**；节日修后墨迹底边 **29.10** → 余量 1.70px，滚动/收尾不会被裁。
- Web 计算样式（`web_computed.html`，Edge `--dump-dom`）：
  `{"holiday":"下元节","top":"0.5px","position":"relative","fs":"13px","holiRect":[111.48,13.5,39,16.89],
  "titleRect":[12,10,92.48,20.8],"leadH":20.8}` —— 行盒/裁切带高度未变（20.8），节日盒底 30.39 < 30.80。

## 4. 复验命令

```powershell
# 1) 原生生产口径（无节日的日期应逐字节等于修改前）
$env:MC_CAL_DATE='2026-11-23'; Remove-Item Env:MC_CAL_HOLIDAY_DY -ErrorAction SilentlyContinue
F:\build-targets\release\minicard-bin.exe --probe calendar --no-glass --glass 0 `
  --w 240 --h 180 --x 40 --y 40 --ss 2 --dump .engineering\cal-holiday-ink-bottom\verify.bgra
python .engineering\cal-holiday-ink-bottom\measure_ink.py .engineering\cal-holiday-ink-bottom\verify.bgra --ss 2

# 2) 单元测试（含墨迹底边回归）
cargo test -p minicard-cards calendar::ink_bottom_tests
cargo test -p minicard-draw

# 3) Web 预览（Edge headless DSF=1/4，脚本同 §2）
python docs\verify\minicard_center\_probe_holiday.py 2026-11-23 verify

# 4) A/B 钩子（只影响 probe，不改生产）
$env:MC_CAL_HOLIDAY_DY='0'   # 退回修改前
Remove-Item Env:MC_CAL_HOLIDAY_DY   # 用 Tokens 默认值
```

## 5. 残余风险与未验证项（显式）

1. **`--ss 1` 诊断口径**：修后底边差仍 ≈2.3px（1× DWrite 栅格吸附；几何补偿在 1× 被取整成 0）。
   契约非目标；生产 live 默认 ss=2（日志 `超采样 ss=2` + `DComp 1/2 缩放`），实拍与 ss=2 探针一致。
2. **字体版本/回退**：标定基于本机 Microsoft YaHei（ascent 1.0581 / descent 0.2617）。换机若字体版本不同、
   或缺雅黑回退到 Segoe UI/其它 CJK，墨迹差可能偏 0.1–0.3px；单测在缺雅黑时自动跳过。
3. **原生/Web 字面差异（另案）**：600 字重在原生是 YaHei Bold、Chromium 侧表现更接近 Regular/合成；
   两边标题字形不完全一致，本任务只对齐各自底边，没有统一字面。
4. **Web 高 DPI**：0.5px 偏移在 DSF=4 下几何差 −0.12px（AC4 通过）；DSF=2/3 未逐档截，按线性外推应在 ±0.2px 内。
5. **交付/部署（已关闭）**：2026-11-24 18:27 已重建 native + Tauri 并重启，运行中的桌面卡/主界面均为新构建
   （见 §8）。此前"运行中是旧副本"的缺口已消除。
6. **手改 config 的非 4:3 尺寸**（UI 无法到达；尺寸面板已移除、日历固定 4×3 格）：
   DWrite 基线按设备像素取整（ss=2 → 0.5 DIP 步进），亚阀值 token 会被吞：
   120×120 / 180×120 修后不生效（残差 +1.15 / +0.19 canvas px）；360×240 修后 −0.21（过冲另一侧）。
   240×180 与 480×360 两个 4:3 合法档均 ≤0.04。若将来恢复缩尺寸，需按 ss/相位做运行时补偿。
7. **DPI 相位**：DWrite 基线取整是相位相关的；其他 DPI（如 125%）+ ss=2 的等效步进小于 0.5 DIP，
   预期更准；本轮只在 96 DPI 做过像素验证。
8. **翻月滚动的节日像素帧未拍**：`--probe cal-flip` 的旧节日是空串，探针出图不含节日文字；
   已用几何核验（节日墨迹底 29.10 < 裁切带 30.80，余 1.70px）替代，未做节日动画逐帧像素证据。
9. **Web DSF=2/3 未逐档截图**：只验了 DSF=1/4（契约两档）；按 0.5px 线性偏移外推应在 ±0.2px 内。

## 6. 变更清单

| 文件 | 改动 | 对应 AC |
|---|---|---|
| `native/minicard-cards/src/calendar.rs` | `Tokens::holiday_dy = 0.03125r`；`draw_header_text` 当前/旧节日绘制 y 下移；墨迹底边回归测试 2 条 | AC1–AC3, AC5 |
| `native/minicard-draw/src/text.rs` | 只读度量 `TextEngine::ink_descent`（overhang 底边相对基线） | AC2 |
| `native/minicard-bin/src/probe.rs` | 日历探针支持 `--w/--h`（尺寸验证）与 `MC_CAL_HOLIDAY_DY` A/B 钩子；注释写明默认尺寸 | 验证工具 |
| `native/minicard-bin/src/main.rs` | 日历/cal-flip 探针**没显式给 `--w/--h` 时按 240×180 建窗**（修独立检验者 V3 的默认口径回归）；`w_set/h_set` 记录显式参数 | 验证工具 |
| `web/card.html` | `.cal-holiday` 加 `position:relative; top:0.03125rem` + 标定注释 | AC4 |
| `.engineering/cal-holiday-ink-bottom/` | 契约/台账/测量脚本/取证图/dump | — |

临时 DWrite 度量探针 `native/minicard-draw/examples/inkprobe.rs` 仅用于标定，取证后已删除（不在最终 diff 内）。

## 7. 独立检验轮次（检验者只读，未改源码）

### 检验轮次 1（首轮）

检验者结论：AC1–AC7 全部通过；提出 1 条 S3（V1 非默认尺寸相位）与 3 条 S4（V2 契约数值漂移、
V3 探针默认尺寸回归、V4 测试阈值宽于 AC），外加交付缺口 V5。处置：

| 编号 | 处置 | 复验 |
|---|---|---|
| V1 非默认尺寸相位 | **接受为契约外限制**：SPEC AC3/非目标/D6 + EVIDENCE 残余风险 6 显式记录；用户卡 240×180 不受影响；手改尺寸无回归（120/180 前后相同，360 从 +0.79 → −0.21） | 数字见 §2 表 |
| V2 SPEC D3 仍写旧值 | **已修**：D3 在检验期间已更新为 0.03125/0.03125rem；检验者读到的是更新前版本。当前 SPEC 与实现一致 | `Select-String SPEC.md '0.028|0.0625'` → 无匹配 |
| V3 探针默认尺寸回归 | **已修**：`Args` 增 `w_set/h_set`；`--probe calendar`（及 `cal-flip`）未显式给尺寸时按 240×180 建窗。复跑无 `--w/--h`：dump=`240x180`，9501 `x=12 y=10 w=91.2`（r=16），与旧版默认矩形逐值一致（probe 注释的「默认 240×180」重新成立） | 已复跑（见 §7 备注） |
| V4 测试阈值 0.20 > AC2 | **已修**：`<= 0.15`（最差 建党节 0.145；超限即提示重标定，不放宽） | `cargo test ink_bottom` 2 passed |
| V5 用户所见仍是旧构建 | **交付步骤**：重建 native release + 重建 Tauri（web 内嵌）+ 重启；本轮未重启用户进程（遵守约束） | 见 §5.5 |

V3 复跑输出：`--probe calendar --debug-layout`（不带 `--w/--h`）→ dump `240x180`；
日志 `id=9501 text "2026年11月" x=12.00 y=10.00 w=91.20 h=20.80`、`id=9502 x=110.20 y=13.14`、
`id=9510 x=186.00 y=10.40` —— 与修复前旧版默认布局逐值相同。

### 检验轮次 2（增量复验，只读）

6 项全部 PASS，**未发现新缺陷**。要点：
- V3：默认 `--probe calendar --no-glass --ss 2` → dump `480x360`（=240×180），9501/9502/9510 矩形与旧 release 逐值相同；
  `--w 120 --h 120` 显式尺寸仍生效（dump 240×240）；`--probe todo` 出图与上一版逐字节相同（未外溢）。
  ⚠️ 默认**画面**从旧的 240×120 裁切面变成完整 240×180 —— 这是有意修正（旧默认把 240×180 token 画进 240×120 窗、底部被裁）；
  仓库内脚本/文档的 `--probe calendar` 命令都显式带 `--w/--h`，没有依赖旧默认尺寸的断言。
- V2：`SPEC.md` 无 `0.028` / `0.0625rem` 残留（历史值只在 DEFECTS/EVIDENCE 的「已修」记录里）。
- V4：断言已是 `<= 0.15`，`cargo test ink_bottom_tests` 2 passed（无跳过）。
- V1：检验者复核 120×120 +1.15 / 180×120 +0.19 / 360×240 +0.79→−0.21，认可台账措辞；480×360 复测 +0.09/+0.14。
- 生产口径：sha `90F00E83ACE4E26C` 与上一轮相同；标题 29.07 / 节日 29.10 → −0.029px，末满覆盖行同为 28。
- 检验者建议「480×360 不应放在『交付尺寸』小标题下」已采纳（改到 4:3 手改档抽验表，并注明非 UI 固定尺寸）。

## 8. 部署与重启（2026-11-24 18:25–18:27，用户确认「要」）

- **旧运行**：`mini-card` pid 28656（`src-tauri\target\release\mini-card.exe`，11/21 23:08）+ `minicard-bin` pid 28916
  （`%APPDATA%\mini-card\native\0.1.5\minicard-bin.exe`，11/21 23:08）→ 已关闭。
- **重建**：
  - native release：`F:\build-targets\release\minicard-bin.exe` sha256 `66C2B261CD907F78…`（源码已全部更新）；
    复制到 `src-tauri\target\release\minicard-bin.exe` 作为 build.rs 的嵌入源。
  - Tauri release：`CARGO_TARGET_DIR=F:\mini-card\src-tauri\target cargo build --release` →
    `F:\mini-card\src-tauri\target\release\mini-card.exe` 18:25:50（22,584,832 B）。
    build.rs 重跑（`rerun-if-changed=../web` + native exe），把新 native 与新 `web/card.html` 内嵌。
- **启动**：18:27:24 `mini-card` pid 28244；18:27:25 `minicard-bin` pid 27228
  （`%APPDATA%\mini-card\native\0.1.5\minicard-bin.exe` 被 `ensure()` 按字节重写，sha256 与新 native **完全一致**）。
- **已部署二进制的实测**：用 `%APPDATA%` 下的那份 `minicard-bin.exe --probe calendar`
  （`MC_CAL_DATE=2026-11-23`，ss=2）→ 标题 29.07 / 节日 29.10 → **−0.03px**；
  全卡出图见 `deployed_2311_card4x.png`（同一份已部署二进制）。
- **真窗口复核**：PrintWindow 抓 `MiniCardLive · Calendar`（240×180×3）→ `live_after_restart.png`；
  今天 2026-11-24 无节日，窗口里标题/星期/网格/今日块正常。节日底边无法在今天的活卡直接重看
  （要节日日期），但同一份已部署二进制对 11-23 的探针出图已对齐；修前真窗口截图与 ss=2 探针降采样模型一致（§2）。
- **Web 内嵌**：Tauri 构建重跑 build.rs 并重编 `mini-card`（日志 `Compiling mini-card v0.1.5`），
  新 `card.html` 进包；Web 修复已在 Edge DSF=1/4 独立验证（§2）。主窗按设计从托盘按需打开，未做 UI 自动化点击。
- **健康检查**：两个进程稳定运行；native 日志 `超采样 ss=2：swapchain 480×360（窗口 1×，DComp 1/2 缩放）`、
  无 panic/error；config 未被改动。
