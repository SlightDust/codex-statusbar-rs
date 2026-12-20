# codex-statusbar-rs

Windows 10/11 x64 原生的 Codex 状态栏：一个不抢焦点、鼠标可穿透的悬浮条，显示在 Codex 桌面版输入框的上下文指示器左侧，实时给出输出速度（TPS）、首 Token 延迟（TTFT）、累计 Token 与缓存命中率。

它是 [codex-statusbar](../codex-statusbar)（C# / .NET WinForms 版）的行为移植与重写，目标是保留已验证的会话跟随、TPS、TTFT、累计 Token 和缓存命中率，同时把单文件体积和常驻内存降下来。许可与署名见 [`LICENSE`](LICENSE) 与 [`THIRD-PARTY-NOTICES.md`](THIRD-PARTY-NOTICES.md)。

## 状态条显示什么

默认（最宽）样式：

```
⚡ 128 tok/s · TTFT 2.95s · 221.7K tok · Cache 93%
```

- **TPS**：只统计 `item_completed` 中 `Reasoning` / `AgentMessage` 的 `[started_at_ms, completed_at_ms)` 区间并集，按本轮输出去重后的 token 数计算；新样本用 EMA（α = 0.35）平滑，首样本直接显示；沿用旧读数时用 `~` 标明。
- **TTFT**：取 `task_complete` 的 `time_to_first_token_ms`，保留两位小数；新轮未完成时沿用上轮值并加 `~`。
- **累计 Token**：`input_tokens + output_tokens`，缓存已包含在输入里；没有 rollout 数据、只有状态库 `tokens_used` 时只显示总数，Cache 显示 `--`。
- **缓存命中率**：`cached_input_tokens / input_tokens`，分母为零显示 `--`。

空间不足时按四档依次降级（先去掉 `Cache` 字样、再去掉闪电图标、最后只保留总数与缓存率）；四档都放不下时隐藏，不会压到输入框的按钮。

## 启动与退出

- 直接双击或运行 `codex-statusbar-rs.exe` 启动状态栏与托盘图标。
- 同一用户会话只允许一个实例（互斥锁 `Local\CodexStatusbarRs.SingleInstance`），再次启动会静默退出。
- 退出：右键（或左键）托盘图标，选择 **退出**。退出时会移除托盘图标、销毁窗口并释放互斥锁。
- 托盘菜单：
  - **显示 / 隐藏**：临时隐藏或恢复状态条（只对本次运行生效）。
  - **固定当前会话**：固定跟随当前会话，切换 Codex 对话时数据不变；`--thread` 启动时该项置灰。
  - **取消固定**：恢复跟随桌面当前会话；未固定时置灰。
  - **重置位置**：清除定位缓存并恢复默认间距。
  - **退出**。

## 命令行参数

```
codex-statusbar-rs                                 启动状态栏与托盘
codex-statusbar-rs --replay <jsonl>                离线回放一份 rollout 日志并输出逐轮指标
codex-statusbar-rs --no-overlay [--duration <秒>]  无界面诊断当前会话，结束后输出指标块
codex-statusbar-rs --thread <UUID> …               固定跟随指定会话
codex-statusbar-rs --codex-home <目录> …           指定 Codex 数据根目录（默认 CODEX_HOME 或 %USERPROFILE%\.codex）
codex-statusbar-rs --offset-y <像素> …             界面模式下把状态条垂直偏移若干像素（仅本次运行）
```

无界面模式（`--replay`、`--no-overlay`、`--help`、参数错误）不取互斥锁、不写设置、不启动托盘与 UI Automation。`--replay` 与在线参数不能同时使用；`--offset-y` 只用于界面模式，范围 -2000 到 2000。

### 诊断输出

`--no-overlay` 结束后输出 21 行指标块（`Active thread source:`、`Current thread:`、`Turn:`、`TPS state:`、`Input:`、`Cached:`、`Output:`、`Total:`、`Cache hit:`、`Merged model elapsed ms:`、`Turn output tokens:`、`Model intervals:`、`Current realtime TPS:`、`Last completed TPS:`、`TTFT ms:`、`Carrier:`、`Dedup:`、`Rollout offset:`、`Baseline source:`、`Warnings:`）。`--replay` 输出逐轮 `turn=… state=… output=… model_ms=… raw_tps=… tps=… ttft_ms=…`、累计值、记录计数与警告。

