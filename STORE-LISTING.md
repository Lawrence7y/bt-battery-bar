# BtBatteryBar — Microsoft Store 一览文案 / Store Listing Content

> 语言：英语(美国) en-us（如需简体中文一览，中文版附后）

---

## Description（说明）

**BtBatteryBar — see every device battery right on your taskbar.**

BtBatteryBar is a lightweight Windows utility that embeds a mini battery bar directly into your taskbar, showing real-time battery levels of your connected Bluetooth and 2.4G devices — mice, keyboards, headsets, controllers and more.

⭐ **Highlights**
- **Truly embedded in the taskbar** — sits next to the clock as a native part of the taskbar (not a floating overlay), automatically follows taskbar position/size/DPI, and survives Explorer restarts.
- **Broad device support** — reads the standard Bluetooth GATT Battery Service (0x180F), Logitech HID++ (Unifying/Lightspeed/receivers/wired), plus common 2.4G dongle protocols (Compx/ATK/Sonix & more) via plain system APIs. No extra drivers needed.
- **Fast & event-driven** — connect/disconnect detected within ~1–2 seconds via system events; devices that support push notifications update instantly through GATT Notify.
- **Feather-light** — single ~0.6 MB native executable, no Electron, no WebView; around 9 MB private memory (~30 MB working set).
- **Color-coded at a glance** — neutral when healthy, brick-red at or below your low-battery threshold, grey when offline, with tray bubble alerts.
- **Three compact styles** — name + battery (default), battery glyph, or device-icon outlines (mouse / keyboard / headset / gamepad), switchable from the menu.
- **Device details panel** — click the "+n" pill or "Device details…" for a Fluent card with every device, per-device battery bar, offline history, pinning and manual reordering.
- **Per-device custom names & thresholds** — give any device a short alias; set a separate low-battery threshold (or mute) per device.
- **Automatic Chinese / English UI** — follows the current Windows display language.
- **Full-screen friendly** — when embedded it never covers your games or videos; even in fallback floating mode it auto-hides during full-screen apps.

Perfect for anyone who has ever had a wireless mouse die mid-meeting. Pair your devices in Windows Bluetooth settings, run BtBatteryBar, and never guess a battery level again.

---

## What's new in this version（此版本的新增功能）

Version 0.1.4

- **Three strip styles** — name + battery, battery glyph, and device-icon outlines (mouse / keyboard / headset / gamepad / pen / trackpad), saved as `strip_style` in `settings.json`
- **Device details panel** — Fluent card listing every device with battery bar, status line and last-seen offline history; scrollable, Esc / focus-loss closes it
- **Pin and manual reordering** — pin devices to the front, move up / down within a group; persisted in `settings.json`
- **Offline battery history** — remembers each device's last valid online reading and shows "last 65% · 5 min ago" in the panel and hover tooltips
- **Per-device low-battery thresholds** — follow global, 10% / 20% / 30%, or muted per device
- **Automatic Chinese / English UI** based on the Windows display language
- **New 2.4G headset receivers** — SteelSeries Arctis 7 (2019), Corsair Void / Void Pro / Void Elite Wireless, HyperX Cloud III S Wireless (read-only queries; see docs/RECEIVERS.md)
- **Fixes** — right-click on a device cell opens a per-device menu; clicking a row in the details panel hides that device; keyboard access to the tray icon; stale subscriptions and caches are cleared on reconnect; underflow-safe `Instant` arithmetic on fresh boots

---

## Product features（产品功能，每条 ≤100 字符左右）

1. Real-time battery levels for Bluetooth & 2.4G devices on your taskbar
2. Truly embedded next to the clock — not a floating overlay
3. Supports GATT Battery Service, Logitech HID++ and common 2.4G protocols
4. Event-driven updates: devices appear within seconds of connecting
5. Three styles: name + battery, battery glyph, or device icons
6. Low-battery tray notifications (global and per-device thresholds)
7. Adjustable polling interval: 10 s / 30 s / 1 min / 5 min
8. Device details panel with offline battery history
9. Pin devices and reorder them manually
10. Custom short names for any device
11. Survives Explorer restarts with automatic re-embedding
12. Automatic Chinese / English UI following Windows
13. Extremely lightweight: ~0.6 MB binary, ~9 MB private memory
14. Autostart with Windows, dark & light taskbar aware, demo mode, debug CLI

---

## Short title（短标题）

BtBatteryBar

## Short description（简短描述）

See battery levels of your Bluetooth & 2.4G mouse, keyboard and headset right on the Windows taskbar.

## Keywords（关键字，最多 7 个）

bluetooth, battery, taskbar, mouse, keyboard, headset, 2.4G

## Copyright and trademark info（版权和商标信息）

Copyright © 2025 Lawrence7YY. All rights reserved.

---

# 简体中文（zh-CN）一览

## 说明

**BtBatteryBar —— 在任务栏上直接查看所有设备电量。**

BtBatteryBar 是一款轻量级 Windows 工具，它在任务栏内部嵌入一条迷你电量条，实时显示已连接的蓝牙和 2.4G 设备（鼠标、键盘、耳机、手柄等）的剩余电量。

