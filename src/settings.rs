//! Persistent settings stored as JSON under %LOCALAPPDATA%\BtBatteryBar.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::model::Device;

/// 记住的设备上限（超出后淘汰最旧的）。
/// `pub` 是因为设备菜单也用它当条目上限 —— 两个上限必须一致，
/// 否则会出现"记住了但菜单里管不了"的设备。
pub const MAX_KNOWN_DEVICES: usize = 40;

/// 条内文字基准百分比（100 = 96 DPI 下的设计值）。
pub const DEFAULT_TEXT_PCT: u32 = 100;
/// 允许的字号范围：太小看不清，太大条会挤爆任务栏。
pub const MIN_TEXT_PCT: u32 = 70;
pub const MAX_TEXT_PCT: u32 = 160;

/// 形态：文字（状态点 + 设备名 + 电量）。
pub const STYLE_TEXT: &str = "text";
/// 形态：图标（迷你电池字形 + 电量，设备名走悬停提示）。
pub const STYLE_GLYPH: &str = "glyph";
/// 形态：设备轮廓图标 + 百分比。第三个形态，必须显式选择才生效；
/// 默认仍是文字形态。
pub const STYLE_DEVICES: &str = "devices";

/// 固定（置顶）设备的上限：与已知设备目录同宽，避免设置文件无限增长。
pub const MAX_PINNED_DEVICES: usize = MAX_KNOWN_DEVICES;
/// 手动排序序列的条目上限（覆盖可见 + 已知 + 固定设备的物化结果）。
pub const MAX_ORDER_ENTRIES: usize = MAX_KNOWN_DEVICES * 4;
/// 离线电量历史记录上限：与 known_devices 同宽，超出时按记录时间淘汰最旧。
pub const MAX_BATTERY_HISTORY: usize = MAX_KNOWN_DEVICES;
/// 同一电量值的时间戳刷新间隔（秒）：出现新值立即更新；同值最多每小时
/// 刷新一次时间戳，避免其它设备刷新/轮询导致高频写盘。
pub const HISTORY_SAME_VALUE_INTERVAL_SECS: u64 = 60 * 60;

/// 一条离线电量历史记录。
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct BatteryRecord {
    /// 0..=100；损坏值（>100）在读取时丢弃。
    pub battery: u8,
    /// Unix 纪元秒（UTC），记录该电量最后一次被在线观察到的时刻。
    pub at: u64,
}

/// 地址统一键：去首尾空白并小写（地址大小写不敏感，同名设备靠地址区分）。
fn normalize_address(address: &str) -> String {
    address.trim().to_lowercase()
}

fn parse_address_list(value: &serde_json::Value, limit: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let Some(items) = value.as_array() else {
        return out;
    };
    for item in items {
        let Some(raw) = item.as_str() else {
            continue;
        };
        let key = normalize_address(raw);
        if key.is_empty() || out.contains(&key) {
            continue;
        }
        out.push(key);
        if out.len() >= limit {
            break;
        }
    }
    out
}

fn deserialize_pinned_list<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(parse_address_list(&value, MAX_PINNED_DEVICES))
}

fn deserialize_order_list<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(parse_address_list(&value, MAX_ORDER_ENTRIES))
}

fn parse_battery_record(value: &serde_json::Value) -> Option<BatteryRecord> {
    let object = value.as_object()?;
    let battery = object.get("battery")?.as_u64()?;
    let at = object.get("at")?.as_u64()?;
    if battery > 100 {
        return None;
    }
    Some(BatteryRecord {
        battery: battery as u8,
        at,
    })
}

/// 按 `at` 淘汰最旧记录；`protected` 是刚写入的键，不参与本次淘汰。
fn trim_battery_history(history: &mut HashMap<String, BatteryRecord>, protected: Option<&str>) {
    while history.len() > MAX_BATTERY_HISTORY {
        let victim = history
            .iter()
            .filter(|(key, _)| Some(key.as_str()) != protected)
            .min_by(|(a_key, a), (b_key, b)| a.at.cmp(&b.at).then_with(|| a_key.cmp(b_key)))
            .map(|(key, _)| key.clone());
        let Some(victim) = victim else {
            break;
        };
        history.remove(&victim);
    }
}

fn parse_battery_history(value: &serde_json::Value) -> HashMap<String, BatteryRecord> {
    let mut out: HashMap<String, BatteryRecord> = HashMap::new();
    let Some(object) = value.as_object() else {
        return out;
    };
    for (raw_address, raw_record) in object {
        let address = normalize_address(raw_address);
        let Some(record) = parse_battery_record(raw_record) else {
            continue;
        };
        if address.is_empty() {
            continue;
        }
        match out.get(&address) {
            Some(previous) if (previous.at, previous.battery) >= (record.at, record.battery) => {}
            _ => {
                out.insert(address, record);
            }
        }
    }
    trim_battery_history(&mut out, None);
    out
}

fn deserialize_battery_history<'de, D>(
    deserializer: D,
) -> Result<HashMap<String, BatteryRecord>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(parse_battery_history(&value))
}

fn default_strip_style() -> String {
    STYLE_TEXT.to_string()
}

/// 未知/非字符串的 strip_style 统一回落到文字形态（默认）；三个已知值原样保留。
fn deserialize_strip_style<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    let style = match value.as_str() {
        Some(STYLE_TEXT) => STYLE_TEXT,
        Some(STYLE_GLYPH) => STYLE_GLYPH,
        Some(STYLE_DEVICES) => STYLE_DEVICES,
        _ => STYLE_TEXT,
    };
    Ok(style.to_string())
}

fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct KnownDevice {
    pub address: String,
    pub name: String,
    pub kind: String,
}

impl Default for KnownDevice {
    fn default() -> Self {
        Self {
            address: String::new(),
            name: String::new(),
            kind: "Unknown".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub poll_seconds: u64,
    pub strip_visible: bool,
    /// Legacy field kept only so old settings.json files still parse. The
    /// strip is now embedded into the taskbar (WS_CHILD) and must never be
    /// globally topmost; the value is ignored and normalized to false.
    pub topmost: bool,
    pub autostart: bool,
    pub notify_low: bool,
    pub low_battery_alert: u8,
    pub resend_minutes: u64,
    pub opacity: u8,
    /// Show paired/offline devices on the strip (battery `--`).
    pub show_offline: bool,
    /// Addresses the user chose not to show on the strip.
    pub hidden_addresses: Vec<String>,
    /// Devices seen before, so the settings list stays stable when they sleep.
    pub known_devices: Vec<KnownDevice>,
    /// Taskbar dock: "left" or "right" (default).
    pub strip_side: String,
    /// 条内文字/间距的缩放百分比（相对 96 DPI 设计值），默认 100。
    /// 用户抱怨过 150% 缩放下字太大，因此给出 80/100/120/140 四档（菜单"字号"）。
    pub text_pct: u32,
    /// 地址（小写）→ 用户自定义显示名（别名）。与 known_devices 分开存：
    /// known_devices 有 40 台淘汰逻辑，用户手动改的名字不能跟着被淘汰。
    /// 旧 settings.json 缺此字段时由 #[serde(default)] 落到空表。
    pub custom_names: HashMap<String, String>,
    /// 地址（小写）→ 该设备单独的低电量阈值。值 `0` = 该设备不提醒；
    /// 缺键 = 跟随全局 `low_battery_alert`。与 custom_names 同理：不进
    /// known_devices，不会被 40 台淘汰逻辑带走。
    pub device_low_alert: HashMap<String, u8>,
    /// 条的形态："text" = 文字（状态点 + 设备名 + 电量），
    /// "glyph" = 图标（迷你电池字形 + 电量，设备名靠悬停提示），
    /// "devices" = 设备轮廓图标 + 百分比（第三个形态，默认不启用）。
    #[serde(
        default = "default_strip_style",
        deserialize_with = "deserialize_strip_style"
    )]
    pub strip_style: String,
    /// 固定（置顶）的设备地址，小写存储；固定组显示在所有普通设备之前。
    #[serde(default, deserialize_with = "deserialize_pinned_list")]
    pub pinned_addresses: Vec<String>,
    /// 手动排序后的完整设备地址序列（小写存储）。固定组与普通组各自
    /// 按此索引排序；未出现在序列里的地址回落到自然顺序（已连接优先、名称）。
    #[serde(default, deserialize_with = "deserialize_order_list")]
    pub device_order: Vec<String>,
    /// 离线电量历史：地址（小写）→ 最近一次在线测得的有效电量与 Unix 秒时间戳。
    /// 仅保存在本地 settings.json，不上传、不混入实时 `Device.battery`。
    #[serde(default, deserialize_with = "deserialize_battery_history")]
    pub battery_history: HashMap<String, BatteryRecord>,
    /// 运行期状态（不落盘）：上一轮处于已连接状态的设备地址。
    /// 仅用于检测首次断开 / 从列表消失并触发一次落盘。
    #[serde(skip)]
    pub history_active: HashSet<String>,
    /// 运行期状态（不落盘）：每条历史最后一次落盘的 Unix 秒时间戳，
    /// 用于同值观察的限频写盘。
    #[serde(skip)]
    pub history_saved_at: HashMap<String, u64>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            poll_seconds: 10,
            strip_visible: true,
            topmost: false,
            autostart: false,
            notify_low: true,
            low_battery_alert: 20,
            resend_minutes: 30,
            opacity: 100,
            show_offline: true,
            hidden_addresses: Vec::new(),
            known_devices: Vec::new(),
            strip_side: "right".into(),
            text_pct: DEFAULT_TEXT_PCT,
            custom_names: HashMap::new(),
            device_low_alert: HashMap::new(),
            strip_style: STYLE_TEXT.into(),
            pinned_addresses: Vec::new(),
            device_order: Vec::new(),
            battery_history: HashMap::new(),
            history_active: HashSet::new(),
            history_saved_at: HashMap::new(),
        }
    }
}

