# CAN Loopback 帮助与精简 ENOBUFS 提示设计

日期：2026-07-17

## 背景

TUI 当前在 errno 105/ENOBUFS 后附加 ACK、位时序、接线、终端和 loopback 的完整排障段落。
这些信息有诊断价值，但在 Send 错误弹窗和错误日志中占用过多空间。同时，Linux CAN
ctrlmode 的 `loopback` 语义由具体驱动实现：例如 `peak_usb` 将其映射为 self-reception
request，不能据此推断物理总线上不再需要 ACK。

## 方案比较

1. 把完整解释放入 TUI `?`：容易发现，但破坏 Help 仅显示全局与当前视图快捷键的约定。
2. 新建独立 `docs/help`：利于未来扩展，但当前项目没有用户手册导航体系，会增加入口成本。
3. README 增加通用 CAN 排障章节，TUI 只保留现场事实和操作方向：采用此方案。

当排障内容增长到影响 README 快速入门时，再整体迁移到
`docs/help/troubleshooting.md`，README 保留摘要和链接。

## TUI 错误内容

ENOBUFS 继续保留底层 I/O 错误，并追加一条简短诊断：

```text
TX queue full (ENOBUFS), state=error-passive, TEC=128, REC=0;
frames are not completing; check ACK and bus configuration
```

TUI 不展示 loopback 分类、驱动实现、接线清单或 PCAN 专用说明。非 ENOBUFS 错误保持原样。
周期发送失败行为不变：任务进入 Failed 并停止。

## README 结构

README 增加 `CAN 运行模型与故障排查`，包含：

- ACK、自动重发和 ENOBUFS 的因果关系；
- SocketCAN local echo、vcan、controller loopback 和外部回显的边界；
- 通用排查顺序：controller state/TEC/REC、ACK 节点、bit timing、接线/共地和终端；
- `peak_usb` 作为“驱动语义差异”小节中的一个实例，不作为顶层 PCAN 专章。

现有 `PCAN 与控制器配置` 改为通用 `CAN 控制器配置`。PCAN 工程样例仍保留在章节内部，
作为真实 SocketCAN 设备的配置实例。

## 一致性修正

- 不再把所有 `CAN_CTRLMODE_LOOPBACK` 统称为 ACK-free hardware internal loopback；
- 文档明确 `local_echo` 和 self-reception 都不提供物理 CAN ACK；
- 修正先前 PCAN/ENOBUFS 设计中“loopback 未应用”的结论：现场实际已显示 `<LOOPBACK>`，
  但 `peak_usb` 的 self-reception 仍未让无 ACK 的发送完成。

## 验证

- runtime 单元测试验证 ENOBUFS 包含原始错误、state、TEC/REC、ACK 和简短操作方向；
- 测试确保 TUI 文案不再包含 hardware loopback/local_echo 原理段落；
- 非 ENOBUFS 错误继续原样透传；
- 运行格式检查、workspace Clippy、workspace 全目标测试和 release build；
- 自动验证不修改真实 CAN 接口。

## 实施记录

2026-07-17 已完成：

- `3515f09`：记录本设计；
- `cca3650`：精简 ENOBUFS TUI 诊断并更新单元测试；
- `7bc8e09`：README 增加通用 CAN 排障章节，并修正旧设计中的 loopback 语义。

`cargo fmt --all --check`、workspace Clippy `-D warnings`、workspace 全目标测试和 release build
全部通过；109 项测试通过，1 项要求预先配置 `vcan0` 的集成测试被忽略。release 可执行文件为
`target/release/bustra`。用户修改的 PCAN YAML 和抓包文件未纳入提交，验证未操作真实 `can0`。
