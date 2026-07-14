# Bustra

Bustra 是一个面向 Linux、无屏测试台架和自动化环境的 CAN/CAN FD 分析与仿真工具。它使用 SocketCAN，提供同一个 `bustra` 可执行文件下的 CLI 与 SSH 友好 TUI。

当前 MVP 支持：

- SocketCAN、`vcan`、Classical CAN 和 CAN FD。
- 实时 Trace、ID/掩码/方向/接口/帧类型过滤和周期统计。
- DBC Intel/Motorola、signed/unsigned、缩放、枚举、常见 multiplexing 编解码。
- 原始帧和 DBC 信号发送、无漂移周期发送。
- JSONL v1 日志、离线过滤查看和变速回放。
- YAML 工程配置。
- Trace、Messages、Signals、Send、Status 五视图 TUI。

## 构建

需要 Linux 和 Rust stable：

```bash
cargo build --release
./target/release/bustra --help
```

程序不会自动修改网络接口或提权。真实 CAN 设备请先用发行版提供的 `iproute2` 配置。创建测试用 `vcan0`：

```bash
sudo ./scripts/setup-vcan.sh vcan0
./target/release/bustra interfaces
```

## CLI 快速开始

抓取 10 帧并加载 DBC：

```bash
bustra capture --interface vcan0 --count 10 --dbc examples/vehicle.dbc
```

发送原始帧；低数值扩展帧使用 `e:` 前缀：

```bash
bustra send --interface vcan0 --id 0x100 --data "01 D2 04 FB 00 00 00 00"
bustra send --interface vcan0 --id e:0x123 --data "01 02"
bustra send --interface vcan0 --id 0x123 --data "00 01" --fd --brs
```

按 DBC 物理值编码后发送：

```bash
bustra send --interface vcan0 --dbc examples/vehicle.dbc \
  --message EngineData --signal Mode=1 --signal Speed=123.4 --signal Current=-5
```

周期发送 10 次：

```bash
bustra periodic --interface vcan0 --id 0x100 \
  --data "01 D2 04 FB 00 00 00 00" --period 100ms --count 10
```

### 过滤器

一个过滤表达式内用逗号连接 AND 条件；重复 `--filter` 表示 OR：

```text
0x123
id=0x100/0x700
id=e:0x18DAF110,interface=can0,direction=rx,fd=true
format=extended,kind=data
```

支持的键为 `id`、`interface`/`if`、`direction`/`dir`、`format`、`fd`、`kind`。

## 记录、检查与回放

```bash
bustra capture --interface vcan0 --output run.jsonl
bustra inspect run.jsonl --filter 0x100
bustra replay run.jsonl --interface vcan0 --speed 2
```

安全起见，`replay` 默认只注入日志里原方向为 Tx 的帧。`capture` 产生的帧通常为 Rx，必须显式使用 `--direction any` 才会回放：

```bash
bustra replay run.jsonl --interface vcan0 --direction any
```

## TUI

```bash
bustra tui --interface vcan0 --dbc examples/vehicle.dbc --output tui.jsonl
```

常用按键：

- `Tab`/`Shift-Tab`：切换视图。
- `/`：编辑 Trace 搜索；`Enter` 完成。
- `Space`：暂停/恢复 Trace 呈现，后台统计和记录不会暂停。
- `i`/`d`：在 Send 页编辑 ID/数据。
- `f`/`b`：在 Send 页切换 CAN FD/BRS；`s` 发送。
- `?`：帮助；`q` 或 `Ctrl-C`：退出。

## YAML 工程

[示例工程](examples/project.yaml)保存通道、DBC、过滤器、记录策略和周期帧。相对路径以工程文件所在目录为基准。显式命令行参数覆盖工程值：

```bash
bustra capture --project examples/project.yaml --count 20
bustra send --project examples/project.yaml --message EngineData --signal Speed=80
bustra periodic --project examples/project.yaml
bustra tui --project examples/project.yaml
```

## 测试

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --all-targets
```

已配置 `vcan0` 后可运行真实 SocketCAN 集成测试：

```bash
cargo test -p bustra-socketcan --test vcan -- --ignored --nocapture
```

## 当前边界

MVP 暂不包含远程 Agent/RPC、LIN/J1939/UDS、通用脚本引擎、故障注入、插件 ABI，以及 BLF/ASC/MDF 等日志格式。详细架构和后续边界见[设计文档](docs/superpowers/specs/2026-07-15-can-simulation-mvp-design.md)。