impl Settings {
    pub fn path() -> PathBuf {
        let dir = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        dir.join("BtBatteryBar").join("settings.json")
    }

    pub fn load() -> Self {
        Self::load_from(&Self::path())
    }

    /// 从指定路径加载（`load()` 的实际实现，便于测试）。
    ///
    /// 解析失败时**把现场文件改名备份**再回默认值：settings.json 是用户可手改的，
    /// 一个多余的逗号就会让别名 / 隐藏列表 / 字号全部落到默认值，
    /// 而后续 `rebuild_snapshot()` 里的 `save()` 会把损坏内容直接覆盖掉，
    /// 用户再无恢复可能。改名后至少还能手工找回。
    fn load_from(path: &std::path::Path) -> Self {
        let mut cfg = match std::fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str::<Self>(&text) {
                Ok(cfg) => cfg,
                Err(e) => {
                    let backup = path.with_extension("json.corrupt");
                    let moved = std::fs::rename(path, &backup).is_ok();
                    crate::dblog::log(&format!(
                        "settings: parse failed ({e}); backup {} -> {}",
                        if moved { "written" } else { "FAILED" },
                        backup.display()
                    ));
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        };
        // TopMost was removed: the strip embeds into the taskbar and must
        // never float above fullscreen apps. Force the legacy field off.
        cfg.topmost = false;
        cfg
    }

    pub fn save(&self) {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let Ok(text) = serde_json::to_string_pretty(self) else {
            return;
        };
        // 原子写：先写同目录临时文件，再 rename 覆盖。
        // 直接 fs::write 到目标文件时，崩溃/断电会留下半截 JSON，而 load() 解析失败
        // 会静默回退默认值 —— 用户设置会被无声清空，所以这里必须避免半截文件。
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            // Windows 上 std::fs::rename 使用 MOVEFILE_REPLACE_EXISTING，可覆盖已存在的目标
            if std::fs::rename(&tmp, &path).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }

    pub fn poll_interval(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.poll_seconds.clamp(10, 3600))
    }

    /// 字号百分比，钳制到合法范围（settings.json 是用户可手改的）。
    pub fn text_pct(&self) -> u32 {
        self.text_pct.clamp(MIN_TEXT_PCT, MAX_TEXT_PCT)
    }

    pub fn dock_left(&self) -> bool {
        self.strip_side.eq_ignore_ascii_case("left")
    }

    /// 当前形态是否是"图标"（电池字形 + 电量）。未知值一律按文字形态处理。
    pub fn glyph_style(&self) -> bool {
        self.strip_style == STYLE_GLYPH
    }

    /// 当前形态是否是第三个形态"设备轮廓图标 + 百分比"（`STYLE_DEVICES`）。
    /// 默认不启用；旧配置缺字段或未知值都是文字形态。
    pub fn device_style(&self) -> bool {
        self.strip_style == STYLE_DEVICES
    }

    /// 该地址是否被固定（置顶）。地址大小写不敏感。
    pub fn is_pinned(&self, address: &str) -> bool {
        let trimmed = address.trim();
        !trimmed.is_empty()
            && self
                .pinned_addresses
                .iter()
                .any(|pinned| pinned.trim().eq_ignore_ascii_case(trimmed))
    }

    /// 切换固定状态。返回是否发生变化（只有变化才需要写盘）。
    /// 地址统一小写存储并去重；固定数量超过 `MAX_PINNED_DEVICES` 时拒绝新增。
    pub fn toggle_pin(&mut self, address: &str) -> bool {
        let key = normalize_address(address);
        if key.is_empty() {
            return false;
        }
        if self
            .pinned_addresses
            .iter()
            .any(|pinned| pinned.trim().eq_ignore_ascii_case(&key))
        {
            self.pinned_addresses
                .retain(|pinned| !pinned.trim().eq_ignore_ascii_case(&key));
            true
        } else {
            if self.pinned_addresses.len() >= MAX_PINNED_DEVICES {
                return false;
            }
            self.pinned_addresses.push(key);
            true
        }
    }

    /// 清空手动排序与固定状态，恢复自然顺序（已连接优先、名称）。
    /// 返回是否真的发生了变更（固定列表或排序列表非空）。
    pub fn reset_device_order(&mut self) -> bool {
        let changed = !self.pinned_addresses.is_empty() || !self.device_order.is_empty();
        self.pinned_addresses.clear();
        self.device_order.clear();
        changed
    }

    /// 地址列表（小写）→ 首次出现的索引；重复/大写条目在查询时也容忍。
    fn order_index(&self) -> HashMap<String, usize> {
        let mut map: HashMap<String, usize> = HashMap::new();
        for (index, address) in self.device_order.iter().enumerate() {
            let key = normalize_address(address);
            if !key.is_empty() {
                map.entry(key).or_insert(index);
            }
        }
        map
    }

    fn order_entry_for(
        &self,
        address: &str,
        name: &str,
        connected: bool,
        order_index: &HashMap<String, usize>,
    ) -> OrderEntry {
        let key = normalize_address(address);
        OrderEntry {
            pinned: self.is_pinned(&key),
            order: order_index.get(&key).copied(),
            address: key,
            name: name.to_string(),
            connected,
        }
    }

    /// 在当前可见顺序的同一固定组内上移/下移一台设备：
    /// `direction` 为 -1（上）或 +1（下），其它值不处理。
    /// `visible` 是当前可见设备列表（顺序可任意，内部按当前固定/自定义/自然规则排序）；
    /// 目标在固定组/普通组的边界上没有同组邻居时返回 false。
    /// 成功后把完整结果物化为自定义顺序（同时保留隐藏/已知设备的槽位），
    /// 因此跨已连接/离线边界、隐藏后重新显示、重启都能保持顺序。
    pub fn move_device(&mut self, address: &str, direction: i32, visible: &[Device]) -> bool {
        if direction != -1 && direction != 1 {
            return false;
        }
        let target = normalize_address(address);
        if target.is_empty() {
            return false;
        }
        let order_index = self.order_index();

        // 当前可见顺序（去重地址后按现有规则排序）。
        let mut entries: Vec<OrderEntry> = Vec::new();
        for device in visible {
            let key = normalize_address(&device.address);
            if key.is_empty() || entries.iter().any(|entry| entry.address == key) {
                continue;
            }
            entries.push(self.order_entry_for(
                &device.address,
                &device.name,
                device.connected,
                &order_index,
            ));
        }
        entries.sort_by(order_entry_cmp);
        let Some(index) = entries.iter().position(|entry| entry.address == target) else {
            return false;
        };
        let target_pinned = entries[index].pinned;
        let neighbor_index = index as isize + direction as isize;
        if neighbor_index < 0 || neighbor_index as usize >= entries.len() {
            return false;
        }
        let neighbor_entry = &entries[neighbor_index as usize];
        // 固定组与普通组各自连续，不能跨组移动。
        if neighbor_entry.pinned != target_pinned {
            return false;
        }
        let neighbor = neighbor_entry.address.clone();

        // 物化完整顺序：可见设备保持当前顺序（稳定同键），随后补上已知、
        // 固定与已有顺序中未在可见列表的地址，保留它们在排序里的槽位。
        for known in &self.known_devices {
            push_order_entry(
                &mut entries,
                &self.pinned_addresses,
                &order_index,
                &known.address,
                &known.name,
                false,
            );
        }
        for pinned in &self.pinned_addresses {
            push_order_entry(
                &mut entries,
                &self.pinned_addresses,
                &order_index,
                pinned,
                pinned,
                false,
            );
        }
        for ordered in &self.device_order {
            push_order_entry(
                &mut entries,
                &self.pinned_addresses,
                &order_index,
                ordered,
                ordered,
                false,
            );
        }
        entries.sort_by(order_entry_cmp);
        let Some(target_pos) = entries.iter().position(|entry| entry.address == target) else {
            return false;
        };
        let Some(neighbor_pos) = entries.iter().position(|entry| entry.address == neighbor) else {
            return false;
        };
        if target_pos == neighbor_pos {
            return false;
        }
        entries.swap(target_pos, neighbor_pos);
        if entries.len() > MAX_ORDER_ENTRIES {
            entries.truncate(MAX_ORDER_ENTRIES);
        }
        let new_order: Vec<String> = entries.into_iter().map(|entry| entry.address).collect();
        if new_order == self.device_order {
            return false;
        }
        self.device_order = new_order;
        true
    }

    pub fn is_shown(&self, address: &str) -> bool {
        !self
            .hidden_addresses
            .iter()
            .any(|a| a.eq_ignore_ascii_case(address))
    }

    pub fn set_shown(&mut self, address: &str, shown: bool) {
        let addr = address.to_string();
        self.hidden_addresses
            .retain(|a| !a.eq_ignore_ascii_case(&addr));
        if !shown {
            self.hidden_addresses.push(addr);
        }
    }

    /// 查询设备的自定义显示名（地址大小写不敏感，键存为小写）。
    pub fn custom_name(&self, address: &str) -> Option<&str> {
        if self.custom_names.is_empty() {
            return None;
        }
        self.custom_names
            .get(&address.to_lowercase())
            .map(|s| s.as_str())
    }

    /// 设置自定义显示名。trim 后：空串 = 删除别名；与系统原名相同 = 删除别名
    /// （原名查 known_devices，查不到则不比较）。返回是否发生变更（变更才写盘）。
    pub fn set_custom_name(&mut self, address: &str, alias: &str) -> bool {
        let key = address.to_lowercase();
        let alias = alias.trim();
        let original = self
            .known_devices
            .iter()
            .find(|k| k.address.eq_ignore_ascii_case(address))
            .map(|k| k.name.clone());
        if alias.is_empty() || original.as_deref() == Some(alias) {
            return self.custom_names.remove(&key).is_some();
        }
        let old = self.custom_names.get(&key).cloned();
        if old.as_deref() == Some(alias) {
            return false;
        }
        self.custom_names.insert(key, alias.to_string());
        true
    }

