# Bustra CAN Pro 扩展实现计划

依据：[CAN Pro 扩展设计](../specs/2026-07-15-can-pro-expansion-design.md)

## 里程碑 1：控制器能力与配置

1. 在核心层定义控制器状态、bit timing、ctrlmode、能力支持状态和配置 diff。
2. 扩展 YAML channel，加入向后兼容的 `controller` 与 `socket` 配置。
3. 在 SocketCAN 层读取 netlink 控制器信息和 bit timing constant。
4. 实现 `link list/show/capabilities` 只读命令和稳定 JSON 输出。
5. 实现 `link diff/apply/up/down/restart`，显式处理权限、接口状态恢复和不支持能力。
6. 使用 `can0` 做只读 PCAN 验证，使用 `vcan0` 做可变配置测试。
7. 格式化、lint、测试并提交。

## 里程碑 2：Socket 模式与回环

1. 将 `local_echo`、`receive_own`、错误 mask、join filters 和时间戳暴露为统一 socket options。
2. 接收并结构化解析 SocketCAN error frame，补充 bus state/error counter 事件。
3. 实现 `loopback test`，覆盖 vcan local echo、receive-own 和双 socket 行为。
4. 实现安全的单向 bridge，加入指纹时间窗、hop 和速率保护；再增加显式双向模式。
5. 将模式状态和统计接入 CLI/TUI Status。
6. 完成 vcan 集成测试并提交。

## 里程碑 3：信号时间序列与图形化

1. 在核心层实现有界 SignalSeries、时间窗裁剪、min/max/avg 和 stale 状态。
2. 实现 min/max bucket downsample，确保高频尖峰可见且内存有上限。
3. 扩展 YAML `plots` 配置，支持信号选择、时间窗、量程和颜色。
4. 在 TUI 增加 `Plots` 页，绘制多信号折线/散点图和图例。
5. 支持自动/DBC/用户量程、暂停显示和窗口切换。
6. 使用 DBC 样例和合成时间序列做 reducer/渲染测试后提交。

## 里程碑 4：专业分析视图

1. 扩展统计为周期 min/max/avg、jitter、timeout 和 last-seen。
2. 增加总线负载估算，并明确 Classical/FD 与 stuffing 假设。
3. Trace 增加相对时间、delta、ASCII 和 payload 变化高亮。
4. 增加 Channels 与 Errors 页，显示 ctrlmode、bus state、错误计数和告警。
5. 完成高频/时间回退/错误状态测试后提交。

## 里程碑 5：发送表与 Restbus

1. 将发送调度扩展为多任务注册表，支持 enable/disable、burst、phase、duration 和 jitter。
2. 增加 Data/RTR、标准/扩展和 FD flags 完整编辑。
3. 增加 counter、XOR/SUM/CRC8 常见算法和可配置 bit/byte placement。
4. 实现按 DBC 节点建立 Restbus 消息集合和信号热修改。
5. 在 TUI 增加 Transmit 页，完成暂停、热编辑和 missed deadline 测试后提交。

## 里程碑 6：网关与故障注入

1. 实现 bridge 规则：过滤、ID rewrite、数据 patch 和信号映射。
2. 实现 drop、delay、duplicate、bit flip、DLC 修改和 signal override。
3. 加入 dry-run、命中计数、速率限制和回环保护。
4. 使用两个 vcan 接口做端到端测试后提交。

## 里程碑 7：日志与离线分析

1. 增加 candump 导入/导出和 ASC 基础导入/导出。
2. 增加分卷、压缩、环形缓存、pre/post trigger 和书签。
3. 记录控制器配置、DBC hash、错误事件和发送来源。
4. 让离线 Trace/Plots/统计复用在线模型。
5. 完成格式 round-trip、截断恢复和大日志流式测试后提交。

## 里程碑 8：协议子项目

ISO-TP、UDS 和 J1939 分别创建设计文档与计划；不在缺少协议级验收标准时把它们耦合进底层 CAN 扩展。

## 每阶段质量门槛

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --all-targets
cargo build --release --workspace
```

真实 `can0` 的配置/发送测试默认 ignored；只读能力探测默认执行。所有会改变控制器或注入总线的验收命令在报告中单独列出。
