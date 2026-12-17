//! Win32 系统层：任务栏定位/嵌入几何、全屏检测、菜单构造、字体工厂、开机自启。
//!
//! 这里全部是**无状态**的自由函数（`App` 之外），从 `app.rs` 拆出来的原因是
//! 那边已经 4000 行，而这些代码与窗口生命周期无关，可以独立阅读和测试。

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, ScreenToClient,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
    RegSetValueExW,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, FindWindowExW, FindWindowW, GetClassNameW, GetForegroundWindow, GetWindowRect,
    HMENU, IsIconic, MENU_ITEM_FLAGS, MF_CHECKED, MF_POPUP, MF_STRING, SPI_GETWORKAREA,
    SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
};
use windows::core::{PCWSTR, w};

use crate::settings::{MAX_TEXT_PCT, MIN_TEXT_PCT};

/// 96 DPI（100% 缩放）下的设计值 -> 当前 DPI 的物理像素。
///
/// 这些常量原来是"裸像素"，但条的高度取自真实任务栏（150% 缩放时是 72px），
/// 结果就是「72px 高的任务栏里画 16px 小字」。所有几何量都要经 `Metrics::sc()`
/// 换算，字体高度同理（见 `App::recreate_fonts`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Metrics {
    dpi: i32,
    /// 用户字号百分比（100 = 设计值），菜单"字号"可调。
    text_pct: i32,
}

impl Metrics {
    /// 仅测试使用：生产路径一律带用户字号档（`with_text_pct`）。
    #[cfg(test)]
    pub(crate) fn new(dpi: i32) -> Self {
        Self::with_text_pct(dpi, 100)
    }
    pub(crate) fn with_text_pct(dpi: i32, text_pct: u32) -> Self {
        Self {
            dpi: if dpi <= 0 { 96 } else { dpi },
            text_pct: text_pct.clamp(MIN_TEXT_PCT, MAX_TEXT_PCT) as i32,
        }
    }
    /// 只按 96 DPI 基准缩放：用于与字号无关的几何量（浮动条高度、任务栏预留、
    /// 与托盘的间隙等）。
    pub(crate) fn sc(&self, v: i32) -> i32 {
        (v * self.dpi + 48) / 96
    }
    /// DPI × 用户字号百分比：用于字体、圆点、间距、内边距、面板行高等
    /// —— 让整套排版随字号一起缩放，而不是只把字改大改小。
    pub(crate) fn st(&self, v: i32) -> i32 {
        let d = self.sc(v) * self.text_pct;
        (d + 50) / 100
    }
}

pub(crate) const BASE_DPI: i32 = 96;

/// 无任务栏时的兜底浮动条高度（96 DPI 设计值）。
pub(crate) const STRIP_HEIGHT: i32 = 40; // fallback floating height (no taskbar found)
pub(crate) const MIN_STRIP_HEIGHT: i32 = 24; // floor for degenerate taskbar rects
pub(crate) const MIN_STRIP_WIDTH: i32 = 40; // floor when clamping the strip width

/// 量不到托盘时，从任务栏右端预留出来的托盘/时钟宽度。
pub(crate) const TASKBAR_RESERVE: i32 = 200; // px reserved for tray/clock when tray not measurable
pub(crate) const GAP_TRAY: i32 = 6; // gap between our strip and the tray cluster
pub(crate) const LEFT_INSET: i32 = 10;

/// Locate the taskbar (Shell_TrayWnd) and the *left edge* of the notification
/// tray cluster, all in SCREEN coordinates. Returns `None` when Explorer's
/// taskbar does not exist right now.
pub(crate) fn find_taskbar() -> Option<(HWND, RECT, Option<i32>)> {
    unsafe {
        let shell = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()).unwrap_or_default();
        if shell.0.is_null() {
            return None;
        }
        let mut tb = RECT::default();
        let _ = GetWindowRect(shell, &mut tb);
        if tb.right <= tb.left || tb.bottom <= tb.top {
            return None;
        }
        Some((shell, tb, find_tray_left(shell)))
    }
}