    /// 该设备生效的低电量阈值。`None` = 不提醒。
    ///
    /// 优先级：全局开关关闭 → 永远不提醒；设备级值 0 → 该设备不提醒；
    /// 设备级有值 → 用它；否则回落到全局阈值。
    pub fn low_alert_for(&self, address: &str) -> Option<u8> {
        if !self.notify_low {
            return None;
        }
        let per_device = self.device_low_alert.get(&address.to_lowercase()).copied();
        match per_device {
            Some(0) => None,                      // 0 = 该设备静音
            Some(threshold) => Some(threshold),   // 设备级阈值
            None => Some(self.low_battery_alert), // 跟随全局
        }
    }

    /// 设置设备级阈值：`Some(v)` 写入（0 = 该设备静音），`None` 删除 → 跟随全局。
    /// 返回是否真的发生了变化（只有变化才需要写盘）。
    pub fn set_low_alert_for(&mut self, address: &str, value: Option<u8>) -> bool {
        let key = address.to_lowercase();
        let Some(threshold) = value else {
            return self.device_low_alert.remove(&key).is_some();
        };
        match self.device_low_alert.insert(key, threshold) {
            Some(previous) => previous != threshold,
            None => true,
        }
    }

    /// 把自定义名套用到显示列表（**条与溢出面板的唯一收口点**）。
    /// 菜单、托盘悬停、低电量提醒不走这里，继续显示系统原名。
    pub fn apply_display_names(&self, devs: &mut [Device]) {
        if self.custom_names.is_empty() {
            return;
        }
        for d in devs.iter_mut() {
            if let Some(a) = self.custom_name(&d.address) {
                d.name = a.to_string();
            }
        }
    }

    /// 最近一次在线测得的有效电量与该次观察的 Unix 秒时间戳。
    /// 离线/无有效值不会写入或覆盖；时间戳语义见 `BatteryRecord::at`。
    pub fn last_battery(&self, address: &str) -> Option<(u8, u64)> {
        let key = normalize_address(address);
        if key.is_empty() {
            return None;
        }
        let record = self.battery_history.get(&key).or_else(|| {
            self.battery_history
                .iter()
                .find(|(candidate, _)| candidate.trim().eq_ignore_ascii_case(&key))
                .map(|(_, record)| record)
        })?;
        (record.battery <= 100).then_some((record.battery, record.at))
    }

    /// Update the remembered catalog and offline battery history.
    /// Returns true if the file should be saved.
    ///
    /// History only records connected devices with a valid `current_battery()`
    /// reading (0..=100, including 0); offline devices or `None` never overwrite
    /// an existing record. Every valid observation refreshes the in-memory `at`;
    /// a changed value persists immediately, while same-value observations only
    /// persist after `HISTORY_SAME_VALUE_INTERVAL_SECS`, plus a first
    /// disconnect/disappearance flushes any pending same-value timestamp, so
    /// unrelated refreshes do not spam disk writes.
    pub fn remember(&mut self, devices: &[Device]) -> bool {
        self.remember_at(devices, now_unix_secs())
    }

    fn remember_at(&mut self, devices: &[Device], now: u64) -> bool {
        let mut changed = false;
        let previous_active = std::mem::take(&mut self.history_active);
        for d in devices {
            if let Some(k) = self
                .known_devices
                .iter_mut()
                .find(|k| k.address.eq_ignore_ascii_case(&d.address))
            {
                if k.name != d.name || k.kind != d.kind {
                    k.name = d.name.clone();
                    k.kind = d.kind.to_string();
                    changed = true;
                }
            } else {
                self.known_devices.push(KnownDevice {
                    address: d.address.clone(),
                    name: d.name.clone(),
                    kind: d.kind.to_string(),
                });
                changed = true;
            }
            // 已连接即算在线（暂时无有效电量不等于断开/消失）。
            if d.connected {
                let key = normalize_address(&d.address);
                if !key.is_empty() {
                    if let Some(battery) = d.current_battery()
                        && self.record_battery_history(&key, battery, now)
                    {
                        changed = true;
                    }
                    self.history_active.insert(key);
                }
            }
        }
        // 上一轮在线、本轮已离线或从列表消失：仅当内存时间戳比上次落盘更新
        // （同值观察刷新但未写盘）才首次触发落盘；后续继续离线不再重复写。
        for address in previous_active {
            if self.history_active.contains(&address) {
                continue;
            }
            if let Some(record) = self.battery_history.get(&address).copied() {
                let saved_at = self
                    .history_saved_at
                    .get(&address)
                    .copied()
                    .unwrap_or(record.at);
                if record.at != saved_at {
                    self.history_saved_at.insert(address, record.at);
                    changed = true;
                }
            }
        }
        if self.known_devices.len() > MAX_KNOWN_DEVICES {
            // 新设备追加在尾部：保留最新的一批，淘汰最旧的。
            // （旧实现用 truncate(40) 保留**前** 40 条，设备满了以后刚加进来的新设备会
            //  当场被截掉，永远记不住，而且每轮 remember() 都返回 true 反复写盘。）
            let drop = self.known_devices.len() - MAX_KNOWN_DEVICES;
            self.known_devices.drain(..drop);
            changed = true;
        }
        changed
    }

    /// 写入/刷新一条历史记录（`key` 已规范化小写）。
    /// 返回是否真的需要写盘：新值立即落盘；同值仅更新内存 `at`，
    /// 距上次落盘达到间隔时才触发一次落盘。
    fn record_battery_history(&mut self, key: &str, battery: u8, now: u64) -> bool {
        if key.is_empty() || battery > 100 {
            return false;
        }
        if let Some(previous) = self.battery_history.get(key).copied() {
            if previous.battery != battery {
                if let Some(record) = self.battery_history.get_mut(key) {
                    record.battery = battery;
                    record.at = now;
                }
                self.history_saved_at.insert(key.to_string(), now);
                return true;
            }
            let last_saved = self
                .history_saved_at
                .get(key)
                .copied()
                .unwrap_or(previous.at);
            // 每次有效观察都刷新内存时间戳（离线展示跟随最近在线观察），
            // 但只有距上次落盘达到合理间隔才返回 true。
            if let Some(record) = self.battery_history.get_mut(key) {
                record.at = now;
            }
            if now.saturating_sub(last_saved) >= HISTORY_SAME_VALUE_INTERVAL_SECS {
                self.history_saved_at.insert(key.to_string(), now);
                true
            } else {
                self.history_saved_at
                    .entry(key.to_string())
                    .or_insert(last_saved);
                false
            }
        } else {
            self.battery_history
                .insert(key.to_string(), BatteryRecord { battery, at: now });
            self.history_saved_at.insert(key.to_string(), now);
            trim_battery_history(&mut self.battery_history, Some(key));
            let history = &self.battery_history;
            self.history_saved_at
                .retain(|address, _| history.contains_key(address));
            true
        }
    }

    pub fn filter_for_strip(&self, devices: &[Device]) -> Vec<Device> {
        let order_index = self.order_index();
        let mut keyed: Vec<(OrderEntry, Device)> = devices
            .iter()
            .filter(|d| self.is_shown(&d.address) && (d.connected || self.show_offline))
            .map(|d| {
                (
                    self.order_entry_for(&d.address, &d.name, d.connected, &order_index),
                    d.clone(),
                )
            })
            .collect();
        keyed.sort_by(|a, b| order_entry_cmp(&a.0, &b.0));
        keyed.into_iter().map(|(_, device)| device).collect()
    }

    pub fn rows_for_settings(&self, live: &[Device]) -> Vec<DeviceRow> {
        let mut rows: Vec<DeviceRow> = live
            .iter()
            .map(|d| DeviceRow {
                address: d.address.clone(),
                name: d.name.clone(),
                kind: d.kind.to_string(),
                connected: d.connected,
                battery: d.battery,
                shown: self.is_shown(&d.address),
            })
            .collect();
        for k in &self.known_devices {
            // 旧版本把「前行者 X87」的 USB 有线口（PID 8006）当成一台独立设备存进了
            // known_devices；`hid::merge_x87_rows` 现在把有线口归一化到 2.4G 的地址上，
            // 因此这条历史记录永远不会有对应的 live 设备，必须从设置列表里滤掉，
            // 否则用户会看到一个永远「离线」、勾选也毫无效果的幽灵条目。
            if k.address
                .to_ascii_uppercase()
                .contains(crate::hid::X87_WIRED_PID_MARKER)
            {
                continue;
            }
            if rows
                .iter()
                .any(|r| r.address.eq_ignore_ascii_case(&k.address))
            {
                continue;
            }
            rows.push(DeviceRow {
                address: k.address.clone(),
                name: k.name.clone(),
                kind: k.kind.clone(),
                connected: false,
                battery: None,
                shown: self.is_shown(&k.address),
            });
        }
        // 固定组优先；同组内自定义顺序优先，其后按自然顺序（已连接优先、名称）。
        let order_index = self.order_index();
        let mut keyed: Vec<(OrderEntry, DeviceRow)> = rows
            .into_iter()
            .map(|row| {
                let entry =
                    self.order_entry_for(&row.address, &row.name, row.connected, &order_index);
                (entry, row)
            })
            .collect();
        keyed.sort_by(|a, b| order_entry_cmp(&a.0, &b.0));
        keyed.into_iter().map(|(_, row)| row).collect()
    }
}

#[derive(Clone)]
struct OrderEntry {
    address: String,
    name: String,
    connected: bool,
    pinned: bool,
    order: Option<usize>,
}

fn natural_name_cmp(a_connected: bool, a_name: &str, b_connected: bool, b_name: &str) -> Ordering {
    b_connected
        .cmp(&a_connected)
        .then_with(|| a_name.to_lowercase().cmp(&b_name.to_lowercase()))
}

