//! Bluetooth device battery reader: enumerates paired devices and reads the
//! GATT "Battery Service" (0x180F / Battery Level 0x2A19) via the Windows
//! Runtime. Classic headsets (A2DP/HFP) get their percentage from the
//! Hands-Free PnP property Windows already fills.
//!
//! Performance design:
//!   - every WinRT async op is awaited with a hard timeout (a hung BT stack
//!     can no longer freeze the poll thread forever)
//!   - service/characteristic discovery uses the system cache; only the
//!     battery *value* is read uncached (3 radio round-trips -> 1)
//!   - connected devices are scanned in parallel worker threads
//!   - devices whose battery characteristic supports Notify are subscribed
//!     once; pushed values land in NOTIFY_CACHE and repaint instantly
//!   - a DeviceWatcher fires refreshes on connect/disconnect so the strip
//!     reacts within ~1s of a device appearing instead of at the next poll

use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCharacteristic, GattCharacteristicProperties, GattCharacteristicUuids,
    GattCommunicationStatus, GattServiceUuids, GattSession, GattValueChangedEventArgs,
};
use windows::Devices::Bluetooth::{
    BluetoothCacheMode, BluetoothConnectionStatus, BluetoothDevice, BluetoothLEDevice,
};
use windows::Devices::Enumeration::{DeviceInformation, DeviceInformationUpdate, DeviceWatcher};
use windows::Foundation::{IAsyncOperation, TypedEventHandler};
use windows::Storage::Streams::DataReader;
use windows::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_ALLCLASSES, DIGCF_PRESENT, SETUP_DI_GET_CLASS_DEVS_FLAGS, SP_DEVINFO_DATA,
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
    SetupDiGetDeviceInstanceIdW, SetupDiGetDevicePropertyW,
};
use windows::Win32::Devices::Properties::{DEVPROP_TYPE_BYTE, DEVPROPKEY, DEVPROPTYPE};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::{GUID, w};

use crate::model::Device;

/// Undocumented PnP key Windows uses for HFP headset battery (byte 0..=100).
const HFP_BATTERY_KEY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104EA319_6EE2_4701_BD47_8DDBF425BBE5),
    pid: 2,
};

/// Hard ceiling for one WinRT async operation. Normal ops finish in <100ms;
/// this only matters when the BT stack wedges, and it must stay well below
/// the poll interval so one bad device cannot stall a whole scan.
const OP_TIMEOUT: Duration = Duration::from_secs(5);
/// Parallel worker threads used for the per-device GATT reads.
const SCAN_WORKERS: usize = 3;
/// How long a Notify-pushed battery value stays trusted without re-read.
const NOTIFY_TTL: Duration = Duration::from_secs(30 * 60);

/// Battery percentages pushed by devices via GATT notifications.
static NOTIFY_CACHE: LazyLock<Mutex<HashMap<String, (u8, Instant)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Everything that must outlive a subscription for its events to keep firing.
struct NotifySub {
    /// Generation of this subscription; events from a torn-down one are ignored.
    id: u64,
    dev: BluetoothLEDevice,
    char: GattCharacteristic,
    session: Option<GattSession>,
    token: windows::Foundation::EventRegistrationToken,
}
static NOTIFY_SUBS: LazyLock<Mutex<HashMap<String, NotifySub>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_SUB_ID: AtomicU64 = AtomicU64::new(1);

/// DeviceWatchers that turn connect/disconnect into an instant refresh kick.
static WATCHERS: LazyLock<Mutex<Vec<DeviceWatcher>>> = LazyLock::new(|| Mutex::new(Vec::new()));
static LAST_KICK: LazyLock<Mutex<Instant>> = LazyLock::new(|| {
    let now = Instant::now();
    // checked_sub: a machine that booted < 60s ago (or Rust 1.88's
    // Instant) panics on `Instant - Duration` when it underflows.
    Mutex::new(now.checked_sub(Duration::from_secs(60)).unwrap_or(now))
});

