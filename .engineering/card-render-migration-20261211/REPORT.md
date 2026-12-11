# 卡片文字全接线（v4 渲染器）· 2026-12-11

> 任务：**把所有的卡片接到最新的渲染器**。
> 结论：十张卡 + Dock + 卡片空态/异常态，文字全部走 `minicard_draw::text::draw_text`
> （v4：CT 3x1→平均 + gasp 分档 + Skia 8 桶混合 + alpha-only 量化）。屏幕上**只剩一条**
> 文字栅格。
>
> 上游审计：`.engineering/card-font-audit-20261211/REPORT.md`（结论：渲染器已是 v4，但
> 十张卡里只有通知/待办接上，其余 8 卡 + Dock 仍直画 `ID2D1DeviceContext::DrawTextLayout`）。
> 方案来源：`.engineering/font-render-20261211/PLAN.md` §P0「统一入口」。

## 1. 改了什么

### 1.1 入口替换（16 处直画 → 15 处统一入口 + 1 处空态）

每处都保持**旧布局的 (w, h, mode, x, y) 逐项不变**，只换栅格与混合：旧代码的
`te.layout_spec(spec, w, h, mode)` + `set_color` + `DrawTextLayout` 变成
`draw_text(g, spec, x, y, w, h, mode, color, te)`（内部同一份 `layout_spec`）。

| 面 | 文件:行（新） | 旧布局宽 / 高 / mode | 备注 |
|---|---|---|---|
| 时钟（日期/农历/冒号） | `minicard-cards/src/clock.rs:357` | `rect.w` / `line_h+8` / Clip | 冒号仍是 `pal.fg` |
| 时钟·逐位滚动数字 | `minicard-cards/src/roll.rs:121` | `w.max(1)` / `cell_h+8` / Clip | 共用件；番茄钟数字同走这里 |
| 天气 | `minicard-cards/src/weather.rs:574` | `rect.w` / `line_h+8` / Clip | 保留 `snap_text_y` 预挪 |
| 磁盘（含徽标/告警色） | `minicard-cards/src/disks.rs:400` | `w`（徽标取父盒）/ `max(parent.h,line_h)+8` / Clip | 保留 `snap_text_y`（徽标不校正） |
| 性能 | `minicard-cards/src/perf.rs:244` | `box_w` / `line_h+8` / Clip | 删除 `format_cached`+`layout_cached` 两步 |
| 音乐·跑马灯 | `minicard-cards/src/music.rs:945` | `natural.ceil()+2` / `line_h+6` / Clip | 裁剪盒与位移不变 |
| 音乐·歌名/歌手 | `minicard-cards/src/music.rs:967` | `rect.w` / `line_h+6` / Ellipsis（标题/歌手）或 Clip | |
| 网络 | `minicard-cards/src/net.rs:349` | `rect.w` / `line_h+8` / Clip | 顺手删掉 `let fmt=…; let _=fmt;` 死代码 |
| 番茄钟 | `minicard-cards/src/pomo.rs:714` | `rect.w` / `line_h+8` / Clip | 居中 dx / ± 的 dy 照旧 |
| 日历（统一 helper） | `minicard-cards/src/calendar.rs:631` | `w` / `line_h+6` / Clip | 保留 `text_dx/text_dy`（默认 0） |
| Dock·兜底首字母 | `minicard-cards/src/dock.rs:485` | `s` / `lh` / Clip | 白字压色块 |
| Dock·通用一行字 | `minicard-cards/src/dock.rs:531` | `max_w` / `line_h` / Clip | ticker 等复用 |
| Dock·未读角标 | `minicard-cards/src/dock.rs:586` | `w-4` / `13` / Clip | 先量宽再画，落点不变 |
| Dock·空条提示 | `minicard-cards/src/dock.rs:817` | `inner` / `20` / Clip | |
| Dock·名字气泡 | `minicard-cards/src/dock.rs:1047` | `max_w` / `20`（先量宽） / Clip | |
| 卡片空态/异常态 | `minicard-bin/src/live.rs:825` | `box_w` / `line_h+8` / Clip（居中） | 原 `format_cached`+`layout_cached` |

### 1.2 删掉的旧栅格补丁 / 死开关

- `calendar.rs`：删掉「两个亚像素低透明度副本」的 **stem darkening 实验**（`g.embolden_*`）。
  它只针对旧 D2D「纯覆盖率」栅格；v4 的 Skia 8 桶混合自带对比度曲线，再补就是叠墨。
- `minicard-shell/src/gfx.rs`：删除 `embolden_off` / `embolden_a` 两个字段。
- `minicard-bin/src/main.rs`：`--embolden-off` / `--embolden-a` 改为**静默忽略**（旧脚本
  不会因为「未知参数」失败），`Args` 里对应字段删除。
- `text_dx` / `text_dy` **保留**：日历卡原点相位 A/B 还要用，默认 0，不影响产品路径。

### 1.3 守卫

