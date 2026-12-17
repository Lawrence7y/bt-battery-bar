//! 重命名对话框：给单台设备设置自定义显示名（别名）。
//!
//! 项目没有 .rc 资源文件，窗口与控件全部在代码里创建；交互靠嵌套
//! `GetMessageW` 消息循环（与 `TrackPopupMenu` 同一模式），不用 DialogBox。
//!
//! 纯 UI 模块：不读写 settings，结果交回 `App::on_command` 处理。
#![allow(unsafe_op_in_unsafe_fn)]

// `unsafe_op_in_unsafe_fn`（edition 2024 默认 warn）在这里被有意整体关闭：
// 本模块的 `unsafe fn` 都是"整个函数体就是一层 raw Win32 调用"的薄封装，
// 逐个操作加 `unsafe {}` 不会带来任何额外保证，只会在每个函数里再套一层。
// 代价是**新增**的 unsafe 操作不会在 review 里高亮，因此新代码请优先写成
// 安全函数 + 内部最小 `unsafe {}`（`draw.rs` / `winsys.rs` 就是这种写法）。

use windows::Win32::Foundation::{BOOL, COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DEFAULT_GUI_FONT, DeleteObject, FillRect, GetDC, GetStockObject, HBRUSH, HDC,
    HGDIOBJ, ReleaseDC, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::EM_SETSEL;
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    BN_CLICKED, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CREATESTRUCTW, CreateWindowExW, DM_GETDEFID,
    DefWindowProcW, DestroyWindow, DispatchMessageW, ES_AUTOHSCROLL, GWLP_USERDATA, GetClientRect,
    GetMessageW, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, HICON, HMENU, IDC_ARROW,
    IDCANCEL, IDOK, IsDialogMessageW, IsWindow, LoadCursorW, MSG, MoveWindow, PostQuitMessage,
    RegisterClassExW, SPI_GETWORKAREA, SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowTextW, ShowWindow,
    SystemParametersInfoW, TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_COMMAND,
    WM_CREATE, WM_DESTROY, WM_ERASEBKGND, WM_NCCREATE, WM_QUIT, WM_SETFONT, WM_SIZE,
    WNDCLASS_STYLES, WNDCLASSEXW, WS_CAPTION, WS_CHILD, WS_EX_CLIENTEDGE, WS_EX_CONTROLPARENT,
    WS_OVERLAPPED, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};
use windows::core::{PCWSTR, w};

/// 自定义按钮 ID（IDOK=1 / IDCANCEL=2 之外）。
const ID_RESET: u32 = 1001;
/// IsDialogMessage 应答默认按钮时返回的 DC_HASDEFID 标志（HIWORD）。
const DC_HASDEFID: u32 = 3;

/// 96 DPI 设计值（与 Metrics::sc 同一整数换算 (v*dpi+48)/96）。
const CLIENT_W: i32 = 380;
const CLIENT_H: i32 = 112;
const PAD: i32 = 12;
const LABEL_H: i32 = 18;
const LABEL_GAP: i32 = 8;
const EDIT_H: i32 = 24;
const BTN_H: i32 = 26;
const BTN_W: i32 = 76;
const BTN_W_WIDE: i32 = 96; // 恢复默认
const BTN_PAD_X: i32 = 16; // 按钮文字左右内边距（各 8px）
const BTN_GAP: i32 = 8;

/// 对话框结果。
#[derive(Debug)]
pub enum RenameResult {
    /// 用户输入了新名字（已 trim、非空）。
    Set(String),
    /// 空输入或「恢复默认」：清除别名。
    Reset,
    /// 取消 / Esc / 关窗。
    Cancelled,
}

/// 对话框状态：经 GWLP_USERDATA 挂在窗口上，生命周期不超过 `prompt` 调用。
struct State {
    original: String,
    current: Option<String>,
    dpi: i32,
    label_hwnd: HWND,
    edit: HWND,
    ok_btn: HWND,
    cancel_btn: HWND,
    reset_btn: HWND,
    /// 三个按钮的实际像素宽度（按文案实测宽度在基准值上扩展）。
    btn_ok_w: i32,
    btn_cancel_w: i32,
    btn_reset_w: i32,
    result: RenameResult,
}

