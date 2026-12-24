# 架构设计与 Google 平台合规审计说明

本文档记录 `gemini-local-bridge` 的系统架构、安全边界以及对照 **Google Connected Apps Platform Policies** 与 **Google Terms of Service / Gemini Guidelines** 所做的合规设计。

---

## 1. Google 平台合规边界设计

为严格遵守 Google [Connected Apps Platform Policies](https://developers.google.com/connected-apps/connected-apps-policy) 与 Gemini 服务条款，本项目在代码层强制落实以下硬性约束：

1. **禁止自治 Agent-to-Agent 互调**：
   - 不提供任何向其他自主 Agent 派单、唤醒或跨 Agent 循环编排的 MCP 工具（不内置第三方 Agent CLI 适配器，不暴露跨 Agent 回调/派单接口）。
   - 所有交互均由真实人类用户主动发起并审阅。
2. **禁止模拟按键自动发送或跳过平台确认**：
   - 不包含任何向 `Gemini.app` 或网页端模拟发送回车（`Return`/`Enter`）、自动点击确认按钮或劫持剪贴板自动回填的代码。
   - 不逆向任何 Google 私有接口，仅实现公开标准的 **MCP（Model Context Protocol）**。
3. **本地控制面与远程 MCP 强隔离**：
   - 远程 MCP 端口（`127.0.0.1:47645`）**仅**暴露 `/healthz` 和 `/mcp/{secret}`，绝不暴露审批决议或策略修改接口（远程 MCP 无法修改 `approval`/`auto` 模式）。
   - 审批面板严格绑定在独立回环端口（`127.0.0.1:47650`），绝不通过公网隧道暴露。
4. **标准工具风险标注（`ToolAnnotations`）与最小权限边界**：
   - 所有 12 个 MCP 工具均附带标准 `readOnlyHint`、`destructiveHint`、`openWorldHint` 注解；
   - 默认处于 `approval` 人工审批模式；高危命令在任何模式下均强制人工确认；
   - 文件工具内置敏感路径守卫（`is_protected_path`），即使工作区包含主目录，仍强制阻断 `~/.ssh`、`~/.aws`、`~/.gnupg`、`~/.config/gh`、`~/.gemini-local-bridge` 等凭证与状态目录。
5. **透明声明与无广告**：
   - 明确声明独立第三方项目身份，与 Google LLC 无隶属关系，工具返回严格限于用户请求的本机工程数据，无任何广告或推广内容。

---

## 2. 核心模块说明

| 文件 | 职责 |
| :--- | :--- |
| `src/config.rs` | 读写 `~/.gemini-local-bridge/config.json`（Windows 为 `%USERPROFILE%\.gemini-local-bridge\config.json`），持久化 `mode`、`workspaces`、`allowed_prefixes` 与 256-bit `secret_token`。 |
| `src/policy.rs` | 审批/自动放行策略引擎：白名单前缀提取、复合命令检测（`|`、`&&`、`;`、`$()` 等）、高危命令强制拦截。 |
| `src/approval.rs` | 本地异步审批队列（支持同步等待 `approval_wait_secs`）、macOS 原生通知与 `audit.jsonl` 审计日志。 |
| `src/shell.rs` | 跨平台 Shell 运行器（Unix 独立进程组 `setpgid` + `killpg`；Windows `powershell` + `taskkill /F /T /PID`）、20s 前台超时自动转后台、环形日志尾查。 |
| `src/files.rs` | 工作区规范化路径守卫、敏感凭证目录阻断、目录列表、文件读取、ripgrep/grep 搜索、受控文件写入/补丁、只读 Git 查询。 |
| `src/mcp.rs` | 统一 JSON-RPC 2.0 处理器，同时驱动 Streamable HTTP MCP（远程）与 stdio MCP（本地），暴露 12 个带完整 `ToolAnnotations` 的标准工具。 |
| `src/tunnel.rs` | `cloudflared` Quick Tunnel / Named Tunnel 生命周期管理与实时 URL 提取。 |
| `src/web_ui.rs` | 内嵌 `axum` 本地可视化控制面板（仅 `127.0.0.1`，模式切换、隧道管理、待审批卡片、Shell 作业监控）。 |
| `src/main.rs` | CLI 入口：`tunnel`、`daemon`、`mcp`、`mode`、`add-workspace`、`status`。 |
