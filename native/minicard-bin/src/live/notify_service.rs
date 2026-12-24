use super::*;

/// 通知卡服务（进程内单例）：第一次画通知卡时才启动，避免没这张卡时也轮询通知。
/// 0.1.3 D5 会在开关关闭时 `stop()` 并清空（届时改这里）。
pub(super) static NOTIFY_SERVICE: Mutex<Option<Arc<NotifyService>>> = Mutex::new(None);
/// 通知卡总开关（config.settings.notify_card）；关闭时停掉服务、卡面画「未启用」。
pub(super) static NOTIFY_ON: AtomicBool = AtomicBool::new(false);

pub(super) fn notify_enabled() -> bool {
    NOTIFY_ON.load(Ordering::Relaxed)
}

pub(super) fn set_notify_enabled(on: bool) {
    NOTIFY_ON.store(on, Ordering::Relaxed);
    if !on {
        if let Some(svc) = NOTIFY_SERVICE.lock().unwrap().take() {
            svc.stop();
            minicard_shell::mlog!("通知卡关闭：NotifyService 已停止");
        }
    }
}

pub(super) fn notify_service() -> Arc<NotifyService> {
    let mut slot = NOTIFY_SERVICE.lock().unwrap();
    if slot.is_none() {
        *slot = Some(NotifyService::spawn());
    }
    slot.as_ref().unwrap().clone()
}

/// 通知卡应用图标：CPU 侧缓存「AUMID → 96px 预乘图」，每帧只负责建 D2D 位图。
pub(super) static NOTIFY_ICON_IMGS: OnceLock<
    Mutex<HashMap<String, Option<minicard_draw::image::Image>>>,
> = OnceLock::new();

/// 当前快照里可见应用的真图标。取不到（或 shell 只给通用文件图标）→ 不放进 map，
/// 卡面自动回退首字母色块。
pub(crate) fn notify_icon_map(gfx: &Gfx, snap: &NotifySnapshot) -> HashMap<String, ID2D1Bitmap1> {
    let cache = NOTIFY_ICON_IMGS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut out = HashMap::new();
    for it in &snap.items {
        if it.aumid.trim().is_empty() || out.contains_key(&it.aumid) {
            continue;
        }
        let img = {
            let mut m = cache.lock().unwrap();
            if let Some(v) = m.get(&it.aumid) {
                v.clone()
            } else {
                let v = crate::icon::ensure_aumid(&it.aumid)
                    .and_then(|p| minicard_draw::image::decode_file(&p).ok())
                    .map(|img| minicard_draw::image::downscale(&img, 96));
                m.insert(it.aumid.clone(), v.clone());
                v
            }
        };
        if let Some(img) = img {
            if let Ok(bmp) = minicard_draw::image::bitmap(gfx, &img) {
                out.insert(it.aumid.clone(), bmp);
            }
        }
    }
    out
}

/// 是否真的需要读通知：总开关打开 +（config 里至少有一张启用的通知卡 **或** 通知已融合进 Dock）。
pub(super) fn notify_wanted(cfg: &Config) -> bool {
    cfg.settings.notify_card
        && (cfg
            .cards
            .iter()
            .any(|c| c.kind == CardKind::Notify && c.enabled)
            || dock_notify_integrated(cfg))
}

/// 通知是否由 Dock 承接（2026-11-26）：Dock 开着、走原生绘制、且 `dock.notify` 打开。
/// 此时不再单独建通知卡窗口，通知改由 Dock 端头铃铛 + 贴靠面板承载。
pub(super) fn dock_notify_integrated(cfg: &Config) -> bool {
    cfg.dock.enabled && cfg.dock.notify
}
