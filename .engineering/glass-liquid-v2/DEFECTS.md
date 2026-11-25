# DEFECTS — glass-liquid-v2

> 严重度：S1 阻断 / S2 明显缺陷 / S3 小问题 / S4 记录
> 状态：`已修`（含回归证据）/ `关闭`（不修，写明理由）/ `待验`

| # | 严重 | 现象 | 根因 | 修复 | 证据 | 状态 |
|---|---|---|---|---|---|---|
| D1 | S3 | 切到厚玻璃后白纱滑条虽隐藏，但其值仍会写进 `--surface`；从厚玻璃切回通透时白纱会跳回 URL 首帧值 | `card.html::setGlass` 不区分材质；`__setMaterial` 用 `params.get('glass')` 而不是最新的滑条值 | 记住 `THIN_GLASS`（滑条最新值）；厚玻璃下 `setGlass` 强制 0；切回通透用它恢复 | 预览副本 `preview/compare.html`：厚玻璃无白纱、通透恢复白纱；JS 语法检查通过 | 已修 |
| D2 | S2 | 运行中把主题从深切浅（不重启 live），卡面会变成「深表面 + 深墨」不可读 | 厚玻璃表面色在**烘焙位图**里，主题变了只重建调色板、没重切位图 | `mat_changed` 纳入主题比较 → 触发 `reslice` | 代码 `live.rs` 热载分支；`hot_reload.json`（材质切换热载） | 已修 |
| D3 | S1 | `cargo build` 失败：`cannot find value glass in this scope`（probe.rs:173） | 批量替换 `notify::paint(..., None)` 时误改了 `notify_live_sheet` 里的调用（该函数没有 glass 参数） | 把那一行恢复 `None`；`notify_sheet` 保留 glass | `cargo build --release` 绿 | 已修 |
| D4 | S2 | 探针矩阵里时钟等大字号卡的对比度恒为 1.00（假失败） | `text_contrast` 只用 6px 窗口找背景；56px 字形内的窗口全是墨迹 → 落回「拿墨迹当背景」 | 取样半径逐级放大 6→10→16→26px，仍不够才用整卡背景中位数 | 时钟掩膜像素 luma 0.61–0.90 vs 卡面 0.023；重跑矩阵 | 已修 |
| D5 | S3 | live 对照组（旧 exe）不认 `MC_WALL_RAW`，A/B 用的不是同一张合成壁纸 | 取证钩子是本轮新加的，旧 exe 没有 | 对照组改成「新 exe + `material=Glass`」（与原管线逐像素一致），两组都吃钩子 | AC9 回滚 18 组 maxDiff=0，证明 Glass 档与旧 exe 同像素 | 已修 |
| D6 | S4 | AC2 基线里 `perf`、`perf-light`、`music-light` 三项哈希与改造前不同 | 这三项内容随时间/采样变化（性能卡读实时 CPU/RAM/GPU；音乐卡进度按时间走），与本次改动无关 | 用**同一份 exe** 连跑两次证明会漂移；AC2 只对稳定项判定 | `baseline_stability.json` | 待验 |
| D7 | S4 | 本机 Python 3.12 标准库残缺（`encodings`、`json` 等目录消失），所有 python 脚本无法启动 | 与本改动无关的环境损坏 | 改用 DSH 自带 Python（3.12.14 + numpy/Pillow）跑完全部取证脚本 | `python.exe` (dsh-runtime) 运行正常 | 已记录 |
## 第二轮（独立复审 glass-reviewer 提出，逐条处置）

