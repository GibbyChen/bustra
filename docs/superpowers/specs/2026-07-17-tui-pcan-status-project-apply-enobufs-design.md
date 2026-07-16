# TUI PCAN 状态同步、工程 Apply 与 ENOBUFS 诊断设计

日期：2026-07-17

## 问题与现场证据

单 PCAN controller loopback 测试暴露了三个相关问题：

1. 周期发送前只刷新 Send 页持有的 `ChannelView`，Controller 页仍显示旧的
   `ControllerSnapshot`；两页还分别使用 `error-passive` 和 `ErrorPassive` 两种文本格式。
2. 工程 YAML 中的 `channel.controller` 不会被 TUI 加载为草稿，也不会自动应用。用户在
   YAML 设置 `loopback: true` 后，实际 PCAN 仍未启用硬件 loopback。
3. PCAN 在没有其他节点 ACK、也没有真正启用内部 loopback 时进入 `ERROR-PASSIVE`，现场
   为 TEC 128、REC 0。发送完成停止后，周期任务继续向长度为 10 的 SocketCAN TX 队列
   入队，最终收到 `ENOBUFS (os error 105)`。

Footer 不增加 controller state；状态只在 Send 和 Controller 页面显示。

## 方案比较

### 方案 A：增加 TX queue length

只能延后 ENOBUFS，不能解决缺少 ACK、位时序、接线或 loopback 未生效的问题，还会积压
更多过时报文，因此不采用。

### 方案 B：TUI 打开工程时无条件应用 controller

符合“一键运行”，但仅查看工程也会修改真实硬件、切换 Link 和 ctrlmode，不符合显式硬件
变更原则，因此不作为默认行为。

### 方案 C：工程草稿 + 显式 `--apply` + 原子状态事件

采用此方案。普通 `tui --project` 把工程 controller 配置加载到 Controller 页的
`Project Draft`，用户可查看 diff 后 Apply；需要自动配置时使用短参数 `--apply`。Send 与
Controller 由同一个状态事件更新。ENOBUFS 保留底层错误并补充实时控制器诊断。

## 工程配置语义

工程 YAML 是目标配置和会话配置的统一来源：

- `channel.interface`、FD 和 socket 配置决定 TUI 打开的 SocketCAN channel；
- DBC、recording、visualization 和 periodic 配置直接用于会话；
- `channel.controller` 表示期望的硬件配置。

普通启动：

```text
bustra tui --project project.yaml
  -> query actual controller
  -> open sockets
  -> load project controller as Controller Project Draft
  -> no hardware mutation until user confirms Apply
```

显式自动应用：

```text
sudo bustra tui --project project.yaml --apply
  -> validate and apply project controller before opening sockets
  -> query resulting controller
  -> open sockets with project socket configuration
  -> retain project values as the visible desired configuration
```

`--apply` 没有工程 controller 配置时返回明确启动错误。应用失败时不进入 TUI，完整输出
底层 netlink/驱动原因。

## 原子状态同步

新增单一 runtime 事件：

```text
ChannelStatus {
    channel: ChannelView,
    controller: ControllerSnapshot,
}
```

该事件由一次 `controller_snapshot()` 构造，并在以下位置发布：

- TUI 启动；
- Controller Refresh；
- socket 重连成功；
- 单次或周期发送前的硬件预检；
- 发送失败后的诊断刷新。

TUI 处理一个事件时同时更新 Send channel 和 Controller snapshot，不允许两个页面分别消费
不同时间点的数据。Controller Apply 成功事件同样携带对应的 `ChannelView`。Core 为
`ControllerState` 提供统一的 kebab-case label，两页都直接使用该 label。

## ENOBUFS 诊断

`BusError` 暴露底层 `raw_os_error()`。Linux errno 105 被识别为 ENOBUFS 后，runtime 立即
刷新 controller snapshot，并在原始错误后追加：

- controller state；
- TEC 和 REC，无法读取时显示 unknown；
- TX queue 已满且帧未完成发送；
- 检查 ACK 节点、bitrate/sample point、接线、共地和终端电阻；
- `local_echo` 不能替代物理 CAN ACK；controller loopback 是否能脱离 ACK 取决于具体驱动。

周期任务保持现有失败语义：本次 send 失败后进入 Failed 并停止，不自动增加 qlen、不自动
改变 loopback、one-shot 或 presume-ack。

## Controller Project Draft

Controller editor 增加 `set_project_draft(config, applied_at_start)`：

- Draft 列显示 YAML 目标值；
- 标题显示 `project draft loaded` 或 `project configuration applied at startup`；
- 当前值仍来自实时 snapshot；
- 用户编辑、diff、确认、Apply、失败后保留草稿等行为不变。

## 验证

- Core 测试覆盖统一 state label 和 `BusError::raw_os_error()`。
- TUI 测试用一个 `ChannelStatus` 同时渲染 Send/Controller，验证 state 文本一致且 TEC/REC
  来自同一 snapshot。
- CLI 参数测试覆盖 `tui --apply`。
- runtime 测试覆盖工程 controller draft 映射、`--apply` 缺少配置时的错误，以及 errno 105
  诊断包含 state/TEC/REC/ACK/loopback。
- 运行 workspace tests、Clippy `-D warnings`、格式检查和 release build。
- 真实 PCAN 验证由用户显式执行；自动测试不修改当前 `can0`。

## 实施记录

2026-07-17 已按本设计完成：

- `c1aa436`：记录设计；
- `eeacddb`：Core 提供统一 controller state label 和底层 errno；
- `36cba31`：TUI 使用原子 `ChannelStatus` 同步 Send/Controller，并载入工程草稿；
- `b4bb348`：增加 `tui --apply`，在 socket 打开前显式应用工程 controller；
- `afe23d5`：补充 ENOBUFS 实时控制器诊断。

验证结果：`cargo fmt --all --check`、workspace Clippy `-D warnings`、workspace 全目标测试和
release build 全部通过；共 109 项测试通过，1 项需要预先配置 `vcan0` 的集成测试被忽略。
生成的可执行文件为 `target/release/bustra`。整个自动验证过程未修改 `can0`。

## 后续现场修正

应用工程配置后，现场 `can0` 已明确显示 `<LOOPBACK>`，但仍为 ERROR-PASSIVE、TEC 128、
REC 0，并继续产生 ENOBUFS。Linux `peak_usb` 源码表明经典 PCAN-USB 将
`CAN_CTRLMODE_LOOPBACK` 映射为每个发送帧的 `PCAN_USB_TX_SRR`（self-reception request），
而不是一个通用的 ACK-free internal loopback 保证。因此，原设计中“真正 Apply hardware
loopback 即可完成单适配器测试”的推断不成立。

后续行为由
`docs/superpowers/specs/2026-07-17-can-loopback-help-concise-enobufs-design.md` 修正：TUI 只显示
简短现场诊断；README 解释 ACK、self-reception、local echo、vcan 和驱动差异。真实适配器
无其他 ACK 节点时不再建议依赖 `<LOOPBACK>`，单节点纯仿真使用 `vcan`。
