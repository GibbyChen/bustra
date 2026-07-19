# Bustra 多通道 TUI 设计

日期：2026-07-20  
状态：核心实现完成；真实 SocketCAN 多通道验收待接口接入

## 目标

把当前“工程可声明多通道、TUI 只使用首通道”扩展为真正的多通道 TUI：

- 一个进程并发接收工程中的全部 CAN/CAN FD channel；
- Trace、Messages、Signals、Plots 和 recording 汇聚全部通道；
- Send 与 Controller 按 channel 隔离编辑、运行状态、错误和控制器草稿；
- 用户可在 TUI 内切换活动 channel，发送和控制器操作始终带明确目标；
- 单接口启动方式和既有 YAML schema v1 保持兼容。

## 启动与兼容语义

| 启动方式 | 通道集合 |
| --- | --- |
| `tui --project project.yaml` | 打开工程中的全部 channel，顺序与 YAML 一致 |
| `tui --project project.yaml --interface canX` | 保持旧行为：只启动一个 channel，并用 canX 覆盖首 channel 的 interface |
| `tui --interface canX` | 单通道，逻辑名称使用 canX |

`--fd` 是命令行强制覆盖；对选中的每个 channel 生效。工程未提供 channel 且未指定
`--interface` 时继续报错。

`--apply` 从“只应用首 channel”扩展为“对所有含非空 controller 配置的已选 channel
依次应用”。没有任何 controller 配置时启动前报错。应用某一 channel 时仅停止并恢复该
channel 的 socket，其余通道继续保持独立状态；TUI 绘制允许在 apply 期间暂停。

## TUI 状态模型

新增 channel session 集合，每个 session 包含：

- 稳定的工程 channel name；
- 当前 `ChannelView`/controller snapshot；
- 独立的 `SendEditor`、`ControllerEditor` 和最后发送错误；
- 工程中属于该 channel 的周期报文。

活动 channel 使用 `[`/`]` 循环切换。顶部标题显示 channel name、interface 和当前位置，
Footer 继续只显示全局 LIVE/PAUSED、Rx/Tx、Dropped 和 Recording，不增加重复状态。

所有 channel-specific runtime event 和 user command 都携带 channel name。周期任务键从
`entry_id` 改为 `(channel, entry_id)`，避免不同 SendEditor 的本地 ID 冲突。

## 数据汇聚与隔离

- Trace：显示全部通道，已有 Interface 列保持不变。
- Messages：`FrameStatistics` 已使用 `(interface, direction, id, fd)`，无需改变聚合键。
- Signals：最新值键改为 `(interface, id)`，并新增 Interface 列。
- Plots：series 键改为 `(interface, id, message, signal)`，避免同 ID/同信号跨总线串线。
- Recording：session header 写入全部 interface，接收和发送帧写入同一有序 JSONL 流。
- Rx/Tx：Footer 保持全局累计计数；每帧的 interface 仍是可追溯来源。

## Runtime

每个 channel 建立独立 receiver worker 和 sender socket：

1. receiver worker 持有接收 socket，把 frame/错误/恢复事件送入中央 runtime；
2. 中央 runtime 完成 DBC decode、recording、UI 有界事件发布和命令路由；
3. 单通道接收失败只让该通道进入 reconnect，不关闭其他通道；
4. Controller Apply 只重建目标 channel 的 receiver/sender；
5. Send、周期任务、能力刷新和错误诊断按 channel 查找对应 socket/config。

启动阶段仍要求所有已选 channel 的初始 controller snapshot 和 socket 可用，避免用户以为
某通道已被监控但实际上从未成功打开。运行期间故障则按通道隔离并自动重连。

## 验证

- 配置测试：多 channel 全选；显式 interface 单选兼容；周期报文按 channel 分组。
- TUI 测试：切换活动 channel；Send/Controller 状态隔离；command 带目标；Signals/Plots
  对相同 CAN ID 按 interface 分离。
- Runtime 测试：重复 entry ID 在不同 channel 不冲突；发送/状态事件按 channel 路由；
  单 channel receiver 失败不终止 runtime。
- 集成测试：两个 PCAN 均为 500 kbit/s 时同时打开 can0/can1，双向发送并确认 Trace、Messages、
  Send target 和 Controller 切换正确，最后检查 TEC/REC 与进程清理。