`minicard-cards/src/lib.rs` 新增单测 `卡内文字只走统一入口`：扫 `src/*.rs` 的代码部分
（`//` 之后算注释），出现 `DrawTextLayout` / `DrawText(` / `DrawGlyphRun` /
`D2D1_DRAW_TEXT_OPTIONS_NONE` 即失败。这次漏判的根因是「测了渲染器，没测接线」，用一条
源码断言把它钉住。

## 2. 验证

### 2.1 编译 + 测试

| 项 | 结果 |
|---|---|
| `cargo check`（minicard-cards / minicard-bin） | 通过（仅 `liquid_demo.rs` 既有警告） |
| `cargo check`（src-tauri，含主界面预览） | 通过 |
| `cargo test` minicard-cards | **154 passed**（153 旧 + 1 新守卫） |
| `cargo test` minicard-bin | **66 passed / 1 ignored**（含「空态与异常态各画出一行居中的字」与多窗缓存回归；都会 dump 真 Gfx 帧） |
| `cargo build --release` | 通过（≈40s） |

### 2.2 逐卡离屏 dump 对照（`--probe … --ss 1 --no-glass --dump`）

基线 = 改动前的 release 二进制副本；after = 改动后 release。指标口径：alpha 为「墨迹」，
`ink` = Σalpha；`shift` = 行/列投影互相关的最优整数位移；`bbox_delta` = alpha>8 包围盒差。

| 卡 | ink 比 (after/before) | bbox Δ | dx,dy | 变化像素 |
|---|---:|---|---|---:|
| clock | 1.0036 | 0,0,0,0 | 0,0 | 2487（8.64%） |
| clock-roll | 1.0016 | 0,0,0,0 | 0,0 | 2413（8.38%） |
| weather | 1.0174 | 0,0,0,0 | 0,0 | 2508（5.81%） |
| disks | 0.9958 | 0,0,0,0 | 0,0 | 4341（10.05%） |
| perf | 1.0067 | 0,0,0,0 | 0,0 | 876（3.04%） |
| music | 1.0019 | 0,0,0,0 | 0,0 | 824（2.86%） |
| net | 1.0303 | 0,0,0,0 | 0,0 | 1300（9.03%） |
| pomo | 1.0122 | 0,0,0,0 | 0,0 | 647（4.49%） |
| calendar | 1.0134 | 0,0,0,0 | 0,0 | 2753（6.37%） |
| todo（本就 v4） | 1.0000 | 0,0,0,0 | 0,0 | **0** |
| notify（本就 v4） | 1.0000 | 0,0,0,0 | 0,0 | **0** |
| dock（图标态，无文字） | 1.0000 | 0,0,0,0 | 0,0 | 0 |
| dock-noicons（16 个首字母） | 1.0000 | 0,0,0,0 | 0,0 | 1997（0.55%） |
| dock-demo（角标数字 + ticker） | 1.0002 | 0,0,0,0 | 0,0 | 1803（0.50%） |

读法：
- **布局零位移**：14 个用例的 bbox 差全 0、最优位移全 0 —— 换栅格没有把任何一行字挪位。
- **墨量在 ±3% 内**：最大 +3.0%（网络卡的大数字，CT→平均后细笔画边缘补了一点墨），
  其余 ≤+1.7%；`disks` 反而 −0.4%。
- **已接 v4 的两张卡逐字节不变**（todo/notify 变化 0 像素），说明这次只动了旧路径的卡，
  没有碰到已验收的管线。
- 另外做了「同一二进制连跑两遍」的确定性对照：12 个 dump **逐字节相同**。

### 2.3 玻璃底 + 空态

- 玻璃底（不带 `--no-glass`，真截屏+模糊做玻璃）：`glass-clock/weather/calendar`
  前后对照，墨量比 1.000/1.0174/1.0134，与无玻璃结论一致（文字栅格与背板无关）。
- 空态/异常态：`MC_EVIDIR=… cargo test 空态与异常态` 产出 `live-status-{empty,error}.bgra`，
  断言「中间带有字、墨迹中心在卡中心 ±4px」通过；图见 `shots/status_*_dark_4x.png`。

### 2.4 截图

- 逐卡 A/B：`shots/pairs/ab_<card>.png`（before | after | diff×3），总览 `ab_contact.png`；
- Dock 文字态：`after_dock_noicons_dark.png`、`after_dock_demo_dark.png`；
- 玻璃底：`shots/before_glass_*.png` / `after_glass_*.png`；
- 空态：`shots/status_empty_dark_4x.png`、`status_error_dark_4x.png`。

## 4. 迁移后暴露的真机 bug：多窗口串 D2D 工厂（已修）

**现象**：十张卡接上 v4 后，重启绘制进程 0.2s 就退出；日志停在「通知面板已建」，stderr：

```
Error: Error { code: HRESULT(0x88990012), message: "一起使用的对象必须创建自相同的工厂实例。" }
```

`0x88990012 = D2DERR_WRONG_FACTORY`，错误在 `EndDraw` 才浮出来。探针（一个进程一个 Gfx）
全过，只有 live（一个进程 9 个 Gfx：8 卡 + Dock，外加通知面板）必挂。

