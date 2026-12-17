//! Data model shared between the reader, the strip UI and the tray.

use std::collections::HashSet;

use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct Device {
    pub name: String,
    pub address: String,
    pub is_le: bool,
    pub connected: bool,
    /// Battery 0..=100 when the device exposes the GATT Battery Service.
    pub battery: Option<u8>,
    /// "ok" | "no-battery" | "offline"
    pub status: &'static str,
    /// "Mouse" / "Keyboard" / "Headset" / "Gamepad" / "Pen" / "Trackpad" / "Unknown"
    pub kind: &'static str,
}

impl Device {
    /// A disconnected device can still carry a cached value from its driver.
    pub fn current_battery(&self) -> Option<u8> {
        self.battery.filter(|&v| self.connected && v <= 100)
    }

    pub fn status_text(&self) -> String {
        match self.current_battery() {
            Some(v) => format!("{v}%"),
            None if self.connected => {
                crate::i18n::tr("已连接，暂无电量数据", "Connected, no battery data").into()
            }
            None => crate::i18n::tr("已离线", "Offline").into(),
        }
    }

    pub fn hover_text(&self) -> String {
        let name = self.name.trim();
        let name = if name.is_empty() {
            crate::i18n::tr("未命名设备", "Unnamed device")
        } else {
            name
        };
        format!("{} · {}", short_name(name), self.status_text())
    }
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub devices: Vec<Device>,
    #[allow(dead_code)]
    pub scanned_at_ms: u64,
    pub has_connected: bool,
}

#[allow(dead_code)]
impl Snapshot {
    pub fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }
    pub fn any_connected(&self) -> bool {
        self.devices.iter().any(|d| d.connected)
    }
    pub fn status_summary(&self) -> String {
        if self.devices.is_empty() {
            return crate::i18n::tr("无设备", "No devices").to_string();
        }
        // Shell's szTip holds 127 UTF-16 code units plus the terminator.
        // Keep complete rows and reserve room for the omitted device count.
        let mut tip = String::new();
        for (i, device) in self.devices.iter().enumerate() {
            let line = device.hover_text();
            let remaining = self.devices.len() - i - 1;
            let reserve = if remaining == 0 {
                0
            } else {
                2 + remaining.to_string().len()
            };
            if tip.encode_utf16().count()
                + usize::from(i > 0)
                + line.encode_utf16().count()
                + reserve
                > 127
            {
                tip.push_str(&format!("\n+{}", remaining + 1));
                break;
            }
            if i > 0 {
                tip.push('\n');
            }
            tip.push_str(&line);
        }
        tip
    }
}

pub fn short_name(name: &str) -> String {
    let n = name.trim();
    const MAX: usize = 22;
    if n.chars().count() <= MAX {
        n.to_string()
    } else {
        let mut s: String = n.chars().take(MAX).collect();
        s.push('…');
        s
    }
}

fn name_key(name: &str) -> String {
    name.to_lowercase()
        .replace("键盘", "")
        .replace("鼠标", "")
        .replace("keyboard", "")
        .replace("mouse", "")
        .replace("2.4g", "")
        .replace("有线", "")
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_')
        .collect()
}

fn device_rank(d: &Device) -> (u8, u8, u8) {
    (
        u8::from(d.connected),
        u8::from(d.battery.is_some()),
        u8::from(d.address.to_ascii_lowercase().starts_with("hid:")),
    )
}

