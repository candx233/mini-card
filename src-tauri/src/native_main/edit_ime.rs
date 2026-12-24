use minicard_mainui::edit::{self, EditSpec, EditStyle, EditTarget};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CreateCompatibleDC, CreateFontW, CreateRoundRectRgn, CreateSolidBrush,
    DeleteDC, DeleteObject, FillRect, GetTextMetricsW, SelectObject, SetBkColor, SetTextColor,
    SetWindowRgn, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    FF_DONTCARE, FW_NORMAL, HBRUSH, HDC, HFONT, OUT_DEFAULT_PRECIS, TEXTMETRICW,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{EM_SETMARGINS, EM_SETSEL};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::Ime::{
    ImmGetContext, ImmGetOpenStatus, ImmReleaseContext, ImmSetCandidateWindow,
    ImmSetCompositionWindow, CANDIDATEFORM, CFS_CANDIDATEPOS, CFS_POINT, COMPOSITIONFORM,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};

use super::*;

pub(super) struct EditCtx {
    pub(super) popup: HWND,
    pub(super) edit: HWND,
    pub(super) font: HFONT,
    pub(super) brush: HBRUSH,
    pub(super) target: EditTarget,
    pub(super) style: EditStyle,
    pub(super) dpi: f32,
    /// GDI 实际文本行盒高度（`tmHeight`，物理像素）。单行 EDIT 把选区和字形贴子窗顶边，
    /// 子窗按这个高度居中放进静态框，不能直接铺满外层 28px 宿主。
    pub(super) line_h_px: i32,
}

fn colorref((r, g, b): (u8, u8, u8)) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

/// GDI 字体高度（逻辑单位，负 = 字符框高度），与静态 D2D 的 14/20 正文字号同源。
pub(super) fn edit_font_height_px(style: &EditStyle, dpi: f32) -> i32 {
    -((style.font_size_dip * dpi.max(96.0) / 96.0).round() as i32).max(1)
}

/// 用真实 HFONT 读 GDI `tmHeight`（微软雅黑 -14@96DPI = 20px，正好是静态 14/20 的行盒）。
/// 不在代码里硬写 20：125%/150% 下字体逻辑高度与 DIP 行高取整不同，必须问实际字体。
fn edit_line_height_px(font: HFONT, style: &EditStyle, dpi: f32) -> i32 {
    let scale = dpi.max(96.0) / 96.0;
    let fallback = (style.line_height_dip * scale).round().max(1.0) as i32;
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.0.is_null() {
            return fallback;
        }
        let old = SelectObject(dc, font.into());
        let mut tm = TEXTMETRICW::default();
        let ok = GetTextMetricsW(dc, &mut tm).as_bool() && tm.tmHeight > 0;
        if !old.0.is_null() {
            let _ = SelectObject(dc, old);
        }
        let _ = DeleteDC(dc);
        if ok {
            tm.tmHeight
        } else {
            fallback
        }
    }
}

/// `EM_SETMARGINS` 的左右内边距打包（物理像素，低字左、高字右），与静态框 pad 同源。
pub(super) fn edit_margin_lparam(style: &EditStyle, dpi: f32) -> u32 {
    let p = (style.pad_x_dip * dpi.max(96.0) / 96.0)
        .round()
        .clamp(0.0, 1024.0) as u32;
    (p & 0xffff) | ((p & 0xffff) << 16)
}

fn edit_region_diameter(style: &EditStyle, dpi: f32) -> i32 {
    ((style.radius * 2.0 * dpi.max(96.0) / 96.0).round() as i32).max(1)
}

/// 主窗收到 `WM_ACTIVATE(WA_INACTIVE)` 时，是否该提交并关掉编辑框。
///
/// 打开浮窗会先把主窗降为 inactive，`lp` 是新的激活窗；它就是自己的
/// popup / edit（或 popup 的子窗）时必须留着 —— 否则输入框「点开即关」。
pub(super) fn should_close_edit_on_deactivate(next: HWND, popup: HWND, edit: HWND) -> bool {
    if next.0.is_null() {
        return true;
    }
    if next == popup || next == edit {
        return false;
    }
    unsafe { !IsChild(popup, next).as_bool() }
}

impl NativeMain {
    fn edit_spec_for(&self, target: EditTarget) -> Option<EditSpec> {
        let l = Layout::new(self.gfx.w, self.gfx.h);
        edit::spec_current(&l, &self.state, target, self.current_page_dy())
    }

