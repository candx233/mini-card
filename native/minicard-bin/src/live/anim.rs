use super::*;

/// 指数逼近：滑块的「当前值 → 目标值」补间。`dt` 是本帧间隔（秒），`tau` 是时间常数；
/// 差距 ≤0.05 直接吸附，避免长尾每帧白重绘。抽成纯函数便于验证「不跳变 / 会收敛」。
pub(super) fn approach(cur: f32, target: f32, dt: f32, tau: f32) -> f32 {
    if (target - cur).abs() <= 0.05 {
        return target;
    }
    cur + (target - cur) * (1.0 - (-dt / tau).exp())
}

/// Dock 通知面板的逻辑尺寸（360×460 → notify Tokens 的 k=1，再多出来的高度变行数）。
pub(super) const NOTIFY_PANEL_W: f32 = 360.0;
pub(super) const NOTIFY_PANEL_H: f32 = 460.0;

/// 面板弹入：打开 440ms、收起 260ms，曲线用**临界阻尼弹簧形状**（`k=6.5`）——
/// 2026-11-29 试过「对称 smoothstep 620ms」和「500ms」两版，用户拍板：「换回之前的，
/// 之前的效果好，就是点击后出现的时间可以早一点」。所以曲线与时长按旧版恢复，
/// 只把**露脸**提前：
/// - 第一拍把时间基对到「当下 − 1/60 s」（`PANEL_PREROLL_S`），第一帧就有进度；
/// - 打开起点透明度 `PANEL_OPEN_ALPHA0 = 0.18`：点下去那一帧就是一层看得见的淡影
///   （旧版这里是 0，前 40ms 几乎全透明，就是用户说的「前几帧是空白」）；
/// - 淡入在段内 30%（约 132ms）收满，与旧版的 124ms 同档，之后只长大不加深。
pub(super) const PANEL_OPEN_S: f32 = 0.44;
pub(super) const PANEL_CLOSE_S: f32 = 0.26;
pub(super) const PANEL_POP_FROM: f32 = 0.80;
/// 淡入用掉这一段进度的多少（打开 440ms → 约 132ms 全不透明；旧版是 124ms）。
pub(super) const PANEL_FADE_U: f32 = 0.30;
/// 打开起点的整体透明度（0 = 从全透明淡入，旧版；0.18 = 点下去就看得见）。
pub(super) const PANEL_OPEN_ALPHA0: f32 = 0.18;
/// 半途反转时按「还要走多远」缩短时长，最短收到标称的 35%：
/// 反复点铃铛不会出现「只差 5% 却慢慢挪 440ms」的假慢动作。
pub(super) const PANEL_MIN_SPAN: f32 = 0.35;
/// 首帧预跑时长：第一拍把时间基对到「当下 − 一帧」，这样**第一帧画出来就有一帧的进度**。
/// 不对的话 `panel_show` 之后第一帧必是 u=0，等于白掉一帧。
pub(super) const PANEL_PREROLL_S: f32 = 1.0 / 60.0;
/// 弹簧形状的刚度：越大越「快出慢落」。两端速度恒为 0，所以起步/落点都不会硬拐。
pub(super) const PANEL_SPRING_K: f32 = 6.5;

/// Dock 通知面板的开合动画（只变换绘制内容：窗口/swapchain 不动，所以不闪）。
#[derive(Clone)]
pub(super) struct PanelAnim {
    pub(super) t0: Instant,
    /// 起点进度（0 = 完全收起，1 = 完全展开）；半途反转时从当前值接着跑
    pub(super) from: f32,
    /// 终点：1 = 打开，0 = 收起
    pub(super) to: f32,
    /// 时长（秒）
    pub(super) secs: f32,
    /// 这一段起点的整体透明度：半途反转时取上一帧的值，接到新一段上（不闪、不跳）。
    pub(super) alpha_from: f32,
    /// 时间基是否已经对到「第一帧真的画出来」那一刻（见 `panel_anim_step`）。
    /// `panel_show` 里 ShowWindow / 置顶 / 重切玻璃都可能再压几十毫秒，
    /// 从那一刻起算的话观众看到的动画会短一截 —— 第一拍之前把 `t0` 挪到当下。
    pub(super) anchored: bool,
}

/// 开合时长：标称时长 × 还要走的距离（下限 `PANEL_MIN_SPAN`）。
pub(super) fn panel_secs(from: f32, to: f32) -> f32 {
    let base = if to > from {
        PANEL_OPEN_S
    } else {
        PANEL_CLOSE_S
    };
    base * (to - from).abs().max(PANEL_MIN_SPAN)
}

