//! 像素绘制层：GDI 文字 + 手写抗锯齿几何（点、圆角矩形、电池字形）与 BMP 导出。
//!
//! 全部是纯函数 / 只持有目标位图指针的 `Canvas`，不依赖 `App` 状态，因此能直接
//! 对一块内存做单元测试（`canvas_tests`）：圆形边缘的覆盖率、字形不越界这类问题
//! 在有窗口的环境里几乎无法稳定复现。

use windows::Win32::Foundation::{COLORREF, SIZE};
use windows::Win32::Graphics::Gdi::HDC;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateFontW, GetTextExtentPoint32W, HFONT, SetBkMode,
    SetTextColor, TRANSPARENT, TextOutW,
};

use windows::core::w;

use crate::model::Snapshot;
use crate::theme;

mod devices;
pub(crate) use devices::{DeviceIconKind, device_icon};

// ---------------------------------------------------------------------------
/// 32bpp top-down DIB 头。
///
/// 条、溢出面板和截图三处都用同一块内存：GDI 负责抗锯齿文字，我们直接写像素
/// 负责抗锯齿图形（GDI 的 Ellipse / RoundRect 都是硬边的）。
/// 抽成函数只是因为这三处原先各自重复了同样的六个字段赋值。
pub(crate) fn bitmap_info_32bpp(w: i32, h: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down：y 随内存递增
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        bmiColors: [unsafe { std::mem::zeroed() }],
    }
}

pub(crate) fn create_font(height: i32, weight: i32) -> HFONT {
    unsafe {
        CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1, // DEFAULT_CHARSET
            0, // OUT_DEFAULT_PRECIS
            0, // CLIP_DEFAULT_PRECIS
            // 灰度抗锯齿。色键色已经改成任务栏底色，边缘与任务栏底色混合，
            // 不会再有品红毛边 —— 从前的 NONANTIALIASED(硬边) + 8 向描边
            // 才是"字糊"的真正来源。
            4, // ANTIALIASED_QUALITY
            0, // DEFAULT_PITCH
            w!("Segoe UI"),
        )
    }
}

/// 单次抗锯齿文字绘制，**没有描边**。对比度来自任务栏明暗采样出的 `color`。
pub(crate) fn draw_text(dc: HDC, x: i32, y: i32, s: &str, color: theme::Rgb) {
    if s.is_empty() {
        return;
    }
    unsafe {
        let wcs: Vec<u16> = s.encode_utf16().collect();
        let _ = SetBkMode(dc, TRANSPARENT);
        let _ = SetTextColor(dc, COLORREF(color));
        let _ = TextOutW(dc, x, y, &wcs);
    }
}

/// 条上的文字：先铺一层 1px 软阴影，再画抗锯齿文字。
///
/// `shade` 是 `theme::Theme::shadow` —— 已按底色预混成不透明色，所以直接画就是
/// "对底色做 alpha 合成"的效果：干净任务栏上和底色几乎一样（隐形），壁纸透出来的
/// 花底上则把字托起来。区别于旧版的满强度描边：文字本身是抗锯齿的，阴影只有约 44%。
pub(crate) fn draw_text_soft(dc: HDC, x: i32, y: i32, s: &str, fg: theme::Rgb, shade: theme::Rgb) {
    if s.is_empty() {
        return;
    }
    unsafe {
        let wcs: Vec<u16> = s.encode_utf16().collect();
        let _ = SetBkMode(dc, TRANSPARENT);
        let _ = SetTextColor(dc, COLORREF(shade));
        for (dx, dy) in [
            (-1, -1),
            (0, -1),
            (1, -1),
            (-1, 0),
            (1, 0),
            (-1, 1),
            (0, 1),
            (1, 1),
        ] {
            let _ = TextOutW(dc, x + dx, y + dy, &wcs);
        }
        let _ = SetTextColor(dc, COLORREF(fg));
        let _ = TextOutW(dc, x, y, &wcs);
    }
}

// ---------------------------------------------------------------------------
/// 32bpp top-down DIB 上的抗锯齿几何画笔。
///
/// 条是抠色窗口：底色 = 色键色 = 任务栏底色。图形边缘按覆盖度与底色混合后，
/// 要么正好等于底色（被色键抠掉），要么就是"图形叠在任务栏上"该有的样子。
/// 这是抠色窗口里唯一不会出毛边的抗锯齿做法。
pub(crate) struct Canvas {
    bits: *mut u8, // BGRA, top-down, stride = w * 4
    w: i32,
    h: i32,
}

