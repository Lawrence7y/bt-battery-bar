//! 自绘设备图标（形态 `devices` 与 Fluent 详情面板共用）。
//!
//! 全部是几何 SDF → 覆盖率 → `Canvas::blend`，不依赖字体图标 / 位图资源：
//! 每个形状都按传入的 `w x h` 缩放，因此在 96/144/192 DPI 下都能保持清晰。
//! 图标只允许画进自己的 `[x, x+w) x [y, y+h)` 盒子（像素边界测试见文件末尾）。

use crate::theme::Rgb;

use super::{Canvas, coverage};

/// 设备类型（由 `Device.kind` 映射）。未知类型回退到迷你电池字形。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeviceIconKind {
    Mouse,
    Keyboard,
    Headset,
    Gamepad,
    Pen,
    Trackpad,
    Battery,
}

impl DeviceIconKind {
    /// `Device.kind` 目前是 `"Mouse" | "Keyboard" | "Headset" | "Gamepad" |
    /// "Pen" | "Trackpad" | "Unknown"`；未知/空值统一走电池回退。
    pub(crate) fn from_kind(kind: &str) -> Self {
        let k = kind.trim();
        if k.eq_ignore_ascii_case("Mouse") {
            Self::Mouse
        } else if k.eq_ignore_ascii_case("Keyboard") {
            Self::Keyboard
        } else if k.eq_ignore_ascii_case("Headset") || k.eq_ignore_ascii_case("Headphones") {
            Self::Headset
        } else if k.eq_ignore_ascii_case("Gamepad") || k.eq_ignore_ascii_case("Controller") {
            Self::Gamepad
        } else if k.eq_ignore_ascii_case("Pen") || k.eq_ignore_ascii_case("Stylus") {
            Self::Pen
        } else if k.eq_ignore_ascii_case("Trackpad") {
            Self::Trackpad
        } else {
            Self::Battery
        }
    }
}

/// 画一个设备图标。
///
/// `fill` 只对回退的电池字形生效（`(颜色, 0..=100)`），其它设备图标只画轮廓；
/// 轮廓/填充色由调用方按深浅色、低电量、离线状态选好。
#[allow(clippy::too_many_arguments)]
pub(crate) fn device_icon(
    cv: &mut Canvas,
    kind: DeviceIconKind,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    color: Rgb,
    fill: Option<(Rgb, u8)>,
) {
    if w < 6 || h < 5 {
        return;
    }
    match kind {
        DeviceIconKind::Mouse => draw_mouse(cv, x, y, w, h, color),
        DeviceIconKind::Keyboard => draw_keyboard(cv, x, y, w, h, color),
        DeviceIconKind::Headset => draw_headset(cv, x, y, w, h, color),
        DeviceIconKind::Gamepad => draw_gamepad(cv, x, y, w, h, color),
        DeviceIconKind::Pen => draw_pen(cv, x, y, w, h, color),
        DeviceIconKind::Trackpad => draw_trackpad(cv, x, y, w, h, color),
        DeviceIconKind::Battery => draw_battery_fallback(cv, x, y, w, h, color, fill),
    }
}

// ---------------------------------------------------------------------------
// 几何基础：全部用有符号距离场（负值在内部）→ coverage(margin)。

#[inline]
fn fw(w: i32) -> f32 {
    w as f32
}

#[inline]
fn fh(h: i32) -> f32 {
    h as f32
}

/// 轮廓线宽：随高度缩放（96 DPI 约 1.3px，200% 约 2.4px）。
#[inline]
fn stroke_w(h: i32) -> f32 {
    (fh(h) * 0.09).clamp(1.0, 2.4)
}

/// 圆角盒 SDF（中心 `cx/cy`，半宽高 `hx/hy`，圆角半径 `r`）。
#[inline]
fn rounded_box_sdf(px: f32, py: f32, cx: f32, cy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let r = r.min(hx).min(hy).max(0.0);
    let qx = (px - cx).abs() - (hx - r);
    let qy = (py - cy).abs() - (hy - r);
    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r
}

