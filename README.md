# Gemini Local Bridge (Pure Rust)

一个**单二进制、纯 Rust** 实现的本地 MCP 服务与调度控制面，用于在 **本地 Antigravity**、**macOS `Gemini.app` / Gemini 网页版** 与 **本机 Shell / 文件系统** 之间建立高安全、低延迟的自动化协作闭环。

- **零 Python / 零 Node.js 依赖**：编译后仅单个原生 Rust 可执行文件，支持 **Windows / macOS / Linux**，毫秒级启动。
- **双模式可选（实时热切换）**：支持 **审批模式（`approval`）** 与 **全自动模式（`auto`）**；高危破坏性命令（`rm -rf`、`sudo`、`dd`、`mkfs`、`git push --force`、`curl | sh` 等）始终强制拦截审批。
- **双端口强隔离安全边界**：
  - **MCP 端口（默认 `127.0.0.1:47645`）**：仅暴露 `/healthz` 与受 256-bit Secret-URL 保护的 Streamable HTTP MCP 端点 `/mcp/<secret>`（错误密钥返回 HTTP 401）。
  - **本地控制面板端口（默认 `127.0.0.1:47650`）**：严格仅限本机浏览器访问，**绝不经公网隧道暴露**，负责模式切换、待办审批、隧道启停、任务追踪与进程树强杀。
- **支持三种接入形态**：
  1. **Cloudflare Quick Tunnel / Named Tunnel（推荐）**：一键生成 `https://<domain>/mcp/<secret>`，直接填入 `Gemini.app` 或 `https://gemini.google.com/apps`（Cloud MCP），全程自动调用 18 个本机工具，无需任何手动复制粘贴。
  2. **本地 stdio MCP Server**：运行 `gemini-local-bridge mcp`，直接接入 Antigravity 或 `Gemini.app` 本地 MCP，零公网暴露。
  3. **纯本地剪贴板回环守护（零隧道备用）**：`gemini-local-bridge daemon`，自动监听 `GB_LOCAL_V1` 指令块并回写 `GB_RESULT_V1`。
- **Antigravity ↔ `Gemini.app` 全自动任务编排 + Token 占比统计**：
  - 新任务自动在 `Gemini.app` 中 `Cmd+N` 开新对话、弹出模型建议通知并自动发送；
  - 老任务按 `task_id` / 关键词匹配续跑；
  - `Gemini.app` 完成后直接调用 MCP 工具 `report_done` 唤醒后台 `wait-task`，并自动统计 **Antigravity 与 `Gemini.app` 的估算 Token 数量与占比**。

---

## 一键交给本地 Agent 自动安装（Windows / macOS / Linux）

直接把下面这段话粘贴给你的本地 AI Agent（Antigravity / Claude Code / Codex / Cursor / Gemini CLI 等），它会按 [docs/AGENT_INSTALL.md](docs/AGENT_INSTALL.md) 自动完成跨平台环境检查、编译、隧道启动、端到端健康校验与 MCP 配对指引：

> 请帮我安装并配置 `https://github.com/zhlmnet/gemini-local-bridge`，严格遵循仓库内 `docs/AGENT_INSTALL.md` 的步骤（自动适配我当前的 Windows / macOS / Linux 平台）。请检查并安装 Rust 与 `cloudflared`，执行 `cargo test && cargo build --release`，添加我指定的工作区目录，启动 `tunnel` 服务并验证 `/healthz`（200）、错误密钥 `/mcp/wrong`（401）以及有效 `initialize` 请求（200）。最后把生成的 `/mcp/<secret>` 地址和本地控制面板地址发给我，由我本人完成 Gemini 客户端配对与系统权限授权。

---

## 快速开始

### 1. 编译安装

需要 Rust 工具链（`cargo`）及可选的 `cloudflared`（`brew install cloudflared`）：

```bash
cargo build --release
```

编译产物位于 `target/release/gemini-local-bridge`。

### 2. 启动远程 MCP 服务 + HTTPS 隧道

#### 方式 A：免费临时隧道（Cloudflare Quick Tunnel，零配置）

```bash
./target/release/gemini-local-bridge tunnel
```

#### 方式 B：永久固定域名（Cloudflare Named Tunnel，重启地址不变）

在 Cloudflare Zero Trust 创建一个 Tunnel 并将公网域名指向 `http://127.0.0.1:47645`，然后运行：

