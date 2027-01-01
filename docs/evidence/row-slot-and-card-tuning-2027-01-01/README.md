# 2027-01-01 主界面行槽/去说明与卡片液态观感调校

> 范围：外观/设置去掉静态说明；全四页改用「行槽」量距（分割线/面板留白从可见控件外框算）；卡片 `Card` / `Preview` 液态配方首轮调校；Dock 悬停湿润高光修复。默认配置仍为 `classic`，未改用户 `%APPDATA%` 或运行中的 release 实例。

## 1. 改动摘要

| 模块 | 改动 |
|---|---|
| `native/minicard-mainui/src/rows.rs` | 行槽常量：文字/滑杆 20、开关 24（23 向上取偶）、输入框 30、分段/按钮/色点 32、两行堆栈 44；`slot_line` / `center_of` 居中 helper；`separator` 语义改为从上一行槽底 +8 / 下一行槽顶 +16；`panel_bottom` 从行槽算 12。 |
| `appearance.rs` / `settings.rs` | 去掉全部静态说明（玻璃两条滑杆说明、强调色说明；启动/通知三项说明、全局热键说明）；保留页头副标题与天气/软件更新动态状态行；几何全部改行槽：玻璃 98..298、卡片深浅 314..458、强调色 474..570；设置面板 y98/266/434/566、内容底 690（672 窗最多滚 18）。 |
| `desk.rs` / `dock.rs` | 桌面显示面板四行统一 32 槽（214..414）、位置面板标题 32 槽 + 三条 30 槽输入行（430..616）；Dock 左卡八行统一 24 槽（320..648），右卡三组用 60 组间留白与左卡等高；Dock 页 670/672 窗内仍无需滚动。 |
| `core::liquid_glass` | `Card / Preview` Clear/Deep 首轮配方（详见下表）；Dock Clear/Deep 提高 `glow`/`specular`、降低 `glow_falloff` 让悬停湿润高光更明显。 |
| `bin/live` | Dock 液态交互指针改由 `hover_pt`（含悬停放大图标/条上方放开区/状态格）驱动并夹到玻璃条内，不再只认条内原始指针；拖拽仍跟随 `drag_x` 并保持 press 加压。 |

### Card / Preview 首轮配方

| 参数 | Clear 旧 → 新 | Deep 旧 → 新 |
|---|---|---|
| `clarity` | 0.42 → **0.12** | 0.36 → **0.08** |
| `absorption` | 0.16 → **0.06** | 0.34 → **0.22** |
| `saturation` | 1.22 → **1.36** | 1.26 → **1.32** |
| `brightness` | 0.012 → **0.022** | 0.0 → **0.012** |
| `scatter` | 0.10 → **0.025** | 0.05 → **0.02** |
| `luma_guard` | 0.122 → **0.155** | 0.095 → **0.115** |
| `sheen` / 宽 / 衰减 | 0.90/1.15/1.6 → **0.80/1.65/1.45** | 0.76/1.05/1.7 → **0.68/1.45/1.5** |
| `bevel_alpha` / 宽 | 0.22/8.5 → **0.26/11.0** | 0.18/8.0 → **0.22/10.0** |
| `highlight_max` | 0.78 → **0.74** | 0.74 → **0.70** |

`frost_sigma_dip`（9.5/10.5）、几何光学（curvature/dome/meniscus/dispersion）、策略与强度缩放不变；`Dock` 仅提高悬停高光相关项（Clear `glow 0.22→0.34`、`glow_falloff 0.85→0.72`、`specular 0.70→0.90`；Deep `0.17/0.85/0.62→0.28/0.72/0.82`），其余配方不变。

## 2. 证据

- 主界面（992×672，隔离 debug 壳 `target/debug/mini-card.exe`，`MC_MAINUI_DUMP_SEQ` 实拍）：
  - [`appearance.png`](appearance.png) — 说明已去掉；分割线/面板边到 32px 控件外框为 8/7 与 12。
  - [`settings.png`](settings.png) / [`settings_bottom.png`](settings_bottom.png) — 只有天气/更新动态状态保留第二行；滚到底可见完整「自动检查」行。
- 卡片（隔离 debug `minicard-bin --features dev-hooks --live --live-topmost`，受控合成底，9 卡）：
  - [`cards_clear_montage.png`](cards_clear_montage.png) / [`cards_deep_montage.png`](cards_deep_montage.png) — 旧版高对比条纹/文档线在卡内已读不出，只留柔和色块与明暗；Clear 绿底呈鲜明灰绿/橄榄绿、蓝底冷蓝、橙底暖琥珀，白字仍清晰；Deep 吸收更深、边光更克制。
  - [`stats_cards_clear.txt`](stats_cards_clear.txt)（`frames_arrived=103 / frames_changed=1 / surface_renders=9 / healthy=true / fallback=0`）与 [`stats_cards_deep.txt`](stats_cards_deep.txt)（`58 / 1 / 9 / healthy=true / fallback=0`）。
- Dock 悬停高光（隔离 debug + 受控合成底，`MC_DOCK_DEMO=820` 钉住指针，同一 1346×236 窗口）：
  - [`dock_rest_bar.png`](dock_rest_bar.png) 对照 [`dock_hover_bar.png`](dock_hover_bar.png) — 悬停帧在指针位置出现明显湿润高光并随条展开更新；[`stats_dock_hover.txt`](stats_dock_hover.txt) 为 `surface_renders=117 / style_updates=76 / interaction_updates=1 / healthy=true / fallback=0`（`producer_timeouts=32` 为动画期非阻塞 busy 重试）。
  - 真实鼠标悬停/移动尚未逐帧实拍（仅 dev-hooks 钉指针验证）；`live/tests.rs` 新增 `dock_hover_highlight_covers_expanded_area_and_clamps_into_bar`。

## 3. 自动化

- `cargo test -p minicard-mainui --locked`：118 passed。
- `cargo test -p minicard-core --lib liquid_glass --locked`：22 passed（含白字亮度护栏/九卡密度/配方顺序/指针高光响应断言）。
- `cargo check -p minicard-bin --locked`：通过。
- `cargo test -p minicard-shell --lib liquid::tests --locked -- --test-threads=1`：7 passed / 1 ignored（GPU golden 全通过，含新配方 CPU/GPU 对齐）。
- `cargo xtask test`：全 workspace 通过（0 failed；既有 ignored 照常）。
- `cargo xtask check`：全 workspace `--all-targets` 通过，0 warning。
- `docs/typography-system.md` 已同步行槽规则；`docs/liquid-glass-progress-summary.md` / 生产实现方案 §10.10 / `docs/README.md` 已补记录。
