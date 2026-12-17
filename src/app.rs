//! Main application: poll loop, bottom strip window, tray icon, context menu.
#![allow(unsafe_op_in_unsafe_fn)]

mod panel;
#[cfg(test)]
mod preview;

// `unsafe_op_in_unsafe_fn`（edition 2024 默认 warn）在这里被有意整体关闭：
// 本模块的 `unsafe fn` 都是"整个函数体就是一层 raw Win32 调用"的薄封装，
// 逐个操作加 `unsafe {}` 不会带来任何额外保证，只会在每个函数里再套一层。
// 代价是**新增**的 unsafe 操作不会在 review 里高亮，因此新代码请优先写成
// 安全函数 + 内部最小 `unsafe {}`（`draw.rs` / `winsys.rs` 就是这种写法）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC,
    CreateDIBSection, CreatePen, CreateSolidBrush, DIB_RGB_COLORS, DeleteDC, DeleteObject,
    EndPaint, FillRect, GetDC, GetDIBits, GetMonitorInfoW, GetPixel, HBRUSH, HDC, HFONT, HGDIOBJ,
    InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, PAINTSTRUCT,
    PS_SOLID, ROP_CODE, ReleaseDC, RoundRect, SelectObject, SetBkColor, SetBkMode, TRANSPARENT,
};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT,
    RIDEV_INPUTSINK, RIDEV_REMOVE, RIDI_DEVICENAME, RegisterRawInputDevices,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFY_ICON_DATA_FLAGS, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CheckMenuRadioItem, CreatePopupMenu,
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW,
    FindWindowW, GA_ROOT, GWL_EXSTYLE, GWL_STYLE, GWLP_USERDATA, GetAncestor, GetClientRect,
    GetCursorPos, GetForegroundWindow, GetMessageW, GetParent, GetWindowLongPtrW, GetWindowRect,
    HICON, HMENU, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, IsWindowVisible, KillTimer,
    LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_COLORKEY, LoadCursorW, MENU_ITEM_FLAGS, MF_BYCOMMAND,
    MF_CHECKED, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage,
    RegisterClassExW, RegisterWindowMessageW, SET_WINDOW_POS_FLAGS, SPI_GETWORKAREA, SW_HIDE,
    SW_SHOWNA, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetForegroundWindow,
    SetLayeredWindowAttributes, SetParent, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    SystemParametersInfoW, TPM_RETURNCMD, TPM_RIGHTBUTTON, TRACK_POPUP_MENU_FLAGS, TrackPopupMenu,
    TranslateMessage, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY,
    WM_DEVICECHANGE, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ENDSESSION, WM_ERASEBKGND, WM_INPUT,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_NULL, WM_PAINT, WM_QUERYENDSESSION, WM_RBUTTONUP,
    WM_SETTINGCHANGE, WM_TIMER, WNDCLASS_STYLES, WNDCLASSEXW, WS_CHILD, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::btreader;
use crate::draw::{
    Canvas, DeviceIconKind, battery_glyph, bitmap_info_32bpp, create_font, device_icon, draw_text,
    draw_text_soft, text_size, value_text, worst_battery, write_bmp,
};
use crate::hid;
use crate::hidwatch;
use crate::i18n::{is_zh, tr};
use crate::icon;
use crate::model::{Device, Snapshot};
use crate::settings::Settings;
use crate::theme;
use crate::winsys::{
    BASE_DPI, LEFT_INSET, MIN_STRIP_WIDTH, Metrics, STRIP_HEIGHT, append_flags, append_item,
    append_popup, checked_flag, fill_wchars, is_fullscreen_app_active, max_strip_width,
    open_ms_settings, preset_label, set_autostart, strip_placement_in_taskbar,
    taskbar_client_geometry,
};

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
/// 两种形态共用悬停延时，避免扫过多个设备时提示连闪。
const TIP_TIMER: usize = 4;
const TIP_DELAY_MS: u32 = 400;
/// 低电量提醒逐条弹出用的定时器：连弹多条气泡会互相覆盖，
/// 但也不能在 UI 线程里 sleep 等间隔（会卡住消息循环）。
const ALERT_TIMER: usize = 5;
const ALERT_GAP_MS: u32 = 150;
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
// ---- 设备图标形态：自绘设备轮廓 + 电量
const DEV_ICON_W: i32 = 18;
const DEV_ICON_H: i32 = 14;
const DEV_ICON_GAP: i32 = 6; // 图标 → 电量
const DEV_ICON_DEV_GAP: i32 = 12;
static RAW_INPUT_LOGS: AtomicU32 = AtomicU32::new(0);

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
const MID_STYLE_DEVICES: usize = 1026;
/// 主菜单里的「设备详情…」与「重置设备排序」入口（详情入口始终存在）。
const MID_OPEN_DETAILS: usize = 1027;
const MID_RESET_ORDER: usize = 1028;
const MID_DEV_BASE: usize = 3100;
/// 设备条目上限 = known_devices 上限。两个上限曾经不一致（16 vs 40），
/// 导致记住的设备在菜单里根本管不了；现在统一，Windows 菜单自己会滚动。
const MAX_MENU_DEVICES: usize = crate::settings::MAX_KNOWN_DEVICES;
/// 「某一台设备」的小菜单（条上右键命中设备时弹出）动作 id。
const MID_DEV_ACT_HIDE: usize = 3400;
const MID_DEV_ACT_RENAME: usize = 3401;
const MID_MAIN_MENU: usize = 3402;
/// 设备级低电量阈值：0 = 该设备静音，1 = 跟随全局，10/20/30 = 覆盖。
const MID_DEV_ACT_LOW_MUTE: usize = 3410;
const MID_DEV_ACT_LOW_GLOBAL: usize = 3411;
const MID_DEV_ACT_LOW10: usize = 3412;
const MID_DEV_ACT_LOW20: usize = 3413;
const MID_DEV_ACT_LOW30: usize = 3414;
/// 设备小菜单里的固定/取消固定与上移/下移。
const MID_DEV_ACT_PIN: usize = 3415;
const MID_DEV_ACT_MOVE_UP: usize = 3416;
const MID_DEV_ACT_MOVE_DOWN: usize = 3417;
/// 「重命名设备」子菜单条目 id 基址（避开 MID_DEV_BASE..+MAX_MENU_DEVICES=3116）。
const MID_RENAME_BASE: usize = 3300;

/// 字号档位：菜单 id -> 百分比。
const FONT_PRESETS: [(usize, u32); 4] = [
    (MID_FONT_S, 80),
    (MID_FONT_M, 100),
    (MID_FONT_L, 120),
    (MID_FONT_XL, 140),
];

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
    refresh_tx: Mutex<Option<SyncSender<()>>>,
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
    panel_first: AtomicI32,
    panel_rows: Mutex<Vec<String>>, // addresses of the rows actually painted
    overflow_x: Mutex<(i32, i32)>,  // client-coord [left, right) of the "+n" pill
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
    /// 每个设备在客户区里的 [left, right) 热区，供悬停和右键共用。
    cells: Mutex<Vec<(i32, i32)>>,
    /// 与 `cells` 一一对应的“上一帧实际绘制出来的设备地址”。
    /// 右键用地址而不是 layout 下标定位设备，数据刷新与重排之间也不会点错。
    cell_addrs: Mutex<Vec<String>>,
    /// 悬停提示窗口（0 = 尚未创建）。
    tip_hwnd: AtomicI64,
    /// 悬停提示正在显示的设备名和状态。
    tip_text: Mutex<String>,
    /// 鼠标当前压在哪个设备热区上（-1 = 不在任何设备上）。
    hover_cell: AtomicI32,
    /// 串行化 settings 写盘：`persist_settings()` 在 settings 锁之外写文件，
    /// 两个线程同时写会让共用临时文件互相踩（一个先 rename 走，另一个写空）。
    save_lock: Mutex<()>,
    /// 第二次启动时广播的 "BtBatteryBarActivate" 消息 id（0 = 未注册）。
    wm_activate: AtomicU32,
    /// 「某一台设备」小菜单当前作用的对象：(地址, 系统原名)。
    /// 与 settings_addrs / rename_items 同一模式：菜单是同步的，返回后立即消费。
    device_menu_target: Mutex<Option<(String, String)>>,
    /// 弹出菜单（主菜单或设备小菜单）正在 TrackPopupMenu 中。
    /// 面板的 WM_KILLFOCUS 看到它就不关闭：否则菜单一开面板就被失焦消息关掉。
    menu_open: AtomicBool,
    /// 测试期间禁止写用户设置文件（`LOCALAPPDATA` 真实路径）。
    #[cfg(test)]
    persist_silent: AtomicBool,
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
/// 条的三种显示形态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StripStyle {
    Text,
    Glyph,
    Devices,
}

impl StripStyle {
    fn from_settings(cfg: &Settings) -> Self {
        if cfg.device_style() {
            Self::Devices
        } else if cfg.glyph_style() {
            Self::Glyph
        } else {
            Self::Text
        }
    }
}

/// 菜单打开期间的守卫：Drop 时复位标志，即使中途提前 return 也不会卡在 true。
struct MenuOpenGuard<'a>(&'a AtomicBool);

impl<'a> MenuOpenGuard<'a> {
    fn new(flag: &'a AtomicBool) -> Self {
        flag.store(true, Ordering::Release);
        Self(flag)
    }
}

