# Bustra 多通道 TUI 验证报告

日期：2026-07-20  
分支：`develop`  
实现提交：`22b7a26`

## 结论

多通道 TUI 的配置解析、状态模型、命令路由、并发 receiver 架构和通道隔离已实现。
自动化质量门全部通过；本轮环境没有任何 SocketCAN 接口，且当前用户不能创建 vcan，
所以真实双接口 PTY 验收待 PCAN 或 vcan 重新接入后补测。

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

## 当前环境阻塞

```text
bustra interfaces
  No SocketCAN interfaces found.

ip -details -statistics link show can0
  Device "can0" does not exist.

sudo ./scripts/setup-vcan.sh vcan0
  sudo: a terminal is required to read the password

ip link add dev vcan0 type vcan
  RTNETLINK answers: Operation not permitted
```

没有修改或创建任何网络接口，也没有遗留 TUI、tmux、capture 或 periodic 进程。

## 接口恢复后的补测步骤

1. 确认 can0/can1 均为 UP、500 kbit/s、ERROR-ACTIVE；
2. 启动 `bustra tui --project examples/dual-pcan.yaml`；
3. 验证标题为 pcan_classic 1/2，按 `]` 切换 pcan_fd 2/2；
4. 从两个 SendEditor 分别单次/周期发送，确认 Trace/Message interface 和计数；
5. 两接口发送相同 DBC ID，确认 Signals/Plots 仍按 interface 分离；
6. 切换 Controller 页核对 can0/can1 状态独立，不执行 Apply；
7. 退出后确认 TEC/REC、进程和临时日志清理。
