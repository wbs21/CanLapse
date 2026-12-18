//! 窗口录制区域选择浮层。
//!
//! 用户选中窗口后，在主窗口恢复之前显示一个置顶的“截图 + 可拖动选框”浮层：
//! 自动给出一个建议区域（通常是画布），用户可以拖动内部移动、拖动边角缩放，
//! 点【确定】/回车返回，点【取消】/Esc 放弃。返回坐标是目标窗口客户区坐标。

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::Once;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    GetStockObject, InvalidateRect, Rectangle, SelectObject, SetBkMode, SetTextColor,
    StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ, NULL_BRUSH,
    PAINTSTRUCT, PS_SOLID, RGBQUAD, SRCCOPY,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE, VK_RETURN,
};
// SetFocus/SetCapture/ReleaseCapture 都在 KeyboardAndMouse 下。
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, LoadCursorW, PostMessageW, RegisterClassW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, CREATESTRUCTW, GWLP_USERDATA,
    HWND_TOPMOST, IDC_ARROW, MSG, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_SHOW, WM_CLOSE, WM_DESTROY,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE, WM_PAINT,
    WNDCLASSW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::frame::Frame;
use crate::lang;
use crate::logline;
use crate::navigator::CanvasRect;
use crate::win::{self, WindowInfo};

const CLASS: &str = "CanLapseRegionOverlay";
const BG: u32 = 0x0018_181a; // BGR: #1a1818 近似
const PANEL: u32 = 0x0026_2523;
const TEXT: u32 = 0x00e8_e8e8;
const MUTED: u32 = 0x009a_9a9a;
const GREEN: u32 = 0x0050_dc6e;

static REG: Once = Once::new();

fn rgb(r: u8, g: u8, b: u8) -> u32 {
    r as u32 | ((g as u32) << 8) | ((b as u32) << 16)
}

