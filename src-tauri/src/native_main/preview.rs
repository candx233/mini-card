use std::sync::Arc;
use std::time::{Duration, Instant};

use minicard_core::config::{enqueue, CardInstance, Config};
use minicard_core::media::MusicSnap;
use minicard_draw::image::Image;
use minicard_mainui::data::plan_visibility_intent;
use minicard_mainui::state::pending_slot_for;
use minicard_mainui::{CardPending, PreviewData};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};

use super::*;

/// 卡片集合指纹（id + 启用态 + 几何）：主窗打开期间用它察觉绘制进程已把意图落盘
/// 或外部改了卡片，变化就重读配置、按新真值重建统一卡堆并按同类型优先保住选择。
pub(super) fn cards_fingerprint(cards: &[CardInstance]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for c in cards {
        c.id.hash(&mut h);
        c.enabled.hash(&mut h);
        c.size[0].to_bits().hash(&mut h);
        c.size[1].to_bits().hash(&mut h);
        c.pos[0].to_bits().hash(&mut h);
        c.pos[1].to_bits().hash(&mut h);
        c.pinned.hash(&mut h);
        c.refresh_ms.hash(&mut h);
        c.todo.len().hash(&mut h);
    }
    h.finish()
}

impl NativeMain {
    fn ensure_cover(&mut self, music: Option<&MusicSnap>) -> Option<Arc<Image>> {
        let url = music.map(|m| m.cover.as_str()).filter(|s| !s.is_empty());
        let Some(url) = url else {
            self.cover_key.clear();
            self.cover = None;
            return None;
        };
        if url == self.cover_key {
            return self.cover.clone();
        }
        let img = minicard_mainui::imgcache::load_data_url(url)?;
        let arc = Arc::new(img);
        self.cover_key = url.to_string();
        self.cover = Some(arc.clone());
        Some(arc)
    }

    /// 全量重建：config / 封面变了才走；1s tick 只更新动态字段。
    pub(super) fn rebuild_preview(&mut self) {
        // 内置回收站是 Dock 的常驻条目：通常绘制进程启动时已把它写进 dock.toml；
        // 这里只在本进程内存里兜底补一次（不落盘），保证渲染进程还没写回时主界面预览也立即有它，
        // 且预览下标 / `launch_dock(idx)` / `refresh_dock_running` 三者对同一条目。
        self.config.dock.ensure_recycle_bin();
        let snap = Self::snapshot();
        let weather = Self::weather_snap();
        let music = crate::media::music_state();
        let cover = self.ensure_cover(music.as_ref());
        // 外部增删/确认显隐后：优先保留同类型的选中（记录被整个删掉也落在同类型
        // 模板上）；该类型不在了（如通知被删）则由 build 的默认规则选第一张启用卡。
        let want_kind = self.preview.selected_card().map(|c| c.kind().clone());
        let mut next = PreviewData::build(
            &self.config,
            &snap,
            weather.as_ref(),
            music.as_ref(),
            cover,
            env!("CARGO_PKG_VERSION"),
            Instant::now(),
        );
        if let Some(kind) = &want_kind {
            if let Some(idx) = next.desk_cards().iter().position(|c| c.kind() == kind) {
                next.select(idx);
            }
        }
        self.preview = next;
        // Dock 页预览与桌面 Dock 同一份数据：图标沿用外壳的 `ensure_icon`（与 live 同一套
        // 缓存命名），这里先降到 96（桌面 Dock 的最大视觉尺寸 84），绘制每帧只需建位图。
        self.preview.dock_icons = self
            .config
            .dock
            .items
            .iter()
            .map(|item| {
                crate::dock::ensure_icon(item).and_then(|path| {
                    minicard_mainui::imgcache::load_file(&path)
                        .map(|img| Arc::new(minicard_draw::image::downscale(&img, 96)))
                })
            })
            .collect();
        self.refresh_dock_running();
        self.dock_recycle_full = minicard_core::recycle::is_full();
        self.state.cards_on_desk = self.preview.enabled_count();
        self.sync_selected();
        self.last_data_hash = self.preview.dynamic_hash();
    }

    /// Dock 运行点：与桌面 Dock 同一套 `running_set` + `match_key`/`item_running`。
    fn refresh_dock_running(&mut self) {
        let set = crate::dock::running_set();
        self.preview.dock_running = self
            .config
            .dock
            .items
            .iter()
            .map(|it| crate::dock::item_running(&crate::dock::match_key(&it.path), &set))
            .collect();
    }