impl Canvas {
    pub(crate) fn new(bits: *mut u8, w: i32, h: i32) -> Self {
        Self { bits, w, h }
    }

    pub(crate) fn clear(&mut self, color: theme::Rgb) {
        if self.bits.is_null() || self.w <= 0 || self.h <= 0 {
            return;
        }
        // theme::Rgb 是 COLORREF（低字节 = R），而 32bpp DIB 的内存序是 BGRA。
        let r = (color & 0xFF) as u8;
        let g = ((color >> 8) & 0xFF) as u8;
        let b = ((color >> 16) & 0xFF) as u8;
        for y in 0..self.h {
            let row = self.row(y);
            for px in row.as_chunks_mut::<4>().0 {
                px[0] = b;
                px[1] = g;
                px[2] = r;
                px[3] = 0xFF;
            }
        }
    }

    pub(crate) fn row(&mut self, y: i32) -> &mut [u8] {
        let stride = (self.w as usize) * 4;
        unsafe { std::slice::from_raw_parts_mut(self.bits.add(y as usize * stride), stride) }
    }

    /// 把 `color` 按覆盖度 `cover`（0..=255）叠到已有像素上。
    pub(crate) fn blend(&mut self, x: i32, y: i32, color: theme::Rgb, cover: u32) {
        if self.bits.is_null() || x < 0 || y < 0 || x >= self.w || y >= self.h || cover == 0 {
            return;
        }
        let cover = cover.min(255);
        let inv = 255 - cover;
        // 内存序 BGRA（COLORREF 是 R 在低字节，正好相反）
        let ch = [
            ((color >> 16) & 0xFF), // B
            ((color >> 8) & 0xFF),  // G
            (color & 0xFF),         // R
        ];
        let row = self.row(y);
        let o = (x as usize) * 4;
        for i in 0..3 {
            row[o + i] = ((ch[i] * cover + (row[o + i] as u32) * inv + 127) / 255) as u8;
        }
        row[o + 3] = 0xFF; // 色键合成不看 alpha
    }

    /// 实心圆（状态点）。
    pub(crate) fn disc(&mut self, cx: f32, cy: f32, rad: f32, color: theme::Rgb) {
        let rad = rad.max(0.5);
        let x0 = (cx - rad - 1.0).floor() as i32;
        let y0 = (cy - rad - 1.0).floor() as i32;
        let x1 = (cx + rad + 1.0).ceil() as i32;
        let y1 = (cy + rad + 1.0).ceil() as i32;
        for y in y0..y1 {
            for x in x0..x1 {
                let fx = x as f32 + 0.5;
                let fy = y as f32 + 0.5;
                let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt() - rad;
                self.blend(x, y, color, coverage(-d));
            }
        }
    }

    /// 圆角矩形：`stroke <= 0.0` 表示实心，否则画 `stroke` 像素宽（居中）的描边。
    ///
    /// 参数数量刻意与几何描述一一对应（x/y/w/h/r/stroke/color）：包成一个结构体
    /// 只会把调用点变得更啰嗦，对可读性没有帮助。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn rounded_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        stroke: f32,
        color: theme::Rgb,
    ) {
        if self.bits.is_null() || w <= 0.0 || h <= 0.0 {
            return;
        }
        // 描边必须落在**像素中心线**上：1px 描边若压在像素边界（整数坐标）上，
        // 会被劈成相邻两列各 50%，看起来又虚又脏。实心则相反 —— 边界落在整数
        // （像素边界）上才是干净的一列。
        let (x, y) = if stroke > 0.0 {
            (x + 0.5, y + 0.5)
        } else {
            (x, y)
        };
        let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        let hx = (w * 0.5 - r).max(0.0);
        let hy = (h * 0.5 - r).max(0.0);
        let pad = 0.5 + stroke.abs() * 0.5 + 1.0;
        let x0 = (x - pad).floor() as i32;
        let y0 = (y - pad).floor() as i32;
        let x1 = (x + w + pad).ceil() as i32;
        let y1 = (y + h + pad).ceil() as i32;
        for py in y0..y1 {
            for px in x0..x1 {
                let fx = px as f32 + 0.5;
                let fy = py as f32 + 0.5;
                // IQ 的 rounded-box SDF（b = 半宽高）
                let qx = (fx - cx).abs() - hx;
                let qy = (fy - cy).abs() - hy;
                let d =
                    (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
                let cover = if stroke <= 0.0 {
                    coverage(-d)
                } else {
                    coverage(stroke * 0.5 - d.abs())
                };
                self.blend(px, py, color, cover);
            }
        }
    }
}