/// 两端零速度的缓动：**临界阻尼弹簧响应的归一化形状**
/// `s(u)=(1−(1+k·u)e^{−k·u})/(1−(1+k)e^{−k})`，`k=PANEL_SPRING_K`，满足
/// `s(0)=0, s(1)=1, s'(0)=s'(1)=0`：起步轻轻起、中段一口气长出来、落点慢慢稳住。
///
/// 2026-11-29 中途试过对称 smoothstep（620ms / 500ms 两版，全程匀速），用户对比后
/// 选了回来：「还是之前的效果好」—— 这版「快出后稳」的节奏就是他们要的手感。
pub(super) fn panel_spring_ease(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    let k = PANEL_SPRING_K;
    let denom = 1.0 - (1.0 + k) * (-k).exp();
    (1.0 - (1.0 + k * u) * (-k * u).exp()) / denom
}

/// 进度 = 起点 → 终点，弹簧形状缓动（开合共用一条曲线，方向由 from/to 定）。
pub(super) fn panel_anim_progress(a: &PanelAnim, now: Instant) -> f32 {
    let u = (now.duration_since(a.t0).as_secs_f32() / a.secs.max(1e-4)).clamp(0.0, 1.0);
    a.from + (a.to - a.from) * panel_spring_ease(u)
}

/// 进度 → 缩放。只由进度决定（`p=1` 正好 1.0，静止态与旧路径逐位一致；`p=0` 是 0.80）。
pub(super) fn panel_scale(p: f32) -> f32 {
    PANEL_POP_FROM + (1.0 - PANEL_POP_FROM) * p.clamp(0.0, 1.0)
}

/// 一段开/合的透明度：`alpha_from` 起步，`opening` 决定形状。
///
/// - 打开：从 `alpha_from`（正常开面板 = `PANEL_OPEN_ALPHA0` = 0.18，**点下去就看得见**）
///   涨到 1，段内 `PANEL_FADE_U`（30%，440ms 时约 132ms）收满，之后只长大不加深；
/// - 收起：整段线性淡出到 0（260ms 里均匀掉干净，不在最后一帧「啪」地消失）。
///
/// 方向由 `opening` 给，起点由 `alpha_from` 给 —— **半途反转逐帧连续**，不靠「反推透明度」。
pub(super) fn panel_alpha_seg(alpha_from: f32, opening: bool, u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    let a0 = alpha_from.clamp(0.0, 1.0);
    if opening {
        let k = (u / PANEL_FADE_U).clamp(0.0, 1.0);
        a0 + (1.0 - a0) * k
    } else {
        a0 * (1.0 - u)
    }
}

/// 面板这一刻的 (缩放, 透明度)。
pub(super) fn panel_pop_at(a: &PanelAnim, now: Instant) -> (f32, f32) {
    let u = (now.duration_since(a.t0).as_secs_f32() / a.secs.max(1e-4)).clamp(0.0, 1.0);
    (
        panel_scale(a.from + (a.to - a.from) * panel_spring_ease(u)),
        panel_alpha_seg(a.alpha_from, a.to >= a.from, u),
    )
}

/// 面板这一刻的透明度（`panel_show`/`panel_hide` 反转时要把它接进新一段）。
pub(super) fn panel_alpha_now(a: &PanelAnim, now: Instant) -> f32 {
    panel_pop_at(a, now).1
}

/// 弹入动画锚点（窗内 DIP）：`(按钮中线 − 面板左缘, 底边)`，x 夹进 `[6, w−6]`。
/// 面板中线对齐按钮中线，所以没被夹时锚点正是面板底边中心 `(w/2, h)`；被工作区
/// 夹偏时投影跟着偏，生长原点始终钉在按钮中线上。锚点在窗内（含底边）时，
/// 缩放后的内容框四缘恒在窗内（出窗就被窗口裁掉露硬边）。
#[cfg(test)]
pub(super) fn panel_pop_anchor(btn_cx: f32, panel_x: f32, w: f32, h: f32) -> (f32, f32) {
    ((btn_cx - panel_x).clamp(6.0, w - 6.0), h)
}

/// 弹入变换的中间帧容差：小于半个千分位的抖动不值得打一次合成器。
pub(super) const PANEL_POP_EPS: f32 = 0.002;