#[inline]
fn circle_sdf(px: f32, py: f32, cx: f32, cy: f32, r: f32) -> f32 {
    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - r
}

/// 点到线段的距离（胶囊/线段 SDF 的基础）。
#[inline]
fn segment_dist(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let len2 = vx * vx + vy * vy;
    let t = if len2 <= f32::EPSILON {
        0.0
    } else {
        (((px - ax) * vx + (py - ay) * vy) / len2).clamp(0.0, 1.0)
    };
    let qx = ax + vx * t;
    let qy = ay + vy * t;
    ((px - qx).powi(2) + (py - qy).powi(2)).sqrt()
}

/// 在给定像素范围里按 SDF 画轮廓（`half_stroke > 0`）或实心（`None`）。
#[allow(clippy::too_many_arguments)]
fn paint_sdf(
    cv: &mut Canvas,
    bx0: i32,
    by0: i32,
    bx1: i32,
    by1: i32,
    color: Rgb,
    half_stroke: Option<f32>,
    sdf: impl Fn(f32, f32) -> f32,
) {
    let x0 = bx0.max(0);
    let y0 = by0.max(0);
    let x1 = bx1.min(cv.w);
    let y1 = by1.min(cv.h);
    for py in y0..y1 {
        for px in x0..x1 {
            let d = sdf(px as f32 + 0.5, py as f32 + 0.5);
            let margin = match half_stroke {
                Some(hs) => hs - d.abs(),
                None => -d,
            };
            let cover = coverage(margin);
            if cover > 0 {
                cv.blend(px, py, color, cover);
            }
        }
    }
}

/// 线宽 `width` 的线段（圆头）。
#[allow(clippy::too_many_arguments)]
fn draw_line(
    cv: &mut Canvas,
    ax: f32,
    ay: f32,
    bx: f32,
    by: f32,
    width: f32,
    color: Rgb,
    bounds: (i32, i32, i32, i32),
) {
    let half = width * 0.5;
    paint_sdf(
        cv,
        bounds.0,
        bounds.1,
        bounds.2,
        bounds.3,
        color,
        None,
        |px, py| segment_dist(px, py, ax, ay, bx, by) - half,
    );
}

/// 实心圆点。
fn draw_dot(cv: &mut Canvas, cx: f32, cy: f32, r: f32, color: Rgb, bounds: (i32, i32, i32, i32)) {
    paint_sdf(
        cv,
        bounds.0,
        bounds.1,
        bounds.2,
        bounds.3,
        color,
        None,
        |px, py| circle_sdf(px, py, cx, cy, r),
    );
}

/// 圆角矩形（实心/轮廓共用）。
#[allow(clippy::too_many_arguments)]
fn draw_box(
    cv: &mut Canvas,
    cx: f32,
    cy: f32,
    hx: f32,
    hy: f32,
    r: f32,
    color: Rgb,
    half_stroke: Option<f32>,
    bounds: (i32, i32, i32, i32),
) {
    paint_sdf(
        cv,
        bounds.0,
        bounds.1,
        bounds.2,
        bounds.3,
        color,
        half_stroke,
        |px, py| rounded_box_sdf(px, py, cx, cy, hx, hy, r),
    );
}

fn bounds_of(x: i32, y: i32, w: i32, h: i32) -> (i32, i32, i32, i32) {
    (x, y, x + w, y + h)
}

// ---------------------------------------------------------------------------
// 各设备图标：所有形状都缩进至少 0.5px，保证抗锯齿边缘不越出图标盒子。

