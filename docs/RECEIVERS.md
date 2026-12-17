# 额外品牌 2.4G 接收器电量读取（P2）

本文记录 `src/hid.rs` / `src/hidwatch.rs` 中新增的只读电量协议、公开依据、目标 VID/PID 集合、接入位置和真机验证限制。

> 原则：只发送公开资料中明确的**电量/连接状态查询**，不写配置、不改灯效/均衡器/麦克风、不做硬件扫描。Linux kernel 与 HeadsetControl 均为 GPL 项目，这里只采纳协议事实（命令字节、报告布局、约束条件），实现代码为独立编写，未复制 GPL 源码。

## 接入概览

- 协议识别：`headset_protocol_by_ids` / `headset_protocol_for_collection`（`src/hid.rs`）。严格匹配 VID/PID + HID usage page/usage + USB interface 号 + 报告长度。
- 查询：`query_headset_battery`，CLI 的 `probe_one(query=true)` 与 GUI 的异步 `hidwatch::watch_headset` 共用同一套 builder/parser 和 IO 逻辑。
- GUI 路径：`Watcher` → `watch_kind` → `WatchKind::HeadsetBattery` → `watch_headset`；每 10s 查询一次。每个请求写入沿用 `overlapped_write` 的 `TRANSACT_MS=1000ms` 写超时（不退回没有截止时间的同步 `HidD_SetOutputReport`；仅当 `GetOverlappedResult` 成功且写入字节数等于报告长度时才返回 Ok），每次应答读取阶段总预算 800ms、最多 4 次读取；连续 3 次无有效回复或设备明确报告离线即清掉链路。
- UI 类别：固定为 `Headset`，地址格式固定为 `hid:{VID:04X}:{PID:04X}:Headset`（VID/PID 稳定，不随产品字符串或语言变化）。
- 声音类产品名豁免：支持的耳机接收器即使产品字符串包含 `Audio`，也不会被现有通用 `audio` 噪声过滤跳过；`virtual`/`camera`/`hidi2c`/`gvinput`/`vhf`/`hid_device_system`/Digitizer page 仍照旧排除。
- 失联不沿用旧电量：`note_live_offline` 同时清除 `LIVE_LINKS` 与 `BATTERY_CACHE`；耳机链路 TTL 为 30s（Sonix 仍为 90s）；离线设备即使缓存里有旧值也不会被 `apply_battery_cache` 复活。supervisor 移除目标耳机 child（路径消失/拔插）或新启动耳机监听前都会清 `LIVE_LINKS`；`watch_headset` 在 IO 返回后先检查 `child_stop`，且写回/清空会在 `LIVE_LINKS` 锁内复查 `child_stop`，避免老 child 写回旧状态。新线程首次明确 Offline（或连续 3 次 NoReply）即使尚未 online 也会 publish，避免残留在线 UI。
- i18n：`src/hid.rs` 生成的通用类别后缀（键盘/鼠标/耳机/设备）使用 `crate::i18n::tr` 中英切换；`前行者 X87`、`SteelSeries Arctis 7 (2019)`、`Corsair Void Elite Wireless`、`HyperX Cloud III S Wireless` 等真实产品名不翻译。X87 的地址与合并规则未改。

## 协议与来源

### 1. SteelSeries Arctis 7 (2019) — `1038:12AD`

- 目标集合：USB interface **5**，usage page **`0xFF43`**，usage **`0x0202`**。
- 报告长度：输入 3..64 字节（FLOZz 实抓为 31 字节），输出 2..65 字节；发送时按集合的 `OutputReportByteLength` 补零（与 Windows hidapi 行为一致）。
- 查询（只读）：
  - 先发 2 字节输出报告 `06 14`，等待 `06 14 <state>`；`state == 0x03` 表示耳机已连接发射器。
  - **只有确认连接后**才发 `06 18`；应答 `06 18 <percent>`，`percent` 即 0..100 的直接百分比。
