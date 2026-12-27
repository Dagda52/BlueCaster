# BluetoothReceive（BlueCaster + LDAC / LHDC V5 接收）

Windows 上把 PC 当蓝牙音箱用，并且接收端支持比 SBC 高的编解码器。

本仓库基于开源项目 [BlueCaster](https://github.com/SeiyaFunaokaJP/BlueCaster)（Apache-2.0 OR MIT），在它的 A2DP Sink 工具里**新增了 LDAC 与 LHDC V5 解码**（`ldacdec-sys`、`lhdcv5-dec-sys` + `a2dp-sink`），并新增了 **LE Audio 单播接收（BAP unicast sink，LC3 over CIS）**。接收端完整支持：

| 编解码器 | 码率 | 备注 |
|---|---|---|
| **LDAC** | 330 / 660 / 990 kbps，44.1–96 kHz | 本次新增，libldacdec（MIT）解码 |
| **LHDC V5** | 最高 1000 kbps（手机端常见 400/500/900），44.1–192 kHz，16/24-bit | 本次新增，LHDC-V5-Decoder（Apache-2.0）解码 |
| aptX HD | 576 kbps，48 kHz | |
| aptX / aptX LL | 352 kbps | |
| AAC | 最高约 256 kbps | |
| SSC（三星） | 最高 584 kbps @ 96 kHz | |
| Opus / Opus 05 | 256 kbps | Opus 默认关闭（兼容性） |
| SBC / SBC-XQ | 最高约 552 kbps | 兜底 |
| **LC3（LE Audio）** | 16 / 24 / 32 / 48 kHz，7.5 / 10 ms，26–155 octets | 本次新增，BAP unicast sink；单/双声道 ASE 均支持 |

## 为什么不是普通 Windows 软件

Windows 自带蓝牙栈的 A2DP Sink 只协商 SBC；`Bluetooth Audio Receiver`、`AudioPlaybackConnector` 等都只是它的前端。BlueCaster 的做法是把一个 USB 蓝牙适配器切到 **WinUSB**，在用户态跑 BTstack，因此能拿到完整的编解码器协商能力。

## 使用（GUI，推荐）

1. 运行 `target\release\bluecaster.exe`（首次启动会引导选择蓝牙适配器）。
2. 在适配器向导里点 **Set up this adapter**，把选中的适配器切换为 WinUSB（需要管理员权限，Windows 会弹 UAC）。
3. **Settings > Developer mode** 打开开发者模式。
4. **Tools > Choose tools** 打开 **A2DP sink**。
5. **Tools > A2DP sink**：
   - 勾选 **LDAC** / **LHDC V5**（以及需要的其他 codec；SBC 始终开启）；
   - 选择输出设备（默认输出也可以）；
   - 打开 **Receive audio**，此时 PC 在 3 分钟内可被发现。
6. 手机蓝牙里配对并连接这台 PC，播放音频；Android 手机可在「开发者选项 > 蓝牙音频编解码器」确认/选择 LDAC 或 LHDC V5（部分厂商系统需在蓝牙设备详情里开启高音质）。
7. 用完关闭 **Receive audio**；不需要时在 **Adapters** 页面点 **Restore original Bluetooth driver** 把适配器还给 Windows。

> **注意**：适配器在 WinUSB 模式下 Windows 自身无法使用它的蓝牙。本机内置的是 MediaTek 蓝牙（`USB\VID_0489&PID_E0E2`），且系统里有蓝牙键盘/鼠标类设备，直接接管内置适配器会导致这些设备断开。**建议插一个独立的 USB 蓝牙适配器专门给本工具用**；如果坚持用内置适配器，恢复驱动或重启后才能恢复 Windows 蓝牙。

## 使用（命令行）

先通过 GUI 完成一次适配器 WinUSB 切换，然后：

```powershell
# 接收并写到 WAV（不需要音频设备）
.\target\release\bluecaster-core.exe --cli --a2dp-sink --sink-codecs sbc,aac,aptx,aptxhd,aptxll,faststream,opus05,ssc,ldac,lhdcv5 --sink-output out.wav

# 接收并播放到默认 Windows 输出（--audio-device 可指定输出端点 id）
.\target\release\bluecaster-core.exe --cli --a2dp-sink --sink-codecs sbc,ldac,lhdcv5
```

`--a2dp-sink` 会打印 `sink: <state>` 和最终 `sink: totals: codec ...`（含实际协商到的 codec、包数、丢包、解码错误）。

## LE Audio 接收（BAP unicast sink）

PC 作为 **LE Audio 音箱**被发现（广播名与经典蓝牙相同：`BlueCaster`；connectable 非 scannable 的扩展广播单包携带 ASCS/CAS targeted service data、Wearable Audio Device appearance、完整名和 ASCS/PACS/CAS UUID 列表；不支持扩展广播的控制器回退 legacy，把名称/UUID 放 scan response），手机或其他 LE Audio 音源（central）通过 PACS/ASCS 配置并建立 CIS，本机用 LC3 解码后输出。需要 LE Audio 已开启（`Settings > Developer mode`，且未启用 Shared radio）。

GUI：**Tools > Choose tools** 打开 **LE Audio sink** → **Tools > LE Audio sink** → 选择输出设备 → 打开 **Receive audio**；手机 LE Audio 蓝牙里连接 `BlueCaster` 并播放。界面显示连接的 ASE/LC3 配置、SDU 数、解码帧数、丢弃/隐藏/错误计数。

配对注意：PC 同时是双模设备（经典蓝牙 + LE）。**只开 LE Audio sink、关闭 Tools > A2DP sink** 时经典蓝牙不处于可发现状态，手机只会看到 LE 的 `BlueCaster`。若手机之前已和 PC 配对过经典蓝牙，先在手机蓝牙设置里**取消配对/忽略 BlueCaster**（PC 侧也可在 Adapters/Bonds 里删除旧 key），再重新扫描配对；否则手机可能继续走经典 A2DP，不会进入 LE Audio。配对成功后日志应出现 `LE Audio sink: source connected` → `configured ...` → `accepting CIS ...` → `CIS ... established`；手机端应显示 LE Audio 开关/音频路由。

命令行：

```powershell
# 接收 LE Audio 并写到 WAV
.\target\release\bluecaster-core.exe --cli --le-audio-sink --sink-output out-le.wav

# 接收并播放到默认 Windows 输出
.\target\release\bluecaster-core.exe --cli --le-audio-sink
```

`--le-audio-sink` 打印 `le sink: <state>`、`le sink: stats: ...` 和最终 `le sink: totals: LC3 <rate> Hz, ... packets, ... frames, ... errors`。计数从最近一次 ASE 配置开始累计（断开重连会重新配置并清零）。支持一个 2 声道 ASE（单 CIS）或两个 1 声道 ASE（左/右各一个 CIS，解码器按到达顺序配对成立体声）；不支持 LC3 以外的编解码器、广播（Auracast/BASS）或 LE Audio 麦克风。

模拟器端到端测试（BlueCaster 同时作为 sink 与 source，两个 core 跑在同一条虚拟链路上）：

```powershell
tools/emu/.venv/Scripts/python.exe tools/emu/run_test.py --le-sink --bluecaster target/debug/bluecaster-core.exe
```

## 构建

需要 Visual Studio 2022+（C++ 桌面工作负载）、Rust（`rust-toolchain.toml` 会装 1.100.1）、PowerShell 7、Git（子模块）。

```powershell
pwsh ./build.ps1
# 或只构建核心 + 驱动：
cargo build --release -p bluecaster-core-exe -p bluecaster-driver
# 或完整：
cargo build --release -p bluecaster-core-exe -p bluecaster-driver -p bluecaster-ui
```

产物在 `target/release/`：`bluecaster.exe`（窗口）、`bluecaster-core.exe`（核心/CLI）、`bluecaster-driver.exe`（提权驱动助手）。三个文件必须放在同一目录。

> `extern/lhdcv5-dec` 上游仓库包含 ESP-IDF 快照，部分路径超过 Windows 260 字符限制。若 `git submodule update --init extern/lhdcv5-dec` 报 `Filename too long`，在该子模块里执行 `git sparse-checkout set decoder a2dp_integration`（或临时用 `git -c core.longpaths=true submodule update --init extern/lhdcv5-dec`）；构建只需要 `decoder/`。

## 本次改动位置

- `crates/codecs/ldacdec-sys/`：新增，编译 `extern/libldacdec`（hegdi/libldacdec，MIT）并提供安全封装
- `crates/codecs/lhdcv5-dec-sys/`：新增，编译 `extern/lhdcv5-dec`（WillyBilly06/LHDC-V5-Decoder，Apache-2.0，`decoder/` 便携解码器）并提供安全封装；解码调用用全局锁串行化（C 解码器的 IMDCT 表与熵模型是进程级全局状态）
- `crates/codecs/codec-ldac/src/a2dp.rs`、`descriptor.rs`：新增 LDAC 的 `sink_endpoint` / `sink_format`
- `crates/codecs/codec-lhdcv5/src/a2dp.rs`、`descriptor.rs`：新增 LHDC V5 的 `sink_endpoint` / `sink_format`
- `crates/codecs/a2dp-sink/src/lib.rs`：LDAC 拆包与解码（1 字节媒体头 + 多个 LDAC 帧）
- `crates/codecs/a2dp-sink/src/lib.rs`：LHDC V5 拆包与解码（2 字节媒体头 + 自描述帧 `[u16 LE 头][payload]` 循环解码）
- `crates/codecs/a2dp-caps/src/caps.rs`：`SINK_CODECS` 加入 LDAC、LHDC V5
- `crates/stack/btstack-sys/csrc/btstack_config.h`、`crates/stack/bt-host/src/outputs.rs`：AVDTP 端点池 57 → 59，输出槽位顺延
- UI/CLI/测试/文档同步更新
- `crates/stack/bt-host/src/le/modules/bap_sink.rs`：新增 LE Audio unicast sink 模块（可连接广播、PACS/ASCS GATT 服务、ASE 状态机、CIS accept、SDU 转发）
- `crates/stack/bt-host/src/le/core.rs`：peripheral 连接接入 sink 模块，CIS Request/Created/Down 与 HCI ISO 数据分发到解码器
- `crates/processing/pipeline/src/le_sink.rs`：新增 LC3 sink 解码器（每 ASE 抖动缓冲、LC3 PLC、单/双声道与左右分 ASE 配对）
- `crates/app/core/src/le_sink.rs`：新增核心侧 sink 工具（解码线程、WASAPI/WAV 输出、状态与计数）
- `crates/stack/bt-api/src/le_sink.rs`、`bt-host`、`bt-stack-host`、`ipc`、`state.rs`、GUI：`LeSinkTool` 角色、`le_sink.start/stop/status` IPC、Developer > Tools > LE Audio sink 界面
- `tools/emu/le_audio_tests/sink.py`、`tools/emu/le_audio/controller.py`：模拟器 LE sink 端到端用例与外设 LTK Request 处理

## 验证

- `cargo test -p a2dp-sink`：12 项通过，含 `ldac_packets_decode_to_the_tone`（libldac → libldacdec，48 kHz 128 样本帧与 96 kHz 256 样本帧）和 `lhdcv5_packets_decode_to_the_tone`（LHDC V5 编码器 → LHDC V5 解码器，覆盖 44.1/48 kHz 16-bit 与 96/192 kHz 24-bit，左右声道 1 kHz / 1.5 kHz 音调恢复）；`damaged_packets_do_not_harm_the_decoders` 也覆盖 LHDC V5 流
- `cargo test -p codec -p codec-lhdcv5 -p a2dp-caps -p ui-model`：全部通过（golden 已更新，新增 LDAC 与 LHDC V5 sink 端点）
- `cargo test -p bluecaster-core -p bt-host`、`cargo test -p bluecaster-core-exe`：全部通过
- 模拟器端到端：`tools/emu/.venv/Scripts/python.exe tools/emu/run_test.py --decoder build/a2dp_decode/bluecaster_decode.exe --sink lhdcv5` → **PASS**：`LHDC V5, 48 kHz, 24-bit: 1016 packets, 0 lost, 0 errors, 0 late`，1 kHz / 1.5 kHz 音调 100%；`--sink sbc aac ldac lhdcv5` 回归 **4/4 PASS**（SBC 509、AAC 240、LDAC 961、LHDC V5 1022 packets，均 0 lost / 0 errors / 0 late）
- 96 kHz：单元测试通过；模拟器 96 kHz 也跑通了 WAV 音调（100%，0 errors），但上游在停止时统计快照早于解码队列排空（963/976 packets），因此未把 96k 加入模拟器用例
- 真机空口测试（手机 → 本机适配器）需要在 WinUSB 切换后由你完成，见上。
- LE Audio：`cargo test -p le-audio -p pipeline -p ipc`、`cargo test -p bt-host --lib`（306 项）、`cargo test -p ui-model`（536 项）、`cargo test -p bluecaster-ui le_sink` 全部通过；模拟器 `run_test.py --le-sink` **2/2 PASS**（`stereo`、`stereo-2`：各 513 SDUs / 511 帧 / 48 kHz，0 dropped / 0 concealed / 0 errors）；断开回连的第二代会话同样 0 错误（413 packets / 398 帧）；既有 `--le-audio stereo two-ase` 回归 **2/2 PASS**
