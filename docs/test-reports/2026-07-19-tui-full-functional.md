# Bustra TUI 全功能测试报告

日期：2026-07-19  
分支：`develop`  
测试对象：`target/release/bustra`，以及仅用于 Controller Apply 验证的临时 capability 副本  
结论：118 项中 **PASS 113 / FAIL 4 / BLOCKED 0 / N/A 1**。

修复复测：F1–F4 已在提交 `9ef3c69`、`a24d50d` 中修复，**4/4 PASS，遗留缺陷 0**。
下方 118 项矩阵保留首次全量测试的原始结果，避免改写缺陷发现证据。

## 0. 缺陷修复复测

| 缺陷 | 状态 | 修复后证据 |
| --- | --- | --- |
| F1：编辑态 `q` 退出 | PASS | 真实 tmux PTY 的 Send/Edit name 输入后显示 `Frame 1q!`，session 保持运行；编辑态 `Ctrl-C` 仍正常退出 |
| F2：编辑态 `!` 打开 Error Log | PASS | 同一 PTY 中 `!` 保留在名称输入框，没有打开 Error Log；Trace/Send 确定性键盘路由测试通过 |
| F3：本地错误不留存 | PASS | 真实 can0 TUI 中 Send FD guard 留存为 `#0001 [Send] ... Classical CAN only`；Controller `data_bitrate` guard 留存为 `#0001 [Controller] ... unsupported` |
| F4：receive 时间戳采样过早 | PASS | can1 以 100 ms 周期发送 3 帧、can0 接收时间差为 99.837551 ms 和 100.270133 ms；异步顺序测试保证时间戳在 receive future 完成后采样 |

修复后质量门禁：`cargo fmt --check`、Clippy `-D warnings`、release workspace build 均通过；
`cargo test --workspace` 为 **113 passed / 0 failed / 1 ignored**。本次复测时 `vcan0` 已不存在，
因此 ignored vcan 测试不能再次运行，但 F4 已由确定性测试和两个真实 PCAN 的 500 kbit/s 总线覆盖。
测试后 can0/can1 仍为 `ERROR-ACTIVE`、TEC/REC 0/0，未修改控制器配置，也没有遗留 tmux session。

## 1. 范围与方法

本轮不只运行现有单元测试，还在真实 PTY 中逐页操作 TUI，覆盖 Global、Trace、Messages、
Signals、Plots、Send、Controller、Help、Error Log、Footer、Recording、工程加载、小终端和窗口
缩放。总线测试同时使用 `vcan0` 和两个真实 PCAN 适配器。

逐项状态含义：

- `PASS`：通过真实 PTY、真实/虚拟总线或确定性自动化测试验证；
- `FAIL`：结果与交互语义或 README 承诺不一致；
- `BLOCKED`：环境阻塞且没有替代证据；本轮最终为 0；
- `N/A`：当前硬件拓扑不具备必要条件。

## 2. 环境与最终硬件状态

| 接口 | 设备 | 最终模式 |
| --- | --- | --- |
| `can0` | `peak_usb` / `pcan_usb`，Classical-only | UP，500000 bit/s，sample point 0.875，SJW 1，restart 100 ms，loopback off |
| `can1` | `peak_usb` / `pcan_usb_fd`，FD-capable | UP，500000 bit/s，sample point 0.875，SJW 1，restart 100 ms，FD off，loopback off |
| `vcan0` | Linux virtual CAN | UP，用于 Classical 和 FD+BRS 正路径 |

最终 `can0`、`can1` 均为 `ERROR-ACTIVE`，TEC/REC 均为 0/0。测试结束后没有残留
TUI、capture、periodic 进程或 tmux session。

## 3. 118 项测试矩阵

### 3.1 Global（12 项）