    /// Dock 页预览里的回收站图标跟桌面 Dock 同口径：回收站空↔满翻转时重载那一格图标（1s 数据拍里查）。
    fn refresh_dock_recycle_icon(&mut self) {
        // 查询失败保持上一次已知状态
        let Some(full) = minicard_core::recycle::query().map(|i| i.items > 0) else {
            return;
        };
        if full == self.dock_recycle_full {
            return;
        }
        self.dock_recycle_full = full;
        let Some(i) = self
            .config
            .dock
            .items
            .iter()
            .position(|it| it.is_recycle_bin())
        else {
            return;
        };
        let icon = crate::dock::ensure_icon(&self.config.dock.items[i]).and_then(|path| {
            minicard_mainui::imgcache::load_file(&path)
                .map(|img| Arc::new(minicard_draw::image::downscale(&img, 96)))
        });
        if let Some(slot) = self.preview.dock_icons.get_mut(i) {
            *slot = icon;
            self.last_data_hash = 0; // 强制 data_tick 末尾重画一帧（预览在 Dock 页才可见）
        }
    }

    /// 把当前选中条目的字段搬到 MainState（右侧面板/命中写回都读它）。
    /// 待确认的显隐目标覆盖真实 enabled，且不会被配置刷新改回。
    fn sync_selected(&mut self) {
        self.state.cards_on_desk = self.preview.enabled_count();
        let selected = self.preview.selected_card().cloned();
        let Some(card) = selected else {
            self.preview.select(0);
            self.state.selected_card = 0;
            self.state.show_on_desk = false;
            self.state.selected_id.clear();
            self.state.selected_is_template = true;
            return;
        };
        self.state.selected_card = self.preview.selected;
        self.state.selected_is_template = card.is_template();
        self.state.selected_id = if card.is_template() {
            String::new()
        } else {
            card.view.id.clone()
        };
        self.state.show_on_desk = self
            .state
            .pending_for(card.kind())
            .map(|p| p.target_enabled)
            .unwrap_or(card.view.enabled);
        self.state.pin = card.view.pinned;
        self.state.x = card.view.pos[0].round() as i32;
        self.state.y = card.view.pos[1].round() as i32;
        self.state.rate_secs = match card.view.refresh_ms {
            0..=1499 => 1,
            1500..=3499 => 2,
            _ => 5,
        };
    }

    /// 选卡/配置刷新后，只把「当前选中是谁/显示什么」同步进 baseline，
    /// 不把其它页尚未保存的差分冲掉。
    fn sync_selection_baseline(&mut self) {
        self.baseline.selected_card = self.state.selected_card;
        self.baseline.selected_id = self.state.selected_id.clone();
        self.baseline.selected_is_template = self.state.selected_is_template;
        self.baseline.cards_on_desk = self.state.cards_on_desk;
        self.baseline.show_on_desk = self.state.show_on_desk;
        self.baseline.pin = self.state.pin;
        self.baseline.rate_secs = self.state.rate_secs;
        self.baseline.x = self.state.x;
        self.baseline.y = self.state.y;
    }

    /// 切选中条目（亮、灰、模板都一样）：只同步右侧面板字段，不写盘。
    pub(super) fn select_card(&mut self, idx: usize) {
        if idx >= self.preview.desk_cards().len() {
            return;
        }
        self.preview.select(idx);
        self.sync_selected();
        self.sync_selection_baseline();
        let _ = self.paint();
    }

    pub(super) fn data_tick(&mut self, hwnd: HWND) {
        // 兜底唤醒丢失：每秒拍也顺手收口搜索/天气结果（正常由 WM_APP 即时唤醒）。
        self.handle_weather_events();
        // 显隐确认/外部卡片变化先于可见性判断：即使主窗缩到托盘也要收口 pending，
        // 下次打开看到的是盘上真值。
        self.poll_card_pending();
        let visible = unsafe { !IsIconic(hwnd).as_bool() && IsWindowVisible(hwnd).as_bool() };
        if !visible {
            return;
        }
        let snap = Self::snapshot();
        let weather = Self::weather_snap();
        let music = crate::media::music_state();
        if let Some(m) = music.as_ref() {
            if !m.cover.is_empty() && m.cover != self.cover_key {
                self.cover = self.ensure_cover(Some(m));
                self.preview.cover = self.cover.clone();
            } else if m.cover.is_empty() && self.cover.is_some() {
                self.cover = None;
                self.cover_key.clear();
                self.preview.cover = None;
            }
        }
        self.preview.tick(&snap, weather.as_ref(), music.as_ref());
        // Dock 运行点跟桌面 Dock 同一套判定；1s 一次（枚举可见窗，代价与数据 tick 同量级）
        self.refresh_dock_running();
        self.refresh_dock_recycle_icon();
        let h = self.preview.dynamic_hash();
        if h != self.last_data_hash {
            self.last_data_hash = h;
            let _ = self.paint();
        }
    }

