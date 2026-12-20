# 第三方声明（Third-party notices）

本项目 `codex-statusbar-rs` 采用仓库根目录 [`LICENSE`](LICENSE) 中的 MIT + NO CLAUDE License
（MITNC-1.0），Copyright (c) 2026 SlightDust。

它是对 `codex-statusbar`（本机参考工作树 `D:\git-clone\codex-statusbar`，HEAD `17f0ddd` 加未提交修改；MIT，
Copyright (c) 2026 CodexStatusbar contributors）的行为移植与重写。原项目本身又是 `codex-token-overlay` 的衍生作品，
并参考了另外两个 MIT 项目。下面按实际复用内容列出署名与许可。

## codex-statusbar — 移植来源

- 参考工作树：`D:\git-clone\codex-statusbar`
- 许可：MIT，Copyright (c) 2026 CodexStatusbar contributors
- 复用的内容：
  - `TpsTracker.cs` 的指标状态机与去重规则（移植到 `src/metrics.rs`）
  - `RolloutReader.cs` 的尾读、增量读取、半行与截断处理思路（移植到 `src/rollout.rs`）
  - `OverlayPresentation.cs` 的显示顺序、四档降级文案与诊断块字段（移植到 `src/metrics.rs`）
  - `CodexWindowLocator.cs` / `CodexWindowClassification.cs` 的宿主窗口筛选条件（移植到
    `src/host/identity.rs`、`src/host/windows.rs`）
  - `ComposerDock.cs` 的 UIA 定位阶梯与子元素扫描规则（移植到 `src/locator/model.rs`、`src/locator/uia.rs`）
  - `OverlayLayout.cs` / `ManualAttachment.cs` 的锚点常量、左边界、工作区钳制与降级迟滞
    （移植到 `src/overlay/layout.rs`、`src/locator/model.rs`）
  - `TokenStripForm.cs` 的字体度量与透明分层窗口渲染方式（移植到 `src/overlay/render.rs`、
    `src/overlay/window.rs`）
  - `OverlaySettings.cs` 的默认值常量（context gap 10 DIP、0–48 钳制）
  - `tests/fixtures/fixture-modern.jsonl` 与 `fixture-legacy.jsonl`：原样复制的测试样本
- 许可原文见 [`LICENSE-codex-statusbar`](LICENSE-codex-statusbar)。

## codex-token-overlay — 上游基础

- 仓库：<https://github.com/soleillevant0125/codex-token-overlay>
- 许可：MIT，Copyright (c) 2026 soleillevant0125
- 复用的内容（经 `codex-statusbar` 间接复用）：`WS_EX_TOOLWINDOW`/`WS_EX_NOACTIVATE` 的分层叠加窗口、
  跟随宿主窗口的循环、手动附着与吸附、主题处理以及设置/托盘外壳的设计。
- 许可原文见 [`LICENSE-codex-token-overlay`](LICENSE-codex-token-overlay)。

## codex-monitor-hud — 设计思路

- 仓库：<https://github.com/LH-03/codex-monitor-hud>
- 许可：MIT
- 借鉴的内容：只读访问 `state_5.sqlite` 的 `threads` 表、以 `originator == "Codex Desktop"` 过滤根会话、
  有界尾读与增量 JSONL 读取方式。

## codex-model-benchmarks — TPS 方法论

- 仓库：<https://github.com/zakmandhro/codex-model-benchmarks>
- 许可：MIT
- 借鉴的内容：TPS 由官方 token 计数除以模型输出窗口计算，不用字符数估算。

## Rust 依赖

| crate | 版本 | 许可 |
|---|---|---|
| `serde` | 1.0.x | MIT OR Apache-2.0 |
| `serde_json` | 1.0.x | MIT OR Apache-2.0 |
| `windows`（含 `windows-core` 等） | 0.101.0 | MIT OR Apache-2.0 |

## 无关联声明

Codex Desktop、ChatGPT 与 OpenAI 是 OpenAI 的商标。本项目是独立的伴随进程：不修改、替换、注入或挂钩
Codex 二进制，也未经 OpenAI 开发、认可或支持。Codex 的会话文件与 IPC 格式属于内部实现细节，可能随时变化。
