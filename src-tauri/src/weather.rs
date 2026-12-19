//! 壳侧天气服务（原生主窗 + 自绘卡进程各用其共享快照）。
//!
//! 所有刷新/切换共用一个出口：任务带着递增 `generation` 与可比较的
//! [`WeatherLocation`] 发出；后台只取数并交回 `complete`，只有仍是最新代次且
//! 仍是同一地点的结果才允许发布进 `SharedWeather`。旧地点快照不会覆盖新地点，
//! 预报缺失只允许在同地点沿用旧三日。搜索 worker 不在这里写配置。

pub use minicard_core::weather::*;

use std::sync::{Arc, Mutex};
use std::thread;

use minicard_core::config::Config;

type FetchFn = dyn Fn(&Config) -> Result<WeatherSnap, String> + Send + Sync;

#[derive(Clone, Debug)]
pub struct WeatherEvent {
    pub generation: u64,
    pub location: WeatherLocation,
    pub outcome: Result<WeatherSnap, String>,
}

struct ServiceInner {
    generation: u64,
    location: WeatherLocation,
    events: Vec<WeatherEvent>,
    pending: usize,
}

pub struct WeatherService {
    shared: SharedWeather,
    fetcher: Arc<FetchFn>,
    persist_cache: bool,
    inner: Mutex<ServiceInner>,
    wake: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl WeatherService {
    /// 正式服务：真实网络吃饭；写此时用的 weather.json 缓存。
    pub fn new() -> Self {
        Self::build(
            Arc::new(|cfg: &Config| minicard_core::weather::fetch(cfg)),
            true,
        )
    }

    /// 测试/注入：假 fetcher、不碰真实缓存文件；代次与发布规则与正式完全同一路径。
    #[cfg(test)]
    pub fn with_fetcher<F>(fetcher: F) -> Self
    where
        F: Fn(&Config) -> Result<WeatherSnap, String> + Send + Sync + 'static,
    {
        Self::build(Arc::new(fetcher), false)
    }

    fn build(fetcher: Arc<FetchFn>, persist_cache: bool) -> Self {
        Self {
            shared: Arc::new(std::sync::RwLock::new(None)),
            fetcher,
            persist_cache,
            inner: Mutex::new(ServiceInner {
                generation: 0,
                location: WeatherLocation::Auto,
                events: Vec::new(),
                pending: 0,
            }),
            wake: Mutex::new(None),
        }
    }

    pub fn shared(&self) -> SharedWeather {
        self.shared.clone()
    }

    pub fn set_wake(&self, wake: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut w) = self.wake.lock() {
            *w = Some(wake);
        }
    }

    fn notify(&self) {
        let cb = self.wake.lock().ok().and_then(|w| w.clone());
        if let Some(cb) = cb {
            cb();
        }
    }

    /// 启动时只贴与当前配置同地点的缓存；旧城市缓存不得冒充当前地点。
    pub fn seed(&self) {
        let cfg = Config::load();
        let location = WeatherLocation::from_config(&cfg);
        if let Some(old) = read_cache() {
            if location.matches_snapshot(&old) {
                if let Ok(mut shared) = self.shared.write() {
                    *shared = Some(old);
                }
            } else if self.persist_cache {
                clear_cache();
            }
        }
        if let Ok(mut inner) = self.inner.lock() {
            inner.location = location;
        }
    }

    /// 安排一次刷新（30 分钟 ticker / 外部请求）：立即返回本次代次，网络在后台。
    pub fn request_refresh(self: &Arc<Self>) -> u64 {
        let cfg = Config::load();
        self.refresh_for(cfg)
    }

