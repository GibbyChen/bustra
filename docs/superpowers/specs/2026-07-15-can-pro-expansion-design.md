# Bustra CAN Pro 扩展设计

日期：2026-07-15  
状态：已确认  
分支：`develop`

## 1. 目标

在现有 CAN/CAN FD CLI/TUI MVP 上扩展为能力驱动的专业 CAN 分析与仿真工具。当前硬件为 PEAK PCAN-USB，通过 Linux 主线 `peak_usb` 驱动暴露为 SocketCAN `can0`；设计保持硬件无关，后续可使用其他 SocketCAN 适配器而不改变核心和界面。

本扩展坚持三点：

1. 可配置：控制器、socket、分析、显示、发送和记录行为均可进入 YAML，并有 CLI/TUI 覆盖项。
2. 能力驱动：先发现硬件和驱动能力，再启用功能；不支持的模式给出原因，不静默降级。
3. 安全默认值：只读操作无需提权；会改变真实总线状态、注入流量或引发故障的操作必须显式执行。

## 2. 当前硬件基线

探测到的设备：

- 网络接口：`can0`。
- USB ID：`0c72:000c`。
- 驱动：Linux 主线 `peak_usb`，控制器名 `pcan_usb`。
- 时钟：8 MHz。
- MTU：16，仅 Classical CAN，不支持 CAN FD。
- 当前状态：DOWN/STOPPED，未配置 bitrate。
- 位时序能力：tseg1 1..16、tseg2 1..8、sjw 1..4、brp 1..64。
- 本机另有 `vcan0`，用于自动化回环与集成测试。

因此，本轮所有 FD 配置仍保留通用支持和虚拟测试，但 `can0` 上必须显示为不支持。

## 3. 技术路线

采用 SocketCAN 原生、模块化扩展：

- `bustra-core` 增加控制器能力、控制器配置、socket 模式、采样序列和仿真规则等领域模型。
- `bustra-socketcan` 增加 netlink 控制器管理、socket 选项、错误帧、硬件时间戳和接口能力发现。
- 新增应用服务层，统一 CLI/TUI 对控制器、采集、发送、记录和绘图的操作，减少当前 CLI 入口承担的编排逻辑。
- `bustra-tui` 增加 Channels、Plots、Transmit、Errors 等视图，继续只依赖稳定的视图模型。
- PCAN-Basic 不进入当前路线；只有未来出现 SocketCAN 无法覆盖且确有价值的 PEAK 专有能力时，才作为独立后端设计。

不采用 PCAN 专用实现，因为它会使配置、测试和后续硬件支持分叉；不把所有协议直接塞进现有 CLI，因为控制器、分析、仿真和诊断需要清晰边界。

## 4. CAN 功能目录

### 4.1 控制器与物理链路

- 接口枚举、驱动、USB/PCI 父设备、MTU、时钟和状态。
- Classical CAN bitrate、sample point、SJW，以及显式 tq/prop-seg/phase-seg1/phase-seg2/BRP。
- CAN FD arbitration/data bitrate、data sample point、DSJW、TDC 和 ISO/non-ISO 模式。
- 自动重启时间、手动 restart、TX queue length。
- listen-only、one-shot、triple-sampling、bus-error reporting、presume-ACK、CC len8 DLC。
- 控制器硬件 loopback、控制器状态、bus-off/error-passive/error-warning、TX/RX error counter。
- 能力矩阵：supported、unsupported、unknown、requires-down、requires-privilege。
- 配置预检、diff、apply；需要时按“记住原状态 → down → 配置 → 恢复 up”执行，失败时尽力恢复。

通用 SocketCAN 无法统一控制的终端电阻、收发器电压、LED、设备编号和固件升级作为 vendor extension 展示，不伪装成通用能力。

### 4.2 Socket 与回环模式

明确区分以下模式：

1. `controller-loopback`：通过 CAN ctrlmode 请求 loopback；具体是 ACK-free internal loopback
   还是 self-reception 由硬件/驱动决定，不能只凭 capability bit 推断。
2. `local-echo`：`CAN_RAW_LOOPBACK`，使本机其他 socket 看到发送报文；默认开启。
3. `receive-own`：`CAN_RAW_RECV_OWN_MSGS`，发送 socket 自己也收到本地 echo。
4. `virtual`：使用 `vcan` 的确定性软件回环，适合 CI 和无总线测试。
5. `bridge`：在两个接口间单向/双向转发，可配置过滤、ID 映射和速率限制。
6. `reflect`：收到报文后按规则重新发送；使用帧指纹、时间窗和 hop 限制阻止无限回环。

