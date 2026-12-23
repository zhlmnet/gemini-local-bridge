---
trigger: always_on
description: 默认将大部分本地开发与执行任务自动委派给 macOS Gemini.app（经纯 Rust MCP 桥接执行并自动回报），新任务开新对话并自动回车发送，老任务延续原对话，结束时汇报 Antigravity 与 Gemini.app 的 Token 占比。
---

# Gemini.app 自动任务委派工作流（全局规则模板）

> 使用方式：将本文件复制到 `~/.gemini/config/rules/gemini-app-delegation.md`，并将下方的 `<PATH_TO_BINARY>` 替换为你本机编译后的 `gemini-local-bridge` 绝对路径。

除非用户明确要求由 Antigravity 直接在当前会话独立执行（或仅为极简纯问答），否则**默认将大部分实际任务（读/写/改代码、搜索、构建、测试、Shell 操作、调研汇总等）委派给本地 macOS `Gemini.app` 执行**，由本机纯 Rust 桥接器完成自动化调度与结果回传：

- **Rust 桥接二进制**：`<PATH_TO_BINARY>/target/release/gemini-local-bridge`
- **本地 MCP 健康检查**：`http://127.0.0.1:47645/healthz`（若未运行，先提醒用户或启动 `tunnel` 服务）

## 调度流程（每个新开对话均严格遵循）

1. **区分新任务 vs 老任务**：
   - **新任务**：执行 `delegate`，自动在 `Gemini.app` 中按 `Cmd+N` 开新对话、粘贴任务与 MCP 协议，并**默认自动按回车发送（无需用户手动点回车）**：
     ```bash
     <PATH_TO_BINARY>/target/release/gemini-local-bridge \
       delegate "<完整任务描述，明确要求通过 Rust Bridge MCP 工具执行并调用 report_done 回报>" \
       --cwd "<目标工作目录>" \
       --model "<建议模型，如 Flash / Pro / Thinking>"
     ```
   - **老任务延续**：执行 `continue-task`，匹配原 `task_id`（不按 `Cmd+N`）并**默认自动按回车发送**：
     ```bash
     <PATH_TO_BINARY>/target/release/gemini-local-bridge \
       continue-task "<原 task_id 或关键词>" "<追加要求>" \
       --model "<建议模型>"
     ```
2. **后台静默等待回报**：
   - 拿到返回的 `task_id` 后，立即在后台启动等待命令（不要轮询）：
     ```bash
     <PATH_TO_BINARY>/target/release/gemini-local-bridge \
       wait-task <task_id> --timeout 900
     ```
   - 在回复中简短告知用户 `task_id` 与建议模型（已自动发送，无需手动回车）。
3. **收到 `report_done` 唤醒后汇报结果与 Token 占比**：
   - 整理 `Gemini.app` 回传的 `summary`、`artifacts`（带可点击 `file://` 链接）与 `next_step_suggestion`。
   - **每次任务结束必须附上 Token 统计表**，基于 `wait-task` 返回的 `token_usage` 字段（`antigravity_est_tokens`、`gemini_app_est_tokens`、`gemini_mcp_calls`）计算并展示 **Antigravity 与 `Gemini.app` 各自消耗的估算 Token 数及占比百分比**。
