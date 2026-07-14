# Bustra CAN 仿真 MVP 设计

日期：2026-07-15  
状态：已确认  
目标平台：Linux（含支持 SocketCAN 的 WSL2/容器环境）

## 1. 背景与目标

Bustra 是面向无屏台架、远程调试和自动化测试的 headless-first 总线工具。本阶段交付一个可独立使用的 Linux CAN/CAN FD MVP，提供 CLI 和 SSH 友好的 TUI，覆盖实时 Trace、过滤、统计、DBC 信号编解码、报文发送、周期发送、日志记录和回放。

本阶段成功标准：

1. 能通过 SocketCAN 连接真实 CAN 接口或 `vcan`，收发 Classical CAN 与 CAN FD 帧。
2. CLI 能完成接口查看、实时抓取、过滤、单次/周期发送、DBC 信号发送、记录和回放。
3. TUI 能实时展示帧、聚合统计、解码信号、总线状态，并提供发送操作。
4. YAML 工程文件可保存通道、DBC、过滤、记录和周期发送配置。
5. 核心逻辑有单元测试；具备可在已配置 `vcan` 上运行的集成测试。

## 2. 一期范围

### 2.1 包含

- Linux SocketCAN 和虚拟 CAN（`vcan`）。
- Classical CAN 与 CAN FD。
- 标准帧、扩展帧，以及数据帧/远程帧/错误帧的建模与显示。
- 实时 Trace、按接口/方向/ID/掩码过滤、文本搜索和报文频率统计。
- DBC 文件加载、消息匹配、信号解码和按信号值编码发送。
- 原始帧单次发送、有限或持续周期发送。
- JSONL v1 日志记录、离线查看和按相对时间回放。
- YAML 工程配置。
- 单一 `bustra` 可执行文件，提供 CLI 子命令和 `tui` 子命令。

### 2.2 不包含

- 远程 Agent/RPC、桌面客户端和用户权限系统。
- LIN、J1939、UDS、DoIP、XCP 和 Automotive Ethernet。
- 通用脚本语言、故障注入、自动化断言和插件 ABI。
- 完整 Restbus 节点状态机、诊断会话或网络管理。
- ASC、BLF、MDF 等专有/复杂日志格式。

上述能力保留扩展边界，但不为它们提前实现基础设施。

## 3. 技术路线

采用模块化 Cargo workspace。与单一大 crate 相比，它能约束依赖方向并让核心逻辑脱离 Linux I/O 测试；与一期即引入 daemon/client 相比，它避免了 RPC、鉴权和进程生命周期的额外复杂度。

Workspace 组成：

```text
bustra/
├── crates/
│   ├── bustra-core/       # 领域模型、过滤、统计、调度、日志、配置
│   ├── bustra-socketcan/  # Linux SocketCAN 后端
│   ├── bustra-dbc/        # DBC 加载、解码、编码
│   ├── bustra-tui/        # ratatui 应用和终端事件处理
│   └── bustra-cli/        # clap 命令入口，生成 bustra 二进制
├── docs/
├── examples/
└── tests/
```

依赖方向为 `cli -> tui -> core`、`cli -> socketcan -> core`、`cli -> dbc -> core`。`core` 不依赖 Linux、终端或具体 DBC 解析库。

## 4. 核心模型与接口

### 4.1 帧模型

`CanFrame` 使用稳定、后端无关的表示：

- `timestamp`：Unix 时间纳秒，用于跨进程日志和离线查看。
- `monotonic_offset`：可选的会话相对时间，用于稳定回放。
- `interface`：来源/目标接口名。
- `direction`：Rx 或 Tx。
- `id`：11 位或 29 位标识符，并显式记录标准/扩展格式。
- `kind`：Data、Remote 或 Error。
- `is_fd`、`bit_rate_switch`、`error_state_indicator`。
- `data`：0–8 字节 Classical CAN 或 0–64 字节 CAN FD。