fn clamp(v: i32, lo: i32, hi: i32) -> i32 {
    if hi < lo {
        lo
    } else {
        v.clamp(lo, hi)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Drag {
    Move { off_x: i32, off_y: i32 },
    Resize { flags: u8 },
    New { ax: i32, ay: i32 },
}

const EDGE_L: u8 = 1;
const EDGE_R: u8 = 2;
const EDGE_T: u8 = 4;
const EDGE_B: u8 = 8;

struct Buttons {
    auto: RECT,
    all: RECT,
    cancel: RECT,
    ok: RECT,
}

struct State {
    // 原图尺寸（可能是按比例缩放过的预览）
    frame_w: i32,
    frame_h: i32,
    // 目标窗口客户区尺寸
    target_w: i32,
    target_h: i32,
    // 当前选区：原图坐标
    sel: CanvasRect,
    auto_sel: CanvasRect,
    // 浮层布局
    top_bar: i32,
    bottom_bar: i32,
    img_rect: RECT,
    buttons: Buttons,
    // 已缩放并变暗的显示图（绘制用）
    display: Frame,
    dim: Frame,
    drag: Option<Drag>,
    result: Option<CanvasRect>,
}

fn full_rect(frame: &Frame) -> CanvasRect {
    CanvasRect {
        x: 0,
        y: 0,
        width: frame.width.max(1),
        height: frame.height.max(1),
    }
}

/// 自动建议一个录制区域：复用导航器那套“边缘背景色 + 最大连续行列”检测；
/// 检测失败/过小时退回整个客户区，让用户手动调。
fn auto_region(frame: &Frame) -> CanvasRect {
    let full = full_rect(frame);
    match crate::navigator::detect_canvas_rect(frame) {
        Ok(rect) => rect,
        Err(e) => {
            logline!("[region] 自动识别失败，默认整个窗口：{e}");
            full
        }
    }
}

fn dim_frame(src: &Frame) -> Frame {
    let mut out = src.clone();
    for px in out.bgra.chunks_exact_mut(4) {
        px[0] = (px[0] as u32 * 45 / 100) as u8;
        px[1] = (px[1] as u32 * 45 / 100) as u8;
        px[2] = (px[2] as u32 * 45 / 100) as u8;
        px[3] = 255;
    }
    out
}

fn rect_w(r: &RECT) -> i32 {
    (r.right - r.left).max(0)
}

fn rect_h(r: &RECT) -> i32 {
    (r.bottom - r.top).max(0)
}

fn contains(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// 原图坐标选区 -> 目标窗口客户区坐标。
fn to_target_rect(sel: CanvasRect, frame_w: i32, frame_h: i32, tw: i32, th: i32) -> CanvasRect {
    let sx = tw as f64 / frame_w.max(1) as f64;
    let sy = th as f64 / frame_h.max(1) as f64;
    let x = (sel.x as f64 * sx).round() as i32;
    let y = (sel.y as f64 * sy).round() as i32;
    let w = (sel.width as f64 * sx).round() as i32;
    let h = (sel.height as f64 * sy).round() as i32;
    let x = clamp(x, 0, tw.saturating_sub(1));
    let y = clamp(y, 0, th.saturating_sub(1));
    let w = w.clamp(1, tw - x);
    let h = h.clamp(1, th - y);
    CanvasRect {
        x,
        y,
        width: w,
        height: h,
    }
}

impl State {
    fn sel_display(&self) -> RECT {
        let sx = rect_w(&self.img_rect) as f64 / self.frame_w.max(1) as f64;
        let sy = rect_h(&self.img_rect) as f64 / self.frame_h.max(1) as f64;
        let x = self.img_rect.left + (self.sel.x as f64 * sx).round() as i32;
        let y = self.img_rect.top + (self.sel.y as f64 * sy).round() as i32;
        let w = ((self.sel.width as f64 * sx).round() as i32).max(1);
        let h = ((self.sel.height as f64 * sy).round() as i32).max(1);
        RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        }
    }

    fn display_to_frame(&self, x: i32, y: i32) -> (i32, i32) {
        let sx = self.frame_w.max(1) as f64 / rect_w(&self.img_rect).max(1) as f64;
        let sy = self.frame_h.max(1) as f64 / rect_h(&self.img_rect).max(1) as f64;
        (
            ((x - self.img_rect.left) as f64 * sx).round() as i32,
            ((y - self.img_rect.top) as f64 * sy).round() as i32,
        )
    }

    fn set_sel(&mut self, mut r: CanvasRect) {
        r.x = clamp(r.x, 0, self.frame_w.saturating_sub(1));
        r.y = clamp(r.y, 0, self.frame_h.saturating_sub(1));
        r.width = r.width.clamp(1, self.frame_w - r.x);
        r.height = r.height.clamp(1, self.frame_h - r.y);
        self.sel = r;
    }

    /// 鼠标在选区边/角上时返回要调整的边标志。
    fn edge_flags(&self, x: i32, y: i32) -> u8 {
        let d = self.sel_display();
        let r = 8;
        let mut flags = 0;
        if (x - d.left).abs() <= r && y >= d.top - r && y <= d.bottom + r {
            flags |= EDGE_L;
        }
        if (x - d.right).abs() <= r && y >= d.top - r && y <= d.bottom + r {
            flags |= EDGE_R;
        }
        if (y - d.top).abs() <= r && x >= d.left - r && x <= d.right + r {
            flags |= EDGE_T;
        }
        if (y - d.bottom).abs() <= r && x >= d.left - r && x <= d.right + r {
            flags |= EDGE_B;
        }
        flags
    }

    fn apply_drag(&mut self, x: i32, y: i32) {
        let Some(drag) = self.drag else { return };
        let (fx, fy) = self.display_to_frame(x, y);
        match drag {
            Drag::Move { off_x, off_y } => {
                let mut r = self.sel;
                r.x = fx - off_x;
                r.y = fy - off_y;
                self.set_sel(r);
            }
            Drag::Resize { flags } => {
                let mut r = self.sel;
                if flags & EDGE_L != 0 {
                    let right = r.x + r.width;
                    r.x = clamp(fx, 0, right - 1);
                    r.width = right - r.x;
                }
                if flags & EDGE_R != 0 {
                    r.width = clamp(fx - r.x, 1, self.frame_w - r.x);
                }
                if flags & EDGE_T != 0 {
                    let bottom = r.y + r.height;
                    r.y = clamp(fy, 0, bottom - 1);
                    r.height = bottom - r.y;
                }
                if flags & EDGE_B != 0 {
                    r.height = clamp(fy - r.y, 1, self.frame_h - r.y);
                }
                self.set_sel(r);
            }
            Drag::New { ax, ay } => {
                let x0 = clamp(ax.min(fx), 0, self.frame_w - 1);
                let y0 = clamp(ay.min(fy), 0, self.frame_h - 1);
                let x1 = clamp(ax.max(fx), 1, self.frame_w);
                let y1 = clamp(ay.max(fy), 1, self.frame_h);
                self.set_sel(CanvasRect {
                    x: x0,
                    y: y0,
                    width: (x1 - x0).max(1),
                    height: (y1 - y0).max(1),
                });
            }
        }
    }

    unsafe fn action(&mut self, hwnd: HWND, x: i32, y: i32) -> bool {
        if contains(&self.buttons.ok, x, y) {
            self.result = Some(to_target_rect(
                self.sel,
                self.frame_w,
                self.frame_h,
                self.target_w,
                self.target_h,
            ));
            let _ = PostMessageW(hwnd, WM_CLOSE, 0, 0);
            return true;
        }
        if contains(&self.buttons.cancel, x, y) {
            self.result = None;
            let _ = PostMessageW(hwnd, WM_CLOSE, 0, 0);
            return true;
        }
        if contains(&self.buttons.auto, x, y) {
            self.sel = self.auto_sel;
            InvalidateRect(hwnd, null(), 0);
            return true;
        }
        if contains(&self.buttons.all, x, y) {
            self.sel = CanvasRect {
                x: 0,
                y: 0,
                width: self.frame_w,
                height: self.frame_h,
            };
            InvalidateRect(hwnd, null(), 0);
            return true;
        }
        false
    }
}

unsafe fn draw_frame(hdc: HGDIOBJ, frame: &Frame, dst: RECT) {
    let w = rect_w(&dst).max(1);
    let h = rect_h(&dst).max(1);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: frame.width,
            biHeight: -frame.height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [RGBQUAD {
            rgbBlue: 0,
            rgbGreen: 0,
            rgbRed: 0,
            rgbReserved: 0,
        }],
    };
    StretchDIBits(
        hdc as _,
        dst.left,
        dst.top,
        w,
        h,
        0,
        0,
        frame.width,
        frame.height,
        frame.bgra.as_ptr() as *const _,
        &bmi,
        DIB_RGB_COLORS,
        SRCCOPY,
    );
}

unsafe fn paint(hwnd: HWND, st: &State) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let w = rect_w(&rc);
    let h = rect_h(&rc);

    // 背景
    let bg = CreateSolidBrush(BG);
    FillRect(hdc, &rc, bg);
    DeleteObject(bg as _);

    // 顶部提示条
    let top = RECT {
        left: 0,
        top: 0,
        right: w,
        bottom: st.top_bar,
    };
    let panel = CreateSolidBrush(PANEL);
    FillRect(hdc, &top, panel);
    DeleteObject(panel as _);

    let old = SelectObject(hdc, super::theme::font());
    SetBkMode(hdc, 1); // TRANSPARENT
    SetTextColor(hdc, TEXT);
    let title = win::wide(lang::s(lang::K::RegionHint));
    let mut tr = RECT {
        left: 12,
        top: 0,
        right: w - 12,
        bottom: st.top_bar,
    };
    DrawTextW(hdc, title.as_ptr(), -1, &mut tr, 0x0000_0004 | 0x0000_0020); // VCENTER | SINGLELINE

    // 选区尺寸（显示为最终目标窗口像素尺寸）
    let sel_px = to_target_rect(st.sel, st.frame_w, st.frame_h, st.target_w, st.target_h);
    let size_text = lang::f(lang::K::RegionSize, &[&sel_px.width, &sel_px.height]);
    let size_w = win::wide(&size_text);
    SetTextColor(hdc, MUTED);
    let mut sr = RECT {
        left: 12,
        top: 0,
        right: w - 12,
        bottom: st.top_bar,
    };
    DrawTextW(
        hdc,
        size_w.as_ptr(),
        -1,
        &mut sr,
        0x0000_0002 | 0x0000_0004 | 0x0000_0020, // RIGHT | VCENTER | SINGLELINE
    );

    // 图像：先画变暗的全图，再把选区对应的原图亮区盖回去
    draw_frame(hdc as _, &st.dim, st.img_rect);
    let sd = st.sel_display();
    // display 的尺寸就是 img_rect 的尺寸，所以源坐标直接用显示坐标即可。
    let src_x = clamp(
        sd.left - st.img_rect.left,
        0,
        st.display.width.saturating_sub(1),
    );
    let src_y = clamp(
        sd.top - st.img_rect.top,
        0,
        st.display.height.saturating_sub(1),
    );
    let src_w = clamp(rect_w(&sd), 1, st.display.width - src_x);
    let src_h = clamp(rect_h(&sd), 1, st.display.height - src_y);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: st.display.width,
            biHeight: -st.display.height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [RGBQUAD {
            rgbBlue: 0,
            rgbGreen: 0,
            rgbRed: 0,
            rgbReserved: 0,
        }],
    };
    StretchDIBits(
        hdc,
        st.img_rect.left + (sd.left - st.img_rect.left),
        st.img_rect.top + (sd.top - st.img_rect.top),
        rect_w(&sd).max(1),
        rect_h(&sd).max(1),
        src_x,
        src_y,
        src_w,
        src_h,
        st.display.bgra.as_ptr() as *const _,
        &bmi,
        DIB_RGB_COLORS,
        SRCCOPY,
    );

    // 选区边框
    let pen = CreatePen(PS_SOLID, 2, GREEN);
    let old_pen = SelectObject(hdc, pen as _);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as _);
    Rectangle(hdc, sd.left, sd.top, sd.right, sd.bottom);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_pen);
    DeleteObject(pen as _);

    // 8 个手柄
    let hb = CreateSolidBrush(rgb(245, 245, 245));
    let pen2 = CreatePen(PS_SOLID, 1, GREEN);
    let old_pen2 = SelectObject(hdc, pen2 as _);
    let old_brush2 = SelectObject(hdc, hb as _);
    let cx = (sd.left + sd.right) / 2;
    let cy = (sd.top + sd.bottom) / 2;
    for (hx, hy) in [
        (sd.left, sd.top),
        (cx, sd.top),
        (sd.right, sd.top),
        (sd.left, cy),
        (sd.right, cy),
        (sd.left, sd.bottom),
        (cx, sd.bottom),
        (sd.right, sd.bottom),
    ] {
        let r = RECT {
            left: hx - 4,
            top: hy - 4,
            right: hx + 4,
            bottom: hy + 4,
        };
        Rectangle(hdc, r.left, r.top, r.right, r.bottom);
    }
    SelectObject(hdc, old_brush2);
    SelectObject(hdc, old_pen2);
    DeleteObject(hb as _);
    DeleteObject(pen2 as _);

    // 底部按钮栏
    let bottom = RECT {
        left: 0,
        top: h - st.bottom_bar,
        right: w,
        bottom: h,
    };
    let panel2 = CreateSolidBrush(PANEL);
    FillRect(hdc, &bottom, panel2);
    DeleteObject(panel2 as _);

    let draw_btn = |r: &RECT, label: &str, color: u32| {
        let b = CreateSolidBrush(color);
        FillRect(hdc, r, b);
        DeleteObject(b as _);
        let t = win::wide(label);
        SetTextColor(hdc, TEXT);
        let mut rr = RECT {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        };
        DrawTextW(
            hdc,
            t.as_ptr(),
            -1,
            &mut rr,
            0x0000_0001 | 0x0000_0004 | 0x0000_0020, // CENTER | VCENTER | SINGLELINE
        );
    };
    draw_btn(
        &st.buttons.auto,
        lang::s(lang::K::RegionAuto),
        rgb(54, 54, 58),
    );
    draw_btn(
        &st.buttons.all,
        lang::s(lang::K::RegionAll),
        rgb(54, 54, 58),
    );
    draw_btn(
        &st.buttons.cancel,
        lang::s(lang::K::RegionCancel),
        rgb(64, 64, 68),
    );
    draw_btn(&st.buttons.ok, lang::s(lang::K::RegionOk), GREEN);

    SelectObject(hdc, old);
    EndPaint(hwnd, &ps);
}

