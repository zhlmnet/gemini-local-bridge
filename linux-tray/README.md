# Linux 系统托盘人工交接助手（`linux-tray/`）

跨桌面环境的 Linux 状态栏人工交接助手，自动按以下优先级选择运行后端，确保 GNOME / KDE / XFCE / i3 / Sway 等常见桌面环境均可运行：

1. `AyatanaAppIndicator3`（GTK 3 原生托盘，推荐）
2. `AppIndicator3`（GTK 3 原生托盘）
3. `pystray` + `Pillow`
4. `tkinter` 轻量置顶悬浮小窗口（兜底方案）

> **合规与安全保障**
> - **完全人工触发**：仅在你本人点击菜单项或按钮后执行，不做后台自动派单或 Agent-to-Agent 互调。
> - **绝不模拟回车**：仅写入系统剪贴板并发送桌面通知，由你本人切到目标窗口手动粘贴并回车。

## 推荐系统依赖

剪贴板工具（Wayland 用 `wl-clipboard`，X11 用 `xclip` 或 `xsel`）与桌面通知（`notify-send`）：

```bash
# Ubuntu / Debian
sudo apt-get update && sudo apt-get install -y \
  python3 wl-clipboard xclip libnotify-bin \
  python3-gi gir1.2-ayatanaappindicator3-0.1 python3-tk

# Fedora / RHEL
sudo dnf install -y \
  python3 wl-clipboard xclip libnotify \
  python3-gobject libayatana-appindicator-gtk3 python3-tkinter

# Arch Linux
sudo pacman -S --needed \
  python wl-clipboard xclip libnotify \
  python-gobject libayatana-appindicator tk
```

## 快速启动

### 直接运行

```bash
python3 linux-tray/gemini_bridge_tray.py
```

### 安装应用菜单入口（`.desktop`）

```bash
bash linux-tray/install-desktop.sh
```

如需同时配置登录自启，可附加 `--autostart` 参数：

```bash
bash linux-tray/install-desktop.sh --autostart
```

## 菜单功能一览

1. **当前任务标题与目录**：只读展示 `~/.gemini-local-bridge/handoff.json` 中的 `title` 与 `project_dir`（每 2 秒轮询 `updated_at` 变化）。
2. **复制任务提示词给 Gemini（手动粘贴并回车）**：通过 `wl-copy` / `xclip` / `xsel` 复制 `gemini_prompt` 到剪贴板，并通过 `notify-send` 弹出提示，绝不模拟回车。
3. **复制验收提示词给 Antigravity（手动粘贴并回车）**：复制 `verify_prompt` 到剪贴板并发送桌面通知，绝不模拟回车。
4. **打开任务单文件**：当 `task_file` 存在时，通过 `xdg-open` 打开。
5. **切换本机策略模式**：读取并原子写回 `~/.gemini-local-bridge/config.json` 中的 `mode` 字段（`approval` / `auto`）。
6. **退出**：安全退出托盘或悬浮窗口。

## 自定义状态目录

默认读取 `~/.gemini-local-bridge/`，可通过环境变量覆盖：

```bash
export GEMINI_LOCAL_BRIDGE_STATE_DIR="/path/to/custom-bridge-state"
```
