# Bustra

Bustra 是一个面向 Linux、无屏测试台架和自动化环境的 CAN/CAN FD 分析与仿真工具。它使用 SocketCAN，提供同一个 `bustra` 可执行文件下的 CLI 与 SSH 友好 TUI。

当前 `develop` 分支支持：

- SocketCAN、`vcan`、Classical CAN 和 CAN FD。
- PCAN 等原生 SocketCAN 适配器的能力探测、位时序和控制器模式配置。
- 实时 Trace、ID/掩码/方向/接口/帧类型过滤、周期/频率/抖动和 payload 变化统计。
- DBC Intel/Motorola、signed/unsigned、缩放、枚举、常见 multiplexing 编解码。
- 原始帧和 DBC 信号发送、无漂移周期发送、多报文/多通道 Restbus。
- JSONL v1 日志、离线过滤查看和变速回放。
- Controller ctrlmode、Socket receive-own、vcan、外部回显四类 loopback 测试路径。
- YAML 工程配置，控制器和每个 socket 的行为独立配置。
- 多通道 Trace、Messages、Signals、Plots、Send、Controller 六视图 TUI；DBC 数值信号实时折线图。

## 构建

需要 Linux 和 Rust stable：

```bash
cargo build --release
./target/release/bustra --help
```

程序不会自动提权，也不会在普通 capture/send/tui 命令中修改网络接口。只有显式执行
`link set/apply/up/down/restart`、hardware loopback 测试或 `tui --apply` 时才会改控制器。
创建测试用 `vcan0`：

```bash
sudo ./scripts/setup-vcan.sh vcan0
./target/release/bustra interfaces
```

## CAN 控制器配置

查看当前设备、状态、bit timing constant 和 ctrlmode 能力，不会改变硬件：

```bash
bustra link show can0
bustra link capabilities can0
```

直接预览或设置参数。未提供的值保持不变，写参数时工具会按需 DOWN，并恢复/应用目标链路状态：

```bash
bustra link set can0 --bitrate 500000 --sample-point 0.875 \
  --restart-ms 100 --berr-reporting true --state up --dry-run
bustra link set can0 --bitrate 500000 --sample-point 0.875 \
  --restart-ms 100 --berr-reporting true --state up
```

也可以使用 [PCAN Classic 工程样例](examples/pcan-classic.yaml)，建议先 diff：

```bash
bustra link diff --project examples/pcan-classic.yaml
bustra link apply --project examples/pcan-classic.yaml --dry-run
bustra link apply --project examples/pcan-classic.yaml
```

支持的控制器设置包括仲裁/数据 bit timing、sample point、SJW、自动 bus-off restart、可配置终端电阻，以及 `loopback`、`listen_only`、`triple_sampling`、`one_shot`、`berr_reporting`、`fd`、`presume_ack`、`fd_non_iso`、`cc_len8_dlc`。驱动不能只读确认的模式显示为 `unknown`，实际应用时由内核给出明确成功或错误。

### Loopback 矩阵

```bash
# 同一 socket 接收自己的本地回显
bustra loopback test --interface vcan0 --mode socket --count 10

# 独立 Tx/Rx socket 验证 vcan
bustra loopback test --interface vcan0 --mode virtual --count 10

# 临时启用 controller loopback；具体 ACK 语义由设备和驱动决定
bustra loopback test --interface can0 --mode hardware --count 10

# 禁止本地回显，等待外部节点/线束把探测帧回送
bustra loopback test --interface can0 --mode external --timeout 2s
```

项目 channel 下的 `socket` 可分别配置 `local_echo`、`receive_own_messages`、`join_filters` 和
`error_frames: none|all`。这些是 socket 行为，不等同于 controller loopback；尤其
`local_echo` 只控制本机回显可见性，不能在物理 CAN 上提供 ACK。

## CAN 运行模型与故障排查

### ACK、自动重发与 ENOBUFS

物理 CAN 发送节点会在 ACK slot 检查是否有其他活动节点确认帧。对端不需要运行应用层
“回复”程序：只要 bit timing 一致、正确接收了有效帧，CAN 控制器就会自动产生 ACK。

没有 ACK 时，控制器通常会自动重发，TEC 随发送错误增长，并可能依次进入
ERROR-WARNING、ERROR-PASSIVE 和 BUS-OFF。未完成的帧持续占用设备和 SocketCAN TX queue；
队列满后，应用的 `send()` 收到 errno 105/ENOBUFS。此错误表示发送队列已满，不是系统内存
不足。增大 `txqueuelen` 只能延后报错，不能解决 ACK、bit timing、接线或终端问题。