fn draw_mouse(cv: &mut Canvas, x: i32, y: i32, w: i32, h: i32, color: Rgb) {
    let (wf, hf) = (fw(w), fh(h));
    let s = stroke_w(h);
    let cx = x as f32 + wf * 0.5;
    let cy = y as f32 + hf * 0.5;
    // 竖向胶囊形鼠标身（描边）
    let hx = wf * 0.23 - s * 0.5;
    let hy = hf * 0.45 - s * 0.5;
    let b = bounds_of(x, y, w, h);
    draw_box(
        cv,
        cx,
        cy,
        hx,
        hy,
        hx.min(hy).min(wf * 0.22),
        color,
        Some(s * 0.5),
        b,
    );
    // 顶部纵向分缝（从上沿到机身中部）
    let top = cy - hy + s * 0.2;
    draw_line(cv, cx, top, cx, cy - hf * 0.04, s * 0.9, color, b);
    // 滚轮：顶部中间的小胶囊
    let wheel_w = wf * 0.11;
    let wheel_h = hf * 0.21;
    draw_box(
        cv,
        cx,
        y as f32 + hf * 0.31,
        wheel_w * 0.5,
        wheel_h * 0.5,
        wheel_w * 0.5,
        color,
        None,
        b,
    );
}

fn draw_keyboard(cv: &mut Canvas, x: i32, y: i32, w: i32, h: i32, color: Rgb) {
    let (wf, hf) = (fw(w), fh(h));
    let s = stroke_w(h);
    let b = bounds_of(x, y, w, h);
    let cx = x as f32 + wf * 0.5;
    // 键盘外框
    let hx = wf * 0.46 - s * 0.5;
    let hy = hf * 0.36 - s * 0.5;
    let cy = y as f32 + hf * 0.5;
    draw_box(cv, cx, cy, hx, hy, hf * 0.14, color, Some(s * 0.5), b);
    // 两排按键 + 底部空格键（实心小圆角块）
    let key_w = wf * 0.085;
    let key_h = hf * 0.085;
    let gap = wf * 0.125;
    let row1 = y as f32 + hf * 0.35;
    let row2 = y as f32 + hf * 0.52;
    for row in [row1, row2] {
        for i in 0..4 {
            let kx = cx + (i as f32 - 1.5) * gap;
            draw_box(
                cv,
                kx,
                row,
                key_w * 0.5,
                key_h * 0.5,
                key_h * 0.3,
                color,
                None,
                b,
            );
        }
    }
    // 空格键
    let space_y = y as f32 + hf * 0.69;
    draw_box(
        cv,
        cx,
        space_y,
        wf * 0.20,
        key_h * 0.55,
        key_h * 0.35,
        color,
        None,
        b,
    );
}

fn draw_headset(cv: &mut Canvas, x: i32, y: i32, w: i32, h: i32, color: Rgb) {
    let (wf, hf) = (fw(w), fh(h));
    let s = stroke_w(h);
    let b = bounds_of(x, y, w, h);
    let cx = x as f32 + wf * 0.5;
    let cy = y as f32 + hf * 0.54;
    let r = (wf * 0.34).min(hf * 0.40);
    // 头梁：上半圆弧（200°..340°）
    paint_sdf(cv, b.0, b.1, b.2, b.3, color, Some(s * 0.5), |px, py| {
        let dx = px - cx;
        let dy = py - cy;
        let dist = (dx * dx + dy * dy).sqrt();
        let deg = dy.atan2(dx).to_degrees().rem_euclid(360.0);
        if (190.0..=350.0).contains(&deg) {
            (dist - r).abs()
        } else {
            // 弧外区域给一个足够大的正距离，避免端点处被画出来
            1e3
        }
    });
    // 左右耳罩：实心圆角块
    let cup_hx = wf * 0.085;
    let cup_hy = hf * 0.19;
    let cup_y = y as f32 + hf * 0.68;
    draw_box(
        cv,
        cx - r,
        cup_y,
        cup_hx,
        cup_hy,
        cup_hx * 0.9,
        color,
        None,
        b,
    );
    draw_box(
        cv,
        cx + r,
        cup_y,
        cup_hx,
        cup_hy,
        cup_hx * 0.9,
        color,
        None,
        b,
    );
}