- 关键约束：Linux 内核修复指出，若 `06 18` 与 `06 14` 背靠背发送，发射器可能把迟到的连接应答改标签成 `06 18 03 ...`，把连接状态 `0x03` 误读成 3% 电量；因此实现必须先等连接应答，再发电池请求。内核同时说明在线时电量可能高报，需钳到 100；离线时忽略电池报告（本实现在连接状态非 `0x03` 时直接返回 Offline，不读电池）。
- 来源：
  - Linux kernel `drivers/hid/hid-steelseries-arctis.c`（接口 5、`ss_arctis_7_2018` 的 `06 14` / `06 18`、解析与 100 钳位）：
    <https://github.com/torvalds/linux/blob/master/drivers/hid/hid-steelseries-arctis.c>
  - Linux kernel `drivers/hid/hid-ids.h`（`USB_DEVICE_ID_STEELSERIES_ARCTIS_7_2018 = 0x12ad`）：
    <https://github.com/torvalds/linux/blob/master/drivers/hid/hid-ids.h>
  - Linux kernel 修复补丁（等待连接应答、避免 3% 误读）：
    <https://lkml.iu.edu/hypermail/linux/kernel/2610.3/13307.html>
    / <https://patchew.org/linux/20261203-arctis7-battery-v2-1-5ea29f516329@netixx.it/>
  - HeadsetControl `lib/devices/steelseries_arctis_7.hpp`（PID 0x1260/0x12AD、`0xFF43:0x0202` / interface 5、`06 18` 直接百分比）：
    <https://github.com/Sapd/HeadsetControl/blob/master/lib/devices/steelseries_arctis_7.hpp>
  - HeadsetControl PR #616（Windows 上 interface 5 拆成多个集合，只有 `0xFF43:0x0202` 应答电量；Windows 11 实测 1038:12ad）：
    <https://github.com/Sapd/HeadsetControl/pull/616>
  - FLOZz 逆向记录（实抓 31 字节应答，`06 14` 判断连接 + `06 18` 读电量）：
    <https://blog.flozz.fr/2020/05/25/reverse-engineering-recuperer-le-niveau-de-batterie-du-casque-sans-fil-steelseries-arctis-7/>
    / <https://gist.github.com/flozz/df45b59d6d3594c4b843e00c5df16dd0>

### 2. Corsair Void 无线系列（Void / Void Pro / Void Elite Wireless）

- 目标集合：USB interface **3**，usage page **`0xFFC5`**，usage **`0x0001`**（只匹配电池集合；同一 interface 上的 `0x000C:0x0001` 与 `0xFF00:0x0001` 不匹配）。
- 报告长度：输入 >=5 字节（实测 5 字节），输出 >=2 字节（`C9 64`；若集合 OutputReportByteLength 更长则补零）。
- 目标 PID（VID 均为 `0x1B1C`，取 Linux 内核 `CORSAIR_VOID_WIRELESS_DEVICE` 表）：
  - Void Wireless：`0x0A0C`、`0x0A2B`、`0x1B23`、`0x1B25`、`0x1B27`
  - Void Pro Wireless：`0x0A14`、`0x0A16`、`0x0A1A`
  - Void Elite Wireless：`0x0A51`、`0x0A55`、`0x0A75`
- 查询（只读）：写输出报告 `C9 64`（report id `0xC9`，请求 report 100 `0x64`），读取 5 字节状态报告：
  `64 <btn> <capacity|mic> <connection> <status>`
  - `report[0]` 必须为 `0x64`；`report[2]` 低 7 位是电量，bit7 是麦克风抬起标志（屏蔽后取 0..100）。
  - `report[3] == 177 (0xB1)` 才表示无线耳机在线；`report[4]` 为电池状态：`0` 未连接/不可用，`1` 正常、`2` 低、`3` 告急、`4` 充满、`5` 充电。值为 3 在内核驱动中也是有效状态，本实现接受 `1..=5`；电量 >100 视为非法帧不采用。
  - `report[3] != 177` 或 `report[4] == 0` → 明确 Offline。
- 来源：
  - Linux kernel `drivers/hid/hid-corsair-void.c`（PID 表、Report ID 100 布局、连接状态 177、状态 1..5、电量位 `GENMASK(6,0)`、麦克风 bit7）：
    <https://github.com/torvalds/linux/blob/master/drivers/hid/hid-corsair-void.c>
  - HeadsetControl `lib/devices/corsair_void_rich.hpp` 与 `corsair_device.hpp`（PID 列表、`0xFFC5:0x0001` / interface 3、`C9 64` 请求与 5 字节应答解析）：
    <https://github.com/Sapd/HeadsetControl/blob/master/lib/devices/corsair_void_rich.hpp>
    / <https://github.com/Sapd/HeadsetControl/blob/master/lib/devices/corsair_device.hpp>
  - HaloBattery `docs/protocols.md` 与 issue #330（Void Elite Wireless 1b1c:0a55 的 interface 3 集合列表 `000c:0001, ffc5:0001, ff00:0001`、应答 `64 00 <level> b1 <status>`）：
    <https://github.com/HeyOkay/HaloBattery/blob/main/docs/protocols.md>
    / <https://github.com/HeyOkay/HaloBattery/issues/330>

