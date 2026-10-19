//! Main application: poll loop, bottom strip window, tray icon, context menu.
#![allow(unsafe_op_in_unsafe_fn)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CreateCompatibleBitmap,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, CreatePen, CreateSolidBrush, DIB_RGB_COLORS,
    ClientToScreen, DeleteDC, DeleteObject, EndPaint, FillRect, GetDC, GetDIBits, GetMonitorInfoW,
    GetPixel, GetTextExtentPoint32W, HBRUSH, HDC, HFONT, HGDIOBJ, InvalidateRect,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, PS_SOLID, PAINTSTRUCT, ROP_CODE,
    ReleaseDC, RoundRect, ScreenToClient, SelectObject, SetBkColor, SetBkMode, SetTextColor,
    TRANSPARENT, TextOutW,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
    RegSetValueExW,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT,
    RIDEV_INPUTSINK, RIDEV_REMOVE, RIDI_DEVICENAME, RegisterRawInputDevices,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFY_ICON_DATA_FLAGS, NOTIFYICONDATAW, Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CheckMenuRadioItem, CreatePopupMenu,
    CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowExW,
    FindWindowW, GA_ROOT, GWL_EXSTYLE, GWL_STYLE, GWLP_USERDATA, GetAncestor, GetClassNameW,
    GetClientRect, GetCursorPos, GetForegroundWindow, GetMessageW, GetParent, GetWindowLongPtrW,
    GetWindowRect, HICON, HMENU, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, IsIconic,
    IsWindowVisible, KillTimer, LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_COLORKEY, LoadCursorW,
    MENU_ITEM_FLAGS, MF_BYCOMMAND, MF_CHECKED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSG,
    PostMessageW, PostQuitMessage,
    RegisterClassExW, RegisterWindowMessageW, SET_WINDOW_POS_FLAGS, SPI_GETWORKAREA, SW_HIDE,
    SW_SHOWNA, SW_SHOWNORMAL, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetForegroundWindow,
    SetLayeredWindowAttributes, SetParent, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    SystemParametersInfoW, TPM_RETURNCMD, TPM_RIGHTBUTTON, TRACK_POPUP_MENU_FLAGS, TrackPopupMenu,
    TranslateMessage, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_DEVICECHANGE,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ENDSESSION, WM_ERASEBKGND, WM_INPUT, WM_KILLFOCUS,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL, WM_PAINT, WM_QUERYENDSESSION, WM_RBUTTONUP,
    WM_SETTINGCHANGE, WM_TIMER,
    WNDCLASS_STYLES, WNDCLASSEXW, WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::btreader;
use crate::hid;
use crate::hidwatch;
use crate::icon;
use crate::model::{Device, Snapshot};
use crate::settings::{MAX_TEXT_PCT, MIN_TEXT_PCT, Settings};
use crate::theme;

#[link(name = "user32")]
unsafe extern "system" {
    fn PrintWindow(hwnd: HWND, hdcblt: HDC, nflags: u32) -> i32;
}

// ---------------------------------------------------------------------------
const TRAY_MSG: u32 = 0x8000 + 20;
/// Posted by the poll / HID watcher when a scan finishes so the strip repaints now.
const MSG_DATA_READY: u32 = 0x8000 + 21;
/// Posted to the helper window when the strip must be rebuilt after an
/// unexpected (Explorer-caused) destroy. Posted — not sent — so it is picked
/// up by GetMessage even while the old message stream is settling.
const MSG_RECREATE_STRIP: u32 = 0x8000 + 22;
const STRIP_TIMER: usize = 1;
const DEVICE_TIMER: usize = 2;
/// Helper-window timer used to retry a failed strip recreate without
/// blocking the UI thread.
const RECREATE_TIMER: usize = 3;
const RECREATE_RETRY_MS: u32 = 500;
/// 形态=图标 时的悬停提示延时：给鼠标穿过多个设备留出时间，避免提示连闪。
const TIP_TIMER: usize = 4;
const TIP_DELAY_MS: u32 = 400;
const STRIP_HEIGHT: i32 = 40; // fallback floating height (no taskbar found)
const MIN_STRIP_HEIGHT: i32 = 24; // floor for degenerate taskbar rects
const MIN_STRIP_WIDTH: i32 = 40; // floor when clamping the strip width
const MARGIN_X: i32 = 6;
// ---- 文字形态：状态点 + 设备名 + 电量（全部为 96 DPI 设计值，经 Metrics::st 缩放）
const DOT: i32 = 6;
const DOT_GAP: i32 = 6;
const NAME_GAP: i32 = 6; // 设备名 → 电量
const DEV_GAP: i32 = 14; // 设备 → 设备
// ---- 图标形态：迷你电池字形（含正极端子）+ 电量
const GLYPH_W: i32 = 17;
const GLYPH_H: i32 = 10;
const GLYPH_GAP: i32 = 6; // 字形 → 电量
const GLYPH_DEV_GAP: i32 = 12;
const TASKBAR_RESERVE: i32 = 200; // px reserved for tray/clock when tray not measurable
const GAP_TRAY: i32 = 6; // gap between our strip and the tray cluster
const LEFT_INSET: i32 = 10;
static RAW_INPUT_LOGS: AtomicU32 = AtomicU32::new(0);

// overflow "+n" affordance + full-device popup panel
const OVERFLOW_PILL_MIN: i32 = 44; // reserved width for the "+n" label incl. gap
const PANEL_ROW_H: i32 = 26;
const PANEL_PAD: i32 = 10;
const PANEL_GAP_X: i32 = 12;

const MID_TOGGLE: usize = 1000;
const MID_REFRESH: usize = 1002;
const MID_INT10: usize = 1018;
const MID_INT30: usize = 1003;
const MID_INT60: usize = 1004;
const MID_INT300: usize = 1005;
const MID_AUTOSTART: usize = 1006;
const MID_NOTIFY: usize = 1007;
const MID_EXIT: usize = 1008;
const MID_SHOW_OFFLINE: usize = 1010;
const MID_POS_LEFT: usize = 1011;
const MID_POS_RIGHT: usize = 1012;
const MID_LOW10: usize = 1013;
const MID_LOW20: usize = 1014;
const MID_LOW30: usize = 1015;
const MID_BT_ADD: usize = 1016;
const MID_BT_DEVICES: usize = 1017;
const MID_FONT_S: usize = 1020;
const MID_FONT_M: usize = 1021;
const MID_FONT_L: usize = 1022;
const MID_FONT_XL: usize = 1023;
/// 形态切换（显示 → 形态）：文字 / 图标。
const MID_STYLE_TEXT: usize = 1024;
const MID_STYLE_GLYPH: usize = 1025;
const MID_DEV_BASE: usize = 3100;
/// 「重命名设备」子菜单条目 id 基址（避开 MID_DEV_BASE..+MAX_MENU_DEVICES=3116）。
const MID_RENAME_BASE: usize = 3300;

/// 字号档位：菜单 id -> 百分比。
const FONT_PRESETS: [(usize, u32); 4] = [
    (MID_FONT_S, 80),
    (MID_FONT_M, 100),
    (MID_FONT_L, 120),
    (MID_FONT_XL, 140),
];
const MAX_MENU_DEVICES: usize = 16;

// ---------------------------------------------------------------------------
/// 96 DPI（100% 缩放）下的设计值 -> 当前 DPI 的物理像素。
///
/// 这些常量原来是"裸像素"，但条的高度取自真实任务栏（150% 缩放时是 72px），
/// 结果就是「72px 高的任务栏里画 16px 小字」。所有几何量都要经 `Metrics::sc()`
/// 换算，字体高度同理（见 `App::recreate_fonts`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Metrics {
    dpi: i32,
    /// 用户字号百分比（100 = 设计值），菜单"字号"可调。
    text_pct: i32,
}

impl Metrics {
    /// 仅测试使用：生产路径一律带用户字号档（`with_text_pct`）。
    #[cfg(test)]
    fn new(dpi: i32) -> Self {
        Self::with_text_pct(dpi, 100)
    }
    fn with_text_pct(dpi: i32, text_pct: u32) -> Self {
        Self {
            dpi: if dpi <= 0 { 96 } else { dpi },
            text_pct: text_pct.clamp(MIN_TEXT_PCT, MAX_TEXT_PCT) as i32,
        }
    }
    /// 只按 96 DPI 基准缩放：用于与字号无关的几何量（浮动条高度、任务栏预留、
    /// 与托盘的间隙等）。
    fn sc(&self, v: i32) -> i32 {
        (v * self.dpi + 48) / 96
    }
    /// DPI × 用户字号百分比：用于字体、圆点、间距、内边距、面板行高等
    /// —— 让整套排版随字号一起缩放，而不是只把字改大改小。
    fn st(&self, v: i32) -> i32 {
        let d = self.sc(v) * self.text_pct;
        (d + 50) / 100
    }
}

const BASE_DPI: i32 = 96;
// 设计值（96 DPI 下的像素高）。16 在 150% 缩放下是 24px，用户反馈偏大，
// 降到 13（150% 下 19.5px），并交给"字号"档位继续微调。
const NAME_FONT_PT: i32 = 13;
const VALUE_FONT_PT: i32 = 13;

// ---------------------------------------------------------------------------
pub struct App {
    hwnd: AtomicI64,
    raw_hwnd: AtomicI64,
    pub settings: Mutex<Settings>,
    snapshot: Mutex<Snapshot>,
    bt_devs: Mutex<Vec<Device>>,
    hid_devs: Mutex<Vec<Device>>,
    hid_watch: Mutex<Option<hidwatch::Watcher>>,
    dirty: AtomicBool,
    refresh_tx: Mutex<Option<Sender<()>>>,
    last_low: Mutex<HashMap<String, Instant>>,
    pending_alerts: Mutex<Vec<String>>,
    name_font: AtomicI64,
    value_font: AtomicI64,
    tray_icon: Mutex<i64>,
    strip_visible: AtomicBool,
    /// Auto-hidden because a fullscreen app (e.g. fullscreen video) is active.
    fs_hidden: AtomicBool,
    demo_mode: AtomicBool,
    pub settings_addrs: Mutex<Vec<String>>,
    /// 「重命名设备」子菜单条目：(地址, 系统原名)。与 settings_addrs 同理：
    /// 菜单是同步 TrackPopupMenu，返回后 on_command 立即消费。
    rename_items: Mutex<Vec<(String, String)>>,
    panel_hwnd: AtomicI64,
    overflow_x: Mutex<(i32, i32)>, // client-coord [left, right) of the "+n" pill
    layout: Mutex<StripLayout>,
    /// Current `Shell_TrayWnd` handle (0 when none / not discovered yet).
    taskbar_hwnd: AtomicI64,
    /// True once the strip is a real WS_CHILD of Shell_TrayWnd (SetParent done).
    embedded: AtomicBool,
    /// Registered "TaskbarCreated" message id (0 until registered).
    wm_taskbar_created: AtomicU32,
    /// Set when Explorer's death destroyed our (child) window: rebuild it
    /// after the current message settles instead of quitting.
    pending_recreate: AtomicBool,
    /// Set as soon as the user asks to quit (WM_CLOSE / menu Exit). Lets
    /// WM_DESTROY tell an explicit shutdown apart from Explorer killing our
    /// embedded child during a taskbar rebuild.
    shutting_down: AtomicBool,
    /// Guards against two overlapping recreate attempts on the UI thread.
    recreating: AtomicBool,
    /// How many recreate attempts failed in a row (for logging only).
    recreate_attempts: AtomicU32,
    /// Last placement we applied via SetWindowPos, to detect re-anchor needs.
    last_place: Mutex<StripPlace>,
    /// 当前窗口 DPI（0 = 尚未探测，按 96 处理）。用于把所有几何常量换算成物理像素。
    dpi: AtomicI32,
    /// 上一次 SetParent 失败的错误码（0 = 上次成功）；用于抑制每秒重复写日志。
    embed_fail_logged: AtomicU32,
    /// 缓存 settings.text_pct：metrics() 会被已在持锁路径上调用，不能再锁 settings
    /// （std Mutex 不可重入，会死锁）。
    text_pct: AtomicI32,
    /// 条的色键色 = 采样到的条背后底色；也是文字/图形抗锯齿边缘的混合对象。
    theme_key: AtomicU32,
    /// 形态=图标：每个设备在客户区里的 [left, right) 热区（悬停提示用）。
    cells: Mutex<Vec<(i32, i32)>>,
    /// 悬停提示窗口（0 = 尚未创建）。
    tip_hwnd: AtomicI64,
    /// 悬停提示正在显示的文本（形态=图标 时是设备名）。
    tip_text: Mutex<String>,
    /// 鼠标当前压在哪个设备热区上（-1 = 不在任何设备上）。
    hover_cell: AtomicI32,
}

/// Where the strip window currently sits, in whichever coordinate space is
/// relevant: taskbar-client coords when embedded, screen coords when floating.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
struct StripPlace {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

/// What the strip currently renders: the devices that fit, how many were cut,
/// and the resulting window width. Recomputed only when data/layout changes.
#[derive(Clone, Default)]
struct StripLayout {
    devices: Vec<Device>,
    overflow: usize,
    width: i32,
}

/// Whether the strip window should be shown or hidden right now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum StripVisibility {
    Shown,
    Hidden,
}

/// Pure visibility decision: the user's show/hide preference combined with
/// the fullscreen auto-hide suppression. This is the ONLY policy that may
/// request a ShowWindow/SWP_SHOWWINDOW for the main strip — embedding,
/// healing and recreating must never show a strip the user hid.
fn strip_visibility(user_pref_visible: bool, fs_autohidden: bool) -> StripVisibility {
    if user_pref_visible && !fs_autohidden {
        StripVisibility::Shown
    } else {
        StripVisibility::Hidden
    }
}

/// Pure decision for WM_DESTROY: an EMBEDDED strip destroyed while we are not
/// quitting means Explorer took the taskbar (and our child window) down.
/// Deliberately does NOT look at whether Shell_TrayWnd currently exists — a
/// freshly restarted Explorer may already have created a new one, and that
/// must not turn our rebuild into a silent exit.
fn should_schedule_rebuild_after_destroy(shutting_down: bool, was_embedded: bool) -> bool {
    !shutting_down && was_embedded
}

pub static APP: std::sync::OnceLock<Arc<App>> = std::sync::OnceLock::new();

