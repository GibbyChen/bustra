# Bustra 多通道 TUI 验证报告

日期：2026-07-20  
分支：`develop`  
实现提交：`22b7a26`、`2aa6aa6`

## 结论

多通道 TUI 的配置解析、状态模型、命令路由、并发 receiver 架构和通道隔离已实现。
自动化质量门全部通过，并在 `pcan_usb` can0 与 `pcan_usb_fd` can1 组成的真实
500 kbit/s Classical CAN 总线上完成 PTY 验收：26 项通过、0 失败、0 跳过、1 项不适用。

## 已通过

| 项目 | 结果 | 证据 |
| --- | --- | --- |
| 多 channel 工程解析 | PASS | `dual-pcan.yaml` 解析为 pcan_classic/can0 与 pcan_fd/can1，两个周期报文分别进入对应 SendEditor |
| 显式 interface 兼容 | PASS | project + `--interface vcan9` 只选择首 channel 并覆盖 interface |
| 活动 channel 切换 | PASS | `[`/`]` 循环切换，标题显示 name、interface、序号 |
| Send 命令路由 | PASS | 两个 channel 的 `entry_id=1` 分别产生携带 powertrain/chassis 的命令 |
| Controller 隔离 | PASS | channel status、snapshot、draft 和 error 按 channel 更新 |
| 周期任务隔离 | PASS | runtime 使用 `(channel, entry_id)`；相同 entry ID 可同时存在 |
| Trace/Messages 汇聚 | PASS | FrameStatistics 已按 interface/direction/id/fd 聚合 |
| Signals/Plots 隔离 | PASS | can0/can1 上相同 0x123 Engine.Speed 形成两份 latest value 和两条 series |
| 错误归属 | PASS | Error Log 消息包含 `[channel]`，inactive channel 错误保留在对应 editor |
| receiver 故障隔离 | PASS | 每 channel 独立 worker、sender 和 generation；旧 worker 事件不会污染 Apply 后的新 socket |
| 记录 header | PASS | runtime 使用全部已选 interface 构造 JSONL session header |
| Workspace tests | PASS | 120 passed、0 failed、1 ignored |
| Format/Clippy | PASS | `cargo fmt --check`；all-targets Clippy `-D warnings` |
| Release build | PASS | `cargo build --release --workspace` |

## 真实双 PCAN 验收

| 项目 | 结果 | 证据 |
| --- | --- | --- |
| 控制器基线 | PASS | can0/can1 均为 UP、500 kbit/s、sample point 0.875、SJW 1、restart 100 ms、ERROR-ACTIVE、TEC/REC 0/0 |
| 双通道启动与切换 | PASS | 初始标题为 `pcan_classic (1/2) interface=can0`；`]` 切到 can1，`[` 返回 can0 |
| Controller 状态隔离 | PASS | can0/can1 的 interface、driver、能力和状态分别正确；FD 适配器显示 data timing supported |
| 双向单次发送 | PASS | can0 发送 0x601 后 can1 收到 1/1；can1 发送 0x602 后 can0 收到 1/1，DLC 和 payload 完整匹配 |
| 双通道周期完成 | PASS | 两通道各自 Running -> Completed，Sent=5、missed=0 |
| 双通道周期停止 | PASS | 两通道重新启动后均可提前停止，Stopped、Sent=2、missed=0 |
| Trace 汇聚 | PASS | 同时显示 can0/can1、RX/TX、0x601/0x602 |
| Messages 隔离 | PASS | can0/can1 与 RX/TX/ID 形成六行独立统计，每行 Count=8 |
| Footer 全局计数 | PASS | 周期验收结束为 Rx=32、Tx=16；DBC 测试后为 Rx=38、Tx=16，符合 local echo 与物理接收模型 |
| Signals 隔离 | PASS | 相同 DBC ID 0x100 在 can0/can1 各生成 Mode、Speed、Current 三行 |
| Plots 隔离 | PASS | 同时存在 `can0:EngineData.*` 与 `can1:EngineData.*`，可选择并绘制 can1 series |
| DBC 错误归属 | PASS | 短帧分别记录 `[DBC] [pcan_classic]` 和 `[DBC] [pcan_fd]` |
| Send 能力错误 | PASS | can0 请求 FD 时记录 `[Send] [pcan_classic] ... Classical CAN only; CAN FD is not supported` |
| 通道错误隔离 | PASS | 切换到 can1 后不显示 can0 弹窗，can1 Send 状态未被改变 |
| Recording | PASS | `/tmp/bustra-dual-accept.jsonl` 包含 can0/can1、54 帧、`dropped_events=0` |
| 退出清理 | PASS | `q` 正常退出，无残留 TUI、periodic、capture 或 tmux 进程 |
| 最终控制器健康 | PASS | 两端仍为 ERROR-ACTIVE、TEC/REC 0/0；无 bus error、error warning/passive 或 bus-off |
| 最终物理计数 | PASS | can0 TX10/RX9，can1 TX9/RX10，两个方向完全闭合且 errors=0 |

TUI 自身在每个通道发送 `1 + 5 + 2 = 8` 帧，总 Tx=16。每帧产生发送接口的本地
echo 和另一个接口的物理接收，所以 Rx=32。额外的两个合法 DBC 帧产生 4 个 Rx，一个短
DBC 帧产生 2 个 Rx，最终 recording 的 38 Rx + 16 Tx = 54 帧，与文件记录完全一致。

## 观察项

can0 的内核 `RX dropped` 从 41 增至 68，can1 保持 0。与此同时，预期物理包、TUI 的
54/54 帧记录和所有 TX/RX 数量均闭合，Bustra `dropped_events=0`，接口 errors、bus-errors、
bus-off 和 TEC/REC 也均为 0。因此本轮不判定为 Bustra 丢帧缺陷，更可能是 `pcan_usb`
驱动的独立统计语义；后续应以最小单帧实验单独确认。