```bash
export CF_TUNNEL_TOKEN="<YOUR_CLOUDFLARE_TUNNEL_TOKEN>"
./target/release/gemini-local-bridge tunnel \
  --mcp-port 47645 \
  --tunnel-token "$CF_TUNNEL_TOKEN" \
  --origin "https://bridge.example.com"
```

启动后终端会打印：
- **MCP HTTPS URL**：`https://<your-domain>/mcp/<64-hex-secret>`（`secret_token` 自动持久化在 `~/.gemini-local-bridge/config.json`，重启不变；请妥善保密）
- **本地控制面板**：`http://127.0.0.1:47650`

### 3. 接入 `Gemini.app` / Gemini 网页版

1. 打开 `Gemini.app`（或 `https://gemini.google.com/apps`）→ **设置 → 已关联的应用（Connected Apps）→ 自定义 MCP（Cloud MCP）**；
2. 填入上面打印的 **MCP HTTPS URL**（认证选 None / 无认证）；
3. 建议在连接器权限中设为 **「始终允许（Always allow）」**，并在本机控制面板切到「全自动模式」或按需使用「审批模式」。

### 4. 接入 Antigravity（全局自动化委派）

将 [docs/antigravity-rule.example.md](docs/antigravity-rule.example.md) 复制到 `~/.gemini/config/rules/gemini-app-delegation.md` 并替换为你本机的二进制路径，即可在每个新开 Antigravity 对话中自动启用「Antigravity 委派 → `Gemini.app` 执行 → `report_done` 回报 → Token 占比统计」闭环。

也可作为本地 stdio MCP Server 接入 Antigravity：

```json
{
  "mcpServers": {
    "gemini-local-bridge": {
      "command": "/path/to/gemini-local-bridge/target/release/gemini-local-bridge",
      "args": ["mcp"]
    }
  }
}
```

---

## 暴露的 18 个 MCP 工具

| 类别 | 工具列表 |
| :--- | :--- |
| **文件与搜索** | `file_access_scope`、`list_directory`、`read_file`、`search_files`、`write_file`、`apply_patch` |
| **Git 只读查询** | `git_read`（`status` / `diff` / `log` / `branch` / `show` / `rev-parse` / `tag`） |
| **受控 Shell 引擎** | `run_command`、`command_status`、`stop_command`（独立进程组 `setpgid` + `killpg` 整棵子进程树终止） |
| **审批与配置** | `approval_status`、`get_bridge_status`、`set_bridge_mode` |
| **跨端任务编排** | `dispatch_to_gemini_app`、`dispatch_to_antigravity`、`report_done`、`get_task_result`、`list_tasks` |

---

## 常用 CLI 命令

```bash
# 启动 MCP 服务 + Cloudflare 隧道
gemini-local-bridge tunnel

# 仅启动本地控制面 + MCP HTTP（不自动拉隧道）
gemini-local-bridge daemon

# 作为本地 stdio MCP Server 运行
gemini-local-bridge mcp

# 切换执行模式（approval / auto）
gemini-local-bridge mode approval
gemini-local-bridge mode auto

# 添加允许访问的工作区目录
gemini-local-bridge add-workspace /path/to/project

# 委派新任务给 Gemini.app（默认 Cmd+N 开新对话并自动发送；加 --no-send 仅粘贴）
gemini-local-bridge delegate "任务描述" --cwd "/path/to/project" --model "Flash"

# 延续老任务（匹配原 task_id，不按 Cmd+N）
gemini-local-bridge continue-task "<task_id或关键词>" "追加要求" --model "Pro"

# 后台静默等待 Gemini.app 调用 report_done 回报
gemini-local-bridge wait-task <task_id> --timeout 900

# 查看历史任务与 Token 占比统计
gemini-local-bridge tasks
```

---

## 延伸文档

- **Agent 自动化安装与操作手册（含 Windows / macOS / Linux）**：[docs/AGENT_INSTALL.md](docs/AGENT_INSTALL.md)
- 架构设计、与 `Gemini-Bridge` 对比、安全合规分析与实测记录：[docs/ARCHITECTURE_AND_WORKFLOW.md](docs/ARCHITECTURE_AND_WORKFLOW.md)
- Antigravity 全局规则模板：[docs/antigravity-rule.example.md](docs/antigravity-rule.example.md)

## License

[MIT](LICENSE)