unsafe extern "system" fn region_wndproc(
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
            1
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
            if !ptr.is_null() {
                paint(hwnd, &*ptr);
            } else {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                BeginPaint(hwnd, &mut ps);
                EndPaint(hwnd, &ps);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let x = (lparam & 0xffff) as i16 as i32;
                let y = ((lparam >> 16) & 0xffff) as i16 as i32;
                if unsafe { st.action(hwnd, x, y) } {
                    return 0;
                }
                if contains(&st.img_rect, x, y) {
                    SetCapture(hwnd);
                    let flags = st.edge_flags(x, y);
                    if flags != 0 {
                        st.drag = Some(Drag::Resize { flags });
                    } else {
                        let d = st.sel_display();
                        if contains(&d, x, y) {
                            let (fx, fy) = st.display_to_frame(x, y);
                            st.drag = Some(Drag::Move {
                                off_x: fx - st.sel.x,
                                off_y: fy - st.sel.y,
                            });
                        } else {
                            let (fx, fy) = st.display_to_frame(x, y);
                            st.drag = Some(Drag::New { ax: fx, ay: fy });
                        }
                    }
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
            if !ptr.is_null() {
                let st = &mut *ptr;
                if st.drag.is_some() {
                    let x = (lparam & 0xffff) as i16 as i32;
                    let y = ((lparam >> 16) & 0xffff) as i16 as i32;
                    st.apply_drag(x, y);
                    InvalidateRect(hwnd, null(), 0);
                }
            }
            0
        }
        WM_LBUTTONUP => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
            if !ptr.is_null() {
                let st = &mut *ptr;
                if st.drag.take().is_some() {
                    ReleaseCapture();
                }
            }
            0
        }
        WM_KEYDOWN => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
            if !ptr.is_null() {
                let st = &mut *ptr;
                if wparam == VK_RETURN as usize {
                    st.result = Some(to_target_rect(
                        st.sel,
                        st.frame_w,
                        st.frame_h,
                        st.target_w,
                        st.target_h,
                    ));
                    let _ = PostMessageW(hwnd, WM_CLOSE, 0, 0);
                } else if wparam == VK_ESCAPE as usize {
                    st.result = None;
                    let _ = PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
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
            lpfnWndProc: Some(region_wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: win::module_handle(),
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: c.as_ptr(),
        };
        RegisterClassW(&wc);
    });
}

