//! 画布区域自动检测（供窗口录制选区浮层使用）。
//!
//! 通过“边缘背景色 + 最大连续行列”估计画布在截图中的位置；检测失败时由
//! 调用方退回整个窗口，让用户手动调整。

use crate::frame::Frame;

const MIN_CANVAS_EDGE: i32 = 64;
const MIN_CANVAS_AREA_RATIO: f64 = 0.03;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CanvasRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

fn channel_diff(a: [u8; 3], b: [u8; 3]) -> i32 {
    (a[0] as i32 - b[0] as i32)
        .abs()
        .max((a[1] as i32 - b[1] as i32).abs())
        .max((a[2] as i32 - b[2] as i32).abs())
}

fn median_rgb(samples: &mut [[u8; 3]]) -> [u8; 3] {
    let mut channels = [
        samples.iter().map(|c| c[0]).collect::<Vec<_>>(),
        samples.iter().map(|c| c[1]).collect::<Vec<_>>(),
        samples.iter().map(|c| c[2]).collect::<Vec<_>>(),
    ];
    for values in &mut channels {
        values.sort_unstable();
    }
    [
        channels[0][channels[0].len() / 2],
        channels[1][channels[1].len() / 2],
        channels[2][channels[2].len() / 2],
    ]
}

fn edge_background(frame: &Frame) -> Option<[u8; 3]> {
    let mid_y = frame.height / 2;
    let mut samples: Vec<[u8; 3]> = Vec::new();
    for y in [
        frame.height / 4,
        mid_y.saturating_sub(8),
        mid_y,
        mid_y.saturating_add(8).min(frame.height - 1),
        frame.height * 3 / 4,
    ] {
        for x in [
            2,
            frame.width / 40,
            frame.width - 3,
            frame.width - frame.width / 40,
        ] {
            if let Some(c) = frame.get(x.clamp(0, frame.width - 1), y.clamp(0, frame.height - 1)) {
                samples.push(c);
            }
        }
    }
    (!samples.is_empty()).then(|| median_rgb(&mut samples))
}

fn chrome_background(frame: &Frame) -> [u8; 3] {
    let mut samples = Vec::with_capacity(4);
    for (x, y) in [
        (0, 0),
        (frame.width - 1, 0),
        (0, frame.height - 1),
        (frame.width - 1, frame.height - 1),
    ] {
        if let Some(c) = frame.get(x, y) {
            samples.push(c);
        }
    }
    median_rgb(&mut samples)
}

fn longest_true_run(values: &[bool]) -> Option<(i32, i32)> {
    let mut best: Option<(i32, i32)> = None;
    let mut start: Option<usize> = None;
    for (i, value) in values
        .iter()
        .copied()
        .chain(std::iter::once(false))
        .enumerate()
    {
        match (value, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                let run = (s as i32, (i - 1) as i32);
                if best.map_or(true, |(a, b)| run.1 - run.0 > b - a) {
                    best = Some(run);
                }
                start = None;
            }
            _ => {}
        }
    }
    best
}

fn detect_with_background(
    frame: &Frame,
    background: [u8; 3],
    threshold: i32,
    pad_right_edge: bool,
) -> Result<CanvasRect, String> {
    let differs = |x: i32, y: i32| -> bool {
        frame
            .get(x, y)
            .is_some_and(|c| channel_diff(c, background) > threshold)
    };

    // 排除窗口最外圈 1~2px 的立体边框/阴影。
    let pad = (frame.width.min(frame.height) / 150).clamp(4, 10);
    let scan_left = pad;
    let scan_right = if pad_right_edge {
        frame.width - pad
    } else {
        frame.width
    };

    let mut col_hits = vec![0i32; frame.width as usize];
    for x in scan_left..scan_right {
        for y in 0..frame.height {
            if differs(x, y) {
                col_hits[x as usize] += 1;
            }
        }
    }
    let col_threshold = (frame.height as f32 * 0.40) as i32;
    let col_mask: Vec<bool> = col_hits.iter().map(|n| *n >= col_threshold).collect();
    let (left, right) =
        longest_true_run(&col_mask).ok_or_else(|| "截图中未识别到画布列".to_string())?;
    if right <= left + 20 {
        return Err("截图中识别到的画布宽度异常".into());
    }

    let mut row_hits = vec![0i32; frame.height as usize];
    let row_span = (right - left + 1).max(1);
    for y in 0..frame.height {
        for x in left..=right {
            if differs(x, y) {
                row_hits[y as usize] += 1;
            }
        }
    }
    let row_threshold = (row_span as f32 * 0.50) as i32;
    let row_mask: Vec<bool> = row_hits.iter().map(|n| *n >= row_threshold).collect();
    let (top, bottom) =
        longest_true_run(&row_mask).ok_or_else(|| "截图中未识别到画布行".to_string())?;
    if bottom <= top + 20 {
        return Err("截图中识别到的画布高度异常".into());
    }

    // 边缘可能有 1px 抗锯齿/描边，内缩 1px，避免把窗口边框写进成片。
    let x = (left + 1).min(right);
    let y = top;
    let width = (right - x).max(1);
    let (y, height) = trim_unstable_rows(frame, x, y, width, (bottom - y + 1).max(1));
    let frame_area = (frame.width as i64).saturating_mul(frame.height as i64);
    let canvas_area = (width as i64).saturating_mul(height as i64);
    if width < MIN_CANVAS_EDGE
        || height < MIN_CANVAS_EDGE
        || canvas_area as f64 / (frame_area.max(1) as f64) < MIN_CANVAS_AREA_RATIO
    {
        return Err(format!(
            "自动定位的画布区域过小或不可靠（{width}x{height}）。请调整窗口或画布大小后重试。"
        ));
    }
    Ok(CanvasRect {
        x,
        y,
        width,
        height,
    })
}

