# 隐私政策 / Privacy Policy

最后更新 / Last updated: 2026-12-17

本隐私政策适用于应用程序 **BtBatteryBar（bt-battery-bar）**。

This Privacy Policy applies to the application **BtBatteryBar (bt-battery-bar)**.

---

## 中文

### 概述

BtBatteryBar 是一款运行在本地的 Windows 桌面工具，用于在任务栏显示已连接的蓝牙 / 2.4G 设备电量。我们高度重视你的隐私。**本程序不收集、不上传、不共享任何个人数据。**

### 我们收集哪些数据

**无。** 本程序：

- 不上传、不共享任何个人信息、设备标识符或使用统计（本地设置与日志仅保存在本机，详见下文）；
- 不包含任何遥测、分析或广告 SDK；
- 不连接任何远程服务器，没有任何网络通信；
- 不读取、存储或传输你的文件、联系人、位置、浏览记录等任何用户数据。

### 程序访问了什么

程序仅通过 Windows 系统本地 API（WinRT GATT 电池服务、HID 接口）读取你**已配对蓝牙 / 2.4G 设备的设备地址、名称、类型与电量百分比**，并仅在本机读取 Windows 当前用户界面语言以在中文 / 英文文案间自动选择。这些信息：

- 仅用于显示电量条与设备列表、展示上次电量时间，以及记住你的显示与排序偏好；
- 仅保存在本机：`%LOCALAPPDATA%\BtBatteryBar\settings.json` 中保存设备地址（含固定 / 手动排序列表）、设备名称与别名、设备类型、离线电量历史（电量百分比与以 Unix 秒记录的观察时间）、每设备低电量阈值及显示设置；开机自启项写入注册表 `HKCU\...\Run`；另有一份本地排障日志 `%LOCALAPPDATA%\BtBatteryBar\debug.log`（含设备名/地址与电量，仅本机、上限 1 MiB 自动轮转）；自动语言选择不保存也不上传。以上数据**绝不出本机**；
- 可随时通过卸载程序完全清除。

### 权限说明

| 权限 | 用途 |
|---|---|
| 蓝牙（GATT） | 读取已配对设备的电池服务电量 |
| HID | 读取 2.4G 接收器 / 有线设备的电量报告 |

程序不会尝试配对新设备、不会更改设备设置、不会发送任何数据到设备之外。

### 联系方式

如对本政策有任何疑问，请通过 GitHub Issues 联系：
https://github.com/Lawrence7y/bt-battery-bar/issues

### 政策变更

如有变更将在本页面发布并更新"最后更新"日期。

---

## English

### Overview

BtBatteryBar is a local Windows desktop utility that displays battery levels of connected Bluetooth / 2.4G devices on the taskbar. We take your privacy seriously. **This application does not collect, transmit, or share any personal data.**

### What data we collect

**None.** This application:

- Does not transmit or share any personal information, device identifiers, or usage statistics (local settings and logs stay on your machine only; see below);
- Contains no telemetry, analytics, or advertising SDKs;
- Does not connect to any remote server and performs no network communication;
- Does not read, store, or transmit your files, contacts, location, or browsing history.

### What the app accesses

The app reads only the **device address, name, type, and battery percentage of your already-paired Bluetooth / 2.4G devices** through local Windows system APIs (WinRT GATT Battery Service, HID interfaces), and reads the current Windows user UI language locally only to choose Chinese / English text automatically. This information:

- Is used solely to display the battery bar and device list, show the last-known battery time, and remember your display and ordering preferences;
- Is stored only locally: `%LOCALAPPDATA%\BtBatteryBar\settings.json` holds device addresses (including pinned / manually ordered lists), device names and aliases, device types, offline battery history (battery percentage and observation time in Unix seconds), per-device low-battery thresholds, and display settings; the autostart entry is stored under `HKCU\...\Run`; a local troubleshooting log at `%LOCALAPPDATA%\BtBatteryBar\debug.log` (device names/addresses and battery levels; local only, capped at 1 MiB with rotation); automatic language selection is neither saved nor uploaded. None of this data **ever leaves your machine**;
- Can be fully removed at any time by uninstalling the application.

### Permissions

| Permission | Purpose |
|---|---|
| Bluetooth (GATT) | Read battery level from paired devices' Battery Service |
| HID | Read battery reports from 2.4G receivers / wired devices |

The app never attempts to pair new devices, never changes device settings, and never sends any data off the device.

### Contact

If you have any questions about this policy, please open a GitHub issue:
https://github.com/Lawrence7y/bt-battery-bar/issues

### Changes to this policy

Any changes will be posted on this page with an updated "Last updated" date.