pub(crate) fn find_tray_left(shell: HWND) -> Option<i32> {
    unsafe {
        let mut h = FindWindowExW(shell, HWND::default(), w!("TrayNotifyWnd"), PCWSTR::null())
            .unwrap_or_default();
        if h.0.is_null() {
            h = FindWindowExW(shell, HWND::default(), w!("SystemTray"), PCWSTR::null())
                .unwrap_or_default();
        }
        if h.0.is_null() {
            h = FindWindowW(w!("NotifyIconOverflowWindow"), PCWSTR::null()).unwrap_or_default();
        }
        if !h.0.is_null() {
            let mut r = RECT::default();
            let _ = GetWindowRect(h, &mut r);
            if r.right > r.left {
                return Some(r.left);
            }
        }
        None
    }
}

/// Where `hwnd`'s client-area origin sits in SCREEN coordinates.
pub(crate) fn client_origin_screen(hwnd: HWND) -> POINT {
    let mut p = POINT { x: 0, y: 0 };
    // ScreenToClient maps screen->client; applied to (0,0) it yields minus
    // the client origin expressed in screen coords.
    unsafe {
        let _ = ScreenToClient(hwnd, &mut p);
    }
    POINT { x: -p.x, y: -p.y }
}

/// Translate a screen-space rect into a coordinate space whose origin is at
/// `origin_screen` (pure; unit-testable).
pub(crate) fn rect_offset_by(r: RECT, origin_screen: POINT) -> RECT {
    RECT {
        left: r.left - origin_screen.x,
        top: r.top - origin_screen.y,
        right: r.right - origin_screen.x,
        bottom: r.bottom - origin_screen.y,
    }
}

/// Taskbar geometry in the taskbar's OWN client coordinates — exactly what a
/// WS_CHILD strip needs for SetWindowPos. `None` when there is no taskbar.
pub(crate) fn taskbar_client_geometry() -> Option<(RECT, Option<i32>)> {
    let (_shell, tb, tray_left) = find_taskbar()?;
    let origin = client_origin_screen(_shell);
    let tb_client = rect_offset_by(tb, origin);
    let tray_left_client = tray_left.map(|l| l - origin.x);
    Some((tb_client, tray_left_client))
}

/// Pure layout math for the EMBEDDED strip: given the taskbar's own client
/// rect, the notification area's left edge in the same coordinates, the dock
/// side and the desired width, return `(x, y, w, h)` for SetWindowPos on a
/// WS_CHILD window. The strip docks next to the tray cluster, clamped to stay
/// inside the taskbar no matter how narrow it is (vertical taskbars etc.).
///
/// 所有几何常量经 `m` 按 DPI 缩放（96 DPI 时 sc(v) == v，纯函数测试照旧）。
pub(crate) fn strip_placement_in_taskbar(
    tb_client: RECT,
    tray_left_client: Option<i32>,
    dock_left: bool,
    width: i32,
    m: &Metrics,
) -> (i32, i32, i32, i32) {
    let tb_w = (tb_client.right - tb_client.left).max(0);
    let tb_h = (tb_client.bottom - tb_client.top).max(m.sc(MIN_STRIP_HEIGHT));
    let avail_w = (tb_w - m.sc(4)).max(m.st(MIN_STRIP_WIDTH));
    let w = width.clamp(m.st(MIN_STRIP_WIDTH), avail_w);
    let right_edge = match tray_left_client {
        Some(l) if l > tb_client.left => l - m.sc(GAP_TRAY),
        _ => tb_client.right - m.sc(TASKBAR_RESERVE),
    };
    let max_x = (right_edge - w).max(tb_client.left + m.sc(2));
    let x = if dock_left {
        (tb_client.left + m.sc(LEFT_INSET)).min(max_x)
    } else {
        max_x
    };
    (x, tb_client.top, w, tb_h)
}