| # | 严重 | 缺陷 | 根因 | 处置 | 状态 |
|---|---|---|---|---|---|
| D8 | S2 | 边缘 R/B 对调：彩色壁纸下 rim 出现互补色光晕（红壁纸出蓝） | `sample_bilinear` 按 BGRA 顺序返回，rim 却按 RGB 写回 | 采样统一返回 RGB；新增 `rim_keeps_channel_order`（纯红壁纸 rim R>50、B<20） | 已修 |
| D9 | S2 | `card.html` 厚玻璃在**所有预览**里不生效：材质块被塞进 `noWall` 的 `else` | 插入锚点落在 else 内 | 整段重建：材质块移出 if/else，与壁纸层解耦；`preview/compare.html` 重新生成后两种材质肉眼可分 | 已修 |
| D10 | S2 | `setGlass(0)` 把 `THIN_GLASS` 覆盖成 0，切回通透白纱丢失（D1 其实没修干净） | 记忆值与应用值共用一个变量 | `setGlass(v, remember)`；厚玻璃传 `remember=false` | 已修 |
| D11 | S2 | AC4 口径从「字形像素」换成「表面域」，且未报另一口径结果 | 原口径会把卡内图形上的字算进来 | SPEC 写明口径变更与理由；EVIDENCE 同时报两种口径（见 §2.1 附注） | 已修（需用户追认） |
| D12 | S3 | A5 不成立：notify 10px / todo 12px 的文字起点在 rim 带内 | 假设未核对真实 token | `ac4.py` 内缩 16→8px 重测：54/54 深、54/54 浅；SPEC A5 改写 | 已修 |
| D13 | S3 | 厚玻璃热载重切 9 卡 743ms，滑条每步落盘会卡 | 重切含 160px 拖动余量 | 外观页三个滑条 180ms 去抖（`saveSoon`），松手立即落盘；成本记入 EVIDENCE | 已修 |
| D14 | S3 | 探针 dock/menu 用卡片调色板（frosted），真机用 `palette_thin`；探针默认 `--material glass` | 取证路径未同步 | 记入 SPEC 已知限制；不影响产品 | 已记录 |
| D15 | S4 | SPEC 的判定方式写了 `probe_matrix.py rim/specular/tonal`，实际不存在 | 脚本拆分后未同步 | 已改 SPEC 为 `ac4.py` / `tonal_check.py` | 已修 |
| D16 | S4 | AC2 的「稳定项」集合每次运行会变（perf/music） | 性能卡读实时采样、音乐按时间走 | 结论改为「稳定项跨多次复跑都一致；perf/music 两卡无法做像素回归」，见 EVIDENCE | 已记录 |
## 第三轮（同一复审者的复核 + 新发现）

| # | 严重 | 缺陷 | 处置 | 状态 |
|---|---|---|---|---|
| V10 | S3 | `--wall-raw` 读失败会静默回落截屏，取证脚本可能悄悄量到用户真实桌面 | 给了 `--wall-raw` 就必须读得到：读失败/尺寸不符 → 打印原因 + `exit(2)`；实测坏路径退出码 2、不产出 dump | 已修 |
| V11 | S4 | 透光/模糊滑条 `change` 只重建预览、没落盘；180ms 内切页会丢最后一次值 | 两个 `change` 补 `save()` | 已修 |
| V12 | S4 | `mean_color` 的 BGRA 通道顺序无测试 | 新增 `mean_color_reads_rgb_order`（红底 → R>0.8、B<0.1） | 已修 |
| V13 | S4 | AC4 仍以「表面域分位」代替「字形核心像素」 | SPEC 已写明口径与理由；附注给出掩膜口径结果并解释假失败。**需用户追认口径** | 已记录 |
| V14 | S4 | 预览 `wall=0` 时没有壁纸，透光滑条在预览里几乎看不出差别 | 记入 SPEC 已知限制（真机正常） | 已记录 |
| V15 | S3 | 厚玻璃拖动中每 88px 重切一次（~83ms/次），拖 500px 会掉帧 | 拖动中**只平移**旧切片（偏移 clamp 到 ±0.95×余量），松手在 `drag_end` 补切；薄玻璃保持原行为 | 已修（未做拖拽真机计时，见残余风险） |
| V16 | S1 | 用户实机反馈「完全不透」：默认 Frost + 白纱归零 + 透光上限 15%，观感是实心深色板 | 新增 `Tier::Liquid` 并设为默认（壁纸可见 + 边缘光学 + 体积层），Frost 降为可选；Glass 保持回滚 | `.engineering/liquid-verify/DECISION.md`、`three_materials.png`、`edge_zoom.png`；用户已拍板「液态通透」 | 已修（待用户实机最终验收） |