### 3. HyperX Cloud III S Wireless — `03F0:02CC`

- 目标集合：USB interface **3**，usage page **`0x01C0`**，usage **`0x0001`**。注意这不是 `>= 0xFF00` 的常见 vendor page，因此 `watch_kind`/`probe_one` 在通用 vendor-page 过滤**之前**按严格集合规则识别它。
- 报告长度：输入 7..64 字节（实抓 64），输出必须 64 字节；输出报告 report id `0x0C`。
- 查询（只读）：
  - 请求帧：`0c 02 03 01 00 <opcode>` 其余补零（byte3=01 表示读）。
  - 先 `opcode 0x02` 查询链路：应答 byte6 = `0x02` 已连接，`0x00` 耳机未开机/离线。
  - 仅连接后查询 `opcode 0x06` 电量：应答 byte6 为 0..100 百分比；`0xFF` 表示耳机未连接/无值（实现按 Offline 处理）。
  - 应答校验：长度 >=7、`report[0] == 0x0C`、`report[3] == 0x01`（读）、`report[5] == opcode`；值取自 `report[6]`。
  - 未查询 `0x48` 充电状态（不需要额外 IO 才能给出百分比；不使用写命令）。
- 来源：
  - HeadsetControl `lib/devices/hyperx_cloud_3s_wireless.hpp`（usage page 0x01C0/usage 0x0001/interface 3、64 字节 report id 0x0c、link/battery opcode 与 0xFF 语义）：
    <https://github.com/Sapd/HeadsetControl/blob/master/lib/devices/hyperx_cloud_3s_wireless.hpp>
  - HaloBattery `docs/protocols.md`（03F0:02CC、64 字节输出 `0c 02 03 01 00 <cmd>`、cmd 0x06 电量/0x48 充电、硬件实测 #106/#156）：
    <https://github.com/HeyOkay/HaloBattery/blob/main/docs/protocols.md>

### 平台/报告长度依据

- Windows hidapi `hid_write` 在调用方缓冲区短于集合 `OutputReportByteLength` 时补零后写满该长度：<https://github.com/libusb/hidapi/blob/master/windows/hid.c>。本实现的 SteelSeries / Corsair builder 直接按 `OutputReportByteLength` 补零，与 HeadsetControl 在 Windows 上的实际调用方式一致。

## 单测覆盖

`src/hid.rs` 新增：

- `steelseries_arctis7_protocol_frames`：正常帧、内核补丁真实帧（`06 18 4b ...` = 75%）、高报钳位、短包、错误 report id/子命令。
- `corsair_void_protocol_frames`：实测样例 22%、麦克风 bit7 屏蔽、状态 1..5、`status=0` / 连接状态 51 / 有线 16 的离线、短包、错误 id、未知状态、>100 非法值。
- `hyperx_cloud3s_protocol_frames`：64 字节请求布局、正常/0/0xFF/101、link 0x02/0x00/未知、短包、错误 report id/read 位/opcode。
- `headset_collection_matching_is_strict`：每个型号的 VID/PID、usage page/usage、interface、报告长度全部严格；包含错接口、错 usage、错 PID、缺少 `mi_XX` 的误匹配拒绝。
- `headset_include_bypasses_only_audio_noise_and_kinds_are_headset`：支持的耳机即使产品名带 `Audio` 也能进入；`virtual` 和通用 `audio` 噪声仍被过滤；类别为 `Headset`；沿用原有通用接收器类别行为。
- `headset_collections_emit_headset_rows_with_stable_addresses`：三个品牌最终生成 `Headset` 行、固定地址、`connected`/`battery`/`status` 正确；英文环境不翻译厂商产品名。
- `headset_live_link_clears_on_offline_and_expires`：live → offline 清 `LIVE_LINKS` 与 `BATTERY_CACHE`、旧缓存不复活离线设备、31s 的耳机链路因 30s TTL 不再 overlay。
- `stopped_headset_child_cannot_write_back_live_battery`：在 `LIVE_LINKS` 锁内复查 `child_stop`，已停掉的旧 child 既不能写回电量也不能清掉新监听的链路。
- `display_name_appends_kind`：中/英环境下的通用类别后缀；真实厂商名（前行者 X87）不翻译。

