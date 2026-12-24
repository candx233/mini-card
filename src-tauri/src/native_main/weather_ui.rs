use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};

use minicard_core::config::Config;
use minicard_core::data::{DataSnapshot, SharedSnap};
use minicard_core::weather::WeatherSnap;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use super::*;

/// 数据 plumbing（A1 去 Tauri State）：主进程启动时注入，与旧 `app.manage(...)` 同口径；
/// 未注入或读锁失败时快照返回 default / 天气返回 None，不 panic。
static SNAP: OnceLock<SharedSnap> = OnceLock::new();
static WEATHER_SERVICE: OnceLock<Arc<crate::weather::WeatherService>> = OnceLock::new();

enum WeatherUiMsg {
    SearchDone {
        generation: u64,
        query: String,
        outcome: minicard_core::weather::SearchOutcome,
    },
}

static WEATHER_UI_MSGS: Mutex<Vec<WeatherUiMsg>> = Mutex::new(Vec::new());

/// worker 只往无锁队列推消息并唤醒 UI 线程；不等待、不轮询、不直接改状态。
fn push_weather_ui(msg: WeatherUiMsg) {
    if let Ok(mut q) = WEATHER_UI_MSGS.lock() {
        q.push(msg);
    }
    notify_weather_event();
}

/// 天气服务的数据/失败事件唤醒（也供 `push_weather_ui` 立即催醒 UI 线程）。
/// 仅本模块安装给 `WeatherService` 与 worker 队列使用，不再对外暴露 `native_main` 路径。
fn notify_weather_event() {
    let main = HWND_MAIN.load(Ordering::Relaxed);
    if main != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(main as *mut core::ffi::c_void)),
                WM_APP_WEATHER_EVENT,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

pub fn install_data_sources(snap: SharedSnap, weather: Arc<crate::weather::WeatherService>) {
    let _ = SNAP.set(snap);
    weather.set_wake(Arc::new(notify_weather_event));
    let _ = WEATHER_SERVICE.set(weather);
}