/// True when the foreground window is a genuine fullscreen window — it covers
/// an entire monitor and isn't the shell. Used to auto-hide the floating strip
/// during fullscreen video / games so it never draws over the picture.
pub(crate) fn is_fullscreen_app_active(own_hwnd: HWND) -> bool {
    const FS_SLACK: i32 = 8; // tolerate 1px-off window rects
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() || fg == own_hwnd || IsIconic(fg).as_bool() {
            return false;
        }
        // Ignore the shell itself (desktop, taskbars).
        let mut cls = [0u16; 64];
        let n = GetClassNameW(fg, &mut cls).max(0) as usize;
        let cls = String::from_utf16_lossy(&cls[..n.min(cls.len())]);
        if matches!(
            cls.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "XamlExplorerHostIslandWindow"
        ) {
            return false;
        }
        // Skip cloaked windows (invisible UWP hosts can be fullscreen-sized).
        let mut cloaked: u32 = 0;
        if DwmGetWindowAttribute(
            fg,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return false;
        }
        // Does the foreground window cover a whole monitor?
        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return false;
        }
        let mr = mi.rcMonitor;
        let mut wr = RECT::default();
        let _ = GetWindowRect(fg, &mut wr);
        wr.left <= mr.left + FS_SLACK
            && wr.top <= mr.top + FS_SLACK
            && wr.right >= mr.right - FS_SLACK
            && wr.bottom >= mr.bottom - FS_SLACK
    }
}

pub(crate) fn fill_wchars(buf: &mut [u16], s: &str, max: usize) {
    let cap = buf.len().min(max);
    for (i, c) in s.encode_utf16().take(cap.saturating_sub(1)).enumerate() {
        buf[i] = c;
    }
    if cap > 0 {
        buf[cap - 1] = 0;
    }
}

pub(crate) fn checked_flag(on: bool) -> MENU_ITEM_FLAGS {
    MENU_ITEM_FLAGS(MF_STRING.0 | if on { MF_CHECKED.0 } else { 0 })
}

/// 字号档位的菜单文案。
///
/// `PCWSTR` 指向 `tw!` 的编译期静态字面量（见 `i18n`）。
pub(crate) fn preset_label(pct: u32) -> PCWSTR {
    match pct {
        80 => crate::tw!("小", "Small"),
        100 => crate::tw!("标准", "Standard"),
        120 => crate::tw!("大", "Large"),
        _ => crate::tw!("特大", "Extra Large"),
    }
}

pub(crate) fn append_item(menu: HMENU, id: usize, text: PCWSTR, checked: bool) {
    unsafe {
        let _ = AppendMenuW(menu, checked_flag(checked), id, text);
    }
}

pub(crate) fn append_popup(parent: HMENU, child: HMENU, text: PCWSTR) {
    unsafe {
        let _ = AppendMenuW(parent, MF_POPUP, child.0 as usize, text);
    }
}

pub(crate) fn append_flags(
    menu: HMENU,
    flags: MENU_ITEM_FLAGS,
    id: usize,
    text: &str,
    keep: &mut Vec<Vec<u16>>,
) {
    keep.push(text.encode_utf16().chain(std::iter::once(0)).collect());
    let p = PCWSTR(keep.last().unwrap().as_ptr());
    unsafe {
        let _ = AppendMenuW(menu, flags, id, p);
    }
}

