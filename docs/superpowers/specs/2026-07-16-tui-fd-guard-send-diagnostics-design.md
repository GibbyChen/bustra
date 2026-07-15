# TUI FD 切换保护与发送失败诊断设计

## 目标

真实 CAN 设备上，TUI 不允许仅靠界面状态把 Classical socket/控制器误当作 CAN FD。
切换 FD 前必须给出明确能力判断；发送失败必须在当前 Send 页面显示原始原因和可执行建议。

## 能力数据流

TUI 启动时通过 `controller_snapshot(interface)` 读取：

- 驱动和接口名
- link UP/DOWN 与 CAN controller state
- `can_fd_capable`
- `ControllerMode::Fd` 当前状态
- 是否为虚拟接口

运行时把这些字段和实际打开的 `fd_socket` 一起发送给 TUI App。虚拟 CAN 支持 FD
帧，但没有物理控制器 FD ctrlmode，因此虚拟接口只要求 FD socket；真实接口要求全部满足：

1. `can_fd_capable=true`
2. `fd_socket=true`
3. `ControllerMode::Fd.enabled=true`

## 按键行为

从 FD 切回 Classical 始终允许。从 Classical 切到 FD 时按顺序检查：

1. 设备能力；不支持时显示设备/驱动仅支持 Classical CAN。
2. Socket 模式；未以 FD 打开时提示设置 `channel.fd: true` 并重启 TUI。
3. 真实控制器 FD ctrlmode；未启用时提示通过 `link apply` 或 `link set --fd true` 配置。

拒绝切换时 `send_fd` 保持 false，错误同时出现在 Send 和 Status 页面。

## 发送失败诊断

`sender.send()` 失败后立即重新读取 controller snapshot，保留原始 `BusError`，并追加最相关的
状态诊断：

- link DOWN：提示 `link up/apply`
- BUS-OFF：提示检查布线、终端、bitrate，并按配置 restart
- FD 帧但设备不支持 FD
- FD 帧但 ctrlmode 未启用
- FD 帧但当前 socket 是 Classical
- 其他错误：保留 OS/kernel 原始文本

能力快照查询自身失败时仍显示发送原始错误，不用次生诊断覆盖根因。

## 显示

Send 与 Status 页面显示 interface、driver、link、controller state、socket 模式、FD capability、
FD mode 和 local echo。Send 页面固定显示最近一次错误，成功发送后清除旧的发送错误。

## 验收

1. Classic-only PCAN 上按 `f` 被拒绝，模式保持 Classical，并显示明确原因。
2. FD-capable 但 Classical socket 上按 `f` 被拒绝并提示工程修改方式。
3. vcan 使用 FD socket 时可切换 FD。
4. can0 DOWN 时发送失败，错误包含原始内核原因和 `link apply/up` 建议。
5. 单元测试覆盖 FD guard 的所有分支和失败信息。
6. workspace test、Clippy、release build、宿主 vcan 集成测试通过。
