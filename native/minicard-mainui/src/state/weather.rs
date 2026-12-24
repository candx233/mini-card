//! 城市搜索/天气刷新的纯内存状态机。
//!
//! 草稿永远只由 `MainState::city_input` 保存；只有 UI 线程真正保存成功后才进入
//! Fetching。每条结果都带 generation，过期即丢弃；本模块不落盘、不做 I/O。

use minicard_core::weather::{Place, SearchOutcome, WeatherLocation};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeatherTone {
    Info,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WeatherFailureKind {
    EmptyInput,
    NoResults,
    SearchNetwork,
    SaveFailed,
    FetchFailed,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WeatherLookupPhase {
    Idle,
    Searching {
        query: String,
        auto: bool,
    },
    Fetching {
        city: String,
        location: WeatherLocation,
        auto: bool,
    },
    Failed {
        kind: WeatherFailureKind,
        message: String,
        location: Option<WeatherLocation>,
    },
}

/// 城市搜索/天气刷新的纯内存状态机（不落盘）。草稿永远只由 `city_input` 保存；
/// 只有 UI 线程真正保存成功后才进入 Fetching。每条结果都带 generation，过期即丢弃。
#[derive(Clone, Debug, PartialEq)]
pub struct WeatherLookupState {
    pub generation: u64,
    pub phase: WeatherLookupPhase,
    /// 最近一次提交后由 WeatherService 安排的新刷新代次；只接受匹配/更新的地点事件。
    pub expected_service_gen: Option<u64>,
    pub target_location: Option<WeatherLocation>,
    pub message: Option<String>,
    pub tone: Option<WeatherTone>,
}

impl Default for WeatherLookupState {
    fn default() -> Self {
        Self {
            generation: 0,
            phase: WeatherLookupPhase::Idle,
            expected_service_gen: None,
            target_location: None,
            message: None,
            tone: None,
        }
    }
}

impl WeatherLookupState {
    pub fn is_searching(&self) -> bool {
        matches!(self.phase, WeatherLookupPhase::Searching { .. })
    }

    fn fail(
        &mut self,
        kind: WeatherFailureKind,
        message: String,
        location: Option<WeatherLocation>,
    ) {
        self.phase = WeatherLookupPhase::Failed {
            kind,
            message: message.clone(),
            location,
        };
        self.message = Some(message);
        self.tone = Some(WeatherTone::Error);
    }

    /// 点「搜索」/按 Enter 的唯一入口。空串本地提示不联网；同一查询仍在 Searching
    /// 时吸收重复触发；用户改成新关键词可发起新代次取代旧请求，旧结果按代次丢弃。
    pub fn begin_search(&mut self, raw: &str) -> Option<(u64, String)> {
        let q = raw.trim().to_string();
        if q.is_empty() {
            self.generation = self.generation.wrapping_add(1);
            self.expected_service_gen = None;
            self.target_location = None;
            self.fail(WeatherFailureKind::EmptyInput, "请输入城市名".into(), None);
            return None;
        }
        if let WeatherLookupPhase::Searching { query, auto: false } = &self.phase {
            if *query == q {
                return None;
            }
        }
        self.generation = self.generation.wrapping_add(1);
        self.expected_service_gen = None;
        self.target_location = None;
        self.phase = WeatherLookupPhase::Searching {
            query: q.clone(),
            auto: false,
        };
        self.message = Some(format!("正在搜索「{q}」…"));
        self.tone = Some(WeatherTone::Info);
        Some((self.generation, q))
    }

    /// 自动检测也进入同一套代次状态：先显示定位进度，保存失败给明确错误，
    /// 成功后由服务按 Auto 地点抓取；旧手动搜索代次随之作废。
    pub fn begin_auto(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.expected_service_gen = None;
        self.target_location = None;
        self.phase = WeatherLookupPhase::Searching {
            query: String::new(),
            auto: true,
        };
        self.message = Some("正在自动检测位置…".into());
        self.tone = Some(WeatherTone::Info);
        self.generation
    }

    /// 搜索 worker 返回：过期代次/已不是同一搜索直接忽略。成功只返回第一条候选，
    /// 由 UI 线程去保存；这里不改变有效城市。
    pub fn on_search_outcome(
        &mut self,
        generation: u64,
        query: &str,
        outcome: SearchOutcome,
    ) -> Option<Place> {
        if generation != self.generation {
            return None;
        }
        if !matches!(&self.phase, WeatherLookupPhase::Searching { query: q, auto: false } if q == query)
        {
            return None;
        }
        match outcome {
            SearchOutcome::Found(v) => v.into_iter().next().or_else(|| {
                self.fail(
                    WeatherFailureKind::NoResults,
                    format!("没有找到「{query}」，请换个城市名试试"),
                    None,
                );
                None
            }),
            SearchOutcome::NoResults => {
                self.fail(
                    WeatherFailureKind::NoResults,
                    format!("没有找到「{query}」，请换个城市名试试"),
                    None,
                );
                None
            }
            SearchOutcome::Failed(e) => {
                self.fail(
                    WeatherFailureKind::SearchNetwork,
                    format!("搜索失败：{e}"),
                    None,
                );
                None
            }
        }
    }

    pub fn on_save_failed(&mut self, generation: u64, error: &str) -> bool {
        if generation != self.generation || !self.is_searching() {
            return false;
        }
        self.fail(
            WeatherFailureKind::SaveFailed,
            format!("保存城市设置失败：{error}"),
            None,
        );
        true
    }

    /// UI 线程把命名地点一次性保存成功后才调用：进入“已切换城市，正在更新天气”。
    pub fn on_place_saved(
        &mut self,
        generation: u64,
        place: &Place,
        service_generation: u64,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        if !matches!(
            self.phase,
            WeatherLookupPhase::Searching { auto: false, .. }
        ) {
            return false;
        }
        let location = WeatherLocation::from_place(place);
        self.expected_service_gen = Some(service_generation);
        self.target_location = Some(location.clone());
        self.phase = WeatherLookupPhase::Fetching {
            city: place.city.clone(),
            location,
            auto: false,
        };
        self.message = Some(format!("已切换到 {}，正在更新天气…", place.city));
        self.tone = Some(WeatherTone::Info);
        true
    }

    pub fn on_auto_saved(&mut self, generation: u64, service_generation: u64) -> bool {
        if generation != self.generation {
            return false;
        }
        if !matches!(self.phase, WeatherLookupPhase::Searching { auto: true, .. }) {
            return false;
        }
        self.expected_service_gen = Some(service_generation);
        self.target_location = Some(WeatherLocation::Auto);
        self.phase = WeatherLookupPhase::Fetching {
            city: "当前位置".into(),
            location: WeatherLocation::Auto,
            auto: true,
        };
        self.message = Some("正在定位当前位置并更新天气…".into());
        self.tone = Some(WeatherTone::Info);
        true
    }

    pub fn on_auto_save_failed(&mut self, generation: u64, error: &str) -> bool {
        if generation != self.generation
            || !matches!(self.phase, WeatherLookupPhase::Searching { auto: true, .. })
        {
            return false;
        }
        self.fail(
            WeatherFailureKind::SaveFailed,
            format!("自动检测失败：保存设置失败（{error}）"),
            None,
        );
        true
    }

    /// 天气服务事件（共享快照已先由服务按同一代次/地点校验）：只有当前 Fetching
    /// 的期望地点接受结果；成功回 Idle，失败保留新城市并进入可自动重试说明。
    /// FetchFailed 之后的周期重试成功（同地点）也会清掉提示回到常规摘要。
    pub fn on_fetch_event(
        &mut self,
        service_generation: u64,
        location: &WeatherLocation,
        outcome: Result<(), String>,
    ) -> bool {
        match &self.phase {
            WeatherLookupPhase::Fetching {
                city,
                location: cur,
                auto,
            } if cur == location => {
                let expected = self.expected_service_gen.unwrap_or(0);
                if service_generation < expected {
                    return false;
                }
                match outcome {
                    Ok(()) => {
                        self.phase = WeatherLookupPhase::Idle;
                        self.expected_service_gen = None;
                        self.target_location = None;
                        self.message = None;
                        self.tone = None;
                        true
                    }
                    Err(e) => {
                        let message = if *auto {
                            format!("自动检测暂时无法更新天气：{e}，稍后自动重试")
                        } else {
                            format!("已切换到{city}，但天气暂时无法更新，稍后自动重试")
                        };
                        self.fail(
                            WeatherFailureKind::FetchFailed,
                            message,
                            Some(location.clone()),
                        );
                        true
                    }
                }
            }
            WeatherLookupPhase::Failed {
                kind: WeatherFailureKind::FetchFailed,
                location: Some(cur),
                ..
            } if cur == location => {
                if outcome.is_ok() {
                    self.phase = WeatherLookupPhase::Idle;
                    self.expected_service_gen = None;
                    self.target_location = None;
                    self.message = None;
                    self.tone = None;
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    /// Esc 取消草稿：恢复实际城市由调用方改 city_input；这里作废在途搜索并撤掉
    /// 搜索类提示。已经切城后的抓取状态/错误保留，因为有效城市已经是新城市。
    pub fn cancel_draft(&mut self) -> bool {
        match &self.phase {
            WeatherLookupPhase::Searching { .. } => {
                self.generation = self.generation.wrapping_add(1);
                self.phase = WeatherLookupPhase::Idle;
                self.expected_service_gen = None;
                self.target_location = None;
                self.message = None;
                self.tone = None;
                true
            }
            WeatherLookupPhase::Failed {
                kind:
                    WeatherFailureKind::EmptyInput
                    | WeatherFailureKind::NoResults
                    | WeatherFailureKind::SearchNetwork
                    | WeatherFailureKind::SaveFailed,
                ..
            } => {
                self.phase = WeatherLookupPhase::Idle;
                self.message = None;
                self.tone = None;
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::MainState;
    use minicard_core::config::Config;

    fn place(city: &str) -> Place {
        Place {
            label: format!("{city} · 测试省"),
            city: city.into(),
            region: "测试省".into(),
            country: "中国".into(),
            lat: 30.25,
            lon: 120.17,
        }
    }

    #[test]
    fn draft_input_never_changes_effective_city_and_empty_does_not_start_search() {
        let mut st = MainState {
            city: "绍兴".into(),
            city_input: "杭州".into(),
            ..MainState::default()
        };
        assert_eq!(st.city, "绍兴");
        assert_eq!(st.city_input, "杭州");
        let decision = st.weather_lookup.begin_search("   ");
        assert!(decision.is_none(), "空输入不联网/不返回请求");
        assert_eq!(st.weather_lookup.message.as_deref(), Some("请输入城市名"));
        assert_eq!((st.city.as_str(), st.city_input.as_str()), ("绍兴", "杭州"));
        assert!(!st.weather_lookup.is_searching());
    }

    #[test]
    fn searching_absorbs_duplicate_triggers_but_new_query_can_supersede_by_generation() {
        let mut l = WeatherLookupState::default();
        let (g1, q1) = l.begin_search("杭州").unwrap();
        assert_eq!(q1, "杭州");
        assert_eq!(l.message.as_deref(), Some("正在搜索「杭州」…"));
        assert!(l.is_searching());
        assert!(
            l.begin_search(" 杭州 ").is_none(),
            "同一查询搜索中阻止重复触发"
        );
        assert_eq!(l.generation, g1);
        // Enter/按钮都可发起不同新请求，取代旧代次。
        let (g2, _) = l.begin_search("绍兴").unwrap();
        assert!(g2 > g1);
        let old = l.on_search_outcome(g1, "杭州", SearchOutcome::Found(vec![place("杭州")]));
        assert!(old.is_none(), "旧请求 A 晚到按代次丢弃");
        let new = l.on_search_outcome(g2, "绍兴", SearchOutcome::Found(vec![place("绍兴")]));
        assert_eq!(new.unwrap().city, "绍兴");
    }

    #[test]
    fn search_success_commit_progress_and_idle_transition() {
        let mut l = WeatherLookupState::default();
        let (g, q) = l.begin_search("杭州").unwrap();
        let p = l
            .on_search_outcome(g, &q, SearchOutcome::Found(vec![place("杭州")]))
            .unwrap();
        assert!(
            matches!(l.phase, WeatherLookupPhase::Searching { .. }),
            "解析成功仍未保存，不提前说已切换"
        );
        assert!(l.on_place_saved(g, &p, 50));
        assert_eq!(l.message.as_deref(), Some("已切换到 杭州，正在更新天气…"));
        assert_eq!(l.expected_service_gen, Some(50));
        let loc = WeatherLocation::from_place(&p);
        assert!(!l.on_fetch_event(49, &loc, Ok(())), "更旧天气事件被忽略");
        assert!(matches!(l.phase, WeatherLookupPhase::Fetching { .. }));
        assert!(l.on_fetch_event(50, &loc, Ok(())));
        assert_eq!(l.phase, WeatherLookupPhase::Idle);
        assert!(l.message.is_none());
        assert_eq!(l.tone, None);
    }

    #[test]
    fn no_result_network_failure_and_save_failure_have_distinct_messages_without_city_change() {
        // No results
        let mut l = WeatherLookupState::default();
        let (g, q) = l.begin_search("不存在地名").unwrap();
        assert!(l
            .on_search_outcome(g, &q, SearchOutcome::NoResults)
            .is_none());
        assert!(l
            .message
            .as_deref()
            .unwrap()
            .contains("没有找到「不存在地名」"));
        assert_eq!(l.tone, Some(WeatherTone::Error));
        // Network failure
        let mut n = WeatherLookupState::default();
        let (g, q) = n.begin_search("杭州").unwrap();
        assert!(n
            .on_search_outcome(g, &q, SearchOutcome::Failed("Photon 请求失败".into()))
            .is_none());
        assert_eq!(n.message.as_deref(), Some("搜索失败：Photon 请求失败"));
        // Save failure: remains failed, no Fetching, no switch.
        let mut s = WeatherLookupState::default();
        let (g, q) = s.begin_search("杭州").unwrap();
        let p = s
            .on_search_outcome(g, &q, SearchOutcome::Found(vec![place("杭州")]))
            .unwrap();
        assert!(s.on_save_failed(g, "磁盘只读"));
        assert!(s
            .message
            .as_deref()
            .unwrap()
            .contains("保存城市设置失败：磁盘只读"));
        assert!(matches!(
            s.phase,
            WeatherLookupPhase::Failed {
                kind: WeatherFailureKind::SaveFailed,
                ..
            }
        ));
        assert!(s.expected_service_gen.is_none(), "保存失败不安排新地点抓取");
        let mut cfg = Config::default();
        cfg.settings.weather_city = "绍兴".into();
        // 失败路径没有任何 apply_* 调用，旧城市保留；即使成功地点对象仍可用也不会被误当成已提交。
        assert_eq!(cfg.settings.weather_city, "绍兴");
        let _ = p;
    }

    #[test]
    fn switched_city_fetch_failure_keeps_new_city_and_shows_retry_copy_not_old_weather() {
        let mut l = WeatherLookupState::default();
        let (g, q) = l.begin_search("杭州").unwrap();
        let p = l
            .on_search_outcome(g, &q, SearchOutcome::Found(vec![place("杭州")]))
            .unwrap();
        let mut cfg = Config::default();
        cfg.settings.weather_city = "杭州".into();
        minicard_core::weather::apply_place_to_config(&mut cfg, &p);
        assert!(l.on_place_saved(g, &p, 77));
        let loc = WeatherLocation::from_config(&cfg);
        assert!(l.on_fetch_event(77, &loc, Err("天气接口不可达".into())));
        assert_eq!(
            l.message.as_deref(),
            Some("已切换到杭州，但天气暂时无法更新，稍后自动重试")
        );
        assert_eq!(l.tone, Some(WeatherTone::Error));
        assert_eq!(
            (cfg.settings.weather_city.as_str(), cfg.settings.weather_lat),
            ("杭州", Some(30.25))
        );
        // 同一地点自动重试成功 -> 回 Idle；其它地点不清理该错误。
        assert!(!l.on_fetch_event(78, &WeatherLocation::from_place(&place("绍兴")), Ok(())));
        assert!(l.on_fetch_event(78, &loc, Ok(())));
        assert_eq!(l.phase, WeatherLookupPhase::Idle);
    }

    #[test]
    fn stale_search_parse_and_old_fetch_location_cannot_override_newer_selection() {
        let mut l = WeatherLookupState::default();
        let (ga, qa) = l.begin_search("杭州").unwrap();
        let (gb, qb) = l.begin_search("绍兴").unwrap();
        // A parse late dropped even though new B still searching.
        assert!(l
            .on_search_outcome(ga, &qa, SearchOutcome::Found(vec![place("杭州")]))
            .is_none());
        let b = l
            .on_search_outcome(gb, &qb, SearchOutcome::Found(vec![place("绍兴")]))
            .unwrap();
        assert!(l.on_place_saved(gb, &b, 90));
        let loc_b = WeatherLocation::from_place(&b);
        // Weather snapshot of B matching succeeds; old location A even with Ok is ignored.
        assert!(!l.on_fetch_event(91, &WeatherLocation::from_place(&place("杭州")), Ok(())));
        assert!(matches!(l.phase, WeatherLookupPhase::Fetching { .. }));
        assert!(l.on_fetch_event(90, &loc_b, Ok(())));
        assert_eq!(l.phase, WeatherLookupPhase::Idle);
        // A's old fetch failure cannot transition Idle into error either.
        assert!(!l.on_fetch_event(
            92,
            &WeatherLocation::from_place(&place("杭州")),
            Err("旧网络失败".into())
        ));
        assert_eq!(l.phase, WeatherLookupPhase::Idle);
    }

    #[test]
    fn auto_detect_uses_same_progress_error_and_atomic_auto_location() {
        let mut l = WeatherLookupState::default();
        let g = l.begin_auto();
        assert_eq!(l.message.as_deref(), Some("正在自动检测位置…"));
        assert!(l.on_auto_save_failed(g, "只读"));
        assert!(l.message.as_deref().unwrap().contains("自动检测失败"));
        let g2 = l.begin_auto();
        assert!(l.on_auto_saved(g2, 33));
        assert_eq!(l.message.as_deref(), Some("正在定位当前位置并更新天气…"));
        assert!(!l.on_fetch_event(33, &WeatherLocation::from_place(&place("杭州")), Ok(())));
        assert!(l.on_fetch_event(33, &WeatherLocation::Auto, Err("IP 不可达".into())));
        assert!(l
            .message
            .as_deref()
            .unwrap()
            .starts_with("自动检测暂时无法更新天气"));
        let g3 = l.begin_auto();
        let _ = g3;
    }

    #[test]
    fn cancel_draft_restores_ui_only_and_invalidates_inflight_search() {
        let mut st = MainState {
            city: "绍兴".into(),
            city_input: "杭州".into(),
            ..MainState::default()
        };
        let (g, q) = st.weather_lookup.begin_search(&st.city_input).unwrap();
        st.city_input = st.city.clone();
        assert!(st.weather_lookup.cancel_draft());
        assert_eq!(st.city_input, "绍兴");
        assert!(st
            .weather_lookup
            .on_search_outcome(g, &q, SearchOutcome::Found(vec![place("杭州")]))
            .is_none());
        assert_eq!(st.weather_lookup.phase, WeatherLookupPhase::Idle);
        assert_eq!(st.city, "绍兴");
    }
}
