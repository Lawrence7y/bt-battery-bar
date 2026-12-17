//! 离屏预览导出（`#[cfg(test)]`，默认忽略、按需运行）。
//!
//! 不显示任何真实窗口、不创建 HWND、不写用户配置（`Settings::default()` +
//! 测试期禁止 `persist_settings` 写盘），只把真实的绘制函数画进内存 DIB 后
//! 导出 BMP 到 `target/offscreen/`。
//!
//! 调用方式：
//! ```text
//! cargo test --locked offscreen_preview -- --ignored --nocapture
//! ```
//! 输出文件（`target/offscreen/`）：
//! - `strip_devices_dark_96_zh.bmp`  设备图标形态，深色任务栏，96 DPI，中文
//! - `strip_devices_light_96_zh.bmp` 设备图标形态，浅色任务栏，96 DPI，中文
//! - `strip_devices_dark_144_zh.bmp` 设备图标形态，深色任务栏，144 DPI，中文
//! - `strip_text_dark_96_zh.bmp`     文字形态，深色任务栏，96 DPI，中文
//! - `strip_glyph_dark_96_zh.bmp`    电池字形形态，深色任务栏，96 DPI，中文
//! - `panel_dark_96_zh.bmp`          Fluent 详情面板，深色，96 DPI，中文
//! - `panel_light_96_zh.bmp`         Fluent 详情面板，浅色，96 DPI，中文
//! - `panel_dark_96_en.bmp`          Fluent 详情面板，深色，96 DPI，英文

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, HDC,
    HGDIOBJ, ReleaseDC, SelectObject,
};

use crate::draw::{bitmap_info_32bpp, write_bmp};
use crate::model::Device;
use crate::settings::{
    BatteryRecord, KnownDevice, STYLE_DEVICES, STYLE_GLYPH, STYLE_TEXT, Settings,
};
use crate::theme;

use super::panel::{PANEL_RADIUS, now_unix};
use super::{App, StripLayout};

#[allow(clippy::field_reassign_with_default)]
fn demo_app(dpi: i32, light: bool, style: &str) -> Arc<App> {
    let now = now_unix();
    let mut cfg = Settings::default();
    cfg.strip_style = style.to_string();
    cfg.show_offline = true;
    // 演示数据里的离线手柄与一台“消失但已记住”的键盘，用来展示离线历史。
    cfg.battery_history.insert(
        "aa:bb:cc:00:00:04".into(),
        BatteryRecord {
            battery: 65,
            at: now.saturating_sub(300),
        },
    );
    cfg.battery_history.insert(
        "aa:bb:cc:00:00:99".into(),
        BatteryRecord {
            battery: 88,
            at: now.saturating_sub(7_200),
        },
    );
    cfg.known_devices.push(KnownDevice {
        address: "AA:BB:CC:00:00:99".into(),
        name: "Remembered Keyboard".into(),
        kind: "Keyboard".into(),
    });
    let app = App::with_settings(cfg);
    app.silence_persistence_for_tests();
    app.enable_demo_data();
    app.dpi.store(dpi, Ordering::Relaxed);
    app.theme_key.store(
        if light {
            theme::rgb(0xF3, 0xF3, 0xF3)
        } else {
            theme::FALLBACK_KEY
        },
        Ordering::Relaxed,
    );
    app.recreate_fonts();
    app
}

fn cleanup(app: &App) {
    unsafe {
        let _ = DeleteObject(HGDIOBJ(app.name_font().0));
        let _ = DeleteObject(HGDIOBJ(app.value_font().0));
    }
}

/// 真实窗口有圆角 region 裁剪；离屏位图没有窗口 region，按同样的圆角
/// 把角落像素替换成任务栏底色，使截图与真实显示一致（硬边，同 SetWindowRgn）。
fn mask_rounded_corners(buf: &mut [u8], w: i32, h: i32, radius: f32, backdrop: theme::Rgb) {
    let (br, bg, bb) = (
        (backdrop & 0xFF) as u8,
        ((backdrop >> 8) & 0xFF) as u8,
        ((backdrop >> 16) & 0xFF) as u8,
    );
    let r = radius.max(0.0).min(w as f32 * 0.5).min(h as f32 * 0.5);
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let hx = w as f32 * 0.5;
    let hy = h as f32 * 0.5;
    let hx_in = (hx - r).max(0.0);
    let hy_in = (hy - r).max(0.0);
    for y in 0..h {
        for x in 0..w {
            let fx = x as f32 + 0.5 - cx;
            let fy = y as f32 + 0.5 - cy;
            let qx = fx.abs() - hx_in;
            let qy = fy.abs() - hy_in;
            let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
            if d > 0.0 {
                let o = ((y * w + x) * 4) as usize;
                if o + 3 < buf.len() {
                    buf[o] = bb;
                    buf[o + 1] = bg;
                    buf[o + 2] = br;
                    buf[o + 3] = 0xFF;
                }
            }
        }
    }
}