`src/hidwatch.rs` 新增：

- `watch_kind_includes_headsets_and_preserves_existing_kinds`：三种耳机集合（含非 0xFF00 的 HyperX `0x01C0`）进入 `HeadsetBattery`；错 usage/接口/权限/报告长度不进入；Compx/Sonix/HID++ 原有分支不变。
- `headset_step_publishes_first_offline_and_no_reply_threshold` / `headset_step_never_published_publishes_after_three_no_replies`：纯状态机回归，新 child 首次 Offline、首次 Battery、连续 3 次 NoReply 都 publish；重复相同状态不重复发布。
- `removing_headset_child_clears_live_link_until_new_listener` / `removing_non_headset_child_keeps_headset_live_link`：supervisor 移除目标耳机 child 与新监听启动前清 `LIVE_LINKS`；普通 child 移除不影响耳机链路。
- 测试中所有会读写 `LIVE_LINKS`/`BATTERY_CACHE`/`HAD_X87_WIRED` 的用例（含既有的 `LIVE_LINKS.clear()` 测试）共用 `GLOBAL_STATE_LOCK` 串行，避免并行互相清除。

## 验证限制与未启用型号

- 本机开发环境**没有真实接收器/耳机**，未在真机上测试；以上协议帧验证来自公开资料中的抓包/驱动/开源实现和纯函数单测，不能替代真机验证。
- 仍需真机确认：
  - Windows 上各集合实际 `InputReportByteLength` / `OutputReportByteLength` 与补零写入是否被固件接受（尤其 SteelSeries 31 字节集合与 Corsair `OutputReportByteLength`）。
  - SteelSeries Arctis 7 (2019) 各固件版本的 `06 14` 连接应答与 `06 18` 电量时序（已按内核补丁规避重叠 bug，但未在本机真机复测）。
  - Corsair 各 PID 的电量状态 3（告急）与充电状态 4/5 的实际字节。
  - HyperX Cloud III S `03F0:02CC` 的 link 0x02 与 battery 0x06 应答；HeadsetControl 注释还提到 Linux usbcore quirk `03f0:02cc:r`，Windows 路径未真机确认。
- 明确**未启用**的型号/原因：
  - SteelSeries Arctis 7 2017 `1038:1260`：HeadsetControl 与 issue #588 提示与 0x12AD 类似，但 PR #616 明确未验证其余 PID，且 `06 14` 连接查询在 0x1260 上的行为未确认；为避免猜电量不启用。
  - SteelSeries Arctis Pro `1038:1252/0x1280`、Arctis 1 Wireless `0x12B6`、Arctis 9 `0x12C2`、Nova 7 系列：接口/命令集合或报告布局不同，未纳入本次最小范围。
  - Corsair HS70 Wireless `0x0A38` / HS70 PRO `0x0A4F`：HeadsetControl 同族支持，但 Linux 内核设备表未覆盖，未在本机确认其集合/接口；不启用。
  - Corsair 有线 PID（`0x0A0F/0x1B1C/0x1B29/0x1B2A/0x0A30/0x0A31/0x0A17/0x0A1D/0x0A18/0x0A1E/0x0A1F/0x0A52/0x0A56/0x0A53/0x0A57`）与 Virtuoso/HS80 等：不是本次 2.4G Void 电量协议，或协议不同。
  - Corsair Wireless V2（`0x2A08/0x2A02/0x0A97`，interface 4，65 字节协议）：与 Void 旧协议不同，未纳入。
  - HyperX Cloud III S 另一 PID `0x06BE`：HaloBattery 文档提到并经 #156 确认，但 HeadsetControl 当前仅列 `0x02CC`，集合/接口未独立核对；不启用。
  - HyperX Cloud Flight（`0x0951:0x16C4/0x1723`）：公开实现以电压曲线估算且充电时无稳定百分比，不符合“不猜电量”的最小实现目标；不启用。Cloud II Wireless（`0x03F0:0x0696/0x018B`）等其余 HyperX 协议未纳入。

## 验证命令

- `cargo test --locked`（Windows，Rust 1.88 MSRV 兼容；不新增依赖）
- `cargo clippy --all-targets -- -D warnings`
