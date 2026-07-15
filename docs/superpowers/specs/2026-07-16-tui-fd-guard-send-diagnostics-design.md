# TUI FD 切换保护与发送失败诊断设计

## 目标

真实 CAN 设备上，TUI 不允许仅靠界面状态把 Classical socket/控制器误当作 CAN FD。
切换 FD 前必须给出明确能力判断；发送失败必须在当前 Send 页面显示原始原因和可执行建议。

## 分层职责

- `bustra-socketcan` 只从 Linux netlink/sysfs 采集控制器事实，返回
  `ControllerSnapshot`，不包含界面规则或用户提示。
- `bustra-core` 根据 controller snapshot 与实际 socket 模式生成
  `ChannelCapabilities`，并通过结构化 `ChannelConstraint` 统一判断 FD 是否可用、当前通道
  是否可发送。
- `bustra-cli` runtime 负责刷新 snapshot、调用 Core 校验、执行 SocketCAN 发送，并将原始
  I/O 错误与 Core 约束一起交给前端。
- `bustra-tui` 只处理按键、展示 Core 校验结果和格式化用户提示，不自行推导硬件能力。

不新增 application/service crate；当前编排规模还不需要额外 workspace member。

## Core 能力模型

`ChannelCapabilities` 是 backend-independent 的运行时通道快照，包含：

- interface、driver、virtual 标志
- link UP/DOWN 和 controller state
- 实际 socket 是否以 FD 打开
- 归一化后的 CAN FD capability 与 FD mode 状态

`ChannelConstraint` 至少包含：

- `CanFdUnsupported`
- `ClassicalSocket`
- `FdModeDisabled`
- `LinkDown`
- `BusOff`

Core 提供两类纯函数校验：

1. FD 模式切换校验：只判断 FD capability、socket 和 controller FD mode。
2. 发送就绪性诊断：根据帧类型追加 link、BUS-OFF 和 FD 相关约束。

约束保持结构化，不在 Core 中写 TUI 文案，从而允许 CLI、周期发送、回放和未来 GUI 复用。

## 能力数据流

TUI 启动时通过 `controller_snapshot(interface)` 读取：

- 驱动和接口名
- link UP/DOWN 与 CAN controller state
- `can_fd_capable`
- `ControllerMode::Fd` 当前状态
- 是否为虚拟接口

Runtime 通过 Core 把这些字段和实际打开的 `fd_socket` 归一化，再发送给 TUI App。虚拟
CAN 支持 FD 帧，但没有物理控制器 FD ctrlmode，因此虚拟接口只要求 FD socket；真实接口
要求全部满足：

1. `can_fd_capable=true`
2. `fd_socket=true`
3. `ControllerMode::Fd.enabled=true`

## 按键行为

从 FD 切回 Classical 始终允许。从 Classical 切到 FD 时，TUI 调用 Core 并按返回约束显示：

1. 设备能力；不支持时显示设备/驱动仅支持 Classical CAN。
2. Socket 模式；未以 FD 打开时提示设置 `channel.fd: true` 并重启 TUI。
3. 真实控制器 FD ctrlmode；未启用时提示通过 `link apply` 或 `link set --fd true` 配置。

拒绝切换时 `send_fd` 保持 false，错误同时出现在 Send 和 Status 页面。真正发送前 runtime
再次刷新状态并调用 Core，避免设备状态变化或其他入口绕过 UI 预检查。

## 发送失败诊断

发送前以及 `sender.send()` 失败后都重新读取 controller snapshot，并使用 Core 返回的相关
状态约束：

- link DOWN：提示 `link up/apply`
- BUS-OFF：提示检查布线、终端、bitrate，并按配置 restart
- FD 帧但设备不支持 FD
- FD 帧但 ctrlmode 未启用
- FD 帧但当前 socket 是 Classical
- 其他错误：保留 OS/kernel 原始文本

发送前校验发现明确阻塞约束时不调用 socket send，直接显示结构化原因。若发送已经进入
SocketCAN 后失败，则保留原始 `BusError` 并附加约束，不用次生诊断覆盖根因。能力快照刷新
自身失败时仍尝试发送，并在失败时显示原始错误。

## 显示

Send 与 Status 页面显示 interface、driver、link、controller state、socket 模式、FD capability、
FD mode 和 local echo。Send 页面固定显示最近一次错误，成功发送后清除旧的发送错误。

## 验收

1. Classic-only PCAN 上按 `f` 被拒绝，模式保持 Classical，并显示明确原因。
2. FD-capable 但 Classical socket 上按 `f` 被拒绝并提示工程修改方式。
3. vcan 使用 FD socket 时可切换 FD。
4. can0 DOWN 时发送被发送前校验拒绝，并显示 `link apply/up` 建议；其他 SocketCAN 失败
   保留原始内核原因。
5. 单元测试覆盖 FD guard 的所有分支和失败信息。
6. Core 单元测试直接覆盖每种结构化约束，TUI 测试只验证约束到显示/按键行为的映射。
7. workspace test、Clippy、release build、宿主 vcan 集成测试通过。