fn capture_pixels(w: i32, h: i32, draw: impl FnOnce(HDC)) -> Vec<u8> {
    let mut out = vec![0u8; (w.max(0) * h.max(0) * 4) as usize];
    if w <= 0 || h <= 0 {
        return out;
    }
    unsafe {
        let screen = GetDC(HWND::default());
        let md = CreateCompatibleDC(screen);
        let bmi = bitmap_info_32bpp(w, h);
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(md, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(md);
            let _ = ReleaseDC(HWND::default(), screen);
            return out;
        };
        let old = SelectObject(md, HGDIOBJ(dib.0));
        draw(md);
        let src = std::slice::from_raw_parts(bits as *const u8, out.len());
        out.copy_from_slice(src);
        let _ = SelectObject(md, old);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(md);
        let _ = ReleaseDC(HWND::default(), screen);
    }
    out
}

fn render_strip(path: &Path, app: &App) {
    let layout: StripLayout = app.compute_layout();
    let w = layout.width.max(80);
    let h = app.metrics().sc(48).max(24);
    *app.layout.lock().unwrap() = layout;
    let buf = capture_pixels(w, h, |dc| app.paint_strip_dc(dc, w, h));
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    write_bmp(path, w as u32, h as u32, &buf);
}

fn render_panel(path: &Path, app: &App) {
    let devices: Vec<Device> = app.panel_devices();
    let (w, h) = app.measure_panel(&devices);
    let mut buf = capture_pixels(w, h, |dc| app.paint_panel_dc(dc, w, h));
    let radius = app.metrics().st(PANEL_RADIUS) as f32;
    mask_rounded_corners(&mut buf, w, h, radius, app.theme().key);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    write_bmp(path, w as u32, h as u32, &buf);
}

#[test]
#[ignore = "离屏预览导出：cargo test --locked offscreen_preview -- --ignored --nocapture"]
fn offscreen_preview_exports_strip_and_panel_screenshots() {
    let out = PathBuf::from("target").join("offscreen");
    let mut written: Vec<PathBuf> = Vec::new();

    crate::i18n::with_lang(true, || {
        {
            let app = demo_app(96, false, STYLE_DEVICES);
            let p = out.join("strip_devices_dark_96_zh.bmp");
            render_strip(&p, &app);
            written.push(p);
            cleanup(&app);
        }
        {
            let app = demo_app(96, true, STYLE_DEVICES);
            let p = out.join("strip_devices_light_96_zh.bmp");
            render_strip(&p, &app);
            written.push(p);
            cleanup(&app);
        }
        {
            let app = demo_app(144, false, STYLE_DEVICES);
            let p = out.join("strip_devices_dark_144_zh.bmp");
            render_strip(&p, &app);
            written.push(p);
            cleanup(&app);
        }
        {
            let app = demo_app(96, false, STYLE_TEXT);
            let p = out.join("strip_text_dark_96_zh.bmp");
            render_strip(&p, &app);
            written.push(p);
            cleanup(&app);
        }
        {
            let app = demo_app(96, false, STYLE_GLYPH);
            let p = out.join("strip_glyph_dark_96_zh.bmp");
            render_strip(&p, &app);
            written.push(p);
            cleanup(&app);
        }
        {
            let app = demo_app(96, false, STYLE_DEVICES);
            let p = out.join("panel_dark_96_zh.bmp");
            render_panel(&p, &app);
            written.push(p);
            cleanup(&app);
        }
        {
            let app = demo_app(96, true, STYLE_DEVICES);
            let p = out.join("panel_light_96_zh.bmp");
            render_panel(&p, &app);
            written.push(p);
            cleanup(&app);
        }
    });

    crate::i18n::with_lang(false, || {
        let app = demo_app(96, false, STYLE_DEVICES);
        let p = out.join("panel_dark_96_en.bmp");
        render_panel(&p, &app);
        written.push(p);
        cleanup(&app);
    });

    for p in &written {
        println!("offscreen preview: {}", p.display());
    }
}
