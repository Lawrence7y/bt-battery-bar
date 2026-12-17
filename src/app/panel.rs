//! Fluent 风格的设备详情面板：数据装配、配色、绘制与窗口消息。
//!
//! 面板从主菜单「设备详情…」和条上的 `+N` 打开；它是独立的 `WS_POPUP` 卡片，
//! 尺寸始终夹在鼠标所在显示器的工作区内，行数超过可用高度时用滚轮滚动。
//! 所有行数据都由 `detail_rows()` 一次性装配：实时设备按
//! `Settings::filter_for_strip` 的固定/手动/自然顺序排序，消失但已记住的设备
//! 按设置（`show_offline` / 隐藏列表）补回；离线设备只读取 `last_battery`
//! 历史用于文字标注，绝不改写 `Device.battery`、低电量提醒或托盘实时值。

use std::sync::atomic::Ordering;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, CreateRoundRectRgn, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, EndPaint, HDC, HGDIOBJ, InvalidateRect, PAINTSTRUCT, ROP_CODE,
    SelectObject, SetBkColor, SetBkMode, SetWindowRgn, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, GetClientRect, GetWindowRect, IDC_ARROW, IsWindowVisible,
    LoadCursorW, RegisterClassExW, SW_HIDE, SW_SHOWNA, SWP_NOACTIVATE, SWP_NOZORDER,
    SetForegroundWindow, SetWindowPos, ShowWindow, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN,
    WM_KILLFOCUS, WM_LBUTTONUP, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WNDCLASS_STYLES,
    WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::draw::{
    Canvas, DeviceIconKind, bitmap_info_32bpp, device_icon, draw_text, text_size, value_text,
};
use crate::model::Device;
use crate::settings::Settings;
use crate::theme::{self, Rgb, Theme};
use crate::winsys::GAP_TRAY;

use super::{App, fit_name, popup_position, row_index_at};

// 96 DPI 设计值；全部经 Metrics::st() 随 DPI 与字号档缩放。
const PANEL_WIDTH: i32 = 340;
const PANEL_HEADER_H: i32 = 44;
const PANEL_ROW_H: i32 = 60;
const PANEL_PAD_X: i32 = 14;
const PANEL_PAD_BOTTOM: i32 = 10;
const PANEL_ICON_W: i32 = 20;
const PANEL_ICON_H: i32 = 18;
const PANEL_ICON_GAP: i32 = 12;
const PANEL_BAR_H: i32 = 4;
const PANEL_SCROLL_W: i32 = 6;
pub(super) const PANEL_RADIUS: i32 = 10;
const PANEL_VALUE_GAP: i32 = 10;
/// 行内三个基线的设计位置（相对行顶）。
const ROW_NAME_CY: i32 = 16;
const ROW_BAR_Y: i32 = 31;
const ROW_STATUS_CY: i32 = 46;

// ---------------------------------------------------------------------------
// 纯数据 / 纯几何：不碰窗口与 GDI，便于单元测试。

/// 详情面板的一行：设备本身 + 仅离线时展示的最近一次在线电量历史。
#[derive(Clone, Debug)]
pub(super) struct DetailRow {
    pub device: Device,
    /// `(电量, Unix 秒时间戳)`；只在 `!device.connected` 时用于“上次 …”。
    pub last: Option<(u8, u64)>,
}

pub(super) fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Elapsed {
    JustNow,
    Minutes(u64),
    Hours(u64),
    Days(u64),
}

pub(super) fn elapsed_bucket(secs: u64) -> Elapsed {
    if secs < 60 {
        Elapsed::JustNow
    } else if secs < 3600 {
        Elapsed::Minutes(secs / 60)
    } else if secs < 86_400 {
        Elapsed::Hours(secs / 3600)
    } else {
        Elapsed::Days(secs / 86_400)
    }
}

pub(super) fn elapsed_text(secs: u64) -> String {
    match elapsed_bucket(secs) {
        Elapsed::JustNow => crate::i18n::tr("刚刚", "just now").to_string(),
        Elapsed::Minutes(n) => format!("{n} {}", crate::i18n::tr("分钟前", "min ago")),
        Elapsed::Hours(n) => format!("{n} {}", crate::i18n::tr("小时前", "h ago")),
        Elapsed::Days(n) => format!("{n} {}", crate::i18n::tr("天前", "d ago")),
    }
}

/// “上次 65% · 5 分钟前” / "Last 65% · 5 min ago"。
pub(super) fn last_battery_text(pct: u8, at: u64, now: u64) -> String {
    let secs = now.saturating_sub(at);
    format!(
        "{} {}% · {}",
        crate::i18n::tr("上次", "Last"),
        pct.min(100),
        elapsed_text(secs)
    )
}

/// 悬停提示文本：在线设备保持原有 `hover_text`；离线设备把历史记录以
/// “上次 65% · 5 分钟前”追加在后面（只在悬停/详情面板出现，不进入数据模型）。
pub(super) fn hover_with_history(device: &Device, last: Option<(u8, u64)>, now: u64) -> String {
    let base = device.hover_text();
    if device.connected {
        return base;
    }
    match last {
        Some((pct, at)) => format!("{base} · {}", last_battery_text(pct, at, now)),
        None => base,
    }
}

fn detail_status_text(row: &DetailRow, now: u64) -> String {
    if row.device.connected {
        if row.device.current_battery().is_none() {
            crate::i18n::tr("已连接，暂无电量数据", "Connected, no battery data").to_string()
        } else {
            crate::i18n::tr("已连接", "Connected").to_string()
        }
    } else {
        let base = crate::i18n::tr("已离线", "Offline");
        match row.last {
            Some((pct, at)) => format!("{base} · {}", last_battery_text(pct, at, now)),
            None => base.to_string(),
        }
    }
}