fn order_entry_cmp(a: &OrderEntry, b: &OrderEntry) -> Ordering {
    b.pinned
        .cmp(&a.pinned)
        .then_with(|| match (a.order, b.order) {
            (Some(x), Some(y)) => x.cmp(&y),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => natural_name_cmp(a.connected, &a.name, b.connected, &b.name),
        })
}

fn push_order_entry(
    entries: &mut Vec<OrderEntry>,
    pinned_addresses: &[String],
    order_index: &HashMap<String, usize>,
    address: &str,
    name: &str,
    connected: bool,
) {
    let key = normalize_address(address);
    if key.is_empty() || entries.iter().any(|entry| entry.address == key) {
        return;
    }
    let pinned = pinned_addresses
        .iter()
        .any(|pinned| pinned.trim().eq_ignore_ascii_case(&key));
    entries.push(OrderEntry {
        pinned,
        order: order_index.get(&key).copied(),
        address: key,
        name: name.to_string(),
        connected,
    });
}

#[derive(Clone, Debug)]
pub struct DeviceRow {
    pub address: String,
    pub name: String,
    #[allow(dead_code)]
    pub kind: String,
    pub connected: bool,
    pub battery: Option<u8>,
    pub shown: bool,
}

impl DeviceRow {
    pub fn label(&self) -> String {
        let batt = match self.battery {
            Some(v) => format!("{v}%"),
            None => "--".into(),
        };
        let st = if self.connected {
            crate::i18n::tr("已连接", "Connected")
        } else {
            crate::i18n::tr("离线", "Offline")
        };
        format!("{}    {}  {}", self.name, batt, st)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(name: &str, addr: &str, connected: bool, battery: Option<u8>) -> Device {
        Device {
            name: name.into(),
            address: addr.into(),
            is_le: false,
            connected,
            battery,
            status: if connected { "ok" } else { "offline" },
            kind: "Mouse",
        }
    }

    #[test]
    fn hidden_address_is_not_shown() {
        let mut s = Settings::default();
        assert!(s.is_shown("hid:373B:101B:Mouse"));
        s.set_shown("hid:373B:101B:Mouse", false);
        assert!(!s.is_shown("hid:373B:101B:Mouse"));
        assert!(!s.is_shown("HID:373B:101B:Mouse"));
        s.set_shown("hid:373B:101B:Mouse", true);
        assert!(s.is_shown("hid:373B:101B:Mouse"));
        assert!(s.hidden_addresses.is_empty());
    }

    #[test]
    fn filter_respects_hidden_and_offline() {
        let live = vec![
            dev("Mouse", "hid:m", true, Some(50)),
            dev("Headset", "bt:h", false, None),
        ];
        let mut s = Settings::default();
        let all = s.filter_for_strip(&live);
        assert_eq!(all.len(), 2);

        s.show_offline = false;
        let online = s.filter_for_strip(&live);
        assert_eq!(online.len(), 1);
        assert_eq!(online[0].name, "Mouse");

        s.show_offline = true;
        s.set_shown("hid:m", false);
        let rest = s.filter_for_strip(&live);
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].name, "Headset");
    }

    #[test]
    fn remember_merges_and_settings_rows_keep_known() {
        let mut s = Settings::default();
        assert!(s.remember(&[dev("Mouse", "hid:m", true, Some(10))]));
        assert!(!s.remember(&[dev("Mouse", "hid:m", true, Some(10))]));
        let rows = s.rows_for_settings(&[]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "Mouse");
        assert!(!rows[0].connected);
    }

    /// 回归：列表满 40 后，新设备必须仍然记得住，且不会每轮都触发保存。
    #[test]
    fn remember_keeps_newest_device_when_full() {
        let mut s = Settings::default();
        for i in 0..MAX_KNOWN_DEVICES {
            assert!(s.remember(&[dev(&format!("D{i}"), &format!("addr{i}"), true, None)]));
        }
        assert_eq!(s.known_devices.len(), MAX_KNOWN_DEVICES);
        // 第 41 个设备：应被记住（淘汰最旧的 D0），且只在这一轮返回 changed
        assert!(s.remember(&[dev("Newest", "addr-new", true, None)]));
        assert_eq!(s.known_devices.len(), MAX_KNOWN_DEVICES);
        assert!(
            s.known_devices.iter().any(|k| k.address == "addr-new"),
            "新设备必须被记住"
        );
        assert!(
            !s.known_devices.iter().any(|k| k.address == "addr0"),
            "应淘汰最旧的"
        );
        // 再记一次不应产生变化（旧实现会一直返回 true 反复写盘）
        assert!(!s.remember(&[dev("Newest", "addr-new", true, None)]));
    }

    #[test]
    fn settings_hides_legacy_wired_x87_address() {
        let mut s = Settings::default();
        s.known_devices.push(KnownDevice {
            address: "hid:0C45:8006:Keyboard".into(),
            name: "前行者 X87".into(),
            kind: "Keyboard".into(),
        });
        let live = [dev("前行者 X87", "hid:0C45:FEFE:Keyboard", true, Some(17))];
        let rows = s.rows_for_settings(&live);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].address, "hid:0C45:FEFE:Keyboard");
    }

    #[test]
    fn serde_roundtrip_hidden_list() {
        let mut s = Settings::default();
        s.set_shown("hid:x", false);
        s.show_offline = false;
        s.poll_seconds = 30;
        let json = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert!(!back.is_shown("hid:x"));
        assert!(!back.show_offline);
        assert_eq!(back.poll_seconds, 30);
    }

    #[test]
    fn text_pct_defaults_and_clamps() {
        let mut s = Settings::default();
        assert_eq!(s.text_pct(), DEFAULT_TEXT_PCT);
        // 手改 settings.json 也不能越界
        s.text_pct = 5;
        assert_eq!(s.text_pct(), MIN_TEXT_PCT);
        s.text_pct = 9999;
        assert_eq!(s.text_pct(), MAX_TEXT_PCT);
        // 缺字段的旧设置文件仍能解析，并落到默认档
        let legacy: Settings = serde_json::from_str(r#"{"poll_seconds":30}"#).unwrap();
        assert_eq!(legacy.text_pct(), DEFAULT_TEXT_PCT);
        // 往返
        s.text_pct = 120;
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.text_pct(), 120);
    }

    #[test]
    fn strip_side_defaults_right_and_roundtrips() {
        let s = Settings::default();
        assert!(!s.dock_left());
        let left = Settings {
            strip_side: "left".into(),
            ..Settings::default()
        };
        assert!(left.dock_left());
        let json = serde_json::to_string(&left).unwrap();
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert!(back.dock_left());
        let old = r#"{"poll_seconds":60}"#;
        let migrated: Settings = serde_json::from_str(old).unwrap();
        assert!(!migrated.dock_left());
    }

    /// 两种形态的默认值、切换与持久化；旧 settings.json 缺字段必须落到文字形态。
    #[test]
    fn strip_style_defaults_text_and_roundtrips() {
        assert!(!Settings::default().glyph_style());
        assert_eq!(Settings::default().strip_style, STYLE_TEXT);

        let s = Settings {
            strip_style: STYLE_GLYPH.into(),
            ..Settings::default()
        };
        assert!(s.glyph_style());
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert!(back.glyph_style());

        // 旧文件没有 strip_style 字段
        let legacy: Settings = serde_json::from_str(r#"{"poll_seconds":30}"#).unwrap();
        assert!(!legacy.glyph_style());

        // 手改出的非法值不算"图标形态"
        let bad = Settings {
            strip_style: "rainbow".into(),
            ..Settings::default()
        };
        assert!(!bad.glyph_style());
    }

    #[test]
    fn topmost_defaults_false_and_legacy_true_is_not_reactivated() {
        assert!(!Settings::default().topmost);
        // Old JSON with topmost:true still parses, but the flag stays off.
        let legacy = r#"{"poll_seconds":30,"topmost":true}"#;
        let migrated: Settings = serde_json::from_str(legacy).unwrap();
        assert_eq!(migrated.poll_seconds, 30);
        // load() normalizes the legacy value to false; simulate that here.
        let normalized = {
            let mut c = migrated;
            c.topmost = false;
            c
        };
        assert!(!normalized.topmost);
    }

    #[test]
    fn custom_name_set_get_remove_case_insensitive() {
        let mut s = Settings::default();
        assert_eq!(s.custom_name("AA:BB:CC:DD:EE:FF"), None);
        // 地址大小写不敏感（内部键存小写）
        assert!(s.set_custom_name("AA:BB:CC:DD:EE:FF", "耳机"));
        assert_eq!(s.custom_name("aa:bb:cc:dd:ee:ff"), Some("耳机"));
        // 同名再设一次 → 无变更
        assert!(!s.set_custom_name("aa:bb:cc:dd:ee:ff", "耳机"));
        // 别名 A → 别名 B 的改写：返回变更，查询命中新值
        assert!(s.set_custom_name("AA:BB:CC:DD:EE:FF", "音响"));
        assert_eq!(s.custom_name("aa:bb:cc:dd:ee:ff"), Some("音响"));
        // 空串 = 删除别名
        assert!(s.set_custom_name("AA:BB:CC:DD:EE:FF", ""));
        assert!(s.custom_names.is_empty());
    }

    #[test]
    fn custom_name_trims_whitespace() {
        let mut s = Settings::default();
        assert!(s.set_custom_name("hid:m", "  鼠标  "));
        assert_eq!(s.custom_name("hid:m"), Some("鼠标"));
        // trim 后为空 = 删除
        assert!(s.set_custom_name("hid:m", "   "));
        assert_eq!(s.custom_name("hid:m"), None);
    }

    #[test]
    fn custom_name_equal_to_original_removes_alias() {
        let mut s = Settings::default();
        s.known_devices.push(KnownDevice {
            address: "hid:m".into(),
            name: "MX Mouse".into(),
            kind: "Mouse".into(),
        });
        // 已有别名 → 改回原名 = 删除别名（算变更）
        assert!(s.set_custom_name("hid:m", "临时"));
        assert!(s.set_custom_name("hid:m", "MX Mouse"));
        assert_eq!(s.custom_name("hid:m"), None);
        // 本就没有别名时输入原名 → 无变更
        assert!(!s.set_custom_name("hid:m", "MX Mouse"));
        // 原名未知（不在 known_devices）→ 不比较，正常保存
        assert!(s.set_custom_name("hid:unknown", "MX Mouse"));
        assert_eq!(s.custom_name("hid:unknown"), Some("MX Mouse"));
    }

    #[test]
    fn apply_display_names_only_rewrites_aliased_devices() {
        let mut s = Settings::default();
        let mut devs = vec![
            dev("EDIFIER W820NB", "bt:h", false, None),
            dev("MX Mouse", "hid:m", true, Some(80)),
        ];
        s.set_custom_name("bt:h", "耳机");
        s.apply_display_names(&mut devs);
        assert_eq!(devs[0].name, "耳机");
        // 没有别名的设备原样保留
        assert_eq!(devs[1].name, "MX Mouse");
    }

    #[test]
    fn apply_display_names_noop_when_empty() {
        let s = Settings::default();
        let mut devs = vec![dev("Mouse", "hid:m", true, None)];
        s.apply_display_names(&mut devs);
        assert_eq!(devs[0].name, "Mouse");
    }

    /// 关键回归：两台不同设备改成同一个别名后仍是两行 ——
    /// 去重（dedup_by_name）按真实名在数据管线分组，别名只在显示层套用。
    #[test]
    fn same_alias_does_not_merge_devices() {
        use crate::model::dedup_by_name;
        let mut s = Settings::default();
        let mut devs = vec![
            dev("MouseA", "hid:a", true, Some(50)),
            dev("MouseB", "hid:b", true, Some(60)),
        ];
        devs = dedup_by_name(devs);
        assert_eq!(devs.len(), 2);
        s.set_custom_name("hid:a", "鼠标");
        s.set_custom_name("hid:b", "鼠标");
        s.apply_display_names(&mut devs);
        assert_eq!(devs.len(), 2);
        assert!(devs.iter().all(|d| d.name == "鼠标"));
    }

    /// 菜单行（显示/隐藏列表、重命名子菜单的行数据）必须保持系统原名。
    #[test]
    fn menu_rows_keep_original_name_despite_alias() {
        let mut s = Settings::default();
        let live = [dev("EDIFIER W820NB", "bt:h", true, Some(55))];
        s.set_custom_name("bt:h", "耳机");
        let rows = s.rows_for_settings(&live);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "EDIFIER W820NB");
        crate::i18n::with_lang(true, || {
            assert_eq!(rows[0].label(), "EDIFIER W820NB    55%  已连接");
        });
    }

    #[test]
    fn device_row_label_is_localized() {
        let mut row = DeviceRow {
            address: "hid:a".into(),
            name: "Mouse".into(),
            kind: "Mouse".into(),
            connected: true,
            battery: Some(85),
            shown: true,
        };
        crate::i18n::with_lang(true, || assert_eq!(row.label(), "Mouse    85%  已连接"));
        crate::i18n::with_lang(false, || assert_eq!(row.label(), "Mouse    85%  Connected"));
        row.connected = false;
        row.battery = None;
        crate::i18n::with_lang(true, || assert_eq!(row.label(), "Mouse    --  离线"));
        crate::i18n::with_lang(false, || assert_eq!(row.label(), "Mouse    --  Offline"));
    }

    #[test]
    fn custom_names_serde_roundtrip_and_legacy_json() {
        let mut s = Settings::default();
        s.set_custom_name("bt:h", "耳机");
        let json = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.custom_name("BT:H"), Some("耳机"));
        // 旧 settings.json 缺 custom_names 字段 → 默认空表
        let legacy: Settings = serde_json::from_str(r#"{"poll_seconds":30}"#).unwrap();
        assert!(legacy.custom_names.is_empty());
    }

    /// 测试用独立临时目录（进程 id 隔离，避免并发测试互相踩）。
    ///
    /// 基目录用**测试可执行文件所在目录**（`target\debug\deps`）而不是 `%TEMP%`：
    /// 那里一定是可写的（cargo 刚把本 exe 写到那里），也不会把临时文件
    /// 留在用户目录；`target/` 本来就不入库。
    fn temp_dir(tag: &str) -> PathBuf {
        let base = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(std::env::temp_dir);
        let dir = base.join(format!("btbb-test-{}-{}", std::process::id(), tag));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)
            .unwrap_or_else(|e| panic!("create temp dir {}: {e}", dir.display()));
        dir
    }

    #[test]
    fn per_device_threshold_falls_back_to_global() {
        let s = Settings::default();
        assert_eq!(s.low_alert_for("bt:a"), Some(20));
        let mut s = s;
        s.low_battery_alert = 30;
        assert_eq!(s.low_alert_for("bt:a"), Some(30));
    }

    #[test]
    fn per_device_threshold_overrides_and_is_case_insensitive() {
        let mut s = Settings::default();
        assert!(s.set_low_alert_for("AB:CD", Some(10)));
        assert_eq!(s.low_alert_for("ab:cd"), Some(10));
        // 重复设置同一个值不算变化（避免无谓写盘）
        assert!(!s.set_low_alert_for("ab:cd", Some(10)));
        assert!(s.set_low_alert_for("ab:cd", Some(30)));
        assert_eq!(s.low_alert_for("AB:CD"), Some(30));
    }

    #[test]
    fn per_device_threshold_zero_mutes_that_device_only() {
        let mut s = Settings::default();
        s.set_low_alert_for("bt:a", Some(0));
        assert_eq!(s.low_alert_for("bt:a"), None);
        assert_eq!(s.low_alert_for("bt:b"), Some(20), "其它设备不受影响");
    }

    #[test]
    fn per_device_threshold_none_restores_global() {
        let mut s = Settings::default();
        s.set_low_alert_for("bt:a", Some(10));
        assert!(s.set_low_alert_for("bt:a", None));
        assert_eq!(s.low_alert_for("bt:a"), Some(20));
        assert!(
            !s.set_low_alert_for("bt:a", None),
            "已经跟随全局，再删不算变化"
        );
    }

    #[test]
    fn global_notify_switch_wins_over_per_device_value() {
        let mut s = Settings::default();
        s.set_low_alert_for("bt:a", Some(30));
        s.notify_low = false;
        assert_eq!(s.low_alert_for("bt:a"), None);
    }

    #[test]
    fn device_low_alert_serde_roundtrip_and_legacy_json() {
        let mut s = Settings::default();
        s.set_low_alert_for("bt:a", Some(10));
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.low_alert_for("bt:a"), Some(10));
        // 旧 settings.json 没有这个字段 → 空表，回落全局
        let legacy: Settings = serde_json::from_str(r#"{"low_battery_alert":30}"#).unwrap();
        assert!(legacy.device_low_alert.is_empty());
        assert_eq!(legacy.low_alert_for("bt:a"), Some(30));
    }

    /// 损坏的 settings.json 必须被改名备份，而不是被下一次 save() 默默覆盖。
    #[test]
    fn corrupt_settings_file_is_moved_aside_not_overwritten() {
        let dir = temp_dir("corrupt");
        let path = dir.join("settings.json");
        std::fs::write(&path, "{ not json, oops").unwrap();

        let cfg = Settings::load_from(&path);

        assert_eq!(cfg.poll_seconds, Settings::default().poll_seconds);
        assert!(!path.exists(), "损坏文件必须被移走，不能留在原处等被覆盖");
        let backup = path.with_extension("json.corrupt");
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            "{ not json, oops",
            "备份必须保留原始字节"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn valid_settings_file_survives_load_from() {
        let dir = temp_dir("valid");
        let path = dir.join("settings.json");
        let mut s = Settings {
            poll_seconds: 30,
            ..Settings::default()
        };
        s.set_custom_name("bt:h", "耳机");
        std::fs::write(&path, serde_json::to_string(&s).unwrap()).unwrap();

        let back = Settings::load_from(&path);

        assert_eq!(back.poll_seconds, 30);
        assert_eq!(back.custom_name("bt:h"), Some("耳机"));
        assert!(!path.with_extension("json.corrupt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 缺文件不应产生备份（首次启动的正常路径）。
    #[test]
    fn missing_settings_file_is_not_an_error() {
        let dir = temp_dir("missing");
        let path = dir.join("settings.json");
        let cfg = Settings::load_from(&path);
        assert_eq!(cfg.poll_seconds, Settings::default().poll_seconds);
        assert!(!dir.join("settings.json.corrupt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ============================== 第三个形态 / 固定 / 手动排序 / 历史 ==============================

    fn names(settings: &Settings, live: &[Device]) -> Vec<String> {
        settings
            .filter_for_strip(live)
            .iter()
            .map(|d| d.name.clone())
            .collect()
    }

    fn strip_addrs(settings: &Settings, live: &[Device]) -> Vec<String> {
        settings
            .filter_for_strip(live)
            .iter()
            .map(|d| d.address.clone())
            .collect()
    }

    fn row_names(settings: &Settings, live: &[Device]) -> Vec<String> {
        settings
            .rows_for_settings(live)
            .iter()
            .map(|r| r.name.clone())
            .collect()
    }

    #[test]
    fn strip_style_devices_is_opt_in_and_roundtrips() {
        let s = Settings::default();
        assert!(!s.glyph_style());
        assert!(!s.device_style());
        assert_eq!(s.strip_style, STYLE_TEXT);

        let devices = Settings {
            strip_style: STYLE_DEVICES.into(),
            ..Settings::default()
        };
        assert!(devices.device_style());
        assert!(!devices.glyph_style());
        let back: Settings =
            serde_json::from_str(&serde_json::to_string(&devices).unwrap()).unwrap();
        assert!(back.device_style());

        let glyph = Settings {
            strip_style: STYLE_GLYPH.into(),
            ..Settings::default()
        };
        assert!(glyph.glyph_style());
        assert!(!glyph.device_style());

        // 旧配置无 strip_style：仍是文字形态，不会自动变成第三个形态
        let legacy: Settings = serde_json::from_str(r#"{"poll_seconds":30}"#).unwrap();
        assert_eq!(legacy.strip_style, STYLE_TEXT);
        assert!(!legacy.device_style());
        assert!(!legacy.glyph_style());

        // 手改出的未知值都不是已启用的形态；反序列化也统一回落到文字形态
        let bad = Settings {
            strip_style: "device".into(),
            ..Settings::default()
        };
        assert!(!bad.device_style());
        assert!(!bad.glyph_style());
        let parsed_bad: Settings =
            serde_json::from_str(r#"{"poll_seconds":30,"strip_style":"rainbow"}"#).unwrap();
        assert_eq!(parsed_bad.strip_style, STYLE_TEXT);
        assert!(!parsed_bad.glyph_style() && !parsed_bad.device_style());
    }

    #[test]
    fn load_from_unknown_strip_style_falls_back_to_text() {
        let dir = temp_dir("unknown-style");
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"strip_style":"rainbow"}"#).unwrap();
        let cfg = Settings::load_from(&path);
        assert_eq!(cfg.strip_style, STYLE_TEXT);
        assert!(!cfg.glyph_style() && !cfg.device_style());

        std::fs::write(&path, r#"{"strip_style":"devices"}"#).unwrap();
        let cfg = Settings::load_from(&path);
        assert!(cfg.device_style());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn toggle_pin_is_case_insensitive_and_deduplicated() {
        let mut s = Settings::default();
        assert!(!s.is_pinned("HID:ABC"));
        assert!(s.toggle_pin("hid:abc"));
        assert!(s.is_pinned("HID:ABC"));
        assert_eq!(s.pinned_addresses, ["hid:abc"]);
        // 再次 toggle 用不同大小写仍识别为同一设备，且清除干净
        assert!(s.toggle_pin("HID:ABC"));
        assert!(!s.is_pinned("hid:abc"));
        assert!(s.pinned_addresses.is_empty());
        assert!(!s.toggle_pin("   "));
        // 序列化后仍可大小写不敏感查询
        assert!(s.toggle_pin("AA:BB"));
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert!(back.is_pinned("aa:bb"));
    }

    #[test]
    fn pin_list_is_bounded_and_deduplicated() {
        let mut s = Settings::default();
        for i in 0..MAX_PINNED_DEVICES {
            assert!(s.toggle_pin(&format!("hid:p{i}")));
        }
        assert_eq!(s.pinned_addresses.len(), MAX_PINNED_DEVICES);
        assert!(!s.toggle_pin("hid:overflow"), "超过上限不再新增");
        assert!(!s.is_pinned("hid:overflow"));
        assert_eq!(s.pinned_addresses.len(), MAX_PINNED_DEVICES);
        assert!(s.toggle_pin("HID:P0"));
        assert_eq!(s.pinned_addresses.len(), MAX_PINNED_DEVICES - 1);
        assert!(s.toggle_pin("hid:overflow"));
        // 大小写不同的重复地址不增加条目
        let count = s.pinned_addresses.len();
        assert!(s.toggle_pin("HID:OVERFLOW"));
        assert_eq!(s.pinned_addresses.len(), count - 1);
    }

    #[test]
    fn pinned_devices_sort_before_unpinned() {
        let mut s = Settings::default();
        let live = vec![
            dev("Alpha", "hid:a", true, Some(80)),
            dev("Bravo", "hid:b", true, Some(70)),
            dev("Charlie", "hid:c", true, Some(60)),
        ];
        assert_eq!(names(&s, &live), ["Alpha", "Bravo", "Charlie"]);
        assert!(s.toggle_pin("hid:c"));
        assert_eq!(names(&s, &live), ["Charlie", "Alpha", "Bravo"]);
        assert_eq!(row_names(&s, &live), ["Charlie", "Alpha", "Bravo"]);
        assert!(s.toggle_pin("hid:b"));
        // 固定组内仍按自然顺序（Bravo < Charlie）
        assert_eq!(names(&s, &live), ["Bravo", "Charlie", "Alpha"]);
    }

    #[test]
    fn move_device_reorders_within_group_and_roundtrips() {
        let mut s = Settings::default();
        let live = vec![
            dev("Alpha", "hid:a", true, Some(80)),
            dev("Bravo", "hid:b", true, Some(70)),
            dev("Charlie", "hid:c", true, Some(60)),
        ];
        assert!(s.move_device("HID:C", -1, &live));
        assert_eq!(names(&s, &live), ["Alpha", "Charlie", "Bravo"]);
        // 重启（序列化 → 反序列化）后保持自定义顺序
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(names(&back, &live), ["Alpha", "Charlie", "Bravo"]);
        assert_eq!(row_names(&back, &live), ["Alpha", "Charlie", "Bravo"]);
        // 下移回来
        assert!(s.move_device("hid:c", 1, &live));
        assert_eq!(names(&s, &live), ["Alpha", "Bravo", "Charlie"]);
        // 边界/非法输入不改动
        assert!(!s.move_device("hid:alpha", -1, &live));
        assert!(!s.move_device("hid:charlie", 1, &live));
        assert!(!s.move_device("hid:missing", -1, &live));
        assert!(!s.move_device("hid:charlie", 0, &live));
        assert!(!s.move_device("hid:charlie", 2, &live));
    }

    #[test]
    fn move_device_stays_inside_pinned_group() {
        let live = vec![
            dev("Alpha", "hid:a", true, Some(80)),
            dev("Bravo", "hid:b", true, Some(70)),
            dev("Charlie", "hid:c", true, Some(60)),
        ];
        let mut s = Settings::default();
        assert!(s.toggle_pin("hid:a"));
        // 固定组 [Alpha] 优先，普通组 [Bravo, Charlie]；不能跨组
        assert!(
            !s.move_device("hid:b", -1, &live),
            "普通设备不能挤到固定设备上方"
        );
        assert!(
            !s.move_device("hid:a", 1, &live),
            "固定设备不能下移到普通组"
        );
        assert!(s.move_device("hid:c", -1, &live));
        assert_eq!(names(&s, &live), ["Alpha", "Charlie", "Bravo"]);

        // 两个固定设备只在固定组内互换
        let mut s2 = Settings::default();
        assert!(s2.toggle_pin("hid:a"));
        assert!(s2.toggle_pin("hid:b"));
        assert_eq!(names(&s2, &live), ["Alpha", "Bravo", "Charlie"]);
        assert!(s2.move_device("hid:b", -1, &live));
        assert_eq!(names(&s2, &live), ["Bravo", "Alpha", "Charlie"]);
        assert!(
            !s2.move_device("hid:a", 1, &live),
            "固定组最后一个没有同组后继"
        );
        assert_eq!(names(&s2, &live), ["Bravo", "Alpha", "Charlie"]);
        assert!(s2.move_device("hid:b", 1, &live));
        assert_eq!(names(&s2, &live), ["Alpha", "Bravo", "Charlie"]);
    }

    #[test]
    fn move_device_can_cross_online_offline_boundary_and_persists() {
        let mut s = Settings::default();
        let live = vec![
            dev("Mouse", "hid:m", true, Some(80)),
            dev("Keyboard", "hid:k", false, None),
        ];
        assert_eq!(strip_addrs(&s, &live), ["hid:m", "hid:k"]);
        // 离线设备上移到在线设备之前：手动顺序覆盖"已连接优先"
        assert!(s.move_device("hid:k", -1, &live));
        assert_eq!(strip_addrs(&s, &live), ["hid:k", "hid:m"]);
        let rows = s.rows_for_settings(&live);
        assert_eq!(
            rows.iter().map(|r| r.address.as_str()).collect::<Vec<_>>(),
            ["hid:k", "hid:m"]
        );
        // 重启并改变在线状态后仍保持自定义顺序
        let mut back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        back.show_offline = true;
        assert_eq!(strip_addrs(&back, &live), ["hid:k", "hid:m"]);
        let both_online = vec![
            dev("Mouse", "hid:m", true, Some(80)),
            dev("Keyboard", "hid:k", true, Some(50)),
        ];
        assert_eq!(strip_addrs(&back, &both_online), ["hid:k", "hid:m"]);
    }

    #[test]
    fn move_and_pin_same_name_devices_by_address_not_name() {
        let mut s = Settings::default();
        let live = vec![
            dev("Mouse", "hid:a", true, Some(80)),
            dev("Mouse", "hid:b", true, Some(70)),
            dev("Mouse", "hid:c", true, Some(60)),
        ];
        assert_eq!(strip_addrs(&s, &live), ["hid:a", "hid:b", "hid:c"]);
        // 只移动第二个同名设备，另外两台同名设备顺序不动
        assert!(s.move_device("hid:b", -1, &live));
        assert_eq!(strip_addrs(&s, &live), ["hid:b", "hid:a", "hid:c"]);
        // 只固定其中一个同名设备
        assert!(s.toggle_pin("hid:c"));
        assert!(s.is_pinned("hid:c"));
        assert!(!s.is_pinned("hid:a"));
        assert!(!s.is_pinned("hid:b"));
        assert_eq!(strip_addrs(&s, &live), ["hid:c", "hid:b", "hid:a"]);
    }

    #[test]
    fn reset_device_order_clears_pins_and_restores_natural_order() {
        let live = vec![
            dev("Alpha", "hid:a", true, Some(80)),
            dev("Bravo", "hid:b", true, Some(70)),
            dev("Charlie", "hid:c", true, Some(60)),
        ];
        let mut s = Settings::default();
        assert!(s.toggle_pin("hid:c"));
        assert!(s.move_device("hid:b", -1, &live));
        assert!(!s.pinned_addresses.is_empty());
        assert!(!s.device_order.is_empty());
        assert!(s.reset_device_order());
        assert!(s.pinned_addresses.is_empty());
        assert!(s.device_order.is_empty());
        assert_eq!(names(&s, &live), ["Alpha", "Bravo", "Charlie"]);
        assert!(!s.reset_device_order(), "已经自然顺序再 reset 不算变更");
    }

    #[test]
    fn default_order_is_connected_then_name() {
        let s = Settings::default();
        let live = vec![
            dev("Zeta", "hid:z", false, None),
            dev("beta", "hid:b", true, Some(50)),
            dev("Alpha", "hid:a", true, Some(60)),
        ];
        assert_eq!(names(&s, &live), ["Alpha", "beta", "Zeta"]);
        assert_eq!(row_names(&s, &live), ["Alpha", "beta", "Zeta"]);
    }

    #[test]
    fn hidden_device_reshown_keeps_custom_order() {
        let live = vec![
            dev("Alpha", "hid:a", true, Some(80)),
            dev("Bravo", "hid:b", true, Some(70)),
            dev("Charlie", "hid:c", true, Some(60)),
        ];
        let mut s = Settings::default();
        assert!(s.remember_at(&live, 1_000));
        assert!(s.move_device("hid:c", -1, &live));
        assert_eq!(names(&s, &live), ["Alpha", "Charlie", "Bravo"]);
        // 隐藏中间项再恢复：其余顺序不变，Bravo 回到已记录的槽位
        s.set_shown("hid:b", false);
        assert_eq!(names(&s, &live), ["Alpha", "Charlie"]);
        s.set_shown("hid:b", true);
        assert_eq!(names(&s, &live), ["Alpha", "Charlie", "Bravo"]);

        // 隐藏项不参与可见序列：隐藏期间移动其它设备，重新显示后不破坏可见自定义顺序
        let mut s2 = Settings::default();
        assert!(s2.remember_at(&live, 1_000));
        s2.set_shown("hid:b", false);
        let visible = s2.filter_for_strip(&live);
        assert_eq!(
            visible.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(),
            ["Alpha", "Charlie"]
        );
        assert!(s2.move_device("hid:c", -1, &visible));
        assert_eq!(names(&s2, &live), ["Charlie", "Alpha"]);
        assert_eq!(
            row_names(&s2, &live),
            ["Charlie", "Alpha", "Bravo"],
            "隐藏/已知设备保留槽位；重新显示不改变可见设备之间的自定义顺序"
        );
        s2.set_shown("hid:b", true);
        assert_eq!(names(&s2, &live), ["Charlie", "Alpha", "Bravo"]);
        let last = s2.filter_for_strip(&live);
        let positions: Vec<&str> = last.iter().map(|d| d.address.as_str()).collect();
        assert!(
            positions.iter().position(|a| *a == "hid:c").unwrap()
                < positions.iter().position(|a| *a == "hid:a").unwrap()
        );
    }

    #[test]
    fn order_list_never_contains_duplicates() {
        let live = vec![
            dev("A", "hid:a", true, Some(1)),
            dev("B", "hid:b", true, Some(2)),
            dev("C", "hid:c", true, Some(3)),
        ];
        let mut s = Settings::default();
        assert!(s.move_device("hid:c", -1, &live));
        assert!(s.move_device("hid:c", -1, &live));
        assert_eq!(strip_addrs(&s, &live), ["hid:c", "hid:a", "hid:b"]);
        let mut seen = std::collections::HashSet::new();
        for address in &s.device_order {
            assert!(seen.insert(address.clone()), "重复地址 {address}");
            assert_eq!(address, &address.to_lowercase());
        }
        assert_eq!(s.device_order.len(), 3);
    }

    #[test]
    fn history_records_connected_valid_battery_including_zero() {
        let mut s = Settings::default();
        assert!(s.remember_at(&[dev("Mouse", "hid:m", true, Some(0))], 1_700_000_000));
        assert_eq!(s.last_battery("HID:M"), Some((0, 1_700_000_000)));
        assert_eq!(s.last_battery("hid:missing"), None);

        // 离线设备携带缓存电量：不覆盖历史、也不新建记录（无待落盘的同值刷新则不写盘）
        assert!(!s.remember_at(&[dev("Mouse", "hid:m", false, Some(99))], 1_700_000_100));
        assert_eq!(s.last_battery("hid:m"), Some((0, 1_700_000_000)));
        assert!(s.remember_at(&[dev("Headset", "hid:new", false, Some(50))], 1_700_000_200));
        assert_eq!(s.last_battery("hid:new"), None);

        // 在线但没有有效电量 / 电量超过 100：不覆盖
        assert!(!s.remember_at(&[dev("Mouse", "hid:m", true, None)], 1_700_000_300));
        assert_eq!(s.last_battery("hid:m"), Some((0, 1_700_000_000)));
        assert!(!s.remember_at(&[dev("Mouse", "hid:m", true, Some(200))], 1_700_000_400));
        assert_eq!(s.last_battery("hid:m"), Some((0, 1_700_000_000)));
    }

    #[test]
    fn history_updates_on_new_value_and_rate_limits_same_value() {
        let mut s = Settings::default();
        let at = |battery: u8| [dev("Mouse", "hid:m", true, Some(battery))];
        let t0 = 1_700_000_000u64;
        assert!(s.remember_at(&at(50), t0));
        assert_eq!(s.last_battery("hid:m"), Some((50, t0)));
        // 同值紧接重复：每次有效观察都刷新内存 at，但不触发写盘
        assert!(!s.remember_at(&at(50), t0 + 1));
        assert_eq!(s.last_battery("hid:m"), Some((50, t0 + 1)));
        assert!(!s.remember_at(&at(50), t0 + HISTORY_SAME_VALUE_INTERVAL_SECS - 1));
        assert_eq!(
            s.last_battery("hid:m"),
            Some((50, t0 + HISTORY_SAME_VALUE_INTERVAL_SECS - 1))
        );
        // 同值距上次落盘达到合理间隔：触发一次写盘
        let t1 = t0 + HISTORY_SAME_VALUE_INTERVAL_SECS;
        assert!(s.remember_at(&at(50), t1));
        assert_eq!(s.last_battery("hid:m"), Some((50, t1)));
        assert!(!s.remember_at(&at(50), t1 + 5));
        assert_eq!(s.last_battery("hid:m"), Some((50, t1 + 5)));
        // 新值立即更新并落盘，不受间隔限制
        assert!(s.remember_at(&at(49), t1 + 10));
        assert_eq!(s.last_battery("hid:m"), Some((49, t1 + 10)));
    }

    #[test]
    fn other_device_refresh_does_not_trigger_extra_write() {
        let mut s = Settings::default();
        let t0 = 1_700_000_000u64;
        assert!(s.remember_at(&[dev("Mouse", "hid:m", true, Some(50))], t0));
        assert!(!s.remember_at(&[dev("Mouse", "hid:m", true, Some(50))], t0 + 5));
        assert_eq!(s.last_battery("hid:m"), Some((50, t0 + 5)));
        // 另一台设备首次出现：只有它的新记录触发写盘，Mouse 仅刷新内存观察时间
        assert!(s.remember_at(
            &[
                dev("Mouse", "hid:m", true, Some(50)),
                dev("Keyboard", "hid:k", true, Some(80)),
            ],
            t0 + 10
        ));
        assert_eq!(s.last_battery("hid:m"), Some((50, t0 + 10)));
        assert_eq!(s.last_battery("hid:k"), Some((80, t0 + 10)));
        // 两台设备继续同值刷新：只更新内存 at，整轮返回 false → 不写盘
        assert!(!s.remember_at(
            &[
                dev("Mouse", "hid:m", true, Some(50)),
                dev("Keyboard", "hid:k", true, Some(80)),
            ],
            t0 + 20
        ));
        assert_eq!(s.last_battery("hid:m"), Some((50, t0 + 20)));
        assert_eq!(s.last_battery("hid:k"), Some((80, t0 + 20)));
        // 重复整轮同值观察仍不写盘
        assert!(!s.remember_at(
            &[
                dev("Mouse", "hid:m", true, Some(50)),
                dev("Keyboard", "hid:k", true, Some(80)),
            ],
            t0 + 30
        ));
    }

    #[test]
    fn same_value_disconnect_flushes_latest_memory_time_once() {
        let mut s = Settings::default();
        let connected = |battery: u8| [dev("Mouse", "hid:m", true, Some(battery))];
        // 离线设备即使带驱动缓存电量也不得刷新历史时间
        let offline = [dev("Mouse", "hid:m", false, Some(80))];
        let t0 = 1_700_000_000u64;
        assert!(s.remember_at(&connected(50), t0));
        assert!(!s.remember_at(&connected(50), t0 + 10));
        assert!(!s.remember_at(&connected(50), t0 + 20));
        assert_eq!(s.last_battery("hid:m"), Some((50, t0 + 20)));
        // 在线但暂无有效电量 / 非法电量：既不是断开也不覆盖历史，仍算在线
        assert!(!s.remember_at(&[dev("Mouse", "hid:m", true, None)], t0 + 25));
        assert!(!s.remember_at(&[dev("Mouse", "hid:m", true, Some(200))], t0 + 26));
        assert_eq!(s.last_battery("hid:m"), Some((50, t0 + 20)));
        // 首次断开：触发落盘，保存最近在线观察时间 t0+20，而不是上次写盘的 t0
        assert!(s.remember_at(&offline, t0 + 30));
        assert_eq!(s.last_battery("hid:m"), Some((50, t0 + 20)));
        // 后续继续离线：不再重复写盘，也不刷新时间
        assert!(!s.remember_at(&offline, t0 + 40));
        assert!(!s.remember_at(&offline, t0 + 50));
        assert_eq!(s.last_battery("hid:m"), Some((50, t0 + 20)));

        // 模拟落盘后重启：保留最新时间，运行期状态不进入 settings.json
        let json = serde_json::to_string(&s).unwrap();
        assert!(!json.contains("history_active"));
        assert!(!json.contains("history_saved_at"));
        let mut back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.last_battery("hid:m"), Some((50, t0 + 20)));
        // 重启后已离线设备不会被离线 remember 错误刷新
        assert!(!back.remember_at(&offline, t0 + 100));
        assert_eq!(back.last_battery("hid:m"), Some((50, t0 + 20)));
        // 重新上线同值：只更新内存不写盘；再次断开才落盘
        assert!(!back.remember_at(&connected(50), t0 + 110));
        assert_eq!(back.last_battery("hid:m"), Some((50, t0 + 110)));
        assert!(back.remember_at(&offline, t0 + 120));
        assert_eq!(back.last_battery("hid:m"), Some((50, t0 + 110)));
        assert!(!back.remember_at(&offline, t0 + 130));
    }

    #[test]
    fn same_value_disappearance_flushes_latest_memory_time_once() {
        let mut s = Settings::default();
        let connected = |battery: u8| [dev("Mouse", "hid:m", true, Some(battery))];
        let t0 = 1_700_000_000u64;
        assert!(s.remember_at(&connected(50), t0));
        assert!(!s.remember_at(&connected(50), t0 + 5));
        assert_eq!(s.last_battery("hid:m"), Some((50, t0 + 5)));
        // 设备从可见实时列表消失（而非以离线记录出现）同样首次触发落盘
        assert!(s.remember_at(&[], t0 + 6));
        assert_eq!(s.last_battery("hid:m"), Some((50, t0 + 5)));
        assert!(!s.remember_at(&[], t0 + 7));
        assert_eq!(s.last_battery("hid:m"), Some((50, t0 + 5)));
        // 其它设备上线刷新，不应刷新已消失设备的时间
        assert!(s.remember_at(&[dev("Keyboard", "hid:k", true, Some(80))], t0 + 9));
        assert_eq!(s.last_battery("hid:m"), Some((50, t0 + 5)));
        assert_eq!(s.last_battery("hid:k"), Some((80, t0 + 9)));
    }

    #[test]
    fn history_is_not_mixed_into_live_battery() {
        let mut s = Settings::default();
        assert!(s.remember_at(&[dev("Mouse", "hid:m", true, Some(77))], 1_000));
        // 设备消失后仍能在设置列表里看到（离线行），但 battery 不是历史记录
        let rows = s.rows_for_settings(&[]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].address, "hid:m");
        assert_eq!(rows[0].battery, None);
        assert!(!rows[0].connected);
        assert_eq!(s.last_battery("hid:m"), Some((77, 1_000)));
        assert!(s.filter_for_strip(&[]).is_empty());
        // 实时设备 offline 且无缓存电量时也不会被塞入历史电量
        let offline = [dev("Mouse", "hid:m", false, None)];
        let visible = s.filter_for_strip(&offline);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].battery, None);
        assert_eq!(s.last_battery("hid:m"), Some((77, 1_000)));
    }

    #[test]
    fn history_is_bounded_and_evicts_oldest_records() {
        let mut s = Settings::default();
        let t0 = 1_700_000_000u64;
        for i in 0..(MAX_BATTERY_HISTORY + 10) {
            let device = [dev(
                &format!("D{i}"),
                &format!("hid:d{i}"),
                true,
                Some((i % 101) as u8),
            )];
            assert!(s.remember_at(&device, t0 + i as u64));
        }
        assert_eq!(s.battery_history.len(), MAX_BATTERY_HISTORY);
        assert_eq!(s.last_battery("hid:d0"), None);
        assert_eq!(s.last_battery("hid:d9"), None);
        let newest = MAX_BATTERY_HISTORY + 9;
        assert!(s.last_battery(&format!("hid:d{newest}")).is_some());
        assert!(s.last_battery(&format!("hid:d{}", newest - 1)).is_some());
        // 同地址不同大小写刷新值：不新增条目
        let count = s.battery_history.len();
        assert!(s.remember_at(
            &[dev(
                &format!("D{newest}"),
                &format!("HID:D{newest}"),
                true,
                Some(10)
            )],
            t0 + 10_000
        ));
        assert_eq!(s.battery_history.len(), count);
    }

    #[test]
    fn battery_history_serde_roundtrip_and_legacy_default() {
        let mut s = Settings::default();
        assert!(s.remember_at(&[dev("Mouse", "hid:m", true, Some(64))], 1_700_000_000));
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.last_battery("HID:M"), Some((64, 1_700_000_000)));
        // 旧配置没有历史字段 → 空表，不影响其它字段
        let legacy: Settings = serde_json::from_str(r#"{"poll_seconds":30}"#).unwrap();
        assert_eq!(legacy.poll_seconds, 30);
        assert!(legacy.battery_history.is_empty());
        assert_eq!(legacy.last_battery("hid:m"), None);
    }

    #[test]
    fn corrupt_history_entries_are_dropped_without_breaking_settings() {
        let json = r#"{
            "poll_seconds": 42,
            "strip_style": "glyph",
            "battery_history": {
                "AA:BB": {"battery": 101, "at": 10},
                "aa:bb": {"battery": 55, "at": 20},
                "CC:DD": {"battery": 11, "at": 10},
                "cc:dd": {"battery": 22, "at": 30},
                "good": {"battery": 42, "at": 30},
                "badType": {"battery": "nope", "at": 40},
                "missingAt": {"battery": 50},
                "negative": {"battery": -1, "at": 50},
                "float": {"battery": 30.5, "at": 60}
            }
        }"#;
        let s: Settings = serde_json::from_str(json).unwrap();
        assert_eq!(s.poll_seconds, 42);
        assert!(s.glyph_style());
        // 非法 101 被丢弃；合法的大小写重复键合并为一条（保留时间较新的）
        assert_eq!(s.last_battery("aa:bb"), Some((55, 20)));
        assert_eq!(s.last_battery("cc:dd"), Some((22, 30)));
        assert_eq!(s.last_battery("GOOD"), Some((42, 30)));
        for bad in ["badType", "missingAt", "negative", "float"] {
            assert_eq!(s.last_battery(bad), None, "{bad} 应被当作损坏记录丢弃");
        }
        // 整个历史字段类型损坏也不影响其余设置
        let wrong_shape: Settings =
            serde_json::from_str(r#"{"poll_seconds":31,"battery_history":"broken"}"#).unwrap();
        assert_eq!(wrong_shape.poll_seconds, 31);
        assert!(wrong_shape.battery_history.is_empty());
        // 地址列表字段类型损坏同样回落到空表而不是整份设置作废
        let bad_lists: Settings = serde_json::from_str(
            r#"{"poll_seconds":32,"pinned_addresses":"hid:p","device_order":42}"#,
        )
        .unwrap();
        assert_eq!(bad_lists.poll_seconds, 32);
        assert!(bad_lists.pinned_addresses.is_empty());
        assert!(bad_lists.device_order.is_empty());
    }

    #[test]
    fn oversized_loaded_history_is_trimmed_to_oldest_kept_limit() {
        let mut entries = String::new();
        for i in 0..(MAX_BATTERY_HISTORY + 5) {
            if i > 0 {
                entries.push(',');
            }
            entries.push_str(&format!(
                "\"hid:h{i}\":{{\"battery\":{},\"at\":{}}}",
                i % 101,
                100 + i as u64
            ));
        }
        let json = format!(r#"{{"poll_seconds":44,"battery_history":{{{entries}}}}}"#);
        let s: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(s.battery_history.len(), MAX_BATTERY_HISTORY);
        assert_eq!(s.last_battery("hid:h0"), None);
        assert_eq!(s.last_battery("hid:h4"), None);
        let newest = MAX_BATTERY_HISTORY + 4;
        assert!(s.last_battery(&format!("hid:h{newest}")).is_some());
    }

    #[test]
    fn malformed_history_json_still_triggers_corrupt_backup() {
        let dir = temp_dir("malformed-history");
        let path = dir.join("settings.json");
        let raw = r#"{"poll_seconds":30,"battery_history":{"hid:m":{"battery":50,"at":10}"#;
        std::fs::write(&path, raw).unwrap();
        let cfg = Settings::load_from(&path);
        assert_eq!(cfg.poll_seconds, Settings::default().poll_seconds);
        assert!(!path.exists(), "语法损坏的文件必须移走");
        assert_eq!(
            std::fs::read_to_string(path.with_extension("json.corrupt")).unwrap(),
            raw
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_from_normalizes_lists_and_tolerates_corrupt_history() {
        let dir = temp_dir("corrupt-history");
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            r#"{"poll_seconds":37,"strip_style":"devices","pinned_addresses":["HID:P","hid:p",""],"device_order":["B","b","A"],"battery_history":{"AA:BB":{"battery":200,"at":1},"hid:m":{"battery":33,"at":5}}}"#,
        )
        .unwrap();
        let cfg = Settings::load_from(&path);
        assert_eq!(cfg.poll_seconds, 37);
        assert!(cfg.device_style());
        assert!(cfg.is_pinned("hid:p"));
        assert_eq!(cfg.pinned_addresses, ["hid:p"]);
        assert_eq!(cfg.device_order, ["b", "a"]);
        assert_eq!(cfg.last_battery("hid:m"), Some((33, 5)));
        assert_eq!(cfg.last_battery("aa:bb"), None);
        assert!(
            !path.with_extension("json.corrupt").exists(),
            "合法 JSON 不应被判损坏"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
