# 架构演进、技术调研与协作工作流总结

本文档记录 `gemini-local-bridge` 从调研 `Sword-New-New/Gemini-Bridge` 到设计并验证纯 Rust 全自动双向调度闭环的完整工程总结（已脱敏，不含任何个人凭证、域名或本机隐私路径）。

---

## 1. 架构选型演进

1. **原版参考项目（`Sword-New-New/Gemini-Bridge`）的核心机制**
   - 采用 Python 3.11+ 本地 FastMCP 后端 + MV3 浏览器扩展（通过 Native Messaging 隔离本地控制面）+ Cloudflare/Tailscale/Relay 远程隧道，基于 Google 官方 Custom Connected Apps（远程 MCP）协议工作。
   - 局限：依赖 Python 生态与多端组件，且原版采用非 OSI 开源的 `MITNC-1.0` 许可证；主要面向网页版与 Windows 桌面伴侣，未原生打通 macOS `Gemini.app` ↔ Antigravity 的任务委派与回传闭环。

2. **阶段一：零隧道纯本地原型**
   - 验证了纯 Rust 本地 stdio MCP + 剪贴板监听（`GB_LOCAL_V1` / `GB_RESULT_V1`）可行性，35ms 即可完成受控 Shell 执行。
   - 瓶颈：消费级 `Gemini.app` 无法在无隧道时主动调用远程 MCP，仍需要人工点击复制/粘贴代码块。

3. **阶段二：纯 Rust Streamable HTTP MCP + 双端口隔离隧道（最终方案）**
   - 在单个 Rust 二进制内集成标准 **Streamable HTTP MCP**（`POST/GET/DELETE/OPTIONS /mcp/{secret}` + `Mcp-Session-Id`）与 **Cloudflare Quick / Named Tunnel** 管理。
   - **安全隔离**：
     - 隧道只暴露独立 MCP 端口（`127.0.0.1:47645`），仅提供 `/healthz` 和 256-bit 常量时间校验的 `/mcp/{secret}`；
     - 本地控制面板（`127.0.0.1:47650`）严格仅绑定本机回环，绝不经隧道暴露。
   - **全程免复制闭环**：Antigravity 通过 `delegate` / `continue-task` 下发任务并挂起 `wait-task <task_id>`；`Gemini.app` 直接通过 MCP 调用文件/Git/Shell 工具，完成后调用 `report_done` 立即唤醒 Antigravity。

---

## 2. 核心模块说明

| 文件 | 职责 |
| :--- | :--- |
| `src/config.rs` | 读写 `~/.gemini-local-bridge/config.json`，持久化 `mode`、`workspaces`、`allowed_prefixes` 与 256-bit `secret_token`。 |
| `src/policy.rs` | 审批/全自动双模式策略引擎：白名单前缀提取、复合命令检测（`|`、`&&`、`;`、`$()` 等）、高危命令强制审批拦截。 |
| `src/approval.rs` | 异步审批队列（支持同步等待 `approval_wait_secs`）、macOS 原生通知与 `audit.jsonl` 审计日志。 |
| `src/shell.rs` | 独立进程组（`setpgid`）Shell 运行器、20s 前台超时自动转后台、环形日志尾查与 `killpg` 子进程树强杀。 |
| `src/files.rs` | 工作区规范化路径守卫、目录列表、文件读取、ripgrep/grep 搜索、受控文件写入/补丁、只读 Git 查询。 |
| `src/mcp.rs` | 统一 JSON-RPC 2.0 处理器，同时驱动 Streamable HTTP MCP（远程）与 stdio MCP（本地），提供 18 个工具。 |
| `src/tunnel.rs` | `cloudflared` Quick Tunnel / Named Tunnel 生命周期管理与实时 URL 提取。 |
| `src/tasks.rs` | 跨进程文件持久化任务状态机（`~/.gemini-local-bridge/tasks/<task_id>.json`）、历史任务匹配、Token 估算统计。 |
| `src/bridge.rs` | macOS `Gemini.app` 唤起与自动粘贴/发送（`open -a` + `pbcopy` + `osascript`）、剪贴板监听、本地 Antigravity `ConversationService` 调度。 |
| `src/web_ui.rs` | 内嵌 `axum` 本地可视化控制面板（模式切换、隧道管理、待审批卡片、任务追踪、Shell 作业监控）。 |

---

## 3. macOS `Gemini.app` 自动化边界实测记录

在 macOS 原生 `Gemini.app`（`com.google.GeminiMacOS`）上通过 Accessibility 实测得出以下边界：

- **自动开新对话与发送**：授予终端 / Antigravity「系统设置 → 隐私与安全性 → 辅助功能」权限后，`open -a /Applications/Gemini.app` + `Cmd+N` + `Cmd+V` + `Return` 稳定可用。
- **工具自动放行**：
  - 本机端通过 `config.json` 中 `"mode": "auto"` 自动放行常规工具调用（高危命令仍拦截）；
  - `Gemini.app` 客户端侧在「已关联的应用 → 自定义 MCP → 权限」中开启官方原生的 **「始终允许（Always allow）」** 即可，避免使用不稳定且有合规风险的自动点击脚本。
- **模型选择按钮**：实测底部模型切换按钮（`AXIdentifier = tab_stop_model_selector`）支持快捷键 `⇧⌘]`（下一个模型），但未向系统 Accessibility 暴露当前模型名称文本；因此默认采用 macOS 弹窗提醒推荐模型，避免盲切出错。

---

## 4. 合规与安全提示

- **本地数据保护**：切勿将 `~/.gemini-local-bridge/config.json`、Cloudflare Tunnel Token 或 Secret-URL 提交到 Git 仓库或公开云盘。
- **平台政策边界**：本工具遵循官方 MCP 协议；在 `Gemini.app` 侧启用自动发送功能时，仅限个人低频交互式任务调度，避免用于无人值守死循环或高频批量自动化请求。

---

## 5. 端到端实测参考数据

在 Apple Silicon macOS 环境下实测完成多轮完整闭环验证：
- **零依赖 Rust 系统信息 CLI 任务**：Antigravity 下发 → `Gemini.app` 自动调用 4 次 Rust MCP 工具完成代码编写、Release 编译（`0.54s`）、双模式验证并调用 `report_done` 唤醒 Antigravity，全程耗时约 **19 秒**。
- **Token 分担效果**：在多次实测任务中，`Gemini.app` 分担了约 **70%–87%** 的估算 Token 消耗，Antigravity 仅承担约 **13%–30%** 的调度与汇总开销。
