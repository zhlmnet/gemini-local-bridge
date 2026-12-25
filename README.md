# Gemini Local Bridge (Pure Rust)

一个**独立、开源、单二进制纯 Rust** 实现的标准 **Model Context Protocol (MCP)** 本地服务端与人工审批控制面，支持 **Windows / macOS / Linux**，让你在 Gemini Web / Gemini Desktop 或本地 MCP 客户端中安全地访问本机已登记的项目文件、只读 Git 仓库与受控 Shell 命令。

> **合规与独立声明**：本项目为独立社区开源项目，与 Google LLC 无任何隶属、赞助或背书关系。严格基于标准公开的 **MCP（Model Context Protocol）** 协议工作，**不包含**私有 API 逆向、广告注入、客户端按键自动发送、跳过平台确认弹窗或自治 Agent-to-Agent 互调逻辑。

## 核心特性

- **单二进制纯 Rust**：零 Python / Node.js 运行时依赖，跨 **Windows / macOS / Linux**，毫秒级启动。
- **双端口强隔离安全边界**：
  - **MCP 端口（默认 `127.0.0.1:47645`）**：仅暴露 `/healthz` 与受 256-bit 常量时间校验 Secret-URL 保护的标准 Streamable HTTP MCP 端点 `/mcp/<secret>`（错误密钥返回 HTTP 401）。
  - **本地控制面板端口（默认 `127.0.0.1:47650`）**：严格仅绑定 `127.0.0.1`，**绝不经任何公网隧道暴露**；所有模式切换、审批决议、停止进程树与隧道管理仅限本机用户操作，绝不向远程 MCP 暴露权限修改接口。
- **本地人工审批与多层安全守卫**：
  - 默认处于 **审批模式（`approval`）**，支持在本地面板切换 **自动放行模式（`auto`）**；
  - 高危命令（`rm -rf`、`sudo`、`dd`、`mkfs`、`git push --force`、`curl | sh` 等）在任何模式下均强制人工审批；
  - 文件工具强制执行工作区白名单、符号链接规范化，以及**敏感凭证目录强拦截**（即使登记了主目录，也禁止读写 `~/.ssh`、`~/.aws`、`~/.gnupg`、`~/.config/gh`、`~/.gemini-local-bridge` 等路径）。
- **标准 MCP 工具元数据（`ToolAnnotations`）**：全部 12 个工具均声明精确的 `readOnlyHint`、`destructiveHint` 与 `openWorldHint`，便于客户端透明展示风险提示。

---

## 一键交给本地 Agent 自动安装（Windows / macOS / Linux）

直接把下面这段话粘贴给你的本地 AI Agent（Antigravity / Claude Code / Codex / Cursor / Gemini CLI 等），它会按 [docs/AGENT_INSTALL.md](docs/AGENT_INSTALL.md) 完成跨平台编译、隧道启动与健康检查：

> 请帮我安装并配置 `https://github.com/zhlmnet/gemini-local-bridge`，严格遵循仓库内 `docs/AGENT_INSTALL.md` 的步骤（自动适配我当前的 Windows / macOS / Linux 平台）。请检查并安装 Rust 与 `cloudflared`，执行 `cargo test && cargo build --release`，添加我指定的工作区目录（默认保持 `approval` 审批模式），启动 `tunnel` 服务并验证 `/healthz`（200）、错误密钥 `/mcp/wrong`（401）以及有效 `initialize` 请求（200）。最后把生成的 `/mcp/<secret>` 地址和本地控制面板地址发给我，由我本人完成 Gemini 客户端配对与权限确认。

---

## 快速开始

### 1. 编译安装

```bash
cargo test
cargo build --release
```

### 2. 启动方式（三选一）

- **Cloudflare Quick Tunnel（免费临时 HTTPS）**：
  ```bash
  ./target/release/gemini-local-bridge tunnel
  ```
- **Cloudflare Named Tunnel（固定域名，重启不换地址）**：
  ```bash
  export CF_TUNNEL_TOKEN="<YOUR_CLOUDFLARE_TUNNEL_TOKEN>"
  ./target/release/gemini-local-bridge tunnel \
    --mcp-port 47645 \
    --tunnel-token "$CF_TUNNEL_TOKEN" \
    --origin "https://bridge.example.com"
  ```
- **纯本地 stdio MCP（零隧道，本地客户端直连）**：
  ```bash
  ./target/release/gemini-local-bridge mcp
  ```

### 3. 在 Gemini 中接入