Socket 配置还包括内核 ID/mask 过滤器、join-filters、错误帧 mask、接收缓冲区、时间戳模式和 TX deadline。

### 4.3 帧与 Trace

- 11/29 位 ID、Data/RTR/Error、Classical CAN/CAN FD、BRS/ESI。
- Classical CAN 原始 DLC 9..15 的显示与保留。
- 绝对/相对/硬件时间戳和帧间 delta。
- payload 十六进制、ASCII、bit、binary 视图。
- 相邻帧字节/bit 变化高亮，递增/递减/翻转检测。
- 固定、范围、掩码、方向、通道、帧类型、数据模式和 DBC 名称/信号条件过滤。
- 搜索、排序、暂停快照、书签、注释、导出选择区间。
- 聚合 count、周期、频率、min/max/avg、jitter、timeout、last-seen。
- 总线负载估算和实际驱动统计；估算值明确标注 stuffing 假设。

### 4.4 信号分析与图形化

- TUI `Plots` 页以终端折线图/散点图显示 DBC 信号时序。
- 可选择多个信号、独立颜色、显示/隐藏、共享或独立 Y 轴。
- 时间窗 1/5/10/30/60 秒和自定义值。
- 自动量程、DBC min/max 固定量程和用户量程。
- 最新值、min/max/avg、单位、更新时间、stale/timeout 状态。
- 暂停显示但继续采样；恢复后显示最新窗口。
- downsample/min-max bucket，避免高频信号让绘图消耗无界内存或 CPU。
- 游标和选中点详情作为后续增量；日志离线图复用同一数据模型。

桌面 GUI 不在当前阶段；“图形化”首先实现 SSH 可用的 TUI 图表。未来 Web/桌面客户端通过同一采样 API 获取数据。

### 4.5 DBC 与信号

- 当前 Intel/Motorola、signed/unsigned、factor/offset、枚举和常见 multiplexing。
- 浮点信号扩展类型、extended multiplexing、属性、注释、节点和发送者/接收者。
- 多 DBC 合并、通道绑定、重载和冲突报告。
- 信号值过滤、超限、变化率和 timeout 告警。
- 原始值/物理值/枚举值显示与发送；缺省值、rolling counter 和 checksum 策略。
- DBC diff、消息覆盖率和未识别 ID 统计。

### 4.6 发送与 Restbus

- 单次、周期、burst、延迟、次数和持续时间发送。
- Data/RTR、标准/扩展、CAN FD/BRS/ESI。
- 发送列表的启用/停用、分组、排序、复制和热编辑。
- 多消息统一时基、相位、offset、抖动和优先级。
- rolling counter、alive counter、CRC/checksum 插件式内置算法。
- 按 DBC 节点启用 Restbus 消息集合，支持信号默认值和实时修改。
- 触发发送：接收帧、信号条件、时间、键盘操作或外部命令。
- 调度 deadline、late/missed 统计和背压。

### 4.7 网关、回放与故障注入

- 单向/双向接口 bridge，规则化 ID/数据/信号映射。
- 回放速度、区间、循环、起点、方向和时间对齐。
- 故障规则：drop、delay、duplicate、reorder、bit flip、ID rewrite、DLC truncate/extend、signal override。
- 总线错误帧生成仅在硬件、驱动和显式危险开关共同允许时提供。
- 每条规则有命中数、速率限制和 dry-run 预览。

### 4.8 日志与离线分析

- 现有 Bustra JSONL v1。
- candump 文本导入/导出、ASC 导入/导出；BLF/MDF 后续评估成熟库。
- 按时间/帧数/大小分卷、压缩、环形缓存和触发录制。
- pre-trigger/post-trigger、书签、会话元数据、DBC hash 和控制器配置快照。
- 离线 Trace、信号图、统计和过滤与在线视图共用实现。

### 4.9 高层 CAN 协议

按独立子项目推进：

- ISO-TP socket/用户态后端。
- UDS 会话、服务、超时、安全访问扩展点和测试序列。
- J1939 PGN/SPN、地址声明、传输协议和节点视图。
- CANopen、NMEA 2000、OBD-II 作为后续可选协议包。

### 4.10 自动化与运行管理