| ID | 状态 | 功能 | 证据 |
| --- | --- | --- | --- |
| G01 | PASS | 在真实 PTY 启动并恢复终端 | tmux 160×48 启动 `tui`，退出后 session 正常结束 |
| G02 | PASS | 普通状态 `q` 退出 | 多个 disposable session 用 `q` 正常退出 |
| G03 | PASS | `Ctrl-C` 全局退出 | 编辑态 disposable session 中 `Ctrl-C` 仍按 Help 约定退出 |
| G04 | PASS | `Tab` 下一视图 | Trace→Messages→Signals→Plots→Send→Controller |
| G05 | PASS | `Shift-Tab` 上一视图与环绕 | Controller→Trace 后 `BTab` 回 Controller |
| G06 | PASS | `?` 打开/再次按下关闭 Help | PTY 实测 toggle |
| G07 | PASS | `Esc` 关闭 Help | PTY 实测关闭后底层页面保持 |
| G08 | PASS | `!` 打开 Error Log | 空日志与 DBC 错误日志均实测 |
| G09 | PASS | `!`、`Enter`、`Esc` 关闭 Error Log | 三种关闭路径均实测 |
| G10 | **FAIL** | 编辑态输入字母 `q` | Send Edit name 中输入 `q` 会直接退出 TUI，见缺陷 F1 |
| G11 | **FAIL** | 编辑态输入字符 `!` | `!` 被全局 Error Log 抢占，无法写入输入框，见缺陷 F2 |
| G12 | PASS | 编辑态其它优先级 | `?` 可写入 Name，`Tab` 不切页，`Esc` 取消，`Ctrl-C` 保持全局退出 |

### 3.2 Trace（8 项）

| ID | 状态 | 功能 | 证据 |
| --- | --- | --- | --- |
| T01 | PASS | 实时帧表格 | can1→can0 的 ID、DLC、payload、方向、接口均正确 |
| T02 | PASS | DBC message 列 | ID 0x100 显示 `EngineData` |
| T03 | PASS | `/` 进入 Search 编辑 | Footer 显示 `EDIT Search`，输入区高亮 |
| T04 | PASS | Search 输入、Backspace、Enter | 清理错误注入字符后输入 `100` 并完成编辑 |
| T05 | PASS | Search 过滤 | `100` 只显示匹配 ID；`0x100` 不匹配当前显示格式 |
| T06 | PASS | `Space` 暂停/恢复 Trace 呈现 | PAUSED 时表格冻结，恢复后补显新帧 |
| T07 | PASS | 暂停不停止后台处理 | PAUSED 期间 Rx 15→20，统计与 recording 继续 |
| T08 | **FAIL** | 接收时间戳准确性 | 首个等待时间进入帧 timestamp，污染统计/绘图，见缺陷 F4 |

### 3.3 Messages（6 项）

| ID | 状态 | 功能 | 证据 |
| --- | --- | --- | --- |
| M01 | PASS | 按接口/方向/ID/类型聚合 | can0 RX 的 0x100、0x200 分成两行 |
| M02 | PASS | Count 更新 | 0x100=20、0x200=3，与发帧数一致 |
| M03 | PASS | Period/Hz/Jitter 列渲染 | 字段实时更新；数值准确性受 F4 影响 |
| M04 | PASS | Changed mask 与 Last data | 第二组 payload 后 mask/data 更新 |
| M05 | PASS | Up/Down 选择与高亮 | `>` 在两行之间移动 |
| M06 | PASS | 选择边界与页面状态独立 | 上下界钳制，自动测试同时覆盖数据缩减 |

### 3.4 Signals（6 项）

| ID | 状态 | 功能 | 证据 |
| --- | --- | --- | --- |
| S01 | PASS | DBC 信号表 | EngineData 解出 Mode、Speed、Current 三行 |
| S02 | PASS | 枚举显示 | Mode 显示 `Standby (2)` |
| S03 | PASS | 缩放与单位 | Speed 显示数值及 `km/h` |
| S04 | PASS | signed 信号与单位 | Current 显示数值及 `A` |
| S05 | PASS | Up/Down 选择、高亮和边界 | 多次 Down 后钳制，Up 返回上一行 |
| S06 | PASS | 最新值替换 | 第二组 0x100 payload 后值更新而非新增重复 message |

### 3.5 Plots（8 项）