所有诊断只包含指标、8 位短 ID、来源与错误类别；不包含消息正文、工具输出、密钥、完整路径或真实会话标题。

## 与 C# 版并排运行

两个版本使用各自独立的互斥锁与设置文件，可以同时运行：

- Rust 版设置：`%LOCALAPPDATA%\CodexStatusbarRs\settings.json`
- C# 版设置与自启项：不受 Rust 版影响，Rust 版不读取也不写入 C# 版配置

两条状态栏默认会落在同一位置，对照时给其中一条加垂直偏移，例如：

```powershell
codex-statusbar-rs.exe --offset-y 48
```

`--offset-y` 只在本次运行生效，不写入设置。

## 回滚到原版

Rust 版是独立进程，没有替换、修改或挂钩任何 Codex 文件，也不注册开机启动项。回滚只需：

1. 从托盘退出 Rust 版（或结束 `codex-statusbar-rs.exe` 进程）。
2. 像之前一样启动 C# 版 `CodexStatusbar.exe`。
3. 可选：删除 `%LOCALAPPDATA%\CodexStatusbarRs\settings.json` 及所在目录。

C# 版的自启配置、设置文件与进程都没有被改动过。

## 设置文件

`%LOCALAPPDATA%\CodexStatusbarRs\settings.json`，UTF-8 JSON，字段：

```json
{
  "version": 1,
  "context_gap_dip": 10.0
}
```

- `context_gap_dip`：状态条右缘与上下文指示器左缘之间的间距（DIP），默认 10，钳制到 0–48。
- 设置文件损坏、含未知字段或版本高于当前版本时，本次运行使用默认值且不写回该文件。
- 写入采用同目录临时文件 + 原子替换。

## 从源码构建

需要 Rust stable（MSVC 工具链）与 Visual Studio C++ 生成工具 + Windows SDK。仓库的 `.cargo/config.toml` 已把默认目标固定为 `x86_64-pc-windows-msvc`。

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

