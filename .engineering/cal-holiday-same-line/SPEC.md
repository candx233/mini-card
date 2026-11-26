# SPEC · 日历卡：节日与「年/月」同一行、同一字号

## 0. 用户原话（照录，不改写）

> 日历卡的节日显示放在跟年月日同一行 字体也一样大小

## 1. 现状（2026-11-26 改前）

节日「感恩节」**已经在标题行里**（`.cal-head > .cal-lead` / 原生 `lead` row，基线对齐），
但字号只有 `0.8125rem`（240×180 活卡 13px），比「2026年11月」（16px）小一号，
看起来像标题旁的注脚；上一轮（2026-11-23）还因此给节日加了 0.5px 下移来补墨迹底边。

用户这次要的是：**节日和年月同一行、字号一致**。

## 2. 改动

| 位置 | 改前 | 改后 |
|---|---|---|
| `web/card.html` `.cal-holiday` | `font-size: .8125rem`；`position:relative; top:.03125rem` | `font-size: 1rem`（与 `.cal-title` 同档）；撤掉 0.5px 补偿 |
| `native/minicard-cards/src/calendar.rs` `Tokens::cal` | `holiday_fs = .8125r`、`holiday_lh = .8125r*1.3`、`holiday_dy = .03125r` | `holiday_fs = 1.0r`、`holiday_lh = 1.0r*1.3`（= `title_lh`）、`holiday_dy = 0` |
| 回归单测 | 「底边补偿随尺寸线性缩放」 | 新增「字号/行盒与标题同档」「同档后标题行仍塞得下」；墨迹底边测试沿用 0.15px 阈值 |
| `native/minicard-bin/src/probe.rs` | — | 仅注释：`MC_CAL_HOLIDAY_DY` 默认 0（钩子保留） |

字重/颜色不动：节日仍是 500 + 强调色混一档（与标题 600 白色区分主次），只把**字号**提到同档。

## 3. 验收标准（AC）

- **AC1（Web）** `web/card.html?kind=Calendar&preview=1`，240×180、2026-11-26：
  `.cal-holiday` computed `font-size` = 16px、`line-height` = 20.8px，与 `.cal-title` **同一行盒**
  （同 y / 同 bottom）；无溢出（lead `scrollWidth == clientWidth`，右缘 < ‹ 按钮左缘）；无 JS 异常。
- **AC2（Web 像素）** DSF=1 与 DSF=4 截图里「月」与「节」的墨迹底线同一行（DSF=1 同为 27；
  DSF=4 同为 112/4=28）。
- **AC3（原生，生产口径）** `minicard-bin --probe calendar --ss 2`（240×180，`MC_CAL_DATE=2026-11-26`）：
  「月」与节日字的墨迹包围盒 y 完全相同（2× 坐标 28..57）；改前改后像素差只落在节日文字区域的 x 带内，
  星期行/日期网格/导航/卡片底逐字节相同。
- **AC4（布局）** 240×180 头部一行塞得下「最宽标题 + 间隔 + 最长节日」，不把 ‹ › 挤出去；
  6 行月份（2026-08，27 号中元节）不裁切、不重叠。
- **AC5（墨迹底边）** DWrite overhang：标题「月」2.164px；30 个节日最差 2.086px（春节），差 0.078px
  ≤ 上一轮定的 0.15px 阈值；`holiday_dy = 0` 即可共线（同字号后不再需要补偿）。
- **AC6（回归/工程门）** `cargo test -p minicard-cards` 137 passed；`cargo test -p minicard-bin` 49 passed / 1 ignored；
  `cargo build --release`（minicard-bin、src-tauri）通过；原生与 Web 深/浅两主题都出图核过。

## 4. 非目标

- 不改字重（节日 500）、颜色（accent 混一档）、字距、间隔 `lead_gap`。
- 不改节日数据/农历表、翻月滚动动画、今日高亮块、日期网格。
- 不为手改 config 的非 240×180 尺寸做逐档保证（UI 尺寸面板已移除；4:3 最大档 480×360 仍抽验）。

## 5. 风险

| # | 风险 | 说明 |
|---|---|---|
| R1 | 3 字节日 + 两位数月份是最宽组合 | 240×180 下仍有 26.5px（Web，到 ‹ 按钮）/ 21.8px（原生，到头部文字裁切带）余量，见 EVIDENCE §4 |
| R2 | 个别字（感/恩，心字底）墨迹底边比「月」浅 | 字体字形设计差异，不随字号改变；几何差 ≤0.08px，1× 下最多 1 个抗锯齿台阶 |
| R3 | 其它机型的雅黑版本 | 同字号下两段文字同一字面，墨迹差只会更小；单测在缺雅黑时跳过 |