构造函数校验 ID 范围、帧类型和负载长度，非法状态无法进入后续管线。

### 4.2 总线抽象

`Bus` trait 提供异步 `recv`、`send` 和状态查询；SocketCAN 是一期唯一实现。接口显式接收取消信号，确保 CLI/TUI 退出时可以结束阻塞接收。

`BusFactory` 根据 `ChannelConfig` 打开通道。上层只依赖 trait，后续可以增加测试内存总线或其他驱动，而无需改变过滤、记录和 UI。

### 4.3 事件管线

```text
SocketCAN receive
        │
        ▼
 bounded event channel ──► filter ──► statistics/DBC decode ──► CLI or TUI
        │                                      │
        └──────────────────────────────────────┴──► JSONL recorder

CLI/TUI/config ──► send scheduler/replay ──► SocketCAN send
```

接收任务只做必要转换并写入有界通道。消费者过慢时不允许内存无限增长；系统增加 `dropped_events` 计数并在状态栏/CLI 摘要中显示。日志记录接收过滤前的帧还是过滤后的帧由配置明确选择，默认记录过滤后的可见帧。

## 5. 功能设计

### 5.1 CLI

首版命令面：

```text
bustra interfaces
bustra capture --interface vcan0 [--filter ...] [--dbc file.dbc] [--output run.jsonl]
bustra send --interface vcan0 --id 0x123 --data "01 02 03"
bustra send --interface vcan0 --dbc file.dbc --message EngineData --signal Rpm=1200
bustra periodic --interface vcan0 --id 0x123 --data "01 02" --period 100ms [--count N]
bustra replay --interface vcan0 run.jsonl [--speed 2.0] [--filter ...]
bustra inspect run.jsonl [--filter ...]
bustra tui [--project project.yaml] [--interface vcan0] [--dbc file.dbc]
```

所有命令支持人类可读错误；适合脚本的查询命令支持 `--json`。成功返回 0，参数/配置错误返回 2，运行时 I/O 错误返回 1，被信号正常终止返回 130。

### 5.2 过滤与搜索

过滤器支持：

- 精确 ID：`123`、`0x123`。
- ID/掩码：`0x100/0x700`。
- 多条件 OR，以及接口、Rx/Tx、标准/扩展和 CAN FD 条件。
- TUI 中对格式化行、DBC 消息名和信号名做即时文本搜索。

过滤表达式在启动时一次解析为谓词；解析错误包含原表达式和位置。

### 5.3 DBC

`bustra-dbc` 将第三方解析库隔离在 crate 内，对外暴露项目自己的 `Database`、`DecodedMessage` 和 `SignalValue`。一期支持 Intel/Motorola 位序、signed/unsigned、scale、offset、min/max、unit 和枚举值。

解码失败不终止 Trace：原始帧仍显示，并附带解码错误计数。按信号编码时检查消息长度、物理值范围和复用条件；一期只支持解析库能明确解析的常见 multiplexing，遇到不支持的复用结构时拒绝编码并报告原因。

### 5.4 发送调度

单次发送直接进入总线发送接口。周期发送由一个基于单调时钟的调度器管理，支持周期、初始延迟、次数上限和取消。调度器按“上次计划时间 + 周期”推进，避免处理耗时导致累计漂移；错过多个周期时不突发补发，只发送一次并增加 missed-deadline 统计。

回放复用相同调度机制，根据日志中的会话相对时间和 `--speed` 计算计划时间。默认仅回放原日志中的 Tx 帧；`--direction any` 可显式改变这一行为，避免把采集到的 Rx 流量意外注入总线。

### 5.5 日志

JSONL v1 每行是带 `type` 字段的独立记录：首行为 session header，后续为 frame，末尾可选 summary。Header 包含 schema 版本、创建时间、应用版本、通道和 DBC 元数据。帧记录同时保留 Unix 时间和会话相对纳秒。