/// 在目标窗口上显示可调节的录制区域；返回区域（目标窗口客户区坐标），取消返回 None。
pub fn choose_region(owner: HWND, target: &WindowInfo, frame: &Frame) -> Option<CanvasRect> {
    if frame.width < 2 || frame.height < 2 {
        return None;
    }
    let (tw, th) = target.client_size();
    if tw < 2 || th < 2 {
        return None;
    }
    let auto = auto_region(frame);
    let work = win::monitor_work_area(target.hwnd);
    let dpi = win::dpi_of(target.hwnd).max(96) as f64 / 96.0;
    let top_bar = (34.0 * dpi).round() as i32;
    let bottom_bar = (46.0 * dpi).round() as i32;
    let margin = (24.0 * dpi).round() as i32;

    let client_rc = win::client_screen_rect(target.hwnd);
    let max_w = (rect_w(&work) - margin * 2).max(320);
    let max_h = (rect_h(&work) - margin * 2).max(220);
    let avail_img_w = rect_w(&client_rc).min(max_w).max(160);
    let avail_img_h = (rect_h(&client_rc).min(max_h) - top_bar - bottom_bar).max(100);
    let scale = (avail_img_w as f64 / frame.width as f64)
        .min(avail_img_h as f64 / frame.height as f64)
        .max(0.01);
    let img_w = ((frame.width as f64 * scale).round() as i32).max(1);
    let img_h = ((frame.height as f64 * scale).round() as i32).max(1);
    let ow = img_w.max((520.0 * dpi).round() as i32).min(max_w);
    let oh = top_bar + img_h + bottom_bar;

    let x = clamp(client_rc.left, work.left, work.right - ow);
    let y = clamp(client_rc.top - top_bar, work.top, work.bottom - oh);

    let img_rect = RECT {
        left: (ow - img_w) / 2,
        top: top_bar,
        right: (ow - img_w) / 2 + img_w,
        bottom: top_bar + img_h,
    };
    let bw = (92.0 * dpi).round() as i32;
    let gap = (8.0 * dpi).round() as i32;
    let right = ow - (12.0 * dpi).round() as i32;
    let by = oh - bottom_bar + (bottom_bar - (28.0 * dpi).round() as i32) / 2;
    let bh = (28.0 * dpi).round() as i32;
    let cancel = RECT {
        left: right - bw,
        top: by,
        right,
        bottom: by + bh,
    };
    let ok = RECT {
        left: cancel.left - gap - bw,
        top: by,
        right: cancel.left - gap,
        bottom: by + bh,
    };
    let all = RECT {
        left: ok.left - gap - bw,
        top: by,
        right: ok.left - gap,
        bottom: by + bh,
    };
    let auto_b = RECT {
        left: all.left - gap - bw,
        top: by,
        right: all.left - gap,
        bottom: by + bh,
    };

    let display = frame.resize_to(img_w, img_h);
    let dim = dim_frame(&display);
    let state = Box::new(State {
        frame_w: frame.width,
        frame_h: frame.height,
        target_w: tw,
        target_h: th,
        sel: auto,
        auto_sel: auto,
        top_bar,
        bottom_bar,
        img_rect,
        buttons: Buttons {
            auto: auto_b,
            all,
            cancel,
            ok,
        },
        display,
        dim,
        drag: None,
        result: None,
    });
    let state_ptr = Box::into_raw(state);
    let _ = owner; // owner 仅用于语义；浮层不挂 owner，避免主窗最小化时被一起隐藏

    unsafe {
        ensure_class();
        let c = win::wide(CLASS);
        let title = win::wide(lang::s(lang::K::RegionTitle));
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            c.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            x,
            y,
            ow,
            oh,
            null_mut(),
            null_mut(),
            win::module_handle(),
            state_ptr as *mut c_void,
        );
        if hwnd.is_null() {
            drop(Box::from_raw(state_ptr));
            return None;
        }
        logline!(
            "[region] overlay hwnd=0x{:X} target={}x{} image={}x{} sel=({},{},{},{})",
            hwnd as isize,
            tw,
            th,
            frame.width,
            frame.height,
            auto.x,
            auto.y,
            auto.width,
            auto.height
        );
        ShowWindow(hwnd, SW_SHOW);
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            ow,
            oh,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        );
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
            if !win::is_window_alive(hwnd) {
                break;
            }
        }
        let result = (*state_ptr).result;
        drop(Box::from_raw(state_ptr));
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 选区映射回目标窗口坐标() {
        let r = to_target_rect(
            CanvasRect {
                x: 10,
                y: 20,
                width: 100,
                height: 50,
            },
            480,
            300,
            960,
            600,
        );
        assert_eq!((r.x, r.y, r.width, r.height), (20, 40, 200, 100));
    }

    #[test]
    fn 选区映射不越界() {
        let r = to_target_rect(
            CanvasRect {
                x: 470,
                y: 290,
                width: 100,
                height: 100,
            },
            480,
            300,
            960,
            600,
        );
        assert!(r.x + r.width <= 960);
        assert!(r.y + r.height <= 600);
    }
}
