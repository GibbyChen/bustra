# TUI 上下文 Help 与 Controller 错误弹窗设计

## 目标

精简 TUI 帮助信息，使 Help 只显示全局快捷键和当前标签页快捷键；同时移除
Controller 页固定占位的 Action 面板，把 Controller 错误改为可关闭、可换行的弹窗。

## Help 内容模型

Help 文本由当前标签页动态生成，结构固定为 `Global` 加当前视图名称。Global 只包含所有
标签页都适用的操作：退出、前后切换标签页以及打开或关闭 Help。

各视图只列出自身操作：

- Trace：编辑搜索、暂停或恢复 Trace 展示。
- Messages：当前没有视图专用快捷键。
- Signals：当前没有视图专用快捷键。
- Plots：选择信号、调整时间窗、切换 autoscale/include-zero。
- Send：编辑 ID/数据、切换 FD/BRS、发送。
- Controller：选择、编辑、切换、预览 Apply、刷新和丢弃草稿。
- Status：当前没有视图专用快捷键。

没有专用快捷键的视图统一显示 `No view-specific commands`，不把当前没有视觉效果的按键
写进 Help。

实现使用单一的 `help_text(tab)` 映射，避免渲染函数和测试各自维护一套内容。Help 弹窗的
开关行为保持不变。

## Controller 布局

Controller 主视图只保留顶部控制器摘要和 Properties 表格。删除底部 Action 面板后，表格
占用剩余高度，继续通过 `TableState` 自动滚动选中行。

草稿变更由 Draft 列直接表达。`APPLYING`、刷新结果和 Apply 成功摘要作为顶部摘要中的短
状态显示，不再占用独立面板。普通导航和编辑指令只在 Help 中说明。

## 错误弹窗

Controller editor 新增独立错误弹窗状态。以下错误统一进入该弹窗：

- 编辑不支持的属性；
- 数值解析或 Core 草稿校验失败；
- snapshot 不可用；
- runtime refresh/apply 和底层 netlink 错误。

弹窗标题为 `Controller Error`，文本自动换行，必须能显示底层错误尾部原因。`Enter` 或
`Esc` 关闭弹窗。Apply 失败后保留草稿；关闭弹窗即可修正或重试。`q` 和 `Ctrl-C` 仍是全局
退出指令，不被弹窗截获。

确认 Apply 和数值输入继续使用原有 modal；同一时刻最多显示一个 Controller modal。错误
优先于确认框和输入框渲染，进入错误状态时清除已经失效的确认框或输入框。

## 分层边界

- `bustra-tui::App` 负责根据当前 tab 选择 Help 内容。
- `ControllerEditor` 负责 Controller 状态摘要、错误状态和错误弹窗。
- runtime 与 Core 接口保持不变；`RuntimeEvent::ControllerError` 继续携带完整原始原因。
- 不引入全局通知系统，不改变其他标签页现有错误展示。

## 测试与验收

1. Help 单元测试逐个标签页确认包含 Global 和当前视图，且不包含其他视图标题或指令。
2. Controller 小终端渲染测试确认不存在 Action 面板且 Properties 使用新增高度。
3. 长 Controller 错误在 80x24 终端完整显示末尾原因。
4. 错误弹窗可通过 `Enter`/`Esc` 关闭，Apply 失败时草稿保留。
5. workspace tests、Clippy `-D warnings` 和 release build 全部通过。