| ID | 状态 | 功能 | 证据 |
| --- | --- | --- | --- |
| P01 | PASS | 无信号空状态 | 显示 `No numeric DBC signals received yet.` |
| P02 | PASS | 数值 signal series 列表 | Current、Mode、Speed 三条 series |
| P03 | PASS | 图表与 summary | title 显示 samples/min/avg/max，Braille 折线正常 |
| P04 | PASS | Up/Down 选择信号 | Current→Mode，越界钳制 |
| P05 | PASS | `+` 增大窗口 | PCAN 工程 30 s→31 s |
| P06 | PASS | `=` 作为 `+` 别名 | 窗口继续增加 |
| P07 | PASS | `-` 缩小且最小 1 s | 连续 15 次后 x 轴保持 -1..0，再减不低于 1 s |
| P08 | PASS | `a` autoscale/include-zero | y 轴从紧凑范围切换到包含零点范围 |

### 3.6 Send（31 项）

| ID | 状态 | 功能 | 证据 |
| --- | --- | --- | --- |
| SD01 | PASS | Controller 风格布局 | Target、Messages、Properties 三段正常 |
| SD02 | PASS | 实时目标状态 | can0 显示 peak_usb/UP/error-active/Classical/echo on |
| SD03 | PASS | Left/Right focus 刷新 | ACTIVE 标题、`>` 与非活动上下文样式立即变化 |
| SD04 | PASS | Messages/Properties Up/Down | 两个焦点分别选择并钳制边界 |
| SD05 | PASS | `n` 新增报文 | 新增 Frame 2 并选中 |
| SD06 | PASS | `c` 克隆报文 | 配置复制，名称追加 copy，entry id 保持唯一 |
| SD07 | PASS | Delete 删除 | tmux `DC` 路径实测 |
| SD08 | PASS | `x` 删除 | 字符快捷键实测 |
| SD09 | PASS | 至少保留一条 | 最后一条删除弹出明确错误 |
| SD10 | PASS | Name 编辑与 Enter 确认 | Frame 1→TUI Frame |
| SD11 | PASS | 输入框 Esc 取消 | 追加 X 后 Esc，原名称不变 |
| SD12 | PASS | ID 编辑与 `e` 别名 | 0x123→0x321 |
| SD13 | PASS | ID 格式与范围 | 0x800 自动作为 extended；`s:0x800` 明确拒绝 |
| SD14 | PASS | Data 编辑 | 8-byte payload 正常保存 |
| SD15 | PASS | Classical payload 上限 | 第 9 byte 被拒绝并显示最大 8 |
| SD16 | PASS | Space 切换 Manual/Periodic | 支持双向切换，schedule support 同步变化 |
| SD17 | PASS | Classic-only FD guard | can0 提示硬件不支持 CAN FD，值不改变 |
| SD18 | PASS | BRS guard | 未启用 FD 时提示 `BRS requires CAN FD` |
| SD19 | PASS | FD-capable + Classical socket guard | can1 提示 `channel.fd: true` 并重启 TUI |
| SD20 | PASS | FD socket + controller FD off guard | can1 提示先应用 FD controller 配置 |
| SD21 | PASS | vcan FD+BRS 正路径 | 12-byte FD+BRS，Sent=1，Footer Rx=1/Tx=1 |
| SD22 | PASS | period_ms 编辑 | 100→50→500→100 |
| SD23 | PASS | initial_delay_ms 编辑 | 0→25 |
| SD24 | PASS | count 编辑与 unlimited | empty↔5 均正常 |
| SD25 | PASS | schedule 数值边界 | period=0、count=0 均给明确错误 |
| SD26 | PASS | Runtime 字段只读 | state 编辑提示 read-only |
| SD27 | PASS | `s` 真实单次发送 | can1 JSONL 收到 0x321、8 bytes 完全一致；Sent 0→1→2 |
| SD28 | PASS | 有限周期 Running→Completed | 500 ms、count 5；can1 捕获 5/5，missed=0 |
| SD29 | PASS | 无限周期启动/停止与 Failed 呈现 | 实测 Running→Stopped；Failed 状态由确定性测试覆盖 |
| SD30 | PASS | 运行中编辑/删除保护 | 两条路径均要求先 stop；任务保持 Running |
| SD31 | **N/A** | 两个真实 FD 节点正路径 | 只有 can1 支持 FD，can0 无法作为 FD ACK 节点；由 SD21 覆盖虚拟正路径 |

