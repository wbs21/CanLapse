//! “如何定位窗口”纯文本提示窗（Win32 原生、可滚动、模态）。

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::Once;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, FrameRect, InvalidateRect,
    HBRUSH, PAINTSTRUCT,
};
use windows_sys::Win32::UI::Controls::{SetWindowTheme, ShowScrollBar};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetParent, GetWindowLongPtrW, GetWindowRect, LoadCursorW, PostMessageW, RegisterClassW,
    SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TranslateMessage, CREATESTRUCTW, GWLP_USERDATA, IDC_ARROW, MSG, SWP_NOZORDER, SW_SHOW,
    WM_CLOSE, WM_COMMAND, WM_CREATE, WM_CTLCOLORSTATIC, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN,
    WM_NCCREATE, WM_PAINT, WM_SIZE, WNDCLASSW, WS_CAPTION, WS_CHILD, WS_POPUP, WS_SYSMENU,
    WS_THICKFRAME, WS_VISIBLE,
};

use crate::lang;
use crate::logline;
use crate::win;

const CLASS: &str = "CanLapseHelpDialog";
const ID_EDIT: usize = 2001;
const ID_CLOSE: usize = 2002;
const WM_SETFONT_C: u32 = 0x0030;
const ES_MULTILINE: u32 = 0x0004;
const ES_READONLY: u32 = 0x0800;
const ES_AUTOVSCROLL: u32 = 0x0040;
const ES_NOHIDESEL: u32 = 0x0100;
const WS_VSCROLL: u32 = 0x0020;
const BS_DEFPUSHBUTTON: u32 = 0x0001;
const VK_ESCAPE: u16 = 0x1B;
const WM_SETICON: u32 = 0x0080;
const WM_MOUSEWHEEL: u32 = 0x020A;
const EM_LINESCROLL: u32 = 0x00B6;
const EDIT_SUBCLASS_ID: usize = 1;

static REG: Once = Once::new();

/// 随程序内置的纯文本说明（release 包同时附带同名 txt）。
const GUIDE_TEXT: &str = include_str!("../../docs/CanLapse窗口采集方法提升.txt");

struct State {
    owner: HWND,
    edit: HWND,
    close: HWND,
}

fn edit_area(w: i32, h: i32) -> RECT {
    let pad = super::scale::px(12);
    let btn_h = super::scale::px(28);
    let gap = super::scale::px(8);
    let edit_h = (h - pad * 2 - btn_h - gap).max(40);
    RECT {
        left: pad,
        top: pad,
        right: (w - pad).max(pad + 40),
        bottom: pad + edit_h,
    }
}

unsafe fn layout(hwnd: HWND, st: &State) {
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let pad = super::scale::px(12);
    let btn_w = super::scale::px(84);
    let btn_h = super::scale::px(28);
    let gap = super::scale::px(8);
    let w = (rc.right - rc.left).max(1);
    let h = (rc.bottom - rc.top).max(1);
    let er = edit_area(w, h);
    SetWindowPos(
        st.edit,
        null_mut(),
        er.left,
        er.top,
        (er.right - er.left).max(40),
        (er.bottom - er.top).max(40),
        SWP_NOZORDER,
    );
    SetWindowPos(
        st.close,
        null_mut(),
        (w - pad - btn_w).max(pad),
        er.bottom + gap,
        btn_w,
        btn_h,
        SWP_NOZORDER,
    );
    InvalidateRect(hwnd, null(), 1);
}