impl Drop for MenuOpenGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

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
        Self::with_settings(Settings::load())
    }

    fn with_settings(cfg: Settings) -> Arc<Self> {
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
            panel_first: AtomicI32::new(0),
            panel_rows: Mutex::new(Vec::new()),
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
            cell_addrs: Mutex::new(Vec::new()),
            tip_hwnd: AtomicI64::new(0),
            tip_text: Mutex::new(String::new()),
            hover_cell: AtomicI32::new(-1),
            save_lock: Mutex::new(()),
            wm_activate: AtomicU32::new(0),
            device_menu_target: Mutex::new(None),
            menu_open: AtomicBool::new(false),
            #[cfg(test)]
            persist_silent: AtomicBool::new(false),
        })
    }

    /// 测试专用：跳过 `Settings::save()`，不触碰用户真实的 settings.json。
    #[cfg(test)]
    pub(super) fn silence_persistence_for_tests(&self) {
        self.persist_silent.store(true, Ordering::Relaxed);
    }

    /// 把内存里的设置写到磁盘。
    ///
    /// 磁盘 IO 刻意放在 `settings` 锁**之外**：`LOCALAPPDATA` 被重定向到慢盘 /
    /// 网络盘时，持锁同步写文件会卡住 UI 消息循环，也会连带阻塞轮询线程。
    /// `save_lock` 负责串行化，避免并发写同一个临时文件。
    fn persist_settings(&self) {
        #[cfg(test)]
        if self.persist_silent.load(Ordering::Relaxed) {
            return;
        }
        // 先拿 save_lock 再读 settings 快照，顺序不能反：若先 clone 再等锁，
        // 另一个线程可能在你等锁期间改了配置并先写出新快照，随后你拿锁写出
        // 手里的旧快照 —— 新配置就被覆盖了。拿锁后再读，最后写出的必然最新。
        // 锁序固定为 save_lock -> settings；任何持 settings 锁的路径都不调用这里。
        let _writing = self.save_lock.lock().unwrap();
        let snap = self.settings.lock().unwrap().clone();
        snap.save();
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
                name: tr("Xbox 手柄", "Xbox Controller").to_string(),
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
            // Bursts during a slow GATT read need just one follow-up scan.
            let _ = tx.try_send(());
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
                if d.is_le && d.address == addr && d.connected {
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
        let remembered = {
            let mut cfg = self.settings.lock().unwrap();
            cfg.remember(&devs)
        };
        if remembered {
            self.persist_settings();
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
        let mut low = self.last_low.lock().unwrap();
        let mut alerts = Vec::new();
        let now = Instant::now();
        for d in devs {
            if !cfg.is_shown(&d.address) {
                continue;
            }
            // 档位优先设备级（右键那台设备 → 低电量阈值），其次全局。
            // `None` 表示这台设备不提醒（全局关掉，或设备级设成"不提醒"）。
            if let Some(b) = d.current_battery()
                && let Some(threshold) = cfg.low_alert_for(&d.address)
                && b <= threshold
            {
                let allow = low
                    .get(&d.address)
                    .map(|t| t.elapsed() >= cooldown)
                    .unwrap_or(true);
                if allow {
                    alerts.push(low_battery_body(&d.name, b));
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
        if fs {
            self.cancel_hover();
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
            // 第二次启动时由 main.rs 广播，让已经在跑的实例把菜单弹出来。
            let act = RegisterWindowMessageW(w!("BtBatteryBarActivate"));
            self.wm_activate.store(act, Ordering::Relaxed);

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
                let (tx, rx) = sync_channel(1);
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
            self.replace_tray_icon(None);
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

    fn replace_tray_icon(&self, icon: Option<HICON>) {
        let next = icon.map_or(0, |h| h.0 as i64);
        let old = std::mem::replace(&mut *self.tray_icon.lock().unwrap(), next);
        if old != 0 && old != next {
            // HICON is a USER handle, not a GDI object.
            unsafe {
                let _ = DestroyIcon(HICON(old as _));
            }
        }
    }

    fn add_tray_icon(&self) {
        // After Explorer restarts, restore the current snapshot immediately.
        self.update_tray();
    }

    fn update_tray(&self) {
        let snap = Snapshot {
            devices: self.visible_devices(),
            ..Snapshot::default()
        };
        let Ok(icon) = icon::make_icon(worst_battery(&snap)) else {
            // Keep the previous icon if GDI is temporarily out of resources.
            return;
        };
        let nid = self.notify_data(icon, &snap.status_summary());
        unsafe {
            // Explorer may already have discarded the entry even if we still
            // own an icon. A failed modify is recoverable on the same tick.
            if Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool()
                || Shell_NotifyIconW(NIM_ADD, &nid).as_bool()
            {
                self.replace_tray_icon(Some(icon));
            } else {
                let _ = DestroyIcon(icon);
            }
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

            append_item(
                m_display,
                MID_TOGGLE,
                crate::tw!("显示电量条", "Show battery strip"),
                cfg.strip_visible,
            );
            append_item(
                m_pos,
                MID_POS_LEFT,
                crate::tw!("靠左", "Align left"),
                cfg.dock_left(),
            );
            append_item(
                m_pos,
                MID_POS_RIGHT,
                crate::tw!("靠右", "Align right"),
                !cfg.dock_left(),
            );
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
            append_popup(m_display, m_pos, crate::tw!("位置", "Position"));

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
            append_popup(m_display, m_font, crate::tw!("字号", "Font size"));

            // 形态：文字（状态点 + 设备名 + 电量）/ 图标（电池字形 + 电量）
            // / 设备图标（自绘鼠标/键盘/耳机/手柄轮廓 + 电量）
            let style_now = StripStyle::from_settings(&cfg);
            append_item(
                m_style,
                MID_STYLE_TEXT,
                crate::tw!("名称 + 电量", "Name + %"),
                style_now == StripStyle::Text,
            );
            append_item(
                m_style,
                MID_STYLE_GLYPH,
                crate::tw!("电池图标", "Battery icon"),
                style_now == StripStyle::Glyph,
            );
            append_item(
                m_style,
                MID_STYLE_DEVICES,
                crate::tw!("设备图标", "Device icons"),
                style_now == StripStyle::Devices,
            );
            let style_id = match style_now {
                StripStyle::Text => MID_STYLE_TEXT,
                StripStyle::Glyph => MID_STYLE_GLYPH,
                StripStyle::Devices => MID_STYLE_DEVICES,
            };
            let _ = CheckMenuRadioItem(
                m_style,
                MID_STYLE_TEXT as u32,
                MID_STYLE_DEVICES as u32,
                style_id as u32,
                MF_BYCOMMAND.0,
            );
            append_popup(m_display, m_style, crate::tw!("形态", "Style"));

            append_popup(root, m_display, crate::tw!("显示", "Display"));

            // 详情入口始终在主菜单里（即使当前没有任何设备 / 没有溢出）。
            append_item(
                root,
                MID_OPEN_DETAILS,
                crate::tw!("设备详情…", "Device details…"),
                false,
            );
            append_item(
                root,
                MID_REFRESH,
                crate::tw!("立即刷新", "Refresh now"),
                false,
            );
            append_item(
                root,
                MID_RESET_ORDER,
                crate::tw!("重置设备排序", "Reset device order"),
                false,
            );

            append_item(
                m_dev,
                MID_SHOW_OFFLINE,
                crate::tw!("显示未连接 / 离线设备", "Show offline devices"),
                cfg.show_offline,
            );
            let _ = AppendMenuW(m_dev, MF_SEPARATOR, 0, PCWSTR::null());
            let mut addrs = Vec::new();
            if rows.is_empty() {
                append_flags(
                    m_dev,
                    MENU_ITEM_FLAGS(MF_STRING.0 | MF_GRAYED.0),
                    0,
                    tr("暂无设备", "No devices"),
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
            // 设备数超过菜单上限时必须告知：否则第 17 台之后的设备既不能隐藏也不能重命名，
            // 而菜单里看不出任何截断痕迹。
            if rows.len() > MAX_MENU_DEVICES {
                let more = menu_more_devices_text(rows.len() - MAX_MENU_DEVICES);
                append_flags(
                    m_dev,
                    MENU_ITEM_FLAGS(MF_STRING.0 | MF_GRAYED.0),
                    0,
                    &more,
                    &mut keep,
                );
            }
            let _ = AppendMenuW(m_dev, MF_SEPARATOR, 0, PCWSTR::null());
            // 「重命名设备」子菜单：条目显示当前生效名（有别名 → 别名（原名）），
            // 行数据（地址 + 系统原名）存入 rename_items 供 on_command 使用。
            let Ok(m_rename) = CreatePopupMenu() else {
                return;
            };
            let mut rename_items: Vec<(String, String)> = Vec::new();
            if rows.is_empty() {
                append_flags(
                    m_rename,
                    MENU_ITEM_FLAGS(MF_STRING.0 | MF_GRAYED.0),
                    0,
                    tr("暂无设备", "No devices"),
                    &mut keep,
                );
            } else {
                for (i, row) in rows.iter().take(MAX_MENU_DEVICES).enumerate() {
                    let label = match cfg.custom_name(&row.address) {
                        Some(alias) => rename_menu_label(alias, &row.name),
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
            if rows.len() > MAX_MENU_DEVICES {
                let more = menu_more_devices_text(rows.len() - MAX_MENU_DEVICES);
                append_flags(
                    m_rename,
                    MENU_ITEM_FLAGS(MF_STRING.0 | MF_GRAYED.0),
                    0,
                    &more,
                    &mut keep,
                );
            }
            append_popup(m_dev, m_rename, crate::tw!("重命名设备", "Rename device"));
            let _ = AppendMenuW(m_dev, MF_SEPARATOR, 0, PCWSTR::null());
            append_item(
                m_dev,
                MID_BT_ADD,
                crate::tw!("添加 / 连接蓝牙设备", "Add / connect Bluetooth device"),
                false,
            );
            append_item(
                m_dev,
                MID_BT_DEVICES,
                crate::tw!("已连接的设备", "Connected devices"),
                false,
            );
            append_popup(root, m_dev, crate::tw!("设备", "Devices"));

            append_item(
                m_alert,
                MID_NOTIFY,
                crate::tw!("低电量提醒", "Low battery alert"),
                cfg.notify_low,
            );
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
            append_popup(m_alert, m_low, crate::tw!("阈值", "Threshold"));
            append_popup(root, m_alert, crate::tw!("提醒", "Alerts"));

            append_item(
                m_poll,
                MID_INT10,
                crate::tw!("10 秒", "10 sec"),
                cfg.poll_seconds == 10,
            );
            append_item(
                m_poll,
                MID_INT30,
                crate::tw!("30 秒", "30 sec"),
                cfg.poll_seconds == 30,
            );
            append_item(
                m_poll,
                MID_INT60,
                crate::tw!("1 分钟", "1 min"),
                cfg.poll_seconds == 60,
            );
            append_item(
                m_poll,
                MID_INT300,
                crate::tw!("5 分钟", "5 min"),
                cfg.poll_seconds == 300,
            );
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
            append_popup(root, m_poll, crate::tw!("轮询间隔", "Poll interval"));

            append_item(
                root,
                MID_AUTOSTART,
                crate::tw!("开机自启动", "Start with Windows"),
                cfg.autostart,
            );
            let _ = AppendMenuW(root, MF_SEPARATOR, 0, PCWSTR::null());
            append_item(root, MID_EXIT, crate::tw!("退出", "Exit"), false);

            let mut pt = POINT::default();
            let ret = {
                // 菜单打开期间面板的 WM_KILLFOCUS 不能把它关掉（守卫 Drop 即复位）。
                let _menu = MenuOpenGuard::new(&self.menu_open);
                let _ = GetCursorPos(&mut pt);
                // Menus need a foreground owner to dismiss on outside clicks.
                // When embedded, our strip is a WS_CHILD, so foreground goes to
                // its root ancestor (the taskbar) instead of the child itself.
                let root_hwnd = GetAncestor(self.hwnd(), GA_ROOT);
                if !root_hwnd.0.is_null() {
                    let _ = SetForegroundWindow(root_hwnd);
                }
                TrackPopupMenu(
                    root,
                    TRACK_POPUP_MENU_FLAGS(TPM_RIGHTBUTTON.0 | TPM_RETURNCMD.0),
                    pt.x,
                    pt.y,
                    0,
                    self.hwnd(),
                    None,
                )
            };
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
                    cfg.strip_visible
                };
                self.persist_settings();
                self.apply_strip_visible(show);
            }
            MID_POS_LEFT | MID_POS_RIGHT => {
                {
                    let mut cfg = self.settings.lock().unwrap();
                    cfg.strip_side = if id == MID_POS_LEFT { "left" } else { "right" }.into();
                }
                self.persist_settings();
                self.mark_dirty();
            }
            MID_MAIN_MENU => self.show_menu(),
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
                }
                self.persist_settings();
                self.text_pct.store(pct as i32, Ordering::Relaxed);
                // 字号决定字体，也决定圆点/间距/胶囊宽高，因此必须重建字体并重排。
                self.recreate_fonts();
                self.mark_dirty();
                self.layout_and_resize();
            }
            MID_STYLE_TEXT | MID_STYLE_GLYPH | MID_STYLE_DEVICES => {
                let want = if id == MID_STYLE_GLYPH {
                    crate::settings::STYLE_GLYPH
                } else if id == MID_STYLE_DEVICES {
                    crate::settings::STYLE_DEVICES
                } else {
                    crate::settings::STYLE_TEXT
                };
                let style_changed = {
                    let mut cfg = self.settings.lock().unwrap();
                    if cfg.strip_style == want {
                        false
                    } else {
                        cfg.strip_style = want.to_string();
                        true
                    }
                };
                if style_changed {
                    self.persist_settings();
                }
                self.hide_tip();
                // 形态改变 → 条宽与内容全变：立即重排并重绘，不等下一个 tick。
                self.mark_dirty();
                self.layout_and_resize();
                unsafe {
                    let _ = InvalidateRect(self.hwnd(), None, false);
                }
            }
            MID_OPEN_DETAILS => self.show_panel(),
            MID_RESET_ORDER => {
                let changed = {
                    let mut cfg = self.settings.lock().unwrap();
                    cfg.reset_device_order()
                };
                if changed {
                    self.persist_settings();
                    self.refresh_after_device_change();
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
                {
                    let mut cfg = self.settings.lock().unwrap();
                    cfg.poll_seconds = v;
                }
                self.persist_settings();
                self.request_refresh();
            }
            MID_AUTOSTART => {
                let on = {
                    let mut cfg = self.settings.lock().unwrap();
                    cfg.autostart = !cfg.autostart;
                    cfg.autostart
                };
                self.persist_settings();
                set_autostart(on);
            }
            MID_NOTIFY => {
                {
                    let mut cfg = self.settings.lock().unwrap();
                    cfg.notify_low = !cfg.notify_low;
                }
                self.persist_settings();
            }
            MID_SHOW_OFFLINE => {
                {
                    let mut cfg = self.settings.lock().unwrap();
                    cfg.show_offline = !cfg.show_offline;
                }
                self.persist_settings();
                self.refresh_after_device_change();
            }
            MID_LOW10 | MID_LOW20 | MID_LOW30 => {
                let v = if id == MID_LOW10 {
                    10
                } else if id == MID_LOW30 {
                    30
                } else {
                    20
                };
                {
                    let mut cfg = self.settings.lock().unwrap();
                    cfg.low_battery_alert = v;
                }
                self.persist_settings();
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
                    {
                        let mut cfg = self.settings.lock().unwrap();
                        let shown = cfg.is_shown(addr);
                        cfg.set_shown(addr, !shown);
                    }
                    self.persist_settings();
                }
                self.mark_dirty();
            }
            id if (MID_RENAME_BASE..MID_RENAME_BASE + MAX_MENU_DEVICES).contains(&id) => {
                let idx = id - MID_RENAME_BASE;
                let item = self.rename_items.lock().unwrap().get(idx).cloned();
                if let Some((addr, original)) = item {
                    self.rename_device(&addr, &original);
                }
            }
            // 条上 / 面板里右键某台设备 → 小菜单
            MID_DEV_ACT_HIDE
            | MID_DEV_ACT_RENAME
            | MID_DEV_ACT_PIN
            | MID_DEV_ACT_MOVE_UP
            | MID_DEV_ACT_MOVE_DOWN
            | MID_DEV_ACT_LOW_MUTE
            | MID_DEV_ACT_LOW_GLOBAL
            | MID_DEV_ACT_LOW10
            | MID_DEV_ACT_LOW20
            | MID_DEV_ACT_LOW30 => {
                let target = self.device_menu_target.lock().unwrap().clone();
                let Some((addr, original)) = target else {
                    return;
                };
                match id {
                    MID_DEV_ACT_HIDE => self.hide_device(&addr),
                    MID_DEV_ACT_RENAME => self.rename_device(&addr, &original),
                    MID_DEV_ACT_PIN => {
                        let changed = {
                            let mut cfg = self.settings.lock().unwrap();
                            cfg.toggle_pin(&addr)
                        };
                        if changed {
                            self.persist_settings();
                            self.refresh_after_device_change();
                        }
                    }
                    MID_DEV_ACT_MOVE_UP | MID_DEV_ACT_MOVE_DOWN => {
                        let dir = if id == MID_DEV_ACT_MOVE_UP { -1 } else { 1 };
                        // 先取当前可见设备（内部会短暂锁 settings），
                        // 再进 settings 锁调用 move_device —— 不能反过来。
                        let visible = self.visible_devices();
                        let changed = {
                            let mut cfg = self.settings.lock().unwrap();
                            cfg.move_device(&addr, dir, &visible)
                        };
                        if changed {
                            self.persist_settings();
                            self.refresh_after_device_change();
                        }
                    }
                    _ => {
                        let value = match id {
                            MID_DEV_ACT_LOW_MUTE => Some(0u8),
                            MID_DEV_ACT_LOW_GLOBAL => None,
                            MID_DEV_ACT_LOW10 => Some(10),
                            MID_DEV_ACT_LOW20 => Some(20),
                            _ => Some(30),
                        };
                        let changed = {
                            let mut cfg = self.settings.lock().unwrap();
                            cfg.set_low_alert_for(&addr, value)
                        };
                        if changed {
                            self.persist_settings();
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// 重命名一台设备（「重命名设备」子菜单与条上右键小菜单共用）。
    ///
    /// 所有 settings 读取都在弹窗前完成并释放锁：对话框跑嵌套消息循环，
    /// 期间定时器会经 paint / process_dirty 再次锁 settings，
    /// std Mutex 不可重入 —— 持锁弹窗必死锁。
    fn rename_device(&self, addr: &str, original: &str) {
        let current = self
            .settings
            .lock()
            .unwrap()
            .custom_name(addr)
            .map(|s| s.to_string());
        let owner = unsafe { GetAncestor(self.hwnd(), GA_ROOT) };
        let dpi = unsafe { GetDpiForWindow(owner) };
        let alias = match crate::rename::prompt(owner, dpi as i32, original, current.as_deref()) {
            crate::rename::RenameResult::Cancelled => return,
            crate::rename::RenameResult::Set(name) => name,
            crate::rename::RenameResult::Reset => String::new(),
        };
        let changed = {
            let mut cfg = self.settings.lock().unwrap();
            cfg.set_custom_name(addr, &alias)
        };
        if changed {
            self.persist_settings();
            // 与改字号（MID_FONT_*）同一刷新路径：立即重算条宽，
            // 下一 dirty tick 重绘条与溢出面板。
            self.mark_dirty();
            self.layout_and_resize();
        }
    }

    /// 客户区 x 坐标命中了第几台设备（用绘制时记录的 cells 热区）。
    /// cells/cell_addrs 只在有设备时才有内容，三种形态（文字/图标/设备图标）都会填。
    fn device_index_at(&self, x: i32) -> Option<usize> {
        // 先取设备数再锁 cells：避免"持 cells 锁时又去锁 layout"的嵌套顺序。
        let n = self.cell_addrs.lock().unwrap().len();
        let cells = self.cells.lock().unwrap();
        cell_index_at(&cells, n, x)
    }

    /// 右键命中热区里**实际绘制出来**的设备地址（不是当前 layout 的同下标）。
    fn painted_address_at(&self, x: i32) -> Option<String> {
        let idx = self.device_index_at(x)?;
        self.cell_addrs.lock().unwrap().get(idx).cloned()
    }

    /// 面板当前可见才重算/重绘它；隐藏（或从未创建）时什么都不做。
    fn refresh_panel_if_open(&self) {
        let p = self.panel_hwnd.load(Ordering::Relaxed);
        if p != 0 && unsafe { IsWindowVisible(HWND(p as _)).as_bool() } {
            self.size_and_paint_panel();
        }
    }

    /// 固定/排序/显隐变化后的统一刷新：条与面板都要立即反映新顺序，
    /// 悬停索引/热区已经变化，旧提示先取消。
    fn refresh_after_device_change(&self) {
        self.cancel_hover();
        self.mark_dirty();
        self.layout_and_resize();
        self.refresh_panel_if_open();
        let hwnd = self.hwnd();
        if !hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
    }

    /// 把一台设备从条与面板里隐藏（明确命令：设备小菜单 / 主菜单设备列表）。
    fn hide_device(&self, address: &str) {
        self.cancel_hover();
        {
            let mut cfg = self.settings.lock().unwrap();
            cfg.set_shown(address, false);
        }
        self.persist_settings();
        self.refresh_after_device_change();
    }

    /// 设备小菜单：隐藏 / 改名 / 固定 / 上移 / 下移 / 单独的低电量阈值。
    ///
    /// 所有入口都按**地址**定位设备：
    /// - 条上右键用上一帧实际绘制的 `cell_addrs`；
    /// - 面板右键用 `panel_rows` 里实际绘制的地址（滚动后也不会点错行）；
    /// - `owner` 传入面板窗口时，菜单以面板为 owner，菜单期间的面板失焦由
    ///   `menu_open` 标志吸收，不会把面板和菜单互相吞掉。
    fn show_device_menu_for_addr(&self, address: &str, owner: Option<HWND>) {
        // 先把 current visible 拿出来（锁在函数返回时已释放），再进 settings 锁；
        // move_device 需要它，但严禁持 settings 锁时再调用 visible_devices。
        let visible = self.visible_devices();
        let live = self.live_devices();
        let (shown_name, original, pinned, can_up, can_down) = {
            let cfg = self.settings.lock().unwrap();
            let original = live
                .iter()
                .find(|d| d.address.eq_ignore_ascii_case(address))
                .map(|d| d.name.clone())
                .or_else(|| {
                    cfg.known_devices
                        .iter()
                        .find(|k| k.address.eq_ignore_ascii_case(address))
                        .map(|k| k.name.clone())
                })
                .unwrap_or_else(|| address.to_string());
            let shown_name = cfg
                .custom_name(address)
                .map(|s| s.to_string())
                .unwrap_or_else(|| original.clone());
            let pinned = cfg.is_pinned(address);
            let pos = visible
                .iter()
                .position(|d| d.address.eq_ignore_ascii_case(address));
            let movable = |dir: i32| -> bool {
                let Some(i) = pos else { return false };
                let j = i as i32 + dir;
                if j < 0 || j as usize >= visible.len() {
                    return false;
                }
                cfg.is_pinned(&visible[j as usize].address) == pinned
            };
            (shown_name, original, pinned, movable(-1), movable(1))
        };
        *self.device_menu_target.lock().unwrap() = Some((address.to_string(), original));

        let panel_hwnd = HWND(self.panel_hwnd.load(Ordering::Relaxed) as _);
        let panel_owner = owner.filter(|h| !panel_hwnd.0.is_null() && h.0 == panel_hwnd.0);
        let was_panel_fg = panel_owner.is_some_and(|h| unsafe { GetForegroundWindow() == h });

        unsafe {
            let Ok(root) = CreatePopupMenu() else { return };
            let Ok(m_low) = CreatePopupMenu() else {
                let _ = DestroyMenu(root);
                return;
            };
            let mut keep: Vec<Vec<u16>> = Vec::new();

            // 勾选按**存储状态**判断（而不是生效值）：没存过 = 跟随全局，
            // 存 0 = 不提醒，存 v = v。三者互斥，不会出现两个勾。
            let stored = {
                let cfg = self.settings.lock().unwrap();
                cfg.device_low_alert.get(&address.to_lowercase()).copied()
            };
            for (id, label, value) in [
                (MID_DEV_ACT_LOW_MUTE, tr("不提醒", "Don't alert"), Some(0u8)),
                (MID_DEV_ACT_LOW_GLOBAL, tr("跟随全局", "Use global"), None),
                (MID_DEV_ACT_LOW10, "10%", Some(10)),
                (MID_DEV_ACT_LOW20, "20%", Some(20)),
                (MID_DEV_ACT_LOW30, "30%", Some(30)),
            ] {
                let flags = if stored == value {
                    MENU_ITEM_FLAGS(MF_STRING.0 | MF_CHECKED.0)
                } else {
                    MENU_ITEM_FLAGS(MF_STRING.0)
                };
                append_flags(m_low, flags, id, label, &mut keep);
            }
            append_flags(
                root,
                MENU_ITEM_FLAGS(MF_STRING.0),
                MID_DEV_ACT_HIDE,
                &hide_device_menu_text(&shown_name),
                &mut keep,
            );
            append_flags(
                root,
                MENU_ITEM_FLAGS(MF_STRING.0),
                MID_DEV_ACT_RENAME,
                tr("重命名…", "Rename…"),
                &mut keep,
            );
            let _ = AppendMenuW(root, MF_SEPARATOR, 0, PCWSTR::null());
            let pin_label = if pinned {
                tr("取消固定", "Unpin")
            } else {
                tr("固定到前面", "Pin to top")
            };
            append_flags(
                root,
                MENU_ITEM_FLAGS(MF_STRING.0),
                MID_DEV_ACT_PIN,
                pin_label,
                &mut keep,
            );
            let up_flags = MENU_ITEM_FLAGS(MF_STRING.0 | if can_up { 0 } else { MF_GRAYED.0 });
            append_flags(
                root,
                up_flags,
                MID_DEV_ACT_MOVE_UP,
                tr("上移", "Move up"),
                &mut keep,
            );
            let down_flags = MENU_ITEM_FLAGS(MF_STRING.0 | if can_down { 0 } else { MF_GRAYED.0 });
            append_flags(
                root,
                down_flags,
                MID_DEV_ACT_MOVE_DOWN,
                tr("下移", "Move down"),
                &mut keep,
            );
            let _ = AppendMenuW(root, MF_SEPARATOR, 0, PCWSTR::null());
            append_popup(root, m_low, crate::tw!("低电量提醒", "Low battery alert"));
            // 透明区域可能由 Explorer 接收点击，保留通向全局设置的入口。
            let _ = AppendMenuW(root, MF_SEPARATOR, 0, PCWSTR::null());
            append_item(
                root,
                MID_MAIN_MENU,
                crate::tw!("主菜单…", "Main menu…"),
                false,
            );

            let mut pt = POINT::default();
            let ret = {
                let _menu = MenuOpenGuard::new(&self.menu_open);
                let _ = GetCursorPos(&mut pt);
                let foreground = panel_owner.unwrap_or_else(|| {
                    let root_hwnd = GetAncestor(self.hwnd(), GA_ROOT);
                    if root_hwnd.0.is_null() {
                        self.hwnd()
                    } else {
                        root_hwnd
                    }
                });
                let _ = SetForegroundWindow(foreground);
                let menu_owner = panel_owner.unwrap_or(self.hwnd());
                TrackPopupMenu(
                    root,
                    TRACK_POPUP_MENU_FLAGS(TPM_RIGHTBUTTON.0 | TPM_RETURNCMD.0),
                    pt.x,
                    pt.y,
                    0,
                    menu_owner,
                    None,
                )
            };
            let _ = DestroyMenu(root);
            let _ = keep;
            let _ = PostMessageW(self.hwnd(), WM_NULL, WPARAM(0), LPARAM(0));
            if ret.0 != 0 {
                self.on_command(ret.0 as usize);
                if let Some(p) = panel_owner
                    && was_panel_fg
                    && IsWindowVisible(p).as_bool()
                    && GetForegroundWindow() != p
                {
                    // 命令执行后回到面板，用户可继续连续固定/移动/隐藏。
                    let _ = SetForegroundWindow(p);
                }
            } else if let Some(p) = panel_owner
                && was_panel_fg
                && IsWindowVisible(p).as_bool()
                && GetForegroundWindow() != p
            {
                // 点击菜单外面把菜单关掉：面板也一起收起（Focus 已不在我们这里）。
                self.hide_panel();
            }
        }
    }

    /// 兼容旧调用点的按 layout 下标入口。
    /// 真实交互（条/面板右键）都改用 `painted_address_at` / `panel_rows` 里
    /// 记录的实际绘制地址再进这里。
    #[allow(dead_code)]
    fn show_device_menu(&self, idx: usize) {
        if let Some(dev) = self.cached_layout().devices.get(idx) {
            let addr = dev.address.clone();
            self.show_device_menu_for_addr(&addr, None);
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
    ///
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
            (
                rect.top + (rect.bottom - rect.top) / 2,
                rect.right,
                rect.left,
            )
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
                let panel = self.panel_hwnd.load(Ordering::Relaxed);
                if panel != 0 {
                    let _ = InvalidateRect(HWND(panel as _), None, false);
                }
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
                if n == 1 || n.is_multiple_of(10) {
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
        self.cancel_hover();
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
                // 条藏了，已排队的悬停定时器也要取消。
                self.cancel_hover();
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
            let style = {
                let cfg = self.settings.lock().unwrap();
                cfg.apply_display_names(&mut all);
                StripStyle::from_settings(&cfg)
            };
            // 工作区读失败时 max_strip_width() 会是 0，.min(0) 会做出 0 像素宽的窗口；
            // 至少留一个最小条宽。
            let mut max_w = max_strip_width().max(m.st(MIN_STRIP_WIDTH));
            if self.embedded.load(Ordering::Relaxed)
                && let Some((tb, tray)) = taskbar_client_geometry()
            {
                max_w = strip_placement_in_taskbar(tb, tray, false, max_w, &m).2;
            }
            let dev_gap = match style {
                StripStyle::Glyph => GLYPH_DEV_GAP,
                StripStyle::Devices => DEV_ICON_DEV_GAP,
                StripStyle::Text => DEV_GAP,
            };
            let mut widths = Vec::with_capacity(all.len());
            for d in &all {
                let oldp = SelectObject(dc, HGDIOBJ(self.value_font().0));
                let (vw, _) = text_size(dc, &value_text(d));
                let _ = SelectObject(dc, oldp);
                // 图标/设备图标形态不量设备名 —— 条上根本不画它（只在悬停提示里出现）。
                let body = match style {
                    StripStyle::Devices => m.st(DEV_ICON_W) + m.st(DEV_ICON_GAP) + vw,
                    StripStyle::Glyph => m.st(GLYPH_W) + m.st(GLYPH_GAP) + vw,
                    StripStyle::Text => {
                        let oldn = SelectObject(dc, HGDIOBJ(self.name_font().0));
                        let (tw, _) = text_size(dc, &d.name);
                        let _ = SelectObject(dc, oldn);
                        m.st(DOT) + m.st(DOT_GAP) + tw + m.st(NAME_GAP) + vw
                    }
                };
                widths.push(body);
            }
            let (shown, w) = if all.is_empty() {
                // 空状态按当前语言实际文案测宽（No devices 比中文更长），避免被条宽裁切。
                let oldn = SelectObject(dc, HGDIOBJ(self.name_font().0));
                let (tw, _) = text_size(dc, empty_strip_text());
                let _ = SelectObject(dc, oldn);
                (0, tw)
            } else {
                let old = SelectObject(dc, HGDIOBJ(self.value_font().0));
                let fitted = fit_strip(&widths, max_w - m.st(MARGIN_X) * 2, m.st(dev_gap), |n| {
                    text_size(dc, &format!("+{n}")).0
                });
                let _ = SelectObject(dc, old);
                fitted
            };
            let _ = ReleaseDC(HWND::default(), dc);
            let overflow = all.len() - shown;
            all.truncate(shown);
            StripLayout {
                devices: all,
                overflow,
                width: strip_width_for_content(w, m.st(MARGIN_X), m.st(80), max_w),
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
            self.paint_strip_dc(hdc, rc.right.max(1), rc.bottom.max(1));
            let _ = EndPaint(hwnd, &ps);
        }
    }

    /// 把条的内容真正画进 `hdc`（尺寸 `w x h`）。
    /// 真实绘制传 BeginPaint 的 window DC；离屏预览测试传内存 DC（选好 DIB）。
    pub(super) fn paint_strip_dc(&self, hdc: HDC, w: i32, h: i32) {
        unsafe {
            // 32bpp top-down DIB：同一块内存既给 GDI 画抗锯齿文字，也让我们直接
            // 写像素画抗锯齿图形（GDI 的 Ellipse / RoundRect 都是硬边的）。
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
            let (low_alert, style) = {
                let cfg = self.settings.lock().unwrap();
                (cfg.low_battery_alert, StripStyle::from_settings(&cfg))
            };
            let dev_gap = match style {
                StripStyle::Glyph => GLYPH_DEV_GAP,
                StripStyle::Devices => DEV_ICON_DEV_GAP,
                StripStyle::Text => DEV_GAP,
            };
            let cy = h / 2;
            let m = self.metrics();
            // 每次重画都先清掉上一条的 "+n" 热区：否则溢出消失后旧热区仍在，
            // 点到条上会莫名其妙弹出设备面板（而不是"立即刷新"）。
            *self.overflow_x.lock().unwrap() = (0, 0);
            let mut cells: Vec<(i32, i32)> = Vec::new();
            let mut cell_addrs: Vec<String> = Vec::new();
            let mut cx = m.st(MARGIN_X);

            if devices.is_empty() && layout.overflow == 0 {
                let empty = empty_strip_text();
                let old = SelectObject(md, HGDIOBJ(self.name_font().0));
                let (_, th) = text_size(md, empty);
                draw_text_soft(md, cx, cy - th / 2, empty, theme.fg_dim, theme.shadow);
                let _ = SelectObject(md, old);
            } else {
                match style {
                    StripStyle::Glyph => {
                        // 形态「图标」：迷你电池字形 + 电量。设备名不占条宽，走悬停提示。
                        let gw = m.st(GLYPH_W);
                        let gh = m.st(GLYPH_H);
                        for (i, d) in devices.iter().enumerate() {
                            cx += if i == 0 { 0 } else { m.st(dev_gap) };
                            let cell_left = cx;
                            let battery = d.current_battery();
                            let shell = theme.accent(d.connected, battery, low_alert);
                            let fill = battery.map(|v| (theme.state(true, Some(v), low_alert), v));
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
                            let vcol = shell;
                            let old = SelectObject(md, HGDIOBJ(self.value_font().0));
                            let (vw, vh) = text_size(md, &vtext);
                            draw_text_soft(md, cx, cy - vh / 2, &vtext, vcol, theme.shadow);
                            let _ = SelectObject(md, old);
                            cx += vw;
                            cells.push((cell_left, cx));
                            cell_addrs.push(d.address.clone());
                        }
                    }
                    StripStyle::Devices => {
                        // 形态「设备图标」：自绘设备轮廓（鼠标/键盘/耳机/手柄…，
                        // 其它类型回退电池字形）+ 电量百分比；深浅色/低电量/0%/?/--
                        // 都沿用与其它形态相同的主题色与 value_text 语义。
                        let iw = m.st(DEV_ICON_W);
                        let ih = m.st(DEV_ICON_H);
                        for (i, d) in devices.iter().enumerate() {
                            cx += if i == 0 { 0 } else { m.st(dev_gap) };
                            let cell_left = cx;
                            let battery = d.current_battery();
                            let shell = theme.accent(d.connected, battery, low_alert);
                            let kind = DeviceIconKind::from_kind(d.kind);
                            let icon_y = cy - ih / 2;
                            let fill = if kind == DeviceIconKind::Battery {
                                battery.map(|v| (theme.state(true, Some(v), low_alert), v))
                            } else {
                                None
                            };
                            // 细轮廓在壁纸花底上容易丢：与电池字形一样先垫 1px 软阴影。
                            device_icon(
                                &mut cv,
                                kind,
                                cx + 1,
                                icon_y + 1,
                                iw,
                                ih,
                                theme.shadow,
                                None,
                            );
                            device_icon(&mut cv, kind, cx, icon_y, iw, ih, shell, fill);
                            cx += iw + m.st(DEV_ICON_GAP);

                            let vtext = value_text(d);
                            let vcol = match battery {
                                None => theme.fg_dim,
                                Some(v) if v <= low_alert => theme.state_low,
                                Some(_) => theme.fg,
                            };
                            let old = SelectObject(md, HGDIOBJ(self.value_font().0));
                            let (vw, vh) = text_size(md, &vtext);
                            draw_text_soft(md, cx, cy - vh / 2, &vtext, vcol, theme.shadow);
                            let _ = SelectObject(md, old);
                            cx += vw;
                            cells.push((cell_left, cx));
                            cell_addrs.push(d.address.clone());
                        }
                    }
                    StripStyle::Text => {
                        // 形态「文字」：状态点 + 设备名 + 电量。没有容器、没有描边 ——
                        // 对比度交给任务栏明暗采样（theme()），描边只会把字糊掉。
                        for (i, d) in devices.iter().enumerate() {
                            cx += if i == 0 { 0 } else { m.st(dev_gap) };

                            let cell_left = cx;
                            let dot = m.st(DOT);
                            let dcol = theme.state(d.connected, d.current_battery(), low_alert);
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
                            let vcol = match d.current_battery() {
                                None => theme.fg_dim,
                                Some(v) if v <= low_alert => theme.state_low,
                                Some(_) => theme.fg,
                            };
                            let old2 = SelectObject(md, HGDIOBJ(self.value_font().0));
                            let (vw, vh) = text_size(md, &vtext);
                            draw_text_soft(md, cx, cy - vh / 2, &vtext, vcol, theme.shadow);
                            let _ = SelectObject(md, old2);
                            cx += vw;
                            cells.push((cell_left, cx));
                            cell_addrs.push(d.address.clone());
                        }
                    }
                }
            }

            // 如果连第一台都放不下，只显示可点击的 +n。
            if layout.overflow > 0 {
                let text = format!("+{}", layout.overflow);
                let old3 = SelectObject(md, HGDIOBJ(self.value_font().0));
                let (tw, th) = text_size(md, &text);
                cx = if devices.is_empty() {
                    ((w - tw) / 2).max(0)
                } else {
                    cx + m.st(dev_gap)
                };
                draw_text_soft(md, cx, cy - th / 2, &text, theme.fg, theme.shadow);
                let _ = SelectObject(md, old3);
                *self.overflow_x.lock().unwrap() = if devices.is_empty() {
                    (0, w)
                } else {
                    (cx - 2, (cx + tw + 3).min(w))
                };
            }
            *self.cells.lock().unwrap() = cells;
            *self.cell_addrs.lock().unwrap() = cell_addrs;

            // 重绘**不能**把悬停提示吞掉（数据一刷新就重绘，提示会一闪就没）。
            // 这里按重绘后的热区重新对齐一次：还对得上就刷新文本/位置，
            // 索引已经失效（设备被裁掉）才收掉。
            let hover = self.hover_cell.load(Ordering::Relaxed);
            let tip = self.tip_hwnd.load(Ordering::Relaxed);
            if hover >= 0 && tip != 0 && IsWindowVisible(HWND(tip as _)).as_bool() {
                self.show_tip_for_hover();
            }

            let _ = BitBlt(hdc, 0, 0, w, h, md, 0, 0, ROP_CODE(0x00CC0020));
            let _ = SelectObject(md, oldbmp);
            let _ = DeleteObject(HGDIOBJ(dib.0));
            let _ = DeleteDC(md);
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

    // SPI_GETWORKAREA is always the primary screen. Anchor both popups to
    // the strip's monitor, including displays left of the primary origin.
    fn popup_area(&self) -> Option<RECT> {
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            let monitor = MonitorFromWindow(self.hwnd(), MONITOR_DEFAULTTONEAREST);
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return None;
            }
        }
        let mut area = info.rcWork;
        let pad = self.metrics().sc(4);
        area.left += pad;
        area.top += pad;
        area.right -= pad;
        area.bottom -= pad;
        (area.right > area.left && area.bottom > area.top).then_some(area)
    }

    fn cancel_hover(&self) {
        self.hover_cell.store(-1, Ordering::Relaxed);
        let hwnd = self.hwnd();
        if !hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(hwnd, TIP_TIMER);
            }
        }
        self.hide_tip();
    }

    fn on_strip_hover(&self, x: i32) {
        let hit = self.device_index_at(x).map_or(-1, |i| i as i32);
        if self.hover_cell.load(Ordering::Relaxed) == hit {
            return;
        }
        self.cancel_hover();
        if hit >= 0 {
            let hwnd = self.hwnd();
            let mut tracking = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                ..Default::default()
            };
            unsafe {
                if TrackMouseEvent(&mut tracking).is_ok() {
                    self.hover_cell.store(hit, Ordering::Relaxed);
                    let _ = SetTimer(hwnd, TIP_TIMER, TIP_DELAY_MS, None);
                }
            }
        }
    }

    /// 数据更新可能导致窗口平移或热区变化，显示前重新核对鼠标位置。
    fn show_tip_for_hover(&self) {
        let idx = self.hover_cell.load(Ordering::Relaxed);
        if idx < 0 {
            return;
        }
        let mut pt = POINT::default();
        let mut strip = RECT::default();
        let inside = unsafe {
            GetCursorPos(&mut pt).is_ok()
                && GetWindowRect(self.hwnd(), &mut strip).is_ok()
                && IsWindowVisible(self.hwnd()).as_bool()
        };
        let over_cell = inside
            && (strip.top..strip.bottom).contains(&pt.y)
            && self.device_index_at(pt.x - strip.left) == Some(idx as usize);
        let painted_addr = if over_cell {
            self.painted_address_at(pt.x - strip.left)
        } else {
            None
        };
        let device = painted_addr.and_then(|addr| {
            self.cached_layout()
                .devices
                .iter()
                .find(|d| d.address == addr)
                .cloned()
        });
        if let Some(device) = device {
            // 只有离线设备的悬停才附加历史（“上次 65% · 5 分钟前”）；
            // 历史只读，不回写 Device.battery / 低电量 / 托盘实时值。
            let last = if device.connected {
                None
            } else {
                self.settings.lock().unwrap().last_battery(&device.address)
            };
            let text = panel::hover_with_history(&device, last, panel::now_unix());
            self.show_tip(&text, idx as usize);
        } else {
            self.cancel_hover();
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
        let Some(wa) = self.popup_area() else {
            self.cancel_hover();
            return;
        };
        let w = (tw + m.st(20)).min(wa.right - wa.left);
        let h = (th + m.st(14)).min(wa.bottom - wa.top);
        unsafe {
            let mut pt = POINT { x: cell_x, y: 0 };
            let _ = ClientToScreen(self.hwnd(), &mut pt);
            let mut strip = RECT::default();
            let _ = GetWindowRect(self.hwnd(), &mut strip);
            let (x, y) = popup_position(wa, strip, pt.x - m.st(4), w, h, m.st(6));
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
        // 一次只弹一条：连着弹多条托盘气泡会互相覆盖（Shell 只显示最后一条）。
        // 但也不能在 UI 线程里 sleep 等间隔 —— 旧实现 sleep(150ms) 会让消息循环
        // 在每条提醒上空转，3 条就是 450ms 不响应。改成 ALERT_TIMER 逐条滴灌。
        let next = {
            let mut q = self.pending_alerts.lock().unwrap();
            if q.is_empty() {
                None
            } else {
                Some(q.remove(0))
            }
        };
        let Some(text) = next else { return };
        self.show_balloon(low_battery_title(), &text, true);
        if !self.pending_alerts.lock().unwrap().is_empty() {
            let hwnd = self.hwnd();
            if !hwnd.0.is_null() {
                unsafe {
                    let _ = SetTimer(hwnd, ALERT_TIMER, ALERT_GAP_MS, None);
                }
            }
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
                } else if wparam.0 == ALERT_TIMER {
                    unsafe {
                        let _ = KillTimer(hwnd, ALERT_TIMER);
                    }
                    self.drain_alerts();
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
                    0x0203 => {}                           // WM_LBUTTONDBLCLK
                    0x0201 => self.on_command(MID_TOGGLE), // WM_LBUTTONDOWN
                    0x0205 => self.show_menu(),            // WM_RBUTTONUP
                    // 键盘激活托盘图标（Win+B 聚焦后回车/空格/菜单键）。
                    // 之前只认鼠标消息，纯键盘用户完全打不开菜单。
                    // 注意只接 NIN_KEYSELECT(0x0401)：NIN_SELECT(0x0400) 鼠标单击
                    // 也会发，接上就会和上面的 0x0201 一起"切换显隐 + 弹菜单"。
                    0x0401 => self.show_menu(),
                    0x007B => self.show_menu(), // WM_CONTEXTMENU
                    _ => {}
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                self.cancel_hover();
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
                self.cancel_hover();
                // 点在某一台设备上 → 直接给这台设备开小菜单（隐藏/改名/固定/排序/阈值），
                // 用上一帧实际绘制出来的地址（不是 layout 下标）；点在空白处仍是全局菜单。
                let x = (lparam.0 & 0xFFFF) as u16 as i32;
                match self.painted_address_at(x) {
                    Some(addr) => self.show_device_menu_for_addr(&addr, None),
                    None => self.show_menu(),
                }
                LRESULT(0)
            }
            // 菜单键 / Shift+F10：条自己从不抢焦点，但悬停/点击后仍可能收到。
            WM_CONTEXTMENU => {
                self.cancel_hover();
                self.show_menu();
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                let x = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
                self.on_strip_hover(x);
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                self.cancel_hover();
                LRESULT(0)
            }
            WM_COMMAND => {
                self.on_command(wparam.0 & 0xFFFF);
                LRESULT(0)
            }
            // Explorer recreates the taskbar (restart / crash / DPI change):
            // re-run the embed self-heal so we become a child of the NEW
            // Shell_TrayWnd.
            // 第二次启动（用户又双击了一次）：把菜单弹出来，当作"我已经在这里"。
            msg if {
                let id = self.wm_activate.load(Ordering::Relaxed);
                id != 0 && msg == id
            } =>
            {
                self.show_menu();
                LRESULT(0)
            }
            msg if {
                let id = self.wm_taskbar_created.load(Ordering::Relaxed);
                id != 0 && msg == id
            } =>
            {
                crate::dblog::log("taskbar: TaskbarCreated received -> re-embedding");
                // Explorer 重启会连同我们的（嵌入式子窗口）和托盘图标一起销毁。
                // 子窗口会在重建路径里补上托盘图标，但**降级浮动模式**下条是顶层窗口，
                // 不会随任务栏销毁，也就不会走重建 —— 这里无条件重加一次托盘图标，
                // 否则图标会被 Explorer 清掉后永久消失（update_tray 的 NIM_MODIFY 静默失败）。
                // update_tray 优先更新已有条目，Explorer 丢失条目时再重新注册。
                self.add_tray_icon();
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
                    self.replace_tray_icon(None);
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
                    if msg == self.wm_taskbar_created.load(Ordering::Relaxed) {
                        self.update_tray();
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

            let mut bmi = bitmap_info_32bpp(w, h);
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
///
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

// ---------------------------------------------------------------------------
// Pure policy tests — embedding / destroy decisions without any real window.
/// Both dimensions are capped to the work area by the caller.
fn popup_position(area: RECT, strip: RECT, x: i32, w: i32, h: i32, gap: i32) -> (i32, i32) {
    let above = strip.top - gap - h;
    let y = if above < area.top {
        strip.bottom + gap
    } else {
        above
    };
    (
        x.clamp(area.left, area.right - w),
        y.clamp(area.top, area.bottom - h),
    )
}

fn fit_name(name: &str, width: i32, measure: impl Fn(&str) -> i32) -> String {
    if measure(name) <= width {
        return name.to_string();
    }
    if measure("…") > width {
        return String::new();
    }
    let mut result = String::from("…");
    for c in name.chars() {
        let prev = result.len() - '…'.len_utf8();
        result.insert(prev, c);
        if measure(&result) > width {
            result.remove(prev);
            break;
        }
    }
    result
}

/// Fit the complete strip first. On overflow, remove trailing cells until the
/// actual +n label fits, including a gap only when there is a preceding cell.
fn fit_strip(widths: &[i32], budget: i32, gap: i32, label: impl Fn(usize) -> i32) -> (usize, i32) {
    let mut count = widths.len();
    let mut width = widths.iter().sum::<i32>() + count.saturating_sub(1) as i32 * gap;
    if width <= budget || count == 0 {
        return (count, width);
    }
    loop {
        count -= 1;
        width -= widths[count];
        let total = width + label(widths.len() - count);
        if count == 0 || total <= budget {
            return (count, total);
        }
        width -= gap;
    }
}

/// 客户区 x 落在第几个热区里（热区是 [left, right) 半开区间）。
/// `count` 是当前设备数：热区可能比设备多一条（旧的 "+n"），越界一律不认。
fn cell_index_at(cells: &[(i32, i32)], count: usize, x: i32) -> Option<usize> {
    cells
        .iter()
        .position(|(l, r)| x >= *l && x < *r)
        .filter(|i| *i < count)
}

/// 面板里 y 落在第几行设备上。行几何与 paint_panel 一致：
/// 顶部 `pad` 是内边距，之后每行 `row_h`；落进底部内边距不算任何行。
fn row_index_at(y: i32, pad: i32, row_h: i32, rows: usize) -> Option<usize> {
    if y < pad || row_h <= 0 || rows == 0 {
        return None;
    }
    let idx = ((y - pad) / row_h) as usize;
    (idx < rows).then_some(idx)
}

// ---------------------------------------------------------------------------
// 用户可见文案：格式化部分单独抽出来，便于用 with_lang 做中英测试。

/// 条上的空状态文案。
fn empty_strip_text() -> &'static str {
    tr("暂无设备", "No devices")
}

/// 条宽 = 内容宽 + 左右边距，至少保留最小宽度，并夹在任务栏宽度预算内。
fn strip_width_for_content(content_w: i32, margin_x: i32, min_w: i32, max_w: i32) -> i32 {
    (content_w + margin_x * 2).max(min_w).min(max_w)
}

/// 菜单里设备数超过上限的提示行。
fn menu_more_devices_text(n: usize) -> String {
    if is_zh() {
        format!("还有 {n} 台…")
    } else {
        format!("+{n} more…")
    }
}

/// 重命名子菜单里带别名的条目：`别名（原名）` / `alias (original)`。
fn rename_menu_label(alias: &str, original: &str) -> String {
    if is_zh() {
        format!("{alias}（{original}）")
    } else {
        format!("{alias} ({original})")
    }
}

/// 单设备右键菜单里的隐藏项。
fn hide_device_menu_text(shown_name: &str) -> String {
    if is_zh() {
        format!("隐藏「{shown_name}」")
    } else {
        format!("Hide \"{shown_name}\"")
    }
}

/// 低电量托盘气泡标题（同时覆盖 BLE 与 HID 设备，不再写死蓝牙）。
fn low_battery_title() -> &'static str {
    tr("设备电量低", "Low device battery")
}

/// 低电量托盘气泡正文：设备原名 + 百分比；英文用半角冒号。
fn low_battery_body(name: &str, battery: u8) -> String {
    if is_zh() {
        format!("{name}：{battery}%")
    } else {
        format!("{name}: {battery}%")
    }
}

#[cfg(test)]
mod policy_tests {
    use super::{
        FONT_PRESETS, StripStyle, StripVisibility, cell_index_at, row_index_at,
        should_schedule_rebuild_after_destroy, strip_visibility,
    };
    use crate::settings::{MAX_TEXT_PCT, MIN_TEXT_PCT, Settings};

    #[test]
    fn hidden_win32_strip_paints_clickable_cells_and_clears_stale_hits() {
        use super::*;
        use crate::settings::{STYLE_DEVICES, STYLE_GLYPH, STYLE_TEXT};
        let app = App::with_settings(Settings::default());
        app.enable_demo_data();
        // A hidden stock control supplies a real paint DC without touching
        // Explorer, the user's settings, or a running BtBatteryBar instance.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                720,
                72,
                HWND::default(),
                HMENU::default(),
                HINSTANCE::default(),
                None,
            )
            .unwrap()
        };
        app.hwnd.store(hwnd.0 as i64, Ordering::Relaxed);
        let paint = |devices: Vec<Device>, overflow| {
            *app.layout.lock().unwrap() = StripLayout {
                devices,
                overflow,
                width: 720,
            };
            unsafe {
                let _ = InvalidateRect(hwnd, None, false);
            }
            app.paint();
        };
        for dpi in [96, 144, 192] {
            app.dpi.store(dpi, Ordering::Relaxed);
            app.recreate_fonts();
            for style in [STYLE_TEXT, STYLE_GLYPH, STYLE_DEVICES] {
                app.settings.lock().unwrap().strip_style = style.into();
                let mut devices = app.live_devices();
                devices.truncate(2);
                let want_addrs: Vec<String> = devices.iter().map(|d| d.address.clone()).collect();
                paint(devices, 0);
                let cells = app.cells.lock().unwrap().clone();
                assert_eq!(cells.len(), 2);
                assert_eq!(*app.cell_addrs.lock().unwrap(), want_addrs);
                for (i, (left, right)) in cells.into_iter().enumerate() {
                    assert!(left < right && right <= 720);
                    assert_eq!(app.device_index_at(left), Some(i));
                    assert_eq!(app.device_index_at(right), None);
                    assert_eq!(
                        app.painted_address_at(left).as_deref(),
                        Some(want_addrs[i].as_str())
                    );
                }
                paint(Vec::new(), 4);
                assert!(app.cells.lock().unwrap().is_empty());
                assert!(app.cell_addrs.lock().unwrap().is_empty());
                assert_eq!(*app.overflow_x.lock().unwrap(), (0, 720));
                paint(Vec::new(), 0);
                assert_eq!(*app.overflow_x.lock().unwrap(), (0, 0));
            }
        }
        unsafe {
            let _ = DeleteObject(HGDIOBJ(app.name_font().0));
            let _ = DeleteObject(HGDIOBJ(app.value_font().0));
            DestroyWindow(hwnd).unwrap();
        }
    }

    #[test]
    fn burst_refresh_queues_one_follow_up_without_blocking() {
        let app = super::App::with_settings(super::Settings::default());
        let (tx, rx) = super::sync_channel(1);
        *app.refresh_tx.lock().unwrap() = Some(tx);
        for _ in 0..100 {
            app.request_refresh();
        }
        assert_eq!(rx.try_iter().count(), 1);
        app.request_refresh();
        assert_eq!(rx.try_iter().count(), 1);
        drop(rx);
        app.request_refresh();
    }

    #[test]
    fn late_le_notification_cannot_patch_a_classic_device() {
        let app = super::App::with_settings(super::Settings::default());
        app.bt_devs.lock().unwrap().push(super::Device {
            name: "耳机".into(),
            address: "A".into(),
            is_le: false,
            connected: true,
            battery: Some(64),
            status: "ok",
            kind: "Headset",
        });
        app.apply_notify_battery("A", 1);
        assert_eq!(app.bt_devs.lock().unwrap()[0].battery, Some(64));
        assert!(app.pending_alerts.lock().unwrap().is_empty());
    }

    #[test]
    fn popups_stay_inside_negative_origin_monitor_for_top_and_bottom_bars() {
        use super::{RECT, popup_position};
        let area = RECT {
            left: -1920,
            top: 40,
            right: -4,
            bottom: 1040,
        };
        let top = RECT {
            left: -1920,
            top: 0,
            right: -1780,
            bottom: 40,
        };
        let bottom = RECT {
            left: -160,
            top: 1040,
            right: 0,
            bottom: 1080,
        };
        assert_eq!(popup_position(area, top, -1950, 300, 70, 6), (-1920, 46));
        assert_eq!(popup_position(area, bottom, -160, 300, 70, 6), (-304, 964));
        assert_eq!(
            popup_position(area, bottom, -160, 1916, 1000, 6),
            (-1920, 40)
        );
    }

    #[test]
    fn panel_names_leave_space_for_status_and_keep_unicode_scalars() {
        let measure = |s: &str| s.encode_utf16().count() as i32;
        assert_eq!(super::fit_name("🎧耳机", 4, measure), "🎧耳机");
        assert_eq!(super::fit_name("🎧耳机", 3, measure), "🎧…");
        assert_eq!(super::fit_name("🎧耳机", 0, measure), "");
    }

    #[test]
    fn strip_fits_exactly_or_keeps_a_reachable_overflow_label() {
        use super::fit_strip;
        assert_eq!(fit_strip(&[], 80, 10, |_| 15), (0, 0));
        assert_eq!(fit_strip(&[45, 20], 75, 10, |_| 15), (2, 75));
        assert_eq!(fit_strip(&[45, 20], 70, 10, |_| 15), (1, 70));
        assert_eq!(fit_strip(&[45, 20], 69, 10, |_| 15), (0, 15));
        assert_eq!(fit_strip(&[900], 36, 10, |_| 15), (0, 15));
        assert_eq!(
            fit_strip(&[20; 11], 52, 10, |n| if n >= 10 { 22 } else { 15 }),
            (1, 52)
        );
    }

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

    #[test]
    fn strip_style_maps_all_three_modes_and_defaults_to_text() {
        let mut cfg = Settings::default();
        assert_eq!(StripStyle::from_settings(&cfg), StripStyle::Text);
        cfg.strip_style = crate::settings::STYLE_GLYPH.into();
        assert_eq!(StripStyle::from_settings(&cfg), StripStyle::Glyph);
        cfg.strip_style = crate::settings::STYLE_DEVICES.into();
        assert_eq!(StripStyle::from_settings(&cfg), StripStyle::Devices);
        cfg.strip_style = "unknown".into();
        assert_eq!(StripStyle::from_settings(&cfg), StripStyle::Text);
    }

    /// 右键必须按“上一帧实际绘制出来的地址”定位：即使 layout 已经换了新的
    /// 设备顺序、但还没重绘，旧热区也不能命中新 layout 下标对应的另一台设备。
    #[test]
    fn right_click_uses_painted_address_even_before_repaint() {
        use super::*;
        let app = App::with_settings(Settings::default());
        app.enable_demo_data();
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                720,
                72,
                HWND::default(),
                HMENU::default(),
                HINSTANCE::default(),
                None,
            )
            .unwrap()
        };
        app.hwnd.store(hwnd.0 as i64, Ordering::Relaxed);
        app.recreate_fonts();
        let mut devices = app.live_devices();
        devices.truncate(2);
        let painted = devices.clone();
        *app.layout.lock().unwrap() = StripLayout {
            devices,
            overflow: 0,
            width: 720,
        };
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
        app.paint();
        let left = app.cells.lock().unwrap()[0].0;
        assert_eq!(
            app.painted_address_at(left).as_deref(),
            Some(painted[0].address.as_str())
        );
        // 数据刷新换了顺序但还没重绘：热区仍指向当时画出来的那台
        let mut reversed = painted.clone();
        reversed.reverse();
        *app.layout.lock().unwrap() = StripLayout {
            devices: reversed,
            overflow: 0,
            width: 720,
        };
        assert_eq!(
            app.painted_address_at(left).as_deref(),
            Some(painted[0].address.as_str())
        );
        unsafe {
            let _ = DeleteObject(HGDIOBJ(app.name_font().0));
            let _ = DeleteObject(HGDIOBJ(app.value_font().0));
            DestroyWindow(hwnd).unwrap();
        }
    }

    /// 固定 / 上移下移 / 重置排序命令接入 App：改 settings、重排 visible_devices，
    /// 且测试期不写盘、不创建真实窗口。
    #[test]
    fn pin_move_reset_commands_reorder_visible_devices_without_touching_disk() {
        use super::*;
        let app = App::with_settings(Settings::default());
        app.silence_persistence_for_tests();
        app.enable_demo_data();
        app.recreate_fonts();
        app.strip_visible.store(false, Ordering::Relaxed);

        let before: Vec<String> = app
            .visible_devices()
            .iter()
            .map(|d| d.address.clone())
            .collect();
        assert_eq!(before.len(), 4);
        let target = before[2].clone();

        *app.device_menu_target.lock().unwrap() = Some((target.clone(), "original".into()));
        app.on_command(super::MID_DEV_ACT_PIN);
        let after_pin: Vec<String> = app
            .visible_devices()
            .iter()
            .map(|d| d.address.clone())
            .collect();
        assert_eq!(after_pin[0], target, "固定的设备必须排到最前");
        assert!(app.settings.lock().unwrap().is_pinned(&target));

        // 再固定一台：固定组内自然顺序排序；随后对它下移，验证同组移动接入。
        let second = after_pin[1].clone();
        *app.device_menu_target.lock().unwrap() = Some((second.clone(), "original".into()));
        app.on_command(super::MID_DEV_ACT_PIN);
        let after_second: Vec<String> = app
            .visible_devices()
            .iter()
            .map(|d| d.address.clone())
            .collect();
        let pos_before = after_second.iter().position(|a| *a == second).unwrap();
        assert!(pos_before <= 1);
        *app.device_menu_target.lock().unwrap() = Some((second.clone(), "original".into()));
        app.on_command(super::MID_DEV_ACT_MOVE_DOWN);
        let after_move: Vec<String> = app
            .visible_devices()
            .iter()
            .map(|d| d.address.clone())
            .collect();
        let pos_after = after_move.iter().position(|a| *a == second).unwrap();
        assert!(
            pos_after > pos_before,
            "下移后位置必须变大: {after_second:?} -> {after_move:?}"
        );
        assert!(
            after_move
                .iter()
                .take(2)
                .all(|a| app.settings.lock().unwrap().is_pinned(a))
        );

        app.on_command(super::MID_RESET_ORDER);
        {
            let cfg = app.settings.lock().unwrap();
            assert!(cfg.pinned_addresses.is_empty(), "重置排序要清空固定");
            assert!(cfg.device_order.is_empty(), "重置排序要清空手动顺序");
        }
        unsafe {
            let _ = DeleteObject(HGDIOBJ(app.name_font().0));
            let _ = DeleteObject(HGDIOBJ(app.value_font().0));
        }
    }

    #[test]
    fn menu_open_guard_sets_and_resets_the_flag() {
        let flag = std::sync::atomic::AtomicBool::new(false);
        {
            let _guard = super::MenuOpenGuard::new(&flag);
            assert!(flag.load(std::sync::atomic::Ordering::Acquire));
        }
        assert!(!flag.load(std::sync::atomic::Ordering::Acquire));
    }

    /// 菜单字号档位：id 唯一、百分比在允许范围内、且必有一个等于默认档。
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

    // ---- 命中测试（条上右键 / 面板点行）----

    #[test]
    fn cell_hit_test_is_half_open_and_clipped_to_device_count() {
        let cells = [(0, 40), (46, 100)];
        assert_eq!(cell_index_at(&cells, 2, 0), Some(0));
        assert_eq!(cell_index_at(&cells, 2, 39), Some(0));
        assert_eq!(cell_index_at(&cells, 2, 40), None, "右边界是开区间");
        assert_eq!(cell_index_at(&cells, 2, 47), Some(1));
        assert_eq!(cell_index_at(&cells, 2, 100), None);
        // 热区比设备多（历史遗留）：越界索引必须被丢掉
        assert_eq!(cell_index_at(&cells, 1, 60), None);
        assert_eq!(cell_index_at(&[], 0, 5), None);
    }

    #[test]
    fn panel_row_hit_test_matches_paint_geometry() {
        // pad=10, row_h=26：第 0 行 10..36，第 1 行 36..62
        assert_eq!(row_index_at(10, 10, 26, 3), Some(0));
        assert_eq!(row_index_at(35, 10, 26, 3), Some(0));
        assert_eq!(row_index_at(36, 10, 26, 3), Some(1));
        assert_eq!(row_index_at(61, 10, 26, 3), Some(1));
        assert_eq!(row_index_at(62, 10, 26, 3), Some(2));
        // 顶部内边距
        assert_eq!(row_index_at(9, 10, 26, 3), None);
        // 底部内边距（3 行之后）
        assert_eq!(row_index_at(90, 10, 26, 3), None);
        // 退化输入
        assert_eq!(row_index_at(20, 10, 0, 3), None);
        assert_eq!(row_index_at(20, 10, 26, 0), None);
    }

    #[test]
    fn localized_menu_and_low_battery_texts_follow_language() {
        use super::*;
        crate::i18n::with_lang(true, || {
            assert_eq!(empty_strip_text(), "暂无设备");
            assert_eq!(menu_more_devices_text(3), "还有 3 台…");
            assert_eq!(
                rename_menu_label("书房", "Keychron K3"),
                "书房（Keychron K3）"
            );
            assert_eq!(hide_device_menu_text("耳机"), "隐藏「耳机」");
            assert_eq!(low_battery_title(), "设备电量低");
            assert_eq!(low_battery_body("耳机", 15), "耳机：15%");
        });
        crate::i18n::with_lang(false, || {
            assert_eq!(empty_strip_text(), "No devices");
            assert_eq!(menu_more_devices_text(3), "+3 more…");
            assert_eq!(
                rename_menu_label("Study", "Keychron K3"),
                "Study (Keychron K3)"
            );
            assert_eq!(hide_device_menu_text("耳机"), "Hide \"耳机\"");
            assert_eq!(low_battery_title(), "Low device battery");
            // 设备原名不翻译，只换分隔符
            assert_eq!(low_battery_body("耳机", 15), "耳机: 15%");
        });
    }

    #[test]
    fn strip_width_fits_localized_empty_text_without_clipping() {
        use super::*;
        let app = App::with_settings(Settings::default());
        for zh in [true, false] {
            crate::i18n::with_lang(zh, || {
                for dpi in [96, 144, 192] {
                    app.dpi.store(dpi, Ordering::Relaxed);
                    app.recreate_fonts();
                    let layout = app.compute_layout();
                    assert!(layout.devices.is_empty());
                    assert_eq!(layout.overflow, 0);
                    let m = app.metrics();
                    let margin = m.st(MARGIN_X);
                    let text_w = unsafe {
                        let dc = GetDC(HWND::default());
                        let old = SelectObject(dc, HGDIOBJ(app.name_font().0));
                        let (tw, _) = text_size(dc, empty_strip_text());
                        let _ = SelectObject(dc, old);
                        let _ = ReleaseDC(HWND::default(), dc);
                        tw
                    };
                    assert!(
                        layout.width >= text_w + margin * 2,
                        "zh={zh} dpi={dpi} width={} text={text_w} margin={margin}",
                        layout.width
                    );
                    assert!(layout.width >= m.st(80));
                }
            });
        }
        unsafe {
            let _ = DeleteObject(HGDIOBJ(app.name_font().0));
            let _ = DeleteObject(HGDIOBJ(app.value_font().0));
        }
    }

    #[test]
    fn strip_width_respects_minimum_and_budget() {
        use super::strip_width_for_content;
        assert_eq!(strip_width_for_content(10, 6, 80, 200), 80);
        assert_eq!(strip_width_for_content(100, 6, 80, 200), 112);
        assert_eq!(strip_width_for_content(500, 6, 80, 200), 200);
    }

    #[test]
    fn low_battery_alerts_cover_bt_and_hid_and_follow_language() {
        use super::*;
        let app = App::with_settings(Settings::default());
        let devices = vec![
            Device {
                name: "耳机".into(),
                address: "bt:headset".into(),
                is_le: true,
                connected: true,
                battery: Some(10),
                status: "ok",
                kind: "Headset",
            },
            Device {
                name: "MX Master".into(),
                address: "hid:mouse".into(),
                is_le: false,
                connected: true,
                battery: Some(15),
                status: "ok",
                kind: "Mouse",
            },
        ];
        crate::i18n::with_lang(true, || {
            app.pending_alerts.lock().unwrap().clear();
            app.last_low.lock().unwrap().clear();
            app.queue_low_alerts(&devices);
            assert_eq!(
                *app.pending_alerts.lock().unwrap(),
                vec!["耳机：10%".to_string(), "MX Master：15%".to_string()]
            );
        });
        crate::i18n::with_lang(false, || {
            app.pending_alerts.lock().unwrap().clear();
            app.last_low.lock().unwrap().clear();
            app.queue_low_alerts(&devices);
            assert_eq!(
                *app.pending_alerts.lock().unwrap(),
                vec!["耳机: 10%".to_string(), "MX Master: 15%".to_string()]
            );
        });
    }

    #[test]
    fn demo_xbox_name_is_localized_but_real_device_names_are_not() {
        use super::*;
        let app = App::with_settings(Settings::default());
        crate::i18n::with_lang(true, || {
            app.enable_demo_data();
            let names: Vec<String> = app.live_devices().into_iter().map(|d| d.name).collect();
            assert_eq!(names[3], "Xbox 手柄");
            assert_eq!(names[0], "Keychron K3 Pro");
        });
        crate::i18n::with_lang(false, || {
            app.enable_demo_data();
            let names: Vec<String> = app.live_devices().into_iter().map(|d| d.name).collect();
            assert_eq!(names[3], "Xbox Controller");
            assert_eq!(names[0], "Keychron K3 Pro");
            assert_eq!(names[1], "Logitech MX Master 3S");
            assert_eq!(names[2], "EDIFIER W820NB");
        });
    }
}