impl App {
    pub fn new() -> Arc<Self> {
        let cfg = Settings::load();
        let cfg_text_pct = cfg.text_pct() as i32;
        Arc::new(App {
            hwnd: AtomicI64::new(0),
            raw_hwnd: AtomicI64::new(0),
            settings: Mutex::new(cfg),
            snapshot: Mutex::new(Snapshot::default()),
            bt_devs: Mutex::new(Vec::new()),
            hid_devs: Mutex::new(Vec::new()),
            hid_watch: Mutex::new(None),
            dirty: AtomicBool::new(true),
            refresh_tx: Mutex::new(None),
            last_low: Mutex::new(HashMap::new()),
            pending_alerts: Mutex::new(Vec::new()),
            name_font: AtomicI64::new(0),
            value_font: AtomicI64::new(0),
            tray_icon: Mutex::new(0),
            strip_visible: AtomicBool::new(true),
            fs_hidden: AtomicBool::new(false),
            demo_mode: AtomicBool::new(false),
            settings_addrs: Mutex::new(Vec::new()),
            rename_items: Mutex::new(Vec::new()),
            panel_hwnd: AtomicI64::new(0),
            overflow_x: Mutex::new((0, 0)),
            layout: Mutex::new(StripLayout::default()),
            taskbar_hwnd: AtomicI64::new(0),
            embedded: AtomicBool::new(false),
            wm_taskbar_created: AtomicU32::new(0),
            pending_recreate: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
            recreating: AtomicBool::new(false),
            recreate_attempts: AtomicU32::new(0),
            last_place: Mutex::new(StripPlace::default()),
            dpi: AtomicI32::new(BASE_DPI),
            embed_fail_logged: AtomicU32::new(0),
            text_pct: AtomicI32::new(cfg_text_pct),
            theme_key: AtomicU32::new(theme::FALLBACK_KEY),
            cells: Mutex::new(Vec::new()),
            tip_hwnd: AtomicI64::new(0),
            tip_text: Mutex::new(String::new()),
            hover_cell: AtomicI32::new(-1),
        })
    }

    /// 当前几何/字号缩放基准。
    fn metrics(&self) -> Metrics {
        Metrics::with_text_pct(
            self.dpi.load(Ordering::Relaxed),
            self.text_pct.load(Ordering::Relaxed).max(0) as u32,
        )
    }

    /// 重新探测窗口 DPI；返回是否发生变化。
    fn refresh_dpi(&self, hwnd: HWND) -> bool {
        let dpi = unsafe { GetDpiForWindow(hwnd) } as i32;
        let dpi = if dpi <= 0 { BASE_DPI } else { dpi };
        let old = self.dpi.swap(dpi, Ordering::Relaxed);
        old != dpi
    }

    /// 按当前 DPI × 字号档创建（或重建）字体；重建前先删旧字体，避免 GDI 句柄泄漏。
    fn recreate_fonts(&self) {
        let m = self.metrics();
        let old_name = self.name_font.swap(0, Ordering::Relaxed);
        let old_pill = self.value_font.swap(0, Ordering::Relaxed);
        unsafe {
            if old_name != 0 {
                let _ = DeleteObject(HGDIOBJ(old_name as _));
            }
            if old_pill != 0 {
                let _ = DeleteObject(HGDIOBJ(old_pill as _));
            }
        }
        // 设备名用常规字重：小字号下半粗体会把笔画糊成一团，而描边早已经去掉。
        // 电量数字保持半粗，作为一行里唯一的强调元素。
        self.name_font.store(
            create_font(-m.st(NAME_FONT_PT), 400).0 as i64,
            Ordering::Relaxed,
        );
        self.value_font.store(
            create_font(-m.st(VALUE_FONT_PT), 600).0 as i64,
            Ordering::Relaxed,
        );
    }

    /// Fill snapshot with demo devices (visual preview / testing).
    pub fn enable_demo_data(&self) {
        use crate::model::Device;
        self.demo_mode.store(true, Ordering::Relaxed);
        let fake = vec![
            Device {
                name: "Keychron K3 Pro".to_string(),
                address: "AA:BB:CC:00:00:01".into(),
                is_le: true,
                connected: true,
                battery: Some(44),
                status: "ok",
                kind: "Keyboard",
            },
            Device {
                name: "Logitech MX Master 3S".to_string(),
                address: "AA:BB:CC:00:00:02".into(),
                is_le: true,
                connected: true,
                battery: Some(16),
                status: "ok",
                kind: "Mouse",
            },
            Device {
                name: "EDIFIER W820NB".to_string(),
                address: "AA:BB:CC:00:00:03".into(),
                is_le: true,
                connected: true,
                battery: Some(5),
                status: "ok",
                kind: "Headset",
            },
            Device {
                name: "Xbox 手柄".to_string(),
                address: "AA:BB:CC:00:00:04".into(),
                is_le: true,
                connected: false,
                battery: None,
                status: "offline",
                kind: "Gamepad",
            },
        ];
        let mut snap = self.snapshot.lock().unwrap();
        snap.devices = fake;
        snap.has_connected = true;
        self.dirty.store(true, Ordering::Release);
    }

    fn hwnd(&self) -> HWND {
        HWND(self.hwnd.load(Ordering::Relaxed) as _)
    }
    fn name_font(&self) -> HFONT {
        HFONT(self.name_font.load(Ordering::Relaxed) as _)
    }
    fn value_font(&self) -> HFONT {
        HFONT(self.value_font.load(Ordering::Relaxed) as _)
    }
    fn tray_hicon(&self) -> Option<HICON> {
        let v = *self.tray_icon.lock().unwrap();
        if v == 0 { None } else { Some(HICON(v as _)) }
    }

    pub fn live_devices(&self) -> Vec<crate::model::Device> {
        self.snapshot.lock().unwrap().devices.clone()
    }

    pub fn visible_devices(&self) -> Vec<crate::model::Device> {
        let devices = self.live_devices();
        self.settings.lock().unwrap().filter_for_strip(&devices)
    }

