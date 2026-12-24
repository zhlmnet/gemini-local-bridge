# Agent 自动化安装与运维操作手册（Windows / macOS / Linux）

本文档专为 **本地 AI Coding Agent**（Antigravity、Claude Code、Codex、Cursor、Windsurf、Gemini CLI 等）编写，提供确定性、可验证的跨平台安装、配置、健康检查与 MCP 接入步骤。

> **安全边界（Agent 必须遵守）**
> 1. 绝不将用户本机的 `config.json`、`secret_token` 或 Cloudflare Tunnel Token 提交到任何 Git 仓库或公网日志。
> 2. 涉及 Google 账号登录、Gemini Connected Apps 配对、macOS 辅助功能授权或管理员 UAC 提权时，**交由用户本人操作**，不得尝试绕过系统权限。
> 3. 本地控制面板（默认 `127.0.0.1:47650`）仅限本机访问，**严禁**将其暴露到任何公网隧道；公网隧道只允许指向独立的 MCP 端口（默认 `127.0.0.1:47645`）。

---

## Step 1：检测操作系统与前置依赖

### Windows（PowerShell 5.1 / PowerShell 7）

```powershell
# 1. 检查 git / cargo / cloudflared
git --version
cargo --version
cloudflared --version
```

缺失依赖时使用 `winget` 安装（安装完成后请重新打开 PowerShell 使 `PATH` 生效）：

```powershell
# 若缺少 Git
winget install --id Git.Git -e --source winget

# 若缺少 Rust / Cargo（安装后需重启终端；Windows 上需同时具备 Visual Studio C++ Build Tools）
winget install --id Rustlang.Rustup -e --source winget

# 若缺少 cloudflared（用于 Cloudflare Quick / Named Tunnel）
winget install --id Cloudflare.cloudflared -e --source winget
```

### macOS（zsh）

```bash
git --version
cargo --version
cloudflared --version
```

缺失依赖时安装：

```bash
# 若缺少 Rust
brew install rustup-init && rustup-init -y

# 若缺少 cloudflared
brew install cloudflared
```

### Linux（Ubuntu / Debian / Fedora / Arch）

```bash
git --version
cargo --version
cloudflared --version
```

缺失依赖时安装：

```bash
# 1. 基础构建依赖与剪贴板工具（Wayland 用 wl-clipboard，X11 用 xclip）
# Ubuntu / Debian:
sudo apt-get update && sudo apt-get install -y git curl build-essential pkg-config wl-clipboard xclip
# Fedora / RHEL:
sudo dnf install -y git curl gcc pkg-config wl-clipboard xclip
# Arch Linux:
sudo pacman -S --needed git curl base-devel wl-clipboard xclip

# 2. 若缺少 Rust
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
source "$HOME/.cargo/env"

# 3. 若缺少 cloudflared（按架构选择 amd64 / arm64）
ARCH=$(uname -m)
CF_ARCH=$([ "$ARCH" = "aarch64" ] && echo "arm64" || echo "amd64")
mkdir -p "$HOME/.local/bin"
curl -fsSL "https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-${CF_ARCH}" -o "$HOME/.local/bin/cloudflared"
chmod +x "$HOME/.local/bin/cloudflared"
export PATH="$HOME/.local/bin:$PATH"
```

> **Linux 后台常驻（可选 `systemd --user`）**：
> ```ini
> # ~/.config/systemd/user/gemini-local-bridge.service
> [Unit]
> Description=Gemini Local Bridge (Pure Rust MCP + Tunnel)
> After=network-online.target
>
> [Service]
> ExecStart=%h/gemini-local-bridge/target/release/gemini-local-bridge tunnel --mcp-port 47645
> Restart=on-failure
> RestartSec=5
>
> [Install]
> WantedBy=default.target
> ```
> 启用命令：`systemctl --user daemon-reload && systemctl --user enable --now gemini-local-bridge`

---

## Step 2：克隆仓库、编译与单元测试

### Windows（PowerShell）

```powershell
$InstallDir = "$env:USERPROFILE\gemini-local-bridge"
git clone https://github.com/zhlmnet/gemini-local-bridge.git $InstallDir
Set-Location $InstallDir
cargo test
cargo build --release

# 验证二进制存在
Test-Path "$InstallDir\target\release\gemini-local-bridge.exe"
```

### macOS / Linux（bash / zsh）