/// 已知设备目录里的 `kind` 是 `String`，而 `Device.kind` 是 `&'static str`。
/// 这里把它归一化到数据模型已有的几个固定类型；未知一律 `Unknown`。
fn canonical_kind(kind: &str) -> &'static str {
    let k = kind.trim();
    if k.eq_ignore_ascii_case("Mouse") {
        "Mouse"
    } else if k.eq_ignore_ascii_case("Keyboard") {
        "Keyboard"
    } else if k.eq_ignore_ascii_case("Headset") || k.eq_ignore_ascii_case("Headphones") {
        "Headset"
    } else if k.eq_ignore_ascii_case("Gamepad") || k.eq_ignore_ascii_case("Controller") {
        "Gamepad"
    } else if k.eq_ignore_ascii_case("Pen") || k.eq_ignore_ascii_case("Stylus") {
        "Pen"
    } else if k.eq_ignore_ascii_case("Trackpad") {
        "Trackpad"
    } else {
        "Unknown"
    }
}

/// 面板的完整设备集合：实时设备 + 已记住但当前不在快照里的设备。
/// 合成设备的 `battery` 永远是 `None`（历史电量只从 `last_battery` 取），
/// 然后统一交给 `filter_for_strip` 完成隐藏过滤、`show_offline` 过滤与
/// 固定/手动/自然排序。
fn combined_panel_devices(live: &[Device], cfg: &Settings) -> Vec<Device> {
    let mut all = live.to_vec();
    for known in &cfg.known_devices {
        // 旧版本把前行者 X87 的 USB 有线口存成了幽灵设备（见 settings 同款过滤）。
        if known
            .address
            .to_ascii_uppercase()
            .contains(crate::hid::X87_WIRED_PID_MARKER)
        {
            continue;
        }
        if all
            .iter()
            .any(|d| d.address.eq_ignore_ascii_case(&known.address))
        {
            continue;
        }
        all.push(Device {
            name: known.name.clone(),
            address: known.address.clone(),
            is_le: false,
            connected: false,
            battery: None,
            status: "offline",
            kind: canonical_kind(&known.kind),
        });
    }
    cfg.filter_for_strip(&all)
}

/// 把面板尺寸夹进工作区（至少 1px），避免高 DPI / 小屏 / 很多设备时越界。
pub(super) fn fit_panel_size(need_w: i32, need_h: i32, area_w: i32, area_h: i32) -> (i32, i32) {
    let w = need_w.max(1).min(area_w.max(1));
    let h = need_h.max(1).min(area_h.max(1));
    (w, h)
}

/// 滚轮滚动：正 delta 向上、负 delta 向下；按 120 的整数倍走行，夹在
/// `[0, total - capacity]`。
pub(super) fn scroll_first(current: i32, delta: i32, capacity: usize, total: usize) -> i32 {
    let max_first = total.saturating_sub(capacity) as i32;
    if max_first <= 0 || delta == 0 {
        return current.clamp(0, max_first);
    }
    let steps = (delta.unsigned_abs() / 120).max(1) as i32;
    let direction = if delta > 0 { -steps } else { steps };
    (current + direction).clamp(0, max_first)
}

/// 面板失焦时是否需要关闭；菜单（TrackPopupMenu）打开期间不能关，
/// 否则右键菜单和面板会互相吞掉。
pub(super) fn should_close_on_killfocus(menu_open: bool) -> bool {
    !menu_open
}

// ---------------------------------------------------------------------------
// 配色：跟随条背后的任务栏明暗（`Theme::light`），而不是写死深色卡片。

#[derive(Clone, Copy, Debug)]
pub(super) struct PanelPalette {
    pub bg: Rgb,
    pub border: Rgb,
    pub divider: Rgb,
    pub track: Rgb,
    pub theme: Theme,
}

impl PanelPalette {
    pub(super) fn from_strip(strip: &Theme) -> Self {
        let (bg, border, divider, track) = if strip.light {
            // Fluent light：浅色卡片 + 细描边
            (
                theme::rgb(0xF3, 0xF3, 0xF3),
                theme::rgb(0xE0, 0xE0, 0xE0),
                theme::rgb(0xE3, 0xE3, 0xE3),
                theme::rgb(0xDD, 0xDD, 0xDD),
            )
        } else {
            // Fluent dark：接近 Win11 深色 flyout 的卡片
            (
                theme::rgb(0x2B, 0x2B, 0x2B),
                theme::rgb(0x3D, 0x3D, 0x3D),
                theme::rgb(0x3A, 0x3A, 0x3A),
                theme::rgb(0x4A, 0x4A, 0x4A),
            )
        };
        Self {
            bg,
            border,
            divider,
            track,
            theme: Theme::from_key(bg),
        }
    }

    pub(super) fn icon_color(&self, d: &Device, low_alert: u8) -> Rgb {
        self.theme
            .accent(d.connected, d.current_battery(), low_alert)
    }

    pub(super) fn value_color(&self, d: &Device, low_alert: u8) -> Rgb {
        match d.current_battery() {
            Some(v) if v <= low_alert => self.theme.state_low,
            Some(_) => self.theme.fg,
            None => self.theme.fg_dim,
        }
    }

    pub(super) fn bar_color(&self, d: &Device, low_alert: u8) -> Rgb {
        match d.current_battery() {
            Some(v) if v <= low_alert => self.theme.state_low,
            Some(v) if v <= 50 => self.theme.state_mid,
            Some(_) => self.theme.state_ok,
            None => self.theme.state_off,
        }
    }
}

// ---------------------------------------------------------------------------
// 窗口生命周期 / 消息