/// 像素中心到图形边界的"内侧余量" → 覆盖度 0..=255（0.5 处正好半覆盖）。
pub(crate) fn coverage(margin: f32) -> u32 {
    let a = (margin + 0.5).clamp(0.0, 1.0);
    (a * 255.0 + 0.5) as u32
}

/// 迷你电池字形（形态「图标」）：圆角外壳描边 + 正极端子 + 内部填充块。
/// `fill = None` 表示空槽 —— 离线，或设备没有开放电量服务。
pub(crate) fn battery_glyph(
    cv: &mut Canvas,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    shell: theme::Rgb,
    fill: Option<(theme::Rgb, u8)>,
) {
    if w < 4 || h < 4 {
        return;
    }
    // 全部取整：只有宽高是整数，四条边才会同时落在像素中心线上（配合下面
    // rounded_rect 对描边的 +0.5 对齐），1px 外壳才是一条实线而不是两列半透明。
    let wf = (w as f32).round();
    let hf = (h as f32).round();
    let body = (wf * 0.84).round().max(4.0).min(wf); // 右侧留给正极端子
    let stroke = if h >= 15 { 2.0 } else { 1.0 };
    let radius = (hf * 0.28).max(1.5);

    cv.rounded_rect(x as f32, y as f32, body, hf, radius, stroke, shell);

    // 正极端子必须落在传入的宽 w 之内：旧写法用 `wf - body` 再隔 1px，
    // 最右一列会画到 x+w（越过图标盒子），与相邻电量文字/下一个设备的
    // 热区重叠。这里按剩余空间截断。
    let term_x = body + 1.0;
    let term = wf - term_x;
    if term >= 1.0 {
        let th = (hf * 0.4).round().max(2.0);
        cv.rounded_rect(
            x as f32 + term_x,
            y as f32 + (hf - th) * 0.5,
            term,
            th,
            term * 0.4,
            0.0,
            shell,
        );
    }

    let Some((color, pct)) = fill else { return };
    let inset = stroke + 1.0;
    let fw_max = (body - inset * 2.0 - 1.0).floor().max(1.0);
    let fh = (hf - inset * 2.0).floor();
    if fw_max < 1.0 || fh < 1.0 {
        return;
    }
    let pct = pct.min(100) as f32;
    if pct <= 0.0 {
        return;
    }
    // 有电就至少画 1px，免得 3% 看起来和 0% 一模一样
    let fw = (fw_max * pct / 100.0).round().max(1.0).min(fw_max);
    cv.rounded_rect(x as f32 + inset, y as f32 + inset, fw, fh, 1.0, 0.0, color);
}

pub(crate) fn text_size(dc: HDC, s: &str) -> (i32, i32) {
    unsafe {
        let buf: Vec<u16> = s.encode_utf16().collect();
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &buf, &mut size);
        (size.cx, size.cy)
    }
}

pub(crate) fn value_text(d: &crate::model::Device) -> String {
    match d.current_battery() {
        Some(v) => format!("{v}%"),
        None if d.connected => "?".to_string(),
        None => "--".to_string(),
    }
}

pub(crate) fn worst_battery(snap: &Snapshot) -> Option<u8> {
    snap.devices
        .iter()
        .filter_map(|d| d.current_battery())
        .min()
}

