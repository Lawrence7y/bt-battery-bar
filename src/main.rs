//! bt-battery-bar — 轻量 Windows 任务栏内嵌蓝牙/2.4G 设备电量条（Rust / Win32 / WinRT）。
//!
//! Usage:
//!   bt-battery-bar                        启动（任务栏内嵌条 + 托盘）
//!   bt-battery-bar probe                  枚举一次蓝牙设备并打印 JSON（调试）
//!   bt-battery-bar hidprobe               枚举 HID(2.4G 接收器) 并尝试读电量（调试）
//!   bt-battery-bar hidspy                 对 2.4G 厂商接口做读写探测（调试）
//!   bt-battery-bar hidlisten [秒]         持续监听 2.4G 厂商报告（调试）
//!   bt-battery-bar battprops              检查 Windows 是否暴露设备电量属性（调试）

// GUI 子系统：正常启动（无参数）不创建/不显示控制台窗口。
// 调试子命令从终端调用时由 main() 里的 attach_parent_console 重新附着控制台输出。
#![windows_subsystem = "windows"]

mod app;
mod btreader;
mod dblog;
mod draw;
mod hid;
mod hidpp;
mod hidwatch;
mod i18n;
mod icon;
mod model;
mod rename;
mod settings;
mod theme;
mod winsys;

fn main() {
    // 启动时按系统当前用户 UI 语言选定中文/英文（进程内沿用）。
    i18n::init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    attach_parent_console(&args);

    // 调试子命令先于单实例检查：它们是只读诊断，必须在应用已在运行时也能用。
    // （旧顺序把互斥体检查放在最前面，导致应用在跑时 `probe` / `hidprobe` / … 静默退出，
    //  既不输出也不报错，看起来像"命令没反应"。）
    if args
        .iter()
        .any(|a| a == "probe" || a == "--probe" || a == "-p")
    {
        let devs = btreader::enumerate();
        println!("{}", serde_json::to_string_pretty(&devs).unwrap());
        return;
    }

    if args.iter().any(|a| a == "battprops" || a == "--battprops") {
        dump_battery_props();
        return;
    }

    if args.iter().any(|a| a == "hidlisten" || a == "--hidlisten") {
        let secs = args
            .iter()
            .find_map(|a| a.parse::<u64>().ok())
            .unwrap_or(40);
        hidwatch::listen(secs);
        return;
    }

    if args.iter().any(|a| a == "hidscan" || a == "--hidscan") {
        hid::scan();
        return;
    }

    if args.iter().any(|a| a == "scan2" || a == "--scan2") {
        hid::scan2();
        return;
    }

    if args.iter().any(|a| a == "feat" || a == "--feat") {
        hid::feat_probe();
        return;
    }

    if args.iter().any(|a| a == "hidspy" || a == "--hidspy") {
        hid::spy();
        return;
    }

    if args.iter().any(|a| a == "via" || a == "--via") {
        hid::via_probe();
        return;
    }

    if args.iter().any(|a| a == "hidprobe" || a == "--hidprobe") {
        let (devs, fails) = hid::enumerate();
        println!("=== HID collections ===");
        for d in &devs {
            println!(
                "{:04X}:{:04X} uP={:04X} u={:04X} in={} out={} feat={} acc={} prod=|{}| mfg=|{}| battery={:?} link={} bytes=[{}] dbg=[{}] path={}",
                d.vid,
                d.pid,
                d.usage_page,
                d.usage,
                d.input_len,
                d.output_len,
                d.feature_len,
                d.access,
                d.product,
                d.manufacturer,
                d.battery,
                d.link_up,
                d.feature_hex,
                d.debug,
                d.path
            );
        }
        println!("=== UI devices ===");
        for d in hid::enumerate_devices() {
            println!(
                "{} connected={} battery={:?} status={} kind={} addr={}",
                d.name, d.connected, d.battery, d.status, d.kind, d.address
            );
        }
        let hid_fails: Vec<&String> = fails
            .iter()
            .filter(|f| {
                let p = f.to_lowercase();
                p.contains("vid_373b") || p.contains("vid_046d")
            })
            .collect();
        if !hid_fails.is_empty() {
            println!("--- 373B/046D 相关接口（被拒/无法打开） ---");
            for f2 in hid_fails {
                println!("  {f2}");
            }
        } else if !fails.is_empty() {
            println!(
                "--- 其他接口无法打开（系统独占，可忽略）: {} 个 ---",
                fails.len()
            );
        }
        return;
    }

    // ---- GUI 启动路径：单实例保护 ----
    // 重复启动（开机自启 + 手动双击）直接退出，但必须给出**可见**反馈：
    // 这里原来是 println!，而 GUI 子系统下没有控制台，等于静默退出 ——
    // 用户双击第二次会以为程序没启动。
    if single_instance_taken() {
        activate_running_instance();
        return;
    }

    let app = app::App::new();
    if args.iter().any(|a| a == "demo" || a == "--demo") {
        app.enable_demo_data();
    }
    let _ = app::APP.set(app.clone());
    let code = app.run();
    std::process::exit(code);
}