impl App {
    /// 完整详情行（含离线历史）。
    fn detail_rows(&self) -> Vec<DetailRow> {
        let live = self.live_devices();
        let cfg = self.settings.lock().unwrap();
        let mut devices = combined_panel_devices(&live, &cfg);
        cfg.apply_display_names(&mut devices);
        devices
            .into_iter()
            .map(|device| {
                let last = if device.connected {
                    None
                } else {
                    cfg.last_battery(&device.address)
                };
                DetailRow { device, last }
            })
            .collect()
    }

    /// 兼容旧调用点 / 测试：面板里显示的设备列表（不含历史元数据）。
    #[allow(dead_code)]
    pub(super) fn panel_devices(&self) -> Vec<Device> {
        self.detail_rows().into_iter().map(|r| r.device).collect()
    }

    pub(super) fn toggle_panel(&self) {
        if self.panel_hwnd.load(Ordering::Relaxed) != 0
            && unsafe { IsWindowVisible(HWND(self.panel_hwnd.load(Ordering::Relaxed) as _)) }
                .as_bool()
        {
            self.hide_panel();
        } else {
            self.show_panel();
        }
    }

    pub(super) fn show_panel(&self) {
        let hwnd = self.ensure_panel();
        if hwnd.0.is_null() {
            return;
        }
        self.panel_first.store(0, Ordering::Relaxed);
        self.panel_rows.lock().unwrap().clear();
        self.size_and_paint_panel();
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNA);
            // 只有用户主动从菜单 / +N 打开面板时才激活它：这样 Esc 能关闭、
            // 滚轮能滚到面板。后台刷新/重绘绝不调用 SetForegroundWindow，
            // 不会去抢其它程序的焦点。
            let _ = SetForegroundWindow(hwnd);
        }
    }

    pub(super) fn hide_panel(&self) {
        let h = self.panel_hwnd.load(Ordering::Relaxed);
        if h != 0 {
            unsafe {
                let _ = ShowWindow(HWND(h as _), SW_HIDE);
            }
        }
    }

    fn ensure_panel(&self) -> HWND {
        let existing = self.panel_hwnd.load(Ordering::Relaxed);
        if existing != 0 {
            return HWND(existing as _);
        }
        unsafe {
            let class_name = w!("BtBatteryBarPanel");
            let hinst = HINSTANCE(GetModuleHandleW(PCWSTR::null()).unwrap().0);
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: WNDCLASS_STYLES(0),
                lpfnWndProc: Some(panel_wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: windows::Win32::UI::WindowsAndMessaging::HICON::default(),
                hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default(),
                hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH::default(),
                lpszMenuName: PCWSTR::null(),
                lpszClassName: class_name,
                hIconSm: windows::Win32::UI::WindowsAndMessaging::HICON::default(),
            };
            // ERROR_CLASS_ALREADY_EXISTS on second call is fine.
            let _ = RegisterClassExW(&wc);
            // 不再用色键（有品红毛边）也不分层：圆角由 SetWindowRgn 裁出来，
            // 窗口内容始终是不透明卡片。
            let ex = windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(
                WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0,
            );
            // For a WS_POPUP window this parameter is the *owner*, not the
            // parent — the panel must stay an independent top-level popup,
            // never a taskbar/strip child. When the strip itself is an
            // embedded WS_CHILD it cannot be an owner, so pass none.
            let owner = if self.embedded.load(Ordering::Relaxed) {
                HWND::default()
            } else {
                self.hwnd()
            };
            let hwnd = CreateWindowExW(
                ex,
                class_name,
                w!("BtBatteryBarPanel"),
                WS_POPUP,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                1,
                1,
                owner,
                windows::Win32::UI::WindowsAndMessaging::HMENU::default(),
                hinst,
                None,
            );
            match hwnd {
                Ok(h) => {
                    self.panel_hwnd.store(h.0 as i64, Ordering::Relaxed);
                    h
                }
                Err(_) => HWND::default(),
            }
        }
    }

    /// Resize the panel to fit its rows and repaint (also re-anchors it just
    /// above the strip). 尺寸始终夹到工作区内；行数放不下时由 paint_panel
    /// 计算容量并启用滚轮滚动。
    pub(super) fn size_and_paint_panel(&self) {
        let hwnd = HWND(self.panel_hwnd.load(Ordering::Relaxed) as _);
        if hwnd.0.is_null() {
            return;
        }
        let Some(wa) = self.popup_area() else { return };
        let rows = self.detail_rows();
        let (need_w, need_h) = self.measure_panel_rows(rows.len());
        let (w, h) = fit_panel_size(need_w, need_h, wa.right - wa.left, wa.bottom - wa.top);
        unsafe {
            let mut sr = RECT::default();
            let _ = GetWindowRect(self.hwnd(), &mut sr);
            let (x, y) = popup_position(wa, sr, sr.right - w, w, h, self.metrics().sc(GAP_TRAY));
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                x,
                y,
                w,
                h,
                windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(
                    SWP_NOZORDER.0 | SWP_NOACTIVATE.0,
                ),
            );
            apply_rounded_region(hwnd, w, h, self.metrics().st(PANEL_RADIUS));
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    fn measure_panel_rows(&self, rows: usize) -> (i32, i32) {
        let m = self.metrics();
        let h =
            m.st(PANEL_HEADER_H) + rows.max(1) as i32 * m.st(PANEL_ROW_H) + m.st(PANEL_PAD_BOTTOM);
        (m.st(PANEL_WIDTH), h)
    }

    #[allow(dead_code)]
    pub(super) fn measure_panel(&self, devices: &[Device]) -> (i32, i32) {
        self.measure_panel_rows(devices.len())
    }

    fn panel_capacity_for_height(&self, h: i32) -> usize {
        let m = self.metrics();
        let avail = h - m.st(PANEL_HEADER_H) - m.st(PANEL_PAD_BOTTOM);
        (avail / m.st(PANEL_ROW_H).max(1)).max(1) as usize
    }

    /// 当前实际绘制的某一行（用 `panel_rows` 里记录的地址）。
    fn panel_address_at(&self, y: i32) -> Option<String> {
        let m = self.metrics();
        let rows = self.panel_rows.lock().unwrap();
        row_index_at(y, m.st(PANEL_HEADER_H), m.st(PANEL_ROW_H), rows.len())
            .and_then(|i| rows.get(i).cloned())
    }

    pub(super) fn paint_panel(&self, hwnd: HWND) {
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            self.paint_panel_dc(hdc, rc.right.max(1), rc.bottom.max(1));
            let _ = EndPaint(hwnd, &ps);
        }
    }

    /// 把详情面板真正画进 `hdc`（尺寸 `w x h`）。
    /// 真实绘制传 window DC；离屏预览测试传内存 DC。
    pub(super) fn paint_panel_dc(&self, hdc: HDC, w: i32, h: i32) {
        unsafe {
            let md = CreateCompatibleDC(hdc);
            let bmi = bitmap_info_32bpp(w, h);
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let dib = match CreateDIBSection(md, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) => b,
                Err(_) => {
                    let _ = DeleteDC(md);
                    return;
                }
            };
            let oldbmp = SelectObject(md, HGDIOBJ(dib.0));

            let strip_theme = self.theme();
            let pal = PanelPalette::from_strip(&strip_theme);
            let mut cv = Canvas::new(bits as *mut u8, w, h);
            cv.clear(pal.bg);
            let _ = SetBkMode(md, TRANSPARENT);
            let _ = SetBkColor(md, COLORREF(pal.bg));

            let low_alert = self.settings.lock().unwrap().low_battery_alert;
            let rows = self.detail_rows();
            let now = now_unix();
            let m = self.metrics();
            let px = m.st(PANEL_PAD_X);
            let header_h = m.st(PANEL_HEADER_H);

            // 圆角卡片细描边（圆角由窗口 region 裁剪，描边沿内侧 1px）。
            cv.rounded_rect(
                0.0,
                0.0,
                (w - 1) as f32,
                (h - 1) as f32,
                m.st(PANEL_RADIUS) as f32,
                1.0,
                pal.border,
            );

            // 标题
            let title = crate::i18n::tr("设备详情", "Device details");
            let old_title = SelectObject(md, HGDIOBJ(self.value_font().0));
            let (_, th) = text_size(md, title);
            draw_text(md, px, (header_h - th) / 2, title, pal.theme.fg);
            let _ = SelectObject(md, old_title);
            cv.rounded_rect(
                px as f32,
                (header_h - 1) as f32,
                (w - px * 2) as f32,
                1.0,
                0.0,
                0.0,
                pal.divider,
            );

            // 行区域与滚动窗口
            let row_h = m.st(PANEL_ROW_H).max(1);
            let capacity = self.panel_capacity_for_height(h);
            let total = rows.len();
            let max_first = total.saturating_sub(capacity);
            let first = (self.panel_first.load(Ordering::Relaxed) as usize).min(max_first);
            self.panel_first.store(first as i32, Ordering::Relaxed);
            let end = (first + capacity).min(total);
            let visible = &rows[first..end];
            *self.panel_rows.lock().unwrap() =
                visible.iter().map(|r| r.device.address.clone()).collect();

            if visible.is_empty() {
                let empty = crate::i18n::tr("暂无设备", "No devices");
                let old = SelectObject(md, HGDIOBJ(self.name_font().0));
                let (tw, th) = text_size(md, empty);
                let area_top = header_h;
                let area_h = (h - header_h - m.st(PANEL_PAD_BOTTOM)).max(0);
                draw_text(
                    md,
                    ((w - tw) / 2).max(0),
                    area_top + ((area_h - th) / 2).max(0),
                    empty,
                    pal.theme.fg_dim,
                );
                let _ = SelectObject(md, old);
            } else {
                let scrolling = total > capacity;
                let scroll_reserve = if scrolling {
                    m.st(PANEL_SCROLL_W) + m.st(4)
                } else {
                    0
                };
                let content_right = (w - px - scroll_reserve).max(px);
                let content_x = (px + m.st(PANEL_ICON_W) + m.st(PANEL_ICON_GAP)).min(content_right);

                for (i, row) in visible.iter().enumerate() {
                    let y0 = header_h + i as i32 * row_h;

                    // 设备图标（自绘，抗锯齿）
                    let icon_x = px;
                    let icon_y = y0 + (row_h - m.st(PANEL_ICON_H)) / 2;
                    let kind = DeviceIconKind::from_kind(row.device.kind);
                    let icon_col = pal.icon_color(&row.device, low_alert);
                    let fill = if kind == DeviceIconKind::Battery {
                        row.device
                            .current_battery()
                            .map(|v| (pal.bar_color(&row.device, low_alert), v))
                    } else {
                        None
                    };
                    device_icon(
                        &mut cv,
                        kind,
                        icon_x,
                        icon_y,
                        m.st(PANEL_ICON_W),
                        m.st(PANEL_ICON_H),
                        icon_col,
                        fill,
                    );

                    // 右对齐电量数值
                    let vtext = value_text(&row.device);
                    let old_value = SelectObject(md, HGDIOBJ(self.value_font().0));
                    let (vw, vh) = text_size(md, &vtext);
                    let value_x = (content_right - vw).max(content_x);
                    draw_text(
                        md,
                        value_x,
                        y0 + m.st(ROW_NAME_CY) - vh / 2,
                        &vtext,
                        pal.value_color(&row.device, low_alert),
                    );
                    let _ = SelectObject(md, old_value);

                    // 设备名（长名省略；别名已套用）
                    let old_name = SelectObject(md, HGDIOBJ(self.name_font().0));
                    let raw_name = if row.device.name.trim().is_empty() {
                        crate::i18n::tr("未命名设备", "Unnamed device").to_string()
                    } else {
                        row.device.name.clone()
                    };
                    let max_name_w = (value_x - m.st(PANEL_VALUE_GAP) - content_x).max(0);
                    let name = fit_name(&raw_name, max_name_w, |s| text_size(md, s).0);
                    let (_, nh) = text_size(md, &name);
                    let name_col = if row.device.connected {
                        pal.theme.fg
                    } else {
                        pal.theme.fg_dim
                    };
                    draw_text(
                        md,
                        content_x,
                        y0 + m.st(ROW_NAME_CY) - nh / 2,
                        &name,
                        name_col,
                    );

                    // 细电量条：底轨 + 按百分比填充（0% / ? / -- 无填充）
                    let bar_x = content_x;
                    let bar_w = (content_right - content_x).max(0);
                    let bar_y = y0 + m.st(ROW_BAR_Y);
                    let bar_h = m.st(PANEL_BAR_H).max(1);
                    cv.rounded_rect(
                        bar_x as f32,
                        bar_y as f32,
                        bar_w as f32,
                        bar_h as f32,
                        bar_h as f32 * 0.5,
                        0.0,
                        pal.track,
                    );
                    if let Some(v) = row.device.current_battery()
                        && v > 0
                        && bar_w > 0
                    {
                        let fw = (bar_w as f32 * v.min(100) as f32 / 100.0)
                            .round()
                            .max(bar_h as f32)
                            .min(bar_w as f32);
                        cv.rounded_rect(
                            bar_x as f32,
                            bar_y as f32,
                            fw,
                            bar_h as f32,
                            bar_h as f32 * 0.5,
                            0.0,
                            pal.bar_color(&row.device, low_alert),
                        );
                    }

                    // 状态行（离线时附带“上次 65% · 5 分钟前”）
                    let status = detail_status_text(row, now);
                    let status = fit_name(&status, bar_w, |s| text_size(md, s).0);
                    let (_, sh) = text_size(md, &status);
                    draw_text(
                        md,
                        content_x,
                        y0 + m.st(ROW_STATUS_CY) - sh / 2,
                        &status,
                        pal.theme.fg_dim,
                    );
                    let _ = SelectObject(md, old_name);
                }

                if scrolling {
                    let track_x = w - m.st(PANEL_SCROLL_W) - m.st(3);
                    let track_w = m.st(PANEL_SCROLL_W).max(2);
                    let track_top = header_h + m.st(4);
                    let track_h = (h - track_top - m.st(PANEL_PAD_BOTTOM) - m.st(2)).max(0);
                    if track_h > 0 {
                        cv.rounded_rect(
                            track_x as f32,
                            track_top as f32,
                            track_w as f32,
                            track_h as f32,
                            track_w as f32 * 0.5,
                            0.0,
                            pal.divider,
                        );
                        let thumb_h = (track_h * capacity as i32 / total.max(1) as i32)
                            .max(m.st(14))
                            .min(track_h);
                        let denom = max_first.max(1) as i32;
                        let thumb_y = track_top + (track_h - thumb_h) * first as i32 / denom;
                        cv.rounded_rect(
                            track_x as f32,
                            thumb_y as f32,
                            track_w as f32,
                            thumb_h as f32,
                            track_w as f32 * 0.5,
                            0.0,
                            pal.theme.fg_dim,
                        );
                    }
                }
            }

            let _ = BitBlt(hdc, 0, 0, w, h, md, 0, 0, ROP_CODE(0x00CC0020));
            let _ = SelectObject(md, oldbmp);
            let _ = DeleteObject(HGDIOBJ(dib.0));
            let _ = DeleteDC(md);
        }
    }

    pub(super) unsafe fn handle_panel_message(
        &self,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_PAINT => {
                self.paint_panel(hwnd);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            // 面板在用户主动打开时拿到前台（show_panel），所以 Esc 能到。
            WM_KEYDOWN if wparam.0 as u16 == VK_ESCAPE.0 => {
                self.hide_panel();
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let delta = (wparam.0 >> 16) as i16 as i32;
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let capacity = self.panel_capacity_for_height(rc.bottom.max(1));
                let total = self.detail_rows().len();
                let first = self.panel_first.load(Ordering::Relaxed);
                let next = scroll_first(first, delta, capacity, total);
                if next != first {
                    self.panel_first.store(next, Ordering::Relaxed);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            // 点行不再隐藏设备：隐藏只走明确的右键菜单命令 / 主菜单设备列表。
            WM_LBUTTONUP => LRESULT(0),
            // 右键按“实际绘制出来的地址”弹设备菜单（滚动后也不会点错行）。
            WM_RBUTTONUP => {
                let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
                if let Some(addr) = self.panel_address_at(y) {
                    self.show_device_menu_for_addr(&addr, Some(hwnd));
                }
                LRESULT(0)
            }
            WM_KILLFOCUS => {
                // 菜单期间失焦是 TrackPopupMenu 引起的：不能把面板关掉。
                if should_close_on_killfocus(self.menu_open.load(Ordering::Acquire)) {
                    self.hide_panel();
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                self.panel_hwnd.store(0, Ordering::Relaxed);
                self.panel_rows.lock().unwrap().clear();
                self.panel_first.store(0, Ordering::Relaxed);
                LRESULT(0)
            }
            _ => windows::Win32::UI::WindowsAndMessaging::DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

unsafe fn apply_rounded_region(hwnd: HWND, w: i32, h: i32, radius: i32) {
    if w <= 0 || h <= 0 {
        return;
    }
    let r = radius.max(1).min(w).min(h);
    let region = CreateRoundRectRgn(0, 0, w + 1, h + 1, r * 2, r * 2);
    if region.0.is_null() {
        return;
    }
    if SetWindowRgn(hwnd, region, true) == 0 {
        let _ = DeleteObject(HGDIOBJ(region.0));
    }
}

unsafe extern "system" fn panel_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(app) = crate::app::APP.get()
        && app.panel_hwnd.load(Ordering::Relaxed) == hwnd.0 as i64
    {
        return app.handle_panel_message(hwnd, msg, wparam, lparam);
    }
    windows::Win32::UI::WindowsAndMessaging::DefWindowProcW(hwnd, msg, wparam, lparam)
}

// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::with_lang;
    use crate::model::Device;
    use crate::settings::{BatteryRecord, KnownDevice, Settings};
    use windows::Win32::UI::WindowsAndMessaging::{
        DestroyWindow, HMENU, WINDOW_EX_STYLE, WS_POPUP,
    };

    fn dev(
        name: &str,
        addr: &str,
        connected: bool,
        battery: Option<u8>,
        kind: &'static str,
    ) -> Device {
        Device {
            name: name.into(),
            address: addr.into(),
            is_le: true,
            connected,
            battery,
            status: if connected { "ok" } else { "offline" },
            kind,
        }
    }

    #[test]
    fn last_seen_text_formats_buckets_in_both_languages() {
        assert_eq!(elapsed_bucket(0), Elapsed::JustNow);
        assert_eq!(elapsed_bucket(59), Elapsed::JustNow);
        assert_eq!(elapsed_bucket(60), Elapsed::Minutes(1));
        assert_eq!(elapsed_bucket(300), Elapsed::Minutes(5));
        assert_eq!(elapsed_bucket(3599), Elapsed::Minutes(59));
        assert_eq!(elapsed_bucket(3600), Elapsed::Hours(1));
        assert_eq!(elapsed_bucket(86_399), Elapsed::Hours(23));
        assert_eq!(elapsed_bucket(86_400), Elapsed::Days(1));

        with_lang(true, || {
            assert_eq!(last_battery_text(65, 1_000, 1_300), "上次 65% · 5 分钟前");
            assert_eq!(last_battery_text(65, 1_300, 1_000), "上次 65% · 刚刚");
            assert_eq!(elapsed_text(7_200), "2 小时前");
            assert_eq!(elapsed_text(172_800), "2 天前");
        });
        with_lang(false, || {
            assert_eq!(last_battery_text(65, 1_000, 1_300), "Last 65% · 5 min ago");
            assert_eq!(last_battery_text(0, 1_000, 1_001), "Last 0% · just now");
            assert_eq!(elapsed_text(7_200), "2 h ago");
            assert_eq!(elapsed_text(172_800), "2 d ago");
        });
    }

    #[test]
    fn only_offline_hover_gets_history_suffix() {
        let offline = dev("耳机", "A", false, None, "Headset");
        let online = dev("鼠标", "B", true, Some(85), "Mouse");
        with_lang(true, || {
            assert_eq!(
                hover_with_history(&offline, Some((65, 1_000)), 1_300),
                "耳机 · 已离线 · 上次 65% · 5 分钟前"
            );
            assert_eq!(hover_with_history(&offline, None, 1_300), "耳机 · 已离线");
            assert_eq!(
                hover_with_history(&online, Some((65, 1_000)), 1_300),
                "鼠标 · 85%"
            );
        });
    }

    #[test]
    fn detail_status_marks_offline_history_and_online_unknown() {
        let offline = DetailRow {
            device: dev("耳机", "A", false, None, "Headset"),
            last: Some((65, 1_000)),
        };
        let online_unknown = DetailRow {
            device: dev("键盘", "B", true, None, "Keyboard"),
            last: Some((10, 1_000)),
        };
        let online = DetailRow {
            device: dev("鼠标", "C", true, Some(85), "Mouse"),
            last: None,
        };
        with_lang(true, || {
            assert_eq!(
                detail_status_text(&offline, 1_300),
                "已离线 · 上次 65% · 5 分钟前"
            );
            assert_eq!(
                detail_status_text(&online_unknown, 1_300),
                "已连接，暂无电量数据"
            );
            assert_eq!(detail_status_text(&online, 1_300), "已连接");
        });
    }

    #[test]
    fn shared_overlay_scroll_and_killfocus_policy() {
        assert_eq!(scroll_first(0, 120, 3, 10), 0);
        assert_eq!(scroll_first(2, 120, 3, 10), 1);
        assert_eq!(scroll_first(2, -120, 3, 10), 3);
        assert_eq!(scroll_first(4, -240, 3, 10), 6);
        assert_eq!(scroll_first(7, -120, 3, 10), 7);
        assert_eq!(scroll_first(7, 120, 3, 10), 6);
        assert_eq!(scroll_first(5, 0, 3, 10), 5);
        assert_eq!(scroll_first(9, 120, 5, 3), 0);
        assert_eq!(scroll_first(-3, 120, 3, 10), 0);

        assert_eq!(fit_panel_size(340, 300, 800, 600), (340, 300));
        assert_eq!(fit_panel_size(900, 900, 500, 400), (500, 400));
        assert_eq!(fit_panel_size(0, -5, 500, 400), (1, 1));
        assert_eq!(fit_panel_size(50, 60, 0, 0), (1, 1));

        assert!(should_close_on_killfocus(false));
        assert!(
            !should_close_on_killfocus(true),
            "菜单打开时不能被 WM_KILLFOCUS 吞掉"
        );
    }

    #[test]
    fn palette_follows_light_and_dark_backdrops() {
        let dark = PanelPalette::from_strip(&Theme::from_key(theme::FALLBACK_KEY));
        let light = PanelPalette::from_strip(&Theme::from_key(theme::rgb(0xF3, 0xF3, 0xF3)));
        assert!(!dark.theme.light && light.theme.light);
        assert_ne!(dark.bg, light.bg);
        assert_ne!(dark.border, dark.bg);
        assert_ne!(light.border, light.bg);
        // 正常态图标保持中性主文字色，低电量/离线才变色
        let normal = dev("鼠标", "A", true, Some(85), "Mouse");
        let low = dev("鼠标", "A", true, Some(5), "Mouse");
        let offline = dev("鼠标", "A", false, None, "Mouse");
        assert_eq!(dark.icon_color(&normal, 20), dark.theme.fg);
        assert_eq!(dark.icon_color(&low, 20), dark.theme.state_low);
        assert_eq!(dark.icon_color(&offline, 20), dark.theme.fg_dim);
        assert_eq!(dark.value_color(&normal, 20), dark.theme.fg);
        assert_eq!(dark.value_color(&low, 20), dark.theme.state_low);
        assert_eq!(
            dark.value_color(&dev("x", "y", true, None, "Mouse"), 20),
            dark.theme.fg_dim
        );
        assert_eq!(dark.bar_color(&normal, 20), dark.theme.state_ok);
        assert_eq!(dark.bar_color(&low, 20), dark.theme.state_low);
        assert_eq!(
            dark.bar_color(&dev("x", "y", true, Some(40), "Mouse"), 20),
            dark.theme.state_mid
        );
    }

    #[test]
    fn combined_devices_filter_hidden_offline_and_known() {
        let live = vec![
            dev("鼠标", "hid:m", true, Some(80), "Mouse"),
            dev("耳机", "bt:h", false, None, "Headset"),
        ];
        let mut s = Settings::default();
        s.known_devices.push(KnownDevice {
            address: "bt:gone".into(),
            name: "旧键盘".into(),
            kind: "Keyboard".into(),
        });
        s.known_devices.push(KnownDevice {
            address: "hid:0C45:8006:Keyboard".into(),
            name: "幽灵".into(),
            kind: "Keyboard".into(),
        });
        let out = combined_panel_devices(&live, &s);
        assert_eq!(out.len(), 3, "记住的离线设备应该进面板，X87 幽灵条目要滤掉");
        assert!(
            out.iter()
                .any(|d| d.address == "bt:gone" && !d.connected && d.battery.is_none())
        );
        assert!(!out.iter().any(|d| d.address.contains("8006")));

        s.show_offline = false;
        let out = combined_panel_devices(&live, &s);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].address, "hid:m");

        s.show_offline = true;
        s.set_shown("hid:m", false);
        let out = combined_panel_devices(&live, &s);
        assert!(!out.iter().any(|d| d.address == "hid:m"));
        assert!(out.iter().any(|d| d.address == "bt:h"));
    }

    #[test]
    fn hidden_panel_paints_rows_and_clicking_row_never_hides_device() {
        let app = App::with_settings(Settings::default());
        app.silence_persistence_for_tests();
        app.enable_demo_data();
        let now = now_unix();
        {
            let mut cfg = app.settings.lock().unwrap();
            // 演示数据里的第 4 台是离线手柄：给它一条离线历史
            cfg.battery_history.insert(
                "aa:bb:cc:00:00:04".into(),
                BatteryRecord {
                    battery: 65,
                    at: now.saturating_sub(300),
                },
            );
            // 再加一台“消失但已记住”的设备
            cfg.known_devices.push(KnownDevice {
                address: "AA:BB:CC:00:00:99".into(),
                name: "Remembered Keyboard".into(),
                kind: "Keyboard".into(),
            });
        }
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                900,
                1000,
                HWND::default(),
                HMENU::default(),
                HINSTANCE::default(),
                None,
            )
            .unwrap()
        };
        app.hwnd.store(hwnd.0 as i64, Ordering::Relaxed);
        app.panel_hwnd.store(hwnd.0 as i64, Ordering::Relaxed);
        for dpi in [96, 144, 192] {
            app.dpi.store(dpi, Ordering::Relaxed);
            app.recreate_fonts();
            app.panel_first.store(0, Ordering::Relaxed);
            app.paint_panel(hwnd);
            let rows = app.panel_rows.lock().unwrap().clone();
            assert_eq!(rows.len(), 5, "4 台演示设备 + 1 台记住的离线设备");
            assert!(rows.contains(&"AA:BB:CC:00:00:99".to_string()));
            let m = app.metrics();
            let pad = m.st(PANEL_HEADER_H);
            let row_h = m.st(PANEL_ROW_H);
            for (i, addr) in rows.iter().enumerate() {
                let y = pad + i as i32 * row_h + row_h / 2;
                assert_eq!(app.panel_address_at(y).as_deref(), Some(addr.as_str()));
            }
            // 顶部标题区、底部内边距都不属于任何一行
            assert_eq!(app.panel_address_at(pad - 1), None);
            assert_eq!(app.panel_address_at(pad + rows.len() as i32 * row_h), None);

            // 左键点击行：不再隐藏设备（明确的隐藏命令在右键菜单 / 主菜单里）
            let y = pad + row_h / 2;
            let before: Vec<bool> = {
                let cfg = app.settings.lock().unwrap();
                rows.iter().map(|a| cfg.is_shown(a)).collect()
            };
            unsafe {
                let _ = app.handle_panel_message(
                    hwnd,
                    WM_LBUTTONUP,
                    WPARAM(0),
                    LPARAM((y as isize) << 16),
                );
            }
            let cfg = app.settings.lock().unwrap();
            for (addr, was) in rows.iter().zip(before) {
                assert_eq!(cfg.is_shown(addr), was, "点行不能改变隐藏状态: {addr}");
            }
        }
        unsafe {
            let _ = DeleteObject(HGDIOBJ(app.name_font().0));
            let _ = DeleteObject(HGDIOBJ(app.value_font().0));
            app.panel_hwnd.store(0, Ordering::Relaxed);
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn hidden_panel_scrolls_and_right_click_maps_painted_address() {
        let app = App::with_settings(Settings::default());
        app.silence_persistence_for_tests();
        app.enable_demo_data();
        app.recreate_fonts();
        {
            let mut cfg = app.settings.lock().unwrap();
            cfg.battery_history.insert(
                "aa:bb:cc:00:00:04".into(),
                BatteryRecord {
                    battery: 65,
                    at: now_unix().saturating_sub(300),
                },
            );
            for i in 0..20 {
                cfg.known_devices.push(KnownDevice {
                    address: format!("AA:BB:CC:01:00:{i:02X}"),
                    name: format!("Remembered Device {i}"),
                    kind: if i % 2 == 0 {
                        "Mouse".into()
                    } else {
                        "Headset".into()
                    },
                });
            }
        }
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                380,
                300,
                HWND::default(),
                HMENU::default(),
                HINSTANCE::default(),
                None,
            )
            .unwrap()
        };
        app.hwnd.store(hwnd.0 as i64, Ordering::Relaxed);
        app.panel_hwnd.store(hwnd.0 as i64, Ordering::Relaxed);
        app.paint_panel(hwnd);

        let detail = app.detail_rows();
        let total = detail.len();
        assert!(total >= 24, "4 台演示 + 20 台记住的设备");
        let m = app.metrics();
        let pad = m.st(PANEL_HEADER_H);
        let row_h = m.st(PANEL_ROW_H);
        let first_rows = app.panel_rows.lock().unwrap().clone();
        assert!(
            first_rows.len() >= 4 && first_rows.len() < total,
            "窗口高度应让面板进入滚动状态: {} / {total}",
            first_rows.len()
        );

        // 离线历史只出现在 DetailRow.last，不写回 Device.battery
        let xbox = detail
            .iter()
            .find(|r| r.device.address == "AA:BB:CC:00:00:04")
            .expect("演示数据里的离线手柄");
        assert_eq!(
            xbox.device.current_battery(),
            None,
            "离线历史不能写回 Device.battery"
        );
        assert!(xbox.last.is_some(), "离线设备应带有历史记录");

        // 滚轮向下 1 格 -> 下一帧实际绘制的第一行是总列表第 2 行
        let wp = WPARAM(((-120i16) as u16 as usize) << 16);
        unsafe {
            let _ = app.handle_panel_message(hwnd, WM_MOUSEWHEEL, wp, LPARAM(0));
        }
        assert_eq!(app.panel_first.load(Ordering::Relaxed), 1);
        app.paint_panel(hwnd);
        let scrolled_rows = app.panel_rows.lock().unwrap().clone();
        assert_eq!(scrolled_rows[0], detail[1].device.address);
        assert_eq!(
            app.panel_address_at(pad + row_h / 2).as_deref(),
            Some(scrolled_rows[0].as_str()),
            "右键命中的必须是滚动后实际绘制出来的地址"
        );
        assert_eq!(app.panel_address_at(pad - 1), None);
        assert_eq!(
            app.panel_address_at(pad + scrolled_rows.len() as i32 * row_h),
            None
        );

        // 滚到底后夹住，且渲染不越界
        app.panel_first.store(9999, Ordering::Relaxed);
        app.paint_panel(hwnd);
        let max_first = total.saturating_sub(scrolled_rows.len()) as i32;
        assert_eq!(app.panel_first.load(Ordering::Relaxed), max_first);
        let last_rows = app.panel_rows.lock().unwrap().clone();
        assert_eq!(last_rows.last(), Some(&detail[total - 1].device.address));

        // Esc 关闭（隐藏窗口上只验证不会 panic）
        unsafe {
            let _ =
                app.handle_panel_message(hwnd, WM_KEYDOWN, WPARAM(VK_ESCAPE.0 as usize), LPARAM(0));
            let _ = DeleteObject(HGDIOBJ(app.name_font().0));
            let _ = DeleteObject(HGDIOBJ(app.value_font().0));
            app.panel_hwnd.store(0, Ordering::Relaxed);
            let _ = DestroyWindow(hwnd);
        }
    }

    #[test]
    fn explicit_hide_command_still_hides_without_showing_a_real_window() {
        let app = App::with_settings(Settings::default());
        app.silence_persistence_for_tests();
        app.enable_demo_data();
        // 隐藏的 STATIC 只提供一个可 SetWindowPos 的窗口句柄，不显示到桌面。
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                400,
                200,
                HWND::default(),
                HMENU::default(),
                HINSTANCE::default(),
                None,
            )
            .unwrap()
        };
        app.hwnd.store(hwnd.0 as i64, Ordering::Relaxed);
        // 直接调用 hide_device（明确的隐藏命令最终都走这里）
        let addr = "AA:BB:CC:00:00:01";
        assert!(app.settings.lock().unwrap().is_shown(addr));
        app.hide_device(addr);
        assert!(!app.settings.lock().unwrap().is_shown(addr));
        assert_eq!(
            app.cached_layout().devices.len(),
            3,
            "隐藏一台后条上布局立即少一台"
        );
        unsafe {
            let _ = DeleteObject(HGDIOBJ(app.name_font().0));
            let _ = DeleteObject(HGDIOBJ(app.value_font().0));
            let _ = DestroyWindow(hwnd);
        }
    }
}
