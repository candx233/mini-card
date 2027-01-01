use super::*;

/// 「整卡一行灰字」的几何：沿用已删除的旧 WebView 版 `card.html` 的
/// `.card > .card-body > .empty { flex:1; display:grid; place-items:center; font-size:.78125rem }`。
///
/// 居中盒是**卡片自己的 padding box**（每张卡的 padding 写在 `.card-*` 里，这里按下表取），
/// 字号 = 0.78125rem = 0.78125 × 16k；k 与圆角同源（`border-radius:1rem` = 16k），
/// 所以直接从 `radius_of` 反推，不用再抄一遍各卡的 BASE。
#[derive(Clone, Copy, Debug)]
pub(super) struct StatusTok {
    pub(super) pad_lr: f32,
    pub(super) pad_tb: f32,
    pub(super) fs: f32,
    pub(super) line_h: f32,
    pub(super) radius: f32,
}

pub(super) fn status_tokens(kind: CardKind, w: f32, h: f32) -> StatusTok {
    let r = radius_of(kind, w, h); // = 1rem = 16k
    let (pad_lr, pad_tb) = match kind {
        // .card-perf { padding: .4375rem 1rem }
        CardKind::Performance => (1.0 * r, 0.4375 * r),
        // .card-disk { padding: .5rem .75rem }
        CardKind::Disks => (0.75 * r, 0.5 * r),
        // .card-net { padding: 0 .5rem }
        CardKind::NetRate => (0.5 * r, 0.0),
        // 其余卡的空态在各自模块里画；这里给 .card 的 0.875rem/1rem 兜底
        _ => (1.0 * r, 0.875 * r),
    };
    let fs = 0.78125 * r;
    StatusTok {
        pad_lr,
        pad_tb,
        fs,
        line_h: fs * 1.55, // body { line-height:1.55 }
        radius: r,
    }
}

/// 空态 / 异常态的整卡：玻璃 + 白纱 + 描边 + 正中一行灰字（文字只画一遍，无阴影）。
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_status(
    g: &Gfx,
    te: &TextEngine,
    pal: &Palette,
    t: &StatusTok,
    w: f32,
    h: f32,
    text: &str,
    glass: Option<(&ID2D1Bitmap1, D2D_RECT_F)>,
) -> Result<()> {
    unsafe {
        g.begin()?;
        g.push_clip()?;
        if let Some((bmp, rect)) = glass {
            g.d2d.DrawBitmap(
                bmp,
                Some(&rect),
                1.0,
                D2D1_INTERPOLATION_MODE_LINEAR,
                None,
                None,
            );
        }
        let full = D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: w,
            bottom: h,
        };
        if !g.liquid_frame_active() {
            // 经典路径：白/黑纱 + 1px 描边。液态帧激活时 `g.begin()` 已铺整块液态材质
            // （吸收/霜化/水线由 shader 产出），与 `paint_card_chrome` 同口径跳过 veil/描边，
            // 否则「等待数据…/数据异常」整卡状态会把液态底洗回灰白纱。
            set_color(g, pal.veil)?;
            fill_round(g, full, t.radius)?;
            set_color(
                g,
                if g.hover.is_some() {
                    pal.fg30
                } else {
                    pal.border
                },
            )?;
            stroke_round(
                g,
                D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: w - 0.5,
                    bottom: h - 0.5,
                },
                (t.radius - 0.5).max(0.0),
                1.0,
            )?;
        }

        let box_w = (w - 2.0 * t.pad_lr).max(0.0);
        let box_h = (h - 2.0 * t.pad_tb).max(0.0);
        let y = t.pad_tb + (box_h - t.line_h).max(0.0) / 2.0;
        // 统一文字入口 = v4 五段式栅格（空态/异常态也是卡片表面，不能留在旧 D2D 灰阶路径）。
        // 宽高/对齐沿用旧布局：盒宽 = 卡宽扣左右内边距，高 = 行高 + 8，居中。
        let spec = TextSpec {
            s: text.to_string(),
            size: t.fs,
            line_h: t.line_h,
            weight: 400,
            wrap: false,
            align: 2,
            tabular: false,
            spacing_em: 0.0,
        };
        draw_text(
            g,
            &spec,
            t.pad_lr,
            y,
            box_w,
            t.line_h + 8.0,
            TextMode::Clip,
            pal.muted,
            te,
        )?;

        g.pop_clip();
        g.end()?;
    }
    Ok(())
}
/// `MC_TEST_DRAW_ERR=1` 的验收开关：`run()` 读一次环境变量后置位，由 `draw_one` 消费一次。
/// 默认 false：正常路径只有一次 Relaxed 原子读，不改变任何行为。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub(super) static TEST_DRAW_ERR: AtomicBool = AtomicBool::new(false);