    /// 打开原生 EDIT：只消费 `mainui` 的 [`EditSpec`]（当前页显示偏移、切页位移、
    /// 窗口宽高、DPI 全部已计入）。外观/内边距/字体基线也来自同一 `EditStyle`。
    pub(super) fn open_edit(&mut self, target: EditTarget, initial: &str) {
        if self.edit.is_some() {
            return;
        }
        let Some(spec) = self.edit_spec_for(target) else {
            return;
        };
        if !spec.visible {
            return;
        }
        let hwnd = HWND(HWND_MAIN.load(Ordering::Relaxed) as *mut core::ffi::c_void);
        self.field_text = initial.to_string();
        unsafe {
            let hinst: HINSTANCE = match GetModuleHandleW(None) {
                Ok(h) => h.into(),
                Err(_) => return,
            };
            let (cx, cy, w, h) = edit::popup_rect_px(spec.shown_rect, self.dpi);
            let mut tl = POINT { x: cx, y: cy };
            let _ = ClientToScreen(hwnd, &mut tl);
            let (x, y) = (tl.x + 1, tl.y + 1);
            let popup = match CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("MiniCardNativeMainEdit"),
                w!(""),
                WS_POPUP,
                x,
                y,
                w,
                h,
                Some(hwnd),
                None,
                Some(hinst),
                None,
            ) {
                Ok(p) => p,
                Err(e) => {
                    log(&format!("EDIT popup ERR {e:?}"));
                    return;
                }
            };
            let align_style = if spec.style.align_right {
                ES_RIGHT
            } else {
                ES_LEFT
            };
            let edit = match CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("EDIT"),
                w!(""),
                WS_CHILD
                    | WS_VISIBLE
                    | WINDOW_STYLE(ES_AUTOHSCROLL as u32)
                    | WINDOW_STYLE(align_style as u32),
                0,
                0,
                w,
                h,
                Some(popup),
                None,
                Some(hinst),
                None,
            ) {
                Ok(e) => e,
                Err(e) => {
                    log(&format!("EDIT child ERR {e:?}"));
                    let _ = DestroyWindow(popup);
                    return;
                }
            };
            let font = CreateFontW(
                edit_font_height_px(&spec.style, self.dpi),
                0,
                0,
                0,
                FW_NORMAL.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                DEFAULT_PITCH.0 as u32 | FF_DONTCARE.0 as u32,
                w!("Microsoft YaHei"),
            );
            let brush = CreateSolidBrush(colorref(spec.style.background));
            let line_h_px = edit_line_height_px(font, &spec.style, self.dpi);
            let (ex, ey, ew, eh) = edit::edit_text_rect_px(w, h, line_h_px);
            // 子窗只占真实文本行盒并在宿主内垂直居中：GDI 单行 EDIT 不会自行居中，
            // 铺满宿主会让选区/光标/IME 内容整体上飘（96 DPI 实测上偏 4px）。
            let _ = SetWindowPos(edit, None, ex, ey, ew, eh, SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = SendMessageW(
                edit,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            if !initial.is_empty() {
                let wide: Vec<u16> = initial.encode_utf16().chain(std::iter::once(0)).collect();
                let _ = SetWindowTextW(edit, PCWSTR(wide.as_ptr()));
            }
            let _ = SendMessageW(
                edit,
                EM_SETMARGINS,
                Some(WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize)),
                Some(LPARAM(edit_margin_lparam(&spec.style, self.dpi) as isize)),
            );
            let _ = SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            let _ = SetWindowLongPtrW(popup, GWLP_USERDATA, self as *mut NativeMain as isize);
            let _ = SetWindowSubclass(
                edit,
                Some(edit_subclass),
                1,
                self as *mut NativeMain as usize,
            );
            let _ = SetWindowRgn(
                popup,
                Some(CreateRoundRectRgn(
                    0,
                    0,
                    w + 1,
                    h + 1,
                    edit_region_diameter(&spec.style, self.dpi),
                    edit_region_diameter(&spec.style, self.dpi),
                )),
                true,
            );
            self.edit = Some(EditCtx {
                popup,
                edit,
                font,
                brush,
                target,
                style: spec.style,
                dpi: self.dpi,
                line_h_px,
            });
            self.state.edit_target = Some(target);
            let _ = ShowWindow(popup, SW_SHOW);
            let _ = SetForegroundWindow(popup);
            let _ = SetFocus(Some(edit));
            Self::position_ime(edit);
            let ime = ImmGetContext(edit);
            let ime_open = ImmGetOpenStatus(ime).as_bool();
            let _ = ImmReleaseContext(edit, ime);
            log(&format!(
                "EDIT open target={target:?} popup={popup:?} edit={edit:?} rect=({x},{y},{w},{h}) ime_open={ime_open}"
            ));
        }
        let _ = self.paint();
    }

    /// IME 组合窗/候选窗贴住编辑框里的光标（增补 18）。
    ///
    /// Win11 微软拼音主路径是 TSF，但真 EDIT 控件仍会读 IMM 兼容位置；只用默认位置时
    /// 候选框会飘到屏幕/窗口左上角。坐标都是 edit 客户区物理像素（与 GetCaretPos 同口径）。
    fn position_ime(edit: HWND) {
        unsafe {
            let mut pt = POINT::default();
            if GetCaretPos(&mut pt).is_err() {
                pt = POINT { x: 2, y: 2 };
            }
            let dpi = GetDpiForWindow(edit).max(96) as f32;
            let line_h = (15.0 * dpi / 96.0).round() as i32;
            let ime = ImmGetContext(edit);
            if !ime.is_invalid() {
                let comp = COMPOSITIONFORM {
                    dwStyle: CFS_POINT,
                    ptCurrentPos: pt,
                    rcArea: RECT::default(),
                };
                let _ = ImmSetCompositionWindow(ime, &comp);
                let cand = CANDIDATEFORM {
                    dwIndex: 0,
                    dwStyle: CFS_CANDIDATEPOS,
                    ptCurrentPos: POINT {
                        x: pt.x,
                        y: pt.y + line_h,
                    },
                    rcArea: RECT::default(),
                };
                let _ = ImmSetCandidateWindow(ime, &cand);
                let _ = ImmReleaseContext(edit, ime);
            }
        }
    }

    pub(super) fn close_edit(&mut self, commit: bool) {
        let Some(e) = self.edit.take() else { return };
        self.state.edit_target = None;
        let edit_alive = unsafe { IsWindow(Some(e.edit)).as_bool() };
        if edit_alive {
            let n = unsafe { GetWindowTextLengthW(e.edit) };
            let mut buf = vec![0u16; n as usize + 1];
            unsafe {
                let _ = GetWindowTextW(e.edit, &mut buf);
            }
            let text = String::from_utf16_lossy(&buf[..n as usize]);
            if e.target == EditTarget::City {
                // 草稿只活在输入状态里：失焦/提交保留草稿，绝不直接改有效城市或触发刷新。
                if commit {
                    self.state.city_input = text;
                } else {
                    self.cancel_city_draft();
                }
            } else if commit && self.state.selected_controls_enabled() {
                match e.target {
                    EditTarget::DeskX => {
                        if let Ok(v) = text.trim().parse::<i32>() {
                            self.state.x = v;
                        }
                    }
                    EditTarget::DeskY => {
                        if let Ok(v) = text.trim().parse::<i32>() {
                            self.state.y = v;
                        }
                    }
                    EditTarget::DeskGap => {
                        if let Ok(v) = text.trim().parse::<i32>() {
                            self.state.gap = v.clamp(0, 100);
                        }
                    }
                    EditTarget::City => {}
                }
                self.save_state();
            }
        }
        unsafe {
            if IsWindow(Some(e.popup)).as_bool() {
                let _ = DestroyWindow(e.popup);
            }
            let _ = DeleteObject(e.font.into());
            let _ = DeleteObject(e.brush.into());
        }
        let _ = self.paint();
    }

    /// 每帧/移动/改宽/DPI 改变时按最新 [`EditSpec`] 同步原生浮窗。样式（14/20、
    /// 左右内边距、浅灰底、圆角、右对齐）与静态框同源；滚出正文视口则提交关闭。
    pub(super) fn reposition_edit(&mut self) {
        let Some((target, style, dpi)) = self.edit.as_ref().map(|e| (e.target, e.style, e.dpi))
        else {
            return;
        };
        let Some(spec) = self.edit_spec_for(target) else {
            self.close_edit(true);
            return;
        };
        if !spec.visible {
            self.close_edit(true);
            return;
        }
        let hwnd = HWND(HWND_MAIN.load(Ordering::Relaxed) as *mut core::ffi::c_void);
        unsafe {
            if IsIconic(hwnd).as_bool() {
                return;
            }
            let need_restyle = dpi != self.dpi || style != spec.style;
            if need_restyle {
                if let Some(e) = self.edit.as_mut() {
                    let new_font = CreateFontW(
                        edit_font_height_px(&spec.style, self.dpi),
                        0,
                        0,
                        0,
                        FW_NORMAL.0 as i32,
                        0,
                        0,
                        0,
                        DEFAULT_CHARSET,
                        OUT_DEFAULT_PRECIS,
                        CLIP_DEFAULT_PRECIS,
                        CLEARTYPE_QUALITY,
                        DEFAULT_PITCH.0 as u32 | FF_DONTCARE.0 as u32,
                        w!("Microsoft YaHei"),
                    );
                    let new_brush = CreateSolidBrush(colorref(spec.style.background));
                    if !new_font.0.is_null() {
                        let _ = SendMessageW(
                            e.edit,
                            WM_SETFONT,
                            Some(WPARAM(new_font.0 as usize)),
                            Some(LPARAM(1)),
                        );
                        let _ = DeleteObject(e.font.into());
                        e.font = new_font;
                    }
                    if !new_brush.0.is_null() {
                        let _ = DeleteObject(e.brush.into());
                        e.brush = new_brush;
                    }
                    let _ = SendMessageW(
                        e.edit,
                        EM_SETMARGINS,
                        Some(WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize)),
                        Some(LPARAM(edit_margin_lparam(&spec.style, self.dpi) as isize)),
                    );
                    e.line_h_px = edit_line_height_px(e.font, &spec.style, self.dpi);
                    e.style = spec.style;
                    e.dpi = self.dpi;
                }
            }
            let (cx, cy, w, h) = edit::popup_rect_px(spec.shown_rect, self.dpi);
            let mut tl = POINT { x: cx, y: cy };
            let _ = ClientToScreen(hwnd, &mut tl);
            if let Some(e) = self.edit.as_mut() {
                let _ = SetWindowPos(
                    e.popup,
                    None,
                    tl.x + 1,
                    tl.y + 1,
                    w,
                    h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                let (ex, ey, ew, eh) = edit::edit_text_rect_px(w, h, e.line_h_px);
                let _ = SetWindowPos(e.edit, None, ex, ey, ew, eh, SWP_NOZORDER | SWP_NOACTIVATE);
                let dia = edit_region_diameter(&e.style, e.dpi);
                let _ = SetWindowRgn(
                    e.popup,
                    Some(CreateRoundRectRgn(0, 0, w + 1, h + 1, dia, dia)),
                    true,
                );
                // 主窗移动/DPI 改变后编辑框跟着挪：浮动 popup 是独立顶层窗，必须重投 IME 位置。
                Self::position_ime(e.edit);
            }
        }
    }
}