/// 已经有了一个实例在跑：让它的菜单弹出来，比"什么也不发生"好得多。
///
/// 找的是隐藏的 helper 窗口（类名与条相同，但它是顶层 WS_POPUP）：
/// 条嵌入任务栏后变成 WS_CHILD，FindWindowW 找不到子窗口。
/// 万一找不到（旧版本没有这个类，或窗口正在重建），退回一个 MessageBox。
fn activate_running_instance() {
    unsafe {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            FindWindowW, MB_ICONINFORMATION, MB_OK, MessageBoxW, PostMessageW,
            RegisterWindowMessageW,
        };
        use windows::core::{PCWSTR, w};

        let msg = RegisterWindowMessageW(w!("BtBatteryBarActivate"));
        let helper = FindWindowW(w!("BtBatteryBarStrip"), PCWSTR::null()).unwrap_or_default();
        if msg != 0
            && !helper.0.is_null()
            && PostMessageW(helper, msg, WPARAM(0), LPARAM(0)).is_ok()
        {
            return;
        }
        MessageBoxW(
            None,
            crate::tw!(
                "BtBatteryBar 已经在运行。\n\n电量条应该在任务栏右下角（托盘左侧）；\n如果看不到，检查托盘图标是否被折叠，\n或右键电量条打开菜单。",
                "BtBatteryBar is already running.\n\nThe battery strip should be at the bottom-right of the taskbar\n(left of the tray area). If you don't see it, check whether the\ntray icon is collapsed, or right-click the strip to open its menu."
            ),
            w!("BtBatteryBar"),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

/// true = 已有实例在运行（互斥体已存在）。
/// 内核互斥体句柄**故意不关闭**：进程存活期间对象一直存在，进程退出时由系统回收；
/// windows-core 0.58 的 `HANDLE` 没有 Drop，因此这里丢弃返回值不会释放互斥体。
fn single_instance_taken() -> bool {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::core::PCWSTR;

    let name: Vec<u16> = "BtBatteryBarSingleInstance\0".encode_utf16().collect();
    // `GetLastError()` 只在刚返回的调用之后有效，必须先读再碰任何其它 Win32 函数。
    // 旧写法把它和 `.is_ok()` 写在同一个 `&&` 表达式里：语义上能工作（windows-rs
    // 的 Result 转换不碰 last-error），但一旦哪天包一层日志/断言就会静默失效。
    let (ok, last_error) = unsafe {
        let r = CreateMutexW(None, false, PCWSTR(name.as_ptr()));
        let last = GetLastError();
        (r.is_ok(), last)
    };
    ok && last_error == ERROR_ALREADY_EXISTS
}

fn dump_battery_props() {
    println!("=== Bluetooth GATT ===");
    let bt = btreader::enumerate();
    println!("{}", serde_json::to_string_pretty(&bt).unwrap());
    println!("=== HID / 2.4G ===");
    let hid = hid::enumerate_devices();
    println!("{}", serde_json::to_string_pretty(&hid).unwrap());
}

/// GUI 子系统进程默认没有控制台；带参数（调试子命令）从终端启动时
/// 重新附着父进程控制台，使 println!/JSON 输出可见。正常无参启动不附着。
fn attach_parent_console(args: &[String]) {
    if args.is_empty() {
        return;
    }
    unsafe {
        use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}