impl State {
    fn sc(&self, v: i32) -> i32 {
        (v * self.dpi + 48) / 96
    }
}

/// 对话框可见文案（跟随系统 UI 语言）。
fn title_text() -> PCWSTR {
    crate::tw!("重命名设备", "Rename Device")
}

fn ok_text() -> PCWSTR {
    crate::tw!("确定", "OK")
}

fn cancel_text() -> PCWSTR {
    crate::tw!("取消", "Cancel")
}

fn reset_text() -> PCWSTR {
    crate::tw!("恢复默认", "Reset")
}

/// 标签前缀：中文用全角冒号，英文用 `Original: `。
fn label_prefix() -> &'static str {
    crate::i18n::tr("原名：", "Original: ")
}

/// `PCWSTR` 转 `String`（仅测量/测试用）。
///
/// SAFETY: 调用方只传 `title_text` 等 `tw!` 返回的静态 NUL 结尾字面量。
fn pcwstr_string(p: PCWSTR) -> String {
    unsafe { p.to_string().unwrap_or_default() }
}

/// 标签文案：`前缀 + 原名`；超过控件宽度时按实测像素截断并追加 `…`，
/// 中英文都不会被 STATIC 控件裁掉尾部。
fn label_text(original: &str, max_px: i32, measure: &mut impl FnMut(&str) -> i32) -> String {
    let prefix = label_prefix();
    let full = format!("{prefix}{original}");
    if measure(&full) <= max_px {
        return full;
    }
    let chars: Vec<char> = original.chars().collect();
    let candidate = |k: usize| format!("{prefix}{}…", chars[..k].iter().collect::<String>());
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        if measure(&candidate(mid)) <= max_px {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let out = candidate(lo);
    if measure(&out) <= max_px {
        return out;
    }
    // 极端窄窗口：连「前缀 + …」都放不下时只留省略号（再放不下就空串）。
    if measure("…") <= max_px {
        "…".to_string()
    } else {
        String::new()
    }
}

/// 按钮宽度：基准设计宽度与「实测文字宽 + 内边距」取大者（英文文案不被裁剪）。
fn fit_button_width(base_px: i32, text_px: i32, pad_px: i32) -> i32 {
    base_px.max(text_px.saturating_add(pad_px))
}

/// 三个按钮的像素宽度（OK、Cancel、Reset）。
fn button_widths(
    base_ok: i32,
    base_wide: i32,
    pad_x: i32,
    measure: &mut impl FnMut(&str) -> i32,
) -> (i32, i32, i32) {
    let ok = fit_button_width(base_ok, measure(&pcwstr_string(ok_text())), pad_x);
    let cancel = fit_button_width(base_ok, measure(&pcwstr_string(cancel_text())), pad_x);
    let reset = fit_button_width(base_wide, measure(&pcwstr_string(reset_text())), pad_x);
    (ok, cancel, reset)
}

unsafe fn state_of(hwnd: HWND) -> *mut State {
    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State
}

fn window_text(hwnd: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(hwnd);
        let mut buf = vec![0u16; n.max(0) as usize + 1];
        let got = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..got.max(0) as usize])
    }
}

