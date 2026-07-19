# TUI 全功能测试缺陷修复设计

日期：2026-07-19  
范围：`2026-07-19-tui-full-functional.md` 中 F1–F4

## 目标

修复全功能测试发现的四项缺陷，同时保持现有全局快捷键、运行时错误提示和控制器交互语义：

1. 文本编辑态允许输入 `q`，不退出 TUI；
2. 文本编辑态允许输入 `!`，不打开 Error Log；
3. Send/Controller 本地校验错误既显示弹窗，也保留到全局 Error Log；
4. SocketCAN 接收时间戳不再包含等待首帧的时间。

## 方案比较

### 键盘路由

- 方案 A：所有 modal 都优先于全局快捷键。实现简单，但会改变确认框和错误框中 `q`、`!` 的既有行为。
- 方案 B：只让文本输入态优先于普通全局快捷键。保留 `Ctrl-C` 的绝对全局语义，也避免扩大交互变化。

采用方案 B。事件优先级为：`Ctrl-C` → 已打开的 Error Log → 文本输入编辑器 → `q`/`!` 全局快捷键 → 其它 modal → 当前视图快捷键。

### 本地错误留存

- 方案 A：App 通过比较弹窗前后状态推断新错误。会依赖编辑器内部呈现状态，且容易重复记录运行时错误。
- 方案 B：编辑器为本地操作错误维护一次性待记录事件；App 每次分发按键后取走并写入统一错误日志。运行时错误仍由 App 的 `RuntimeEvent` 路径记录。

采用方案 B。弹窗状态与日志事件分离，保证本地错误只记录一次，运行时错误不会重复。

### 接收时间戳

- 方案 A：把系统时间采样从 `read_frame().await` 前移动到成功返回后，改动小且修复当前统计、绘图、记录和回放的错误时间轴。
- 方案 B：读取 SocketCAN ancillary/hardware timestamp。精度更高，但需要扩展 socket 配置、内核能力探测和时间源语义，不适合作为本轮缺陷修复。

采用方案 A。本轮明确使用“用户态收到帧后的系统时间”；硬件时间戳另行设计。

## 实现结构

- `SendEditor`、`ControllerEditor` 增加文本输入态查询和一次性本地错误事件接口。
- `App` 统一封装两个编辑器的键盘分发；分发完成后把待记录错误写入 `[Send]` 或 `[Controller]` 日志。
- 编辑器收到的运行时失败继续只设置当前弹窗/状态，由既有 `RuntimeEvent` 分支记录日志。
- `SocketCanBus::receive` 在 Classical CAN 和 CAN FD 两条路径中均先等待帧，再生成 `timestamp_ns`。

## 回归验证

- App 键盘路由测试：普通状态 `q`/`!` 仍为全局快捷键；Trace、Send、Controller 文本输入态可接收适用字符；`Ctrl-C` 编辑态仍退出。
- 本地错误测试：触发 Send FD guard 和 Controller unsupported property，关闭弹窗后 Error Log 包含正确来源与原因，且每次只记录一次。
- SocketCAN 时间戳测试：在 `vcan0` 上先启动阻塞接收、延迟发送，断言帧时间戳位于发送后而非等待开始时。
- 运行 `cargo fmt --check`、定向测试、`cargo test --workspace`、Clippy、release build 和 ignored vcan 集成测试。

