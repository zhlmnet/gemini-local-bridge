# Windows 系统托盘人工交接助手（`windows-tray/`）

基于 Windows 内置 PowerShell + .NET WinForms（`System.Windows.Forms.NotifyIcon` + `ContextMenuStrip`）实现的零第三方依赖系统托盘助手，用于在 Antigravity 与 Gemini 之间进行**人工确认式**任务交接。

> **合规与安全保障**
> - **完全人工触发**：所有操作仅在你本人右键点击托盘菜单项后执行，不做后台自动派单或 Agent-to-Agent 互调。
> - **绝不模拟回车**：仅负责复制提示词与可选粘贴草稿，发送消息必须由你本人检查后手动按回车。

## 前置要求

- Windows 10 / Windows 11（内置 PowerShell 5.1 与 .NET Framework WinForms，**无需安装任何第三方依赖**）。

## 快速启动

### 方式 1：双击静默启动（推荐，无黑框）

直接双击 `windows-tray\start-tray.vbs`，或在命令行运行：

```powershell
wscript.exe .\windows-tray\start-tray.vbs
```

### 方式 2：直接通过 PowerShell 启动

```powershell
powershell.exe -STA -WindowStyle Hidden -ExecutionPolicy Bypass -File .\windows-tray\GeminiBridgeTray.ps1
```

### 可选：设置开机自启

1. 按 `Win + R`，输入 `shell:startup` 回车打开启动目录；
2. 右键 `windows-tray\start-tray.vbs` 创建快捷方式，将快捷方式放入该目录即可。

## 托盘右键菜单功能

1. **当前任务标题与项目目录**：只读展示 `%USERPROFILE%\.gemini-local-bridge\handoff.json` 中的 `title` 与 `project_dir`（每 2 秒自动检测 `updated_at` 变化并更新托盘提示）。
2. **发送到 Gemini（新对话并粘贴，手动回车）**：复制 `gemini_prompt` 到剪贴板；若检测到标题包含 `Gemini` 的窗口，则激活并仅发送 `Ctrl+N` 与 `Ctrl+V`（绝不发送回车）；未找到窗口时弹出托盘气泡提示已复制。
3. **通知 Antigravity 验收（粘贴到输入框，手动回车）**：复制 `verify_prompt` 到剪贴板；若检测到标题包含 `Antigravity` 的窗口，则激活并仅发送 `Ctrl+V`（绝不发送回车）；未找到窗口时弹出托盘气泡提示已复制。
4. **打开任务单文件**：当 `handoff.json` 中的 `task_file` 存在时，调用系统默认程序打开。
5. **切换本机策略模式**：读取并写回 `%USERPROFILE%\.gemini-local-bridge\config.json` 的 `mode` 字段（`approval` / `auto`）。
6. **退出**：安全关闭托盘图标与后台轮询定时器。

## 自定义状态目录

默认读取 `%USERPROFILE%\.gemini-local-bridge\`，可通过环境变量覆盖：

```powershell
$env:GEMINI_LOCAL_BRIDGE_STATE_DIR = "C:\Users\<YOUR_USER>\custom-bridge-state"
```