/// 弹入变换的规范化目标：scale/alpha 已落到 1±1e-6 内一律吸附成**精确** (1.0, 1.0)。
///
/// 修订六补丁（2026-12-16，用户实报「通知卡黑字有一点不清楚」）：终态若带着
/// `0.998x` 的残余 Scale 留在合成器里，WUC 会一直对 1× 栅格的交换链（含 v4 文字）
/// 做双线性重采样。动画中间帧可以容差跳过，终态必须归一。
pub(super) fn panel_pop_target(scale: f32, alpha: f32) -> (f32, f32) {
    if (scale - 1.0).abs() <= 1e-6 && (alpha - 1.0).abs() <= 1e-6 {
        (1.0, 1.0)
    } else {
        (scale, alpha)
    }
}

/// 这一拍要不要把目标写给合成器。`last` = 上一次实际写入合成器的值。
///
/// - 终态 `(1, 1)`：只有上次已经是精确 `(1, 1)` 才跳过（不看容差！否则最后一帧
///   落到 0.998–1.0 之间的残余缩放会被容差吞掉，面板永远停在非恒等缩放下）。
/// - 中间帧：与上次写入值差 > `PANEL_POP_EPS` 才写。
pub(super) fn panel_pop_should_apply(last: (f32, f32), next: (f32, f32)) -> bool {
    let next = panel_pop_target(next.0, next.1);
    if next == (1.0, 1.0) {
        return last != (1.0, 1.0);
    }
    (last.0 - next.0).abs() > PANEL_POP_EPS || (last.1 - next.1).abs() > PANEL_POP_EPS
}

/// 把弹入变换锁步写进合成器（背板+内容两层同 Scale/Opacity，同一提交生效）。
///
/// 修订六（2026-12-16，用户实报「内容和玻璃板分层了」）：上一版让内容走 D2D
/// 缩放、逐帧改背板矩形去追——合成器属性比 surface Present 晚一拍，背板边比
/// 内容边落后约一帧，动画全程两层分层（实测差 10–17px）。改走视觉层变换后
/// 内容绘制恒为满幅（`draw_one` 传 pop=1/1），两层只剩同一组 Visual 属性，
/// 不存在谁追谁。`notify::paint` 的 pop 参数保留给探针离线序列用。
/// 动画中间帧按 `PANEL_POP_EPS` 跳过微小变化；**终态精确复位**走
/// `Gfx::reset_pop_transform`（Scale=1/CenterPoint=0/Opacity=1），文字回到 1:1 上屏。
/// `Gfx` 还没重建回来时不更新缓存，重建完下一帧会自动补上（别学 σ 那条无条件更新）。
pub(super) fn sync_panel_pop(win: &mut CardWin, scale: f32, alpha: f32) {
    let target = panel_pop_target(scale, alpha);
    let value_changed = panel_pop_should_apply(win.panel_bd_last, target);
    // 恒等变换与锚点无关；只有动画中间帧才需要把移动后的按钮中线重新写进 CenterPoint。
    let anchor_changed = win.panel_bd_anchor != win.panel_anchor && target != (1.0, 1.0);
    if !value_changed && !anchor_changed {
        return;
    }
    let Some(g) = win.gfx.as_ref() else {
        return;
    };
    if target == (1.0, 1.0) {
        g.reset_pop_transform();
    } else {
        g.set_pop_transform(win.panel_anchor, target.0, target.1);
    }
    win.panel_bd_last = target;
    win.panel_bd_anchor = win.panel_anchor;
}

/// 探针用：60fps 序列第 `frame` 帧的面板弹入 `(scale, alpha)`（与 live 动画同一套数学）。
///
/// 带 `PANEL_PREROLL_S` 的预跑：live 的第一帧也是「已经走了一帧」的状态，探针序列要
/// 和真机逐帧对得上，所以这里同样把第 0 帧当成 `t = 1/60`。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub(crate) fn panel_pop_seq(frame: u32) -> (f32, f32) {
    let u = (((frame as f32 / 60.0) + PANEL_PREROLL_S) / PANEL_OPEN_S).clamp(0.0, 1.0);
    (
        panel_scale(panel_spring_ease(u)),
        panel_alpha_seg(PANEL_OPEN_ALPHA0, true, u),
    )
}

