# TUI 跨页面选择与编辑高亮设计

## 目标

让 TUI 中具有选择或编辑行为的页面与 Controller 页采用一致的视觉反馈：当前表格行显示
高亮背景和 `>` 标记，正在编辑的输入字段显示高亮。没有选择语义的内容不创建虚假焦点。

## 统一视觉规则

表格选择统一使用 Controller 页现有样式：选中行使用深灰背景、白色前景，并显示 `> `
highlight symbol。样式由 TUI 内部共享函数提供，避免 Controller、Messages、Signals 和
Plots 分别定义颜色。

输入字段在编辑期间使用深灰背景、白色前景和粗体；编辑结束或取消后恢复普通样式。高亮
只表达当前焦点，不改变数据颜色所表达的错误或能力状态。

## 各页面行为

### Trace

Trace 不增加帧行选择。进入 `/` 搜索编辑时，高亮标题中的 search 输入区域；`Enter` 或
`Esc` 离开编辑后取消高亮。Trace 表格继续按时间倒序展示。

### Messages

Messages 改为 stateful table。`Up`/`Down` 调整独立的 message row selection，选中行采用统一
高亮。选择上限以当前 statistics snapshot 行数计算；帧到达导致列表变化时自动把 index
收敛到有效范围。

### Signals

Signals 增加独立的 signal row selection，不复用 Plots 的 signal series index。`Up`/`Down`
按当前展开后的 DBC signal 行数移动，选中行采用统一高亮。消息更新导致行数减少时自动收敛
index。

### Plots

保留现有 signal series selection、图表和窗口控制逻辑，只把左侧信号表改为统一的
stateful-table 高亮样式。`Up`/`Down` 行为不变。

### Send

进入 `i` 编辑 CAN ID 时高亮 ID 行；进入 `d` 编辑 data 时高亮 Data 行。`Enter` 提交或
`Esc` 退出编辑后恢复普通样式。FD/BRS 是即时切换，不引入持续焦点。

### Controller 与 Status

Controller 保持现有行选择、输入框和 modal 行为。Status 没有可选择或编辑内容，因此不显示
焦点高亮。

## 输入路由与 Help

`Up`/`Down` 根据当前 tab 只更新对应页面的 selection：Messages、Signals、Plots 和
Controller 互不共享 index。其他页面收到 `Up`/`Down` 时不改变隐藏状态。

上下文 Help 为 Messages 和 Signals 增加 `Up / Down Select row`。Trace、Plots、Send、
Controller 和 Status 的 Help 规则保持现有设计。

## 状态边界

- `selected_message` 只服务 Messages statistics rows。
- 新增 `selected_signal_row` 只服务 Signals 展开表。
- `selected_signal` 继续只服务 Plots signal series。
- `editor` 继续作为 Trace search 和 Send ID/Data 的编辑焦点来源。
- 所有 selection 只存在于 TUI，不进入 Core 或 runtime，也不影响接收、发送和记录。

## 测试与验收

1. reducer 测试确认 Messages、Signals、Plots 的 `Up`/`Down` 只改变本页 index，并正确限制
   空列表、首行和末行边界。
2. 终端 buffer 测试确认 Messages、Signals、Plots 选中行包含 `>` 标记和统一背景样式。
3. Trace search、Send ID 和 Send Data 在编辑期间高亮，`Enter`/`Esc` 退出编辑后恢复。
4. Status 不出现选择标记；Controller 原有选择和错误 modal 测试继续通过。
5. Help 测试确认 Messages/Signals 只显示 Global 和本页选择指令。
6. workspace tests、Clippy `-D warnings`、release build 和 vcan TUI 冒烟全部通过。