    pub fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Release);
    }

    pub fn request_refresh(&self) {
        if let Some(tx) = self.refresh_tx.lock().unwrap().as_ref() {
            let _ = tx.send(());
        }
        if let Some(w) = self.hid_watch.lock().unwrap().as_ref() {
            w.kick();
        }
    }

    pub fn publish_bt(&self, devs: Vec<Device>) {
        *self.bt_devs.lock().unwrap() = devs;
        self.rebuild_snapshot();
    }

    pub fn publish_hid(&self, devs: Vec<Device>) {
        *self.hid_devs.lock().unwrap() = devs;
        self.rebuild_snapshot();
    }

    /// A subscribed BLE device pushed a battery notification: patch the live
    /// BT rows and repaint immediately (no rescan needed).
    pub fn apply_notify_battery(&self, addr: &str, pct: u8) {
        let mut hit = false;
        {
            let mut bt = self.bt_devs.lock().unwrap();
            for d in bt.iter_mut() {
                if d.address == addr && d.connected {
                    d.battery = Some(pct);
                    d.status = "ok";
                    hit = true;
                }
            }
        }
        if hit {
            self.rebuild_snapshot();
        }
    }

    fn rebuild_snapshot(&self) {
        let mut devs = self.bt_devs.lock().unwrap().clone();
        devs.extend(self.hid_devs.lock().unwrap().clone());
        devs = crate::model::dedup_by_name(devs);
        devs.sort_by(|a, b| {
            b.connected
                .cmp(&a.connected)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        let any_connected = devs.iter().any(|d| d.connected);
        {
            let mut cfg = self.settings.lock().unwrap();
            if cfg.remember(&devs) {
                cfg.save();
            }
        }
        self.queue_low_alerts(&devs);
        {
            let mut snap = self.snapshot.lock().unwrap();
            snap.devices = devs;
            snap.has_connected = any_connected;
        }
        self.dirty.store(true, Ordering::Release);
        let hwnd = self.hwnd();
        if !hwnd.0.is_null() {
            unsafe {
                let _ = PostMessageW(hwnd, MSG_DATA_READY, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn queue_low_alerts(&self, devs: &[Device]) {
        let cfg = self.settings.lock().unwrap();
        if !cfg.notify_low {
            return;
        }
        let cooldown = Duration::from_secs(cfg.resend_minutes.saturating_mul(60));
        let threshold = cfg.low_battery_alert;
        let mut low = self.last_low.lock().unwrap();
        let mut alerts = Vec::new();
        let now = Instant::now();
        for d in devs {
            if !cfg.is_shown(&d.address) {
                continue;
            }
            if let Some(b) = d.battery
                && b <= threshold
            {
                let allow = low
                    .get(&d.address)
                    .map(|t| t.elapsed() >= cooldown)
                    .unwrap_or(true);
                if allow {
                    alerts.push(format!("{}：{}%", d.name, b));
                    low.insert(d.address.clone(), now);
                }
            }
        }
        drop(low);
        drop(cfg);
        if !alerts.is_empty() {
            self.pending_alerts.lock().unwrap().extend(alerts);
        }
    }

    pub fn apply_strip_visible(&self, show: bool) {
        self.strip_visible.store(show, Ordering::Relaxed);
        if !show {
            // Manual hide clears any fullscreen auto-hide state so the next
            // manual "show" always brings the strip back.
            self.fs_hidden.store(false, Ordering::Relaxed);
        }
        // No unconditional ShowWindow here: layout_and_resize() is the single
        // place that shows/hides, driven by strip_visibility(). This keeps a
        // user-hidden strip hidden across embeds, heals and recreates.
        self.heal_embedding();
        self.layout_and_resize();
    }

    /// Effective visibility: user preference AND not suppressed by a
    /// fullscreen app in the foreground.
    fn strip_should_show(&self) -> bool {
        strip_visibility(
            self.strip_visible.load(Ordering::Relaxed),
            self.fs_hidden.load(Ordering::Relaxed),
        ) == StripVisibility::Shown
    }

    /// Called once per second from the strip timer — ONLY for the degraded
    /// floating bar. An embedded strip lives inside the taskbar, so it can
    /// never cover a fullscreen app and needs no auto-hide.
    fn update_fullscreen_autohide(&self) {
        if self.embedded.load(Ordering::Relaxed) {
            return;
        }
        let pref_on = self.strip_visible.load(Ordering::Relaxed);
        if !pref_on {
            return; // user hid the strip themselves — nothing to manage
        }
        let fs = is_fullscreen_app_active(self.hwnd());
        let prev = self.fs_hidden.swap(fs, Ordering::Relaxed);
        if fs == prev {
            return;
        }
        unsafe {
            if fs {
                let _ = ShowWindow(self.hwnd(), SW_HIDE);
                let p = self.panel_hwnd.load(Ordering::Relaxed);
                if p != 0 {
                    let _ = ShowWindow(HWND(p as _), SW_HIDE);
                }
                crate::dblog::log("autohide: fullscreen app active, strip hidden");
            } else {
                let _ = ShowWindow(self.hwnd(), SW_SHOWNA);
                crate::dblog::log("autohide: fullscreen ended, strip restored");
            }
        }
    }

    // ==================================================================
    pub fn run(self: &Arc<Self>) -> i32 {
        unsafe {
            crate::dblog::log("run: start");
            // Per-monitor-v2：混合 DPI 多屏下 GetDpiForWindow 会给出**每块屏**的
            // DPI，配合 WM_DPICHANGED 重建字体。SYSTEM_AWARE 时全进程只有一个 DPI，
            // 条挂到 100% 屏的任务栏（48px）上时字会按 150% 画成 36px，明显挤爆。
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

            let class_name = w!("BtBatteryBarStrip");
            let hinst = HINSTANCE(GetModuleHandleW(PCWSTR::null()).unwrap().0);

            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: WNDCLASS_STYLES(CS_HREDRAW.0 | CS_VREDRAW.0),
                lpfnWndProc: Some(wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: HICON::default(),
                hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap(),
                hbrBackground: HBRUSH::default(),
                lpszMenuName: PCWSTR::null(),
                lpszClassName: class_name,
                hIconSm: HICON::default(),
            };
            if RegisterClassExW(&wc) == 0 {
                crate::dblog::log("run: register class failed");
                return 1;
            }

            // The strip starts as a plain non-topmost popup; if a taskbar is
            // present it is converted to WS_CHILD + SetParent right below.
            // WS_EX_TOPMOST is intentionally never used: the bar must not
            // float above fullscreen video/games.
            let ex = WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_LAYERED.0);
            let hwnd = CreateWindowExW(
                ex,
                class_name,
                w!("BtBatteryBar"),
                WS_POPUP,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                1,
                1,
                HWND::default(),
                HMENU::default(),
                hinst,
                None,
            )
            .unwrap();
            self.hwnd.store(hwnd.0 as i64, Ordering::Relaxed);
            let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, self.as_ref() as *const App as isize);

            // 读窗口 DPI 再建字体：150% 缩放下字体必须是 16*1.5 = 24px，
            // 否则条里会是"大任务栏 + 小字"。
            self.refresh_dpi(hwnd);
            self.recreate_fonts();

            // Broadcast sent by Explorer whenever the taskbar is (re)created.
            let tbc = RegisterWindowMessageW(w!("TaskbarCreated"));
            self.wm_taskbar_created.store(tbc, Ordering::Relaxed);

            self.add_tray_icon();
            let _ = SetTimer(hwnd, STRIP_TIMER, 1000, None);
            self.apply_color_key();

            // Hidden top-level helper: raw-input sink AND the receiver for
            // TaskbarCreated / WM_DISPLAYCHANGE / WM_SETTINGCHANGE (a
            // WS_CHILD strip and HWND_MESSAGE windows never get those).
            let helper = create_helper_window(hinst, class_name);
            self.raw_hwnd.store(helper.0 as i64, Ordering::Relaxed);
            register_raw_keyboard(helper);

            // Publish the user's visibility preference BEFORE the first
            // heal/layout pass: embedding must never show a hidden strip.
            let pref_visible = self.settings.lock().unwrap().strip_visible;
            self.strip_visible.store(pref_visible, Ordering::Relaxed);

            // Prefer real embedding into Shell_TrayWnd; falls back to a
            // floating non-topmost popup when there is no taskbar.
            // layout_and_resize() applies visibility per strip_visibility().
            self.heal_embedding();
            self.layout_and_resize();
            // last_place 就绪后立刻采一次底色：第一帧就用真实任务栏色，
            // 而不是兜底色（兜底色画出来的文字边缘会带一圈错误的混合色）。
            self.refresh_theme();

            if self.demo_mode.load(Ordering::Relaxed) {
                self.layout_and_resize();
                self.update_tray();
                self.paint();
                self.capture_self(&crate::dblog::path().with_file_name("strip-self.bmp"));
            } else {
                let (tx, rx) = channel::<()>();
                *self.refresh_tx.lock().unwrap() = Some(tx);
                {
                    let app = self.clone();
                    std::thread::Builder::new()
                        .name("bt-poll".into())
                        .spawn(move || poll_loop(app, rx))
                        .ok();
                }
                {
                    let app = self.clone();
                    let watcher = hidwatch::Watcher::start(Arc::new(move |devs| {
                        app.publish_hid(devs);
                    }));
                    *self.hid_watch.lock().unwrap() = Some(watcher);
                }
            }

            let mut msg = MSG::default();
            loop {
                let r = GetMessageW(&mut msg, HWND::default(), 0, 0);
                if r.0 == 0 || r.0 == -1 {
                    break;
                }
                let _ = TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
                // Primary recreate trigger is MSG_RECREATE_STRIP posted to
                // the helper window; this flag check is only a fallback in
                // case the helper was unavailable at schedule time.
                if self.pending_recreate.swap(false, Ordering::AcqRel) {
                    self.try_recreate_strip();
                }
            }

            // ---- normal-exit teardown (uses the CURRENT hwnd: the local
            // `hwnd` above is stale if the strip was recreated) ----
            self.shutting_down.store(true, Ordering::Release);
            let main = self.hwnd();
            if !main.0.is_null() {
                let _ = KillTimer(main, STRIP_TIMER);
                let _ = KillTimer(main, DEVICE_TIMER);
            }
            self.teardown_resources();
            self.remove_tray_icon();
            if let Some(h) = self.tray_hicon() {
                let _ = DeleteObject(HGDIOBJ(h.0));
            }
            let _ = DeleteObject(HGDIOBJ(self.name_font().0));
            let _ = DeleteObject(HGDIOBJ(self.value_font().0));
            msg.wParam.0 as i32
        }
    }

    // ================================================================== tray
    fn notify_data(&self, icon: HICON, tip: &str) -> NOTIFYICONDATAW {
        self.notify_data_for(self.hwnd(), icon, tip)
    }

    fn notify_data_for(&self, hwnd: HWND, icon: HICON, tip: &str) -> NOTIFYICONDATAW {
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NOTIFY_ICON_DATA_FLAGS(NIF_MESSAGE.0 | NIF_ICON.0 | NIF_TIP.0);
        nid.uCallbackMessage = TRAY_MSG;
        nid.hIcon = icon;
        fill_wchars(&mut nid.szTip, tip, 128);
        nid
    }

    fn add_tray_icon(&self) {
        let icon = icon::make_icon(None).unwrap();
        *self.tray_icon.lock().unwrap() = icon.0 as i64;
        let nid = self.notify_data(icon, "蓝牙电量");
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        }
    }

    fn update_tray(&self) {
        let devices = self.visible_devices();
        let snap = Snapshot {
            devices: devices.clone(),
            scanned_at_ms: 0,
            has_connected: devices.iter().any(|d| d.connected),
        };
        let worst = worst_battery(&snap);
        let icon = icon::make_icon(worst).unwrap();
        {
            let mut slot = self.tray_icon.lock().unwrap();
            if *slot != 0 {
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(*slot as *mut core::ffi::c_void));
                }
            }
            *slot = icon.0 as i64;
        }
        let tip = if snap.devices.is_empty() {
            "无设备".to_string()
        } else {
            snap.status_summary()
        };
        let nid = self.notify_data(icon, &tip);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn remove_tray_icon(&self) {
        let nid = self.notify_data(HICON::default(), "");
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    fn show_balloon(&self, title: &str, text: &str, warn: bool) {
        let icon = self.tray_hicon().unwrap_or_default();
        let mut nid = self.notify_data(icon, "");
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = if warn { NIIF_WARNING } else { NIIF_INFO };
        fill_wchars(&mut nid.szInfoTitle, title, 64);
        fill_wchars(&mut nid.szInfo, text, 256);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    // ================================================================== menu
    fn show_menu(&self) {
        unsafe {
            let Ok(root) = CreatePopupMenu() else { return };
            let Ok(m_display) = CreatePopupMenu() else {
                return;
            };
            let Ok(m_pos) = CreatePopupMenu() else { return };
            let Ok(m_dev) = CreatePopupMenu() else { return };
            let Ok(m_alert) = CreatePopupMenu() else {
                return;
            };
            let Ok(m_low) = CreatePopupMenu() else { return };
            let Ok(m_poll) = CreatePopupMenu() else {
                return;
            };
            let Ok(m_style) = CreatePopupMenu() else {
                return;
            };

            let cfg = self.settings.lock().unwrap().clone();
            let live = self.live_devices();
            let rows = cfg.rows_for_settings(&live);
            let mut keep: Vec<Vec<u16>> = Vec::new();

            append_item(m_display, MID_TOGGLE, w!("显示电量条"), cfg.strip_visible);
            append_item(m_pos, MID_POS_LEFT, w!("靠左"), cfg.dock_left());
            append_item(m_pos, MID_POS_RIGHT, w!("靠右"), !cfg.dock_left());
            let _ = CheckMenuRadioItem(
                m_pos,
                MID_POS_LEFT as u32,
                MID_POS_RIGHT as u32,
                if cfg.dock_left() {
                    MID_POS_LEFT
                } else {
                    MID_POS_RIGHT
                } as u32,
                MF_BYCOMMAND.0,
            );
            append_popup(m_display, m_pos, w!("位置"));

            let Ok(m_font) = CreatePopupMenu() else {
                return;
            };
            let cur_pct = self.text_pct.load(Ordering::Relaxed).max(0) as u32;
            let mut font_id = MID_FONT_M;
            for (id, pct) in FONT_PRESETS {
                append_item(m_font, id, preset_label(pct), cur_pct == pct);
                if cur_pct == pct {
                    font_id = id;
                }
            }
            let _ = CheckMenuRadioItem(
                m_font,
                MID_FONT_S as u32,
                MID_FONT_XL as u32,
                font_id as u32,
                MF_BYCOMMAND.0,
            );
            append_popup(m_display, m_font, w!("字号"));

            // 形态：文字（状态点 + 设备名 + 电量）/ 图标（电池字形 + 电量）
            let glyph_now = cfg.glyph_style();
            append_item(m_style, MID_STYLE_TEXT, w!("名称 + 电量"), !glyph_now);
            append_item(m_style, MID_STYLE_GLYPH, w!("电池图标"), glyph_now);
            let _ = CheckMenuRadioItem(
                m_style,
                MID_STYLE_TEXT as u32,
                MID_STYLE_GLYPH as u32,
                if glyph_now { MID_STYLE_GLYPH } else { MID_STYLE_TEXT } as u32,
                MF_BYCOMMAND.0,
            );
            append_popup(m_display, m_style, w!("形态"));

            append_popup(root, m_display, w!("显示"));

            append_item(root, MID_REFRESH, w!("立即刷新"), false);

            append_item(
                m_dev,
                MID_SHOW_OFFLINE,
                w!("显示未连接 / 离线设备"),
                cfg.show_offline,
            );
            let _ = AppendMenuW(m_dev, MF_SEPARATOR, 0, PCWSTR::null());
            let mut addrs = Vec::new();
            if rows.is_empty() {
                append_flags(
                    m_dev,
                    MENU_ITEM_FLAGS(MF_STRING.0 | MF_GRAYED.0),
                    0,
                    "暂无设备",
                    &mut keep,
                );
            } else {
                for (i, row) in rows.iter().take(MAX_MENU_DEVICES).enumerate() {
                    let id = MID_DEV_BASE + i;
                    append_flags(m_dev, checked_flag(row.shown), id, &row.label(), &mut keep);
                    addrs.push(row.address.clone());
                }
            }
            *self.settings_addrs.lock().unwrap() = addrs;
            let _ = AppendMenuW(m_dev, MF_SEPARATOR, 0, PCWSTR::null());
            // 「重命名设备」子菜单：条目显示当前生效名（有别名 → 别名（原名）），
            // 行数据（地址 + 系统原名）存入 rename_items 供 on_command 使用。
            let Ok(m_rename) = CreatePopupMenu() else { return };
            let mut rename_items: Vec<(String, String)> = Vec::new();
            if rows.is_empty() {
                append_flags(
                    m_rename,
                    MENU_ITEM_FLAGS(MF_STRING.0 | MF_GRAYED.0),
                    0,
                    "暂无设备",
                    &mut keep,
                );
            } else {
                for (i, row) in rows.iter().take(MAX_MENU_DEVICES).enumerate() {
                    let label = match cfg.custom_name(&row.address) {
                        Some(alias) => format!("{}（{}）", alias, row.name),
                        None => row.name.clone(),
                    };
                    append_flags(
                        m_rename,
                        MENU_ITEM_FLAGS(MF_STRING.0),
                        MID_RENAME_BASE + i,
                        &label,
                        &mut keep,
                    );
                    rename_items.push((row.address.clone(), row.name.clone()));
                }
            }
            *self.rename_items.lock().unwrap() = rename_items;
            append_popup(m_dev, m_rename, w!("重命名设备"));
            let _ = AppendMenuW(m_dev, MF_SEPARATOR, 0, PCWSTR::null());
            append_item(m_dev, MID_BT_ADD, w!("添加 / 连接蓝牙设备"), false);
            append_item(m_dev, MID_BT_DEVICES, w!("已连接的设备"), false);
            append_popup(root, m_dev, w!("设备"));

            append_item(m_alert, MID_NOTIFY, w!("低电量提醒"), cfg.notify_low);
            append_item(m_low, MID_LOW10, w!("10%"), cfg.low_battery_alert == 10);
            append_item(m_low, MID_LOW20, w!("20%"), cfg.low_battery_alert == 20);
            append_item(m_low, MID_LOW30, w!("30%"), cfg.low_battery_alert == 30);
            let low_id = match cfg.low_battery_alert {
                10 => MID_LOW10,
                30 => MID_LOW30,
                _ => MID_LOW20,
            };
            let _ = CheckMenuRadioItem(
                m_low,
                MID_LOW10 as u32,
                MID_LOW30 as u32,
                low_id as u32,
                MF_BYCOMMAND.0,
            );
            append_popup(m_alert, m_low, w!("阈值"));
            append_popup(root, m_alert, w!("提醒"));

            append_item(m_poll, MID_INT10, w!("10 秒"), cfg.poll_seconds == 10);
            append_item(m_poll, MID_INT30, w!("30 秒"), cfg.poll_seconds == 30);
            append_item(m_poll, MID_INT60, w!("1 分钟"), cfg.poll_seconds == 60);
            append_item(m_poll, MID_INT300, w!("5 分钟"), cfg.poll_seconds == 300);
            let poll_id = match cfg.poll_seconds {
                10 => MID_INT10,
                30 => MID_INT30,
                300 => MID_INT300,
                _ => MID_INT60,
            };
            let _ = CheckMenuRadioItem(
                m_poll,
                MID_INT10 as u32,
                MID_INT300 as u32,
                poll_id as u32,
                MF_BYCOMMAND.0,
            );
            append_popup(root, m_poll, w!("轮询间隔"));

            append_item(root, MID_AUTOSTART, w!("开机自启动"), cfg.autostart);
            let _ = AppendMenuW(root, MF_SEPARATOR, 0, PCWSTR::null());
            append_item(root, MID_EXIT, w!("退出"), false);

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            // Menus need a foreground owner to dismiss on outside clicks.
            // When embedded, our strip is a WS_CHILD, so foreground goes to
            // its root ancestor (the taskbar) instead of the child itself.
            let root_hwnd = GetAncestor(self.hwnd(), GA_ROOT);
            if !root_hwnd.0.is_null() {
                let _ = SetForegroundWindow(root_hwnd);
            }
            let ret = TrackPopupMenu(
                root,
                TRACK_POPUP_MENU_FLAGS(TPM_RIGHTBUTTON.0 | TPM_RETURNCMD.0),
                pt.x,
                pt.y,
                0,
                self.hwnd(),
                None,
            );
            let _ = DestroyMenu(root);
            let _ = keep;
            // TrackPopupMenu enters its own modal loop; post a wake-up so the
            // outer message loop reliably picks up anything queued while the
            // menu was open (dismiss-on-click etc.).
            let _ = PostMessageW(self.hwnd(), WM_NULL, WPARAM(0), LPARAM(0));
            if ret.0 != 0 {
                self.on_command(ret.0 as usize);
            }
        }
    }

    fn on_command(&self, id: usize) {
        match id {
            MID_TOGGLE => {
                let show = {
                    let mut cfg = self.settings.lock().unwrap();
                    cfg.strip_visible = !cfg.strip_visible;
                    let v = cfg.strip_visible;
                    cfg.save();
                    v
                };
                self.apply_strip_visible(show);
            }
            MID_POS_LEFT | MID_POS_RIGHT => {
                {
                    let mut cfg = self.settings.lock().unwrap();
                    cfg.strip_side = if id == MID_POS_LEFT { "left" } else { "right" }.into();
                    cfg.save();
                }
                self.mark_dirty();
            }
            MID_REFRESH => self.request_refresh(),
            id if FONT_PRESETS.iter().any(|(pid, _)| *pid == id) => {
                let pct = FONT_PRESETS
                    .iter()
                    .find(|(pid, _)| *pid == id)
                    .map(|(_, pct)| *pct)
                    .unwrap_or(crate::settings::DEFAULT_TEXT_PCT);
                {
                    let mut cfg = self.settings.lock().unwrap();
                    cfg.text_pct = pct;
                    cfg.save();
                }
                self.text_pct.store(pct as i32, Ordering::Relaxed);
                // 字号决定字体，也决定圆点/间距/胶囊宽高，因此必须重建字体并重排。
                self.recreate_fonts();
                self.mark_dirty();
                self.layout_and_resize();
            }
            MID_STYLE_TEXT | MID_STYLE_GLYPH => {
                let want = if id == MID_STYLE_GLYPH {
                    crate::settings::STYLE_GLYPH
                } else {
                    crate::settings::STYLE_TEXT
                };
                {
                    let mut cfg = self.settings.lock().unwrap();
                    if cfg.strip_style != want {
                        cfg.strip_style = want.into();
                        cfg.save();
                    }
                }
                self.hide_tip();
                // 形态改变 → 条宽与内容全变：立即重排并重绘，不等下一个 tick。
                self.mark_dirty();
                self.layout_and_resize();
                unsafe {
                    let _ = InvalidateRect(self.hwnd(), None, false);
                }
            }
            MID_INT10 | MID_INT30 | MID_INT60 | MID_INT300 => {
                let v = if id == MID_INT10 {
                    10
                } else if id == MID_INT30 {
                    30
                } else if id == MID_INT300 {
                    300
                } else {
                    60
                };
                let mut cfg = self.settings.lock().unwrap();
                cfg.poll_seconds = v;
                cfg.save();
                drop(cfg);
                self.request_refresh();
            }
            MID_AUTOSTART => {
                let on = {
                    let mut cfg = self.settings.lock().unwrap();
                    cfg.autostart = !cfg.autostart;
                    let v = cfg.autostart;
                    cfg.save();
                    v
                };
                set_autostart(on);
            }
            MID_NOTIFY => {
                let mut cfg = self.settings.lock().unwrap();
                cfg.notify_low = !cfg.notify_low;
                cfg.save();
            }
            MID_SHOW_OFFLINE => {
                let mut cfg = self.settings.lock().unwrap();
                cfg.show_offline = !cfg.show_offline;
                cfg.save();
                drop(cfg);
                self.mark_dirty();
            }
            MID_LOW10 | MID_LOW20 | MID_LOW30 => {
                let v = if id == MID_LOW10 {
                    10
                } else if id == MID_LOW30 {
                    30
                } else {
                    20
                };
                let mut cfg = self.settings.lock().unwrap();
                cfg.low_battery_alert = v;
                cfg.save();
                drop(cfg);
                self.mark_dirty();
            }
            MID_BT_ADD => open_ms_settings("ms-settings:bluetooth"),
            MID_BT_DEVICES => open_ms_settings("ms-settings:connecteddevices"),
            MID_EXIT => unsafe {
                // Mark the explicit quit FIRST so WM_DESTROY can tell it
                // apart from an Explorer-caused destroy, then take the same
                // path as WM_CLOSE.
                self.shutting_down.store(true, Ordering::Release);
                let _ = DestroyWindow(self.hwnd());
            },
            id if (MID_DEV_BASE..MID_DEV_BASE + MAX_MENU_DEVICES).contains(&id) => {
                let idx = id - MID_DEV_BASE;
                let addrs = self.settings_addrs.lock().unwrap().clone();
                if let Some(addr) = addrs.get(idx) {
                    let mut cfg = self.settings.lock().unwrap();
                    let shown = cfg.is_shown(addr);
                    cfg.set_shown(addr, !shown);
                    cfg.save();
                }
                self.mark_dirty();
            }
            id if (MID_RENAME_BASE..MID_RENAME_BASE + MAX_MENU_DEVICES).contains(&id) => {
                let idx = id - MID_RENAME_BASE;
                let item = self.rename_items.lock().unwrap().get(idx).cloned();
                let Some((addr, original)) = item else {
                    return;
                };
                // 读取必须在弹窗前完成并释放锁：对话框跑嵌套消息循环，期间
                // 定时器会经 paint / process_dirty 再次锁 settings，
                // std Mutex 不可重入 —— 持锁弹窗必死锁。
                let current = self
                    .settings
                    .lock()
                    .unwrap()
                    .custom_name(&addr)
                    .map(|s| s.to_string());
                let owner = unsafe { GetAncestor(self.hwnd(), GA_ROOT) };
                let dpi = unsafe { GetDpiForWindow(owner) };
                let alias = match crate::rename::prompt(
                    owner,
                    dpi as i32,
                    &original,
                    current.as_deref(),
                ) {
                    crate::rename::RenameResult::Cancelled => return,
                    crate::rename::RenameResult::Set(name) => name,
                    crate::rename::RenameResult::Reset => String::new(),
                };
                let changed = {
                    let mut cfg = self.settings.lock().unwrap();
                    let changed = cfg.set_custom_name(&addr, &alias);
                    if changed {
                        cfg.save();
                    }
                    changed
                };
                if changed {
                    // 与改字号（MID_FONT_*）同一刷新路径：立即重算条宽，
                    // 下一 dirty tick 重绘条与溢出面板。
                    self.mark_dirty();
                    self.layout_and_resize();
                }
            }
            _ => {}
        }
    }

    fn apply_color_key(&self) {
        // 色键 = 采样到的条背后底色（不是写死的品红）：这样背景被抠掉的同时，
        // 抗锯齿边缘混合的也正是任务栏底色 —— 文字直接"长"在任务栏上。
        let key = self.theme_key.load(Ordering::Relaxed);
        unsafe {
            let _ = SetLayeredWindowAttributes(
                self.hwnd(),
                COLORREF(key),
                255,
                LAYERED_WINDOW_ATTRIBUTES_FLAGS(LWA_COLORKEY.0),
            );
        }
    }

    /// 条背后的底色 —— 屏幕上**实际显示出来**的那个颜色。
    ///
    /// 用屏幕 DC 取条窗口**外侧**的像素：
    /// - 任务栏是 Direct2D/DWM 画的，它自己的 GDI DC 内容并不可靠（实测读到纯白），
    ///   拿它当色键会让明暗判断和抗锯齿边缘全错；
    /// - `GetDC(NULL)` 读到的是屏幕上的合成结果，半透明任务栏 + 壁纸都算进去了。
    /// 取样点必须落在我们自己窗口外面，否则读到的是条上一轮画的内容。
    /// 优先取右侧那 6px 的任务栏留白（GAP_TRAY，一定是干净底色），再退到左侧。
    fn sample_backdrop(&self) -> Option<theme::Rgb> {
        let hwnd = self.hwnd();
        if hwnd.0.is_null() {
            return None;
        }
        let mut rect = RECT::default();
        let (cy, right, left) = unsafe {
            if GetWindowRect(hwnd, &mut rect).is_err() {
                return None;
            }
            (rect.top + (rect.bottom - rect.top) / 2, rect.right, rect.left)
        };
        if right - left <= 1 || rect.bottom - rect.top <= 1 {
            return None;
        }
        unsafe {
            let dc = GetDC(HWND::default());
            let collect = |offsets: &[i32], base: i32| -> Vec<theme::Rgb> {
                let mut out = Vec::with_capacity(offsets.len());
                for d in offsets {
                    let c = GetPixel(dc, base + d, cy);
                    if c.0 != theme::CLR_INVALID_COLOR {
                        out.push(c.0);
                    }
                }
                out
            };
            // 右侧在 GAP_TRAY 之内：一定是任务栏底色，不会撞上托盘或图标。
            let mut got = collect(&[2, 3, 4, 5], right);
            if got.len() < 3 {
                got = collect(&[-2, -4, -6, -10], left);
            }
            ReleaseDC(HWND::default(), dc);
            if got.len() < 3 {
                return None;
            }
            got.sort_by_key(|c| theme::luminance(*c));
            Some(got[got.len() / 2])
        }
    }

    /// 重新采样色键并按需重绘。任务栏换主题/换壁纸/明暗切换后 1 秒内跟上。
    fn refresh_theme(&self) {
        // 采样不到就**保持上一次的色键**：来回跳回兜底色会让条每隔一秒重绘一次。
        let Some(sampled) = self.sample_backdrop() else {
            return;
        };
        let cur = self.theme_key.load(Ordering::Relaxed);
        // 合成器给的像素值有 ±1 抖动，差一点点就重绘会让条每秒闪一次。
        if theme::key_stable(cur, sampled) {
            return;
        }
        if self.theme_key.swap(sampled, Ordering::Relaxed) != sampled {
            // 明暗文字、状态色都由它推导，所以这行日志能解释"为什么字变成深色了"。
            crate::dblog::log(&format!("theme: taskbar backdrop -> #{sampled:06X}"));
            self.apply_color_key();
            unsafe {
                let _ = InvalidateRect(self.hwnd(), None, false);
            }
        }
    }

    /// 条背后的底色（色键色），每次绘制时由此推导整套配色。
    fn theme(&self) -> theme::Theme {
        theme::Theme::from_key(self.theme_key.load(Ordering::Relaxed))
    }

    /// Legacy compatibility hook (the old `topmost` setting / menu entry is
    /// gone). Embedding made global TopMost unnecessary and harmful — it made
    /// the bar float above fullscreen video — so this now ONLY ever clears
    /// TopMost on the degraded floating bar and never raises any window.
    #[allow(dead_code)]
    pub fn apply_topmost(&self, _top: bool) {
        if self.embedded.load(Ordering::Relaxed) {
            return; // embedded children must never touch z-order globally
        }
        unsafe {
            let _ = SetWindowPos(
                self.hwnd(),
                HWND_NOTOPMOST,
                0,
                0,
                0,
                0,
                SET_WINDOW_POS_FLAGS(SWP_NOMOVE.0 | SWP_NOSIZE.0 | SWP_NOACTIVATE.0),
            );
        }
    }

    // ================================================================== embedding
    /// Self-healing re-anchor, called every second and on TaskbarCreated /
    /// WM_DISPLAYCHANGE / WM_SETTINGCHANGE:
    /// - no taskbar          -> detach to a floating non-topmost popup
    /// - taskbar + no parent -> (re-)embed via WS_CHILD + SetParent
    /// - wrong parent        -> detach and re-embed into the current one
    fn heal_embedding(&self) {
        let hwnd = self.hwnd();
        if hwnd.0.is_null() {
            return;
        }
        unsafe {
            let shell = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()).unwrap_or_default();
            if shell.0.is_null() {
                if self.embedded.swap(false, Ordering::Relaxed) {
                    self.detach_to_floating();
                }
                self.taskbar_hwnd.store(0, Ordering::Relaxed);
                return;
            }
            self.taskbar_hwnd.store(shell.0 as i64, Ordering::Relaxed);
            let parent_ok = self.embedded.load(Ordering::Relaxed)
                && GetParent(hwnd).map(|p| p == shell).unwrap_or(false);
            if parent_ok {
                return; // healthy: still parented to the live taskbar
            }
            if self.embedded.load(Ordering::Relaxed) {
                // Parented to something stale: detach before re-parenting.
                let _ = SetParent(hwnd, HWND::default());
                self.embedded.store(false, Ordering::Relaxed);
            }
            if !self.embed_into_taskbar(shell) && self.strip_should_show() {
                // Degraded mode: make sure the floating bar is visible (only
                // when the visibility policy says so — never for a user-
                // hidden strip).
                let _ = ShowWindow(hwnd, SW_SHOWNA);
            }
        }
    }

    /// Switch the strip to WS_CHILD, drop WS_EX_TOPMOST and SetParent it into
    /// `shell` (Shell_TrayWnd). Returns false when SetParent failed — the
    /// caller then keeps the strip as an independent non-topmost popup.
    unsafe fn embed_into_taskbar(&self, shell: HWND) -> bool {
        let hwnd = self.hwnd();
        if hwnd.0.is_null() || shell.0.is_null() {
            return false;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let new_style = (style & !WS_POPUP.0) | WS_CHILD.0;
        if new_style != style {
            SetWindowLongPtrW(hwnd, GWL_STYLE, new_style as isize);
        }
        // Never topmost — neither floating nor embedded.
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let new_ex = ex & !WS_EX_TOPMOST.0;
        if new_ex != ex {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex as isize);
        }
        match SetParent(hwnd, shell) {
            Ok(_) => {
                self.embedded.store(true, Ordering::Relaxed);
                self.taskbar_hwnd.store(shell.0 as i64, Ordering::Relaxed);
                // An embedded strip can't cover fullscreen apps; clear any
                // stale auto-hide from a previous degraded session.
                self.fs_hidden.store(false, Ordering::Relaxed);
                self.embed_fail_logged.store(0, Ordering::Relaxed);
                crate::dblog::log("taskbar: embedded into Shell_TrayWnd (WS_CHILD + SetParent)");
                // Visibility is decided by layout_and_resize() via
                // strip_visibility() — a user-hidden strip stays hidden.
                self.layout_and_resize();
                true
            }
            Err(e) => {
                // heal_embedding 每秒都会重试，因此这里只在**首次失败 / 错误变化**时
                // 记录：真机日志里这一行曾以每秒一条的速度刷了 60+ 次。
                let code = e.code().0 as u32;
                if self.embed_fail_logged.swap(code, Ordering::Relaxed) != code {
                    crate::dblog::log(&format!(
                        "taskbar: SetParent failed ({e}); degrading to floating non-topmost bar"
                    ));
                }
                // Restore popup style so the fallback behaves like before.
                SetWindowLongPtrW(
                    hwnd,
                    GWL_STYLE,
                    ((new_style & !WS_CHILD.0) | WS_POPUP.0) as isize,
                );
                false
            }
        }
    }

    /// Leave the (dying or dead) taskbar: undo WS_CHILD/SetParent and become
    /// an independent WS_POPUP again — deliberately WITHOUT WS_EX_TOPMOST so
    /// fullscreen video/games stay uncovered.
    unsafe fn detach_to_floating(&self) {
        let hwnd = self.hwnd();
        if hwnd.0.is_null() {
            return;
        }
        let _ = SetParent(hwnd, HWND::default());
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        SetWindowLongPtrW(
            hwnd,
            GWL_STYLE,
            ((style & !WS_CHILD.0) | WS_POPUP.0) as isize,
        );
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (ex & !WS_EX_TOPMOST.0) as isize);
        self.taskbar_hwnd.store(0, Ordering::Relaxed);
        crate::dblog::log("taskbar: detached to floating non-topmost mode");
        self.layout_and_resize();
    }

    /// Kick off the recreate pipeline after an unexpected destroy. Safe to
    /// call from inside WM_DESTROY: it only sets a flag and POSTS a message
    /// to the still-alive helper window, so the actual rebuild happens later
    /// on the UI thread instead of starving inside GetMessage.
    fn schedule_recreate(&self) {
        self.pending_recreate.store(true, Ordering::Release);
        self.recreate_attempts.store(0, Ordering::Relaxed);
        let helper = HWND(self.raw_hwnd.load(Ordering::Relaxed) as _);
        if !helper.0.is_null() {
            unsafe {
                let _ = PostMessageW(helper, MSG_RECREATE_STRIP, WPARAM(0), LPARAM(0));
            }
        }
        // If the helper is somehow gone, the message loop's pending_recreate
        // fallback check still triggers a rebuild on the next dispatched
        // message.
    }

    /// One recreate attempt on the UI thread. On failure it arms a
    /// helper-window timer to retry later — it NEVER sleeps the UI thread.
    fn try_recreate_strip(&self) {
        if self.shutting_down.load(Ordering::Acquire) {
            self.pending_recreate.store(false, Ordering::Release);
            return;
        }
        if self.hwnd.load(Ordering::Relaxed) != 0 {
            // Spurious trigger while a strip already exists: nothing to do.
            self.pending_recreate.store(false, Ordering::Release);
            return;
        }
        // Guard against overlapping attempts (message + timer can queue up).
        if self.recreating.swap(true, Ordering::AcqRel) {
            return;
        }
        match unsafe { self.create_strip_window_once() } {
            Ok(h) => {
                self.recreate_attempts.store(0, Ordering::Relaxed);
                self.pending_recreate.store(false, Ordering::Release);
                unsafe { self.finish_recreate(h) };
            }
            Err(e) => {
                let n = self.recreate_attempts.fetch_add(1, Ordering::Relaxed) + 1;
                if n == 1 || n % 10 == 0 {
                    crate::dblog::log(&format!(
                        "taskbar: recreate attempt {n} failed ({e}); retrying via helper timer"
                    ));
                }
                let helper = HWND(self.raw_hwnd.load(Ordering::Relaxed) as _);
                if !helper.0.is_null() {
                    unsafe {
                        let _ = SetTimer(helper, RECREATE_TIMER, RECREATE_RETRY_MS, None);
                    }
                }
                // Keep pending_recreate set so the message-loop fallback can
                // also fire if the helper dies before the timer does.
            }
        }
        self.recreating.store(false, Ordering::Release);
    }

    /// Single CreateWindow attempt for the strip — no retries, no sleeping.
    unsafe fn create_strip_window_once(&self) -> windows::core::Result<HWND> {
        const CLASS_NAME: PCWSTR = w!("BtBatteryBarStrip");
        let hinst = HINSTANCE(GetModuleHandleW(PCWSTR::null()).unwrap().0);
        let ex = WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_LAYERED.0);
        CreateWindowExW(
            ex,
            CLASS_NAME,
            w!("BtBatteryBar"),
            WS_POPUP,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1,
            1,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )
    }

    /// Wire up a freshly created strip window after an unexpected destroy.
    unsafe fn finish_recreate(&self, hwnd: HWND) {
        crate::dblog::log("taskbar: strip window recreated");
        self.hwnd.store(hwnd.0 as i64, Ordering::Relaxed);
        let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, self as *const App as isize);
        let _ = SetTimer(hwnd, STRIP_TIMER, 1000, None);
        self.apply_color_key();
        // Click-hit ranges from the dead window must not survive.
        *self.overflow_x.lock().unwrap() = (0, 0);
        self.add_tray_icon();
        // Applies visibility strictly per strip_visibility(): a strip the
        // user hid stays hidden after the Explorer rebuild.
        self.layout_and_resize();
        self.heal_embedding();
        crate::dblog::log("taskbar: recreate complete");
    }

    /// Close and destroy the overflow device panel, if one exists. Needed on
    /// unexpected destroys: the panel is an independent topmost popup that
    /// would otherwise linger on screen with no strip left to dismiss it.
    fn destroy_panel(&self) {
        let p = self.panel_hwnd.swap(0, Ordering::Relaxed);
        if p != 0 {
            unsafe {
                let _ = DestroyWindow(HWND(p as _));
            }
        }
    }

    /// 销毁悬停提示（条被 Explorer 拆掉 / 正常退出时用），防止它留在屏幕上。
    fn destroy_tip(&self) {
        let t = self.tip_hwnd.swap(0, Ordering::Relaxed);
        if t != 0 {
            unsafe {
                let _ = DestroyWindow(HWND(t as _));
            }
        }
    }

    /// 收掉悬停提示（不改 hover 状态：目标切换由 on_strip_hover 决定）。
    fn hide_tip(&self) {
        let t = self.tip_hwnd.load(Ordering::Relaxed);
        if t != 0 {
            unsafe {
                let _ = ShowWindow(HWND(t as _), SW_HIDE);
            }
        }
    }

    /// Release everything the app owns on normal exit (raw/helper sink,
    /// overflow panel, poll channel, HID watcher). Idempotent: WM_DESTROY
    /// runs it and the post-loop cleanup in run() may run it again.
    fn teardown_resources(&self) {
        unregister_raw_keyboard();
        let raw = HWND(self.raw_hwnd.swap(0, Ordering::Relaxed) as _);
        if !raw.0.is_null() {
            unsafe {
                let _ = DestroyWindow(raw);
            }
        }
        self.destroy_panel();
        self.destroy_tip();
        *self.hid_watch.lock().unwrap() = None;
        *self.refresh_tx.lock().unwrap() = None;
    }

    // ================================================================== layout
    fn layout_and_resize(&self) {
        let layout = self.compute_layout();
        let width = layout.width;
        *self.layout.lock().unwrap() = layout;
        let place = self.desired_placement(width);
        *self.last_place.lock().unwrap() = place;
        // Single visibility policy for show AND hide — embedding, healing
        // and recreating all funnel through here.
        let visible = strip_visibility(
            self.strip_visible.load(Ordering::Relaxed),
            self.fs_hidden.load(Ordering::Relaxed),
        ) == StripVisibility::Shown;
        unsafe {
            let hwnd = self.hwnd();
            let mut flags =
                SET_WINDOW_POS_FLAGS(SWP_NOZORDER.0 | SWP_NOACTIVATE.0 | SWP_FRAMECHANGED.0);
            if visible {
                flags = SET_WINDOW_POS_FLAGS(flags.0 | SWP_SHOWWINDOW.0);
            }
            // Embedded: x/y are in the taskbar's client coords. Floating:
            // screen coords. Both handled by desired_placement().
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                place.x,
                place.y,
                place.w,
                place.h,
                flags,
            );
            if !visible {
                let _ = ShowWindow(hwnd, SW_HIDE);
                // 条藏了，贴在它上方的悬停提示不能留在屏幕上。
                self.hide_tip();
            }
        }
    }

    /// Compute where the strip should be right now.
    /// - embedded: pure math against the taskbar's own client rect
    /// - degraded (SetParent failed / no taskbar): dock to the work-area edge
    ///
    /// 降级时**不再**把浮动条盖在任务栏矩形上：任务栏是 WS_EX_TOPMOST，而本窗口
    /// 刻意从不置顶（见 `apply_topmost`），盖上去只会被任务栏挡住 = 用户看不到条
    /// （真机日志里 SetParent 失败 64 次，正是这条路径）。改为贴工作区边缘：
    /// 可见、不置顶、不挡全屏窗口，且现有的全屏自动隐藏照常生效。
    fn desired_placement(&self, width: i32) -> StripPlace {
        let dock_left = self.settings.lock().unwrap().dock_left();
        let m = self.metrics();
        if self.embedded.load(Ordering::Relaxed) {
            if let Some((tb_client, tray_left)) = taskbar_client_geometry() {
                let (x, y, w, h) =
                    strip_placement_in_taskbar(tb_client, tray_left, dock_left, width, &m);
                return StripPlace { x, y, w, h };
            }
            // Geometry hiccup while flagged embedded: stay put this tick.
            return *self.last_place.lock().unwrap();
        }
        unsafe {
            let mut wa = RECT::default();
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut wa as *mut _ as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
            let strip_h = m.sc(STRIP_HEIGHT);
            let x = if dock_left {
                wa.left + m.sc(LEFT_INSET)
            } else {
                wa.right - width - m.sc(6)
            };
            StripPlace {
                x,
                y: wa.bottom - strip_h - m.sc(6),
                w: width,
                h: strip_h,
            }
        }
    }

    /// Measure devices against the taskbar width budget. Devices that no
    /// longer fit are counted into `overflow` and shown as a "+n" pill that
    /// opens the full-device popup panel.
    fn compute_layout(&self) -> StripLayout {
        unsafe {
            let m = self.metrics();
            let dc = GetDC(HWND::default());
            let mut all = self.visible_devices();
            // 别名只在显示层生效：条与溢出面板用别名；菜单/托盘提示/低电量
            // 提醒读原始快照，保持系统原名（spec §4）。
            let glyph = {
                let cfg = self.settings.lock().unwrap();
                cfg.apply_display_names(&mut all);
                cfg.glyph_style()
            };
            // 工作区读失败时 max_strip_width() 会是 0，.min(0) 会做出 0 像素宽的窗口；
            // 至少留一个最小条宽。
            let max_w = max_strip_width().max(m.st(MIN_STRIP_WIDTH));
            let dev_gap = if glyph { GLYPH_DEV_GAP } else { DEV_GAP };
            let mut chosen: Vec<Device> = Vec::new();
            let mut w = 0i32;
            let mut overflow = 0usize;
            for (i, d) in all.iter().enumerate() {
                let oldp = SelectObject(dc, HGDIOBJ(self.value_font().0));
                let (vw, _) = text_size(dc, &value_text(d));
                let _ = SelectObject(dc, oldp);
                // 图标形态不量设备名 —— 条上根本不画它（只在悬停提示里出现）。
                let body = if glyph {
                    m.st(GLYPH_W) + m.st(GLYPH_GAP) + vw
                } else {
                    let oldn = SelectObject(dc, HGDIOBJ(self.name_font().0));
                    let (tw, _) = text_size(dc, &d.name);
                    let _ = SelectObject(dc, oldn);
                    m.st(DOT) + m.st(DOT_GAP) + tw + m.st(NAME_GAP) + vw
                };
                let item_w = if i == 0 { 0 } else { m.st(dev_gap) } + body;
                let more_after = all.len() - i > 1;
                // Reserve room for the "+n" label whenever something might be cut.
                let reserve = if more_after {
                    m.st(OVERFLOW_PILL_MIN)
                } else {
                    0
                };
                if w + item_w + reserve > max_w - m.st(MARGIN_X) * 2 {
                    overflow = all.len() - i;
                    break;
                }
                w += item_w;
                chosen.push(d.clone());
            }
            if overflow > 0 {
                w += m.st(dev_gap) + m.st(OVERFLOW_PILL_MIN);
            }
            let _ = ReleaseDC(HWND::default(), dc);
            StripLayout {
                devices: chosen,
                overflow,
                width: (w + m.st(MARGIN_X) * 2).max(m.st(80)).min(max_w),
            }
        }
    }

    fn cached_layout(&self) -> StripLayout {
        self.layout.lock().unwrap().clone()
    }

    /// Idle-tick re-anchor: verify the taskbar hasn't moved/resized.
    /// Self-healing (heal_embedding) and fullscreen auto-hide are handled
    /// once per tick in on_timer() — NOT here — so a data-ready message and
    /// the strip timer can't run them twice in the same tick.
    fn reanchor_if_needed(&self) {
        if !self.strip_visible.load(Ordering::Relaxed) {
            return;
        }
        if self.embedded.load(Ordering::Relaxed) && self.fs_hidden.swap(false, Ordering::Relaxed) {
            // Stale fullscreen-hide flag on an embedded strip: embedded
            // windows live inside the taskbar and are never covered.
            unsafe {
                let _ = ShowWindow(self.hwnd(), SW_SHOWNA);
            }
        }
        let width = self.cached_layout().width.max(80);
        let want = self.desired_placement(width);
        if *self.last_place.lock().unwrap() != want {
            self.layout_and_resize();
        }
    }

    // ================================================================== paint
    fn paint(&self) {
        unsafe {
            let hwnd = self.hwnd();
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let w = rc.right.max(1);
            let h = rc.bottom.max(1);

            // 32bpp top-down DIB：同一块内存既给 GDI 画抗锯齿文字，也让我们直接
            // 写像素画抗锯齿图形（GDI 的 Ellipse / RoundRect 都是硬边的）。
            let md = CreateCompatibleDC(hdc);
            let mut bi = BITMAPINFOHEADER::default();
            bi.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.biWidth = w;
            bi.biHeight = -h; // top-down
            bi.biPlanes = 1;
            bi.biBitCount = 32;
            bi.biCompression = BI_RGB.0;
            let bmi = BITMAPINFO {
                bmiHeader: bi,
                bmiColors: [std::mem::zeroed()],
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let dib = match CreateDIBSection(md, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) => b,
                Err(_) => {
                    let _ = DeleteDC(md);
                    let _ = EndPaint(hwnd, &ps);
                    return;
                }
            };
            let oldbmp = SelectObject(md, HGDIOBJ(dib.0));

            let theme = self.theme();
            let key = theme.key;
            let mut cv = Canvas::new(bits as *mut u8, w, h);
            cv.clear(key);
            // 透明背景 + BkColor = 色键色：就算实现用 BkColor 合成抗锯齿边缘，
            // 混合对象也仍然是任务栏底色。
            let _ = SetBkMode(md, TRANSPARENT);
            let _ = SetBkColor(md, COLORREF(key));

            let layout = self.cached_layout();
            let devices = &layout.devices;
            let (low_alert, glyph) = {
                let cfg = self.settings.lock().unwrap();
                (cfg.low_battery_alert, cfg.glyph_style())
            };
            let dev_gap = if glyph { GLYPH_DEV_GAP } else { DEV_GAP };
            let cy = h / 2;
            let m = self.metrics();
            // 每次重画都先清掉上一条的 "+n" 热区：否则溢出消失后旧热区仍在，
            // 点到条上会莫名其妙弹出设备面板（而不是"立即刷新"）。
            *self.overflow_x.lock().unwrap() = (0, 0);
            let mut cells: Vec<(i32, i32)> = Vec::new();
            let mut cx = m.st(MARGIN_X);

            if devices.is_empty() {
                let old = SelectObject(md, HGDIOBJ(self.name_font().0));
                let (_, th) = text_size(md, "暂无设备");
                draw_text_soft(md, cx, cy - th / 2, "暂无设备", theme.fg_dim, theme.shadow);
                let _ = SelectObject(md, old);
            } else if glyph {
                // 形态「图标」：迷你电池字形 + 电量。设备名不占条宽，走悬停提示。
                let gw = m.st(GLYPH_W);
                let gh = m.st(GLYPH_H);
                for (i, d) in devices.iter().enumerate() {
                    cx += if i == 0 { 0 } else { m.st(dev_gap) };
                    let cell_left = cx;
                    let shell = theme.accent(d.connected, d.battery, low_alert);
                    let fill = if d.connected {
                        d.battery.map(|v| (theme.state(true, Some(v), low_alert), v))
                    } else {
                        None
                    };
                    // 字形只是细描边，壁纸透出来的花底上容易丢：先垫一层软阴影。
                    battery_glyph(
                        &mut cv,
                        cx + 1,
                        cy - gh / 2 + 1,
                        gw,
                        gh,
                        theme.shadow,
                        None,
                    );
                    battery_glyph(&mut cv, cx, cy - gh / 2, gw, gh, shell, fill);
                    cx += gw + m.st(GLYPH_GAP);

                    let vtext = value_text(d);
                    let vcol = theme.accent(d.connected, d.battery, low_alert);
                    let old = SelectObject(md, HGDIOBJ(self.value_font().0));
                    let (vw, vh) = text_size(md, &vtext);
                    draw_text_soft(md, cx, cy - vh / 2, &vtext, vcol, theme.shadow);
                    let _ = SelectObject(md, old);
                    cx += vw;
                    cells.push((cell_left, cx));
                }
            } else {
                // 形态「文字」：状态点 + 设备名 + 电量。没有容器、没有描边 ——
                // 对比度交给任务栏明暗采样（theme()），描边只会把字糊掉。
                for (i, d) in devices.iter().enumerate() {
                    cx += if i == 0 { 0 } else { m.st(dev_gap) };

                    let dot = m.st(DOT);
                    let dcol = theme.state(d.connected, d.battery, low_alert);
                    // 圆心落在像素中心线（y+0.5）上，圆的上下顶点才是实的
                    cv.disc(
                        cx as f32 + dot as f32 / 2.0,
                        cy as f32 + 0.5,
                        dot as f32 / 2.0,
                        dcol,
                    );
                    cx += dot + m.st(DOT_GAP);

                    let name_col = if d.connected { theme.fg } else { theme.fg_dim };
                    let old = SelectObject(md, HGDIOBJ(self.name_font().0));
                    let (tw, th) = text_size(md, &d.name);
                    draw_text_soft(md, cx, cy - th / 2, &d.name, name_col, theme.shadow);
                    let _ = SelectObject(md, old);
                    cx += tw + m.st(NAME_GAP);

                    let vtext = value_text(d);
                    let vcol = match d.battery {
                        None => theme.fg_dim,
                        Some(v) if v <= low_alert => theme.state_low,
                        Some(_) => theme.fg,
                    };
                    let old2 = SelectObject(md, HGDIOBJ(self.value_font().0));
                    let (vw, vh) = text_size(md, &vtext);
                    draw_text_soft(md, cx, cy - vh / 2, &vtext, vcol, theme.shadow);
                    let _ = SelectObject(md, old2);
                    cx += vw;
                }
            }

            // "+n"：装不下的设备数（不再是灰色胶囊，只是一行半粗文字）。
            // 点它弹出完整设备面板。
            if !devices.is_empty() && layout.overflow > 0 {
                cx += m.st(dev_gap);
                let text = format!("+{}", layout.overflow);
                let old3 = SelectObject(md, HGDIOBJ(self.value_font().0));
                let (tw, th) = text_size(md, &text);
                draw_text_soft(md, cx, cy - th / 2, &text, theme.fg, theme.shadow);
                let _ = SelectObject(md, old3);
                *self.overflow_x.lock().unwrap() = (cx - 2, cx + tw + 3);
            }
            *self.cells.lock().unwrap() = cells;

            // 重绘**不能**把悬停提示吞掉（数据一刷新就重绘，提示会一闪就没）。
            // 这里按重绘后的热区重新对齐一次：还对得上就刷新文本/位置，
            // 索引已经失效（设备被裁掉）才收掉。
            let hover = self.hover_cell.load(Ordering::Relaxed);
            let tip = self.tip_hwnd.load(Ordering::Relaxed);
            if hover >= 0 && tip != 0 && IsWindowVisible(HWND(tip as _)).as_bool() {
                match devices.get(hover as usize) {
                    Some(d) => self.show_tip(&d.name, hover as usize),
                    None => {
                        self.hide_tip();
                        self.hover_cell.store(-1, Ordering::Relaxed);
                    }
                }
            }

            let _ = BitBlt(
                hdc,
                0,
                0,
                rc.right,
                rc.bottom,
                md,
                0,
                0,
                ROP_CODE(0x00CC0020),
            );
            let _ = SelectObject(md, oldbmp);
            let _ = DeleteObject(HGDIOBJ(dib.0));
            let _ = DeleteDC(md);
            let _ = EndPaint(hwnd, &ps);
        }
    }

    // ==================================================================
    fn on_timer(&self) {
        // 任务栏底色/主题可能随时变：色键和明暗文字必须跟上（便宜，5 次 GetPixel）。
        self.refresh_theme();
        // Cheap check first: fullscreen detection costs one foreground query.
        self.update_fullscreen_autohide();
        // Heal EVERY tick — even when the data is not dirty and even when the
        // user hid the strip. This keeps the Explorer self-healing state
        // fresh so a later "show" from the tray works immediately.
        self.heal_embedding();
        self.process_dirty_or_reanchor();
    }

    /// Repaint/relayout when new data arrived, else do the idle re-anchor.
    fn process_dirty_or_reanchor(&self) {
        if self.dirty.swap(false, Ordering::Acquire) {
            self.layout_and_resize();
            self.update_tray();
            unsafe {
                let hwnd = self.hwnd();
                let _ = InvalidateRect(hwnd, None, false);
            }
            if self.panel_hwnd.load(Ordering::Relaxed) != 0 {
                self.size_and_paint_panel();
            }
            self.drain_alerts();
        } else {
            self.reanchor_if_needed();
        }
    }

    // ================================================= overflow device panel
    /// Full list shown in the popup panel: everything that passes the
    /// show/hide + offline filter, including devices cut from the strip.
    fn panel_devices(&self) -> Vec<Device> {
        let mut devs = self.visible_devices();
        // 与 compute_layout 同一收口：溢出面板也显示别名。
        let cfg = self.settings.lock().unwrap();
        cfg.apply_display_names(&mut devs);
        devs
    }

    fn toggle_panel(&self) {
        if self.panel_hwnd.load(Ordering::Relaxed) != 0
            && unsafe { IsWindowVisible(HWND(self.panel_hwnd.load(Ordering::Relaxed) as _)) }
                .as_bool()
        {
            self.hide_panel();
        } else {
            self.show_panel();
        }
    }

    fn hide_panel(&self) {
        let h = self.panel_hwnd.load(Ordering::Relaxed);
        if h != 0 {
            unsafe {
                let _ = ShowWindow(HWND(h as _), SW_HIDE);
            }
        }
    }

    fn show_panel(&self) {
        let hwnd = self.ensure_panel();
        if hwnd.0.is_null() {
            return;
        }
        self.size_and_paint_panel();
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNA);
            let _ = SetForegroundWindow(hwnd);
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
                hIcon: HICON::default(),
                hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH::default(),
                lpszMenuName: PCWSTR::null(),
                lpszClassName: class_name,
                hIconSm: HICON::default(),
            };
            // ERROR_CLASS_ALREADY_EXISTS on second call is fine.
            let _ = RegisterClassExW(&wc);
            let ex = WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0 | WS_EX_LAYERED.0);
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
                HMENU::default(),
                hinst,
                None,
            );
            match hwnd {
                Ok(h) => {
                    self.panel_hwnd.store(h.0 as i64, Ordering::Relaxed);
                    let _ = SetLayeredWindowAttributes(
                        h,
                        COLORREF(theme::CHROMA),
                        255,
                        LAYERED_WINDOW_ATTRIBUTES_FLAGS(LWA_COLORKEY.0),
                    );
                    h
                }
                Err(_) => HWND::default(),
            }
        }
    }

    /// Resize the panel to fit its rows and repaint (also re-anchors it just
    /// above the strip).
    fn size_and_paint_panel(&self) {
        let hwnd = HWND(self.panel_hwnd.load(Ordering::Relaxed) as _);
        if hwnd.0.is_null() {
            return;
        }
        let devices = self.panel_devices();
        let (w, h) = self.measure_panel(&devices);
        unsafe {
            let mut sr = RECT::default();
            let _ = GetWindowRect(self.hwnd(), &mut sr);
            let mut wa = RECT::default();
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut wa as *mut _ as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
            let x = (sr.right - w - 2).max(wa.left + 4);
            let gap = self.metrics().sc(GAP_TRAY);
            let mut y = sr.top - h - gap;
            if y < wa.top {
                y = (sr.bottom + gap).min(wa.bottom - h - 4);
            }
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                x,
                y,
                w,
                h,
                SET_WINDOW_POS_FLAGS(SWP_NOZORDER.0 | SWP_NOACTIVATE.0),
            );
            let _ = InvalidateRect(hwnd, None, false);
        }
    }

    fn measure_panel(&self, devices: &[Device]) -> (i32, i32) {
        unsafe {
            let m = self.metrics();
            let dc = GetDC(HWND::default());
            let mut name_w = m.st(60);
            let mut val_w = m.st(40);
            for d in devices {
                let oldn = SelectObject(dc, HGDIOBJ(self.name_font().0));
                let (tw, _) = text_size(dc, &d.name);
                let _ = SelectObject(dc, oldn);
                let oldp = SelectObject(dc, HGDIOBJ(self.value_font().0));
                let (pw, _) = text_size(dc, &value_text(d));
                let _ = SelectObject(dc, oldp);
                name_w = name_w.max(tw);
                val_w = val_w.max(pw);
            }
            let _ = ReleaseDC(HWND::default(), dc);
            let rows = devices.len() as i32;
            let mut h = rows.max(1) * m.st(PANEL_ROW_H) + m.st(PANEL_PAD) * 2;
            // 面板是独立弹出窗口：设备多时不能高过工作区，否则顶部几行永远看不到。
            let mut wa = RECT::default();
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut wa as *mut _ as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
            if wa.bottom > wa.top {
                h = h.min((wa.bottom - wa.top) - m.sc(16));
            }
            (
                m.st(MARGIN_X) * 2
                    + m.st(DOT)
                    + m.st(DOT_GAP)
                    + name_w
                    + m.st(PANEL_GAP_X)
                    + val_w,
                h,
            )
        }
    }

    fn paint_panel(&self, hwnd: HWND) {
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);

            let w = rc.right.max(1);
            let h = rc.bottom.max(1);
            // 32bpp top-down DIB：与条同一套画法（几何用 Canvas 抗锯齿，文字用 GDI）。
            let md = CreateCompatibleDC(hdc);
            let mut bi = BITMAPINFOHEADER::default();
            bi.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.biWidth = w;
            bi.biHeight = -h; // top-down
            bi.biPlanes = 1;
            bi.biBitCount = 32;
            bi.biCompression = BI_RGB.0;
            let bmi = BITMAPINFO {
                bmiHeader: bi,
                bmiColors: [std::mem::zeroed()],
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let dib = match CreateDIBSection(md, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) => b,
                Err(_) => {
                    let _ = DeleteDC(md);
                    let _ = EndPaint(hwnd, &ps);
                    return;
                }
            };
            let oldbmp = SelectObject(md, HGDIOBJ(dib.0));
            // 面板是一张不透明卡片：文字与圆点都坐在 CARD 上，抗锯齿边缘混合的
            // 就是卡片色，所以同样不需要描边（色键因此永远匹配不到任何像素）。
            let theme = theme::Theme::from_key(theme::CARD);
            let mut cv = Canvas::new(bits as *mut u8, w, h);
            cv.clear(theme::CARD);
            let _ = SetBkMode(md, TRANSPARENT);
            let _ = SetBkColor(md, COLORREF(theme::CARD));

            let low_alert = self.settings.lock().unwrap().low_battery_alert;
            let devices = self.panel_devices();
            let m = self.metrics();
            for (i, d) in devices.iter().enumerate() {
                let y = m.st(PANEL_PAD) + i as i32 * m.st(PANEL_ROW_H);
                let cy = y + m.st(PANEL_ROW_H) / 2;
                let dot = m.st(DOT);
                let dcol = theme.state(d.connected, d.battery, low_alert);
                cv.disc(
                    m.st(MARGIN_X) as f32 + dot as f32 / 2.0,
                    cy as f32 + 0.5,
                    dot as f32 / 2.0,
                    dcol,
                );

                let name_col = if d.connected { theme.fg } else { theme.fg_dim };
                let nx = m.st(MARGIN_X) + dot + m.st(DOT_GAP);
                let old = SelectObject(md, HGDIOBJ(self.name_font().0));
                let (_, th) = text_size(md, &d.name);
                draw_text(md, nx, cy - th / 2, &d.name, name_col);
                let _ = SelectObject(md, old);

                // 电量不再装在色块里：右对齐的半粗数字，只有异常才上色。
                let ptext = value_text(d);
                let pcol = match d.battery {
                    None => theme.fg_dim,
                    Some(v) if v <= low_alert => theme.state_low,
                    Some(_) => theme.fg,
                };
                let old2 = SelectObject(md, HGDIOBJ(self.value_font().0));
                let (pw, ph) = text_size(md, &ptext);
                let px = w - m.st(MARGIN_X) - pw;
                draw_text(md, px, cy - ph / 2, &ptext, pcol);
                let _ = SelectObject(md, old2);
            }

            let _ = BitBlt(
                hdc,
                0,
                0,
                rc.right,
                rc.bottom,
                md,
                0,
                0,
                ROP_CODE(0x00CC0020),
            );
            let _ = SelectObject(md, oldbmp);
            let _ = DeleteObject(HGDIOBJ(dib.0));
            let _ = DeleteDC(md);
            let _ = EndPaint(hwnd, &ps);
        }
    }

    unsafe fn handle_panel_message(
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
            WM_LBUTTONUP | WM_RBUTTONUP | WM_KILLFOCUS => {
                self.hide_panel();
                LRESULT(0)
            }
            WM_DESTROY => {
                self.panel_hwnd.store(0, Ordering::Relaxed);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    // ============================================ hover tooltip (glyph style)
    /// 形态=图标 时设备名不在条上，靠悬停提示补上。这里只记录鼠标压在哪个热区：
    /// 目标变了才收提示、重开计时（400ms），鼠标连续扫过多个设备不会连闪。
    fn on_strip_hover(&self, x: i32, _y: i32) {
        let hit = {
            let cells = self.cells.lock().unwrap();
            cells
                .iter()
                .position(|(l, r)| x >= *l && x < *r)
                .map(|i| i as i32)
                .unwrap_or(-1)
        };
        if self.hover_cell.swap(hit, Ordering::Relaxed) == hit {
            return;
        }
        self.hide_tip();
        unsafe {
            let hwnd = self.hwnd();
            let _ = KillTimer(hwnd, TIP_TIMER);
            if hit >= 0 {
                let _ = SetTimer(hwnd, TIP_TIMER, TIP_DELAY_MS, None);
            }
        }
    }

    /// TIP_TIMER 到点：显示当前悬停设备的名字。
    fn show_tip_for_hover(&self) {
        let idx = self.hover_cell.load(Ordering::Relaxed);
        if idx < 0 {
            return;
        }
        let name = self
            .cached_layout()
            .devices
            .get(idx as usize)
            .map(|d| d.name.clone());
        if let Some(name) = name {
            self.show_tip(&name, idx as usize);
        }
    }

    /// 把提示框放到指定热区正上方（贴边时改放到条下方，并夹回工作区）。
    fn show_tip(&self, text: &str, cell: usize) {
        let tip = self.ensure_tip();
        if tip.0.is_null() {
            return;
        }
        let cell_x = {
            let cells = self.cells.lock().unwrap();
            match cells.get(cell) {
                Some(&(left, _)) => left,
                None => return,
            }
        };
        let m = self.metrics();
        let (tw, th) = unsafe {
            let dc = GetDC(HWND::default());
            let md = CreateCompatibleDC(dc);
            let old = SelectObject(md, HGDIOBJ(self.name_font().0));
            let sz = text_size(md, text);
            let _ = SelectObject(md, old);
            let _ = DeleteDC(md);
            let _ = ReleaseDC(HWND::default(), dc);
            sz
        };
        let w = tw + m.st(20);
        let h = th + m.st(14);
        unsafe {
            let mut pt = POINT {
                x: cell_x,
                y: 0,
            };
            let _ = ClientToScreen(self.hwnd(), &mut pt);
            let mut strip = RECT::default();
            let _ = GetWindowRect(self.hwnd(), &mut strip);
            let mut wa = RECT::default();
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some(&mut wa as *mut _ as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
            let mut y = strip.top - h - m.st(6);
            if y < wa.top {
                y = (strip.bottom + m.st(6)).max(wa.top).min(wa.bottom - h - 4);
            }
            let mut x = pt.x - m.st(4);
            if x + w > wa.right {
                x = wa.right - w - 4;
            }
            if x < wa.left {
                x = wa.left + 4;
            }
            *self.tip_text.lock().unwrap() = text.to_string();
            let _ = SetWindowPos(
                tip,
                HWND_TOPMOST,
                x,
                y,
                w,
                h,
                SET_WINDOW_POS_FLAGS(SWP_NOACTIVATE.0),
            );
            let _ = InvalidateRect(tip, None, false);
            let _ = ShowWindow(tip, SW_SHOWNA);
        }
    }

    /// 创建（并缓存）悬停提示窗口：置顶、不激活、抠色的小 popup。
    fn ensure_tip(&self) -> HWND {
        let existing = self.tip_hwnd.load(Ordering::Relaxed);
        if existing != 0 {
            return HWND(existing as _);
        }
        unsafe {
            let class_name = w!("BtBatteryBarTip");
            let hinst = HINSTANCE(GetModuleHandleW(PCWSTR::null()).unwrap().0);
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: WNDCLASS_STYLES(0),
                lpfnWndProc: Some(tip_wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default(),
                hIcon: HICON::default(),
                hIconSm: HICON::default(),
                hbrBackground: HBRUSH::default(),
                lpszMenuName: PCWSTR::null(),
                lpszClassName: class_name,
            };
            let _ = RegisterClassExW(&wc);
            let ex = WINDOW_EX_STYLE(
                WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0 | WS_EX_LAYERED.0 | WS_EX_NOACTIVATE.0,
            );
            match CreateWindowExW(
                ex,
                class_name,
                w!("BtBatteryBarTip"),
                WS_POPUP,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                1,
                1,
                HWND::default(),
                HMENU::default(),
                hinst,
                None,
            ) {
                Ok(h) => {
                    self.tip_hwnd.store(h.0 as i64, Ordering::Relaxed);
                    let _ = SetLayeredWindowAttributes(
                        h,
                        COLORREF(theme::CHROMA),
                        255,
                        LAYERED_WINDOW_ATTRIBUTES_FLAGS(LWA_COLORKEY.0),
                    );
                    h
                }
                Err(_) => HWND::default(),
            }
        }
    }

    fn paint_tip(&self, hwnd: HWND) {
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            if rc.right <= 0 || rc.bottom <= 0 {
                let _ = EndPaint(hwnd, &ps);
                return;
            }
            let md = CreateCompatibleDC(hdc);
            let bmp = CreateCompatibleBitmap(hdc, rc.right, rc.bottom);
            let old = SelectObject(md, HGDIOBJ(bmp.0));

            // 色键 = 品红：卡片以外的部分被抠掉，于是提示框是"圆角浮在任意背景上"。
            let bg = CreateSolidBrush(COLORREF(theme::CHROMA));
            let _ = FillRect(md, &rc, bg);
            let _ = DeleteObject(HGDIOBJ(bg.0));

            // 圆角卡片用 GDI RoundRect（硬边）：这里底下是任意背景，若像条那样
            // 做抗锯齿，边缘会和品红混出一圈紫边。
            let m = self.metrics();
            let r = m.st(4).max(2);
            let card = CreateSolidBrush(COLORREF(theme::CARD));
            let pen = CreatePen(PS_SOLID, 1, COLORREF(theme::CARD));
            let oldbr = SelectObject(md, HGDIOBJ(card.0));
            let oldpen = SelectObject(md, HGDIOBJ(pen.0));
            let _ = RoundRect(md, 1, 1, rc.right - 1, rc.bottom - 1, r, r);
            let _ = SelectObject(md, oldpen);
            let _ = SelectObject(md, oldbr);
            let _ = DeleteObject(HGDIOBJ(pen.0));
            let _ = DeleteObject(HGDIOBJ(card.0));

            // 文字直接坐在不透明卡片上：抗锯齿边缘混合的就是卡片色，不需要描边。
            let theme = theme::Theme::from_key(theme::CARD);
            let _ = SetBkMode(md, TRANSPARENT);
            let _ = SetBkColor(md, COLORREF(theme::CARD));
            let text = self.tip_text.lock().unwrap().clone();
            let old2 = SelectObject(md, HGDIOBJ(self.name_font().0));
            let (tw, th) = text_size(md, &text);
            draw_text(
                md,
                (rc.right - tw) / 2,
                (rc.bottom - th) / 2,
                &text,
                theme.fg,
            );
            let _ = SelectObject(md, old2);

            let _ = BitBlt(
                hdc,
                0,
                0,
                rc.right,
                rc.bottom,
                md,
                0,
                0,
                ROP_CODE(0x00CC0020),
            );
            let _ = SelectObject(md, old);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(md);
            let _ = EndPaint(hwnd, &ps);
        }
    }

    unsafe fn handle_tip_message(
        &self,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_PAINT => {
                self.paint_tip(hwnd);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_DESTROY => {
                self.tip_hwnd.store(0, Ordering::Relaxed);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    fn drain_alerts(&self) {
        let mut alerts = self.pending_alerts.lock().unwrap();
        if alerts.is_empty() {
            return;
        }
        let list: Vec<String> = alerts.drain(..).collect();
        drop(alerts);
        for a in list {
            self.show_balloon("蓝牙设备电量低", &a, true);
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    // ================================================================== wndproc
    unsafe fn handle_message(
        &self,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_TIMER => {
                if wparam.0 == DEVICE_TIMER {
                    unsafe {
                        let _ = KillTimer(hwnd, DEVICE_TIMER);
                    }
                    self.request_refresh();
                } else if wparam.0 == TIP_TIMER {
                    unsafe {
                        let _ = KillTimer(hwnd, TIP_TIMER);
                    }
                    self.show_tip_for_hover();
                } else {
                    self.on_timer();
                }
                LRESULT(0)
            }
            WM_DEVICECHANGE => {
                unsafe {
                    let _ = SetTimer(hwnd, DEVICE_TIMER, 400, None);
                }
                LRESULT(1)
            }
            MSG_DATA_READY => {
                // No fullscreen/heal work here — those run once per STRIP_TIMER
                // tick in on_timer(); data-ready only repaints.
                self.process_dirty_or_reanchor();
                LRESULT(0)
            }
            WM_CLOSE => {
                // Explicit quit: mark it BEFORE DestroyWindow so WM_DESTROY
                // can distinguish it from an Explorer-caused destroy.
                self.shutting_down.store(true, Ordering::Release);
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_QUERYENDSESSION => {
                // 注销/关机：允许结束会话。
                LRESULT(1)
            }
            WM_ENDSESSION => {
                // 会话真的要结束了：趁窗口还活着主动摘掉托盘图标，
                // 否则图标的宿主窗口消失后会残留在通知区（下一次登录才清掉）。
                if wparam.0 != 0 {
                    crate::dblog::log("session ending -> remove tray icon");
                    self.shutting_down.store(true, Ordering::Release);
                    self.remove_tray_icon();
                }
                LRESULT(0)
            }
            WM_PAINT => {
                self.paint();
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            TRAY_MSG => {
                let code = (lparam.0 & 0xFFFF) as u32;
                match code {
                    0x0203 => {} // WM_LBUTTONDBLCLK
                    0x0201 => self.on_command(MID_TOGGLE),
                    0x0205 => self.show_menu(),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let x = (lparam.0 & 0xFFFF) as u16 as i32;
                let (lo, hi) = *self.overflow_x.lock().unwrap();
                if hi > lo && x >= lo && x < hi {
                    self.toggle_panel();
                } else {
                    self.hide_panel();
                    self.on_command(MID_REFRESH);
                }
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                self.hide_tip();
                self.show_menu();
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let x = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
                self.on_strip_hover(x, y);
                LRESULT(0)
            }
            WM_COMMAND => {
                self.on_command((wparam.0 & 0xFFFF) as usize);
                LRESULT(0)
            }
            // Explorer recreates the taskbar (restart / crash / DPI change):
            // re-run the embed self-heal so we become a child of the NEW
            // Shell_TrayWnd.
            msg if {
                let id = self.wm_taskbar_created.load(Ordering::Relaxed);
                id != 0 && msg == id
            } =>
            {
                crate::dblog::log("taskbar: TaskbarCreated received -> re-embedding");
                self.heal_embedding();
                self.layout_and_resize();
                LRESULT(0)
            }
            // Monitor topology or system setting changed: force a full
            // re-embed check and relayout (taskbar may have moved/resized).
            WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
                self.heal_embedding();
                self.layout_and_resize();
                LRESULT(0)
            }
            WM_DESTROY => {
                // Distinguish "user asked to quit" (WM_CLOSE / menu Exit set
                // shutting_down first) from "Explorer died and took our
                // embedded child with it". A freshly restarted Explorer may
                // already have created a NEW Shell_TrayWnd by the time this
                // runs, so probing for the taskbar here is unreliable — the
                // embedded + shutting-down flags are the source of truth.
                let shutting_down = self.shutting_down.load(Ordering::Acquire);
                let was_embedded = self.embedded.load(Ordering::Relaxed);
                if should_schedule_rebuild_after_destroy(shutting_down, was_embedded) {
                    crate::dblog::log(
                        "taskbar: strip destroyed unexpectedly (Explorer restart); scheduling recreate",
                    );
                    self.embedded.store(false, Ordering::Relaxed);
                    self.taskbar_hwnd.store(0, Ordering::Relaxed);
                    // Release the tray icon that pointed at the dead hwnd;
                    // it is re-registered on the new window after recreate.
                    unsafe {
                        let nid = self.notify_data_for(hwnd, HICON::default(), "");
                        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                    }
                    let slot = *self.tray_icon.lock().unwrap();
                    if slot != 0 {
                        unsafe {
                            let _ = DeleteObject(HGDIOBJ(slot as *mut core::ffi::c_void));
                        }
                    }
                    *self.tray_icon.lock().unwrap() = 0;
                    *self.overflow_x.lock().unwrap() = (0, 0);
                    // The overflow panel is an independent topmost popup:
                    // destroy it or it lingers on screen forever.
                    self.destroy_panel();
        self.destroy_tip();
                    self.hwnd.store(0, Ordering::Relaxed);
                    // Raw-input sink (helper), poll thread and HID watcher
                    // are all independent of this window — keep them running.
                    self.schedule_recreate();
                    return LRESULT(0);
                }
                self.shutting_down.store(true, Ordering::Release);
                self.pending_recreate.store(false, Ordering::Release);
                self.teardown_resources();
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    /// Messages for the hidden helper window (raw-input sink + broadcast
    /// receiver). Runs on the UI thread. The helper is the only window that
    /// reliably receives TaskbarCreated / WM_DISPLAYCHANGE /
    /// WM_SETTINGCHANGE once the main strip is an embedded WS_CHILD.
    unsafe fn handle_helper_message(
        &self,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            MSG_RECREATE_STRIP => {
                let _ = KillTimer(hwnd, RECREATE_TIMER);
                self.try_recreate_strip();
                LRESULT(0)
            }
            WM_DEVICECHANGE => {
                // 设备树变化只广播给顶层窗口；条嵌入任务栏后是 WS_CHILD，收不到，
                // 所以由 helper 转成条上的去抖定时器（strip 上的同名分支继续为
                // 降级浮动条服务）。
                let strip = self.hwnd();
                if !strip.0.is_null() {
                    let _ = SetTimer(strip, DEVICE_TIMER, 400, None);
                }
                LRESULT(1)
            }
            WM_TIMER if wparam.0 == RECREATE_TIMER => {
                // Delayed recreate retry — fire once per timer, re-armed by
                // try_recreate_strip if the attempt fails again.
                let _ = KillTimer(hwnd, RECREATE_TIMER);
                self.try_recreate_strip();
                LRESULT(0)
            }
            msg if {
                let tbc = self.wm_taskbar_created.load(Ordering::Relaxed);
                (tbc != 0 && msg == tbc) || msg == WM_DISPLAYCHANGE || msg == WM_SETTINGCHANGE
            } =>
            {
                if self.hwnd.load(Ordering::Relaxed) == 0 {
                    // Strip not rebuilt yet and we were orphaned: kick the
                    // recreate pipeline (TaskbarCreated means Explorer is
                    // back up — a good moment to retry).
                    if self.pending_recreate.load(Ordering::Acquire) {
                        let _ = PostMessageW(hwnd, MSG_RECREATE_STRIP, WPARAM(0), LPARAM(0));
                    }
                } else {
                    // WM_SETTINGCHANGE 也可能是用户改了缩放比例：重读 DPI，
                    // 变了就重建字体（否则字号会一直停在旧 DPI 上）。
                    let strip = self.hwnd();
                    if !strip.0.is_null() && self.refresh_dpi(strip) {
                        crate::dblog::log("dpi changed -> recreate fonts + relayout");
                        self.recreate_fonts();
                    }
                    crate::dblog::log("taskbar: broadcast via helper -> heal + relayout");
                    self.heal_embedding();
                    self.layout_and_resize();
                }
                LRESULT(0)
            }
            WM_DPICHANGED => {
                // 系统 DPI 变化（只会送到 DPI-aware 窗口）。
                let strip = self.hwnd();
                if !strip.0.is_null() && self.refresh_dpi(strip) {
                    crate::dblog::log("WM_DPICHANGED -> recreate fonts + relayout");
                    self.recreate_fonts();
                    self.layout_and_resize();
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    fn on_raw_input(&self, lparam: LPARAM) {
        let path = raw_input_device_path(lparam);
        if path.is_empty() {
            return;
        }
        let n = RAW_INPUT_LOGS.fetch_add(1, Ordering::Relaxed);
        if n < 24 {
            crate::dblog::log(&format!("wm_input {path}"));
        }
        if !hid::hid_path_is_x87_24g(&path) {
            return;
        }
        if hid::note_x87_key_activity() {
            crate::dblog::log("x87 2.4g key -> connected");
            if let Some(w) = self.hid_watch.lock().unwrap().as_ref() {
                w.kick();
            }
        }
    }

    // ================================================================== self capture (diagnostics)
    #[allow(dead_code)]
    fn capture_self(&self, path: &std::path::Path) {
        unsafe {
            let hwnd = self.hwnd();
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let w = rc.right;
            let h = rc.bottom;
            if w <= 0 || h <= 0 {
                return;
            }
            let dc = GetDC(HWND::default());
            let md = CreateCompatibleDC(dc);
            let bmp = CreateCompatibleBitmap(dc, w, h);
            let old = SelectObject(md, HGDIOBJ(bmp.0));
            let _ = PrintWindow(hwnd, md, 1);

            let mut bi = BITMAPINFOHEADER::default();
            bi.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.biWidth = w;
            bi.biHeight = -h; // top-down
            bi.biPlanes = 1;
            bi.biBitCount = 32;
            bi.biCompression = BI_RGB.0;
            let mut bmi = BITMAPINFO {
                bmiHeader: bi,
                bmiColors: [std::mem::zeroed()],
            };
            let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
            GetDIBits(
                md,
                bmp,
                0,
                h as u32,
                Some(buf.as_mut_ptr() as *mut _),
                &mut bmi,
                DIB_RGB_COLORS,
            );

            let _ = SelectObject(md, old);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(md);
            let _ = ReleaseDC(HWND::default(), dc);

            write_bmp(path, w as u32, h as u32, &buf);
            crate::dblog::log(&format!(
                "capture_self saved {} ({}x{})",
                path.display(),
                w,
                h
            ));
        }
    }
}

// ---------------------------------------------------------------------------
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_INPUT {
        if let Some(app) = APP.get() {
            app.on_raw_input(lparam);
        }
        return LRESULT(0);
    }
    if let Some(app) = APP.get() {
        let panel = app.panel_hwnd.load(Ordering::Relaxed);
        if panel != 0 && panel == hwnd.0 as i64 {
            return app.handle_panel_message(hwnd, msg, wparam, lparam);
        }
        let tip = app.tip_hwnd.load(Ordering::Relaxed);
        if tip != 0 && tip == hwnd.0 as i64 {
            return app.handle_tip_message(hwnd, msg, wparam, lparam);
        }
        if app.hwnd().0 == hwnd.0 {
            return app.handle_message(hwnd, msg, wparam, lparam);
        }
        // Hidden helper window: raw-input sink + broadcast receiver +
        // recreate scheduler.
        if app.raw_hwnd.load(Ordering::Relaxed) == hwnd.0 as i64 {
            return app.handle_helper_message(hwnd, msg, wparam, lparam);
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Popup panel procedure: click anywhere / lose focus -> close.
unsafe extern "system" fn panel_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(app) = APP.get()
        && app.panel_hwnd.load(Ordering::Relaxed) == hwnd.0 as i64
    {
        return app.handle_panel_message(hwnd, msg, wparam, lparam);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Hover tooltip procedure: paint only — the tip never takes focus or input.
unsafe extern "system" fn tip_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(app) = APP.get()
        && app.tip_hwnd.load(Ordering::Relaxed) == hwnd.0 as i64
    {
        return app.handle_tip_message(hwnd, msg, wparam, lparam);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// ---------------------------------------------------------------------------
fn poll_loop(app: Arc<App>, rx: Receiver<()>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    btreader::start_connection_watcher();
    loop {
        app.publish_bt(btreader::enumerate());
        let interval = {
            let connected = app.snapshot.lock().unwrap().has_connected;
            let cfg = app.settings.lock().unwrap();
            if connected {
                cfg.poll_interval()
            } else {
                Duration::from_secs(15)
            }
        };
        match rx.recv_timeout(interval) {
            Ok(()) => {}
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    unsafe {
        CoUninitialize();
    }
}

// ---------------------------------------------------------------------------
/// Hidden top-level helper window. Replaces the old HWND_MESSAGE raw sink:
/// message-only windows (and WS_CHILD windows like the embedded strip) never
/// receive broadcasts such as TaskbarCreated / WM_DISPLAYCHANGE /
/// WM_SETTINGCHANGE, so the helper is a real top-level WS_POPUP instead.
/// - never shown (no ShowWindow call anywhere)
/// - WS_EX_TOOLWINDOW: absent from taskbar and Alt-Tab
/// - WS_EX_NOACTIVATE + non-topmost: never steals focus or covers anything
/// It stays registered as the RIDEV_INPUTSINK target for the HID keyboard.
fn create_helper_window(hinst: HINSTANCE, class_name: PCWSTR) -> HWND {
    unsafe {
        let helper = CreateWindowExW(
            WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0),
            class_name,
            w!("BtBatteryBarHelper"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            HWND::default(),
            HMENU::default(),
            hinst,
            None,
        )
        .unwrap_or_default();
        if !helper.0.is_null() {
            crate::dblog::log("helper window: hidden top-level popup (broadcasts + raw sink)");
        } else {
            crate::dblog::log("helper window: creation failed");
        }
        helper
    }
}

fn register_raw_keyboard(hwnd: HWND) {
    if hwnd.0.is_null() {
        crate::dblog::log("raw register skipped: null hwnd");
        return;
    }
    let rid = RAWINPUTDEVICE {
        usUsagePage: 0x01,
        usUsage: 0x06,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: hwnd,
    };
    unsafe {
        match RegisterRawInputDevices(&[rid], std::mem::size_of::<RAWINPUTDEVICE>() as u32) {
            Ok(()) => crate::dblog::log("raw register ok (keyboard sink)"),
            Err(e) => crate::dblog::log(&format!("raw register failed: {e}")),
        }
    }
}

fn unregister_raw_keyboard() {
    let rid = RAWINPUTDEVICE {
        usUsagePage: 0x01,
        usUsage: 0x06,
        dwFlags: RIDEV_REMOVE,
        hwndTarget: HWND::default(),
    };
    unsafe {
        let _ = RegisterRawInputDevices(&[rid], std::mem::size_of::<RAWINPUTDEVICE>() as u32);
    }
}

fn raw_input_device_path(lparam: LPARAM) -> String {
    unsafe {
        let mut size = 0u32;
        let hdr = std::mem::size_of::<RAWINPUTHEADER>() as u32;
        let _ = GetRawInputData(HRAWINPUT(lparam.0 as _), RID_INPUT, None, &mut size, hdr);
        if size == 0 {
            return String::new();
        }
        let mut buf = vec![0u8; size as usize];
        let got = GetRawInputData(
            HRAWINPUT(lparam.0 as _),
            RID_INPUT,
            Some(buf.as_mut_ptr().cast()),
            &mut size,
            hdr,
        );
        if got == u32::MAX || got == 0 {
            return String::new();
        }
        let header = &*(buf.as_ptr() as *const RAWINPUTHEADER);
        let mut nchars = 0u32;
        let _ = GetRawInputDeviceInfoW(header.hDevice, RIDI_DEVICENAME, None, &mut nchars);
        if nchars == 0 {
            return String::new();
        }
        let mut name = vec![0u16; nchars as usize];
        let _ = GetRawInputDeviceInfoW(
            header.hDevice,
            RIDI_DEVICENAME,
            Some(name.as_mut_ptr().cast()),
            &mut nchars,
        );
        String::from_utf16_lossy(name.split(|c| *c == 0).next().unwrap_or(&name))
    }
}

/// Locate the taskbar (Shell_TrayWnd) and the *left edge* of the notification
/// tray cluster, all in SCREEN coordinates. Returns `None` when Explorer's
/// taskbar does not exist right now.
fn find_taskbar() -> Option<(HWND, RECT, Option<i32>)> {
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

fn find_tray_left(shell: HWND) -> Option<i32> {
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
unsafe fn client_origin_screen(hwnd: HWND) -> POINT {
    let mut p = POINT { x: 0, y: 0 };
    // ScreenToClient maps screen->client; applied to (0,0) it yields minus
    // the client origin expressed in screen coords.
    let _ = ScreenToClient(hwnd, &mut p);
    POINT { x: -p.x, y: -p.y }
}

/// Translate a screen-space rect into a coordinate space whose origin is at
/// `origin_screen` (pure; unit-testable).
fn rect_offset_by(r: RECT, origin_screen: POINT) -> RECT {
    RECT {
        left: r.left - origin_screen.x,
        top: r.top - origin_screen.y,
        right: r.right - origin_screen.x,
        bottom: r.bottom - origin_screen.y,
    }
}

/// Taskbar geometry in the taskbar's OWN client coordinates — exactly what a
/// WS_CHILD strip needs for SetWindowPos. `None` when there is no taskbar.
fn taskbar_client_geometry() -> Option<(RECT, Option<i32>)> {
    let (_shell, tb, tray_left) = find_taskbar()?;
    unsafe {
        let origin = client_origin_screen(_shell);
        let tb_client = rect_offset_by(tb, origin);
        let tray_left_client = tray_left.map(|l| l - origin.x);
        Some((tb_client, tray_left_client))
    }
}

/// Pure layout math for the EMBEDDED strip: given the taskbar's own client
/// rect, the notification area's left edge in the same coordinates, the dock
/// side and the desired width, return `(x, y, w, h)` for SetWindowPos on a
/// WS_CHILD window. The strip docks next to the tray cluster, clamped to stay
/// inside the taskbar no matter how narrow it is (vertical taskbars etc.).
///
/// 所有几何常量经 `m` 按 DPI 缩放（96 DPI 时 sc(v) == v，纯函数测试照旧）。
fn strip_placement_in_taskbar(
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
fn is_fullscreen_app_active(own_hwnd: HWND) -> bool {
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

// ---------------------------------------------------------------------------
fn create_font(height: i32, weight: i32) -> HFONT {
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
fn draw_text(dc: HDC, x: i32, y: i32, s: &str, color: theme::Rgb) {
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
fn draw_text_soft(dc: HDC, x: i32, y: i32, s: &str, fg: theme::Rgb, shade: theme::Rgb) {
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
struct Canvas {
    bits: *mut u8, // BGRA, top-down, stride = w * 4
    w: i32,
    h: i32,
}

impl Canvas {
    fn new(bits: *mut u8, w: i32, h: i32) -> Self {
        Self { bits, w, h }
    }

    fn clear(&mut self, color: theme::Rgb) {
        if self.bits.is_null() || self.w <= 0 || self.h <= 0 {
            return;
        }
        // theme::Rgb 是 COLORREF（低字节 = R），而 32bpp DIB 的内存序是 BGRA。
        let r = (color & 0xFF) as u8;
        let g = ((color >> 8) & 0xFF) as u8;
        let b = ((color >> 16) & 0xFF) as u8;
        for y in 0..self.h {
            let row = self.row(y);
            for px in row.chunks_exact_mut(4) {
                px[0] = b;
                px[1] = g;
                px[2] = r;
                px[3] = 0xFF;
            }
        }
    }

    fn row(&mut self, y: i32) -> &mut [u8] {
        let stride = (self.w as usize) * 4;
        unsafe { std::slice::from_raw_parts_mut(self.bits.add(y as usize * stride), stride) }
    }

    /// 把 `color` 按覆盖度 `cover`（0..=255）叠到已有像素上。
    fn blend(&mut self, x: i32, y: i32, color: theme::Rgb, cover: u32) {
        if self.bits.is_null() || x < 0 || y < 0 || x >= self.w || y >= self.h || cover == 0 {
            return;
        }
        let cover = cover.min(255);
        let inv = 255 - cover;
        // 内存序 BGRA（COLORREF 是 R 在低字节，正好相反）
        let ch = [
            ((color >> 16) & 0xFF) as u32, // B
            ((color >> 8) & 0xFF) as u32,  // G
            (color & 0xFF) as u32,         // R
        ];
        let row = self.row(y);
        let o = (x as usize) * 4;
        for i in 0..3 {
            row[o + i] = ((ch[i] * cover + (row[o + i] as u32) * inv + 127) / 255) as u8;
        }
        row[o + 3] = 0xFF; // 色键合成不看 alpha
    }

    /// 实心圆（状态点）。
    fn disc(&mut self, cx: f32, cy: f32, rad: f32, color: theme::Rgb) {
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
    fn rounded_rect(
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
                let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt()
                    + qx.max(qy).min(0.0)
                    - r;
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
fn coverage(margin: f32) -> u32 {
    let a = (margin + 0.5).clamp(0.0, 1.0);
    (a * 255.0 + 0.5) as u32
}

/// 迷你电池字形（形态「图标」）：圆角外壳描边 + 正极端子 + 内部填充块。
/// `fill = None` 表示空槽 —— 离线，或设备没有开放电量服务。
fn battery_glyph(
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
    let body = (wf * 0.84).round().max(4.0); // 右侧留给正极端子
    let term = (wf - body).max(2.0);
    let stroke = if h >= 15 { 2.0 } else { 1.0 };
    let radius = (hf * 0.28).max(1.5);

    cv.rounded_rect(x as f32, y as f32, body, hf, radius, stroke, shell);

    let th = (hf * 0.4).round().max(2.0);
    cv.rounded_rect(
        x as f32 + body + 1.0,
        y as f32 + (hf - th) * 0.5,
        term,
        th,
        term * 0.4,
        0.0,
        shell,
    );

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
    cv.rounded_rect(
        x as f32 + inset,
        y as f32 + inset,
        fw,
        fh,
        1.0,
        0.0,
        color,
    );
}

fn text_size(dc: HDC, s: &str) -> (i32, i32) {
    unsafe {
        let buf: Vec<u16> = s.encode_utf16().collect();
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &buf, &mut size);
        (size.cx, size.cy)
    }
}

fn value_text(d: &crate::model::Device) -> String {
    match d.battery {
        Some(v) => format!("{v}%"),
        None => "--".to_string(),
    }
}

fn worst_battery(snap: &Snapshot) -> Option<u8> {
    snap.devices
        .iter()
        .filter(|d| d.battery.is_some())
        .map(|d| d.battery.unwrap())
        .min()
}

fn fill_wchars(buf: &mut [u16], s: &str, max: usize) {
    let cap = buf.len().min(max);
    for (i, c) in s.encode_utf16().take(cap.saturating_sub(1)).enumerate() {
        buf[i] = c;
    }
    if cap > 0 {
        buf[cap - 1] = 0;
    }
}

fn checked_flag(on: bool) -> MENU_ITEM_FLAGS {
    MENU_ITEM_FLAGS(MF_STRING.0 | if on { MF_CHECKED.0 } else { 0 })
}

/// 字号档位的菜单文案。
fn preset_label(pct: u32) -> PCWSTR {
    match pct {
        80 => w!("小"),
        100 => w!("标准"),
        120 => w!("大"),
        _ => w!("特大"),
    }
}

fn append_item(menu: HMENU, id: usize, text: PCWSTR, checked: bool) {
    unsafe {
        let _ = AppendMenuW(menu, checked_flag(checked), id, text);
    }
}

fn append_popup(parent: HMENU, child: HMENU, text: PCWSTR) {
    unsafe {
        let _ = AppendMenuW(parent, MF_POPUP, child.0 as usize, text);
    }
}

fn append_flags(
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

fn open_ms_settings(uri: &str) {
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
            let mut bytes: Vec<u8> = value
                .encode_utf16()
                .chain(std::iter::once(0))
                .flat_map(|u| u.to_le_bytes())
                .collect();
            let _ = RegSetValueExW(key, w!("BtBatteryBar"), 0, REG_SZ, Some(&mut bytes));
        } else {
            let _ = RegDeleteValueW(key, w!("BtBatteryBar"));
        }
        let _ = RegCloseKey(key);
    }
}

fn max_strip_width() -> i32 {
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

/// Write a top-down BGRA buffer as a BMP file (rows reversed for bottom-up layout).
fn write_bmp(path: &std::path::Path, w: u32, h: u32, bgra_top_down: &[u8]) {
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
// Pure layout math tests — run without any real Explorer / taskbar.
#[cfg(test)]
mod layout_tests {
    use super::{
        FONT_PRESETS, GAP_TRAY, LEFT_INSET, MAX_TEXT_PCT, MIN_STRIP_HEIGHT, MIN_STRIP_WIDTH,
        MIN_TEXT_PCT, Metrics, TASKBAR_RESERVE, rect_offset_by, strip_placement_in_taskbar,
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
    fn font_presets_are_sane() {
        let ids: Vec<usize> = FONT_PRESETS.iter().map(|(id, _)| *id).collect();
        let mut uniq = ids.clone();
        uniq.sort_unstable();
        uniq.dedup();
        assert_eq!(uniq.len(), ids.len(), "菜单 id 必须唯一");
        for (_, pct) in FONT_PRESETS {
            assert!(
                (MIN_TEXT_PCT..=MAX_TEXT_PCT).contains(&pct),
                "档位 {pct} 超出允许范围"
            );
        }
        assert!(
            FONT_PRESETS
                .iter()
                .any(|(_, p)| *p == crate::settings::DEFAULT_TEXT_PCT),
            "必须有默认档"
        );
    }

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

// ---------------------------------------------------------------------------
// Pure policy tests — embedding / destroy decisions without any real window.
#[cfg(test)]
mod policy_tests {
    use super::{StripVisibility, should_schedule_rebuild_after_destroy, strip_visibility};

    /// A user-hidden strip must never be asked to show — not by embedding,
    /// not by healing, not after an Explorer rebuild.
    #[test]
    fn hidden_preference_never_requests_show() {
        assert_eq!(strip_visibility(false, false), StripVisibility::Hidden);
        assert_eq!(strip_visibility(false, true), StripVisibility::Hidden);
    }

    /// A user-visible strip shows unless a fullscreen app suppresses it.
    #[test]
    fn visible_preference_shows_unless_fullscreen_hidden() {
        assert_eq!(strip_visibility(true, false), StripVisibility::Shown);
        assert_eq!(strip_visibility(true, true), StripVisibility::Hidden);
    }

    /// Root-cause regression: when Explorer dies it destroys our embedded
    /// child. A NEW Shell_TrayWnd may already exist by the time WM_DESTROY
    /// runs, so the decision must rely on the embedded + shutdown flags and
    /// still schedule a rebuild.
    #[test]
    fn embedded_strip_destroyed_by_explorer_schedules_rebuild() {
        assert!(should_schedule_rebuild_after_destroy(false, true));
    }

    /// An explicit quit (WM_CLOSE / menu Exit) must never schedule a rebuild,
    /// and a non-embedded strip keeps the old quit behavior.
    #[test]
    fn explicit_quit_never_schedules_rebuild() {
        assert!(!should_schedule_rebuild_after_destroy(true, true));
        assert!(!should_schedule_rebuild_after_destroy(true, false));
        assert!(!should_schedule_rebuild_after_destroy(false, false));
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
        drop(cv);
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
        drop(cv);
        assert_eq!(
            px(&buf, w, 10, 15),
            col,
            "左边线应整列满覆盖在 x=10 上"
        );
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
        drop(cv);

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
        drop(cv);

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
        drop(cv2);
        assert_eq!(px(&buf2, w, 17, 10), key, "fill=None 时内部必须留空");
    }
}