写入使用缓冲并定期刷新；正常退出时强制刷新。异常中断最多损失最后一个缓冲窗口，之前的行仍可逐行读取。读取器忽略未知字段，遇到未知 schema 主版本时拒绝读取。

### 5.6 YAML 工程文件

工程配置包含版本、通道列表、DBC 路径、默认过滤器、记录策略和周期帧。相对路径以工程文件目录为基准。命令行参数覆盖工程配置；缺失字段使用稳定默认值。配置通过严格类型校验，未知顶层字段给出警告以兼顾拼写发现和向前兼容。

### 5.7 TUI

TUI 保持键盘优先，包含：

- Trace：滚动帧列表、暂停视图、过滤和搜索。
- Messages：按接口/方向/ID 聚合，显示 count、周期、频率、最后数据和 DBC 名称。
- Signals：显示选中消息的解码值、单位和更新时间。
- Send：编辑原始帧或 DBC 信号，并执行单次/周期发送。
- Status：通道、Rx/Tx、丢弃事件、解码错误和记录状态。

`q` 退出、`Tab` 切换页面、`/` 搜索、空格暂停视图、`?` 打开帮助。暂停只冻结呈现，不停止接收、统计或记录。

## 6. 错误处理与关闭流程

- 库使用类型化错误；二进制入口补充操作上下文并控制退出码。
- 配置、DBC 和日志错误包含文件路径；行列信息可用时必须保留。
- SocketCAN 接口不存在、未启用或不支持 FD 时给出针对性建议，不自动执行需要 root 的网络配置。
- Ctrl-C/SIGTERM 触发取消：停止创建发送任务，取消周期任务，结束接收，刷新日志，恢复终端，然后退出。
- TUI 使用 RAII 终端守卫，panic hook 尽力恢复 alternate screen 和 raw mode。

## 7. 测试与验收

### 7.1 单元测试

- 帧 ID/长度/标志校验。
- 过滤表达式解析和匹配。
- 统计周期、频率和计数。
- 周期调度漂移、取消和 missed-deadline 行为（暂停时间测试）。
- JSONL round-trip、截断文件和 schema 校验。
- YAML 默认值、覆盖规则和相对路径。
- DBC Intel/Motorola、signed、scale/offset、枚举和编码边界。
- TUI reducer/state 的导航、暂停和容量限制。

### 7.2 集成测试

提供 `vcan` 测试说明和脚本，但不由程序自动提权。若 `vcan0` 已存在，则测试真实收发、CAN FD、记录和回放；否则测试明确标记为 ignored，并输出启用方法。CLI 冒烟测试验证退出码、JSON 输出和错误消息。

### 7.3 验收场景

1. 在 `vcan0` 上启动 TUI，同时用 CLI 周期发送，Trace 和 Messages 正确更新。
2. 加载示例 DBC 后，CLI/TUI 显示物理信号值，并能编码信号后发送。
3. 记录 10 秒流量，离线检查帧数，再以 2 倍速回放，帧顺序和相对间隔符合容差。
4. 以 YAML 工程文件重复上述操作，不需要重新输入通道、DBC 和过滤参数。

## 8. 交付与提交策略

实现按可独立验证的阶段提交：

1. 设计和实现计划。
2. Workspace、核心模型、配置与过滤。
3. SocketCAN 收发和基础 CLI。
4. DBC 解码/编码。
5. 日志、回放和周期调度。
6. TUI。
7. 集成测试、示例、用户文档和收尾。

每次提交前运行该阶段相关测试；最终运行 workspace 全量格式化、lint 和测试。

## 9. 后续演进边界

远程 Agent 可在未来将应用服务暴露为 RPC，而不改变帧、过滤、日志和调度模型。新增总线通过新的后端 crate 实现；新增日志格式通过 reader/writer trait 实现。插件 ABI、脚本引擎和诊断协议只有在对应阶段明确需求后设计，不在 MVP 中预埋不稳定接口。