fn row_difference(frame: &Frame, y1: i32, y2: i32, x: i32, width: i32) -> f32 {
    let mut sum = 0u64;
    let mut count = 0u64;
    for col in x..x + width {
        if let (Some(a), Some(b)) = (frame.get(col, y1), frame.get(col, y2)) {
            sum += channel_diff(a, b) as u64;
            count += 1;
        }
    }
    if count == 0 {
        0.0
    } else {
        sum as f32 / count as f32
    }
}

/// 去掉检测结果边缘整行出现的分隔线/阴影，最多清理 4 行。
fn trim_unstable_rows(
    frame: &Frame,
    x: i32,
    mut y: i32,
    width: i32,
    mut height: i32,
) -> (i32, i32) {
    for _ in 0..4 {
        if height <= 80 || row_difference(frame, y, y + 1, x, width) <= 24.0 {
            break;
        }
        y += 1;
        height -= 1;
    }
    for _ in 0..4 {
        if height <= 80 || row_difference(frame, y + height - 1, y + height - 2, x, width) <= 24.0 {
            break;
        }
        height -= 1;
    }
    (y, height)
}

/// 从截图中自动定位实际画布。
///
/// 首选“边缘背景色”差分，适合画布四周有留白的常见情况。若画布与
/// 右侧背景同为白色并几乎填满窗口，则退回“标题栏/外框颜色”差分。
pub fn detect_canvas_rect(frame: &Frame) -> Result<CanvasRect, String> {
    if frame.width < 80 || frame.height < 80 {
        return Err("截图太小，无法定位画布区域".into());
    }

    let edge = edge_background(frame).ok_or_else(|| "无法读取窗口背景色".to_string())?;
    let first = detect_with_background(frame, edge, 32, true);
    if first.is_ok() {
        return first;
    }
    let chrome = chrome_background(frame);
    let second = detect_with_background(frame, chrome, 20, false);
    if let Ok(rect) = second {
        crate::logline!(
            "[detect] 画布检测使用外框回退 bg=({},{},{}) rect=({},{},{},{})",
            chrome[0],
            chrome[1],
            chrome[2],
            rect.x,
            rect.y,
            rect.width,
            rect.height
        );
        return Ok(rect);
    }
    first
}

pub fn crop_canvas(frame: &Frame, rect: CanvasRect) -> Result<Frame, String> {
    frame.crop(rect.x, rect.y, rect.width, rect.height)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_nav(w: i32, h: i32, page: CanvasRect, chrome: [u8; 3]) -> Frame {
        let mut frame = Frame::new(w, h, vec![0u8; (w * h * 4) as usize]);
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let rgb = if x >= page.x
                    && y >= page.y
                    && x < page.x + page.width
                    && y < page.y + page.height
                {
                    [245, 245, 245]
                } else {
                    chrome
                };
                frame.bgra[i] = rgb[2];
                frame.bgra[i + 1] = rgb[1];
                frame.bgra[i + 2] = rgb[0];
                frame.bgra[i + 3] = 255;
            }
        }
        frame
    }

    #[test]
    fn 自动裁出居中的导航画布() {
        let page = CanvasRect {
            x: 80,
            y: 24,
            width: 600,
            height: 780,
        };
        let frame = synthetic_nav(755, 805, page, [22, 22, 22]);
        let got = detect_canvas_rect(&frame).unwrap();
        assert!((got.x - 81).abs() <= 1, "left={}", got.x);
        assert!((got.y - 24).abs() <= 1, "top={}", got.y);
        assert!((got.width - 598).abs() <= 2, "width={}", got.width);
        assert!((got.height - 780).abs() <= 2, "height={}", got.height);
    }

    #[test]
    fn 最大视图中的窄画布不被半宽条件误判() {
        let page = CanvasRect {
            x: 125,
            y: 8,
            width: 230,
            height: 232,
        };
        let frame = synthetic_nav(480, 250, page, [28, 28, 28]);
        let got = detect_canvas_rect(&frame).expect("230x232 画布应可作为有效区域");
        assert!((got.x - 126).abs() <= 1, "left={}", got.x);
        assert!((got.y - 8).abs() <= 1, "top={}", got.y);
        assert!((got.width - 228).abs() <= 2, "width={}", got.width);
        assert!((got.height - 232).abs() <= 2, "height={}", got.height);
    }

    #[test]
    fn 白色画布填满视图时使用外框回退() {
        let page = CanvasRect {
            x: 4,
            y: 23,
            width: 505,
            height: 654,
        };
        let frame = synthetic_nav(509, 677, page, [48, 48, 48]);
        let got = detect_canvas_rect(&frame).unwrap();
        assert_eq!(got.x, 5);
        assert_eq!(got.y, 23);
        assert_eq!(got.width, 503);
        assert_eq!(got.height, 654);
    }

    #[test]
    fn csp中央画布不会被视口指示框缩小() {
        let page = CanvasRect {
            x: 156,
            y: 20,
            width: 398,
            height: 530,
        };
        let mut frame = synthetic_nav(711, 598, page, [45, 45, 45]);
        // 红色视口框位于页面内部，不能成为画布边界。
        for y in 55..185 {
            for x in 50..340 {
                if x == 50 || x == 339 || y == 55 || y == 184 {
                    let i = ((y * frame.width + x) * 4) as usize;
                    frame.bgra[i..i + 3].copy_from_slice(&[40, 40, 220]);
                }
            }
        }
        let got = detect_canvas_rect(&frame).unwrap();
        assert!((got.x - 157).abs() <= 1);
        assert!((got.y - 20).abs() <= 1);
        assert!((got.width - 396).abs() <= 2);
        assert!((got.height - 530).abs() <= 2);
    }
}