/// FFI 边界守卫：所有 `extern "system"` 回调都把 panic 拦在函数体内（增补 16）。
pub(super) unsafe extern "system" fn edit_popup_wndproc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        edit_popup_wndproc_inner(hwnd, msg, wp, lp)
    })) {
        Ok(r) => r,
        Err(_) => {
            log(&format!(
                "EDIT 浮窗 WndProc panic 已拦截（msg=0x{msg:04x}）"
            ));
            LRESULT(0)
        }
    }
}

unsafe fn edit_popup_wndproc_inner(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    crate::ffi_test::hit("native.edit_popup");
    let p = ptr(hwnd);
    if !p.is_null() {
        if msg == WM_LBUTTONDOWN {
            // 子 EDIT 只占居中的文本行盒；点在上下留白/圆角底上仍把焦点交还输入框。
            if let Some(e) = (*p).edit.as_ref() {
                let _ = SetFocus(Some(e.edit));
                return LRESULT(0);
            }
        } else if msg == WM_CTLCOLOREDIT || msg == WM_CTLCOLORSTATIC {
            if let Some(e) = (*p).edit.as_ref() {
                let hdc = HDC(wp.0 as *mut core::ffi::c_void);
                SetTextColor(hdc, colorref(e.style.text));
                SetBkColor(hdc, colorref(e.style.background));
                return LRESULT(e.brush.0 as isize);
            }
        } else if msg == WM_ERASEBKGND {
            if let Some(e) = (*p).edit.as_ref() {
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let hdc = HDC(wp.0 as *mut core::ffi::c_void);
                let _ = FillRect(hdc, &rc, e.brush);
                return LRESULT(1);
            }
        }
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

pub(super) unsafe extern "system" fn edit_subclass(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        edit_subclass_inner(hwnd, msg, wp, lp, id, data)
    })) {
        Ok(r) => r,
        Err(_) => {
            log(&format!("EDIT 子类化回调 panic 已拦截（msg=0x{msg:04x}）"));
            LRESULT(0)
        }
    }
}

unsafe fn edit_subclass_inner(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    crate::ffi_test::hit("native.edit_subclass");
    if msg == WM_KEYDOWN {
        let vk = wp.0 as u32;
        if vk == VK_ESCAPE.0 as u32 || vk == VK_RETURN.0 as u32 {
            if let Ok(parent) = GetParent(hwnd) {
                if let Ok(main) = GetParent(parent) {
                    // 0=取消（恢复实际城市/放弃草稿），1=失焦式提交（只保留草稿），
                    // 2=Enter 提交并按目标触发（城市输入即发起同一个搜索）。
                    let commit = if vk == VK_ESCAPE.0 as u32 { 0 } else { 2 };
                    let _ = PostMessageW(Some(main), WM_APP_CLOSE_EDIT, WPARAM(0), LPARAM(commit));
                }
            }
            return LRESULT(0);
        }
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}
