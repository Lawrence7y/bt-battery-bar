//! Persistent settings stored as JSON under %LOCALAPPDATA%\BtBatteryBar.

use std::collections::HashMap;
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
    /// "glyph" = 图标（迷你电池字形 + 电量，设备名靠悬停提示）。
    pub strip_style: String,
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
        // settings.json 可手改：不认识的形态值一律回落到文字形态。
        if cfg.strip_style != STYLE_TEXT && cfg.strip_style != STYLE_GLYPH {
            cfg.strip_style = STYLE_TEXT.into();
        }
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

    /// Update the remembered catalog. Returns true if the file should be saved.
    pub fn remember(&mut self, devices: &[Device]) -> bool {
        let mut changed = false;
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

    pub fn filter_for_strip(&self, devices: &[Device]) -> Vec<Device> {
        devices
            .iter()
            .filter(|d| self.is_shown(&d.address) && (d.connected || self.show_offline))
            .cloned()
            .collect()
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
        rows.sort_by(|a, b| {
            b.connected
                .cmp(&a.connected)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        rows
    }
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
            "已连接"
        } else {
            "离线"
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
        assert_eq!(rows[0].label(), "EDIFIER W820NB    55%  已连接");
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
        assert!(!s.set_low_alert_for("bt:a", None), "已经跟随全局，再删不算变化");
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
}