```bash
INSTALL_DIR="$HOME/gemini-local-bridge"
git clone https://github.com/zhlmnet/gemini-local-bridge.git "$INSTALL_DIR"
cd "$INSTALL_DIR"
cargo test
cargo build --release

# 验证二进制存在
ls -lh "$INSTALL_DIR/target/release/gemini-local-bridge"
```

**验收标准**：`cargo test` 所有测试 `ok`（0 failed），Release 二进制成功生成。

---

## Step 3：初始化工作区白名单与运行模式

配置文件自动生成并持久化在：
- **Windows**：`%USERPROFILE%\.gemini-local-bridge\config.json`
- **macOS / Linux**：`~/.gemini-local-bridge/config.json`

### Windows（PowerShell）

```powershell
$Bin = "$env:USERPROFILE\gemini-local-bridge\target\release\gemini-local-bridge.exe"

# 添加允许访问的工作区目录（可多次执行）
& $Bin add-workspace "D:\Projects\my-app"

# 选择执行模式：approval（审批模式，默认）或 auto（全自动模式，高危命令仍拦截）
& $Bin mode approval
```

### macOS / Linux（bash / zsh）

```bash
BIN="$HOME/gemini-local-bridge/target/release/gemini-local-bridge"

# 添加允许访问的工作区目录（可多次执行）
"$BIN" add-workspace "$HOME/code"

# 选择执行模式：approval（审批模式，默认）或 auto（全自动模式，高危命令仍拦截）
"$BIN" mode approval
```

---

## Step 4：启动服务与 HTTPS 隧道

支持两种公网隧道模式（以及不走隧道的纯本地模式）：

### 选项 A：Cloudflare Quick Tunnel（免费、零配置，适合快速试用）

- **Windows (PowerShell)**：
  ```powershell
  & $Bin tunnel --mcp-port 47645
  ```
- **macOS / Linux**：
  ```bash
  "$BIN" tunnel --mcp-port 47645
  ```

### 选项 B：Cloudflare Named Tunnel（固定域名、重启 URL 不变，推荐长期使用）

前提：用户已在 Cloudflare Zero Trust 创建 Tunnel 并将公网域名指向 `http://127.0.0.1:47645`。

- **Windows (PowerShell)**：
  ```powershell
  $env:CF_TUNNEL_TOKEN = "<USER_TUNNEL_TOKEN>"
  & $Bin tunnel --mcp-port 47645 --tunnel-token $env:CF_TUNNEL_TOKEN --origin "https://bridge.example.com"
  ```
- **macOS / Linux**：
  ```bash
  export CF_TUNNEL_TOKEN="<USER_TUNNEL_TOKEN>"
  "$BIN" tunnel --mcp-port 47645 --tunnel-token "$CF_TUNNEL_TOKEN" --origin "https://bridge.example.com"
  ```

### 选项 C：纯本地 stdio MCP（零隧道，直接挂给 Antigravity / 本地 MCP 客户端）

```bash
"$BIN" mcp
```

启动 `tunnel` 后，记录输出中的两行关键地址：
1. `MCP HTTPS URL : https://<domain>/mcp/<64-hex-secret>`
2. `Control UI    : http://127.0.0.1:<port>`

---

## Step 5：端到端自动化验收测试（Agent 必做）

在通知用户配对前，Agent 必须先对公网或本地 MCP 端点执行以下 3 项检查：

### Windows（PowerShell）

```powershell
$Origin = "https://<domain>"
$Secret = "<64-hex-secret>"

# 1. 健康检查（期望 HTTP 200 且 ok=true）
Invoke-RestMethod -Uri "$Origin/healthz"

# 2. 错误密钥拦截检查（期望 HTTP 401）
try {
  Invoke-WebRequest -Uri "$Origin/mcp/wrong" -Method Post -ContentType "application/json" -Body '{"jsonrpc":"2.0","id":1,"method":"ping"}'
} catch {
  Write-Output "Expected 401, got: $($_.Exception.Response.StatusCode.value__)"
}

# 3. 有效 MCP initialize + tools/list（期望返回 12 个带 annotations 的标准工具）
$InitBody = '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}'
Invoke-RestMethod -Uri "$Origin/mcp/$Secret" -Method Post -ContentType "application/json" -Body $InitBody

$ListBody = '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}'
(Invoke-RestMethod -Uri "$Origin/mcp/$Secret" -Method Post -ContentType "application/json" -Body $ListBody).result.tools.name
```

### macOS / Linux（bash / zsh）