    /// 指定配置的刷新入口（测试确定性；正式由 request_refresh 读盘后走同一函数）。
    pub fn refresh_for(self: &Arc<Self>, cfg: Config) -> u64 {
        let location = WeatherLocation::from_config(&cfg);
        let service = Arc::clone(self);
        let result = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.generation = inner.generation.wrapping_add(1).max(1);
            inner.location = location.clone();
            inner.pending += 1;
            let generation = inner.generation;
            let this = Arc::clone(&service);
            thread::spawn(move || {
                let outcome = (this.fetcher)(&cfg);
                this.complete(generation, location, outcome);
            });
            generation
        };
        result
    }

    /// 地点已变：递增代次使所有旧搜索/旧地点的在途刷新作废，立刻清空旧显示与
    /// 旧缓存，再安排新地点的刷新。返回新刷新代次（失败事件与成功快照都带它）。
    pub fn location_changed(self: &Arc<Self>) -> u64 {
        let cfg = Config::load();
        self.location_changed_for(cfg)
    }

    pub fn location_changed_for(self: &Arc<Self>, cfg: Config) -> u64 {
        let location = WeatherLocation::from_config(&cfg);
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.generation = inner.generation.wrapping_add(1).max(1);
            inner.location = location;
        }
        if let Ok(mut shared) = self.shared.write() {
            *shared = None;
        }
        if self.persist_cache {
            clear_cache();
        }
        self.refresh_for(cfg)
    }

    fn complete(&self, generation: u64, location: WeatherLocation, result: Result<WeatherSnap, String>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.pending = inner.pending.saturating_sub(1);
        if generation != inner.generation || location != inner.location {
            // 旧代次/旧地点结果直接丢弃：不写共享快照、不写缓存、不发事件。
            return;
        }
        let outcome = match result {
            Err(e) => Err(e),
            Ok(mut snap) => {
                if !location.matches_snapshot(&snap) {
                    Err("天气快照地点与当前选择不一致".to_string())
                } else {
                    let old = self
                        .shared
                        .read()
                        .ok()
                        .and_then(|g| g.clone())
                        .or_else(|| if self.persist_cache { read_cache() } else { None });
                    let same_place = old.as_ref().filter(|o| location.matches_snapshot(o));
                    merge_missing_days(&mut snap, same_place);
                    if let Ok(mut shared) = self.shared.write() {
                        *shared = Some(snap.clone());
                    }
                    if self.persist_cache {
                        write_cache(&snap);
                    }
                    Ok(snap)
                }
            }
        };
        inner.events.push(WeatherEvent { generation, location, outcome });
        drop(inner);
        self.notify();
    }

    pub fn drain_events(&self) -> Vec<WeatherEvent> {
        self.inner
            .lock()
            .map(|mut i| i.events.drain(..).collect())
            .unwrap_or_default()
    }

    /// 仅测试/诊断：是否还有后台刷新未交回。
    #[cfg(test)]
    pub fn is_idle(&self) -> bool {
        self.inner.lock().map(|i| i.pending == 0).unwrap_or(true)
    }
}

impl Default for WeatherService {
    fn default() -> Self {
        Self::new()
    }
}