- 稳定 JSON 输出、退出码和机器可读事件流。
- 断言：帧出现/消失、周期、信号范围、顺序、timeout 和错误状态。
- 场景文件、参数、setup/run/teardown、JUnit 报告。
- 未来 Agent/RPC、健康检查、Prometheus 指标和远程多节点时间同步。

## 5. 配置设计

保持 YAML schema v1 向后兼容，在 channel 下增加可选字段：

```yaml
channels:
  - name: pcan
    interface: can0
    controller:
      bitrate: 500000
      sample_point: 0.875
      sjw: 1
      restart_ms: 100
      modes:
        listen_only: false
        one_shot: false
        triple_sampling: false
        berr_reporting: true
        hardware_loopback: false
    socket:
      local_echo: true
      receive_own: false
      error_mask: all
      timestamp: software
```

缺省时不改变内核控制器配置，只打开已有接口。`bustra link apply` 或显式 `--apply-link-config` 才应用 controller 部分。命令行覆盖 YAML，但能力检查始终执行。

绘图、发送表、bridge、故障和触发器使用独立顶层段，避免 channel 结构无限膨胀。

## 6. CLI 与 TUI

新增 CLI：

```text
bustra link list [--json]
bustra link show can0 [--json]
bustra link capabilities can0 [--json]
bustra link diff --interface can0 --project project.yaml
bustra link apply --interface can0 --project project.yaml [--up]
bustra link up|down|restart can0
bustra loopback test --interface vcan0 [--count N]
bustra bridge --from can0 --to vcan0 [--bidirectional] [--filter ...]
```

TUI 新增：

- Channels：配置、能力、状态和错误计数。
- Plots：信号图。
- Transmit：多报文发送表。
- Errors：错误帧、bus state、jitter/timeout 告警。

一期先交付 Channels 和 Plots；Transmit/Errors 在随后增量完成。

## 7. 数据流与资源边界

接收帧进入有界广播管线，消费者包括 Trace、统计、DBC 解码、信号采样、记录、bridge 和触发器。每个消费者有独立丢弃计数，慢消费者不能阻塞 SocketCAN 接收。

信号采样按 `(channel, message, signal)` 使用有界时间序列。绘图只读取快照，不持有接收锁。高频数据在固定时间 bucket 内保留 min/max/last，保证尖峰仍可见。

发送、Restbus、回放、bridge 和故障注入统一进入发送仲裁器，记录来源、deadline、结果和错误，避免多个功能直接争用 socket。

## 8. 错误与安全

- `CAP_NET_ADMIN` 缺失时，状态读取仍工作，配置命令提示所需权限。
- 修改真实控制器前输出 diff；不支持的 ctrlmode 在 apply 前失败。
- controller loopback 不支持时不会自动替换为 local echo；用户必须显式选择软件模式。
- 驱动报告支持 loopback 只表示接受该 ctrlmode，不等价于承诺无外部 ACK 也能完成发送。
- bridge/reflect 默认单向，并强制 hop/速率保护。
- 真实错误注入、无限周期发送和全方向回放有醒目确认参数及速率上限。
- TUI 退出恢复终端，应用退出取消调度、刷新日志，并尽力恢复临时控制器状态。

## 9. 测试策略

- 核心单元测试：配置合并、能力判定、模式冲突、bit timing、采样/downsample、bridge 回环保护。
- TUI 测试：Channels/Plots 状态 reducer、固定终端渲染和键盘操作。
- `vcan0` 自动测试：local echo、receive-own、内核过滤、错误 mask、bridge、周期发送、记录回放。
- `can0` 只读测试默认执行：枚举、驱动、能力、状态。
- 会改变 PCAN 状态的测试标记 ignored，显式指定 bitrate 并由用户运行。
- 所有阶段保持 fmt、Clippy、workspace tests 和 release build 通过。

## 10. 交付顺序

1. 控制器模型、能力发现、link CLI、YAML controller/socket 配置。
2. Socket 模式、错误帧、local echo/receive-own 和 vcan loopback 测试。
3. 信号时间序列、downsample 和 TUI Plots。
4. Channels/Errors 视图、bus load、jitter 和 timeout。
5. Transmit 发送表、counter/CRC 和 Restbus。
6. Bridge/reflect、触发器和故障注入。
7. candump/ASC、触发录制和离线图。
8. ISO-TP/UDS/J1939 分别进入独立设计与实现周期。