fn set_font(child: HWND, font: HGDIOBJ) {
    unsafe {
        let _ = SendMessageW(child, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    }
}

/// 创建五个子控件并预填、禁用状态、排版一次。任一子控件创建失败返回 false。
unsafe fn create_children(hwnd: HWND, st: &mut State) -> bool {
    let font = GetStockObject(DEFAULT_GUI_FONT);
    let hinst = HINSTANCE(GetModuleHandleW(PCWSTR::null()).unwrap().0);

    // 先用对话框实际字体实测文字宽度：标签超出客户区就截断并加省略号，
    // 按钮文案（英文更长）比基准宽时按实测宽度扩展，均不被裁剪。
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let cw = if rc.right > rc.left {
        rc.right - rc.left
    } else {
        st.sc(CLIENT_W)
    };
    let inner_w = (cw - st.sc(PAD) * 2).max(0);
    let (label, ok_w, cancel_w, reset_w) = {
        let dc = GetDC(HWND::default());
        let old_font = SelectObject(dc, font);
        let mut measure = |s: &str| crate::draw::text_size(dc, s).0;
        let label = label_text(&st.original, inner_w, &mut measure);
        let (ok_w, cancel_w, reset_w) = button_widths(
            st.sc(BTN_W),
            st.sc(BTN_W_WIDE),
            st.sc(BTN_PAD_X),
            &mut measure,
        );
        let _ = SelectObject(dc, old_font);
        let _ = ReleaseDC(HWND::default(), dc);
        (label, ok_w, cancel_w, reset_w)
    };
    st.btn_ok_w = ok_w;
    st.btn_cancel_w = cancel_w;
    st.btn_reset_w = reset_w;
    let label: Vec<u16> = label.encode_utf16().chain(std::iter::once(0)).collect();

    st.label_hwnd = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("STATIC"),
        PCWSTR(label.as_ptr()),
        WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0),
        0,
        0,
        0,
        0,
        hwnd,
        HMENU::default(),
        hinst,
        None,
    )
    .unwrap_or_default();

    st.edit = CreateWindowExW(
        WS_EX_CLIENTEDGE,
        w!("EDIT"),
        PCWSTR::null(),
        WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | ES_AUTOHSCROLL as u32),
        0,
        0,
        0,
        0,
        hwnd,
        HMENU::default(),
        hinst,
        None,
    )
    .unwrap_or_default();

    st.ok_btn = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("BUTTON"),
        ok_text(),
        WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32),
        0,
        0,
        0,
        0,
        hwnd,
        HMENU(IDOK.0 as usize as _),
        hinst,
        None,
    )
    .unwrap_or_default();

    st.cancel_btn = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("BUTTON"),
        cancel_text(),
        WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | BS_PUSHBUTTON as u32),
        0,
        0,
        0,
        0,
        hwnd,
        HMENU(IDCANCEL.0 as usize as _),
        hinst,
        None,
    )
    .unwrap_or_default();

    st.reset_btn = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("BUTTON"),
        reset_text(),
        WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | WS_TABSTOP.0 | BS_PUSHBUTTON as u32),
        0,
        0,
        0,
        0,
        hwnd,
        HMENU(ID_RESET as usize as _),
        hinst,
        None,
    )
    .unwrap_or_default();

    if st.label_hwnd.0.is_null()
        || st.edit.0.is_null()
        || st.ok_btn.0.is_null()
        || st.cancel_btn.0.is_null()
        || st.reset_btn.0.is_null()
    {
        return false;
    }

    for child in [
        st.label_hwnd,
        st.edit,
        st.ok_btn,
        st.cancel_btn,
        st.reset_btn,
    ] {
        if !child.0.is_null() {
            set_font(child, font);
        }
    }

    // 预填：有别名填别名，否则填原名；「恢复默认」仅在已有别名时可用。
    let prefill = st.current.clone().unwrap_or_else(|| st.original.clone());
    let pf: Vec<u16> = prefill.encode_utf16().chain(std::iter::once(0)).collect();
    let _ = SetWindowTextW(st.edit, PCWSTR(pf.as_ptr()));
    if st.current.is_none() {
        let _ = EnableWindow(st.reset_btn, BOOL(0));
    }

    layout_children(hwnd);
    true
}