/// Write a top-down BGRA buffer as a BMP file (rows reversed for bottom-up layout).
pub(crate) fn write_bmp(path: &std::path::Path, w: u32, h: u32, bgra_top_down: &[u8]) {
    use std::io::Write;
    let row_stride = w as usize * 4;
    if bgra_top_down.len() < row_stride * h as usize {
        return;
    }
    let file_size = 54 + bgra_top_down.len();
    let mut data = Vec::with_capacity(file_size);
    data.extend_from_slice(b"BM");
    data.extend_from_slice(&(file_size as u32).to_le_bytes());
    data.extend_from_slice(&0u16.to_le_bytes());
    data.extend_from_slice(&0u16.to_le_bytes());
    data.extend_from_slice(&54u32.to_le_bytes());
    // BITMAPINFOHEADER
    data.extend_from_slice(&40u32.to_le_bytes());
    data.extend_from_slice(&w.to_le_bytes());
    data.extend_from_slice(&h.to_le_bytes());
    data.extend_from_slice(&1u16.to_le_bytes());
    data.extend_from_slice(&32u16.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes());
    data.extend_from_slice(&(bgra_top_down.len() as u32).to_le_bytes());
    data.extend_from_slice(&0i32.to_le_bytes());
    data.extend_from_slice(&0i32.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes());
    for row in (0..h as usize).rev() {
        let start = row * row_stride;
        data.extend_from_slice(&bgra_top_down[start..start + row_stride]);
    }
    if let Ok(mut f) = std::fs::File::create(path) {
        let _ = f.write_all(&data);
    }
}

// ---------------------------------------------------------------------------
// 抗锯齿画布的纯像素测试：不碰任何真实窗口/DC，直接写一块内存。
#[cfg(test)]
mod canvas_tests {
    use super::{Canvas, battery_glyph, coverage};
    use crate::theme;

    fn storage(w: i32, h: i32) -> Vec<u8> {
        vec![0u8; (w * h * 4) as usize]
    }

    /// 内存是 BGRA，换算回 theme::Rgb（COLORREF：R 在低字节）。
    fn px(buf: &[u8], w: i32, x: i32, y: i32) -> u32 {
        let o = ((y * w + x) * 4) as usize;
        (buf[o + 2] as u32) | ((buf[o + 1] as u32) << 8) | ((buf[o] as u32) << 16)
    }

    #[test]
    fn strip_and_tray_only_use_live_percentages() {
        let mut d = crate::model::Device {
            name: "耳机".into(),
            address: "A".into(),
            is_le: true,
            connected: false,
            battery: Some(1),
            status: "offline",
            kind: "Headset",
        };
        assert_eq!(super::value_text(&d), "--");
        let mut snap = crate::model::Snapshot::default();
        snap.devices.push(d.clone());
        d.connected = true;
        d.battery = None;
        assert_eq!(super::value_text(&d), "?");
        snap.devices.push(d.clone());
        assert_eq!(super::worst_battery(&snap), None);
        d.battery = Some(64);
        snap.devices.push(d.clone());
        assert_eq!(super::worst_battery(&snap), Some(64));
        d.battery = Some(0);
        assert_eq!(super::value_text(&d), "0%");
    }

    #[test]
    fn coverage_is_half_at_the_boundary() {
        assert_eq!(coverage(0.0), 128);
        assert_eq!(coverage(0.5), 255);
        assert_eq!(coverage(-0.5), 0);
        assert_eq!(coverage(9.0), 255);
        assert_eq!(coverage(-9.0), 0);
    }

    #[test]
    fn clear_paints_the_backdrop_everywhere() {
        let (w, h) = (8, 6);
        let mut buf = storage(w, h);
        // 故意用非灰底色：R≠B 才查得出通道写反（灰色底色会把 bug 掩盖掉）
        let key = theme::rgb(0x50, 0x7B, 0x86);
        let mut cv = Canvas::new(buf.as_mut_ptr(), w, h);
        cv.clear(key);
        assert_ne!((key & 0xFF), ((key >> 16) & 0xFF), "测试前提：R != B");
        for y in 0..h {
            for x in 0..w {
                assert_eq!(px(&buf, w, x, y), key, "({x},{y}) 必须是底色");
            }
        }
    }