/// Await a WinRT async operation with a deadline. Returns true when the op
/// completed (then '.get()' returns immediately); false on error/cancel/
/// timeout (the op is cancelled so it stops consuming radio time).
fn op_wait<T: windows::core::RuntimeType>(op: &IAsyncOperation<T>, timeout: Duration) -> bool {
    use windows::Foundation::AsyncStatus;
    let start = Instant::now();
    loop {
        match op.Status() {
            Ok(AsyncStatus::Completed) => return true,
            Ok(AsyncStatus::Started) => {}
            Ok(_) => return false, // Canceled / Error
            Err(_) => return false,
        }
        if start.elapsed() >= timeout {
            let _ = op.Cancel();
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Run an async WinRT call and unwrap it, or None on any failure/timeout.
fn op_result<T: windows::core::RuntimeType>(
    op: windows::core::Result<IAsyncOperation<T>>,
) -> Option<T> {
    let op = op.ok()?;
    if op_wait(&op, OP_TIMEOUT) {
        op.get().ok()
    } else {
        None
    }
}

pub fn enumerate() -> Vec<Device> {
    // ---- collect the paired-device lists (fast, cached by the system) ----
    // 走 op_result：这些 WinRT 异步调用同样必须有硬超时，否则蓝牙栈卡死时
    // 整个轮询线程会永久阻塞在 .get() 上（与模块头声明的设计相矛盾）。
    let mut le_infos = Vec::new();
    if let Ok(selector) = BluetoothLEDevice::GetDeviceSelectorFromPairingState(true)
        && let Some(collection) = op_result(DeviceInformation::FindAllAsyncAqsFilter(&selector))
    {
        let size = collection.Size().unwrap_or(0);
        for i in 0..size {
            if let Ok(info) = collection.GetAt(i) {
                le_infos.push(info);
            }
        }
    }
    let mut classic_infos = Vec::new();
    if let Ok(selector) = BluetoothDevice::GetDeviceSelectorFromPairingState(true)
        && let Some(collection) = op_result(DeviceInformation::FindAllAsyncAqsFilter(&selector))
    {
        let size = collection.Size().unwrap_or(0);
        for i in 0..size {
            if let Ok(info) = collection.GetAt(i) {
                classic_infos.push(info);
            }
        }
    }

    // ---- scan LE devices on parallel workers (GATT reads dominate); a
    // connected worker also validates/establishes the Notify subscription,
    // with one worker claiming each address so duplicate items cannot race ----
    let sub_claimed: Mutex<HashSet<String>> = Mutex::new(HashSet::new());
    let chunks: Vec<Vec<DeviceInformation>> = split_for_workers(&le_infos, SCAN_WORKERS);
    let le_rows: Vec<Device> = std::thread::scope(|scope| {
        let handles: Vec<_> = chunks
            .into_iter()
            .map(|chunk| {
                let claimed = &sub_claimed;
                scope.spawn(move || {
                    // MTA so WinRT calls are legal from this worker thread.
                    unsafe {
                        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                    }
                    let mut local = Vec::new();
                    for info in &chunk {
                        if let Some(d) = visit_le(info, claimed) {
                            local.push(d);
                        }
                    }
                    local
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    });

    // ---- tear down Notify state for LE addresses that are offline or gone:
    // old pushes must not leak onto an online Classic row of the same MAC, and
    // a later reconnect must be able to subscribe again ----
    let live_le: HashSet<String> = le_rows
        .iter()
        .filter(|d| d.connected)
        .map(|d| d.address.clone())
        .collect();
    prune_notify_state(&live_le);

    // ---- classic devices: cheap (no GATT), do them inline ----
    let mut classic_rows = Vec::new();
    for info in &classic_infos {
        if let Some(d) = visit_classic(info) {
            classic_rows.push(d);
        }
    }

    // Snapshot the cache so no lock is held while PnP/HFP is queried.
    let cache = NOTIFY_CACHE.lock().map(|c| c.clone()).unwrap_or_default();
    let hfp = hfp_battery_map();
    let mut out = assemble_device_rows(le_rows, classic_rows, &cache, &hfp, Instant::now());

    out.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

/// Pure row pipeline: overlay fresh Notify pushes on connected LE rows, merge
/// LE + Classic rows of the same MAC into one row, then apply the HFP
/// fallback only where no valid battery value exists.
fn assemble_device_rows(
    mut le_rows: Vec<Device>,
    classic_rows: Vec<Device>,
    cache: &HashMap<String, (u8, Instant)>,
    hfp: &HashMap<String, u8>,
    now: Instant,
) -> Vec<Device> {
    apply_notify_cache(&mut le_rows, cache, now);
    let mut all = le_rows;
    all.extend(classic_rows);
    let mut out = merge_by_mac(all);
    apply_hfp_fallback(&mut out, hfp);
    out
}

fn split_for_workers<T: Clone>(items: &[T], workers: usize) -> Vec<Vec<T>> {
    if items.is_empty() {
        return Vec::new();
    }
    let n = workers.max(1).min(items.len());
    let mut chunks: Vec<Vec<T>> = (0..n).map(|_| Vec::new()).collect();
    for (i, item) in items.iter().enumerate() {
        chunks[i % n].push(item.clone());
    }
    chunks
}

/// One worker per scan owns the subscription work for a given address.
fn claim_addr(claimed: &Mutex<HashSet<String>>, addr: &str) -> bool {
    claimed.lock().unwrap().insert(addr.to_string())
}

fn visit_le(info: &DeviceInformation, sub_claimed: &Mutex<HashSet<String>>) -> Option<Device> {
    let id = info.Id().ok()?;
    let dev = op_result(BluetoothLEDevice::FromIdAsync(&id))?;

    let addr = format_addr(dev.BluetoothAddress().ok()?);
    let name = pick_name(info.Name(), dev.Name());
    let connected = dev.ConnectionStatus().ok()? == BluetoothConnectionStatus::Connected;

    if connected && claim_addr(sub_claimed, &addr) {
        // Validate/replace the subscription before merge applies any cached
        // push: a dead subscription invalidates its cache entry first.
        ensure_notify_sub(&addr, &dev);
    }

    let (battery, status) = if connected {
        match read_battery(&dev) {
            Some(b) => (Some(b), "ok"),
            None => (None, "no-battery"),
        }
    } else {
        (None, "offline")
    };
    let kind = classify_kind(&name);

    Some(Device {
        name,
        address: addr,
        is_le: true,
        connected,
        battery,
        status,
        kind,
    })
}

fn notify_fresh(at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(at) < NOTIFY_TTL
}

fn fresh_cached_value(
    cache: &HashMap<String, (u8, Instant)>,
    addr: &str,
    now: Instant,
) -> Option<u8> {
    let (pct, at) = cache.get(addr)?;
    notify_fresh(*at, now).then_some(*pct)
}

/// Overlay Notify-pushed values on connected LE rows that have no GATT value.
/// Classic and offline rows never take a cached LE push, and an existing
/// value (including a valid 0%) is kept.
fn apply_notify_cache(devs: &mut [Device], cache: &HashMap<String, (u8, Instant)>, now: Instant) {
    for d in devs {
        if !d.is_le || !d.connected || d.battery.is_some() {
            continue;
        }
        if let Some(pct) = fresh_cached_value(cache, &d.address, now) {
            d.battery = Some(pct);
            d.status = "ok";
        }
    }
}

fn row_rank(d: &Device) -> (u8, u8, u8) {
    (
        u8::from(d.connected),
        u8::from(d.battery.is_some()),
        u8::from(d.is_le),
    )
}

/// Collapse LE + Classic rows sharing one Bluetooth MAC into a single row:
/// online beats offline, a valid battery beats none, and LE wins exact ties
/// (first row wins, which also drops duplicate LE rows from parallel chunks).
fn merge_by_mac(rows: Vec<Device>) -> Vec<Device> {
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<Device>> = HashMap::new();
    for d in rows {
        let key = normalize_bt_addr(&d.address);
        if !groups.contains_key(&key) {
            order.push(key.clone());
        }
        groups.entry(key).or_default().push(d);
    }
    let mut out = Vec::with_capacity(order.len());
    for key in order {
        let Some(members) = groups.remove(&key) else {
            continue;
        };
        let mut best: Option<Device> = None;
        for m in members {
            match &best {
                Some(b) if row_rank(&m) <= row_rank(b) => {}
                _ => best = Some(m),
            }
        }
        if let Some(b) = best {
            out.push(b);
        }
    }
    out
}

/// HFP fallback: only connected rows without any value get the PnP value;
/// offline rows never keep a (historical) battery.
fn apply_hfp_fallback(devs: &mut [Device], hfp: &HashMap<String, u8>) {
    for d in devs {
        if !d.connected {
            // 断开的设备不保留电量信息（HFP 属性是系统缓存的历史值）。
            d.battery = None;
            if d.status == "ok" {
                d.status = "offline";
            }
            continue;
        }
        if d.battery.is_some() {
            continue;
        }
        if let Some(pct) = hfp.get(&normalize_bt_addr(&d.address)) {
            d.battery = Some(*pct);
            d.status = "ok";
        }
    }
}

fn stale_keys<V>(map: &HashMap<String, V>, live: &HashSet<String>) -> Vec<String> {
    map.keys()
        .filter(|k| !live.contains(k.as_str()))
        .cloned()
        .collect()
}

/// Drop subscriptions and cached pushes for LE addresses that are no longer
/// connected (offline or vanished).
fn prune_notify_state(live: &HashSet<String>) {
    // Lock order is always NOTIFY_SUBS -> NOTIFY_CACHE; WinRT teardown
    // (RemoveValueChanged / Close) happens only after the locks are released.
    let stale_subs: Vec<NotifySub> = {
        let mut subs = NOTIFY_SUBS.lock().unwrap();
        let mut stale = Vec::new();
        for addr in stale_keys(&subs, live) {
            if let Some(sub) = subs.remove(&addr) {
                stale.push(sub);
            }
        }
        if let Ok(mut cache) = NOTIFY_CACHE.lock() {
            cache.retain(|k, _| live.contains(k));
        }
        stale
    };
    for sub in stale_subs {
        release_sub(sub);
    }
}

fn invalidate_notify_cache(addr: &str) {
    if let Ok(mut cache) = NOTIFY_CACHE.lock() {
        cache.remove(addr);
    }
}

fn visit_classic(info: &DeviceInformation) -> Option<Device> {
    let id = info.Id().ok()?;
    let dev = op_result(BluetoothDevice::FromIdAsync(&id))?;

    let addr = format_addr(dev.BluetoothAddress().ok()?);
    let name = pick_name(info.Name(), dev.Name());
    let connected = dev.ConnectionStatus().ok()? == BluetoothConnectionStatus::Connected;
    let kind = classify_kind(&name);

    Some(Device {
        name,
        address: addr,
        is_le: false,
        connected,
        battery: None,
        status: if connected { "no-battery" } else { "offline" },
        kind,
    })
}

fn pick_name(
    info_name: windows::core::Result<windows::core::HSTRING>,
    dev_name: windows::core::Result<windows::core::HSTRING>,
) -> String {
    if let Ok(n) = info_name {
        let s = n.to_string();
        if !s.trim().is_empty() {
            return s;
        }
    }
    dev_name.map(|n| n.to_string()).unwrap_or_default()
}

/// Read the Battery Level characteristic (read mode). Service/characteristic
/// discovery hits the system cache (they never change); only the value itself
/// goes to the device.
fn read_battery(dev: &BluetoothLEDevice) -> Option<u8> {
    let battery_svc = GattServiceUuids::Battery().ok()?;
    let svc_res = op_result(
        dev.GetGattServicesForUuidWithCacheModeAsync(battery_svc, BluetoothCacheMode::Cached),
    )?;
    if svc_res.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let services = svc_res.Services().ok()?;
    if services.Size().ok()? == 0 {
        return None;
    }
    let svc = services.GetAt(0).ok()?;

    let battery_char = GattCharacteristicUuids::BatteryLevel().ok()?;
    let ch_res = op_result(
        svc.GetCharacteristicsForUuidWithCacheModeAsync(battery_char, BluetoothCacheMode::Cached),
    )?;
    if ch_res.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let chars = ch_res.Characteristics().ok()?;
    if chars.Size().ok()? == 0 {
        return None;
    }
    let ch = chars.GetAt(0).ok()?;

    let read = op_result(ch.ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached))?;
    if read.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let buffer = read.Value().ok()?;
    battery_from_buffer(&buffer)
}

fn battery_from_buffer(buffer: &windows::Storage::Streams::IBuffer) -> Option<u8> {
    if buffer.Length().unwrap_or(0) == 0 {
        return None;
    }
    let reader = DataReader::FromBuffer(buffer).ok()?;
    let v = reader.ReadByte().ok()?;
    if v <= 100 { Some(v) } else { None }
}

/// Tear down a subscription. Uses WinRT, so callers must not hold any map lock.
fn release_sub(sub: NotifySub) {
    let _ = sub.char.RemoveValueChanged(sub.token);
    if let Some(session) = &sub.session {
        let _ = session.SetMaintainConnection(false);
        let _ = session.Close();
    }
    // Dropping `sub` releases `dev`, `char` and `session` (WinRT Release).
}

/// Subscribe once per connected LE device to Battery Level notifications.
/// Pushed values update the strip immediately (see on_battery_notify). A
/// stored subscription whose device object lost its link is stale: it is
/// torn down outside the lock and replaced, so a reconnect can subscribe again.
fn ensure_notify_sub(addr: &str, dev: &BluetoothLEDevice) {
    let existing = NOTIFY_SUBS.lock().unwrap().remove(addr);
    if let Some(sub) = existing {
        // WinRT call outside the map lock.
        let alive = sub
            .dev
            .ConnectionStatus()
            .map(|s| s == BluetoothConnectionStatus::Connected)
            .unwrap_or(false);
        if alive {
            let displaced = NOTIFY_SUBS.lock().unwrap().insert(addr.to_string(), sub);
            if let Some(old) = displaced {
                release_sub(old);
            }
            return;
        }
        release_sub(sub);
        invalidate_notify_cache(addr);
    }

    let battery_svc = match GattServiceUuids::Battery() {
        Ok(s) => s,
        Err(_) => return,
    };
    let Some(svc_res) = op_result(
        dev.GetGattServicesForUuidWithCacheModeAsync(battery_svc, BluetoothCacheMode::Cached),
    ) else {
        return;
    };
    let Ok(services) = svc_res.Services() else {
        return;
    };
    if services.Size().unwrap_or(0) == 0 {
        return;
    }
    let Ok(svc) = services.GetAt(0) else { return };
    let Ok(battery_char) = GattCharacteristicUuids::BatteryLevel() else {
        return;
    };
    let Some(ch_res) = op_result(
        svc.GetCharacteristicsForUuidWithCacheModeAsync(battery_char, BluetoothCacheMode::Cached),
    ) else {
        return;
    };
    let Ok(chars) = ch_res.Characteristics() else {
        return;
    };
    if chars.Size().unwrap_or(0) == 0 {
        return;
    }
    let Ok(ch) = chars.GetAt(0) else { return };
    let Ok(props) = ch.CharacteristicProperties() else {
        return;
    };
    if (props & GattCharacteristicProperties::Notify).0 == 0 {
        return;
    }

    let id = NEXT_SUB_ID.fetch_add(1, Ordering::Relaxed);
    let addr_owned = addr.to_string();
    let handler = TypedEventHandler::new(
        move |_ch: &Option<GattCharacteristic>, args: &Option<GattValueChangedEventArgs>| {
            let Some(args) = args else { return Ok(()) };
            if let Ok(buffer) = args.CharacteristicValue()
                && let Some(pct) = battery_from_buffer(&buffer)
            {
                on_battery_notify(&addr_owned, id, pct);
            }
            Ok(())
        },
    );
    let Ok(token) = ch.ValueChanged(&handler) else {
        return;
    };

    // Keep a GATT session so the stack does not tear the subscription down
    // when the device goes idle between polls.
    let session = dev
        .BluetoothDeviceId()
        .ok()
        .and_then(|id| op_result(GattSession::FromDeviceIdAsync(&id)));
    if let Some(s) = &session {
        let _ = s.SetMaintainConnection(true);
    }

    let keep_dev = dev.clone();
    let new_sub = NotifySub {
        id,
        dev: keep_dev,
        char: ch,
        session,
        token,
    };
    let displaced = NOTIFY_SUBS
        .lock()
        .unwrap()
        .insert(addr.to_string(), new_sub);
    if let Some(old) = displaced {
        release_sub(old);
    }
    crate::dblog::log(&format!("notify sub {addr}"));
}

/// Called on a WinRT threadpool thread when a subscribed device pushes a value.
fn on_battery_notify(addr: &str, sub_id: u64, pct: u8) {
    // Hold the subscription map across the generation check and the cache
    // write (lock order subs -> cache): a push from a torn-down subscription
    // can then never re-insert a stale value after prune cleared it.
    {
        let subs = NOTIFY_SUBS.lock().unwrap();
        if !subs.get(addr).is_some_and(|s| s.id == sub_id) {
            return;
        }
        if let Ok(mut cache) = NOTIFY_CACHE.lock() {
            cache.insert(addr.to_string(), (pct, Instant::now()));
        }
    }
    // No map lock is held while patching the UI rows.
    if let Some(app) = crate::app::APP.get() {
        app.apply_notify_battery(addr, pct);
    }
}

/// Watch paired Bluetooth devices; a connect/disconnect kicks an immediate
/// refresh instead of waiting for the next poll tick.
pub fn start_connection_watcher() {
    {
        let watchers = WATCHERS.lock().unwrap();
        if !watchers.is_empty() {
            return;
        }
    }
    let mut created = Vec::new();
    for selector in [
        BluetoothLEDevice::GetDeviceSelectorFromPairingState(true),
        BluetoothDevice::GetDeviceSelectorFromPairingState(true),
    ] {
        let Ok(selector) = selector else { continue };
        let Ok(watcher) = DeviceInformation::CreateWatcherAqsFilter(&selector) else {
            continue;
        };
        let handler = TypedEventHandler::new(
            move |_sender: &Option<DeviceWatcher>, _update: &Option<DeviceInformationUpdate>| {
                kick_refresh();
                Ok(())
            },
        );
        let _ = watcher.Updated(&handler);
        let removed = TypedEventHandler::new(
            move |_sender: &Option<DeviceWatcher>, _update: &Option<DeviceInformationUpdate>| {
                kick_refresh();
                Ok(())
            },
        );
        let _ = watcher.Removed(&removed);
        let _ = watcher.Start();
        created.push(watcher);
    }
    if !created.is_empty() {
        crate::dblog::log(&format!("connection watchers started: {}", created.len()));
        *WATCHERS.lock().unwrap() = created;
    }
}

fn kick_refresh() {
    // Coalesce bursts of watcher events into at most one kick per 2s.
    let allow = {
        let mut last = LAST_KICK.lock().unwrap();
        if last.elapsed() >= Duration::from_secs(2) {
            *last = Instant::now();
            true
        } else {
            false
        }
    };
    if allow && let Some(app) = crate::app::APP.get() {
        app.request_refresh();
    }
}

fn format_addr(addr: u64) -> String {
    let v = addr & 0xFFFF_FFFF_FFFF;
    let hex = format!("{v:012X}");
    punctuate_bt_addr(&hex)
}

fn punctuate_bt_addr(hex12: &str) -> String {
    hex12
        .as_bytes()
        .chunks(2)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join(":")
}

fn normalize_bt_addr(addr: &str) -> String {
    addr.chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect::<String>()
        .to_ascii_uppercase()
}

/// Pull the 12-digit MAC out of a BTHENUM instance id.
pub fn bt_addr_from_instance_id(id: &str) -> Option<String> {
    let up = id.to_ascii_uppercase().replace(':', "");
    if let Some(rest) = up.split("DEV_").nth(1) {
        let hex: String = rest.chars().take(12).collect();
        if hex.len() == 12 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(punctuate_bt_addr(&hex));
        }
    }
    if let Some(idx) = up.find("_C000")
        && idx >= 12
    {
        let hex = &up[idx - 12..idx];
        if hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(punctuate_bt_addr(hex));
        }
    }
    None
}

fn hfp_battery_map() -> HashMap<String, u8> {
    let mut map = HashMap::new();
    unsafe {
        let flags = SETUP_DI_GET_CLASS_DEVS_FLAGS(DIGCF_PRESENT.0 | DIGCF_ALLCLASSES.0);
        let Ok(hdev) = SetupDiGetClassDevsW(None, w!("BTHENUM"), HWND::default(), flags) else {
            return map;
        };
        let mut i = 0u32;
        loop {
            let mut info = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            if SetupDiEnumDeviceInfo(hdev, i, &mut info).is_err() {
                break;
            }
            i += 1;
            let mut idbuf = [0u16; 512];
            if SetupDiGetDeviceInstanceIdW(hdev, &info, Some(&mut idbuf), None).is_err() {
                continue;
            }
            let end = idbuf.iter().position(|&c| c == 0).unwrap_or(idbuf.len());
            let inst = String::from_utf16_lossy(&idbuf[..end]);
            let Some(addr) = bt_addr_from_instance_id(&inst) else {
                continue;
            };
            let mut ptype = DEVPROPTYPE(0);
            let mut buf = [0u8; 8];
            if SetupDiGetDevicePropertyW(
                hdev,
                &info,
                &HFP_BATTERY_KEY,
                &mut ptype,
                Some(&mut buf),
                None,
                0,
            )
            .is_err()
            {
                continue;
            }
            if ptype != DEVPROP_TYPE_BYTE {
                continue;
            }
            let pct = buf[0];
            if pct <= 100 {
                map.insert(normalize_bt_addr(&addr), pct);
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(hdev);
    }
    map
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}

/// 按整词匹配，避免 `pen` 命中 `OpenRun` 这类子串。
fn has_token(haystack: &str, token: &str) -> bool {
    haystack
        .split(|c: char| !c.is_alphanumeric())
        .any(|part| part == token)
}

fn classify_kind(name: &str) -> &'static str {
    let n = name.trim().to_lowercase();

    // 明确的类别词优先：中英（含繁体）类型词压过品牌/型号线索。
    if contains_any(&n, &["keyboard", "键盘", "鍵盤"]) {
        return "Keyboard";
    }
    if contains_any(&n, &["mouse", "鼠标", "鼠標", "滑鼠"]) || has_token(&n, "mice") {
        return "Mouse";
    }
    if contains_any(
        &n,
        &[
            "headset",
            "headphone",
            "earbud",
            "earphone",
            "耳机",
            "耳機",
            "耳麦",
            "耳麥",
        ],
    ) {
        return "Headset";
    }
    if contains_any(
        &n,
        &[
            "controller",
            "gamepad",
            "game pad",
            "joystick",
            "手柄",
            "手把",
            "摇杆",
            "搖桿",
            "控制器",
        ],
    ) {
        return "Gamepad";
    }
    if contains_any(&n, &["trackpad", "touchpad", "触控板", "觸控板"]) {
        return "Trackpad";
    }
    if contains_any(
        &n,
        &[
            "stylus",
            "触控笔",
            "觸控筆",
            "手写笔",
            "手寫筆",
            "电容笔",
            "電容筆",
        ],
    ) || has_token(&n, "pen")
        || has_token(&n, "pencil")
    {
        return "Pen";
    }

    // 明确的型号片段；品牌名单独出现（sony/surface/mx/tail 等）保持 Unknown。
    if n.starts_with("k3")
        || n.starts_with("k7")
        || n.starts_with("k8")
        || n.starts_with("keychron ")
        || contains_any(&n, &["mx keys", "mx mechanical"])
    {
        return "Keyboard";
    }
    if contains_any(
        &n,
        &[
            "g502",
            "g102",
            "viper",
            "m720",
            "mx master",
            "mx anywhere",
            "mx ergo",
            "mx vertical",
        ],
    ) {
        return "Mouse";
    }
    if contains_any(
        &n,
        &[
            "w820", "w800", "pilot", "wh-1000", "xm5", "xm4", "airpods", "buds",
        ],
    ) {
        return "Headset";
    }
    if contains_any(&n, &["dualsense", "dualshock", "ps5", "xbox", "switch"]) {
        return "Gamepad";
    }
    "Unknown"
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_handsfree_and_dev_instance_ids() {
        let hfp = r"BTHENUM\{0000111E-0000-1000-8000-00805F9B34FB}_LOCALMFG&0002\8&129DF44A&0&0CAEBDBD05CF_C00000000";
        assert_eq!(
            bt_addr_from_instance_id(hfp).as_deref(),
            Some("0C:AE:BD:BD:05:CF")
        );
        let dev = r"BTHENUM\DEV_0CAEBDBD05CF\8&129DF44A&0&BLUETOOTHDEVICE_0CAEBDBD05CF";
        assert_eq!(
            bt_addr_from_instance_id(dev).as_deref(),
            Some("0C:AE:BD:BD:05:CF")
        );
        assert_eq!(normalize_bt_addr("0c:ae:bd:bd:05:cf"), "0CAEBDBD05CF");
    }

    #[test]
    fn split_for_workers_distributes_all_items() {
        let items: Vec<u32> = (0..7).collect();
        let chunks = split_for_workers(&items, 3);
        let mut all: Vec<u32> = chunks.iter().flatten().copied().collect();
        all.sort();
        assert_eq!(all, items);
        assert_eq!(chunks.len(), 3);
    }

    #[test]
    fn split_for_workers_empty_and_single() {
        let empty: Vec<u32> = Vec::new();
        assert!(split_for_workers(&empty, 3).is_empty());
        let one = split_for_workers(&[42u32], 4);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0], vec![42]);
    }

    #[test]
    fn duplicate_items_claim_each_address_once_per_scan() {
        let claimed: Mutex<HashSet<String>> = Mutex::new(HashSet::new());
        let addr = "AA:BB:CC:DD:EE:20";
        assert!(claim_addr(&claimed, addr));
        assert!(!claim_addr(&claimed, addr));
        assert!(claim_addr(&claimed, "AA:BB:CC:DD:EE:21"));
    }

    fn mk(
        name: &str,
        addr: &str,
        is_le: bool,
        connected: bool,
        battery: Option<u8>,
        status: &'static str,
    ) -> Device {
        Device {
            name: name.into(),
            address: addr.into(),
            is_le,
            connected,
            battery,
            status,
            kind: "Headset",
        }
    }

    #[test]
    fn merge_online_classic_beats_offline_le_of_same_mac() {
        let addr = "AA:BB:CC:DD:EE:01";
        let out = merge_by_mac(vec![
            mk("Buds", addr, true, false, None, "offline"),
            mk("Buds", addr, false, true, None, "no-battery"),
        ]);
        assert_eq!(out.len(), 1);
        assert!(!out[0].is_le);
        assert!(out[0].connected);
        assert_eq!(out[0].battery, None);
        assert_eq!(out[0].status, "no-battery");
    }

    #[test]
    fn merge_online_beats_offline_even_with_stale_battery() {
        let addr = "AA:BB:CC:DD:EE:02";
        let out = merge_by_mac(vec![
            mk("Buds", addr, true, false, Some(35), "ok"),
            mk("Buds", addr, false, true, None, "no-battery"),
        ]);
        assert_eq!(out.len(), 1);
        assert!(out[0].connected);
        assert_eq!(out[0].battery, None);
    }

    #[test]
    fn merge_prefers_valid_battery_including_zero() {
        let addr = "AA:BB:CC:DD:EE:03";
        let out = merge_by_mac(vec![
            mk("Buds", addr, false, true, None, "no-battery"),
            mk("Buds", addr, true, true, Some(0), "ok"),
        ]);
        assert_eq!(out.len(), 1);
        assert!(out[0].is_le);
        assert_eq!(out[0].battery, Some(0));
        assert_eq!(out[0].status, "ok");
    }

    #[test]
    fn merge_collapses_duplicate_le_rows_from_parallel_chunks() {
        let dup = "AA:BB:CC:DD:EE:04";
        let other = "AA:BB:CC:DD:EE:05";
        let out = merge_by_mac(vec![
            mk("Buds", dup, true, true, None, "no-battery"),
            mk("Buds", dup, true, true, Some(64), "ok"),
            mk("Mouse", other, true, true, Some(30), "ok"),
        ]);
        assert_eq!(out.len(), 2);
        assert_eq!(out.iter().filter(|d| d.address == dup).count(), 1);
        assert_eq!(out.iter().filter(|d| d.address == other).count(), 1);
        let buds = out.iter().find(|d| d.address == dup).unwrap();
        assert_eq!(buds.battery, Some(64));
        assert_eq!(buds.status, "ok");
    }

    #[test]
    fn notify_cache_only_lands_on_connected_le_rows() {
        // `now` is shifted forward instead of subtracting from Instant:
        // `Instant - Duration` panics on an underflowed clock (Rust 1.88).
        let base = Instant::now();
        let now = base + Duration::from_secs(60 * 31);
        let mut cache: HashMap<String, (u8, Instant)> = HashMap::new();
        cache.insert("AA:00:00:00:00:01".into(), (55, now));
        cache.insert("AA:00:00:00:00:02".into(), (66, now));
        cache.insert("AA:00:00:00:00:03".into(), (77, now));
        cache.insert("AA:00:00:00:00:04".into(), (88, now));
        cache.insert("AA:00:00:00:00:05".into(), (99, base));

        let mut devs = vec![
            // Online Classic with the same MAC as an offline LE push: must not take it.
            mk(
                "Classic",
                "AA:00:00:00:00:01",
                false,
                true,
                None,
                "no-battery",
            ),
            // Offline LE: must not take a cached push either.
            mk(
                "OfflineLe",
                "AA:00:00:00:00:02",
                true,
                false,
                None,
                "offline",
            ),
            // Online LE without a GATT value: takes the fresh push.
            mk(
                "OnlineLe",
                "AA:00:00:00:00:03",
                true,
                true,
                None,
                "no-battery",
            ),
            // Online LE with a 0% GATT value: keeps it.
            mk("ZeroLe", "AA:00:00:00:00:04", true, true, Some(0), "ok"),
            // Online LE with only an expired push: stays empty.
            mk(
                "StaleLe",
                "AA:00:00:00:00:05",
                true,
                true,
                None,
                "no-battery",
            ),
        ];
        apply_notify_cache(&mut devs, &cache, now);

        assert_eq!(devs[0].battery, None);
        assert_eq!(devs[0].status, "no-battery");
        assert_eq!(devs[1].battery, None);
        assert_eq!(devs[1].status, "offline");
        assert_eq!(devs[2].battery, Some(77));
        assert_eq!(devs[2].status, "ok");
        assert_eq!(devs[3].battery, Some(0));
        assert_eq!(devs[3].status, "ok");
        assert_eq!(devs[4].battery, None);
        assert_eq!(devs[4].status, "no-battery");
    }

    #[test]
    fn hfp_fallback_fills_missing_only_and_clears_offline() {
        let mut hfp: HashMap<String, u8> = HashMap::new();
        hfp.insert("AABBCCDDEE01".into(), 42);
        hfp.insert("AABBCCDDEE02".into(), 43);
        hfp.insert("AABBCCDDEE03".into(), 44);
        let mut rows = vec![
            mk(
                "Classic",
                "AA:BB:CC:DD:EE:01",
                false,
                true,
                None,
                "no-battery",
            ),
            mk("ZeroLe", "AA:BB:CC:DD:EE:02", true, true, Some(0), "ok"),
            mk("Offline", "AA:BB:CC:DD:EE:03", false, false, Some(50), "ok"),
            mk("NoHfp", "AA:BB:CC:DD:EE:04", true, true, None, "no-battery"),
        ];
        apply_hfp_fallback(&mut rows, &hfp);

        assert_eq!(rows[0].battery, Some(42));
        assert_eq!(rows[0].status, "ok");
        assert_eq!(rows[1].battery, Some(0));
        assert_eq!(rows[2].battery, None);
        assert_eq!(rows[2].status, "offline");
        assert_eq!(rows[3].battery, None);
        assert_eq!(rows[3].status, "no-battery");
    }

    #[test]
    fn assemble_offline_le_push_never_lands_on_online_classic_but_hfp_does() {
        let addr = "AA:BB:CC:DD:EE:06";
        let now = Instant::now();
        let mut cache: HashMap<String, (u8, Instant)> = HashMap::new();
        cache.insert(addr.into(), (77, now));
        let mut hfp: HashMap<String, u8> = HashMap::new();
        hfp.insert(normalize_bt_addr(addr), 42);

        let out = assemble_device_rows(
            vec![mk("Headset", addr, true, false, None, "offline")],
            vec![mk("Headset", addr, false, true, None, "no-battery")],
            &cache,
            &hfp,
            now,
        );
        assert_eq!(out.len(), 1);
        assert!(!out[0].is_le);
        assert!(out[0].connected);
        assert_eq!(out[0].battery, Some(42));
        assert_eq!(out[0].status, "ok");
    }

    #[test]
    fn assemble_keeps_gatt_zero_over_classic_and_hfp() {
        let addr = "AA:BB:CC:DD:EE:07";
        let mut hfp: HashMap<String, u8> = HashMap::new();
        hfp.insert(normalize_bt_addr(addr), 80);
        let cache: HashMap<String, (u8, Instant)> = HashMap::new();

        let out = assemble_device_rows(
            vec![mk("Headset", addr, true, true, Some(0), "ok")],
            vec![mk("Headset", addr, false, true, None, "no-battery")],
            &cache,
            &hfp,
            Instant::now(),
        );
        assert_eq!(out.len(), 1);
        assert!(out[0].is_le);
        assert_eq!(out[0].battery, Some(0));
        assert_eq!(out[0].status, "ok");
    }

    #[test]
    fn stale_keys_selects_offline_and_vanished_addresses() {
        let mut cache: HashMap<String, (u8, Instant)> = HashMap::new();
        cache.insert("AA:00:00:00:00:01".into(), (50, Instant::now()));
        cache.insert("AA:00:00:00:00:02".into(), (60, Instant::now()));
        cache.insert("AA:00:00:00:00:03".into(), (70, Instant::now()));
        let live: HashSet<String> = ["AA:00:00:00:00:01".to_string()].into_iter().collect();
        let mut stale = stale_keys(&cache, &live);
        stale.sort();
        assert_eq!(
            stale,
            vec![
                "AA:00:00:00:00:02".to_string(),
                "AA:00:00:00:00:03".to_string()
            ]
        );
        // Offline (02) and vanished (03) drop out; the connected LE (01) stays.
        for k in &stale {
            cache.remove(k);
        }
        assert_eq!(cache.len(), 1);
        assert!(cache.contains_key("AA:00:00:00:00:01"));
    }

    #[test]
    fn prune_notify_state_drops_cache_for_offline_and_vanished() {
        {
            let mut cache = NOTIFY_CACHE.lock().unwrap();
            cache.clear();
            cache.insert("AA:00:00:00:00:11".into(), (11, Instant::now()));
            cache.insert("AA:00:00:00:00:12".into(), (22, Instant::now()));
        }
        let live: HashSet<String> = ["AA:00:00:00:00:11".to_string()].into_iter().collect();
        prune_notify_state(&live);
        {
            let cache = NOTIFY_CACHE.lock().unwrap();
            assert!(cache.contains_key("AA:00:00:00:00:11"));
            assert!(!cache.contains_key("AA:00:00:00:00:12"));
        }
        NOTIFY_CACHE.lock().unwrap().clear();
    }

    #[test]
    fn classify_kind_recognizes_chinese_categories() {
        for (name, kind) in [
            ("鼠标", "Mouse"),
            ("无线鼠标", "Mouse"),
            ("滑鼠", "Mouse"),
            ("鼠標", "Mouse"),
            ("键盘", "Keyboard"),
            ("蓝牙键盘", "Keyboard"),
            ("鍵盤", "Keyboard"),
            ("耳机", "Headset"),
            ("藍牙耳機", "Headset"),
            ("耳麦", "Headset"),
            ("耳麥", "Headset"),
            ("手柄", "Gamepad"),
            ("游戏手柄", "Gamepad"),
            ("遊戲手把", "Gamepad"),
            ("搖桿", "Gamepad"),
            ("控制器", "Gamepad"),
            ("触控板", "Trackpad"),
            ("觸控板", "Trackpad"),
            ("触控笔", "Pen"),
            ("觸控筆", "Pen"),
            ("手写笔", "Pen"),
            ("手寫筆", "Pen"),
            ("电容笔", "Pen"),
            ("電容筆", "Pen"),
        ] {
            assert_eq!(classify_kind(name), kind, "{name}");
        }
    }

    #[test]
    fn classify_kind_recognizes_english_categories() {
        for (name, kind) in [
            ("Keyboard", "Keyboard"),
            ("Bluetooth Keyboard", "Keyboard"),
            ("Mouse", "Mouse"),
            ("Wireless Mouse", "Mouse"),
            ("Mice", "Mouse"),
            ("Headset", "Headset"),
            ("Headphones", "Headset"),
            ("Wireless Earbuds", "Headset"),
            ("Earphones", "Headset"),
            ("Gamepad", "Gamepad"),
            ("Game Controller", "Gamepad"),
            ("Joystick", "Gamepad"),
            ("Trackpad", "Trackpad"),
            ("Touchpad", "Trackpad"),
            ("Stylus", "Pen"),
            ("Pen", "Pen"),
            ("Apple Pencil", "Pen"),
            ("Surface Pen", "Pen"),
            ("S-Pen", "Pen"),
        ] {
            assert_eq!(classify_kind(name), kind, "{name}");
        }
    }

    #[test]
    fn classify_kind_recognizes_known_models() {
        for (name, kind) in [
            ("MX Keys", "Keyboard"),
            ("Logitech MX Keys S", "Keyboard"),
            ("MX Mechanical", "Keyboard"),
            ("Logitech MX Mechanical Mini", "Keyboard"),
            ("Keychron K3 Pro", "Keyboard"),
            ("Keychron K3", "Keyboard"),
            ("K380", "Keyboard"),
            ("K7", "Keyboard"),
            ("K8", "Keyboard"),
            ("MX Master", "Mouse"),
            ("Logitech MX Master 3S", "Mouse"),
            ("MX Anywhere", "Mouse"),
            ("Logitech MX Anywhere 3S", "Mouse"),
            ("MX Ergo", "Mouse"),
            ("MX Vertical", "Mouse"),
            ("G502", "Mouse"),
            ("G102", "Mouse"),
            ("Razer Viper", "Mouse"),
            ("M720", "Mouse"),
            ("EDIFIER W820NB", "Headset"),
            ("W800", "Headset"),
            ("Pilot", "Headset"),
            ("WH-1000XM5", "Headset"),
            ("AirPods Pro", "Headset"),
            ("Galaxy Buds", "Headset"),
            ("DualSense", "Gamepad"),
            ("DualShock 4", "Gamepad"),
            ("PS5", "Gamepad"),
            ("Xbox", "Gamepad"),
            ("Switch", "Gamepad"),
        ] {
            assert_eq!(classify_kind(name), kind, "{name}");
        }
    }

    #[test]
    fn classify_kind_does_not_guess_from_vendor_or_substring() {
        for name in [
            "Sony", "Surface", "MX", "Tail", "Keychron", "Logitech", "Unknown",
        ] {
            assert_eq!(classify_kind(name), "Unknown", "{name}");
        }
        // 子串不能泄漏：OpenRun 不是 Pen，Detail/Retail 不是 Mouse。
        assert_eq!(classify_kind("OpenRun"), "Unknown");
        assert_eq!(classify_kind("Shokz OpenRun"), "Unknown");
        assert_eq!(classify_kind("Detail"), "Unknown");
        assert_eq!(classify_kind("Retail"), "Unknown");
        // 明确类别词/型号优先于厂商线索。
        assert_eq!(classify_kind("Surface Headphones"), "Headset");
        assert_eq!(classify_kind("Surface Headphones 2"), "Headset");
        assert_eq!(classify_kind("Sony DualSense"), "Gamepad");
        assert_eq!(classify_kind("Sony DualShock 4"), "Gamepad");
        assert_eq!(classify_kind("Sony WH-1000XM5"), "Headset");
        assert_eq!(classify_kind("Sony WF-1000XM4"), "Headset");
        assert_eq!(classify_kind("Surface Arc Mouse"), "Mouse");
        assert_eq!(classify_kind("Surface Keyboard"), "Keyboard");
        assert_eq!(classify_kind("Surface Slim Pen 2"), "Pen");
        // 未知名称统一 Unknown（图标层走电池回退）。
        assert_eq!(classify_kind("蓝牙设备"), "Unknown");
        assert_eq!(classify_kind(""), "Unknown");
    }
}