fn draw_gamepad(cv: &mut Canvas, x: i32, y: i32, w: i32, h: i32, color: Rgb) {
    let (wf, hf) = (fw(w), fh(h));
    let s = stroke_w(h);
    let b = bounds_of(x, y, w, h);
    let cx = x as f32 + wf * 0.5;
    let cy = y as f32 + hf * 0.47;
    // 轮廓 = 中间圆角盒 ∪ 左下/右下握把圆
    let hx = wf * 0.37 - s * 0.5;
    let hy = hf * 0.15 - s * 0.5;
    let grip_r = hf * 0.15;
    let grip_y = y as f32 + hf * 0.65;
    let left_cx = x as f32 + wf * 0.22;
    let right_cx = x as f32 + wf * 0.78;
    paint_sdf(cv, b.0, b.1, b.2, b.3, color, Some(s * 0.5), |px, py| {
        let body = rounded_box_sdf(px, py, cx, cy, hx, hy, hf * 0.14);
        let left = circle_sdf(px, py, left_cx, grip_y, grip_r);
        let right = circle_sdf(px, py, right_cx, grip_y, grip_r);
        body.min(left).min(right)
    });
    // 左侧十字方向键：两条细长的实心臂（笔画粗细固定按高度缩放）
    let dx = x as f32 + wf * 0.31;
    let dy = y as f32 + hf * 0.46;
    let t = hf * 0.045;
    let len_x = wf * 0.145;
    let len_y = hf * 0.19;
    draw_box(cv, dx, dy, len_x, t, t, color, None, b);
    draw_box(cv, dx, dy, t, len_y, t, color, None, b);
    // 右侧两颗按键
    draw_dot(
        cv,
        x as f32 + wf * 0.65,
        y as f32 + hf * 0.42,
        hf * 0.055,
        color,
        b,
    );
    draw_dot(
        cv,
        x as f32 + wf * 0.73,
        y as f32 + hf * 0.52,
        hf * 0.055,
        color,
        b,
    );
}

fn draw_pen(cv: &mut Canvas, x: i32, y: i32, w: i32, h: i32, color: Rgb) {
    let (wf, hf) = (fw(w), fh(h));
    let s = stroke_w(h);
    let b = bounds_of(x, y, w, h);
    let ax = x as f32 + wf * 0.30;
    let ay = y as f32 + hf * 0.74;
    let bx = x as f32 + wf * 0.72;
    let by = y as f32 + hf * 0.26;
    let radius = (wf * 0.13).min(hf * 0.21);
    let half = s * 0.5;
    // 斜向笔身轮廓（空心，便于看出是笔而不是一根实心棒）
    paint_sdf(cv, b.0, b.1, b.2, b.3, color, None, |px, py| {
        (segment_dist(px, py, ax, ay, bx, by) - radius).abs() - half
    });
    // 笔尖：右上端实心小圆点
    draw_dot(cv, bx, by, radius * 0.42, color, b);
    // 笔尖/笔帽的分界线（垂直于笔身）
    let len2 = ((bx - ax).powi(2) + (by - ay).powi(2)).sqrt();
    if len2 > f32::EPSILON {
        let ux = (bx - ax) / len2;
        let uy = (by - ay) / len2;
        let px = -uy;
        let py = ux;
        for t in [0.22, 0.74] {
            let mx = ax + (bx - ax) * t;
            let my = ay + (by - ay) * t;
            let rr = radius * 0.92;
            draw_line(
                cv,
                mx - px * rr,
                my - py * rr,
                mx + px * rr,
                my + py * rr,
                s * 0.8,
                color,
                b,
            );
        }
    }
}