```bash
ORIGIN="https://<domain>"
SECRET="<64-hex-secret>"

# 1. 健康检查（期望 HTTP 200）
curl -sS -w "\nHTTP %{http_code}\n" "$ORIGIN/healthz"

# 2. 错误密钥拦截检查（期望 HTTP 401）
curl -sS -o /dev/null -w "HTTP %{http_code}\n" -X POST "$ORIGIN/mcp/wrong" \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"ping"}'

# 3. 有效 MCP initialize + tools/list（期望返回 12 个带 annotations 的标准工具）
curl -sS -X POST "$ORIGIN/mcp/$SECRET" -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}'
curl -sS -X POST "$ORIGIN/mcp/$SECRET" -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}'
```

---

## Step 6：引导用户完成客户端接入

向用户输出以下清晰指引（由用户本人执行）：

1. **接入 Gemini Web / `Gemini.app`（Cloud MCP）**：
   - 由用户本人打开 `https://gemini.google.com/apps`（或 Gemini 桌面端 → 设置 → 已关联的应用 → 自定义 MCP / Cloud MCP）；
   - 名称填 `Rust Bridge`，URL 填 Step 4 输出的 `MCP HTTPS URL`，认证选 **None / 无认证**；
   - 默认推荐保持本机控制面板处于 **审批模式（`approval`）**，按需逐次审阅写文件与 Shell 命令。
2. **接入本地 MCP（可选，无需隧道）**：
   - 在支持本地 stdio MCP 的客户端（如 Antigravity / Claude Code / Cursor / Gemini Desktop Local MCP）中配置：
     - **Windows**：
       ```json
       {
         "mcpServers": {
           "gemini-local-bridge": {
             "command": "C:\\Users\\<YOUR_USER>\\gemini-local-bridge\\target\\release\\gemini-local-bridge.exe",
             "args": ["mcp"]
           }
         }
       }
       ```
     - **macOS / Linux**：
       ```json
       {
         "mcpServers": {
           "gemini-local-bridge": {
             "command": "/Users/<YOUR_USER>/gemini-local-bridge/target/release/gemini-local-bridge",
             "args": ["mcp"]
           }
         }
       }
       ```

---

## 可选 Step 7：启动三平台状态栏人工交接助手

如需在桌面托盘/状态栏中一键复制或粘贴交接提示词、打开任务单与切换 `approval` / `auto` 模式（**完全人工点击触发，绝不模拟回车**），可按平台执行：

### macOS（`macos-tray/`）

```bash
cd "$HOME/gemini-local-bridge"
bash macos-tray/build.sh
open macos-tray/GeminiBridgeTray.app
```

### Windows（`windows-tray/`）

```powershell
Set-Location "$env:USERPROFILE\gemini-local-bridge"
# 无黑框静默启动（或双击 windows-tray\start-tray.vbs）
wscript.exe .\windows-tray\start-tray.vbs
```

### Linux（`linux-tray/`）

```bash
cd "$HOME/gemini-local-bridge"
# 验证语法并启动（优先使用 AyatanaAppIndicator3 / AppIndicator3 / pystray，自动降级为 tkinter 悬浮窗）
python3 -m py_compile linux-tray/gemini_bridge_tray.py
python3 linux-tray/gemini_bridge_tray.py &

# 可选：安装 ~/.local/share/applications/gemini-bridge-tray.desktop（附加 --autostart 启用登录自启）
bash linux-tray/install-desktop.sh
```

---

## 常见问题排查（Agent 自检清单）

| 现象 | 排查与处理 |
| :--- | :--- |
| Windows `cargo build` 报缺少 `link.exe` | 提示用户安装 Visual Studio Build Tools（勾选「使用 C++ 的桌面开发」）。 |
| Cloudflare Quick Tunnel 报 HTTP 429 | 临时隧道触发官方限流，改用 Cloudflare Named Tunnel（`--tunnel-token` + `--origin`）或本地 stdio MCP（`mcp`）。 |
| `run_command` 返回 `outside registered workspaces` | 执行 `gemini-local-bridge add-workspace <目标路径>` 将项目目录加入白名单。 |
| `read_file` 返回 `protected credential/state directory` | 命中内置敏感凭证目录守卫（如 `~/.ssh`、`~/.aws`、`~/.gemini-local-bridge`），属预期安全保护。 |
| `run_command` 返回 `pending_approval` | 当前处于 `approval` 模式或命中高危命令；在本地控制面板 `http://127.0.0.1:<port>` 点击「允许」或切换模式。 |