    /// 1px 描边必须整列落在像素上。压在像素边界上会被劈成相邻两列各 50%，
    /// 视觉上就是"虚、脏"的细线 —— 电池外壳必须避免这种情况。
    #[test]
    fn one_pixel_stroke_lands_on_a_single_pixel_column() {
        let (w, h) = (40, 30);
        let mut buf = storage(w, h);
        let key = theme::rgb(0x50, 0x7B, 0x86);
        let col = theme::rgb(0xC9, 0x70, 0x70);
        let mut cv = Canvas::new(buf.as_mut_ptr(), w, h);
        cv.clear(key);
        cv.rounded_rect(10.0, 10.0, 20.0, 10.0, 3.0, 1.0, col);
        assert_eq!(px(&buf, w, 10, 15), col, "左边线应整列满覆盖在 x=10 上");
        assert_eq!(px(&buf, w, 9, 15), key, "相邻列不该被劈掉一半");
        assert_eq!(px(&buf, w, 11, 15), key, "描边内部是空的");
        // 右边线同样对齐（宽 20 为整数 → 两条边同时落在像素中心线）
        assert_eq!(px(&buf, w, 30, 15), col, "右边线应整列满覆盖在 x=30 上");
        assert_eq!(px(&buf, w, 31, 15), key);
    }

    /// 抗锯齿的核心不变量：边缘像素必须**严格落在底色与图形色之间**。
    /// 越界 = 出现毛边（旧实现的品红毛边就是这么来的）。
    #[test]
    fn antialiased_edges_stay_between_backdrop_and_color() {
        let (w, h) = (32, 32);
        let mut buf = storage(w, h);
        let key = theme::rgb(0x50, 0x7B, 0x86); // 非灰：通道写反会立刻出界
        let col = theme::rgb(0x6F, 0xA9, 0x86);
        let mut cv = Canvas::new(buf.as_mut_ptr(), w, h);
        cv.clear(key);
        cv.disc(16.5, 16.5, 7.0, col);

        // 内存序 BGRA ↔ COLORREF（R 在低字节）的对应关系
        let byte = |c: theme::Rgb, i: usize| match i {
            0 => ((c >> 16) & 0xFF) as u8, // B
            1 => ((c >> 8) & 0xFF) as u8,  // G
            _ => (c & 0xFF) as u8,         // R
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
                        "({x},{y}) 字节{i}={v} 超出底色[{lo},{hi}] → 毛边"
                    );
                }
                assert_eq!(buf[o + 3], 0xFF, "色键合成不看 alpha，但应保持不透明");
            }
        }
        // 圆心是纯图形色；离远的角落仍是底色（= 被色键抠掉的部分）
        assert_eq!(px(&buf, w, 16, 16), col);
        assert_eq!(px(&buf, w, 0, 0), key);
        // 回归：R/B 一旦写反，抠色色键就对不上，整条会变成一块不透明色板
        assert_eq!(
            px(&buf, w, 0, 10),
            key,
            "底色必须与色键逐位相同，否则背景抠不掉"
        );
    }

    /// 图标形态的电池字形：壳 + 填充要画出来，字形以外一个像素都不能动。
    #[test]
    fn battery_glyph_draws_inside_its_box_only() {
        let (w, h) = (40, 24);
        let mut buf = storage(w, h);
        // 非灰底色：通道写反时 "框外仍是底色" 会立刻失败
        let key = theme::rgb(0x50, 0x7B, 0x86);
        let col = theme::rgb(0x6F, 0xA9, 0x86);
        let mut cv = Canvas::new(buf.as_mut_ptr(), w, h);
        cv.clear(key);
        battery_glyph(&mut cv, 10, 6, 17, 10, col, Some((col, 100)));

        assert_eq!(px(&buf, w, 0, 0), key, "字形框外不能有像素");
        assert_eq!(px(&buf, w, 39, 23), key, "字形框外不能有像素");
        let mut painted = 0;
        for y in 6..16 {
            for x in 10..30 {
                if px(&buf, w, x, y) != key {
                    painted += 1;
                }
            }
        }
        assert!(painted > 30, "字形应该被画出来，实际着色像素 {painted}");

        // 空槽（离线 / 无电量服务）只有外壳，内部仍是底色
        let mut buf2 = storage(w, h);
        let mut cv2 = Canvas::new(buf2.as_mut_ptr(), w, h);
        cv2.clear(key);
        battery_glyph(&mut cv2, 10, 6, 17, 10, col, None);
        assert_eq!(px(&buf2, w, 17, 10), key, "fill=None 时内部必须留空");
    }
}
