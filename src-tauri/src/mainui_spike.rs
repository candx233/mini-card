//! P0 S2 附加：验证 **Tauri(tao) 主线程** 能否托管我们自己的 Win32 + DComp 窗口。
//!
//! 只在 `MC_UI_SPIKE=1` 时启用；建一个 480×320 的 native 窗，`Gfx` 画一块浅底 + 文字，
//! 用 `SetTimer` 数 10 拍。若 10 拍都能在 Tauri 的消息循环里收到，说明「主窗放 Tauri
//! 进程内」这条架构可行。产物：`%TEMP%\minicard-tauri-spike.log`。
//!
//! 这是 P0 探针，不属于产品路径；默认不创建任何窗口。

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use minicard_draw::color::srgb8;
use minicard_draw::layout::TextSpec;
use minicard_draw::text::{draw_text, Mode, TextEngine};
use minicard_mainui::{Host, UiMsg};
use minicard_shell::gfx::Gfx;
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::ValidateRect;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::*;

static TICKS: AtomicU32 = AtomicU32::new(0);
static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

struct State {
    gfx: Gfx,
    te: TextEngine,
}

fn log(s: &str) {
    use std::io::Write;
    let p = std::env::temp_dir().join("minicard-tauri-spike.log");
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p)
    {
        let ms = T0.get_or_init(Instant::now).elapsed().as_secs_f64() * 1000.0;
        let _ = writeln!(f, "[{ms:>7.1}] {:?} {s}", std::thread::current().id());
    }
}

pub fn maybe_spawn(app: &tauri::AppHandle) {
    if std::env::var("MC_UI_SPIKE").is_err() {
        return;
    }
    log("setup 入口：准备在 Tauri 主线程建 native 窗");
    spawn_command_probe(app.clone());
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hinst = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(e) => {
                log(&format!("GetModuleHandleW 失败 {e:?}"));
                return;
            }
        };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: w!("MiniCardTauriUiSpike"),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            log("RegisterClassW 失败");
            return;
        }
        let dpi = GetDpiForWindow(HWND::default()).max(96) as f32;
        let w_px = (480.0 * dpi / 96.0).round() as i32;
        let h_px = (320.0 * dpi / 96.0).round() as i32;
        let hwnd = match CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_APPWINDOW,
            w!("MiniCardTauriUiSpike"),
            w!("MiniCard · Tauri 共存 spike"),
            WS_OVERLAPPEDWINDOW,
            320,
            260,
            w_px,
            h_px,
            None,
            None,
            Some(hinst.into()),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                log(&format!("CreateWindowExW 失败 {e:?}"));
                return;
            }
        };
        let dpi = GetDpiForWindow(hwnd).max(96) as f32;
        let mut cr = RECT::default();
        let _ = GetClientRect(hwnd, &mut cr);
        let (cw, ch) = (
            (cr.right - cr.left).max(1) as u32,
            (cr.bottom - cr.top).max(1) as u32,
        );
        let gfx = match Gfx::new_scaled(hwnd, cw, ch, dpi, 0.0, 2) {
            Ok(g) => g,
            Err(e) => {
                log(&format!("Gfx 创建失败 {e:?}"));
                return;
            }
        };
        let te = match TextEngine::from_system("Microsoft YaHei") {
            Ok(t) => t,
            Err(e) => {
                log(&format!("TextEngine 失败 {e:?}"));
                return;
            }
        };
        let st = Box::new(State { gfx, te });
        let ptr = Box::into_raw(st);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
        let _ = ShowWindow(hwnd, SW_SHOW);
        SetTimer(Some(hwnd), 1, 100, None);
        log(&format!(
            "窗口已建 client={cw}×{ch}，SetTimer 100ms；等 Tauri 循环派发"
        ));
    }
}

/// S6：命令桥。外壳实现 `minicard_mainui::Host`，**直接调 src-tauri 里的 plain fn**；
/// 异步命令走 `tauri::async_runtime`，结果用 channel 回到 `minicard_mainui::probe`。
/// 只有 `MC_UI_SPIKE=1` 的 debug 构建会跑。
fn spawn_command_probe(app: tauri::AppHandle) {
    std::thread::spawn(move || {
        struct TauriHost<'a> {
            app: &'a tauri::AppHandle,
        }
        impl Host for TauriHost<'_> {
            fn config_card_count(&self) -> usize {
                crate::get_config().cards.len()
            }
            fn app_version(&self) -> String {
                crate::app_version(self.app.clone())
            }
            fn main_state(&self) -> Option<minicard_mainui::MainState> {
                Some(minicard_mainui::MainState::from_config(&crate::get_config()))
            }
            fn save_state(&self, state: &minicard_mainui::MainState) -> Result<(), String> {
                let mut cfg = crate::get_config();
                state.apply_to_config(&mut cfg);
                cfg.save()
            }
            fn request_weather(&self, q: &str, tx: Sender<UiMsg>) {
                let q = q.to_string();
                tauri::async_runtime::spawn(async move {
                    let msg = match crate::weather_search(q).await {
                        Ok(v) => UiMsg::WeatherOk(v.len()),
                        Err(e) => UiMsg::WeatherErr(e),
                    };
                    let _ = tx.send(msg);
                });
            }
        }
        let host = TauriHost { app: &app };
        let s = minicard_mainui::probe(&host, Duration::from_secs(6));
        log(&format!("S6 命令桥：{s}"));
    });
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
    match msg {
        WM_TIMER => {
            if !ptr.is_null() {
                let n = TICKS.fetch_add(1, Ordering::Relaxed) + 1;
                let st = &*ptr;
                if let Err(e) = paint(st) {
                    log(&format!("paint ERR {e:?}"));
                }
                if n == 1 || n == 5 || n >= 10 {
                    log(&format!("WM_TIMER tick={n}（Tauri 循环派发成功）"));
                }
                if n >= 10 {
                    log("S2-Tauri PASS：10 拍全部在 tao 消息循环里收到");
                    let _ = DestroyWindow(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let _ = ValidateRect(Some(hwnd), None);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_DESTROY => {
            if !ptr.is_null() {
                let _ = Box::from_raw(ptr);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn paint(st: &State) -> windows::core::Result<()> {
    let g = &st.gfx;
    g.begin()?;
    g.set_color(srgb8(244, 245, 247))?;
    g.fill_round(
        windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
            left: 0.0,
            top: 0.0,
            right: g.w,
            bottom: g.h,
        },
        18.0,
    )?;
    let mut spec = TextSpec::new("Tauri 共存 S2：native 窗在 tao 循环里", 18.0, 26.0);
    spec.weight = 600;
    draw_text(
        g,
        &spec,
        24.0,
        26.0,
        g.w - 48.0,
        26.0,
        Mode::Clip,
        srgb8(28, 32, 39),
        &st.te,
    )?;
    let mut spec = TextSpec::new(
        &format!(
            "tick={} · 线程={:?} · 13.5px 雅黑白底",
            TICKS.load(Ordering::Relaxed),
            std::thread::current().id()
        ),
        13.5,
        20.0,
    );
    spec.weight = 400;
    draw_text(
        g,
        &spec,
        24.0,
        72.0,
        g.w - 48.0,
        20.0,
        Mode::Clip,
        srgb8(79, 88, 101),
        &st.te,
    )?;
    let mut spec = TextSpec::new("P0 S2 探针，不属于产品路径", 12.0, 18.0);
    spec.weight = 400;
    draw_text(
        g,
        &spec,
        24.0,
        100.0,
        g.w - 48.0,
        18.0,
        Mode::Clip,
        srgb8(100, 109, 121),
        &st.te,
    )?;
    g.end()
}