/// Collapse USB + Bluetooth copies of the same peripheral into one row.
/// A name group holding two or more distinct Bluetooth MACs is two physical
/// devices that happen to share a name (e.g. two identical mice) — those rows
/// are kept separate instead of being folded into one.
pub fn dedup_by_name(devs: Vec<Device>) -> Vec<Device> {
    // 1) group by name key, remembering insertion order
    let mut order: Vec<String> = Vec::new();
    let mut groups: std::collections::HashMap<String, Vec<Device>> =
        std::collections::HashMap::new();
    for d in devs {
        let mut key = name_key(&d.name);
        if key.is_empty() {
            key = d.address.to_ascii_lowercase();
        }
        if !groups.contains_key(&key) {
            order.push(key.clone());
        }
        groups.entry(key).or_default().push(d);
    }

    let mut out: Vec<Device> = Vec::new();
    for key in order {
        let Some(members) = groups.remove(&key) else {
            continue;
        };
        let bt_macs: HashSet<String> = members
            .iter()
            .filter(|d| !d.address.to_ascii_lowercase().starts_with("hid:"))
            .map(|d| d.address.to_ascii_lowercase())
            .collect();
        if bt_macs.len() >= 2 {
            // Several same-name physical devices: keep every row.
            out.extend(members);
        } else {
            // One physical device (possibly with a hid/USB copy): keep the best.
            if let Some(best) = members
                .into_iter()
                .max_by(|a, b| device_rank(a).cmp(&device_rank(b)))
            {
                out.push(best);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(name: &str, addr: &str, connected: bool, battery: Option<u8>) -> Device {
        Device {
            name: name.into(),
            address: addr.into(),
            is_le: !addr.starts_with("hid:"),
            connected,
            battery,
            status: "ok",
            kind: "Keyboard",
        }
    }

    #[test]
    fn hover_text_follows_language_and_keeps_device_name() {
        crate::i18n::with_lang(true, || {
            assert_eq!(d("耳机", "A", true, Some(0)).hover_text(), "耳机 · 0%");
            assert_eq!(
                d("鼠标", "B", true, None).hover_text(),
                "鼠标 · 已连接，暂无电量数据"
            );
            assert_eq!(
                d("手柄", "C", false, Some(80)).hover_text(),
                "手柄 · 已离线"
            );
            assert_eq!(d(" ", "D", false, None).hover_text(), "未命名设备 · 已离线");
        });
        crate::i18n::with_lang(false, || {
            // 用户/驱动给的设备原名即使在英文模式下也原样保留。
            assert_eq!(d("耳机", "A", true, Some(0)).hover_text(), "耳机 · 0%");
            assert_eq!(
                d("鼠标", "B", true, None).hover_text(),
                "鼠标 · Connected, no battery data"
            );
            assert_eq!(
                d("手柄", "C", false, Some(80)).hover_text(),
                "手柄 · Offline"
            );
            assert_eq!(
                d(" ", "D", false, None).hover_text(),
                "Unnamed device · Offline"
            );
        });
    }

    #[test]
    fn tray_summary_empty_text_follows_language() {
        let snap = Snapshot::default();
        assert_eq!(
            crate::i18n::with_lang(true, || snap.status_summary()),
            "无设备"
        );
        assert_eq!(
            crate::i18n::with_lang(false, || snap.status_summary()),
            "No devices"
        );
    }

    #[test]
    fn tray_summary_keeps_whole_rows_within_shell_limit() {
        let snap = Snapshot {
            devices: vec![d(&"🎧".repeat(30), "A", true, Some(85)); 12],
            ..Snapshot::default()
        };
        let tip = snap.status_summary();
        assert!(tip.encode_utf16().count() <= 127);
        assert!(tip.ends_with("85%\n+10"));
    }

    /// 两种语言下都只保留完整行，且总长度按 UTF-16 码元计不超过 Shell 的 127；
    /// 省略计数与实际被省略的行数一致（含英文长状态文案与代理对设备名）。
    #[test]
    fn tray_summary_respects_utf16_limit_in_both_languages() {
        for zh in [true, false] {
            crate::i18n::with_lang(zh, || {
                for n in 1..=30usize {
                    for width in [1usize, 7, 22] {
                        let make = |i: usize| Device {
                            name: format!("{}🎧{i}", "A".repeat(width)),
                            address: format!("ADDR{i}"),
                            is_le: true,
                            connected: true,
                            battery: if i.is_multiple_of(3) { Some(85) } else { None },
                            status: "ok",
                            kind: "Headset",
                        };
                        let snap = Snapshot {
                            devices: (0..n).map(make).collect(),
                            ..Snapshot::default()
                        };
                        let tip = snap.status_summary();
                        assert!(
                            tip.encode_utf16().count() <= 127,
                            "zh={zh} n={n} width={width} len={}",
                            tip.encode_utf16().count()
                        );
                        let rows: Vec<&str> = tip.split('\n').collect();
                        let (last, shown) = rows.split_last().unwrap();
                        let shown_rows = if last.starts_with('+') {
                            shown
                        } else {
                            &rows[..]
                        };
                        for (i, row) in shown_rows.iter().enumerate() {
                            assert_eq!(*row, snap.devices[i].hover_text(), "整行保留，不截断");
                        }
                        if let Some(rest) = last.strip_prefix('+') {
                            let omitted: usize = rest.parse().unwrap();
                            assert_eq!(shown_rows.len() + omitted, n);
                        } else {
                            assert_eq!(shown_rows.len(), n);
                        }
                    }
                }
            });
        }
    }

    #[test]
    fn dedup_keeps_live_hid_over_bluetooth_copy() {
        let out = dedup_by_name(vec![
            d("前行者 X87", "AA:BB:CC:DD:EE:FF", false, None),
            d("前行者 X87", "hid:0C45:FEFE:Keyboard", true, Some(17)),
        ]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].address, "hid:0C45:FEFE:Keyboard");
        assert_eq!(out[0].battery, Some(17));
    }

    #[test]
    fn dedup_strips_24g_and_wired_suffix() {
        let out = dedup_by_name(vec![
            d("前行者 X87", "AA:BB:CC:DD:EE:FF", false, None),
            d("前行者 X87 2.4G", "hid:0C45:FEFE:Keyboard", true, Some(17)),
        ]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].address, "hid:0C45:FEFE:Keyboard");
        let out2 = dedup_by_name(vec![
            d("前行者 X87 有线", "hid:0C45:FEFE:Keyboard", true, None),
            d("前行者 X87 2.4G", "AA:BB:CC:DD:EE:FF", false, Some(10)),
        ]);
        assert_eq!(out2.len(), 1);
        assert_eq!(out2[0].address, "hid:0C45:FEFE:Keyboard");
    }
}