    /// Dock 页点图标 → **按 index** 取 config 里同一条（与桌面 Dock 同一份数据）。
    ///
    /// 旧实现按 `id` 反查：config 里 OpenCode / 钉钉都是空 id 时会冒认到第一条（点钉钉开 OpenCode）。
    pub(super) fn launch_dock(&self, idx: usize) {
        let Some(item) = self.config.dock.items.get(idx).cloned() else {
            log(&format!("dock launch: 第 {idx} 项不存在"));
            return;
        };
        // ShellExecuteW 可能被慢启动器拖住，别卡主界面线程
        std::thread::spawn(move || {
            if let Err(e) = crate::dock::launch(&item) {
                log(&format!("dock launch ERR {e}"));
            }
        });
    }

    /// 唯一显隐开关：按当前选中条目的种类投一条**绝对目标**意图。
    /// 待确认时只在 UI 显示目标态并吸收重复触发；确认/失败/超时由
    /// [`Self::poll_card_pending`] 按盘上真值收口。字段写回不在这里。
    pub(super) fn toggle_visibility(&mut self) {
        let Some(card) = self.preview.selected_card().cloned() else {
            return;
        };
        let kind = card.kind().clone();
        let Some(slot) = pending_slot_for(&kind) else {
            return;
        };
        if self.state.card_pending[slot].is_some() {
            log(&format!("显示在桌面：{kind:?} 待确认中，忽略重复触发"));
            return;
        }
        let want = !self.state.show_on_desk;
        let record_id = if card.is_template() {
            None
        } else {
            Some(card.view.id.as_str())
        };
        let fresh = Config::load();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let Some((target, op)) = plan_visibility_intent(&fresh, &kind, record_id, want, now_ms)
        else {
            log(&format!(
                "显示在桌面：{kind:?} 盘上已是目标态或选择已失效，等待配置刷新收口"
            ));
            return;
        };
        match enqueue(op) {
            Ok(seq) => {
                self.state.card_pending[slot] = Some(CardPending {
                    target_enabled: target,
                    seq,
                    since: Instant::now(),
                });
                self.state.show_on_desk = target;
                log(&format!(
                    "显示在桌面：{kind:?} → {target}（意图 seq={seq}，待绘制确认）"
                ));
                // 绘制进程若已退出/还没起来，借 sync_cards 拉起；意图在 inbox 里
                // 由它按顺序幂等消费，这里不预写 config，也不提前解除 pending。
                crate::sync_cards(&self.config);
                let _ = self.paint();
            }
            Err(e) => {
                log(&format!("显示在桌面 set {kind:?} ERR {e}"));
                // 投递失败：立刻回到盘上真值，绝不能把假目标留在界面。
                self.sync_selected();
                self.sync_selection_baseline();
                let _ = self.paint();
            }
        }
    }

    /// pending 确认 + 外部卡片变化收口（每秒数据拍调用，托盘隐藏时也先跑）。
    ///
    /// 确认口径（按序）：意图进 `inbox/failed/` = 失败；绘制游标越过 seq = 成功；
    /// 挂满 30s = 超时。任一成立或盘上卡片指纹变化就重读配置、用落盘真值重建预览；
    /// 仍待确认的其他卡种继续按目标态展示，绝不被这次刷新改回。
    fn poll_card_pending(&mut self) {
        let fresh = Config::load();
        let mut pending = self.state.card_pending;
        let mut changed = false;
        for slot in pending.iter_mut() {
            let Some(p) = *slot else { continue };
            if minicard_core::config::intent_failed(p.seq) {
                log(&format!(
                    "显示在桌面：意图 seq={} 已失败（inbox/failed），按盘上真值刷新",
                    p.seq
                ));
                *slot = None;
                changed = true;
            } else if fresh.render_applied_seq >= p.seq {
                *slot = None;
                changed = true;
            } else if p.since.elapsed() > Duration::from_secs(30) {
                log(&format!(
                    "显示在桌面：意图 seq={} 超过 30s 未确认，按盘上真值刷新",
                    p.seq
                ));
                *slot = None;
                changed = true;
            }
        }
        if cards_fingerprint(&fresh.cards) != cards_fingerprint(&self.config.cards) {
            changed = true;
        }
        if !changed {
            return;
        }
        self.config = fresh;
        // 先撤掉已确认/失败的 pending，再重建并由 sync_selected 读取剩余目标态。
        self.state.card_pending = pending;
        self.rebuild_preview();
        self.sync_selection_baseline();
        let _ = self.paint();
    }
}