/// 按当前客户区尺寸与 DPI 排布子控件（WM_CREATE / WM_SIZE 调用）。
unsafe fn layout_children(hwnd: HWND) {
    let st = state_of(hwnd);
    if st.is_null() {
        return;
    }
    let st = &*st;
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let cw = rc.right - rc.left;
    let ch = rc.bottom - rc.top;
    if cw <= 0 || ch <= 0 {
        return;
    }
    let s = |v: i32| st.sc(v);
    let inner_w = (cw - s(PAD) * 2).max(0);
    let _ = MoveWindow(st.label_hwnd, s(PAD), s(PAD), inner_w, s(LABEL_H), BOOL(1));
    let _ = MoveWindow(
        st.edit,
        s(PAD),
        s(PAD + LABEL_H + LABEL_GAP),
        inner_w,
        s(EDIT_H),
        BOOL(1),
    );
    let by = ch - s(PAD) - s(BTN_H);
    let _ = MoveWindow(st.reset_btn, s(PAD), by, st.btn_reset_w, s(BTN_H), BOOL(1));
    let cx = cw - s(PAD) - st.btn_cancel_w;
    let _ = MoveWindow(st.cancel_btn, cx, by, st.btn_cancel_w, s(BTN_H), BOOL(1));
    let ox = cx - s(BTN_GAP) - st.btn_ok_w;
    let _ = MoveWindow(st.ok_btn, ox, by, st.btn_ok_w, s(BTN_H), BOOL(1));
}

