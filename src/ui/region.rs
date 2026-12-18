//! 窗口录制区域选择浮层。
//!
//! 选中窗口后、主窗口恢复前，在被选窗口客户区上显示一个**透明分层窗口**：
//! - 框内不是截图/预览，而是直接透出屏幕上的真实窗口内容；
//! - 只绘制选区边框、8 个手柄和吸附在选区下方的操作菜单；
//! - 自动给出建议区域（可选），用户拖动/缩放后点【确定】或 Enter 返回，Esc 取消。
//!
//! 返回坐标是目标窗口客户区坐标（1:1，不缩放）。

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::Once;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, DrawTextW, EndPaint,
    GdiFlush, SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HDC, HGDIOBJ, RGBQUAD,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, VK_ESCAPE, VK_RETURN,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, LoadCursorW, PostMessageW, RegisterClassW, SetForegroundWindow,
    SetWindowLongPtrW, ShowWindow, TranslateMessage, UpdateLayeredWindow, CREATESTRUCTW,
    GWLP_USERDATA, IDC_ARROW, MSG, SW_SHOW, ULW_ALPHA, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE, WM_PAINT, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::detect::CanvasRect;
use crate::frame::Frame;
use crate::lang;
use crate::logline;
use crate::win::{self, WindowInfo};

const CLASS: &str = "CanLapseRegionOverlay";

const PANEL: [u8; 3] = [38, 37, 37]; // BGR
const BTN: [u8; 3] = [62, 62, 66];
const BTN_OK: [u8; 3] = [78, 190, 92];
const TEXT: [u8; 3] = [232, 232, 232];
const MUTED: [u8; 3] = [160, 160, 160];
const GREEN: [u8; 3] = [110, 220, 80];
const WHITE: [u8; 3] = [245, 245, 245];
/// 最小选区边长（目标像素）：小于此值录制端会退回整窗，必须在交互上禁止。
const MIN_SELECTION: i32 = 16;

static REG: Once = Once::new();

fn clamp(v: i32, lo: i32, hi: i32) -> i32 {
    if hi < lo {
        lo
    } else {
        v.clamp(lo, hi)
    }
}

