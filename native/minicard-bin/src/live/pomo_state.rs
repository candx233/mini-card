use super::*;

/// 从 config 恢复番茄钟（0.1.3 持久化）：run 态按绝对结束时刻补偿；end 已过 = 「本轮完成」。
pub(super) fn pomo_from_state(st: Option<&config::PomoState>, now: Instant) -> pomo::Pomo {
    let mut p = pomo::Pomo::new();
    let Some(st) = st else { return p };
    p.dur = st.dur.clamp(5, 120);
    p.remain_ms = st.remain_ms.clamp(0.0, p.total_ms());
    match st.mode.as_str() {
        "run" => {
            p.mode = pomo::PomoMode::Run;
            let end_ms = st
                .end_unix_ms
                .unwrap_or_else(|| unix_now_ms() + p.remain_ms as i64);
            let left = end_ms.saturating_sub(unix_now_ms()).max(0);
            p.end_at = Some(now + Duration::from_millis(left as u64));
        }
        "paused" => p.mode = pomo::PomoMode::Paused,
        "done" => {
            p.mode = pomo::PomoMode::Done;
            p.remain_ms = 0.0;
            p.end_at = None;
        }
        _ => {
            p.mode = pomo::PomoMode::Set;
            p.remain_ms = p.total_ms();
            p.end_at = None;
        }
    }
    // 直接落成当前 mm:ss，避免重建后第一帧显示默认的 25:00
    p.shown = p.mmss(now);
    p
}

/// 把番茄钟写回 config（每次用户动作后调用；run 态存绝对结束时刻）。
pub(super) fn save_pomo(p: &pomo::Pomo) {
    let now = Instant::now();
    let mode = match p.mode {
        pomo::PomoMode::Set => "set",
        pomo::PomoMode::Run => "run",
        pomo::PomoMode::Paused => "paused",
        pomo::PomoMode::Done => "done",
    };
    let end_unix_ms = if matches!(p.mode, pomo::PomoMode::Run) {
        p.end_at
            .map(|e| unix_now_ms() + (e - now).as_millis() as i64)
    } else {
        None
    };
    let mut cfg = Config::load();
    cfg.pomodoro = Some(config::PomoState {
        mode: mode.to_owned(),
        dur: p.dur,
        remain_ms: p.remain(now),
        end_unix_ms,
    });
    if let Err(e) = cfg.save() {
        minicard_shell::mlog!("番茄钟状态落盘失败: {e}");
    }
}
