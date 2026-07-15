# TUI 发送回显与目标接口修复设计

## 问题

TUI receiver 遵循项目 `channel.socket`，但 sender 无条件覆盖为
`local_echo: false`。真实物理 CAN 仍会发送到线缆，vcan 则没有物理路径，
导致其他本地 socket 无法观察发送帧。TUI 因主动插入 Tx 事件而显示 Tx 计数递增，
独立 capture 却一直阻塞，形成“看起来没发出去”的矛盾。

示例 `project.yaml` 的目标是 `vcan0`，但 Send/Status 页面没有显示实际目标接口，
连接 PCAN 的用户容易误认为该工程正在向 `can0` 发送。

## 选择

1. sender 与 receiver 都完整继承解析后的 `SocketConfig`，不再硬编码 local echo。
2. TUI 启动时发布 channel 状态，包括 interface、socket FD 模式与 local echo。
3. Send 页面显示目标接口和 socket 状态；Status 页面显示同样信息。
4. `examples/project.yaml` 保持 vcan 仿真用途；PCAN 使用
   `examples/pcan-classic.yaml`，不按设备存在情况隐式切换接口。

没有采用按 vcan/物理设备特判，因为 local echo 是显式 socket 配置，设备启发式会覆盖
用户意图。没有新增 `tx_local_echo`，因为现有配置已经能完整表达所需行为。

## 事件与显示

运行时新增一次性的 Channel 事件：

- `interface`
- `fd_socket`
- `local_echo`

App 保存该状态。发送成功后仍立即插入 Direction::Tx 事件；开启 local echo 时，receiver
随后插入 Direction::Rx 事件。二者代表不同事实，不做错误去重。

## 验收

1. 单元测试确认 Channel 事件更新界面模型并可渲染。
2. workspace test、Clippy 和 release build 通过。
3. 宿主 `vcan0` 上启动独立 capture，再从 TUI Send 页按 `s`：capture 收到帧。
4. TUI Send/Status 页面显示 `vcan0`、Classical 和 local echo on。
5. `local_echo: false` 时仍允许显式关闭回显，保持配置语义。