fn px(dpi: f64, v: f64) -> i32 {
    (v * dpi).round() as i32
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

#[derive(Clone, Copy)]
struct Menu {
    rect: RECT,
    auto: RECT,
    all: RECT,
    cancel: RECT,
    ok: RECT,
}

struct State {
    target_w: i32,
    target_h: i32,
    sel: CanvasRect,
    auto_sel: CanvasRect,
    win_x: i32,
    win_y: i32,
    win_w: i32,
    win_h: i32,
    work: RECT,
    dpi: f64,
    menu_h: i32,
    drag: Option<Drag>,
    result: Option<CanvasRect>,
    mem_dc: HDC,
    bmp: windows_sys::Win32::Graphics::Gdi::HBITMAP,
    old_bmp: HGDIOBJ,
    bits: *mut u8,
}

impl Drop for State {
    fn drop(&mut self) {
        unsafe {
            if !self.mem_dc.is_null() {
                SelectObject(self.mem_dc, self.old_bmp);
            }
            if !self.bmp.is_null() {
                DeleteObject(self.bmp as _);
            }
            if !self.mem_dc.is_null() {
                DeleteDC(self.mem_dc);
            }
        }
    }
}

fn full_target(tw: i32, th: i32) -> CanvasRect {
    CanvasRect {
        x: 0,
        y: 0,
        width: tw.max(1),
        height: th.max(1),
    }
}

/// 自动建议区域：使用边缘背景色检测；失败则整窗。
fn auto_region(frame: &Frame) -> CanvasRect {
    match crate::detect::detect_canvas_rect(frame) {
        Ok(r) => r,
        Err(e) => {
            logline!("[region] 自动识别失败，默认整个窗口：{e}");
            CanvasRect {
                x: 0,
                y: 0,
                width: frame.width.max(1),
                height: frame.height.max(1),
            }
        }
    }
}

/// 预览图坐标 -> 目标窗口客户区坐标。
fn to_target_rect(sel: CanvasRect, fw: i32, fh: i32, tw: i32, th: i32) -> CanvasRect {
    let sx = tw as f64 / fw.max(1) as f64;
    let sy = th as f64 / fh.max(1) as f64;
    let x = clamp((sel.x as f64 * sx).round() as i32, 0, tw - 1);
    let y = clamp((sel.y as f64 * sy).round() as i32, 0, th - 1);
    let w = ((sel.width as f64 * sx).round() as i32).clamp(1, tw - x);
    let h = ((sel.height as f64 * sy).round() as i32).clamp(1, th - y);
    CanvasRect {
        x,
        y,
        width: w,
        height: h,
    }
}

fn contains(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// 往 BGRA 缓冲里填一个不透明/半透明矩形（裁剪到窗口内）。
fn fill_rect(buf: &mut [u8], w: i32, h: i32, r: RECT, rgb: [u8; 3], alpha: u8) {
    let x0 = clamp(r.left, 0, w);
    let y0 = clamp(r.top, 0, h);
    let x1 = clamp(r.right, 0, w);
    let y1 = clamp(r.bottom, 0, h);
    for y in y0..y1 {
        for x in x0..x1 {
            let i = ((y as usize * w as usize) + x as usize) * 4;
            // UpdateLayeredWindow 需要预乘 alpha；alpha=255 时颜色不变，alpha 很小(1)时接近 0。
            if alpha == 255 {
                buf[i] = rgb[0];
                buf[i + 1] = rgb[1];
                buf[i + 2] = rgb[2];
            } else {
                let a = alpha as u32;
                buf[i] = ((rgb[0] as u32 * a + 127) / 255) as u8;
                buf[i + 1] = ((rgb[1] as u32 * a + 127) / 255) as u8;
                buf[i + 2] = ((rgb[2] as u32 * a + 127) / 255) as u8;
            }
            buf[i + 3] = alpha;
        }
    }
}

impl State {
    fn menu(&self) -> Menu {
        let pad = px(self.dpi, 8.0);
        let gap = px(self.dpi, 6.0);
        let mut bw_auto = px(self.dpi, 88.0);
        let mut bw_all = px(self.dpi, 84.0);
        let mut bw_cancel = px(self.dpi, 72.0);
        let mut bw_ok = px(self.dpi, 64.0);
        let mut size_w = px(self.dpi, 92.0);
        // 窄窗口下按比例压缩按钮和尺寸文字，避免左侧按钮被挤出可视区域。
        let max_content = (self.target_w - pad * 2 - gap * 4).max(1);
        let desired = size_w + bw_auto + bw_all + bw_cancel + bw_ok;
        if desired > max_content {
            let ratio = max_content as f64 / desired as f64;
            size_w = (size_w as f64 * ratio).floor() as i32;
            bw_auto = ((bw_auto as f64 * ratio).floor() as i32).max(1);
            bw_all = ((bw_all as f64 * ratio).floor() as i32).max(1);
            bw_cancel = ((bw_cancel as f64 * ratio).floor() as i32).max(1);
            bw_ok = ((bw_ok as f64 * ratio).floor() as i32).max(1);
        }
        let needed =
            pad + size_w + gap + bw_auto + gap + bw_all + gap + bw_cancel + gap + bw_ok + pad;
        let mw = needed.min(self.target_w).max(1);
        let mx = clamp(self.sel.x, 0, self.target_w - mw);
        let gap_y = px(self.dpi, 8.0);
        let below = self.sel.y + self.sel.height + gap_y;
        let screen_bottom = self.win_y + below + self.menu_h;
        let my = if screen_bottom <= self.work.bottom {
            below
        } else {
            clamp(
                self.sel.y - gap_y - self.menu_h,
                0,
                self.target_h - self.menu_h,
            )
        };
        let rect = RECT {
            left: mx,
            top: my,
            right: mx + mw,
            bottom: my + self.menu_h,
        };
        let btn_h = px(self.dpi, 28.0);
        let by = my + (self.menu_h - btn_h) / 2;
        let right = mx + mw - pad;
        let ok = RECT {
            left: right - bw_ok,
            top: by,
            right,
            bottom: by + btn_h,
        };
        let cancel = RECT {
            left: ok.left - gap - bw_cancel,
            top: by,
            right: ok.left - gap,
            bottom: by + btn_h,
        };
        let all = RECT {
            left: cancel.left - gap - bw_all,
            top: by,
            right: cancel.left - gap,
            bottom: by + btn_h,
        };
        let auto = RECT {
            left: all.left - gap - bw_auto,
            top: by,
            right: all.left - gap,
            bottom: by + btn_h,
        };
        Menu {
            rect,
            auto,
            all,
            cancel,
            ok,
        }
    }

    fn sel_corners(&self) -> [(i32, i32); 8] {
        let s = self.sel;
        let cx = s.x + s.width / 2;
        let cy = s.y + s.height / 2;
        [
            (s.x, s.y),
            (cx, s.y),
            (s.x + s.width, s.y),
            (s.x, cy),
            (s.x + s.width, cy),
            (s.x, s.y + s.height),
            (cx, s.y + s.height),
            (s.x + s.width, s.y + s.height),
        ]
    }

    fn edge_flags(&self, x: i32, y: i32) -> u8 {
        let s = self.sel;
        let r = px(self.dpi, 8.0);
        let l = s.x;
        let t = s.y;
        let rt = s.x + s.width;
        let b = s.y + s.height;
        let mut flags = 0;
        if (x - l).abs() <= r && y >= t - r && y <= b + r {
            flags |= EDGE_L;
        }
        if (x - rt).abs() <= r && y >= t - r && y <= b + r {
            flags |= EDGE_R;
        }
        if (y - t).abs() <= r && x >= l - r && x <= rt + r {
            flags |= EDGE_T;
        }
        if (y - b).abs() <= r && x >= l - r && x <= rt + r {
            flags |= EDGE_B;
        }
        flags
    }

    fn set_sel(&mut self, mut r: CanvasRect) {
        let min_w = MIN_SELECTION.min(self.target_w).max(1);
        let min_h = MIN_SELECTION.min(self.target_h).max(1);
        r.x = clamp(r.x, 0, (self.target_w - min_w).max(0));
        r.y = clamp(r.y, 0, (self.target_h - min_h).max(0));
        r.width = r.width.clamp(min_w, self.target_w - r.x);
        r.height = r.height.clamp(min_h, self.target_h - r.y);
        self.sel = r;
    }

    fn apply_drag(&mut self, x: i32, y: i32) {
        let Some(drag) = self.drag else { return };
        let fx = clamp(x, 0, self.target_w);
        let fy = clamp(y, 0, self.target_h);
        match drag {
            Drag::Move { off_x, off_y } => {
                let mut r = self.sel;
                r.x = fx - off_x;
                r.y = fy - off_y;
                self.set_sel(r);
            }
            Drag::Resize { flags } => {
                let mut r = self.sel;
                let min_w = MIN_SELECTION.min(self.target_w).max(1);
                let min_h = MIN_SELECTION.min(self.target_h).max(1);
                if flags & EDGE_L != 0 {
                    let right = r.x + r.width;
                    r.x = clamp(fx, 0, (right - min_w).max(0));
                    r.width = right - r.x;
                }
                if flags & EDGE_R != 0 {
                    r.width = clamp(fx - r.x, min_w, self.target_w - r.x);
                }
                if flags & EDGE_T != 0 {
                    let bottom = r.y + r.height;
                    r.y = clamp(fy, 0, (bottom - min_h).max(0));
                    r.height = bottom - r.y;
                }
                if flags & EDGE_B != 0 {
                    r.height = clamp(fy - r.y, min_h, self.target_h - r.y);
                }
                self.set_sel(r);
            }
            Drag::New { ax, ay } => {
                let x0 = clamp(ax.min(fx), 0, self.target_w - 1);
                let y0 = clamp(ay.min(fy), 0, self.target_h - 1);
                let x1 = clamp(ax.max(fx), 1, self.target_w);
                let y1 = clamp(ay.max(fy), 1, self.target_h);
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
        let m = self.menu();
        if contains(&m.ok, x, y) {
            self.result = Some(self.sel);
            let _ = PostMessageW(hwnd, WM_CLOSE, 0, 0);
            return true;
        }
        if contains(&m.cancel, x, y) {
            self.result = None;
            let _ = PostMessageW(hwnd, WM_CLOSE, 0, 0);
            return true;
        }
        if contains(&m.auto, x, y) {
            self.sel = self.auto_sel;
            return true;
        }
        if contains(&m.all, x, y) {
            self.sel = full_target(self.target_w, self.target_h);
            return true;
        }
        false
    }

    unsafe fn redraw(&mut self, hwnd: HWND) {
        let w = self.win_w;
        let h = self.win_h;
        if w <= 0 || h <= 0 || self.bits.is_null() {
            return;
        }
        let len = (w as usize).saturating_mul(h as usize).saturating_mul(4);
        let buf = std::slice::from_raw_parts_mut(self.bits, len);
        buf.fill(0);

        // 目标客户区：alpha=1（几乎完全透明，但能被鼠标命中；屏幕上的真实窗口内容直接透出来）。
        let target_pixels = (self.target_w as usize).saturating_mul(self.target_h as usize);
        for i in 0..target_pixels {
            buf[i * 4 + 3] = 1;
        }
        // 额外底部区域（菜单可能伸到窗口下方）保持全透明，只让菜单本身接收鼠标。

        // 选区边框（2px）
        let s = self.sel;
        let t = px(self.dpi, 2.0).max(1);
        for r in [
            RECT {
                left: s.x,
                top: s.y,
                right: s.x + s.width,
                bottom: s.y + t,
            },
            RECT {
                left: s.x,
                top: s.y + s.height - t,
                right: s.x + s.width,
                bottom: s.y + s.height,
            },
            RECT {
                left: s.x,
                top: s.y,
                right: s.x + t,
                bottom: s.y + s.height,
            },
            RECT {
                left: s.x + s.width - t,
                top: s.y,
                right: s.x + s.width,
                bottom: s.y + s.height,
            },
        ] {
            fill_rect(buf, w, h, r, GREEN, 255);
        }

        // 8 个手柄
        let hs = px(self.dpi, 5.0).max(3);
        for (hx, hy) in self.sel_corners() {
            fill_rect(
                buf,
                w,
                h,
                RECT {
                    left: hx - hs,
                    top: hy - hs,
                    right: hx + hs,
                    bottom: hy + hs,
                },
                WHITE,
                255,
            );
            fill_rect(
                buf,
                w,
                h,
                RECT {
                    left: hx - hs,
                    top: hy - hs,
                    right: hx + hs,
                    bottom: hy + hs,
                },
                GREEN,
                255,
            );
            fill_rect(
                buf,
                w,
                h,
                RECT {
                    left: hx - hs + 2,
                    top: hy - hs + 2,
                    right: hx + hs - 2,
                    bottom: hy + hs - 2,
                },
                WHITE,
                255,
            );
        }

        // 菜单底板 + 按钮底色（文字稍后用 GDI 画）
        let m = self.menu();
        fill_rect(buf, w, h, m.rect, PANEL, 255);
        fill_rect(buf, w, h, m.auto, BTN, 255);
        fill_rect(buf, w, h, m.all, BTN, 255);
        fill_rect(buf, w, h, m.cancel, BTN, 255);
        fill_rect(buf, w, h, m.ok, BTN_OK, 255);

        // GDI 画文字到同一个 DIB
        let mem = self.mem_dc;
        let font_dpi = (self.dpi * 96.0).round().max(48.0) as u32;
        let old_font = SelectObject(mem, super::theme::font_at_dpi(11, font_dpi));
        SetBkMode(mem, 1); // TRANSPARENT
        let draw_text = |text: &str, rc: &RECT, color: [u8; 3], align: u32| {
            let t = win::wide(text);
            SetTextColor(
                mem,
                color[0] as u32 | ((color[1] as u32) << 8) | ((color[2] as u32) << 16),
            );
            let mut r = *rc;
            DrawTextW(mem, t.as_ptr(), -1, &mut r, align | 0x0000_0020);
        };
        let text_pad = px(self.dpi, 8.0);
        let size_text = lang::f(lang::K::RegionSize, &[&self.sel.width, &self.sel.height]);
        let size_rc = RECT {
            left: m.rect.left + text_pad,
            top: m.rect.top,
            right: m.auto.left - text_pad,
            bottom: m.rect.bottom,
        };
        if size_rc.right > size_rc.left + 8 {
            draw_text(&size_text, &size_rc, MUTED, 0x0000_0004);
        }
        draw_text(
            lang::s(lang::K::RegionAuto),
            &m.auto,
            TEXT,
            0x0000_0001 | 0x0000_0004,
        );
        draw_text(
            lang::s(lang::K::RegionAll),
            &m.all,
            TEXT,
            0x0000_0001 | 0x0000_0004,
        );
        draw_text(
            lang::s(lang::K::RegionCancel),
            &m.cancel,
            TEXT,
            0x0000_0001 | 0x0000_0004,
        );
        draw_text(
            lang::s(lang::K::RegionOk),
            &m.ok,
            TEXT,
            0x0000_0001 | 0x0000_0004,
        );
        SelectObject(mem, old_font);
        let _ = GdiFlush();

        // GDI 不会维护 32bpp DIB 的 alpha 字节：把菜单矩形整块设为不透明，文字才不会变成透明/黑块。
        let (mx0, my0) = (m.rect.left, m.rect.top);
        let (mx1, my1) = (m.rect.right, m.rect.bottom);
        for y in clamp(my0, 0, h)..clamp(my1, 0, h) {
            for x in clamp(mx0, 0, w)..clamp(mx1, 0, w) {
                let i = ((y as usize * w as usize) + x as usize) * 4;
                // 菜单矩形内全部不透明：GDI 写文字时可能把 alpha 字节清 0，不处理的话文字/底板会变透明。
                buf[i + 3] = 255;
            }
        }

        let pt_dst = POINT {
            x: self.win_x,
            y: self.win_y,
        };
        let size = SIZE { cx: w, cy: h };
        let pt_src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(
            hwnd,
            null_mut(),
            &pt_dst,
            &size,
            mem,
            &pt_src,
            0,
            &blend,
            ULW_ALPHA,
        );
    }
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
            // 分层窗口的内容全部由 UpdateLayeredWindow 提供，不需要 BeginPaint 绘制。
            let mut ps: windows_sys::Win32::Graphics::Gdi::PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let _ = hdc;
            EndPaint(hwnd, &ps);
            0
        }
        WM_LBUTTONDOWN => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
            if !ptr.is_null() {
                let st = &mut *ptr;
                let x = (lparam & 0xffff) as i16 as i32;
                let y = ((lparam >> 16) & 0xffff) as i16 as i32;
                if unsafe { st.action(hwnd, x, y) } {
                    st.redraw(hwnd);
                    return 0;
                }
                if x >= 0 && x < st.target_w && y >= 0 && y < st.target_h {
                    SetCapture(hwnd);
                    let flags = st.edge_flags(x, y);
                    if flags != 0 {
                        st.drag = Some(Drag::Resize { flags });
                    } else if x >= st.sel.x
                        && x < st.sel.x + st.sel.width
                        && y >= st.sel.y
                        && y < st.sel.y + st.sel.height
                    {
                        st.drag = Some(Drag::Move {
                            off_x: x - st.sel.x,
                            off_y: y - st.sel.y,
                        });
                    } else {
                        st.drag = Some(Drag::New { ax: x, ay: y });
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
                    st.redraw(hwnd);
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
        // Alt+Tab 等导致鼠标捕获丢失：必须结束当前拖动，否则之后鼠标划过会继续改选区。
        0x0215 => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
            if !ptr.is_null() {
                (*ptr).drag = None;
            }
            0
        }
        WM_KEYDOWN => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State;
            if !ptr.is_null() {
                let st = &mut *ptr;
                if wparam == VK_RETURN as usize {
                    st.result = Some(st.sel);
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

/// 显示可调节的录制区域，返回目标窗口客户区坐标；取消返回 None。
///
/// `auto_frame` 只用于自动识别（不会显示出来）；浮层本身透出屏幕上的真实窗口内容。
pub fn choose_region(
    _owner: HWND,
    target: &WindowInfo,
    auto_frame: Option<&Frame>,
) -> Option<CanvasRect> {
    if !win::is_window_alive(target.hwnd) {
        return None;
    }
    // 使用实时客户区尺寸：拾取到打开浮层之间目标窗口可能被移动/缩放/关闭。
    let (tw, th) = win::client_size(target.hwnd);
    if tw < 2 || th < 2 {
        return None;
    }
    let dpi = win::dpi_of(target.hwnd).max(96) as f64 / 96.0;
    let gap = px(dpi, 8.0);
    let menu_h = px(dpi, 36.0);
    let work = win::monitor_work_area(target.hwnd);
    let client_rc = win::client_screen_rect(target.hwnd);

    let auto_sel = match auto_frame {
        Some(frame) => to_target_rect(auto_region(frame), frame.width, frame.height, tw, th),
        None => full_target(tw, th),
    };
    let win_w = tw;
    let win_h = th.saturating_add(gap).saturating_add(menu_h);

    let mem_dc = unsafe { CreateCompatibleDC(null_mut()) };
    if mem_dc.is_null() {
        return None;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: win_w,
            biHeight: -win_h,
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
    let mut bits: *mut c_void = null_mut();
    let bmp = unsafe { CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0) };
    if bmp.is_null() || bits.is_null() {
        unsafe {
            DeleteDC(mem_dc);
        }
        return None;
    }
    let old_bmp = unsafe { SelectObject(mem_dc, bmp as _) };

    let mut state = Box::new(State {
        target_w: tw,
        target_h: th,
        sel: auto_sel,
        auto_sel,
        win_x: client_rc.left,
        win_y: client_rc.top,
        win_w,
        win_h,
        work,
        dpi,
        menu_h,
        drag: None,
        result: None,
        mem_dc,
        bmp,
        old_bmp,
        bits: bits as *mut u8,
    });
    // 自动识别结果（由缩放预览映射回目标坐标）也可能小于最小选区；
    // 直接点确定会触发录制端退回整窗，必须在这里先规范化。
    state.set_sel(state.auto_sel);
    state.auto_sel = state.sel;
    let state_ptr = Box::into_raw(state);

    unsafe {
        ensure_class();
        let c = win::wide(CLASS);
        let title = win::wide(lang::s(lang::K::RegionTitle));
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            c.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            client_rc.left,
            client_rc.top,
            win_w,
            win_h,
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
            "[region] overlay hwnd=0x{:X} target={}x{} auto=({},{},{},{})",
            hwnd as isize,
            tw,
            th,
            auto_sel.x,
            auto_sel.y,
            auto_sel.width,
            auto_sel.height
        );
        (*state_ptr).redraw(hwnd);
        ShowWindow(hwnd, SW_SHOW);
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