impl NativeMain {
    pub(super) fn snapshot() -> DataSnapshot {
        let Some(st) = SNAP.get() else {
            return DataSnapshot::default();
        };
        st.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub(super) fn weather_snap() -> Option<WeatherSnap> {
        let svc = WEATHER_SERVICE.get()?;
        svc.shared().read().ok().and_then(|g| g.clone())
    }

    pub(super) fn cancel_city_draft(&mut self) {
        let _ = self.state.weather_lookup.cancel_draft();
        self.state.city_input = self.state.city.clone();
    }

    fn weather_service() -> Option<Arc<crate::weather::WeatherService>> {
        WEATHER_SERVICE.get().cloned()
    }

    /// 点搜索/Enter 的同一入口：草稿只读 `city_input`，空输入不联网；发起后立即显示
    /// 「正在搜索…」，worker 只解析候选并回消息，保存/切地点/失效旧显示都在 UI 线程。
    pub(super) fn city_search(&mut self) {
        // 原生 EDIT 还开着时先取到最新文本（城市提交只保留草稿，不触发刷新）。
        if self.edit.is_some() {
            self.close_edit(true);
        }
        let draft = self.state.city_input.clone();
        let Some((generation, query)) = self.state.weather_lookup.begin_search(&draft) else {
            let _ = self.paint();
            return;
        };
        log(&format!("city: 搜索 {query}…（ui gen={generation}）"));
        self.state.weather_lookup.tone = Some(minicard_mainui::state::WeatherTone::Info);
        let _ = self.paint();
        std::thread::spawn(move || {
            // 搜索 worker 只解析地点并返回候选，绝不 Config::load→改→save，也不改共享快照。
            let outcome = minicard_core::weather::search_places(&query);
            push_weather_ui(WeatherUiMsg::SearchDone {
                generation,
                query,
                outcome,
            });
        });
    }

    /// UI 线程唯一的地点提交：重新读最新配置，一次写城市名+经纬度并清旧 wxid，
    /// 保存成功才通知服务切换地点（旧代次/旧显示/旧缓存立即失效并安排新抓取）。
    fn commit_weather_place(&mut self, generation: u64, place: &minicard_core::weather::Place) {
        let mut cfg = Config::load();
        minicard_core::weather::apply_place_to_config(&mut cfg, place);
        match cfg.save() {
            Ok(()) => {
                let actual = place.city.trim().to_string();
                self.config = cfg;
                self.state.city = actual.clone();
                self.state.city_input = actual;
                self.baseline.city = self.state.city.clone();
                let service_generation = Self::weather_service()
                    .map(|svc| svc.location_changed())
                    .unwrap_or(0);
                let accepted =
                    self.state
                        .weather_lookup
                        .on_place_saved(generation, place, service_generation);
                log(&format!(
                    "city: 已提交 {}（weather service gen={service_generation}, accepted={accepted}）",
                    place.label
                ));
                // 共享快照已同步清空，重建预览让天气卡也立刻回到等待新地点数据，不贴旧城。
                self.rebuild_preview();
            }
            Err(e) => {
                log(&format!("city: 保存城市失败 {e}"));
                let _ = self.state.weather_lookup.on_save_failed(generation, &e);
            }
        }
        let _ = self.paint();
    }

    /// 自动检测：同一状态机显示进度，一次清空城市/两坐标/旧代码，保存成功才切换服务。
    pub(super) fn city_auto(&mut self) {
        if self.state.weather_lookup.is_searching() {
            return;
        }
        if self.edit.is_some() {
            self.close_edit(true);
        }
        let generation = self.state.weather_lookup.begin_auto();
        let _ = self.paint();
        let mut cfg = Config::load();
        minicard_core::weather::apply_auto_to_config(&mut cfg);
        match cfg.save() {
            Ok(()) => {
                self.config = cfg;
                self.state.city = "自动检测".into();
                self.state.city_input = "自动检测".into();
                self.baseline.city = self.state.city.clone();
                let service_generation = Self::weather_service()
                    .map(|svc| svc.location_changed())
                    .unwrap_or(0);
                let accepted = self
                    .state
                    .weather_lookup
                    .on_auto_saved(generation, service_generation);
                log(&format!(
                    "city: 自动检测已提交（service gen={service_generation}, accepted={accepted}）"
                ));
                self.rebuild_preview();
            }
            Err(e) => {
                log(&format!("city: 自动检测保存失败 {e}"));
                let _ = self
                    .state
                    .weather_lookup
                    .on_auto_save_failed(generation, &e);
            }
        }
        let _ = self.paint();
    }

    /// UI 线程处理搜索 worker 的候选回包：代次对不上的直接丢弃，不提交/不刷新。
    fn handle_weather_ui_messages(&mut self) -> bool {
        let messages: Vec<WeatherUiMsg> = match WEATHER_UI_MSGS.lock() {
            Ok(mut q) => q.drain(..).collect(),
            Err(_) => return false,
        };
        let mut any = false;
        for msg in messages {
            any = true;
            match msg {
                WeatherUiMsg::SearchDone {
                    generation,
                    query,
                    outcome,
                } => {
                    let Some(place) = self
                        .state
                        .weather_lookup
                        .on_search_outcome(generation, &query, outcome)
                    else {
                        continue;
                    };
                    // 同步函数里完成保存 + 地点失效/新抓取调度；不在这里阻塞网络。
                    self.commit_weather_place(generation, &place);
                }
            }
        }
        any
    }

    /// 处理天气服务的发布/失败事件：只接受当前 Fetching 期望地点/代次，更新可见状态；
    /// 成功时立刻把新地点快照同步进主界面预览，摘要/天气卡同一拍切到真实新数据。
    fn handle_weather_service_events(&mut self) -> bool {
        let Some(svc) = Self::weather_service() else {
            return false;
        };
        let events = svc.drain_events();
        if events.is_empty() {
            return false;
        }
        let mut changed = false;
        let mut got_snapshot = false;
        for ev in events {
            let outcome = match &ev.outcome {
                Ok(snap) if ev.location.matches_snapshot(snap) => Ok(()),
                Ok(_) => Err("天气快照地点与当前选择不一致".to_string()),
                Err(e) => Err(e.clone()),
            };
            if self
                .state
                .weather_lookup
                .on_fetch_event(ev.generation, &ev.location, outcome)
            {
                changed = true;
            }
            if ev.outcome.is_ok() {
                got_snapshot = true;
            }
        }
        if got_snapshot {
            let snap = Self::snapshot();
            let weather = Self::weather_snap();
            let music = crate::media::music_state();
            self.preview.tick(&snap, weather.as_ref(), music.as_ref());
            changed = true;
        }
        if changed {
            let _ = self.paint();
        }
        changed
    }

    pub(super) fn handle_weather_events(&mut self) {
        if self.handle_weather_ui_messages() {
            let _ = self.paint();
        }
        let _ = self.handle_weather_service_events();
    }
}