/// `D2DERR_WRONG_STATE`（0x88990001）：`BeginDraw` 没配 `EndDraw` 时最常报的一个。
/// `MC_TEST_DRAW_ERR` 注入也用它，日志里能一眼认出来是台架而不是真故障。
#[cfg(any(debug_assertions, feature = "dev-hooks"))]
pub(super) const D2DERR_WRONG_STATE: i32 = 0x8899_0001u32 as i32;

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_one(
    win: &mut CardWin,
    snap: &SharedSnap,
    wshared: &wx::SharedWeather,
    te: &TextEngine,
    pal: &Palette,
    health: DataHealth,
    now: Instant,
    t: (i32, u32, u32, u8, u8),
    date: &str,
    lunar_txt: &str,
) -> Result<bool> {
    let (y, mo, d, hh, mm) = t;
    // 磁盘卡换高度的那一拍没有 Gfx（旧的已拆、新的还没建好）：这一帧跳过
    let Some(gfx) = win.gfx.as_ref() else {
        return Ok(false);
    };
    // 验收钩子（`MC_TEST_DRAW_ERR=1`，见 `run()`）：让某一张卡这次绘制失败一次。
    // 先 `begin()` 再返回错误、故意不配 `EndDraw` —— 这正是真实 paint 中途报错留下的
    // 「上下文不能再画」的坏状态，用来验证单卡失败不带走进程、且该卡下一拍自己恢复。
    // 未设环境变量时这里只是一次 Relaxed 原子读，不改变任何行为。
    #[cfg(any(debug_assertions, feature = "dev-hooks"))]
    if TEST_DRAW_ERR.swap(false, Ordering::Relaxed) {
        gfx.begin()?;
        return Err(windows::core::Error::new(
            windows::core::HRESULT(D2DERR_WRONG_STATE),
            "MC_TEST_DRAW_ERR 注入的绘制错误（只失败一次）",
        ));
    }
    // 背板由合成器给（真背板 + GPU 模糊），内容层不再画壁纸切片
    let glass_pair: Option<(&ID2D1Bitmap1, D2D_RECT_F)> = None;
    // 性能 / 磁盘 / 网络：采样没到 → 「等待数据…」，3.5s 没新值 → 「数据异常」。
    // 旧 WebView 版（已删除）的浏览器口径是整卡替换（`card.html::computeState` + `.empty`），内容/进度条都不画。
    if let Some(txt) = health.text() {
        if matches!(
            win.kind,
            CardKind::Performance | CardKind::Disks | CardKind::NetRate
        ) {
            let tk = status_tokens(win.kind, win.w, win.h);
            paint_status(gfx, te, pal, &tk, win.w, win.h, txt, glass_pair)?;
            return Ok(false);
        }
    }
    let snap_r = snap.read().unwrap();
    let animating = match (&mut win.state, win.kind) {
        (State::Perf { show_gpu, tweens }, _) => {
            let mut rows = perf_rows(&snap_r, *show_gpu);
            // 条宽补间：时长沿用已删除的旧 WebView 版 `card.html::barMs`（采样间隔 ×0.95，钳 300..1500），
            // 短了就是「一秒跳一格」，用户看到的就是不连续
            let ms = (win.refresh.as_millis() as f32 * 0.95).clamp(300.0, 1500.0);
            for (i, row) in rows.iter_mut().enumerate() {
                let Some(target) = row.pct else { continue };
                if (tweens[i].to - target as f64).abs() > 0.01 {
                    let from = tweens[i].value(now);
                    tweens[i] = net::Tween::with_ms(from, target as f64, now, ms);
                }
                // 数字用目标值（文字本来就一秒一跳），条的宽度用补间值
                row.pct = Some(tweens[i].value(now).clamp(0.0, 100.0) as f32);
            }
            let animating = tweens.iter().any(|t| t.live(now));
            let tk = perf::Tokens::perf(win.w, win.h);
            perf::paint(gfx, te, pal, &tk, &rows, glass_pair, false)?;
            animating
        }
        (State::Disks { warn90 }, _) => {
            let list: Vec<disks::Disk> = snap_r
                .disks
                .iter()
                .take(5)
                .map(|d| disks::Disk {
                    name: d.name.chars().next().unwrap_or('?').to_string(),
                    used: d.used,
                    total: d.total,
                })
                .collect();
            let tk = disks::Tokens::disks(win.w, win.h, list.len());
            disks::paint(gfx, te, pal, &tk, &list, glass_pair, *warn90, false)?;
            false
        }
        (State::Clock(c), _) => {
            c.set(hh, mm, now);
            let tk = clock::Tokens::clock(win.w, win.h);
            clock::paint(gfx, te, pal, &tk, c, date, lunar_txt, now, glass_pair)?;
            !c.idle(now)
        }
        (State::Net(st), _) => {
            st.set(snap_r.net.tx, snap_r.net.rx, now);
            let tk = net::Tokens::net(win.w, win.h, 1.044, 0.282);
            net::paint(gfx, te, pal, &tk, st, now, glass_pair)?;
            st.animating(now)
        }
        (State::Pomo(p), _) => {
            p.tick(now);
            let tk = pomo::Tokens::pomo(win.w, win.h);
            pomo::paint(gfx, te, pal, &tk, p, now, glass_pair)?;
            // 只有「有效模式仍是运行中」才需要持续高帧率重绘；到点后 eff_mode 变 Done，
            // 若还按 mode==Run 返回 true，会永远每显示帧重画（实测空转 30% CPU）。
            p.eff_mode(now) == pomo::PomoMode::Run || p.animating(now)
        }
        (State::Todo(items), _) => {
            let tk = todo::Tokens::todo(win.w, win.h);
            todo::paint(gfx, te, pal, &tk, items, now, glass_pair)?;
            todo::animating(items, now)
        }
        (
            State::Notify {
                motion,
                show_body,
                per_app,
                clear_armed,
            },
            _,
        ) => {
            // Dock 面板弹入缩放/淡入走合成器视觉层锁步变换（帧循环
            // `sync_panel_pop`），内容恒满幅绘制、恒传 (1, 1)——绘制层再缩放
            // 只会和背板分层（修订六）。paint 的 pop 参数留给探针离线序列。
            let (pop_scale, pop_alpha) = (1.0, 1.0);
            // 服务每 500ms 轮询一次；卡片按自身 refresh 节拍读快照（默认 1s，够及时也不白烧）
            let ns = if notify_enabled() {
                Some(notify_service().snapshot())
            } else {
                None
            };
            let tk = notify_card::Tokens::notify(win.w, win.h);
            let icons = ns
                .as_ref()
                .map(|s| notify_icon_map(gfx, s))
                .unwrap_or_default();
            if clear_armed.is_some_and(|t| t.elapsed() >= Duration::from_secs(3)) {
                *clear_armed = None;
            }
            let opts = notify_card::Options {
                show_body: *show_body,
                per_app: *per_app,
                clear_armed: clear_armed.is_some(),
                // 通知面板不再压跟墨色相关的黑纱（修订八）：同一玻璃档必须是同一种材质，
                // 否则白字下面板永远比 dock/卡片暗一档。可读性交给统一背板曲线。
                scrim: 0.0,
                pop_scale,
                pop_alpha,
            };
            notify_card::paint(
                gfx,
                te,
                pal,
                &tk,
                ns.as_ref(),
                &icons,
                opts,
                motion,
                now,
                glass_pair,
            )?;
            // 到达/删除/hover/滚动/清除/状态淡入还在跑：按显示帧继续重绘
            motion.animating(now) || win.panel_anim.is_some()
        }
        (State::Weather { seen_at }, _) => {
            let ws = wshared.read().unwrap().clone();
            // 旧 WebView 版（已删除）的浏览器口径（`card.html::computeState`）：>35 分钟没新快照 = 整卡「数据异常」
            let now_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let stale = ws
                .as_ref()
                .map(|s| s.at > 0 && now_secs.saturating_sub(s.at) > 35 * 60)
                .unwrap_or(false);
            let (city, temp, code, air, aqi, hum, days) = match &ws {
                Some(s) => (
                    s.city.clone(),
                    Some(s.temp as f32),
                    wmo_u8(s.code),
                    Some(s.air.clone()),
                    // 2026-11-29 用户「空气质量换成空气良+数值」：-1 = 没取到，别画成 0
                    if s.aqi >= 0.0 { Some(s.aqi) } else { None },
                    Some(s.humidity as i32),
                    s.days
                        .iter()
                        .map(|d| weather::Day {
                            label: d.label.clone(),
                            hi: Some(d.hi as f32),
                            lo: Some(d.lo as f32),
                            code: wmo_u8(d.code),
                        })
                        .collect(),
                ),
                None => ("—".to_string(), None, 3, None, None, None, Vec::new()),
            };
            let wk = weather::Tokens::weather(win.w, win.h);
            let wv = weather::Weather {
                city,
                temp,
                code,
                days,
                air,
                aqi,
                humidity: hum,
                empty: ws.is_none(),
                error: stale,
            };
            weather::paint(gfx, te, pal, &wk, &wv, glass_pair)?;
            // 记下画的是哪一版（主循环拿它判断「天气刷新了 → 立刻重绘」）
            *seen_at = ws.as_ref().map(|s| s.at).unwrap_or(i64::MIN);
            false
        }
        (
            State::Music {
                cover,
                prev,
                flip_t0,
                flip_dir,
                flip_dir_run,
                #[cfg(any(debug_assertions, feature = "dev-hooks"))]
                demo_t0,
                plan,
                bad_cover,
            },
            _,
        ) => {
            let m = media::snapshot();
            let mw = match &m {
                Some(s) if s.present => music::Music {
                    title: s.title.clone(),
                    artist: s.artist.clone(),
                    playing: s.status == "playing",
                    position_ms: s.position_ms as u64,
                    duration_ms: s.duration_ms as u64,
                },
                _ => music::Music {
                    // 无会话 / present=false = 占位样张（字面词，不填样例数据）
                    title: "歌名".into(),
                    artist: "歌手".into(),
                    playing: false,
                    position_ms: 0,
                    duration_ms: 0,
                },
            };
            let mk = music::Tokens::music(win.w, win.h);
            // 封面：换曲 → 换图判定交给 `music::FlipPlan`（缩略图常比歌名晚到一拍，
            // 旧实现只在「同拍」才起翻 → 晚到的封面直接换图 = 用户所见「翻转没生效，直接换封面」）。
            if let Some(s) = m.as_ref().filter(|s| s.present) {
                let px = (win.h - 2.0 * mk.pad) * win.dpi / 96.0;
                let cover_r = mk.cover_r * win.dpi / 96.0;
                let shown = cover.as_ref().map(|(u, _)| u.as_str()).unwrap_or("");
                let step = plan.step(&format!("{}|{}", s.title, s.artist), &s.cover, shown, now);
                // 先处理「不动 / 放弃 / 清占位」，再把「要换的那张」交给统一的解码分支
                let to_show = match step {
                    music::FlipStep::Idle => None,
                    music::FlipStep::GaveUp => {
                        minicard_shell::mlog!(
                            "music cover: 换曲后 {}s 没等到新封面（沿用上一张）",
                            music::FLIP_WAIT.as_secs()
                        );
                        None
                    }
                    music::FlipStep::Clear => {
                        // 这歌确实没封面：别把上一首的图一直挂着（回落渐变 + 音符）
                        *cover = None;
                        *prev = None;
                        None
                    }
                    music::FlipStep::Show(url) => Some((url, false, Duration::ZERO)),
                    music::FlipStep::Flip { url, waited } => Some((url, true, waited)),
                };
                if let Some((url, flip, waited)) = to_show {
                    // 解码失败过的那张别每帧重试（一帧 60 次解码会把卡拖死）
                    if bad_cover.as_deref() != Some(url.as_str()) {
                        let side = px.round().max(1.0) as u32;
                        let made = minicard_draw::image::decode_data_url(&url).and_then(|img| {
                            let mut small = minicard_draw::image::resize_cover(&img, side, side);
                            minicard_draw::image::bake_round_alpha(&mut small, cover_r);
                            gfx.bitmap_from_bgra(&small.bgra, small.w, small.h)
                        });
                        match made {
                            Ok(b) => {
                                if flip && cover.is_some() {
                                    *prev = cover.take().map(|(_, b)| b);
                                    *flip_t0 = Some(now);
                                    *flip_dir_run = *flip_dir; // 用掉方向提示（下次翻默认下一首）
                                    *flip_dir = 1.0;
                                    minicard_shell::mlog!(
                                        "music flip start（dir {}，封面晚到 {}ms）",
                                        *flip_dir_run,
                                        waited.as_millis()
                                    );
                                }
                                *cover = Some((url, b));
                                *bad_cover = None;
                            }
                            Err(e) => {
                                minicard_shell::mlog!(
                                    "封面解码/上传失败: {e:?}（dataURL {} 字节）",
                                    url.len()
                                );
                                *bad_cover = Some(url);
                            }
                        }
                    }
                }
            } else {
                // 无会话/断流：清掉旧封面，回到渐变 + 音符占位
                *cover = None;
                *prev = None;
            }
            // 开发用：MC_FLIP_DEMO=1 时每 2s 自翻一次（没有真换曲也能验动画）
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if std::env::var_os("MC_FLIP_DEMO").is_some() && cover.is_some() {
                let due = demo_t0.map(|t| now >= t).unwrap_or(true);
                if due && flip_t0.is_none() {
                    *flip_t0 = Some(now);
                    *flip_dir_run = *flip_dir;
                    *flip_dir = 1.0;
                    *demo_t0 = Some(now + Duration::from_millis(2000));
                }
            }
            let flip = flip_t0.map(|t0| music::CoverFlip {
                age: (now - t0).as_secs_f32(),
                dir: *flip_dir_run,
                old: prev.as_ref().or(cover.as_ref().map(|(_, b)| b)),
                new: cover.as_ref().map(|(_, b)| b),
            });
            music::paint(
                gfx,
                te,
                pal,
                &mk,
                &mw,
                glass_pair,
                cover.as_ref().map(|(_, b)| b),
                flip.as_ref(),
            )?;
            let flipping = flip.as_ref().map(|f| !f.done()).unwrap_or(false);
            if !flipping {
                *flip_t0 = None;
                // 方向在起翻那一刻就用掉了（见上方 flip_dir_run），这里别再复位：
                // 否则新封面晚到时方向等不到翻开就被清掉
            }
            mw.playing || flipping || music::marquee_animating()
        }
        (State::Calendar(c, off, built_day), _) => {
            let (cy, cm) = month_with_offset(y, mo, *off);
            // 回到本月要跟着「今天」走；翻到别的月只在翻页时重建
            let today_day = if *off == 0 { d } else { 0 };
            if c.year != cy || c.month != cm || (*off == 0 && *built_day != d) {
                *c = calendar_for(y, mo, *off, d);
                *built_day = today_day;
            }
            // 台架钩子（默认关）：没有用户点击也能持续产生短动效，用来量「每显示帧」的节拍。
            // 每 N 毫秒调一次 flip + roll_header（真实点击时两者同时起跑；月份不变，只验动效）。
            #[cfg(any(debug_assertions, feature = "dev-hooks"))]
            if let Some(period) = cal_demo_period() {
                static NEXT: Mutex<Option<Instant>> = Mutex::new(None);
                let due = {
                    let mut g = NEXT.lock().unwrap();
                    let due = g.map(|t| now >= t).unwrap_or(true);
                    if due {
                        *g = Some(now + period);
                    }
                    due
                };
                if due {
                    let prev_title = c.title();
                    let prev_holiday = c.holiday.clone();
                    c.flip(1);
                    c.roll_header(prev_title, prev_holiday, 1);
                }
            }
            let ck = calendar::Tokens::cal(win.w, win.h);
            calendar::paint(gfx, te, pal, &ck, c, glass_pair)?;
            // 翻月/按压缩放还在跑：按显示帧节拍继续重绘，别等静置节拍
            c.animating(now)
        }
    };
    Ok(animating)
}
