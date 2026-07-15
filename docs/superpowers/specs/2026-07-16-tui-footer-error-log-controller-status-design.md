# TUI 全局状态、错误日志与 Controller 状态表设计

日期：2026-07-16

## 背景

现有 `Status` 标签页主要重复展示 Footer 的 Rx/Tx、Send 的目标通道信息，以及
Controller 页的链路和控制器状态。用户必须切换页面才能看到记录状态和最近一次错误，
不适合持续监控。

本次调整删除独立 `Status` 标签页，把跨视图状态收敛到 Footer，把硬件控制器状态收敛到
Controller 页，并增加全局错误日志入口。

## Footer

Footer 在所有标签页持续显示：

- 当前运行状态：`LIVE`、`PAUSED` 或当前编辑状态。
- 全局 Rx/Tx 计数。
- `? help`、`! errors`、`q quit` 快捷键提示。
- 记录启用时，在 Footer 最末尾显示 `Recording` 动画。
- 存在 Dropped events 时显示高亮、动态变化的错误提示，并引导用户按 `!` 查看日志。

删除原来的 `Tab view` 文本；Tab 切换操作仍保留在 Help 中。

### Recording 动画

记录开启时，Footer 末尾依次显示：

```text
Recording
Recording.
Recording..
Recording...
```

动画每 250 ms 前进一帧，0 到 3 个点循环。记录未开启时不显示该字段。TUI 保留现有
50 ms 主刷新节奏，另设 250 ms 动画定时器，避免把动画速度隐式绑定到渲染频率。

### Dropped 提示

`Dropped events` 表示 runtime 向 TUI 有界事件队列投递失败的累计次数，不等价于
SocketCAN 内核丢帧或控制器硬件错误计数。计数大于零时，Footer 显示
`UI DROPPED <count> - press !`，并随 250 ms 动画帧在红色和黄色之间切换，以持续提醒
用户。首次发现计数增加时，把本次增量和累计值写入错误日志。

## 全局错误日志

`!` 在任意标签页打开错误日志弹窗；再次按 `!`、`Esc` 或 `Enter` 关闭。Help 的 Global
区增加该快捷键。弹窗保留最近 100 条错误，最新错误位于底部，覆盖以下来源：

- `Dropped events` 计数增长；
- DBC 解码失败；
- runtime 接收错误；
- 单次发送与周期发送错误；
- Controller 刷新或应用错误。

错误日志只记录错误，不把正常发送或正常 Controller 操作混入。各编辑器原有的就地错误
弹窗继续保留，便于立即处理；全局日志用于跨页面追溯。

## 标签页调整

删除 `Status` 标签页，标签页顺序变为：

```text
Trace | Messages | Signals | Plots | Send | Controller
```

原 Status 页中的信息按职责迁移：

- Rx/Tx、Recording、Dropped：Footer；
- 错误：全局错误日志；
- interface、driver、link、controller state、TEC、REC：Controller 的 Status 表；
- socket 模式、FD 能力、local echo：Send 的目标通道标题继续显示。

## Controller Status 表

Controller 页顶部原来的单行描述块改为一行 `Status` 表，列为：

| Interface | Driver | Link | State | TEC | REC |
| --- | --- | --- | --- | --- | --- |
| 接口名 | 驱动名 | UP/DOWN | 控制器状态 | 发送错误计数 | 接收错误计数 |

控制器未提供错误计数时，TEC/REC 显示 `unknown`。刷新、应用中的操作状态保留在 Status
表标题中。下方 `Properties` 表及其编辑、确认和错误弹窗行为不变。

## 验证

- 单元测试覆盖标签页删除、Footer 文本、Recording 0-3 点循环、Dropped 动态提示、错误
  日志快捷键和容量，以及 Controller Status 的 TEC/REC 渲染。
- 运行 workspace tests、Clippy `-D warnings` 和 release build。
- 用 80x24 终端尺寸渲染全部标签页，防止最小常用尺寸下布局越界。