### 3.7 Controller（25 项）

| ID | 状态 | 功能 | 证据 |
| --- | --- | --- | --- |
| C01 | PASS | Status interface/driver/link/state | can0、can1 均显示 peak_usb、UP、error-active |
| C02 | PASS | TEC/REC | 真实设备显示 0/0；无计数设备显示 unknown 的测试通过 |
| C03 | PASS | 工程 Controller 载入 Draft | PCAN 工程显示 `project draft loaded` |
| C04 | PASS | Link state 编辑 | Space 把 draft on→off；未 Apply 不影响真实设备 |
| C05 | PASS | nominal bitrate 编辑 | Enter/`e`、确认、Esc 取消、empty 错误均验证 |
| C06 | PASS | nominal sample_point | can0/can1 显示 0.875 且字段 supported |
| C07 | PASS | nominal SJW | 显示 1，能力和限制来自驱动 |
| C08 | PASS | data_bitrate capability | can0 unsupported 弹窗；can1 supported |
| C09 | PASS | data_sample_point capability | can0 unsupported；can1 supported |
| C10 | PASS | data_sjw capability | can0 unsupported；can1 supported |
| C11 | PASS | restart_ms 编辑 | 100→101→100 两次真实 Apply 成功 |
| C12 | PASS | termination capability | 两设备 unsupported，编辑给明确弹窗 |
| C13 | PASS | loopback draft toggle | unknown* 能力可形成 draft/diff，不会被误报为 ACK-free |
| C14 | PASS | listen_only 字段 | Current/Draft/unknown* 正确呈现 |
| C15 | PASS | triple_sampling 字段 | Current/Draft/unknown* 正确呈现 |
| C16 | PASS | one_shot 字段 | Current/Draft/unknown* 正确呈现 |
| C17 | PASS | berr_reporting 字段 | 工程 draft 与 live current 差异正确 |
| C18 | PASS | fd mode capability | can0 unsupported；can1 supported 且当前 off |
| C19 | PASS | presume_ack 字段 | Current/Draft/unknown* 正确呈现 |
| C20 | PASS | fd_non_iso 字段 | can0 unsupported；can1 unknown* |
| C21 | PASS | cc_len8_dlc 字段 | Current/Draft/unknown* 正确呈现 |
| C22 | PASS | `x` discard draft | 所有 Draft 清为 `-`，显示 `draft discarded` |
| C23 | PASS | `r` refresh | 显示 APPLYING 后 `snapshot refreshed`，状态仍一致 |
| C24 | PASS | `a` diff/确认/取消 | 显示 requires DOWN、warning；`n`/Esc 均取消 |
| C25 | PASS | 真实 Apply 与 socket 自动恢复 | restart 100→101→100；每次 applied 1，恢复后 Rx 3→6 |

### 3.8 Help / Error Log / Footer（10 项）

| ID | 状态 | 功能 | 证据 |
| --- | --- | --- | --- |
| H01 | PASS | Trace Help | 只含 Global 与 Trace `/`、Space |
| H02 | PASS | Messages Help | 只含 Global 与 Up/Down |
| H03 | PASS | Signals Help | 只含 Global 与 Up/Down |
| H04 | PASS | Plots Help | 只含 Global 与 Up/Down、+/-、a |
| H05 | PASS | Send Help | 只含 Global 与 Send 当前指令 |
| H06 | PASS | Controller Help/无 Action 面板 | 只含 Global 与编辑/apply/refresh/discard；页面无 Action panel |
| H07 | PASS | DBC/runtime 错误入日志 | 短帧记录为 `#0001 [DBC] ... expected 8, got 1` |
| H08 | **FAIL** | 本地 Send/Controller 错误留存 | 弹窗关闭后 `!` 显示 No errors，违反 README，见 F3 |
| H09 | PASS | Footer LIVE/PAUSED、Rx/Tx | 真实暂停、接收、发送均更新；无 Tab view 提示 |
| H10 | PASS | Recording/DROPPED | Recording 0..3 点每 250 ms；10k vcan/2.5k 真实 stress dropped=0，告警路径由测试覆盖 |