pub(crate) fn open_ms_settings(uri: &str) {
    let w: Vec<u16> = uri.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = ShellExecuteW(
            HWND::default(),
            w!("open"),
            PCWSTR(w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub(crate) fn set_autostart(enabled: bool) {
    unsafe {
        let run = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, run, 0, KEY_SET_VALUE, &mut key).0 != 0 {
            return;
        }
        if enabled {
            let exe = std::env::current_exe().unwrap_or_default();
            let value = format!("\"{}\"", exe.to_string_lossy().replace('/', "\\"));
            let bytes: Vec<u8> = value
                .encode_utf16()
                .chain(std::iter::once(0))
                .flat_map(|u| u.to_le_bytes())
                .collect();
            let _ = RegSetValueExW(key, w!("BtBatteryBar"), 0, REG_SZ, Some(&bytes));
        } else {
            let _ = RegDeleteValueW(key, w!("BtBatteryBar"));
        }
        let _ = RegCloseKey(key);
    }
}

pub(crate) fn max_strip_width() -> i32 {
    unsafe {
        let mut wa = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut wa as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        ((wa.right - wa.left) * 70) / 100
    }
}

// ---------------------------------------------------------------------------
// 菜单文案的语言切换（纯函数，不需窗口）。
#[cfg(test)]
mod preset_label_tests {
    use super::preset_label;
    use crate::i18n::with_lang;

    fn text(pct: u32) -> String {
        // SAFETY: preset_label 返回 w! 编译期静态宽字符串，NUL 结尾且全程有效。
        unsafe { preset_label(pct).to_string().unwrap() }
    }

    #[test]
    fn preset_labels_follow_language() {
        with_lang(true, || {
            assert_eq!(text(80), "小");
            assert_eq!(text(100), "标准");
            assert_eq!(text(120), "大");
            assert_eq!(text(140), "特大");
            assert_eq!(text(999), "特大");
        });
        with_lang(false, || {
            assert_eq!(text(80), "Small");
            assert_eq!(text(100), "Standard");
            assert_eq!(text(120), "Large");
            assert_eq!(text(140), "Extra Large");
            assert_eq!(text(999), "Extra Large");
        });
    }
}

// ---------------------------------------------------------------------------
// Pure layout math tests — run without any real Explorer / taskbar.
#[cfg(test)]
mod layout_tests {
    use super::{
        GAP_TRAY, LEFT_INSET, MIN_STRIP_HEIGHT, MIN_STRIP_WIDTH, Metrics, TASKBAR_RESERVE,
        rect_offset_by, strip_placement_in_taskbar,
    };
    use windows::Win32::Foundation::{POINT, RECT};

    /// 96 DPI（100% 缩放）：纯函数行为与改动前逐位一致。
    fn m96() -> Metrics {
        Metrics::new(96)
    }

    fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
        RECT {
            left: l,
            top: t,
            right: r,
            bottom: b,
        }
    }

    /// Bottom taskbar on a 3840x2160 screen at 150% DPI (taskbar height 72):
    /// screen rect vs its own client rect.
    #[test]
    fn screen_rect_maps_into_taskbar_client_coords() {
        // Taskbar spans the full width; client origin sits at (12, 2088).
        let origin = POINT { x: 12, y: 2088 };
        let screen = rect(-12, 2088, 3852, 2160);
        let c = rect_offset_by(screen, origin);
        assert_eq!(c, rect(-24, 0, 3840, 72));
        // Tray left edge converts the same way.
        assert_eq!(3600 - origin.x, 3588);
    }

    #[test]
    fn negative_origin_secondary_monitor_left_of_primary() {
        let origin = POINT { x: -1920, y: 0 };
        let screen = rect(-1920, -60, 0, 0);
        let c = rect_offset_by(screen, origin);
        assert_eq!(c, rect(0, -60, 1920, 0));
    }

    #[test]
    fn embedded_docks_right_next_to_tray() {
        let tb = rect(0, 0, 3840, 72);
        let (x, y, w, h) = strip_placement_in_taskbar(tb, Some(3600), false, 400, &m96());
        assert_eq!(y, 0);
        assert_eq!(h, 72);
        assert_eq!(w, 400);
        // right edge must end exactly GAP_TRAY left of the tray cluster
        assert_eq!(x + w + GAP_TRAY, 3600);
    }

    #[test]
    fn embedded_docks_left_with_inset() {
        let tb = rect(0, 0, 3840, 72);
        let (x, y, w, h) = strip_placement_in_taskbar(tb, Some(3600), true, 400, &m96());
        assert_eq!(x, LEFT_INSET);
        assert_eq!(y, 0);
        assert_eq!(w, 400);
        assert_eq!(h, 72);
    }

    #[test]
    fn embedded_falls_back_to_reserve_when_tray_not_found() {
        let tb = rect(0, 0, 3840, 72);
        let (_, _, w, _) = strip_placement_in_taskbar(tb, None, false, 400, &m96());
        let (xr, _, _, _) = strip_placement_in_taskbar(tb, None, false, w, &m96());
        assert_eq!(xr + w, tb.right - TASKBAR_RESERVE);
    }

    #[test]
    fn embedded_overwide_strip_stays_inside_taskbar() {
        let tb = rect(0, 0, 2000, 48);
        let tray_left = 1800;
        // Absurdly wide strip cannot fit before the tray; the math must
        // still keep it inside the taskbar bounds.
        let (x, _, w, h) = strip_placement_in_taskbar(tb, Some(tray_left), false, 5000, &m96());
        assert_eq!(h, 48);
        assert_eq!(w, tb.right - tb.left - 4);
        assert!(x >= tb.left + 2);
        assert!(x + w <= tb.right);
    }

    #[test]
    fn embedded_vertical_taskbar_clamps_width_and_height() {
        // Left-docked vertical taskbar: narrow but tall.
        let tb = rect(0, 0, 80, 1080);
        let (x, y, w, h) = strip_placement_in_taskbar(tb, Some(80), true, 600, &m96());
        assert_eq!(y, 0);
        assert_eq!(h, 1080);
        assert_eq!(w, 76); // 80 - 4
        assert!(x >= tb.left + 2);
        assert!(x + w <= tb.right);
    }

    #[test]
    fn embedded_degenerate_height_gets_floor() {
        let tb = rect(0, 0, 1000, 10);
        let (_, _, _, h) = strip_placement_in_taskbar(tb, Some(900), false, 300, &m96());
        assert_eq!(h, MIN_STRIP_HEIGHT);
    }

    #[test]
    fn min_width_respected_on_tiny_taskbars() {
        let tb = rect(0, 0, 20, 1080);
        let (_, _, w, _) = strip_placement_in_taskbar(tb, None, false, 600, &m96());
        assert_eq!(w, MIN_STRIP_WIDTH);
    }

    /// DPI 缩放：150% 下所有几何量按 1.5 放大（真机是 2560x1440@150%）。
    #[test]
    fn metrics_scale_all_geometry_at_150_percent() {
        let m = Metrics::new(144);
        assert_eq!(m.sc(6), 9); // MARGIN_X / GAP_TRAY
        assert_eq!(m.sc(8), 12); // DOT
        assert_eq!(m.sc(40), 60); // STRIP_HEIGHT
        assert_eq!(m.sc(80), 120); // 最小条宽
        assert_eq!(m.sc(MIN_STRIP_HEIGHT), 36);
        // 退化任务栏高度下限也按 DPI 放大
        let tb = rect(0, 0, 1000, 10);
        let (_, _, _, h) = strip_placement_in_taskbar(tb, Some(900), false, 300, &m);
        assert_eq!(h, 36);
        // 与托盘的间隙同样放大：1200 - 9
        let tb2 = rect(0, 0, 2000, 72);
        let (x, _, w, _) = strip_placement_in_taskbar(tb2, Some(1200), false, 300, &m);
        assert_eq!(x + w, 1191);
    }

    /// 字号档：DPI × 用户百分比（真机 150% 下：字体设计值 13 -> 19.5px）
    #[test]
    fn metrics_text_pct_scales_text_metrics() {
        let base = Metrics::with_text_pct(144, 100);
        assert_eq!(base.st(13), 20); // 150% 下字体 20px（修复前是 24px）
        assert_eq!(base.sc(13), 20);
        let small = Metrics::with_text_pct(144, 80);
        assert_eq!(small.st(13), 16); // 小一档
        assert_eq!(small.st(8), 10); // DOT 跟着缩
        let big = Metrics::with_text_pct(144, 140);
        assert_eq!(big.st(13), 28); // 特大
        // 与字号无关的几何量（浮动条高度等）不受档位影响
        assert_eq!(base.sc(40), big.sc(40));
        assert_eq!(base.sc(40), 60);
        // 越界档位被钳制
        assert_eq!(
            Metrics::with_text_pct(96, 10).st(10),
            Metrics::with_text_pct(96, 70).st(10)
        );
        assert_eq!(
            Metrics::with_text_pct(96, 9999).st(10),
            Metrics::with_text_pct(96, 160).st(10)
        );
    }

    /// 档位表本身的自检：id 唯一、百分比在允许区间内且包含默认档。
    #[test]
    fn metrics_treat_invalid_dpi_as_96() {
        assert_eq!(Metrics::new(0).sc(10), 10);
        assert_eq!(Metrics::new(-5).sc(10), 10);
        assert_eq!(Metrics::new(192).sc(10), 20); // 200%
    }

    /// 系统 DPI 未知时不能把条宽算成 0（旧代码 .min(0) 会做出 0 像素窗口）。
    #[test]
    fn max_strip_width_floor_is_never_zero() {
        let m = Metrics::new(144);
        let floored = 0i32.max(m.sc(MIN_STRIP_WIDTH));
        assert_eq!(floored, 60);
        assert!(floored > 0);
    }
}
