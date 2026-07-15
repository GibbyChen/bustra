# TUI 多报文 Send 编辑页设计

## 目标

把现有 Send 单帧输入页改成与 Controller 页一致的可导航、可编辑属性界面。用户可在一个
TUI 会话内维护多条发送报文，执行选中报文的单次发送，并启动或停止独立的周期发送任务。
所有发送继续使用 runtime 的控制器能力检查、帧校验、记录、DBC 解码和错误诊断路径。

## 页面布局

Send 页纵向分为三部分：

1. 顶部 Target 状态条，显示 interface、driver、link、controller、socket、FD mode 和
   local echo。
2. 中部 Messages 表，显示名称、CAN ID、数据长度、发送模式、FD/BRS、运行状态和已发送
   次数。
3. 底部 Properties 表，采用 Controller 页的属性表样式，显示选中报文的属性和值。

Messages 和 Properties 各自保留选中行；`Left`/`Right` 切换焦点，`Up`/`Down` 在当前区域
导航。活动表的当前行使用统一的深灰背景和 `>` 标记。Properties 活动时，非活动 Messages
选中行使用无背景的青色粗体，说明属性属于哪条报文；Messages 活动时，非活动 Properties
不保留粗体或其他选择样式。这样焦点提示保持单一，同时保留必要的报文归属上下文。文本编辑、
错误提示均使用居中弹窗，不增加 Action 面板；全部指令只在上下文 Help 中说明。

## 报文模型与属性

每条报文分配 TUI 会话内稳定的 `entry_id`，包含：

- `name`：显示名称。
- `id`：标准帧或扩展帧 ID 文本，沿用现有 `CanId` 解析格式。
- `data`：十六进制字节文本。
- `mode`：`Manual` 或 `Periodic`。
- `is_fd`：Classical CAN/CAN FD。
- `bit_rate_switch`：BRS，仅在 FD 打开时可启用。
- `period_ms`：周期模式发送间隔，必须大于零。
- `initial_delay_ms`：首次发送延时。
- `count`：可选发送次数；空值表示无限发送，零无效。

列表同时保存 runtime 状态：`Idle`、`Running`、`Completed`、`Stopped` 或 `Failed`，以及已发送
次数、错过 deadline 数和最近错误。运行中的报文不可修改或删除，需先停止，避免界面草稿与
实际调度任务不一致。

## 交互

- `n`：新增一条默认手动报文。
- `c`：复制选中报文，生成新名称和 `entry_id`，运行状态归零。
- `Delete`/`x`：删除选中报文；至少保留一条。
- `Enter`/`e`：编辑当前属性；布尔值和 mode 直接切换。
- `Space`：切换布尔值或 Manual/Periodic。
- `s`：校验并单次发送选中报文，不受 mode 限制。
- `p`：启动或停止选中报文的周期任务；Manual 报文会提示先切换 mode。

FD 开关继续使用 Core `ChannelCapabilities::validate_fd()`。关闭 FD 时同时关闭 BRS；BRS 在
非 FD 报文上不可启用。所有编辑在 TUI 先做语法和字段约束校验，runtime 在建立帧和启动
schedule 时再次校验，不能通过构造命令绕过。

## 项目配置初始化

使用 `--project` 启动时，把 `project.periodic` 中属于当前 TUI 通道的条目映射为 Periodic
报文。`enabled=true` 表示条目可用，不在 TUI 启动时自动发报，避免打开界面即改变总线；用户
仍需按 `p` 明确启动。报文的 FD 属性继承目标 channel，BRS、period、initial delay 和 count
保留项目值。

未配置匹配条目时创建默认 `Frame 1 / 0x123 / empty / Manual`。TUI 内新增和修改只影响当前
会话，不自动回写 YAML；配置持久化另行提供显式保存流程，避免意外覆盖注释或未知字段。

## Runtime 调度与数据流

runtime 维护 `entry_id -> ActiveSchedule`。每轮事件循环等待最早 deadline，同时继续处理
接收帧和用户命令；多个同 deadline 报文逐条发送。调度使用 Core `PeriodicSchedule`，从计划
deadline 推进并跳过已经错过的槽位，避免处理延迟造成突发补发或持续漂移。

```text
Send editor draft
  -> SendOnce(entry_id, frame) / StartPeriodic(entry_id, frame, timing)
  -> runtime frame + channel capability validation
  -> SocketCanBus::send
  -> recorder + decoder + RuntimeEvent::Frame
  -> SendTaskStatus(entry_id, state, sent, missed, error)
  -> Messages/Properties refresh
```

单次发送和周期发送共用发送函数。发送失败时保留内核原始错误并附加 link、BUS-OFF、FD
配置约束；周期任务第一次失败即转为 `Failed` 并停止，防止设备异常时持续刷屏和占用总线。
停止、完成或失败都会从 active schedule 集合移除。

## 分层职责

### bustra-core

- 继续提供 `PeriodicSchedule` 和 `ChannelCapabilities`，不依赖 TUI。
- 本次不增加 Linux 或终端相关状态。

### bustra-tui

- 新增独立 Send editor，管理多报文、属性编辑、焦点、弹窗和 runtime 状态投影。
- 输出结构化单次发送、周期启动和周期停止命令。
- 不持有 SocketCAN bus，不直接创建异步调度任务。

### bustra-cli runtime

- 从项目配置生成 Send editor 初始条目。
- 对所有命令重复执行帧、FD 和周期参数校验。
- 管理 active schedules，共用实际发送、记录、解码和错误发布逻辑。

## 测试与验收

1. TUI 测试覆盖新增、复制、删除、双表焦点/导航、属性编辑、FD/BRS 约束和运行中保护。
2. TUI buffer 测试覆盖 Messages/Properties 当前行及编辑弹窗高亮。
3. Runtime 测试覆盖项目 periodic 映射、最早 deadline 选择、启动/停止、有限次数完成和失败
   停止。
4. 现有 Classical PCAN FD 拒绝提示与发送失败诊断继续通过，并关联到正确报文。
5. `cargo fmt --check`、workspace tests、Clippy `-D warnings`、release build 通过。
6. `vcan0` 冒烟验证两条不同周期报文可并行发送、独立停止，Trace 和计数同步更新。