⭐ **特色**
- **真正嵌入任务栏**：紧挨时钟显示，是任务栏的一部分（非悬浮窗），自动跟随任务栏位置/尺寸/DPI，Explorer 重启后自动恢复。
- **广泛设备支持**：标准蓝牙 GATT 电池服务、罗技 HID++（Unifying/Lightspeed/接收器/有线）、常见 2.4G 接收器协议（Compx/ATK/Sonix 等），纯系统 API，无需驱动。
- **事件驱动、刷新快**：设备连接/断开约 1–2 秒内显示；支持推送的设备电量即时更新。
- **极致轻量**：单文件约 0.6 MB 原生程序，无运行时依赖，私有内存约 9 MB（工作集约 30 MB）。
- **颜色一目了然**：正常中性色、低电量转砖红、离线降灰；电量 ≤ 阈值（全局 10% / 20% / 30%，可单设备覆盖）时托盘气泡提醒。
- **三种紧凑形态**：名称 + 电量 / 电池图标 / 设备图标（鼠标、键盘、耳机、手柄等轮廓），菜单里随时切换。
- **设备详情面板**：点条尾 "+n" 或主菜单「设备详情…」打开 Fluent 卡片，查看设备列表、细电量条与离线历史；支持固定与手动排序。
- **自定义设备名**：给任意设备起短别名，菜单里立即生效。
- **自动中英界面**：按 Windows 显示语言自动选择简体中文或英文。
- **全屏友好**：内嵌模式绝不遮挡游戏/视频；降级浮动模式下检测到全屏自动隐藏。

## 此版本的新增功能

版本 0.1.4

- **三种显示形态**：名称 + 电量 / 电池图标 / 设备图标（鼠标、键盘、耳机、手柄、数位笔、触控板），存入 `settings.json` 的 `strip_style`
- **设备详情面板**：列出每台设备的图标、名称、细电量条、百分比与状态行，离线设备显示上次电量；可滚动，Esc 或失焦关闭
- **固定与手动排序**：固定到前面、上移 / 下移，顺序写入 `settings.json`
- **离线电量历史**：记住每台设备最近一次有效在线电量，在详情面板与悬停提示里显示"上次 65% · 5 分钟前"
- **单设备低电量阈值**：跟随全局 / 10% / 20% / 30% / 不提醒
- **自动中英界面**：按 Windows 当前显示语言自动切换
- **新增 2.4G 耳机接收器**：SteelSeries Arctis 7 (2019)、Corsair Void / Void Pro / Void Elite Wireless、HyperX Cloud III S Wireless（只读查询，详见 docs/RECEIVERS.md）
- **修复**：右键条上设备打开单设备菜单；详情面板点击行可隐藏该设备；托盘图标支持键盘操作；重连时清理旧订阅与缓存；新开机环境下 `Instant` 减法不再下溢崩溃

## 产品功能

1. 任务栏实时显示蓝牙与 2.4G 设备电量
2. 真正内嵌时钟旁，非悬浮覆盖
3. 支持 GATT 电池服务、罗技 HID++ 与常见 2.4G 协议
4. 事件驱动：设备连接数秒内出现
5. 三种形态：名称 + 电量 / 电池图标 / 设备图标
6. 低电量托盘提醒（全局与单设备阈值）
7. 轮询间隔可调：10 秒 / 30 秒 / 1 分钟 / 5 分钟
8. 设备详情面板与离线电量历史
9. 固定设备与手动排序
10. 自定义设备短别名
11. Explorer 重启自动恢复嵌入
12. 自动中英界面
13. 极致轻量：约 0.6 MB、私有内存约 9 MB、零依赖
14. 支持开机自启、深浅任务栏自适应、demo 模式与调试命令

## 关键字

蓝牙, 电量, 任务栏, 鼠标, 键盘, 耳机, 无线

---

# 图片对照表（对应 Partner Center 上传位）

| Partner Center 位置 | 文件 | 尺寸 |
|---|---|---|
| 屏幕截图 | `msix/store/screenshot-1.png` | 1920×1080 |
| 屏幕截图（特写） | `msix/store/screenshot-2.png` | 1920×1080 |
| Xbox 品牌关键艺术 | `msix/store/branded-key-art-584x800.png` | 584×800（含标题和品牌栏） |
| Xbox 标题主视觉 | `msix/store/xbox-titled-hero-1920x1080.png` | 1920×1080（含标题） |
| 9:16 招贴画 | `msix/store/poster-9x16.png` | 720×1080 |
| 720×1080 直观命名副本 | `msix/store/720x1080.png` | 720×1080 |
| 1:1 酷图 | `msix/store/boxart-1x1.png` | 1080×1080 |
| Xbox 特色促销方形图 | `msix/store/featured-promo-square-1080x1080.png` | 1080×1080（不含产品名） |
| 16:9 主角图像 | `msix/store/hero-16x9.png` | 1920×1080（不含产品名）|
| 1:1 应用磁贴图标 | `msix/store/tile-icon-300x300.png` | 300×300 |
| 1:1 | `msix/store/tile-150x150.png` | 150×150 |
| 1:1 | `msix/store/tile-71x71.png` | 71×71 |

应用包图标由 `tools/make_icon.py` 统一生成，包含 `AppList.targetsize-*` 的深色/浅色无底板资源、
`Square44x44Logo`、`Square150x150Logo` 和 `StoreLogo` 的倍率资源，以及 Windows 磁贴资源。

截图为真实程序渲染（demo 数据）：先运行 `release\bt-battery-bar.exe demo`，
再运行 `python tools\make_store_assets.py` 即可重新生成全部图片。

---

## 提交审核备注（Notes for certification）

在 Partner Center 重新提交审核时，可以在 **Notes for certification** 栏中填写以下说明以加快审核：

```text
This update addresses the certification feedback:
1. Policy 10.1.1.11 (On Device Tiles): All tile, logo, and visual assets are 100% original artwork created by our team (original battery silhouette + pulse waveform), with no third-party trademarks, Bluetooth SIG logos, or proprietary symbols.
2. Policy 10.2.4.1 (Software Dependencies): the executable links the C runtime statically (`+crt-static` via `.cargo/config.toml`, now tracked), so there is no VC++ runtime dependency to disclose. `tools/pack-msix.ps1` fails the build if that ever regresses.
```
