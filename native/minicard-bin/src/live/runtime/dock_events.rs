//! Dock 左键点击 / 拖拽换序 / 右键菜单的事件处理（从 `run()` 的消息分发机械提取）。
//!
//! 所有命中、互斥收起、菜单选项和落库逻辑保持原样；原 match 臂里的 `continue`
//! 表示「本事件处理结束、继续消费下一个事件」，提取为函数后等价于 `return`。

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_dock_click(
    wins: &mut [CardWin],
    cfg: &Config,
    blur: f32,
    frost: f32,
    dock_win: &mut Option<DockWin>,
    audio_panel: &mut Option<AudioPanel>,
    aux_panel: &mut Option<AuxPanel>,
    dock_tasks: &DockTasks,
    x: f32,
    y: f32,
) {
    if !DOCK_INTERACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let snap = DOCK_SNAP.lock().unwrap().clone();
    if let Some((tk, geo)) = snap {
        // 系统状态格（E2/E3）：优先级高于图标与铃铛命中
        if let Some(cell) = minicard_cards::dock::hit_sys(&tk, &geo, x, y) {
            use minicard_cards::dock::SysCell;
            match cell {
                SysCell::Audio => {
                    let is_open = audio_panel.as_ref().map(|p| p.open).unwrap_or(false);
                    if is_open {
                        if let Some(ap) = audio_panel.as_mut() {
                            ap.hide();
                        }
                    } else {
                        // 与通知面板、网络/电量页互斥：开音频先收其它弹层
                        let mut inherit_prev = 0isize;
                        if let Some(aux) = aux_panel.as_mut() {
                            if aux.open {
                                inherit_prev = aux.prev_fg;
                            }
                            aux.hide();
                        }
                        panel_hide(wins);
                        if dock_win.is_some() {
                            if let Some(place) = overlay_place_now(OverlayAnchor::Audio, &cfg) {
                                if let Some(ap) = audio_panel.as_mut() {
                                    ap.show(place, &cfg, blur, frost);
                                    // 从另一弹层切过来：沿用它的「上一个前台」，Esc 时归还给真正的应用
                                    if inherit_prev != 0 {
                                        ap.prev_fg = inherit_prev;
                                    }
                                }
                            }
                        }
                    }
                }
                SysCell::Network | SysCell::Battery => {
                    // 网络/电量各自弹出对应页面；再点本格收起，点另一格切页。
                    let kind = if cell == SysCell::Network {
                        AuxKind::Network
                    } else {
                        AuxKind::Battery
                    };
                    let already = aux_panel.as_ref().is_some_and(|p| p.open && p.kind == kind);
                    if already {
                        if let Some(aux) = aux_panel.as_mut() {
                            aux.hide();
                        }
                    } else {
                        let mut inherit_prev = 0isize;
                        if let Some(ap) = audio_panel.as_mut() {
                            if ap.open {
                                inherit_prev = ap.prev_fg;
                            }
                            ap.hide();
                        }
                        panel_hide(wins);
                        if dock_win.is_some() {
                            let anchor = match kind {
                                AuxKind::Network => OverlayAnchor::Network,
                                AuxKind::Battery => OverlayAnchor::Battery,
                            };
                            if let Some(place) = overlay_place_now(anchor, &cfg) {
                                if let Some(aux) = aux_panel.as_mut() {
                                    aux.show(kind, place, &cfg, blur, frost);
                                    if inherit_prev != 0 {
                                        aux.prev_fg = inherit_prev;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(dw) = dock_win.as_mut() {
                dw.last_sig = 0;
                dw.next_draw = Instant::now();
            }
            return;
        }
        // 铃铛：开/收通知面板（常驻入口）；与音频/网络/电量面板互斥
        if minicard_cards::dock::hit_bell(&tk, &geo, x, y) {
            if let Some(ap) = audio_panel.as_mut() {
                ap.hide();
            }
            if let Some(aux) = aux_panel.as_mut() {
                aux.hide();
            }
            panel_toggle(wins, &cfg);
            if let Some(dw) = dock_win.as_mut() {
                dw.last_sig = 0;
                dw.next_draw = Instant::now();
            }
            return;
        }
        // 到达提醒：点一下 → 收掉提醒并打开通知面板
        let tick_hit = {
            let g = TICKER.lock().unwrap();
            g.as_ref()
                .map(|st| {
                    let cx = st
                        .icon_idx
                        .and_then(|i| geo.cx.get(i).copied())
                        .unwrap_or(geo.bell_cx);
                    minicard_cards::dock::hit_ticker(&tk, cx, st.a, x, y)
                })
                .unwrap_or(false)
        };
        if tick_hit {
            if let Some(ap) = audio_panel.as_mut() {
                ap.hide();
            }
            if let Some(aux) = aux_panel.as_mut() {
                aux.hide();
            }
            // 点掉提醒：走淡出（不瞬消），面板同时从铃铛长大
            if let Some(st) = TICKER.lock().unwrap().as_mut() {
                st.target = 0.0;
                st.until = Instant::now();
            }
            if !PANEL_OPEN.load(Ordering::Relaxed) {
                panel_show(wins, &cfg);
            }
            if let Some(dw) = dock_win.as_mut() {
                dw.last_sig = 0;
                dw.next_draw = Instant::now();
            }
            return;
        }
        // 点 Dock 其它位置：面板先收起，再按图标/空白处理
        if let Some(ap) = audio_panel.as_mut() {
            ap.hide();
        }
        if let Some(aux) = aux_panel.as_mut() {
            aux.hide();
        }
        if PANEL_OPEN.load(Ordering::Relaxed) {
            panel_hide(wins);
            if let Some(dw) = dock_win.as_mut() {
                dw.last_sig = 0;
                dw.next_draw = Instant::now();
            }
        }
        if let Some(i) = minicard_cards::dock::hit(&tk, &geo, x, y) {
            if let Some(item) = cfg.dock.items.get(i) {
                // 气泡先说「启动中…」，真正的结果由工作线程回填
                if let Some(dw) = dock_win.as_mut() {
                    dw.flash = Some(Flash {
                        text: if item.is_recycle_bin() {
                            "正在打开…".to_string()
                        } else {
                            "启动中…".to_string()
                        },
                        t0: Instant::now(),
                        anchor: Some(i),
                    });
                    dw.flash_ms = 1.5;
                    dw.last_sig = 0;
                }
                // 变异检验口：MC_DOCK_INLINE=1 走旧的「主线程直接执行」，
                // 用来证明停顿测量是灵敏的（不带这个变量才是线上路径）
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                if std::env::var("MC_DOCK_INLINE").is_ok() {
                    dock_tasks.begin_inline_click();
                    let t_inline = Instant::now();
                    let r = crate::appwin::click(&item.path, &item.args);
                    // 主线程被这次调用整段占住，停顿就是它本身的耗时
                    dock_tasks.finish_inline_click(i, r, t_inline.elapsed().as_micros() as u64);
                    return;
                }
                dock_tasks.dispatch_click(
                    i,
                    item.name.clone(),
                    item.path.clone(),
                    item.args.clone(),
                );
            }
        } else {
            minicard_shell::mlog!("dock 点击 ({x:.0},{y:.0}) 未命中图标");
        }
    }
}

/// Dock 拖拽松手：按落点重排 `cfg.dock.items` 并同步所有逐条状态。
/// `cfg: &mut Config` 是原 arm 的原地修改；调用方不接返回值（等价原 `continue` 结束该臂）。
#[allow(clippy::too_many_arguments)]
pub(super) fn handle_dock_drop(
    cfg: &mut Config,
    dock_win: &mut Option<DockWin>,
    audio_panel: &mut Option<AudioPanel>,
    aux_panel: &mut Option<AuxPanel>,
    x: f32,
) {
    if !DOCK_INTERACTIVE.load(Ordering::Relaxed) {
        if let Some(dw) = dock_win.as_mut() {
            dw.drag_from = None;
            dw.drag_x = 0.0;
        }
        return;
    }
    // 在 Dock 上拖图标：音频面板收起（失焦到 Dock 已不再代收，
    // 见 AudioFocusLost 守卫，这里补上：拖拽也算「动了 Dock」）
    if let Some(ap) = audio_panel.as_mut() {
        ap.hide();
    }
    if let Some(aux) = aux_panel.as_mut() {
        aux.hide();
    }
    let snap = DOCK_SNAP.lock().unwrap().clone();
    // 回收站固定在应用行末尾：既不能作为拖拽源，任何条目也都只能插在它前面
    let recycle_idx = cfg
        .dock
        .items
        .iter()
        .position(|it| it.is_recycle_bin())
        .unwrap_or(cfg.dock.items.len());
    let from = dock_win
        .as_ref()
        .and_then(|dw| dw.drag_from)
        .filter(|&f| f != recycle_idx);
    // 松手后无论是否命中/是否换序都必须退出拖拽态：快照缺失（重建中）或条目被过滤
    // 时也不能把 drag_from 留在窗口上，否则浮起的图标会一直粘着鼠标。
    if let Some(dw) = dock_win.as_mut() {
        dw.drag_from = None;
        dw.drag_x = 0.0;
        dw.last_sig = 0;
    }
    if let Some((_tk, geo)) = snap {
        if let Some(from) = from {
            // 插入位次：落在第 i 个槽中心右边 → 插到 i+1（去掉自己那一位）
            let mut insert = geo.cx.iter().filter(|&&c| c < x).count();
            insert = insert.min(recycle_idx);
            if insert > from {
                insert -= 1;
            }
            let n = cfg.dock.items.len();
            let insert = insert.min(n.saturating_sub(1));
            if insert != from && from < n {
                let item = cfg.dock.items.remove(from);
                cfg.dock.items.insert(insert, item);
                save_cfg(cfg);
                minicard_shell::mlog!("dock 拖拽：[{from}] → [{insert}]");
                if let Some(dw) = dock_win.as_mut() {
                    // cfg 的顺序已经变了，所有按下标与 items 绑定的状态都必须同步置换。
                    // 只存 settle_from 而把 icons/running/badges 留在旧序，画面就会
                    // 变成「旧图标 + 新名字」，点击/右键也会落到别的应用上。
                    dw.settle_from = geo.cx.clone();
                    dw.settle_t0 = Some(Instant::now());
                    move_vec_item(&mut dw.icons, from, insert);
                    move_vec_item(&mut dw.running, from, insert);
                    move_vec_item(&mut dw.badges, from, insert);
                    move_vec_item(&mut dw.badge_k, from, insert);
                    move_vec_item(&mut dw.badge_kind, from, insert);
                    if let Some(anchor) = dw.flash.as_ref().and_then(|f| f.anchor) {
                        if let Some(flash) = dw.flash.as_mut() {
                            flash.anchor = Some(index_after_move(anchor, from, insert));
                        }
                    }
                    dw.last_sig = 0;
                }
                if let Ok(mut ticker) = TICKER.lock() {
                    if let Some(st) = ticker.as_mut() {
                        if let Some(idx) = st.icon_idx {
                            st.icon_idx = Some(index_after_move(idx, from, insert));
                        }
                    }
                }
                dock_note_recycle_idx(&cfg.dock.items);
            }
        }
    }
}

/// Dock 右键菜单：回收站/条目/空白区三套菜单与动作。返回是否需要重建 Dock 窗
/// （原 `dock_need_rebuild = true`）。
#[allow(clippy::too_many_arguments)]
pub(super) fn handle_dock_menu(
    cfg: &mut Config,
    te: &TextEngine,
    pal: &Palette,
    blur: f32,
    frost: f32,
    dock_win: &mut Option<DockWin>,
    audio_panel: &mut Option<AudioPanel>,
    aux_panel: &mut Option<AuxPanel>,
    x: f32,
    y: f32,
) -> bool {
    let mut need_rebuild = false;
    if !DOCK_INTERACTIVE.load(Ordering::Relaxed) {
        return false;
    }
    // 右键菜单：与左键点 Dock 其它位置同一口径，先收音频面板
    if let Some(ap) = audio_panel.as_mut() {
        ap.hide();
    }
    if let Some(aux) = aux_panel.as_mut() {
        aux.hide();
    }
    let snap = DOCK_SNAP.lock().unwrap().clone();
    if let Some((tk, geo)) = snap {
        let hwnd = dock_win.as_ref().map(|d| d.hwnd.0 as isize).unwrap_or(0);
        match minicard_cards::dock::hit(&tk, &geo, x, y) {
            Some(i) => {
                let Some(item) = cfg.dock.items.get(i).cloned() else {
                    return false;
                };
                // 内置回收站（2026-12-15）：专门的右键菜单 —— 打开 / 清空。
                // 没有「打开所在文件夹 / 从 Dock 移除 / 分隔线」：它不是磁盘文件、也不可被误删。
                if item.is_recycle_bin() {
                    // None = 只读查询失败（状态未知）：菜单仍可点清空，交给系统弹确认框；
                    // Some(0) = 确认是空桶 → 菜单项禁用。
                    let count = minicard_core::recycle::query().map(|i| i.items);
                    let maybe_has_items = count != Some(0);
                    let clearing = RECYCLE_CLEARING.load(Ordering::Relaxed);
                    let clear_label = if clearing {
                        "正在清空回收站…".to_string()
                    } else {
                        match count {
                            Some(0) => "清空回收站（回收站是空的）".to_string(),
                            Some(n) => format!("清空回收站（{n} 项）"),
                            None => "清空回收站".to_string(),
                        }
                    };
                    let rows = vec![
                        crate::menu::Item {
                            label: "打开回收站".into(),
                            danger: false,
                            disabled: false,
                        },
                        crate::menu::Item {
                            label: clear_label,
                            danger: true,
                            disabled: clearing || count == Some(0),
                        },
                    ];
                    minicard_shell::mlog!(
                        "dock 右键：回收站（项数={count:?}，清空中={clearing}）菜单 2 项"
                    );
                    let anchor = dock_anchor(&tk, &geo, Some(i), x);
                    let pick = crate::menu::show(anchor, &rows, &te, &pal, hwnd, blur, frost);
                    minicard_shell::mlog!("dock 右键选择（回收站）：{pick:?}");
                    match pick {
                        Some(0) => {
                            // 左键走 ShellExecute("shell:RecycleBinFolder")；右键第一项同一路径
                            if let Err(e) = minicard_core::recycle::open() {
                                minicard_shell::mlog!("打开回收站失败：{e}");
                            }
                        }
                        Some(1) => {
                            // 清空 = 系统自带确认框 + 进度 UI（flags=0）。会阻塞到对话框关闭，
                            // 必须放工作线程，不能占住 Dock/卡片共用的消息循环。
                            if maybe_has_items
                                && !clearing
                                && !RECYCLE_CLEARING.swap(true, Ordering::Relaxed)
                            {
                                let owner = hwnd;
                                std::thread::spawn(move || {
                                    let hwnd = if owner != 0 {
                                        Some(HWND(owner as *mut std::ffi::c_void))
                                    } else {
                                        None
                                    };
                                    minicard_shell::mlog!(
                                        "回收站：等待用户在系统确认框中确认清空…"
                                    );
                                    let r = minicard_core::recycle::empty(hwnd);
                                    match r {
                                        Ok(minicard_core::recycle::EmptyOutcome::Cleared) => {
                                            minicard_shell::mlog!("回收站：已清空")
                                        }
                                        Ok(minicard_core::recycle::EmptyOutcome::Cancelled) => {
                                            minicard_shell::mlog!(
                                                "回收站：用户取消，未删除任何项目"
                                            )
                                        }
                                        Ok(minicard_core::recycle::EmptyOutcome::AlreadyEmpty) => {
                                            minicard_shell::mlog!(
                                                "回收站：本来就是空的，未弹确认框"
                                            )
                                        }
                                        Err(e) => {
                                            minicard_shell::mlog!("回收站：清空失败 {e}")
                                        }
                                    }
                                    RECYCLE_CLEARING.store(false, Ordering::Relaxed);
                                    RECYCLE_REFRESH.store(true, Ordering::Relaxed);
                                });
                            }
                        }
                        _ => {}
                    }
                    return need_rebuild;
                }
                let is_url = item.path.starts_with("http");
                let mut rows: Vec<crate::menu::Item> = vec![
                    crate::menu::Item {
                        label: "打开所在文件夹".into(),
                        danger: false,
                        disabled: is_url,
                    },
                    crate::menu::Item {
                        label: "从 Dock 移除".into(),
                        danger: true,
                        disabled: false,
                    },
                ];
                if i > 0 {
                    rows.push(crate::menu::Item {
                        label: if item.divider_before {
                            "移除前面的分隔线".into()
                        } else {
                            "在此前加分隔线".into()
                        },
                        danger: false,
                        disabled: false,
                    });
                }
                minicard_shell::mlog!("dock 右键：条目 [{i}] {} 菜单 {} 项", item.name, rows.len());
                let anchor = dock_anchor(&tk, &geo, Some(i), x);
                let pick = crate::menu::show(anchor, &rows, &te, &pal, hwnd, blur, frost);
                minicard_shell::mlog!("dock 右键选择：{pick:?}");
                match pick {
                    Some(0) => {
                        if let Err(e) = crate::appwin::reveal_in_explorer(&item.path) {
                            minicard_shell::mlog!("打开文件夹失败：{e}");
                        }
                    }
                    Some(1) => {
                        cfg.dock.items.remove(i);
                        save_cfg(cfg);
                        need_rebuild = true;
                    }
                    Some(2) => {
                        if let Some(it) = cfg.dock.items.get_mut(i) {
                            it.divider_before = !it.divider_before;
                        }
                        save_cfg(cfg);
                        need_rebuild = true;
                    }
                    _ => {}
                }
            }
            None => {
                // 条空白区：添加应用 / Dock 设置
                let anchor = dock_anchor(&tk, &geo, None, x);
                let rows = vec![
                    crate::menu::Item {
                        label: "添加应用…".into(),
                        danger: false,
                        disabled: false,
                    },
                    crate::menu::Item {
                        label: "Dock 设置".into(),
                        danger: false,
                        disabled: false,
                    },
                ];
                let pick = crate::menu::show(anchor, &rows, &te, &pal, hwnd, blur, frost);
                minicard_shell::mlog!("dock 空白区菜单选择：{pick:?}");
                match pick {
                    Some(0) => {
                        if let Some(path) = crate::appwin::pick_exe() {
                            let name = std::path::Path::new(&path)
                                .file_stem()
                                .map(|s| s.to_string_lossy().to_string())
                                .unwrap_or_else(|| path.clone());
                            let id = minicard_core::store::new_dock_item_id(
                                &cfg.dock.items,
                                &path,
                                &name,
                            );
                            cfg.dock.items.push(minicard_core::config::DockItem {
                                id,
                                name,
                                path: path.clone(),
                                ..Default::default()
                            });
                            save_cfg(cfg);
                            need_rebuild = true;
                            minicard_shell::mlog!("dock 添加：{path}");
                        }
                    }
                    Some(1) => {
                        if !crate::appwin::raise_main_window() {
                            minicard_shell::mlog!("没找到主窗口（可能在托盘里）");
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    need_rebuild
}