产物在 `target\x86_64-pc-windows-msvc\release\codex-statusbar-rs.exe`。发布用的 EXE 与 SHA-256 在 `dist\` 目录：

- `dist\codex-statusbar-rs.exe`：522,240 字节（0.50 MiB）
- `dist\codex-statusbar-rs.exe.sha256`：`48035bd83175134206c6727fdaa6e79b27725efad562b24eb82f8fde69c3c48a`

## 性能对比

同机、同窗口、同会话、120 DPI、浅色主题下测量；私有工作集按 PID 匹配的 `\Process(name)\Working Set - Private` 计数器采样。Rust 版为 release 构建，预热后每秒采样一次。

| 项目 | C# 版（原版） | Rust 版 |
|---|---|---|
| 单文件 EXE 大小 | 64,354,181 字节（61.4 MiB） | 522,240 字节（0.50 MiB） |
| 前台空闲私有工作集（中位数 / 峰值） | 待补测（计划基线约 57 MiB） | 2,456 KiB / 2,472 KiB（60 秒采样） |
| 后台隐藏私有工作集（中位数 / 峰值） | 待补测 | 2,512 KiB / 2,572 KiB（30 秒采样） |
| 空闲 CPU（增量 / 墙钟 / 逻辑处理器数） | 待补测 | 0.0022%（60 秒采样，16 逻辑处理器） |
| 连续切换 50 次后的私有工作集 / 句柄数 | 待补测 | 2,632 KiB / 251（切换前 1,880 KiB / 192） |
| 连续切换 50 次的界面延迟（中位数） | 待补测 | 50 ms |

说明：

- Rust 版数据采集于修复 COM 释放顺序之后、代码审查修复之前的 release 构建（与 `dist\codex-statusbar-rs.exe` 同源，仅差审查修复的几个控制流改动）。前台空闲的 60 秒 2,456 KiB 数据采于修复前构建；修复后短测（10 秒预热 + 20 秒采样）为 2,628 KiB，差异来自测量时 Codex 会话状态不同，均在 2.6 MiB 左右。最终 `dist` 构建只做了显示与退出的冒烟验证，未重跑 60 秒采样。
- C# 版未在同一时段启动测量，因为它在用户机器上处于“使用中”状态，启动它会弹出托盘图标并可能干扰用户；计划里的基线（EXE 64,354,181 字节、单次私有工作集约 57 MiB）来自开发计划文档。
- “生成时峰值”未单独测量（生成过程即 Codex 流式输出时状态条持续重绘），仅记录空闲与切换后的稳定值。

## 已知限制

- **单窗口**：只跟随前台 Codex 主窗口；同一进程打开多个 Codex 主窗口时按面积选最大者，不做多窗口分别显示。
- **Codex 改版**：输入框定位依赖 UI Automation 树中的 `ProseMirror` 类名、上下文指示器的可访问名称/类名和按钮布局。Codex 更新后若这些特征变化，会按回退阶梯降级到模型选择器、输入框卡片或窗口右下角固定偏移，直到重新适配。输入框里有草稿文字时上下文指示器可能从 UIA 树中消失，此时状态条锚定到模型选择器左侧，清空输入框后恢复以上下文指示器为准。
- **只读状态库**：通过系统 `winsqlite3.dll` 以只读方式打开 Codex 的状态库；WAL 模式下只读连接可能让 SQLite 创建或保留 `-shm`/`-wal` 辅助文件，这是 SQLite 的正常行为。
- **日志中部等长改写**：rollout 日志按只追加处理；首行与已读尾部会被校验，但如果文件中部被等长改写且首尾未变，程序会当作正常追加（累计总数仍以最后读到的快照为准，但该轮的 TPS 历史读数可能沿用旧值）。Codex 的日志本身是只追加的。
- **`--thread` 与固定**：`--thread` 优先于托盘固定，此时托盘的固定项置灰。
- **控制台输出**：程序使用 `windows_subsystem = "windows"`，无界面模式会附着到父控制台；在 cmd / PowerShell / Windows Terminal 中输出可见，在 Git Bash（mintty）等非真实控制台环境下可能看不到输出。
- **未做**：开机启动、主题手动切换、详情面板、手动拖动锚点、全局热键、透明度/文字阴影选项（首版不做；设计上已为后续扩展留出位置）。
- **窗口窄于最小变体**：四个变体都放不下时隐藏状态条，不做省略号截断。
- **同进程弹层**：Codex 同进程的可见弹层（菜单、对话框、面板）与状态条矩形相交时暂时隐藏，关闭后恢复。

## 测试

```powershell
cargo test
```

- `tests/fixtures.rs`：用原仓两份样本回归（modern 第 A 轮 200 TPS / 7000 ms / 1400 输出；第 B 轮 100 TPS / 3000 ms / TTFT 0.90s / 累计 221,700 / 缓存 92.73%；legacy 合计 5,699,084）。
- `tests/metrics_pipeline.rs`：去重、区间并集、状态机、中断、线程隔离、异常行、正文跳过等。
- `tests/rollout_file.rs`：尾读、半行、无换行、截断、同长度替换、窗口扩展、超长行、跨块 UTF-8、首行元信息。
- `tests/session.rs` / `tests/session_edge.rs`：路由值两种形态、A→B→A 切换、子代理排除、热切换、宽限期、锁库、半行、固定/取消固定、WAL 可见性、隐私断言、表结构漂移、junction 逃逸等。
- `tests/sqlite.rs`：`winsqlite3.dll` 只读封装、参数绑定、错误分类。
- 各模块内的单元测试：格式化、布局与迟滞、锚点阶梯、宿主身份规则、设置读写、主题解析、UIA 类名匹配、托盘提示与命令映射、渲染蒙版等。

## 许可

MIT + NO CLAUDE License（MITNC-1.0），见 [`LICENSE`](LICENSE)。第三方署名与许可原文见 [`THIRD-PARTY-NOTICES.md`](THIRD-PARTY-NOTICES.md)。