### 3.9 Project / Runtime / Terminal（8 项）

| ID | 状态 | 功能 | 证据 |
| --- | --- | --- | --- |
| R01 | PASS | project interface/socket/DBC | `examples/project.yaml` 解析为 vcan0、echo on、vehicle.dbc |
| R02 | PASS | periodic preload 不自动启动 | EngineData/0x100/Periodic/Idle；按 p 后 count 10 完成 |
| R03 | PASS | controller draft 不隐式 Apply | 普通 project 只显示 draft，真实 loopback 保持 off |
| R04 | PASS | `--apply` 缺 controller 错误 | `examples/project.yaml --apply` 启动前明确报错 |
| R05 | PASS | startup `--apply` no-op | diff=[] 项目显示 `project configuration applied at startup` |
| R06 | PASS | Recording JSONL 完整性 | `/tmp/bustra-tui-full.jsonl`：2570 frames、summary、dropped=0 |
| R07 | PASS | 小终端与 live resize | 60×16 六视图均渲染，调整到 100×30 后 session 存活 |
| R08 | PASS | CLI override/visualization | PCAN 工程 output 改到 /tmp，plot window 30 s，目标 can0 正确 |

### 3.10 Quality Gates（4 项）

| ID | 状态 | 功能 | 证据 |
| --- | --- | --- | --- |
| Q01 | PASS | Workspace tests | 109 passed、0 failed、1 ignored |
| Q02 | PASS | vcan ignored integration | `-- --ignored` 单独运行，1 passed |
| Q03 | PASS | Formatting / Clippy | `cargo fmt --check` 通过；all-targets `-D warnings` 通过 |
| Q04 | PASS | Release build | `cargo build --release --workspace` 通过 |

## 4. 真实总线与记录证据

### 4.1 DBC 接收与视图联动

```bash
./target/release/bustra periodic --interface can1 --id 0x100 \
  --data "01 D2 04 FB 00 00 00 00" --period 100ms --count 15
```

结果：15/15，无 missed；Trace、Messages、Signals、Plots 同时产生数据。

### 4.2 TUI 单次发送

Send 配置：

```text
ID=0x321
data=11 22 33 44 55 66 77 88
```

can1 的 `/tmp/bustra-tui-rx-once.jsonl` 记录 ID value 801、DLC 8、payload
`[17,34,51,68,85,102,119,136]`，与 TUI 完全一致。

### 4.3 周期发送

- count=5、period=500 ms、initial delay=25 ms：Running→Completed，can1 5/5；
- unlimited、period=100 ms：Running→Stopped，停止时 sent=16；
- 工程预载 EngineData：Idle，不自动发送；用户按 `p` 后 Completed 10。

### 4.4 CAN FD 正路径

`vcan0 --fd` 下 TUI 成功发送 12-byte、FD+BRS frame，显示 Sent=1、Rx=1、Tx=1。
真实 can1 的 Classical socket guard 和 controller FD-mode-off guard 分别验证，但没有第二个真实
FD 节点，因此物理 FD 成功发送标记 N/A。

### 4.5 Recording 与 stress

- 主会话 recording：2570 frames，duration 832018605300 ns，dropped 0；
- 真实总线 burst：2500 frames/100 us 请求，TUI Rx 全部到达，dropped 0；
- vcan burst：10000 frames/1 us 请求，TUI Rx 10000，dropped 0；
- 8 个 1 ms can0 周期任务短时并行，控制器仍 ERROR-ACTIVE、TEC/REC 0。

## 5. 缺陷

### F1：`q` 在文本编辑态仍触发全局退出

复现：

```text
bustra tui --interface vcan0
Tab×4 → Right → Enter → q
```

预期名称为 `Frame 1q`，实际 TUI 退出。`App::handle_key` 在
`crates/bustra-tui/src/lib.rs:449-454` 先处理 `q`，到 `:466-467` 才分派 editor；
`send_editor.rs:979-982` 又明确允许 Name 接收所有非控制字符。