1. 由你本人打开 `https://gemini.google.com/apps`（或 Gemini 桌面端 → 设置 → 已关联的应用 → 自定义 MCP）；
2. 填入启动后打印的 `MCP HTTPS URL`（认证选 None / 无认证）；
3. 打开本地控制面板 `http://127.0.0.1:47650` 审阅并批准每一次本机写入或 Shell 命令。

---

## 暴露的 12 个标准 MCP 工具

| 类别 | 工具列表 | `readOnlyHint` |
| :--- | :--- | :---: |
| **文件只读与搜索** | `file_access_scope`、`list_directory`、`read_file`、`search_files` | `true` |
| **Git 只读查询** | `git_read`（`status` / `diff` / `log` / `branch` / `show` / `rev-parse` / `tag`） | `true` |
| **状态与审批查询** | `approval_status`、`command_status`、`get_bridge_status` | `true` |
| **受控文件修改** | `write_file`、`apply_patch` | `false` |
| **受控 Shell 执行** | `run_command`、`stop_command` | `false` |

---

## 可选：三平台状态栏原生审批与交接助手（macOS / Windows / Linux）

如果你不想打开浏览器网页操作，可以按当前操作系统启动对应的轻量状态栏助手。三平台均已内置**免浏览器原生审批**与**策略模式热切换**：

- **自动端口发现**：Rust 后端启动时自动将本机监听端口写入 `~/.gemini-local-bridge/runtime.json`（不含 `secret_token`），三平台托盘自动轮询本机 `127.0.0.1` 控制面 `/api/state`（绝不暴露公网）。
- **免浏览器原生审批卡片与菜单**：出现待审批操作时，状态栏即时显示待审角标并弹出原生置顶审批卡片（高危命令红色高亮），支持直接点击「允许一次 / 允许同类 / 拒绝」并同步在托盘菜单中一键审批或停止运行中的 Shell 进程树。
- **模式热切换**：点击切换 `approval` / `auto` 优先通过本机 `/api/mode` 立即热生效，服务未运行时自动回退写入 `config.json`。
- **合规人工交接**：同时读取 `~/.gemini-local-bridge/handoff.json`（Windows 为 `%USERPROFILE%\.gemini-local-bridge\handoff.json`，均支持 `GEMINI_LOCAL_BRIDGE_STATE_DIR` 覆盖），严格遵守**完全人工触发、绝不自动回车**原则。

### macOS（`macos-tray/`）

零依赖原生 AppKit 状态栏应用 `GeminiBridgeTray.app`（`LSUIElement` 驻留顶部菜单栏，不占 Dock），已内置 `gemini-local-bridge tunnel` 守护管理（`build.sh` 自动将 Rust 二进制打入 `.app` 内，启动即自动拉起 MCP 与 Cloudflare 隧道，退出自动清理；可选在 `~/.gemini-local-bridge/tunnel.json` 配置固定域名 `origin` 与 `tunnel_token`）：

```bash
bash macos-tray/build.sh
open macos-tray/GeminiBridgeTray.app
```

### Windows（`windows-tray/`）

零第三方依赖的 PowerShell + .NET WinForms 托盘助手（详见 [windows-tray/README.md](windows-tray/README.md)）：

```powershell
# 无黑框静默启动（或直接双击 windows-tray\start-tray.vbs）
wscript.exe .\windows-tray\start-tray.vbs

# 或通过 PowerShell 启动
powershell.exe -STA -WindowStyle Hidden -ExecutionPolicy Bypass -File .\windows-tray\GeminiBridgeTray.ps1
```

### Linux（`linux-tray/`）

自动适配 `AyatanaAppIndicator3` / `AppIndicator3` / `pystray`，均不可用时降级为轻量 `tkinter` 悬浮窗口（详见 [linux-tray/README.md](linux-tray/README.md)）：

```bash
# 直接启动
python3 linux-tray/gemini_bridge_tray.py

# 可选：安装应用菜单快捷方式（附加 --autostart 可同时配置登录自启）
bash linux-tray/install-desktop.sh
```

---

## 延伸文档

- **Agent 自动化安装与运维手册（Windows / macOS / Linux）**：[docs/AGENT_INSTALL.md](docs/AGENT_INSTALL.md)
- **架构设计与 Google 平台合规审计说明**：[docs/ARCHITECTURE_AND_WORKFLOW.md](docs/ARCHITECTURE_AND_WORKFLOW.md)

## License

[MIT](LICENSE)