/// 这一拍这张卡必须画吗？面板开合动画期**必须每拍都画**，不吃遮挡闸门、也不给 Dock 让帧。
///
/// 2026-11-27 用户反馈「多次点击有时直接蹦出来、没有弹出动画」的两个原因：
/// ① 点铃铛时指针就在 Dock 上 → `dock_busy` 恒真，而 200Hz 下 Dock 绘制常超 2.5ms 预算 →
///    面板的头几帧被让掉（上一次取证没插真鼠标，所以没暴露）；
/// ② 面板隐藏时遮挡闸门给它缓存了 `covered=true`，`cover_at` 又最多压 250ms →
///    `panel_show` 后的头几帧被判「被盖住」跳过，等再画时进度已经跑掉一大截。
/// 两条叠在一起，观感就是「直接出来」。
pub(super) fn panel_pop_bypass(panel: bool, animating: bool) -> bool {
    panel && animating
}

/// 临界阻尼弹簧（无过冲）：给铃铛 hover/按下用。量程不是 0..1，所以不用 `dock::step_ease`
/// （那条对 Dock 进场进度做了 0..1 夹取）。
pub(super) fn spring_step(x: f32, v: f32, target: f32, dt: f32, tau: f32) -> (f32, f32) {
    let w = 1.0 / tau.max(1e-4);
    let acc = w * w * (target - x) - 2.0 * w * v;
    let v = v + acc * dt;
    (x + v * dt, v)
}

/// Dock 进场这一拍的积分步长（秒）。`gap` = 上一次积分到现在的真实间隔，`step` = 显示帧长，
/// `flipped` = 目标刚翻转（指针进 / 出条）。
///
/// 翻转那一拍最多按**一个显示帧**推进：静置时这个循环 50ms 才醒一次
/// （循环末尾 `earliest = now + 50ms`），那段空转里动画一个像素都没长，把它当 `dt` 会让
/// τ=50ms 的临界阻尼一步走完 0→1 —— 就是用户报的「鼠标一移上去，图标一帧变大」。
/// 平时照吃真实帧间隔（掉帧就按掉帧走，不把动画拖慢）。
pub(super) fn dock_anim_dt(gap: f32, step: f32, flipped: bool) -> f32 {
    let dt = gap.clamp(1.0 / 240.0, 0.05);
    if flipped {
        dt.min(step.max(1.0 / 240.0))
    } else {
        dt
    }
}

/// 气泡锚点：**点击反馈按住被点的那条图标**（`flash_anchor`），否则跟悬停图标。
/// 下标越界（重建后条目变少）时逐级退回。返回 `None` = 没有锚定图标。
pub(super) fn bubble_anchor_i(
    geo: &minicard_cards::dock::Geo,
    flash_anchor: Option<usize>,
    hover_i: Option<usize>,
) -> Option<usize> {
    let ok = |i: usize| i < geo.cx.len();
    if let Some(i) = flash_anchor.filter(|i| ok(*i)) {
        return Some(i);
    }
    hover_i.filter(|i| ok(*i))
}

/// 气泡几何（窗内）：`(中心 x, 图标视觉顶边)`。没有锚定图标时 `cx` 退回指针位置、顶边为 `None`
/// （气泡退回设计高度）。每帧重算 —— 指针离开后整排收缩，锚定图标的中心/顶边都在动，
/// 写死一次就是「气泡定在原地、跟图标脱节」。
pub(super) fn bubble_geom(
    geo: &minicard_cards::dock::Geo,
    tk: &minicard_cards::dock::Tokens,
    flash_anchor: Option<usize>,
    hover_i: Option<usize>,
    px: f32,
) -> (f32, Option<f32>) {
    let Some(i) = bubble_anchor_i(geo, flash_anchor, hover_i) else {
        return (px, None);
    };
    let cx = geo.cx.get(i).copied().unwrap_or(px);
    let top = tk.icon_bottom() - tk.size * geo.ks.get(i).copied().unwrap_or(1.0);
    (cx, Some(top))
}

