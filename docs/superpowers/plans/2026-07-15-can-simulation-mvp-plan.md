# Bustra CAN 仿真 MVP 实现计划

依据：[CAN 仿真 MVP 设计](../specs/2026-07-15-can-simulation-mvp-design.md)

## 阶段 1：Workspace 与核心领域

1. 创建五个 crate 的 Cargo workspace，统一 lint、edition 和依赖版本。
2. 在 `bustra-core` 实现 CAN ID、帧、方向、帧类型及校验错误。
3. 实现过滤表达式、聚合统计和 YAML 工程配置。
4. 为合法/非法 CAN/CAN FD 帧、过滤组合、统计及配置补充单元测试。
5. 运行格式化、lint 和 workspace 测试后提交。

## 阶段 2：SocketCAN 与基础 CLI

1. 在 `bustra-socketcan` 实现异步 Classical CAN/CAN FD 打开、收发与帧转换。
2. 实现接口枚举和清晰的 Linux I/O 错误上下文。
3. 在 `bustra-cli` 实现 `interfaces`、`capture`、原始 `send`。
4. 增加 CLI 参数解析测试和可选 `vcan` 集成测试。
5. 验证无 CAN 接口时的失败路径后提交。

## 阶段 3：DBC

1. 选择维护中的 Rust DBC 解析库并封装到 `bustra-dbc`。
2. 实现常见信号的 Intel/Motorola 解码、缩放、枚举和消息匹配。
3. 实现从物理信号值编码数据帧，并校验范围与复用条件。
4. 提供示例 DBC 和覆盖位序、符号、缩放、枚举的测试。
5. 将 DBC 解码和信号发送接入 CLI 后提交。

## 阶段 4：日志、周期发送与回放

1. 在 `bustra-core` 实现 JSONL v1 writer/reader 和 schema 校验。
2. 实现基于单调时钟的周期调度与 missed-deadline 策略。
3. 实现 `periodic`、`inspect`、`replay`，并接入 `capture --output`。
4. 测试日志 round-trip、截断恢复、回放方向默认值、速度换算和取消。
5. 完成 CLI 端到端冒烟测试后提交。

## 阶段 5：TUI

1. 在 `bustra-tui` 将终端输入、应用状态更新和渲染分离。
2. 实现 Trace、Messages、Signals、Send 和 Status 视图。
3. 实现暂停呈现、过滤搜索、容量限制、帮助和安全终端恢复。
4. 将 SocketCAN、DBC、记录和发送命令通过应用事件接入。
5. 测试状态 reducer 和固定尺寸终端快照/行为后提交。

## 阶段 6：验收与文档

1. 添加示例 YAML、DBC、`vcan` 配置脚本和集成测试说明。
2. 编写 README，覆盖安装、权限、CLI/TUI 快速开始、日志和已知限制。
3. 在可用环境运行 `vcan` 收发、记录、检查和回放验收；不可用时记录准确原因。
4. 运行 `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 和 `cargo test --workspace --all-targets`。
5. 检查 Git 工作树、提交最终收尾并汇报提交列表与验证结果。