/// 正式开机：先贴同地点缓存，再起 30 分钟 ticker；ticker 只请求调度，取数/发布
/// 全部经 WeatherService 的统一出口和代次判定。
pub fn spawn(service: Arc<WeatherService>) {
    service.seed();
    thread::spawn(move || loop {
        let _ = service.request_refresh();
        thread::sleep(PERIOD);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    fn cfg_for(city: &str, lat: f64, lon: f64) -> Config {
        let mut c = Config::default();
        c.settings.weather_city = city.into();
        c.settings.weather_lat = Some(lat);
        c.settings.weather_lon = Some(lon);
        c.settings.weather_wxid = Some("old-code".into());
        c
    }

    fn snap_for(city: &str, lat: f64, lon: f64, src: &str, days: usize) -> WeatherSnap {
        WeatherSnap {
            city: city.into(),
            lat,
            lon,
            temp: 21.0,
            src: src.into(),
            days: (0..days)
                .map(|i| DayOut { label: format!("d{i}"), code: 1, hi: 20.0, lo: 10.0 })
                .collect(),
            ..Default::default()
        }
    }

    fn wait_idle(s: &WeatherService) {
        for _ in 0..500 {
            if s.is_idle() {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("weather service 未在超时内完成");
    }

    #[test]
    fn newer_location_generation_discards_late_older_snapshot() {
        // A starts and blocks on a channel; B starts and completes first; then A returns late.
        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let started_tx = Mutex::new(started_tx);
        let release_rx = Mutex::new(release_rx);
        let svc = Arc::new(WeatherService::with_fetcher(move |cfg| {
            if cfg.settings.weather_city == "甲城" {
                let _ = started_tx.lock().unwrap().send(());
                let _ = release_rx.lock().unwrap().recv_timeout(Duration::from_secs(2));
                return Ok(snap_for("甲城", 10.0, 20.0, "manual", 3));
            }
            Ok(snap_for("乙城", 30.0, 120.0, "manual", 2))
        }));
        let a = svc.refresh_for(cfg_for("甲城", 10.0, 20.0));
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let b = svc.location_changed_for(cfg_for("乙城", 30.0, 120.0));
        assert!(b > a);
        for _ in 0..500 {
            if svc.shared.read().unwrap().as_ref().is_some_and(|s| s.city == "乙城") {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let current = svc.shared.read().unwrap().clone().unwrap();
        assert_eq!(current.city, "乙城");
        assert_eq!(current.lon, 120.0);
        // Release A late: it must not overwrite shared snapshot, publish event, or merge days.
        release_tx.send(()).unwrap();
        wait_idle(&svc);
        let after = svc.shared.read().unwrap().clone().unwrap();
        assert_eq!(after.city, "乙城", "A 的天气结果晚到也不能覆盖 B");
        assert_eq!(after.days.len(), 2, "A 的三日预报不能沿给 B");
        let events = svc.drain_events();
        assert!(events.iter().any(|e| e.generation == b && e.outcome.as_ref().is_ok_and(|s| s.city == "乙城")));
        assert!(!events.iter().any(|e| e.generation == a && e.outcome.is_ok()), "过期 A 成功结果不得发布为事件");
    }

    #[test]
    fn ticker_refresh_issued_with_old_location_cannot_publish_after_switch() {
        let (hit_tx, hit_rx) = mpsc::channel::<String>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Mutex::new(release_rx);
        let hit_tx = Mutex::new(hit_tx);
        let svc = Arc::new(WeatherService::with_fetcher(move |cfg| {
            let city = cfg.settings.weather_city.clone();
            let _ = hit_tx.lock().unwrap().send(city.clone());
            if city == "旧城" {
                let _ = release_rx.lock().unwrap().recv_timeout(Duration::from_secs(2));
                return Ok(snap_for("旧城", 1.0, 2.0, "manual", 3));
            }
            Ok(snap_for("新城", 3.0, 4.0, "manual", 1))
        }));
        let old_gen = svc.refresh_for(cfg_for("旧城", 1.0, 2.0));
        assert_eq!(hit_rx.recv_timeout(Duration::from_secs(1)).unwrap(), "旧城");
        // User switches city while old periodic fetch is still in flight.
        let new_gen = svc.location_changed_for(cfg_for("新城", 3.0, 4.0));
        assert_eq!(hit_rx.recv_timeout(Duration::from_secs(1)).unwrap(), "新城");
        // Even if old finishes *after* new, generation mismatch drops old first/last independently.
        release_tx.send(()).unwrap();
        wait_idle(&svc);
        assert!(new_gen > old_gen);
        let current = svc.shared.read().unwrap().clone().unwrap();
        assert_eq!(current.city, "新城");
        assert_eq!(current.days.len(), 1);
        let events = svc.drain_events();
        assert_eq!(events.len(), 1, "只有最新匹配代次能发布");
        assert_eq!(events[0].generation, new_gen);
    }

    #[test]
    fn same_place_refresh_keeps_good_forecast_but_new_place_never_inherits_it() {
        let mode = Arc::new(Mutex::new(0u8));
        let mode_c = mode.clone();
        let svc = Arc::new(WeatherService::with_fetcher(move |cfg| {
            let m = mode_c.lock().unwrap();
            let days = if *m == 0 || cfg.settings.weather_city == "甲城" { 3 } else { 0 };
            Ok(snap_for(&cfg.settings.weather_city, cfg.settings.weather_lat.unwrap(), cfg.settings.weather_lon.unwrap(), "manual", days))
        }));
        svc.refresh_for(cfg_for("甲城", 10.0, 20.0));
        wait_idle(&svc);
        // Same place refresh with forecast missing -> retains prior 3 days.
        *mode.lock().unwrap() = 1;
        svc.refresh_for(cfg_for("甲城", 10.0, 20.0));
        wait_idle(&svc);
        let same = svc.shared.read().unwrap().clone().unwrap();
        assert_eq!(same.days.len(), 3, "同地点沿用上次好三日");
        // Switch to乙城 with forecast missing -> old days must not follow.
        *mode.lock().unwrap() = 2;
        svc.location_changed_for(cfg_for("乙城", 30.0, 40.0));
        wait_idle(&svc);
        let new = svc.shared.read().unwrap().clone().unwrap();
        assert_eq!(new.city, "乙城");
        assert!(new.days.is_empty(), "换地点不沿用旧预报");
    }

    #[test]
    fn late_old_failure_never_emits_event_after_switch_and_new_failure_is_matching() {
        let (old_started_tx, old_started_rx) = mpsc::channel::<()>();
        let (old_release_tx, old_release_rx) = mpsc::channel::<()>();
        let old_started_tx = Mutex::new(old_started_tx);
        let old_release_rx = Mutex::new(old_release_rx);
        let svc = Arc::new(WeatherService::with_fetcher(move |cfg| {
            match cfg.settings.weather_city.as_str() {
                "慢城" => {
                    let _ = old_started_tx.lock().unwrap().send(());
                    let _ = old_release_rx.lock().unwrap().recv_timeout(Duration::from_secs(2));
                    Err("老的慢请求失败".into())
                }
                "断网城" => Err("新地点也失败".into()),
                _ => Ok(snap_for("好城", 5.0, 6.0, "manual", 1)),
            }
        }));
        let g_old = svc.refresh_for(cfg_for("慢城", 7.0, 8.0));
        old_started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        let g_new = svc.location_changed_for(cfg_for("断网城", 9.0, 10.0));
        wait_idle(&svc);
        old_release_tx.send(()).unwrap();
        wait_idle(&svc);
        let events = svc.drain_events();
        assert!(!events.iter().any(|e| e.generation == g_old && e.outcome.is_err()));
        assert!(events.iter().any(|e| e.generation == g_new && e.outcome.is_err()));
        assert!(svc.shared.read().unwrap().is_none(), "失败不伪装旧数据为新地点");
    }

    #[test]
    fn changing_location_immediately_clears_old_shared_snapshot() {
        let svc = Arc::new(WeatherService::with_fetcher(|cfg| {
            Ok(snap_for(&cfg.settings.weather_city, cfg.settings.weather_lat.unwrap(), cfg.settings.weather_lon.unwrap(), "manual", 2))
        }));
        svc.refresh_for(cfg_for("甲城", 10.0, 20.0));
        wait_idle(&svc);
        assert_eq!(svc.shared.read().unwrap().as_ref().unwrap().city, "甲城");
        let gen = svc.location_changed_for(cfg_for("乙城", 30.0, 40.0));
        // Before the new background fetch completes (or right after clear) old 甲城 must be gone
        // or replaced only by 乙城；clearing is synchronous inside location_changed_for.
        let now = svc.shared.read().unwrap().clone();
        if let Some(s) = now {
            assert_eq!(s.city, "乙城", "旧城市快照不能留在新地点名下");
        }
        assert!(gen > 0);
        wait_idle(&svc);
        assert_eq!(svc.shared.read().unwrap().as_ref().unwrap().city, "乙城");
    }
}
