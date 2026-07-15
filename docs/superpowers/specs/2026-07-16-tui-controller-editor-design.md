# TUI Controller 属性编辑页设计

## 目标

在现有 TUI 增加第七个 `Controller` 标签页，允许用户在不退出 TUI、不另行执行 CLI 的
情况下查看、编辑、预览并应用当前 SocketCAN 控制器属性。页面必须以控制器实际能力为准，
不向不支持的硬件发送无效 timing 或 mode 配置。

## 交互方案

采用“当前值 + 草稿 + diff + 确认 Apply”模式，不在每次按键后立即写硬件。

- `Up`/`Down`：选择属性。
- `Enter`/`e`：编辑数值。
- `Space`：切换布尔值或 UP/DOWN。
- `r`：丢弃未应用草稿并重新读取控制器。
- `x`：仅丢弃草稿，恢复页面当前值。
- `a`：校验草稿并打开 diff 确认框。
- 确认框中 `y` 执行 Apply，`n`/`Esc` 返回编辑。

页面分为 Link、Nominal timing、Data timing、Controller 和 Modes 五组。每行显示当前值、
草稿值及支持状态。不可编辑项保留只读显示并标记原因，避免用户把“没有显示”误认为读取
失败。

## 属性范围

### Link

只提供最终 `UP`/`DOWN` 状态，不提供独立 Restart 行或 Restart 按键。

Apply 时沿用 SocketCAN backend 的原子流程：需要修改 timing/mode 时先临时 DOWN，应用
netlink 参数，然后恢复草稿指定的状态；草稿未指定时恢复 Apply 前状态。若 Apply 后目标为
UP 且控制器仍为 BUS-OFF，runtime 自动执行一次 controller restart 并刷新状态。

### Timing

Timing 项严格由快照能力控制：

- `bit_timing_limits.is_some()` 时才允许编辑 `bitrate`、`sample_point`、`sjw`。
- `can_fd_capable=true` 且 `data_bit_timing_limits.is_some()` 时才允许编辑
  `data_bitrate`、`data_sample_point`、`data_sjw`。
- 不满足条件的 timing 行只读显示 `unsupported`，不能进入编辑状态，也不会进入
  `ControllerConfig` 草稿。
- 输入值先通过 `ControllerConfig::validate()`；Core 根据 timing limits 检查 `sjw` 上限，
  bitrate/sample point 的驱动特定组合最终由内核校验，拒绝原因原样返回页面。

### Controller

- `restart_ms` 是 Linux 内核自动 BUS-OFF 恢复延迟，仍可配置；它不是手动 Restart 操作。
- 仅当快照暴露 `termination_ohms` 时允许编辑终端电阻，否则只读显示 `unsupported`。

### Modes

显示 `ControllerMode::ALL`。`Unsupported` 模式不可切换；`Supported` 可直接编辑；`Unknown`
允许编辑但在 diff 确认框显示能力未确认警告。FD non-ISO 依赖 FD，Core 校验禁止产生相互
冲突的草稿。

## 分层职责

### bustra-core

- 增加 controller edit capability/field 描述，统一从 `ControllerSnapshot` 决定 timing、
  termination 和 mode 的可编辑性。
- 扩展草稿校验，包含 hardware timing limits 以及 mode 依赖关系。
- `ControllerDiff` 继续作为预览模型，保持 TUI 与 CLI 使用同一 diff 规则。

### bustra-socketcan

- 继续负责 `controller_snapshot`、`apply_controller_config`，并提供 BUS-OFF restart 原语；
  是否需要自动 restart 由 runtime 根据 Apply 后状态决定。
- Apply 保持“必要时 DOWN、应用、恢复目标状态”的现有行为。

### bustra-cli runtime

- TUI 启动时发布完整 `ControllerSnapshot`。
- 处理 `ControllerRefresh` 和 `ControllerApply(ControllerConfig)` 命令。
- Apply 可同步等待 netlink 操作完成；期间允许暂停 SocketCAN 接收、TUI 输入和绘图。操作
  完成后统一刷新 controller snapshot、channel capability 和界面。
- Apply 成功或失败后都尽力重新读取 snapshot；成功时同时刷新 Core
  `ChannelCapabilities`，确保 Send 页立即使用新状态。

### bustra-tui

- 维护选中行、草稿和编辑器状态，只展示 Core 给出的支持状态和校验结果。
- 使用 Core `ControllerDiff` 生成确认框，不自行实现硬件 capability 规则。
- 不直接依赖 `bustra-socketcan`，不执行 netlink 或提权操作。

## 数据流

```text
controller_snapshot
  -> RuntimeEvent::ControllerSnapshot
  -> Controller page current state + Core edit capabilities
  -> user edits ControllerConfig draft
  -> Core validate + ControllerDiff confirmation
  -> UserCommand::ControllerApply
  -> runtime spawn_blocking(apply_controller_config)
  -> optional BUS-OFF restart
  -> refreshed snapshot + ChannelCapabilities
  -> Controller/Send/Status pages refresh
```

## 错误与权限

- 缺少 `CAP_NET_ADMIN`、设备断开、驱动拒绝属性或 netlink 错误必须完整显示在 Controller 页，
  草稿保留以便修正或重试。
- capability 为 Unsupported 的字段在 UI 层不可编辑；runtime 仍调用 Core/backend 校验，
  防止构造命令绕过 UI。
- 用户确认 Apply 后页面进入 `applying`；执行期间允许接收和绘图暂停，并禁止重复操作。
  Apply 返回后恢复事件循环，显示成功报告或完整错误。
- TUI 不自动提权，不调用 `sudo`。

## Socket 模式边界

Controller 页修改 FD controller mode 不会重开当前 CAN socket。当前 socket 是否为 FD 仍由
启动参数或项目 `channel.fd` 决定。Apply 后 Send 页根据新 snapshot 立即刷新；若 socket 仍为
Classical，按 `f` 会提示修改 `channel.fd` 并重启 TUI。

## 测试与验收

1. Core 测试覆盖 nominal/data timing capability、unsupported mode、unknown warning、limits
   校验和 FD mode 依赖。
2. TUI reducer 测试覆盖导航、数值编辑、布尔切换、discard、diff 确认和 Apply 防重入。
3. Runtime 测试覆盖命令到配置映射，以及 Apply 成功/失败事件。
4. 固定终端测试覆盖七个标签页和确认弹窗。
5. vcan 上 Controller 页显示 timing/modes unsupported，仍可安全刷新和编辑 Link 状态草稿。
6. Classic PCAN 上只显示 nominal timing 可编辑，data timing 与 FD mode 不可编辑。
7. 不执行 Apply 的实机测试不得改变控制器；真实 Apply 验证只使用当前工程明确配置。
8. workspace tests、Clippy `-D warnings`、release build 和宿主 vcan 集成测试通过。