unsafe extern "system" fn edit_subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _refdata: usize,
) -> LRESULT {
    if msg == WM_MOUSEWHEEL {
        let delta = (((wparam >> 16) & 0xffff) as u16 as i16) as i32;
        // 精确触控板/高分辨率滚轮可能不足 120；按方向至少滚 3 行，不能算成 0。
        let steps = if delta.abs() >= 120 {
            delta / 120
        } else {
            delta.signum()
        };
        let lines = -steps * 3;
        SendMessageW(hwnd, EM_LINESCROLL, 0, lines as isize);
        return 0;
    }
    if msg == WM_KEYDOWN && wparam as u16 == VK_ESCAPE {
        forward_escape(hwnd);
        return 0;
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

/// 焦点在子控件（只读文本框或关闭按钮）上时，把 Esc 转成关闭父弹窗。
unsafe fn forward_escape(hwnd: HWND) {
    let parent = GetParent(hwnd);
    if !parent.is_null() {
        let _ = PostMessageW(parent, WM_CLOSE, 0, 0);
    }
}

unsafe extern "system" fn close_subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _refdata: usize,
) -> LRESULT {
    if msg == WM_KEYDOWN && wparam as u16 == VK_ESCAPE {
        forward_escape(hwnd);
        return 0;
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn help_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    win::guard(|| match msg {
        WM_NCCREATE => {
            let cs = lparam as *const CREATESTRUCTW;
            let ptr = (*cs).lpCreateParams as *mut State;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
            // 必须继续交给 DefWindowProc：窗口标题/图标等默认处理在这里完成，
            // 直接 return 1 会导致标题栏标题为空。
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CREATE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let edit_cls = win::wide("EDIT");
                let text = win::wide(GUIDE_TEXT);
                st.edit = CreateWindowExW(
                    0,
                    edit_cls.as_ptr(),
                    text.as_ptr(),
                    WS_CHILD
                        | WS_VISIBLE
                        | WS_VSCROLL
                        | ES_MULTILINE
                        | ES_READONLY
                        | ES_AUTOVSCROLL
                        | ES_NOHIDESEL,
                    0,
                    0,
                    10,
                    10,
                    hwnd,
                    ID_EDIT as _,
                    win::module_handle(),
                    null(),
                );
                let btn_cls = win::wide("BUTTON");
                let close_text = win::wide(lang::s(lang::K::CloseBtn));
                st.close = CreateWindowExW(
                    0,
                    btn_cls.as_ptr(),
                    close_text.as_ptr(),
                    WS_CHILD | WS_VISIBLE | BS_DEFPUSHBUTTON,
                    0,
                    0,
                    10,
                    10,
                    hwnd,
                    ID_CLOSE as _,
                    win::module_handle(),
                    null(),
                );
                let font = super::theme::font();
                for h in [st.edit, st.close] {
                    if !h.is_null() {
                        SendMessageW(h, WM_SETFONT_C, font as WPARAM, 1);
                    }
                }
                if !st.close.is_null() {
                    super::theme::decorate(st.close, super::theme::Role::Ghost);
                    SetWindowSubclass(st.close, Some(close_subclass), EDIT_SUBCLASS_ID + 1, 0);
                }
                if !st.edit.is_null() {
                    // 深色滚动条/无蓝色焦点边框（与主窗口的深色控件一致）。
                    let dark = win::wide("DarkMode_Explorer");
                    let _ = SetWindowTheme(st.edit, dark.as_ptr(), null());
                    SetWindowSubclass(st.edit, Some(edit_subclass), EDIT_SUBCLASS_ID, 0);
                    ShowScrollBar(st.edit, 1, 1); // SB_VERT
                }
                let _ = EnableWindow(st.owner, 0);
                layout(hwnd, st);
            }
            0
        }
        WM_SIZE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
            if !ptr.is_null() {
                layout(hwnd, &*ptr);
            }
            0
        }
        WM_CTLCOLORSTATIC => {
            let hdc = wparam as _;
            windows_sys::Win32::Graphics::Gdi::SetTextColor(hdc, super::theme::TEXT);
            windows_sys::Win32::Graphics::Gdi::SetBkColor(hdc, super::theme::BG);
            super::theme::bg_brush() as LRESULT
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut rc);
            let br: HBRUSH = super::theme::bg_brush();
            FillRect(hdc, &rc, br);
            // 文本区自绘深色边框（去掉系统白色 client edge）。
            let w = (rc.right - rc.left).max(1);
            let h = (rc.bottom - rc.top).max(1);
            let er = edit_area(w, h);
            let border = RECT {
                left: er.left - 1,
                top: er.top - 1,
                right: er.right + 1,
                bottom: er.bottom + 1,
            };
            let b = CreateSolidBrush(super::theme::BORDER);
            FrameRect(hdc, &border, b);
            DeleteObject(b as _);
            EndPaint(hwnd, &ps);
            0
        }
        WM_COMMAND => {
            if (wparam & 0xffff) == ID_CLOSE {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_KEYDOWN => {
            if wparam as u16 == VK_ESCAPE {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    })
}

unsafe fn ensure_class() {
    REG.call_once(|| {
        let c = win::wide(CLASS);
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(help_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: win::module_handle(),
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: super::theme::bg_brush(),
            lpszMenuName: null(),
            lpszClassName: c.as_ptr(),
        };
        RegisterClassW(&wc);
    });
}

/// 显示纯文本提示窗（模态，可滚动，Esc/关闭按钮退出）。
pub fn show(owner: HWND) {
    unsafe {
        ensure_class();
        let work = win::monitor_work_area(owner);
        let dpi = win::dpi_of(owner).max(96) as f64 / 96.0;
        let ow = ((640.0 * dpi) as i32)
            .min(work.right - work.left - 40)
            .max(360);
        let oh = ((640.0 * dpi) as i32)
            .min(work.bottom - work.top - 40)
            .max(360);
        let mut orc: RECT = std::mem::zeroed();
        GetWindowRect(owner, &mut orc);
        let x = ((orc.left + orc.right) / 2 - ow / 2).clamp(work.left, work.right - ow);
        let y = ((orc.top + orc.bottom) / 2 - oh / 2).clamp(work.top, work.bottom - oh);

        let state = Box::new(State {
            owner,
            edit: null_mut(),
            close: null_mut(),
        });
        let state_ptr = Box::into_raw(state);
        let c = win::wide(CLASS);
        let title = win::wide(lang::s(lang::K::HelpTitle));
        let hwnd = CreateWindowExW(
            0,
            c.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_VISIBLE,
            x,
            y,
            ow,
            oh,
            owner,
            null_mut(),
            win::module_handle(),
            state_ptr as *mut c_void,
        );
        if hwnd.is_null() {
            drop(Box::from_raw(state_ptr));
            return;
        }
        // 与主窗口一致的深色标题栏 + CanLapse 图标。
        super::theme::dark_window_frame(hwnd);
        let icon = super::app_icon();
        if !icon.is_null() {
            SendMessageW(hwnd, WM_SETICON, 1, icon as isize); // ICON_BIG
            SendMessageW(hwnd, WM_SETICON, 0, icon as isize); // ICON_SMALL
        }
        logline!("[help] 打开纯文本帮助弹窗 hwnd=0x{:X}", hwnd as isize);
        ShowWindow(hwnd, SW_SHOW);
        // WM_CREATE/WM_SIZE 时窗口可能还没拿到最终客户区，显示后再按最终尺寸布局一次。
        layout(hwnd, &*state_ptr);
        SetForegroundWindow(hwnd);
        let edit = (*state_ptr).edit;
        if !edit.is_null() {
            SetFocus(edit);
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if !win::is_window_alive(hwnd) {
                break;
            }
        }
        let owner = (*state_ptr).owner;
        drop(Box::from_raw(state_ptr));
        let _ = EnableWindow(owner, 1);
        SetForegroundWindow(owner);
    }
}