fn draw_trackpad(cv: &mut Canvas, x: i32, y: i32, w: i32, h: i32, color: Rgb) {
    let (wf, hf) = (fw(w), fh(h));
    let s = stroke_w(h);
    let b = bounds_of(x, y, w, h);
    let cx = x as f32 + wf * 0.5;
    let cy = y as f32 + hf * 0.5;
    let hx = wf * 0.45 - s * 0.5;
    let hy = hf * 0.37 - s * 0.5;
    draw_box(cv, cx, cy, hx, hy, hf * 0.12, color, Some(s * 0.5), b);
    // 触控板下方的左右按键分界线
    let line_y = y as f32 + hf * 0.70;
    draw_line(
        cv,
        cx - hx + s * 0.6,
        line_y,
        cx + hx - s * 0.6,
        line_y,
        s * 0.85,
        color,
        b,
    );
}

fn draw_battery_fallback(
    cv: &mut Canvas,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    color: Rgb,
    fill: Option<(Rgb, u8)>,
) {
    // 比例与 `battery_glyph` 一致（外壳 + 右端正极端子 + 内部电量块），
    // 但所有坐标都按 SDF 自己画：外沿严格留在 `[x, x+w) x [y, y+h)` 内。
    let (wf, hf) = (fw(w), fh(h));
    let s = stroke_w(h);
    let b = bounds_of(x, y, w, h);
    let bx0 = x as f32 + 0.5;
    let by0 = y as f32 + 0.5;
    let bx1 = x as f32 + wf * 0.86 - 0.5;
    let by1 = y as f32 + hf - 0.5;
    let cx = (bx0 + bx1) * 0.5;
    let cy = (by0 + by1) * 0.5;
    let hx = ((bx1 - bx0) * 0.5 - s * 0.5).max(0.0);
    let hy = ((by1 - by0) * 0.5 - s * 0.5).max(0.0);
    let r = (hx.min(hy) * 0.55).max(0.5);
    draw_box(cv, cx, cy, hx, hy, r, color, Some(s * 0.5), b);

    // 正极端子：右侧小实心块，空间不够就省略（很小尺寸下避免越界）
    let tx0 = bx1 + 1.0;
    let tx1 = x as f32 + wf - 0.5;
    let tw = tx1 - tx0;
    if tw >= 1.0 {
        let th = (hy * 0.38).max(0.7);
        draw_box(
            cv,
            (tx0 + tx1) * 0.5,
            cy,
            tw * 0.5,
            th,
            (tw * 0.5).min(th * 0.5),
            color,
            None,
            b,
        );
    }

    let Some((fill_color, pct)) = fill else {
        return;
    };
    let pct = pct.min(100);
    if pct == 0 {
        return;
    }
    // 内部空腔：离描边中心线再缩 half_stroke + 0.6px
    let inset = s * 0.5 + 0.6;
    let fhx = hx - inset;
    let fhy = hy - inset;
    if fhx < 0.5 || fhy < 0.5 {
        return;
    }
    let full_w = fhx * 2.0;
    let fill_w = (full_w * pct as f32 / 100.0).max(2.0).min(full_w);
    let left = cx - fhx;
    draw_box(
        cv,
        left + fill_w * 0.5,
        cy,
        fill_w * 0.5,
        fhy,
        (fhy * 0.25).min(fill_w * 0.5).max(0.3),
        fill_color,
        None,
        b,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme;

    fn storage(w: i32, h: i32) -> Vec<u8> {
        vec![0u8; (w * h * 4) as usize]
    }

    fn px(buf: &[u8], w: i32, x: i32, y: i32) -> u32 {
        let o = ((y * w + x) * 4) as usize;
        (buf[o + 2] as u32) | ((buf[o + 1] as u32) << 8) | ((buf[o] as u32) << 16)
    }

    #[test]
    fn kind_mapping_is_case_insensitive_and_falls_back_to_battery() {
        assert_eq!(DeviceIconKind::from_kind("Mouse"), DeviceIconKind::Mouse);
        assert_eq!(
            DeviceIconKind::from_kind(" keyboard "),
            DeviceIconKind::Keyboard
        );
        assert_eq!(
            DeviceIconKind::from_kind("Headset"),
            DeviceIconKind::Headset
        );
        assert_eq!(
            DeviceIconKind::from_kind("Gamepad"),
            DeviceIconKind::Gamepad
        );
        assert_eq!(DeviceIconKind::from_kind("Pen"), DeviceIconKind::Pen);
        assert_eq!(
            DeviceIconKind::from_kind("Trackpad"),
            DeviceIconKind::Trackpad
        );
        for other in ["Unknown", "", "Speaker", "Watch"] {
            assert_eq!(DeviceIconKind::from_kind(other), DeviceIconKind::Battery);
        }
    }

    /// 每个图标都必须画进自己的盒子，且盒子外一个像素都不能动。
    #[test]
    fn device_icons_stay_inside_their_pixel_box() {
        let key = theme::rgb(0x50, 0x7B, 0x86);
        let col = theme::rgb(0xC9, 0x70, 0x70);
        let kinds = [
            DeviceIconKind::Mouse,
            DeviceIconKind::Keyboard,
            DeviceIconKind::Headset,
            DeviceIconKind::Gamepad,
            DeviceIconKind::Pen,
            DeviceIconKind::Trackpad,
            DeviceIconKind::Battery,
        ];
        for (w, h) in [(18, 14), (27, 21), (36, 28), (20, 18), (10, 8)] {
            for kind in kinds {
                let (cw, ch) = (w + 10, h + 10);
                let mut buf = storage(cw, ch);
                let mut cv = Canvas::new(buf.as_mut_ptr(), cw, ch);
                cv.clear(key);
                let fill = (kind == DeviceIconKind::Battery).then_some((col, 100));
                device_icon(&mut cv, kind, 5, 5, w, h, col, fill);
                let mut painted = 0;
                for y in 0..ch {
                    for x in 0..cw {
                        let inside = x >= 5 && x < 5 + w && y >= 5 && y < 5 + h;
                        if inside {
                            if px(&buf, cw, x, y) != key {
                                painted += 1;
                            }
                        } else {
                            assert_eq!(
                                px(&buf, cw, x, y),
                                key,
                                "{kind:?} {w}x{h} 在盒子外 ({x},{y}) 画了像素"
                            );
                        }
                    }
                }
                assert!(painted > 4, "{kind:?} {w}x{h} 几乎没画出内容: {painted}");
            }
        }
    }

    /// 每种设备图标应该彼此不同（否则形态 devices 就退化成一个形状）。
    #[test]
    fn each_device_kind_has_a_distinct_shape() {
        let key = theme::rgb(0x20, 0x20, 0x20);
        let col = theme::rgb(0xE6, 0xE6, 0xE9);
        let (w, h) = (18, 14);
        let kinds = [
            DeviceIconKind::Mouse,
            DeviceIconKind::Keyboard,
            DeviceIconKind::Headset,
            DeviceIconKind::Gamepad,
            DeviceIconKind::Pen,
            DeviceIconKind::Trackpad,
            DeviceIconKind::Battery,
        ];
        let mut renders: Vec<(DeviceIconKind, Vec<u8>)> = Vec::new();
        for kind in kinds {
            let mut buf = storage(w, h);
            let mut cv = Canvas::new(buf.as_mut_ptr(), w, h);
            cv.clear(key);
            let fill = (kind == DeviceIconKind::Battery).then_some((col, 65));
            device_icon(&mut cv, kind, 0, 0, w, h, col, fill);
            for other in &renders {
                assert_ne!(other.1, buf, "{kind:?} 与 {:?} 渲染完全相同", other.0);
            }
            renders.push((kind, buf));
        }
    }

    /// 电池回退：0% 只有空壳（无填充），100% 明显多出填充像素。
    #[test]
    fn fallback_battery_draws_level_fill() {
        let key = theme::rgb(0x20, 0x20, 0x20);
        let shell = theme::rgb(0xE6, 0xE6, 0xE9);
        let fill_col = theme::rgb(0x6F, 0xA9, 0x86);
        let count = |pct: u8| {
            let (w, h) = (18, 14);
            let mut buf = storage(w, h);
            let mut cv = Canvas::new(buf.as_mut_ptr(), w, h);
            cv.clear(key);
            device_icon(
                &mut cv,
                DeviceIconKind::Battery,
                0,
                0,
                w,
                h,
                shell,
                Some((fill_col, pct)),
            );
            (0..h)
                .flat_map(|y| (0..w).map(move |x| (x, y)))
                .filter(|&(x, y)| px(&buf, w, x, y) == fill_col)
                .count()
        };
        assert_eq!(count(0), 0, "0% 不能画填充");
        let low = count(10);
        let full = count(100);
        assert!(low > 0, "低电量也要有可见填充");
        assert!(full > low, "100% 填充必须多于 10%");
    }

    /// 抗锯齿：单色图标的边缘像素必须严格落在底色与图标色之间。
    #[test]
    fn outlined_icons_antialias_between_backdrop_and_color() {
        let key = theme::rgb(0x50, 0x7B, 0x86);
        let col = theme::rgb(0xE6, 0xC9, 0x70);
        let (w, h) = (18, 14);
        for kind in [
            DeviceIconKind::Mouse,
            DeviceIconKind::Keyboard,
            DeviceIconKind::Headset,
            DeviceIconKind::Gamepad,
            DeviceIconKind::Pen,
            DeviceIconKind::Trackpad,
        ] {
            let mut buf = storage(w, h);
            let mut cv = Canvas::new(buf.as_mut_ptr(), w, h);
            cv.clear(key);
            device_icon(&mut cv, kind, 0, 0, w, h, col, None);
            let byte = |c: u32, i: usize| match i {
                0 => ((c >> 16) & 0xFF) as u8,
                1 => ((c >> 8) & 0xFF) as u8,
                _ => (c & 0xFF) as u8,
            };
            for y in 0..h {
                for x in 0..w {
                    let o = ((y * w + x) * 4) as usize;
                    for i in 0..3 {
                        let v = buf[o + i];
                        let lo = byte(key, i).min(byte(col, i));
                        let hi = byte(key, i).max(byte(col, i));
                        assert!(
                            v >= lo && v <= hi,
                            "{kind:?} ({x},{y}) 通道{i}={v} 越界[{lo},{hi}]"
                        );
                    }
                    assert_eq!(buf[o + 3], 0xFF);
                }
            }
        }
    }

    /// 设备图标放大预览（按需运行，不显示窗口）：
    /// `cargo test --locked preview_device_icons -- --ignored`
    /// 输出 `target/device_icons_preview.bmp`（7 种图标 6x 放大图）。
    #[test]
    #[ignore]
    fn preview_device_icons() {
        let scale = 6;
        let (tw, th) = (18 * scale, 14 * scale);
        let kinds = [
            DeviceIconKind::Mouse,
            DeviceIconKind::Keyboard,
            DeviceIconKind::Headset,
            DeviceIconKind::Gamepad,
            DeviceIconKind::Pen,
            DeviceIconKind::Trackpad,
            DeviceIconKind::Battery,
        ];
        let key = theme::rgb(0x20, 0x20, 0x20);
        let col = theme::rgb(0xE6, 0xE6, 0xE9);
        let (w, h) = (tw + 16, kinds.len() as i32 * (th + 8) + 8);
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let mut cv = Canvas::new(buf.as_mut_ptr(), w, h);
        cv.clear(key);
        for (i, kind) in kinds.into_iter().enumerate() {
            let fill =
                (kind == DeviceIconKind::Battery).then_some((theme::rgb(0x6F, 0xA9, 0x86), 65));
            device_icon(&mut cv, kind, 8, 8 + i as i32 * (th + 8), tw, th, col, fill);
        }
        let path = std::path::Path::new("target").join("device_icons_preview.bmp");
        super::super::write_bmp(&path, w as u32, h as u32, &buf);
    }
}
