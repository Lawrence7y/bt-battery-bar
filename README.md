<div align="center">

# ⚡ BtBatteryBar

**在 Windows 任务栏内直接查看蓝牙与 2.4G 外设剩余电量，极轻无感常驻、纯本地运行。**

<br>

<a href="https://apps.microsoft.com/detail/9P6547H7G37P?mode=direct">
  <img src="https://get.microsoft.com/images/zh-cn%20dark.svg" width="200" alt="从 Microsoft Store 下载 BtBatteryBar"/>
</a>

<br>

[![CI](https://github.com/Lawrence7y/bt-battery-bar/actions/workflows/ci.yml/badge.svg)](https://github.com/Lawrence7y/bt-battery-bar/actions/workflows/ci.yml)
[![Microsoft Store](https://img.shields.io/badge/Microsoft%20Store-5.0★%20·%20678%20Installs-0078D4?style=flat-square&logo=microsoft&logoColor=white)](https://apps.microsoft.com/detail/9P6547H7G37P)
[![Conversion](https://img.shields.io/badge/Store%20自然转化率-18.84%25-16A34A?style=flat-square)](https://apps.microsoft.com/detail/9P6547H7G37P)
[![Version](https://img.shields.io/github/v/release/Lawrence7y/bt-battery-bar?style=flat-square&label=Release&color=2ea44f)](https://github.com/Lawrence7y/bt-battery-bar/releases/latest)
[![Platform](https://img.shields.io/badge/Windows-10%20%2F%2011%20x64-0078D4?style=flat-square&logo=windows11&logoColor=white)](#设备兼容性)
[![Rust](https://img.shields.io/badge/Rust-1.88%2B-DEA584?style=flat-square&logo=rust&logoColor=white)](https://rustup.rs)
[![Binary](https://img.shields.io/badge/单文件体积-~625%20KB-0EA5E9?style=flat-square)](#设计取舍与商店表现)
[![RAM](https://img.shields.io/badge/私有内存-~9%20MB-0EA5E9?style=flat-square)](#设计取舍与商店表现)
[![License](https://img.shields.io/github/license/Lawrence7y/bt-battery-bar?style=flat-square&color=3fb650)](LICENSE)
[![Stars](https://img.shields.io/github/stars/Lawrence7y/bt-battery-bar?style=flat-square&color=f5c518)](https://github.com/Lawrence7y/bt-battery-bar/stargazers)

[**从 Microsoft Store 安装**](https://apps.microsoft.com/detail/9P6547H7G37P) · [下载 GitHub 版本](https://github.com/Lawrence7y/bt-battery-bar/releases/latest) · [设备兼容性](#设备兼容性) · [设计取舍](#设计取舍与商店表现) · [隐私说明](PRIVACY.md)

</div>

---

| 显示设备名称和电量 | 节省空间的电池图标 |
| --- | --- |
| ![设备名与百分比](docs/btstrip-self.png) | ![电池图标与百分比](docs/btstrip-glyph.png) |

**Windows 10 / 11 x64**　纯原生 Rust / Win32 + WinRT GATT + HID，无运行库、无 Electron/WebView，单文件约 **625 KB**。在 3 台设备（1 台在线）、桌面缩放 150% 的本机实测环境中，私有内存约 **9 MB**，工作集约 **30 MB**。

## 第一次使用

1. 在 Windows 设置中配对蓝牙外设，或插入已适配的接收器，唤醒设备。
2. 启动程序，任务栏右侧会出现电量条（界面语言随 Windows 显示语言自动选择中文或英文）。左键单击刷新；右键条上设备打开设备小菜单（隐藏、重命名、固定、上移 / 下移、单独低电量阈值），右键空白处或托盘图标打开主菜单（形态、字号、刷新、设备详情、重置设备排序等）。
3. 点击条尾的 `+n` 或主菜单「设备详情…」打开设备详情面板，查看设备列表与离线历史。
4. 想暂时隐藏电量条时，单击托盘里的电池图标；再点一次即可恢复。

## 设计取舍与商店表现

- **真正嵌入任务栏而非悬浮遮挡**：拒绝“置顶悬浮窗”的捷径，通过 `WS_CHILD + SetParent` 嵌入 `Shell_TrayWnd`，不挡全屏视频/游戏、不被开始菜单覆盖，并配套 Explorer 重启自愈与安全降级。
- **克制的视觉降噪**：默认“颜色只标异常”（正常中性色、低电量砖红、离线降灰），自动采样任务栏底色适配深浅壁纸；提供宽度仅约 40% 的“电池图标”形态、设备图标形态与设备短别名，解决任务栏拥挤痛点。
- **Microsoft Store 真实自然表现**（2026-08-31 上架至 2026-12，Partner Center 后台实测，零买量）：
  - **3.69K** 商店页曝光 → **678** 次商店安装（近 30 天新增 **301** 次），自然转化率 **18.84%**，安装成功率 **100%**，装后首启率 **76.8%**；
  - 覆盖中国（23.9%）、美国（11.6%）、德国、俄罗斯、英国、日本、巴西等多国市场，叠加 GitHub Release 下载累计 **870+ 次全渠道分发**，商店评分 **5.0**。

## 设备兼容性

蓝牙设备需要提供电池服务。2.4G 设备能否读取电量取决于接收器协议，同品牌的不同型号也可能有差异。显示 `58%` 是实测值（`0%` 也是有效读数）；`?` 表示已连接但暂时读不到有效电量（未开放电池服务或协议尚未适配）；`--` 表示设备离线 / 未连接。

| 设备类型 | 读取方式 | 说明 |
|---|---|---|
| 蓝牙鼠标 / 键盘 / 手柄 | GATT 电池服务 (0x180F / 0x2A19) | 需先在系统设置中配对 |
| 蓝牙耳机 | GATT 电池服务 | 需设备暴露电池服务 |
| 罗技（Unifying / Lightspeed / USB 有线） | HID++ 2.0 特征查询 | Unified Battery / Battery Status / Battery Level Status |
| Compx / ATK 2.4G 接收器 | HID 厂商报告 | report 0x08 / 命令 0x04 |
| EWEADN / Sonix 三模键盘（前行者 X87 等） | 0x20 命令（FF60/MI_03） | 官方驱动同款协议，带校验和；dongle 心跳中的冻结电量字段已识别并忽略 |
| 2.4G 无线耳机接收器（新增，**未真机验证**） | HID 只读电量 / 连接状态查询 | SteelSeries Arctis 7 (2019)（`1038:12AD`）、Corsair Void / Void Pro / Void Elite Wireless、HyperX Cloud III S Wireless（`03F0:02CC`）；协议依据与未启用型号见 [docs/RECEIVERS.md](docs/RECEIVERS.md) |

<details>
<summary>查看完整桌面截图（演示数据）</summary>

![BtBatteryBar 运行效果](msix/store/screenshot-1.png)

*任务栏右下角：EDIFIER 耳机 58% · Xbox 手柄电量（demo 数据）*

</details>

## 🛒 安装

### 方式一：Microsoft Store（推荐）⭐

BtBatteryBar 已上架 Microsoft Store，点击下方徽章或搜索「**BtBatteryBar**」安装：

<a href="https://apps.microsoft.com/detail/9P6547H7G37P?mode=direct">
  <img src="https://get.microsoft.com/images/zh-cn%20dark.svg" width="200" alt="从 Microsoft Store 下载 BtBatteryBar"/>
</a>

商店版优势：微软重新签名、自动更新、可从「设置 → 应用」干净卸载。

> 注：`v0.1.4` 正在 Microsoft Store 审核中；如果想立即体验新形态、重命名设备与设备详情面板，可先从下方 GitHub Release 下载。

### 方式二：GitHub 下载

以 [v0.1.4](https://github.com/Lawrence7y/bt-battery-bar/releases/tag/v0.1.4) 为例，请先解压下载的 ZIP 文件。

| 版本 | 下载文件 | 解压后运行 |
| --- | --- | --- |
| 图形安装版，支持配置开机启动 | `bt-battery-bar-0.1.4-installer.zip` | `BtBatteryBar-Setup.exe` |
| 便携版，直接运行 | `bt-battery-bar-0.1.4-setup.zip` | `bt-battery-bar.exe` |

<details>
<summary>功能清单、菜单与显示样式</summary>

## ✨ 特性一览

### 🎯 任务栏内嵌
- 主电量条是任务栏的**真正子窗口**：不会悬浮在全屏视频/游戏之上，也不会被开始菜单等盖住
- 自动跟随任务栏位置与尺寸/DPI（底/顶/左/右、多显示器；Per-Monitor V2，真机 150% 实测）
- **Explorer 重启自愈**：每秒校验窗口父子关系，Explorer 重启或任务栏重建后自动重建窗口并重新嵌入，且保留用户原来的显示/隐藏偏好
- 字号可按 DPI 自动缩放，并提供 小/标准/大/特大 四档手动微调（右键菜单 → 显示 → 字号）
- **配色随任务栏采样**：色键（透明底）与文字明暗都由任务栏实际底色推导，深浅任务栏、壁纸透出来的花底都能读；文字为抗锯齿 + 一层按底色预混的软阴影，没有旧版那种满强度描边，条高与任务栏一致

### 🔌 广泛的设备支持
- **蓝牙设备**：标准 GATT 电池服务（绝大多数 HID-over-GATT 鼠标/键盘/手柄、支持电量上报的耳机）
- **罗技**：HID++ 2.0（Unifying / Lightspeed 接收器、USB 有线）
- **2.4G 接收器**：Compx / ATK 常见协议（report 0x08 / 命令 0x04）
- **EWEADN / Sonix 三模键盘**（前行者 X87 等）：官方驱动同款 0x20 命令（FF60/MI_03 通道，带校验和）
- **2.4G 无线耳机接收器（新增）**：SteelSeries Arctis 7 (2019)、Corsair Void / Void Pro / Void Elite Wireless、HyperX Cloud III S Wireless；只发送只读电量 / 连接查询，不写配置、灯效或麦克风、不做硬件扫描。协议据公开驱动 / 抓包资料与纯函数单测实现，**未在真机验证**，协议细节与未启用型号见 [docs/RECEIVERS.md](docs/RECEIVERS.md)
- 全部通过系统 API 读取，**无需安装任何驱动**

### ⚡ 快速且省资源
- **事件驱动**：`DeviceWatcher` 监听蓝牙设备上下线，连接/断开约 1–2 秒内刷新，不等轮询
- **GATT Notify 订阅**：支持推送的设备主动上报电量，数值即时更新，无需扫描
- **带超时的并行扫描**：每台设备的 GATT 读取在独立工作线程上并行进行且单操作 5 秒硬超时，蓝牙栈卡死不会拖垮整体刷新
- **缓存发现**：服务/特征发现走系统缓存，仅电量值真正访问设备（3 次射频往返 → 1 次）
- **轮询线程**仅在扫描时刻做一次 WinRT GATT / HID 枚举，其余时间阻塞等待（`recv_timeout`），不占 CPU
- 原生 Win32 消息循环 + GDI 绘制，图标运行时逐像素绘制，不内嵌资源文件

### 🔔 贴心功能
- **低电量提醒**：电量 ≤ 阈值（全局 10% / 20% / 30%，默认 20%）时托盘气泡提醒（同一设备每 30 分钟最多一次）；可在设备小菜单里对单台设备设为不提醒或单独阈值
- **固定与手动排序**：右键条上任一设备或详情面板某行 → 「固定到前面 / 取消固定」、「上移」、「下移」。固定设备整组排在普通设备之前；上移 / 下移只在同组内生效，手动顺序写入 `settings.json`（跨已连接 / 离线、隐藏后再显示与重启都保持）。主菜单「重置设备排序」清空固定与手动顺序，恢复自然顺序（已连接优先、按名称）
- **自定义设备名**：给任意设备起短别名（「EDIFIER W820NB 双金标版」→「耳机」），长名不再挤占任务栏；别名在条与设备详情面板生效，菜单与托盘图标提示仍显示系统原名，不修改系统设备名
- **悬停提示**：三种形态通用，鼠标在设备上停留 400ms 后弹出名称与状态；离线设备有历史时会附上“上次 65% · 5 分钟前”
- **设备详情面板**：设备过多超出任务栏宽度时条尾显示 `+n`，点击（或主菜单「设备详情…」）打开独立的 Fluent 风格圆角卡片，配色随任务栏明暗；按当前显隐设置与条的顺序列出设备（含已记住的离线设备）：设备图标、名称、细电量条、百分比与状态行，离线行有历史时附上次电量。行数超过屏幕高度时可用滚轮滚动，Esc 或失焦关闭；右键某行可打开设备小菜单
- **离线电量历史**：在本机记住每台设备最近一次在线测得的有效电量与观察时间；离线设备有记录时在详情面板与悬停提示里显示“上次 65% · 5 分钟前”（刚刚 / N 分钟前 / N 小时前 / N 天前）。历史只用于离线展示，不改写实时电量、低电量提醒或托盘值
- **自动中英**：启动时按 Windows 当前用户 UI 语言自动选择简体中文 / 英文界面文案（主语言为中文的全部中文地区 → 简体中文，其余 → 英文）；状态提示、悬停与详情面板、重命名对话框、通用设备类别后缀及部分菜单项随之切换。仅在启动时读取一次，不保存、不上传；真实设备 / 产品名不翻译
- **全屏自动隐藏（仅降级浮动条）**：检测到前台全屏窗口（全屏视频 / 游戏）时自动隐藏浮动条，退出全屏立即恢复
- **开机自启**：一键写入 HKCU Run，随系统启动

## 📋 菜单项

| 菜单 | 说明 |
|---|---|
| 显示/隐藏电量条 | 开关任务栏内嵌迷你条（显示 → 显示电量条） |
| 位置 | 显示 → 位置：靠左 / 靠右，调整电量条在任务栏中的停靠侧 |
| 字号 | 小 / 标准 / 大 / 特大（默认「标准」；150% 缩放下字体约 19.5px，觉得大就选「小」） |
| 形态 | 名称 + 电量（默认）/ 电池图标 / 设备图标（三种形态见下；存入 `settings.json` 的 `strip_style`） |
| 立即刷新 | 立刻扫描一次 |
| 设备详情… | 打开设备详情面板（与点击条尾 `+n` 相同；没有设备时也可打开） |
| 重置设备排序 | 清空固定与手动顺序，恢复自然顺序（已连接优先、按名称） |
| 显示未连接 / 离线设备 | 设备 → 显示未连接 / 离线设备：控制是否在电量条中列出已记住的离线设备 |
| 轮询间隔 | 10 秒 / 30 秒 / 1 分钟 / 5 分钟（无设备连接时自动按 15s 扫描以便及时发现新连接；蓝牙设备上下线由系统事件即时触发刷新） |
| 开机自启 | 写入 HKCU Run，随系统启动 |
| 低电量提醒 | 全局阈值 10% / 20% / 30%（默认 20%）；电量 ≤ 阈值时托盘气泡提醒（同一设备每 30 分钟最多一次）；可对单台设备覆盖或设为不提醒 |
| 重命名设备 | 设备 → 重命名设备：给任意设备起短别名（条与设备详情面板生效；菜单与托盘图标提示仍显示系统原名；留空或「恢复默认」还原系统原名） |
| 条上 / 详情面板右键设备 | 设备小菜单：隐藏「设备」、重命名…、固定到前面 / 取消固定、上移、下移、低电量提醒（不提醒 / 跟随全局 / 10% / 20% / 30%）、主菜单… |
| 右键条空白处 / 托盘图标 | 打开主菜单 |

## 🎨 迷你条样式

三种形态，**右键菜单 → 显示 → 形态** 切换（持久化为 `settings.json` 的 `strip_style`：`text` / `glyph` / `devices`；默认 `text`，旧配置或未知值回落到文字形态）：

| 形态 | 每台设备画什么 | 特点 |
|---|---|---|
| **名称 + 电量**（默认） | `● 设备名 58%` | 无容器、无色块，信息一眼到底 |
| **电池图标** | `▢▁ 58%`（迷你电池字形 + 电量） | 条宽约为前者的 40%；设备名不占条宽，靠**悬停提示**（400ms 后弹出） |
| **设备图标** | 自绘设备轮廓（鼠标 / 键盘 / 耳机 / 手柄 / 数位笔 / 触控板；其它类型回退为电池字形）+ 电量 | 看图标就能分辨设备类型；设备名不占条宽，靠悬停提示；需手动选择才启用 |

三者共用同一套设计规则：

- **配色随任务栏采样**：每秒读一次条背后的底色，用它当抠色透明的色键，并决定用深字还是浅字 —— 浅色/深色任务栏、壁纸直接透出来的花底都能读。底色变化（换壁纸、切明暗）1 秒内自动跟上，并写进 `debug.log`（`theme: taskbar backdrop -> #XXXXXX`）。
- **文字不再描边**：Segoe UI 灰度抗锯齿 + 一层**按底色预混**的软阴影（约 44%）。干净任务栏上这层阴影几乎与底色相同（等于隐形），花底上则把字托起来；名称用常规字重，电量数字半粗。
- **颜色只标异常**，整体降饱和：
  - 正常 → 中性文字色（浅底深字 / 深底浅字）
  - 低电量（≤ 全局阈值，默认 20%）→ 电量文字与圆点转砖红 `#C97070`（浅色底 `#A94F4F`）
  - 已连接但暂无电量数据（`?`）→ 不按低电量标红；文字形态的状态圆点保持正常绿色，不转灰
  - 离线（`--`）→ 文字与图标降到次要文字色（55%），状态圆点转灰
- 状态圆点：绿 = 正常（含已连接暂无数据），琥珀 = 高于阈值且 ≤ 50%，砖红 = 低电量，灰 = 离线。
- **电量文字与离线历史**：
  - `58%` 为在线实测读数；`0%` 也是有效读数（会记入离线历史）。`?` = 已连接但暂时读不到有效电量（未开放电池服务或协议尚未适配）；`--` = 离线 / 未连接。
  - 程序在本机 `settings.json`（`battery_history`，最多 40 条）记住每台设备最近一次在线测得的有效电量与观察时间；离线设备有记录时在**设备详情面板**状态行与**悬停提示**里显示“上次 65% · 5 分钟前”（刚刚 / N 分钟前 / N 小时前 / N 天前）。历史只用于离线展示，不改写实时电量、低电量提醒或托盘值；离线、`?`、`--` 都不会覆盖已有记录，只记录在线有效读数（含 `0%`）。
- 条高与任务栏一致，嵌在通知区域左侧；设备装不下时末尾显示 `+n`（点击打开 / 收起设备详情面板）。

</details>

<details>
<summary>实现方式、命令行与源码构建</summary>

- 读取走 Windows GATT **电池服务 (0x180F / 0x2A19)**、罗技 **HID++**、以及 2.4G 接收器的 HID 厂商报告 / 新增耳机接收器的只读电量查询（见 [docs/RECEIVERS.md](docs/RECEIVERS.md)），纯系统 API，无需额外驱动
- **真正嵌入任务栏**：以 `WS_CHILD + SetParent` 挂到主任务栏 `Shell_TrayWnd` 上，是任务栏的一部分（不是屏幕坐标悬浮覆盖）；自动跟随任务栏位置/尺寸/DPI（Per-Monitor V2；150% 缩放下字号/间距按 1.5× 渲染，已实机验证）
- **Explorer 重启自愈**：任务栏重建后自动重新嵌入，并保留用户原来的显示/隐藏偏好
- **安全降级**：任务栏不存在或 `SetParent` 失败时，退化为独立的**非置顶浮动条**；只有降级模式才启用全屏自动隐藏

## 🔧 工作原理

### 任务栏嵌入

- 主电量条窗口启动后通过 `SetWindowLongPtrW` 把样式从 `WS_POPUP` 切换为 `WS_CHILD`，移除 `WS_EX_TOPMOST`，然后 `SetParent` 到主任务栏 `Shell_TrayWnd`，并用 `SetWindowPos` 以**任务栏客户区坐标**定位在通知区域（`TrayNotifyWnd`）左侧。因此它是任务栏的真正子窗口：不会悬浮在全屏视频/游戏之上，也不会被开始菜单等盖住。
- 程序不使用 AppBar 接口，也不会改变 Explorer 自有子窗口的大小或布局。
- 自愈机制：每秒定时器都会执行嵌入自愈（无论数据是否变化、条是否被隐藏），检查当前 `Shell_TrayWnd` 与 `GetParent`；显示/隐藏只由统一的可见性决策（用户偏好 × 全屏抑制）决定，因此**用户手动隐藏的条在嵌入、自愈、重建后始终保持隐藏**。
- 隐藏的顶层 helper 窗口（非置顶、不激活、`WS_EX_TOOLWINDOW`、从不 `ShowWindow`）同时承担两个职责：作为 `RIDEV_INPUTSINK` 原始输入接收器，以及接收 `TaskbarCreated` / `WM_DISPLAYCHANGE` / `WM_SETTINGCHANGE` 广播并转发给主条（内嵌的 `WS_CHILD` 子窗口和 `HWND_MESSAGE` 消息窗口都收不到这些广播）。
- **Explorer 重启 / 任务栏重建后的自动重建**：`WM_CLOSE` 与菜单"退出"先设置主动退出标志再销毁窗口；若主条销毁时仍处于内嵌状态且并非主动退出，则判定为 Explorer 意外销毁并调度重建。重建通过向 helper 窗口 `PostMessageW(MSG_RECREATE_STRIP)` 触发；单次失败时由 helper 的 `SetTimer` 定时重试，绝不阻塞 UI 线程。重建成功后按用户偏好恢复显示/隐藏、重新注册托盘图标、清零溢出点击区，并关闭可能残留在屏幕上的设备详情面板。
- 仅当任务栏不存在或 `SetParent` 失败时才降级为独立的非置顶浮动条（`WS_POPUP`，无 TopMost）；只有降级模式启用全屏自动隐藏。设备详情面板是独立的 popup 窗口，不属于任务栏。

### 性能与实时性

见上方「功能清单、菜单与显示样式 → ⚡ 快速且省资源」：事件驱动 + GATT Notify + 带超时的并行扫描 + 缓存发现，配合稀疏轮询与自适应间隔（有设备按设定间隔，无连接按 15s），兼顾实时性与功耗。

## 🛠️ 命令行

```
bt-battery-bar.exe            正常启动
bt-battery-bar.exe demo       用示例数据预览界面（方便调试外观）
bt-battery-bar.exe probe      枚举一次已配对蓝牙设备并输出 JSON（调试）
bt-battery-bar.exe hidprobe   枚举 HID/2.4G 接收器并尝试读电量（调试）
bt-battery-bar.exe via        枚举 QMK VIA (FF60) 命令空间（调试）
bt-battery-bar.exe hidscan    暴力扫描 dongle 已知命令（调试）
bt-battery-bar.exe scan2      暴力扫描 FF59 命令空间，标记异于心跳的响应（调试）
bt-battery-bar.exe feat       探测 HidD_GetFeature 特征报告（调试）
```

`probe` 输出示例：

```json
[ { "name": "EDIFIER W820NB 双金标版", "connected": false, "battery": null, "status": "offline", "kind": "Headset", ... } ]
```

## 📦 从源码构建

环境：Windows 10/11 x64 + [Rust](https://rustup.rs)（MSVC target，edition 2024 + let-chains 需 1.88+）+ VS2022 Build Tools。

```bash
cd bt-battery-bar
cargo build --release
# 产出: target\release\bt-battery-bar.exe
```

</details>

## ⚠️ 已知限制

- **2.4G 接收器**：键鼠通过 USB 接收器连接时，Windows 会独占键盘/鼠标 HID 集合。程序改为打开厂商集合（hidapi 方式：R/W + overlapped，失败再以 access=0 打开）读取电量。少数品牌只用私有协议且未适配时，2.4G 设备会显示为已连接，电量显示 `?`。
- **新增耳机接收器未真机验证**：本机没有对应接收器 / 耳机，SteelSeries Arctis 7 (2019)、Corsair Void 系列、HyperX Cloud III S Wireless 仅按公开驱动 / 抓包资料与纯函数单测实现；实际固件是否接受请求、报告长度等仍需真机确认。明确未启用的型号（Arctis 7 2017、HS70、Cloud Flight 等）与协议细节见 [docs/RECEIVERS.md](docs/RECEIVERS.md)。
- 需要先到 设置→蓝牙和其他设备 里**配对**蓝牙键鼠/手柄，配对后才会出现在电量条上。
- 电量依赖设备本身提供 GATT 电池服务：绝大多数新款 HID-over-GATT 鼠标/键盘/手柄、以及支持电量上报的耳机可用；少数旧款 BR/EDR 外设不暴露电量，会显示为 `?`（离线显示 `--`）。
- 设备需处于配对状态；查询仅对已连接设备发起 GATT 读取（离线设备只列出、不读取），节省电量与流量。
- 仅 Windows 10/11 x64（WinRT/Bluetooth API 需要）。

## 🔒 隐私

本程序**完全本地运行**：不收集、不上传任何数据，无遥测、无网络通信。仅通过系统 API 读取已配对设备的地址、名称、类型与电量，用于屏幕显示、离线电量历史与本机显示 / 排序偏好；界面语言仅在启动时读取一次 Windows 当前 UI 语言，不保存也不上传。详见 [PRIVACY.md](PRIVACY.md)。

## 📄 许可证

[MIT](LICENSE) © Lawrence7YY