**根因**：`minicard-draw/src/dw.rs` 的上屏位图缓存 `BITMAPS` 键是 `(GlyphKey, 笔色)`，
但位图是**窗口级设备资源**（每个 `Gfx` 有自己的 D2D factory / device context）。缓存是
线程级共享的：窗口 A 画的字形位图，窗口 B 直接拿来 `DrawBitmap` → 跨工厂 → 失败。

之前没暴露是因为 live 里只有通知面板用 `draw_text`（单窗口，缓存从不跨窗）；这一轮八张卡 +
Dock 全部接上后，同一渲染线程第一次出现「多个窗口轮流用同一份位图缓存」。

**修法**：缓存键加目标上下文身份 `g.d2d.as_raw() as usize`（与 `paint.rs` 里描边样式/位图
缓存同一套做法），上限 4096 → 16384（每窗一套）。单窗口输出逐字节不变。

**回归测试**：`live.rs::gfx_tests::两个窗口交替画字不复用别的窗口的字形位图` —— 两个隐藏窗
各一个 `Gfx`，交替 `draw_text` 两轮，断言 `EndDraw` 不报错。已验证：去掉修复键时该测试以
`0x88990012` 失败，加上后通过。

> 这也是本轮最重要的教训：**渲染器改的是「一个窗口内」的路径，接线是「多窗口共享进程」的
> 语义**；离屏探针覆盖不到跨窗口共享缓存，必须在 live 里真跑一次。

## 5. 复跑

```powershell
$d = ".engineering/card-render-migration-20261211"
# 1) 基线 / 改动后各跑一遍（12 个探针，每个 ~1s，落 BGRA）
pwsh -NoProfile -File "$d/probe-all.ps1" -Exe "$d/bin/minicard-bin-before.exe" -OutDir "$d/before"
pwsh -NoProfile -File "$d/probe-all.ps1" -Exe native\minicard-bin\target\release\minicard-bin.exe -OutDir "$d/after2"
# 2) 指标（ink/bbox/shift/逐带）
python "$d/compare.py" "$d/before" "$d/after2" "$d/compare-final.json"
python "$d/diffstats.py" "$d"
# 3) 逐卡 A/B 图
python "$d/ab_pairs.py" "$d/before" "$d/after2" "$d/shots/pairs"
# 4) 守卫与回归
cd native\minicard-cards; cargo test
cd ..\minicard-bin; cargo test
```

## 6. 部署与重启验收（2026-12-11 20:10）

- 重建：
ative/minicard-bin release（主 exe 由 src-tauri/build.rs 内嵌）→ src-tauri release；
  停旧 mini-card / minicard-bin 实例后重新拉起。
- 进程：mini-card.exe pid 31052（20:10:46）+ 卡片进程 pid 24892（20:10:46，
  `%APPDATA%\mini-card\native\0.1.5\minicard-bin.exe`）。
- 安装的绘制进程 sha256 == 
ative/minicard-bin/target/release/minicard-bin.exe
  （69B19DA0…21CDD），确认跑的就是这次构建。
- 窗口：枚举 MiniCardNativeLive 共 10 个 —— 8 张卡（NetRate/Pomodoro/Calendar/Music/
  Performance/Disks/Clock/Weather，全部 visible）+ Dock 1144×236 + 通知面板（默认隐藏）。
- 日志：%TEMP%\minicard-native.log 无「失败/错误」，启动后继续出「dock 运行点 2/16」
  「天气已刷新：绍兴市 6.6° 预报 3 天」，说明帧循环稳定。
- 真机截图：shots/live_after/*.png（卡片 PrintWindow）、
  shots/live_after_main2/screen_main.png（主窗屏幕抓取：卡堆预览 1.4× 正常，玻璃舞台透出桌面）；
  重启前对照 shots/live_before/*.png。
- 主窗日志 minicard-native-main.log：paint #1… 稳定 1.2–3.1 ms，无错误。

## 7. 未覆盖 / 遗留（本轮之外）

1. **Dock 名字气泡（hover）与空条提示**：代码已接 `draw_text`（与已探针覆盖的三处同一个
   入口），但探针没有「真 hover」与「零条目 dock」两种状态，本轮只有代码级保证。
2. **主界面卡片库预览（1.4×）**：预览直接调用 `minicard_cards::*::paint_body`，因此自动
   走 v4；`src-tauri` 编译通过，但本轮没有跑主窗真机截图（会与正在运行的 0.1.5 实例抢窗口）。
3. **`menu.rs`（Dock 右键菜单）、`probe.rs` 的测试样张**：不是卡片表面，仍是 D2D 直画；
   若要「全产品一条栅格」可另起一轮（`live.rs::paint_status` 已在本轮接上）。
4. **WebView 卡片预览（`web/card.html`）**：Chromium/Skia，本来就不是本项目 v4 管线，
   两端数值镜像，不在此任务范围。
5. 真机 125%/150% DPI、彩色 emoji 的 `TranslateColorGlyphRun` 仍是 PLAN §6 的已知未验项。
6. 字号整数化（P1：12.5 / 16.67 / 13.33 这些分数 ppem）与数字字面（P2：native 雅黑 vs
   web Segoe UI）是审计报告里的独立后续项，本轮只做 P0 接线，未动 Tokens 数值。
