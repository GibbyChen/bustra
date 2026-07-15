# TUI Controller Apply Socket 恢复设计

日期：2026-07-16

## 问题

TUI 启动时各打开一个 SocketCAN Rx 和 Tx socket。Controller Apply 修改 bit timing、mode
等属性时会临时将接口置为 DOWN，完成后再恢复目标 Link 状态。现有 runtime 在 Apply 后
继续使用原来的 socket；如果下一次 `receive()` 返回 `ENETDOWN`、`ENODEV` 或其他 I/O
错误，runtime 会关闭事件通道，TUI 随即正常返回。用户看到的表现是 Apply 成功后闪退。

这不是预期行为。Apply 期间允许暂停接收、发送调度和绘图，但 Apply 成功或失败后 TUI 都
必须继续运行，并显示可操作的错误。

## 方案比较

### 方案 A：忽略 Apply 后的第一次接收错误

保留原 socket，只丢弃一次错误。实现最小，但驱动可能持续返回错误，且 controller mode
变化后旧 socket 的配置不一定仍然有效，因此不采用。

### 方案 B：只在 Apply 后重新打开 socket

可以修复当前闪退，但设备短暂掉线或其他 receive I/O 错误仍会退出，恢复逻辑分散在
Controller 分支中，因此不采用。

### 方案 C：显式连接/重连状态

采用此方案。runtime 将 Rx/Tx socket 保存为可空状态：Apply 前释放两者，Apply 后按当前
工程的 interface、FD 和 socket 配置重新打开。如果重开失败，TUI 保持运行并定时重试。
普通接收错误也进入同一恢复路径。

## Runtime 状态与数据流

正常状态：

```text
Connected(Rx, Tx)
  -> receive/send/periodic 正常工作
```

Controller Apply：

```text
ControllerApply
  -> drop Rx/Tx sockets
  -> pause runtime select loop while netlink Apply executes
  -> publish ControllerApplied or ControllerError
  -> reopen Rx/Tx sockets
     -> success: refresh Channel/Controller snapshot and resume
     -> failure: publish ControllerError, enter Reconnecting
```

普通接收错误：

```text
receive error
  -> publish Runtime Error
  -> drop Rx/Tx sockets
  -> enter Reconnecting
  -> retry after 1 second until success or user quits
```

`Reconnecting` 状态不产生 receive future 的立即错误循环；无 receiver 时 receive 分支保持
pending。用户仍可操作 TUI、查看 `!` 错误日志、刷新 Controller 或退出。重连失败每秒记录
一次完整原因，成功后刷新 Channel 和 Controller 状态。

## 发送与周期任务

- Apply 分支执行期间，runtime 主循环暂停，因此不会与 socket 释放/重开并发发送。
- 重连期间单次发送返回明确的 `CAN channel is reconnecting` 错误，不退出进程。
- Apply 在 socket 成功重开后才回到调度循环；周期调度继续使用既有的无漂移、跳过过期
  deadline 规则，不突发补发。
- 如果 socket 持续无法重开，下一次到期的周期任务按发送失败处理。

## 错误处理

- Apply 本身失败：保留现有 Controller Error 弹窗和草稿。
- Apply 后重开失败：Controller Error 弹窗说明配置结果与 socket 恢复失败是两个阶段。
- 普通 receive/reconnect 错误：写入全局 `!` 错误日志，TUI 保持运行。
- 不再因为 CAN receive I/O 错误关闭 TUI event channel。

## 验证

- 单元测试确认无 receiver 时 receive 分支保持 pending，不触发 runtime 退出。
- 单元测试确认重连期间发送返回结构化 SendError。
- 现有 Controller Apply、Send、周期调度和 TUI 测试继续通过。
- 运行 workspace tests、Clippy `-D warnings`、格式检查和 release build。
- 有真实 PCAN 时，修改需要 Link DOWN 的属性后 Apply，确认 TUI 保持显示且 Rx/Tx 恢复。