影响：Name 和 Trace Search 无法包含常见字母 `q`，误按会丢失当前编辑。

### F2：`!` 在文本编辑态被 Error Log 抢占

复现与 F1 相同，只把最后一个键改为 `!`。预期写入名称，实际打开 Error Log。原因是
`lib.rs:461-465` 位于 editor 分派之前。关闭日志后输入框仍在，但 `!` 字符已经丢失。

建议：除 `Ctrl-C` 外，在 editor/modal 存在时优先交给当前 editor；若仍要保留强制退出，可只保留
`Ctrl-C`，普通 `q` 和 `!` 不应抢占可输入字符。

### F3：本地 Send/Controller 错误不进入全局日志

Send FD guard、BRS guard、period/count=0、9-byte payload、运行中编辑/删除等错误都能显示完整
弹窗，但关闭后 `!` 显示 `No errors recorded.`。Controller 的 unsupported data timing 同样如此。

- Send 本地错误只写 `send_editor.rs:301-310`；
- Controller 本地错误只写 `controller_editor.rs:156-161`；
- App 只有收到 runtime `SendError` 时才在 `lib.rs:318-323` 记录；
- Controller 也只有 runtime `ControllerError` 才在 `lib.rs:347-349` 记录。

这与 `README.md:249-251` 的“全局错误日志同时保留 ... Send 和 Controller 错误”不一致。

### F4：SocketCAN receive timestamp 在 await 前采样

15 帧 100 ms 周期测试中，Trace 前两帧时间戳：

```text
1784398525332860695
1784398534363965459
```

相差 9.031104764 s，后续才接近 100 ms。Messages 曾显示 Hz 0.14、Jitter 27901.417 ms，
Plots 可见样本也受错误时间轴影响。

`crates/bustra-socketcan/src/lib.rs:113-121` 在 `read_frame().await` 前调用 `now_ns()`；FD 路径
相同。应至少把采样移到 await 成功之后，后续可评估 SocketCAN/硬件 timestamping。

## 6. Controller Apply capability 验证

临时副本 `/tmp/bustra-tui-netadmin` 仅带 `cap_net_admin=ep`。操作前 no-op project 的
`link diff` 为 `changes=[]`。在同一真实 PTY 中：

1. `x` 清除工程 draft，保证只修改一个字段；
2. restart_ms 100→101；预览显示 `requires DOWN`；
3. `y` 后显示 `applied 1 controller change(s)`；live snapshot 为 101；
4. can1 发送 3 帧，Footer Rx=3，证明 Rx socket 自动恢复；
5. 同一 TUI 101→100，再次 applied 1；
6. can1 再发 3 帧，Footer Rx=6；live snapshot 恢复 100。

两次 Apply 前后 bitrate、sample point、SJW、loopback、FD 均未改变。测试结束后已退出 TUI并
删除 capability 副本；`getcap`、`ls` 均返回 No such file，`test ! -e` 成功。

## 7. 质量门禁

```text
cargo test --workspace
  109 passed, 0 failed, 1 ignored

cargo test -p bustra-socketcan --test vcan -- --ignored
  1 passed

cargo fmt --all -- --check
  PASS

cargo clippy --workspace --all-targets -- -D warnings
  PASS

cargo build --release --workspace
  PASS
```

## 8. 清理与用户文件保护

- 所有测试 capture 和自建 project 放在 `/tmp`；
- capability 临时二进制已删除；
- 测试误产生的零帧 `examples/pcan-capture.jsonl` 已删除；
- 没有覆盖、暂存或提交用户修改的 `examples/pcan-classic.yaml`；
- 本报告之外没有修改产品代码。

## 9. 建议优先级

1. 优先修复 F4：它直接破坏 Messages、Plots、日志与 replay 的时间准确性；
2. 统一 editor/modal 的按键优先级，修复 F1/F2，并增加 PTY 或 App key-routing 测试；
3. 让 SendEditor/ControllerEditor 的本地 operation error 回传 App，修复 F3；
4. 修复后重跑本文 118 项，尤其复测文本包含 `q!`、错误日志留存和 100 ms 周期统计。