/// 当前屏幕上的 Dock 帧（DOCK_SNAP / DOCK_ORIGIN）→ 统一锚点投放的输入。
///
/// 以最近一次**实际画出**的帧为准（悬停展开后的槽位置已在里面）；重载当帧 `DOCK_SNAP`
/// 短暂为空时用配置的静止几何兜底，下一帧画出来会自动校正。`None` 只在 Dock 尚未建过的
/// 理论上出现（此时退回 [`dock_overlay::resting_frame`] 的静止计算）。
pub(super) fn dock_frame_for_overlay(
    cfg: &Config,
) -> ((i32, i32), f32, minicard_cards::dock::Geo, OverlayWork) {
    let origin = DOCK_ORIGIN.lock().ok().and_then(|g| *g);
    let work_hwnd = HWND(DOCK_HWND.load(Ordering::Relaxed) as *mut _);
    let work = if work_hwnd.0.is_null() {
        (0, 0, i32::MAX / 2, i32::MAX / 2)
    } else {
        work_area(work_hwnd).unwrap_or((0, 0, i32::MAX / 2, i32::MAX / 2))
    };
    if let (Some((ox, oy, dpi)), Some((_tk, geo))) =
        (origin, DOCK_SNAP.lock().ok().and_then(|g| g.clone()))
    {
        return ((ox, oy), dpi, geo, work);
    }
    let dpi = origin
        .map(|o| o.2)
        .filter(|d| d.is_finite() && *d > 0.0)
        .unwrap_or_else(|| unsafe { GetDpiForSystem() } as f32);
    let ((rx, ry), _, _tk, geo) = dock_overlay::resting_frame(&cfg.dock, &sys_power(), dpi);
    let (ox, oy) = origin.map(|o| (o.0, o.1)).unwrap_or((rx, ry));
    ((ox, oy), dpi, geo, work)
}

/// 弹层当前应处的最终物理矩形 + 弹入锚点（统一走 [`dock_overlay::overlay_rect`]）。
/// 目标槽缺失/被禁用（或 Dock 自己被关掉）返回 `None`。
pub(super) fn overlay_rect_now(
    anchor: OverlayAnchor,
    cfg: &Config,
    panel_w: f32,
    panel_h: f32,
) -> Option<OverlayRect> {
    let (origin, dpi, geo, work) = dock_frame_for_overlay(cfg);
    dock_overlay::overlay_rect(anchor, origin, dpi, &geo, work, panel_w, panel_h)
}

/// 当前 Dock 帧下某个锚点的投放信息（改高度时保持底边不动也用它）。
pub(super) fn overlay_place_now(anchor: OverlayAnchor, cfg: &Config) -> Option<OverlayPlace> {
    let (origin, dpi, geo, work) = dock_frame_for_overlay(cfg);
    dock_overlay::place_at(anchor, origin, dpi, &geo, work)
}

/// 应用名 → Dock 条目：先精确（不区分大小写），再互相包含取最长匹配。
/// 例：微信→微信；QQ→QQ（不会错配到 QQ音乐）；网易云音乐→网易云。
pub(super) fn dock_item_for_app(
    items: &[minicard_core::config::DockItem],
    app: &str,
) -> Option<usize> {
    let a = app.trim().to_lowercase();
    if a.is_empty() {
        return None;
    }
    if let Some(i) = items
        .iter()
        .position(|it| it.name.trim().to_lowercase() == a)
    {
        return Some(i);
    }
    items
        .iter()
        .enumerate()
        .filter(|(_, it)| {
            let n = it.name.trim().to_lowercase();
            n.chars().count() >= 2 && (a.contains(&n) || n.contains(&a))
        })
        .max_by_key(|(_, it)| it.name.chars().count())
        .map(|(i, _)| i)
}

/// 每个 Dock 条目的未读数 + 总未读。
pub(super) fn unread_badges(
    items: &[minicard_core::config::DockItem],
    snap: &NotifySnapshot,
) -> (Vec<usize>, usize) {
    let mut badges = vec![0usize; items.len()];
    for it in snap.items.iter().filter(|i| i.unread) {
        if let Some(idx) = dock_item_for_app(items, &it.app) {
            if let Some(b) = badges.get_mut(idx) {
                *b += 1;
            }
        }
    }
    (badges, snap.unread_count())
}

/// 「起雾系数」：`t` = 本段归一化**时间**（0→1），返回 0.10→1.00。
///
/// 2026-11-30 用户：「现在是一帧转换」。上一版用 `√进度`：必进弹簧曲线的进度前 100ms 就冲到
/// 0.6 以上，而 σ 的可调区间只有「配置值×0.25 .. ×1」这一段有效 —— 结果雾在前两三次刷新里
/// 就糊满了，后面 300ms 不动，看着像「一帧切换」。改成**按时间线性**：整段 440ms 均匀起雾。
/// 起点留 0.10（几乎不糊但不至于完全没有），末尾正好是配置值。
pub(super) fn panel_fog_k(t: f32) -> f32 {
    0.25 + 0.75 * t.clamp(0.0, 1.0)
}