`one_shot` 可以禁止无限重发，但没有 ACK 时帧仍未成功发送；`restart_ms` 只负责 BUS-OFF
后的自动恢复，也不能替代 ACK。

### Loopback 与本地回显

| 路径 | 发生位置 | 物理 CAN 是否仍需 ACK |
| --- | --- | --- |
| SocketCAN `local_echo` | Linux CAN 栈把已发送帧分发给本机 socket | 是 |
| `receive_own_messages` | 允许发送 socket 接收自己的 local echo | 是 |
| `vcan` | 完全虚拟的 CAN 设备 | 无物理总线，不需要 |
| Controller `loopback` | 由具体 CAN 控制器和驱动解释 ctrlmode | 不能只凭 `<LOOPBACK>` 判断 |
| External echo | 外部节点收到后再发送一帧 | 是 |

因此，`local_echo: true` 只影响本机能否观察发送帧，不会在物理总线上产生 ACK。真正的
ACK-free internal loopback 必须由控制器和驱动明确实现；Bustra 不能仅根据内核报告的
`CAN_CTRLMODE_LOOPBACK` 推断该能力。

### 驱动差异示例：peak_usb

经典 PCAN-USB 的 Linux `peak_usb` 驱动把 `CAN_CTRLMODE_LOOPBACK` 映射为发送帧上的
`PCAN_USB_TX_SRR`（self-reception request），用于把发送帧作为接收记录返回；它不是一个
通用的 ACK-free internal loopback 保证。即使 `ip` 显示 `<LOOPBACK>`，单适配器且没有其他
节点 ACK 时仍可能出现 TEC 增长、ERROR-PASSIVE 和 ENOBUFS。实现可参考
[Linux `pcan_usb.c`](https://github.com/torvalds/linux/blob/master/drivers/net/can/usb/peak_usb/pcan_usb.c)。

单节点纯仿真优先使用 `vcan`。需要验证真实适配器发送时，应连接至少一个 bit timing 一致的
活动 CAN 节点，并检查共地和正确终端；对端只需正确接收即可自动 ACK，不需要主动回发应用帧。

### 排查顺序

```bash
bustra link show can0
bustra link capabilities can0
ip -details -statistics link show can0
```

1. 查看 controller state、TEC/REC、BUS-OFF 和 TX dropped；TEC 高而 REC 低通常指向发送侧
   未收到 ACK 或 bit timing 不匹配。
2. 确认所有节点的 bitrate、sample point 和 CAN FD data timing 一致。
3. 检查 CAN_H/CAN_L、共地和总线两端终端电阻。
4. 确认至少有另一个活动节点能接收并 ACK；单节点仿真改用 `vcan`。
5. 修复总线后重新 Apply/拉起接口，再确认 TEC 下降且发送能够完成。

## CLI 快速开始

抓取 10 帧并加载 DBC：

```bash
bustra capture --interface vcan0 --count 10 --dbc examples/vehicle.dbc
```

发送原始帧；低数值扩展帧使用 `e:` 前缀：

```bash
bustra send --interface vcan0 --id 0x100 --data "01 D2 04 FB 00 00 00 00"
bustra send --interface vcan0 --id e:0x123 --data "01 02"
bustra send --interface vcan0 --id 0x123 --data "00 01" --fd --brs
```

按 DBC 物理值编码后发送：

```bash
bustra send --interface vcan0 --dbc examples/vehicle.dbc \
  --message EngineData --signal Mode=1 --signal Speed=123.4 --signal Current=-5
```

周期发送 10 次：

```bash
bustra periodic --interface vcan0 --id 0x100 \
  --data "01 D2 04 FB 00 00 00 00" --period 100ms --count 10
```

### 过滤器

一个过滤表达式内用逗号连接 AND 条件；重复 `--filter` 表示 OR：

```text
0x123
id=0x100/0x700
id=e:0x18DAF110,interface=can0,direction=rx,fd=true
format=extended,kind=data
```

支持的键为 `id`、`interface`/`if`、`direction`/`dir`、`format`、`fd`、`kind`。

## 记录、检查与回放

```bash
bustra capture --interface vcan0 --output run.jsonl
bustra inspect run.jsonl --filter 0x100
bustra replay run.jsonl --interface vcan0 --speed 2
bustra convert run.jsonl run.log --from jsonl --to candump
bustra convert run.log imported.jsonl --from candump --to jsonl
```

`convert` 流式支持 Classical CAN、CAN FD/BRS/ESI、标准/扩展 ID 和 RTR 的 can-utils `candump -L` 常用格式。

安全起见，`replay` 默认只注入日志里原方向为 Tx 的帧。`capture` 产生的帧通常为 Rx，必须显式使用 `--direction any` 才会回放：

```bash
bustra replay run.jsonl --interface vcan0 --direction any
```

## TUI

```bash
bustra tui --interface vcan0 --dbc examples/vehicle.dbc --output tui.jsonl
bustra tui --project examples/project.yaml --history-samples 10000 --plot-window 30s
./target/release/bustra tui --project examples/dual-pcan.yaml
sudo bustra tui --project examples/pcan-classic.yaml --apply
```

常用按键：

- `Tab`/`Shift-Tab`：切换视图。
- `[`/`]`：切换上一个/下一个活动 channel；顶部标题显示 channel name、interface 和序号。
- `/`：编辑 Trace 搜索；`Enter` 完成。
- `Space`：暂停/恢复 Trace 呈现，后台统计和记录不会暂停。
- Messages、Signals 页使用 `Up`/`Down` 选择并高亮当前行。
- Plots 页 `Up`/`Down` 选信号，`+`/`-` 调整时间窗，`a` 切换 autoscale/包含零点。
- Send 页 `Left`/`Right` 切换 Messages/Properties，`Up`/`Down` 选择行，`Enter`/`e`
  编辑属性，`Space` 切换 Manual/Periodic、CAN FD 或 BRS。
- Send 页 `n` 新增、`c` 复制、`Delete`/`x` 删除报文；`s` 单次发送，`p` 启动或停止
  选中报文的周期任务。
- Controller 页 `Up`/`Down` 选择属性，`Enter`/`e` 编辑，`Space` 切换布尔值，`a` 预览并
  确认 Apply，`r` 刷新，`x` 丢弃草稿。
- `?`：帮助，仅显示 Global 和当前视图指令；`!`：查看最近 100 条错误；`q` 或
  `Ctrl-C`：退出。

`tui --project` 会同时打开工程中的全部 channel。Trace、Messages、Signals、Plots 和 recording
汇聚所有接口；Signals/Plots 使用 interface 作为信号键的一部分，因此两个总线上的相同 CAN ID
不会串线。Send、Controller、草稿、周期任务和错误弹窗按活动 channel 隔离，所有发送与 Apply
命令都携带明确的 channel 目标。Footer 的 Rx/Tx 是全部通道的累计值。

显式指定 `--interface` 时保持单通道兼容模式：只选中工程首个 channel，并覆盖其 interface；
不提供工程时 channel name 使用 interface。`--fd` 会强制所有已选 channel 使用 FD socket。

Messages、Signals、Plots、Send 和 Controller 使用统一的当前行高亮；Trace 搜索和 Send
属性输入框在编辑期间高亮。

Footer 全局显示 `LIVE`/`PAUSED` 和 Rx/Tx。记录启用时，末尾的 `Recording` 每 250 ms 在
0 到 3 个点之间循环；发生 TUI 事件队列丢弃时，Footer 会动态高亮 `DROPPED` 并提示按
`!` 查看错误日志。该计数表示 runtime 无法向 TUI 有界事件队列投递的事件数，不是
SocketCAN 内核丢帧数，也不是控制器 TEC/REC。

Send 页面会显示实际目标接口、驱动、链路/控制器状态、socket 模式、FD 能力、FD
controller mode 及 local echo 状态。Send 页支持多条报文及名称、ID、数据、Manual/
Periodic、CAN FD、BRS、周期、初始延时和次数属性；工程中活动通道已启用的 `periodic`
条目会自动载入，但不会在打开 TUI 时自动发送。切换 CAN FD 属性前会检查设备能力、实际
socket 和 controller FD mode；不满足条件时保持 Classical CAN 并直接显示原因。发送失败时
Send 页保留内核原始错误，并针对接口 DOWN、BUS-OFF 和 FD 配置不匹配给出诊断提示。
errno 105/ENOBUFS 还会简要显示实时 controller state、TEC/REC，并提示检查 ACK 和总线配置；
详细原理和排查步骤见“CAN 运行模型与故障排查”。各周期任务独立显示
Running/Completed/Stopped/Failed、发送次数和错过 deadline 数。

Controller 页根据驱动报告的能力开放 nominal/data timing、终端电阻和 controller modes。
顶部 Status 表集中显示 interface、driver、link、controller state、TEC 和 REC；驱动没有
提供错误计数时 TEC/REC 显示 `unknown`。
Apply 会展示活动 channel 的 diff 和需要临时 DOWN 的字段，确认后应用设置并恢复目标链路状态；没有独立的
Restart 操作，Apply 后若控制器仍为 BUS-OFF 会自动恢复。Apply 期间允许接收和绘图暂停。
runtime 会在 Apply 前只释放目标 channel 的 Rx/Tx socket，完成后按当前工程配置重新打开；
其他 channel 独立运行。短暂的 Link DOWN 或 receive I/O 错误不会关闭 TUI，也不会停止其他
接口。socket 暂时无法恢复时，TUI 保持运行、每秒自动重试，
并把完整原因写入 `!` 错误日志。
Controller 页不保留独立 Action 面板，操作错误通过可关闭弹窗完整显示，Apply 失败时保留
草稿以便修正或重试。全局错误日志同时保留 Dropped、DBC、runtime、Send 和 Controller
错误，使用 `!`、`Enter` 或 `Esc` 关闭。
修改真实接口需要 `CAP_NET_ADMIN`，TUI 不会自动调用 `sudo`。FD controller mode 与当前
Socket 模式相互独立，修改 FD mode 后如需发送 FD 帧，仍须使用 `channel.fd: true` 重启 TUI。

`examples/project.yaml` 固定用于 `vcan0` 仿真；单个 PCAN 使用 `examples/pcan-classic.yaml`，
两个连接在同一 500 kbit/s 总线上的 PCAN 使用 [dual-pcan.yaml](examples/dual-pcan.yaml)。
也可以通过 `--interface can0` 显式进入单通道覆盖模式。
普通 `tui --project` 不会隐式修改真实控制器参数，而是把每个 channel 的 controller 配置
载入各自 Controller 页草稿，可切换 channel 查看差异后分别 Apply。需要在启动时一次性应用
所有已配置 controller 的已选 channel 时使用：

```bash
sudo bustra tui --project examples/pcan-classic.yaml --apply
```

`--apply` 会逐通道验证并应用 controller，再打开全部收发 socket；工程没有 controller 配置时直接
返回明确错误。旧版 `f` 快捷键已由 Send 属性编辑替代；在 Classic-only PCAN 上选中
`can_fd` 后按 `Space`，会明确提示硬件不支持 CAN FD。

## YAML 工程

[示例工程](examples/project.yaml)保存通道、DBC、过滤器、记录策略、可视化参数和周期帧。
TUI 加载工程时会并发打开全部 channel；interface、FD socket、socket 行为、DBC、recording、visualization 和 periodic
配置直接用于本次会话；controller 表示期望的硬件配置，普通 TUI 只载入草稿，显式
`--apply` 才在启动时写入设备。相对路径以工程文件所在目录为基准。显式命令行参数覆盖工程值：

```bash
bustra capture --project examples/project.yaml --count 20
bustra send --project examples/project.yaml --message EngineData --signal Speed=80
bustra periodic --project examples/project.yaml
bustra tui --project examples/project.yaml
```

启动项目中所有启用的周期报文，形成多报文/多通道 Restbus；可先查看调度表：

```bash
bustra restbus --project examples/project.yaml --dry-run
bustra restbus --project examples/project.yaml --duration 30s
```

每个周期项支持 `name`、`channel`、`period_ms`、`initial_delay_ms`、`count`、`enabled` 和 `brs`。不设置 `count` 时持续运行到 duration 或 Ctrl-C。

## 网关与故障注入

`bridge` 是单向安全网关：source 与 destination 必须不同，可组合过滤、ID 重写、payload XOR/定点 patch、周期 drop、delay、duplicate 和输入速率限制。先 dry-run 检查规则：

```bash
bustra bridge --from vcan0 --to vcan1 --filter 0x123 \
  --rewrite-id e:0x123 --xor-data "0F 00" --set-byte 1=0xAA \
  --drop-every 10 --duplicate 1 --delay 5ms --max-rate 100 --dry-run

bustra bridge --from vcan0 --to vcan1 --filter 0x123 \
  --set-byte 0=0xFF --count 100 --json
```

默认不提供隐式双向转发；需要双向时应启动两条显式规则，并确保过滤器不会把已改写帧送回形成环。发送 socket 禁用 local echo，同接口转发会直接拒绝。

## 测试

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --all-targets
```

已配置 `vcan0` 后可运行真实 SocketCAN 集成测试：

```bash
cargo test -p bustra-socketcan --test vcan -- --ignored --nocapture
```

## 路线图

完整 CAN feature 目录、能力边界和后续网关/故障注入、candump/ASC、ISO-TP/UDS/J1939 计划见 [CAN Pro 扩展设计](docs/superpowers/specs/2026-07-15-can-pro-expansion-design.md) 与 [实施计划](docs/superpowers/plans/2026-07-15-can-pro-expansion-plan.md)。