unsafe extern "system" fn dlg_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let cs = &*(lparam.0 as *const CREATESTRUCTW);
            let _ = SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            // 继续创建（DefWindowProc 对 WM_NCCREATE 返回 TRUE）。
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CREATE => {
            let st = state_of(hwnd);
            if st.is_null() {
                return LRESULT(-1); // 中止窗口创建
            }
            if !create_children(hwnd, &mut *st) {
                // 子控件创建失败：中止窗口创建，prompt 返回 Cancelled。
                return LRESULT(-1);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => {
            // 系统画刷为空（hbrBackground = NULL），自己填浅灰底。
            let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let br = CreateSolidBrush(COLORREF(0x00F2_F2F2));
            let _ = FillRect(hdc, &rc, br);
            let _ = DeleteObject(HGDIOBJ(br.0));
            LRESULT(1) // 已擦除，别让 DefWindowProc 再擦
        }
        WM_SIZE => {
            layout_children(hwnd);
            LRESULT(0)
        }
        WM_COMMAND => {
            let code = ((wparam.0 as u32) >> 16) & 0xFFFF;
            let id = (wparam.0 as u32) & 0xFFFF;
            if code == BN_CLICKED {
                let st = state_of(hwnd);
                if !st.is_null() {
                    match id {
                        x if x == IDOK.0 as u32 => {
                            let text = window_text((*st).edit);
                            (*st).result = if text.trim().is_empty() {
                                RenameResult::Reset // 空输入 = 恢复默认
                            } else {
                                RenameResult::Set(text.trim().to_string())
                            };
                            let _ = DestroyWindow(hwnd);
                        }
                        x if x == IDCANCEL.0 as u32 => {
                            (*st).result = RenameResult::Cancelled;
                            let _ = DestroyWindow(hwnd);
                        }
                        ID_RESET => {
                            (*st).result = RenameResult::Reset;
                            let _ = DestroyWindow(hwnd);
                        }
                        _ => {}
                    }
                }
            }
            LRESULT(0)
        }
        // IsDialogMessage 问默认按钮：应答 LOWORD=IDOK, HIWORD=DC_HASDEFID。
        // winuser.h: DM_GETDEFID = WM_USER+0 = 0x0400（与 windows-rs 元数据一致）。
        // 0x0402 在 winuser.h 里是 DM_REPOSITION、本窗口不会收到；作为历史定义
        // 差异防御性地一并应答（无副作用），确保 Enter 在任一定义下触发「确定」。
        m if m == DM_GETDEFID || m == 0x0402 => {
            LRESULT(((DC_HASDEFID << 16) | IDOK.0 as u32) as isize)
        }
        WM_CLOSE => {
            // 关窗 = 取消（result 保持 Cancelled 初值）。
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 弹出重命名对话框并阻塞到关闭。`parent` 为拥有者窗口（条取
/// `GetAncestor(GA_ROOT)`），`dpi` 决定缩放（≤0 视为 96）。
pub fn prompt(parent: HWND, dpi: i32, original: &str, current: Option<&str>) -> RenameResult {
    let dpi = if dpi <= 0 { 96 } else { dpi };
    unsafe {
        let hinst = HINSTANCE(GetModuleHandleW(PCWSTR::null()).unwrap().0);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: WNDCLASS_STYLES(0),
            lpfnWndProc: Some(dlg_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: HICON::default(),
            hCursor: LoadCursorW(HINSTANCE::default(), IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: w!("BtBatteryBarRename"),
            hIconSm: HICON::default(),
        };
        let _ = RegisterClassExW(&wc); // 重复注册（ERROR_CLASS_ALREADY_EXISTS）忽略

        let mut state = State {
            original: original.to_string(),
            current: current.map(|s| s.to_string()),
            dpi,
            label_hwnd: HWND::default(),
            edit: HWND::default(),
            ok_btn: HWND::default(),
            cancel_btn: HWND::default(),
            reset_btn: HWND::default(),
            btn_ok_w: BTN_W,
            btn_cancel_w: BTN_W,
            btn_reset_w: BTN_W_WIDE,
            result: RenameResult::Cancelled,
        };

        let style = WINDOW_STYLE(WS_OVERLAPPED.0 | WS_CAPTION.0 | WS_SYSMENU.0);
        let ex = WINDOW_EX_STYLE(WS_EX_CONTROLPARENT.0);
        // 期望客户区 → 换算外框尺寸。
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: (CLIENT_W * dpi + 48) / 96,
            bottom: (CLIENT_H * dpi + 48) / 96,
        };
        let _ = AdjustWindowRectExForDpi(&mut rc, style, BOOL(0), ex, dpi as u32);
        let win_w = rc.right - rc.left;
        let win_h = rc.bottom - rc.top;

        // 屏幕工作区水平居中、垂直偏上三分之一。
        let mut wa = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut wa as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let x = wa.left + ((wa.right - wa.left) - win_w) / 2;
        let y = wa.top + ((wa.bottom - wa.top) - win_h) / 3;

        let state_ptr: *mut State = &mut state;
        let hwnd = match CreateWindowExW(
            ex,
            w!("BtBatteryBarRename"),
            title_text(),
            style,
            x,
            y,
            win_w,
            win_h,
            parent,
            HMENU::default(),
            hinst,
            Some(state_ptr as *const core::ffi::c_void),
        ) {
            Ok(h) => h,
            Err(_) => return RenameResult::Cancelled,
        };

        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus((*state_ptr).edit);
        // 全文选中：直接键入即可覆盖。
        let _ = SendMessageW((*state_ptr).edit, EM_SETSEL, WPARAM(0), LPARAM(-1));

        let mut msg = MSG::default();
        loop {
            let r = GetMessageW(&mut msg, HWND::default(), 0, 0).0;
            if r <= 0 {
                // WM_QUIT 被本循环消费掉了：转发回外层消息循环。
                if r == 0 && msg.message == WM_QUIT {
                    PostQuitMessage(msg.wParam.0 as i32);
                }
                break;
            }
            if !IsDialogMessageW(hwnd, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if !IsWindow(hwnd).as_bool() {
                break;
            }
        }
        if IsWindow(hwnd).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
        // 窗口已销毁：GWLP_USERDATA 链上无人再用 state_ptr，直接读绑定返回。
        state.result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 与字体无关的近似测量：CJK 按 12px、其余按 7px（保证测试可在任意机器跑）。
    fn mock_measure(s: &str) -> i32 {
        s.chars()
            .map(|c| if (c as u32) >= 0x2E80 { 12 } else { 7 })
            .sum()
    }

    fn fit_label(original: &str, max_px: i32) -> String {
        let mut m = |s: &str| mock_measure(s);
        label_text(original, max_px, &mut m)
    }

    #[test]
    fn dialog_visible_texts_follow_language() {
        crate::i18n::with_lang(true, || {
            assert_eq!(pcwstr_string(title_text()), "重命名设备");
            assert_eq!(pcwstr_string(ok_text()), "确定");
            assert_eq!(pcwstr_string(cancel_text()), "取消");
            assert_eq!(pcwstr_string(reset_text()), "恢复默认");
            assert_eq!(label_prefix(), "原名：");
        });
        crate::i18n::with_lang(false, || {
            assert_eq!(pcwstr_string(title_text()), "Rename Device");
            assert_eq!(pcwstr_string(ok_text()), "OK");
            assert_eq!(pcwstr_string(cancel_text()), "Cancel");
            assert_eq!(pcwstr_string(reset_text()), "Reset");
            assert_eq!(label_prefix(), "Original: ");
        });
    }

    #[test]
    fn short_original_name_is_shown_untruncated_in_both_languages() {
        crate::i18n::with_lang(true, || {
            assert_eq!(fit_label("前行者 X87", 356), "原名：前行者 X87");
        });
        crate::i18n::with_lang(false, || {
            assert_eq!(fit_label("Keychron K3", 356), "Original: Keychron K3");
        });
    }

    #[test]
    fn long_name_is_ellipsized_to_fit_within_label_width_in_both_languages() {
        for zh in [true, false] {
            crate::i18n::with_lang(zh, || {
                let max = 356;
                for long in ["A".repeat(200), "前行者".repeat(80)] {
                    let got = fit_label(&long, max);
                    let width = mock_measure(&got);
                    assert!(width <= max, "zh={zh} width={width} text={got}");
                    assert!(got.starts_with(label_prefix()));
                    assert!(got.ends_with('…'), "超宽标签必须以省略号结尾: {got}");
                    let kept = got
                        .strip_prefix(label_prefix())
                        .unwrap()
                        .strip_suffix('…')
                        .unwrap();
                    assert!(!kept.is_empty());
                    assert!(long.starts_with(kept), "只截尾部，保留原名开头的字符");
                }
            });
        }
    }

    #[test]
    fn label_degrades_to_ellipsis_when_nothing_else_fits() {
        crate::i18n::with_lang(false, || {
            // 「Original: …」已超宽，但单独的省略号还放得下。
            assert_eq!(fit_label("abc", 14), "…");
            // 连省略号都放不下：不返回超宽文本。
            assert_eq!(fit_label("abc", 0), "");
        });
    }

    #[test]
    fn button_widths_fit_text_plus_padding_in_both_languages() {
        for zh in [true, false] {
            crate::i18n::with_lang(zh, || {
                for dpi in [96, 144, 192] {
                    let sc = |v: i32| (v * dpi + 48) / 96;
                    let mut m = |s: &str| mock_measure(s);
                    let (ok, cancel, reset) =
                        button_widths(sc(BTN_W), sc(BTN_W_WIDE), sc(BTN_PAD_X), &mut m);
                    // 中文布局保持原设计宽度，不因改造变窄。
                    assert!(ok >= sc(BTN_W));
                    assert!(cancel >= sc(BTN_W));
                    assert!(reset >= sc(BTN_W_WIDE));
                    // 英文/中文文案 + 左右内边距都完整落在按钮内（不裁剪）。
                    assert!(ok >= mock_measure(&pcwstr_string(ok_text())) + sc(BTN_PAD_X));
                    assert!(cancel >= mock_measure(&pcwstr_string(cancel_text())) + sc(BTN_PAD_X));
                    assert!(reset >= mock_measure(&pcwstr_string(reset_text())) + sc(BTN_PAD_X));
                }
            });
        }
    }

    #[test]
    fn button_widths_expand_for_wide_labels() {
        let mut wide = |_: &str| 300;
        assert_eq!(
            button_widths(BTN_W, BTN_W_WIDE, BTN_PAD_X, &mut wide),
            (316, 316, 316)
        );
    }
}
