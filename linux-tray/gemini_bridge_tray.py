#!/usr/bin/env python3
"""
Gemini Local Bridge - Linux System Tray Manual Handoff Helper.

Backend priority:
  1. AyatanaAppIndicator3 (GTK 3)
  2. AppIndicator3 (GTK 3)
  3. pystray (+ Pillow)
  4. tkinter lightweight floating window fallback

Compliance guarantees:
  - Strictly human-triggered via menu/button clicks.
  - Copies prompts to clipboard and notifies via notify-send.
  - NEVER simulates keystrokes or pressing Enter.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from typing import Any, Dict, Optional


APP_ID = "gemini-bridge-tray"
POLL_INTERVAL_SECONDS = 2.0


def get_state_dir() -> Path:
    custom = os.environ.get("GEMINI_LOCAL_BRIDGE_STATE_DIR", "").strip()
    if custom:
        return Path(custom).expanduser()
    return Path.home() / ".gemini-local-bridge"


class BridgeState:
    def __init__(self) -> None:
        self.state_dir = get_state_dir()
        self.handoff_file = self.state_dir / "handoff.json"
        self.config_file = self.state_dir / "config.json"
        self.last_loaded_ts: Optional[str] = None
        self.has_unread_task: bool = False

    def load_handoff(self) -> Optional[Dict[str, Any]]:
        if not self.handoff_file.is_file():
            return None
        try:
            data = json.loads(self.handoff_file.read_text(encoding="utf-8"))
            if isinstance(data, dict):
                return data
        except Exception:
            return None
        return None

    def load_mode(self) -> str:
        if not self.config_file.is_file():
            return "approval"
        try:
            data = json.loads(self.config_file.read_text(encoding="utf-8"))
            if isinstance(data, dict) and data.get("mode") == "auto":
                return "auto"
        except Exception:
            pass
        return "approval"

    def set_mode(self, mode: str) -> bool:
        if mode not in ("approval", "auto"):
            return False
        if not self.config_file.is_file():
            send_notification(
                "Gemini Bridge",
                "未找到 config.json，请先启动 gemini-local-bridge 初始化配置。",
            )
            return False
        try:
            data = json.loads(self.config_file.read_text(encoding="utf-8"))
            if not isinstance(data, dict):
                return False
            data["mode"] = mode
            encoded = json.dumps(data, ensure_ascii=False, indent=2, sort_keys=True) + "\n"
            # Atomic write via temp file in the same directory
            fd, tmp_path = tempfile.mkstemp(
                prefix=".config.", suffix=".tmp", dir=str(self.state_dir)
            )
            try:
                with os.fdopen(fd, "w", encoding="utf-8") as handle:
                    handle.write(encoded)
                os.replace(tmp_path, self.config_file)
            finally:
                if os.path.exists(tmp_path):
                    try:
                        os.unlink(tmp_path)
                    except OSError:
                        pass
            label = "自动放行模式 (auto)" if mode == "auto" else "审批模式 (approval)"
            send_notification("策略模式已切换", f"当前本机策略：{label}")
            return True
        except Exception:
            send_notification("写入失败", "无法更新 config.json，请检查文件权限。")
            return False

    def check_for_new_handoff(self) -> bool:
        """Check whether handoff.json updated_at changed."""
        handoff = self.load_handoff()
        if not handoff:
            return False
        ts = str(handoff.get("updated_at") or handoff.get("title") or "").strip()
        if not ts:
            return False
        if self.last_loaded_ts is None or self.last_loaded_ts != ts:
            self.last_loaded_ts = ts
            self.has_unread_task = True
            return True
        return False


def send_notification(title: str, body: str) -> None:
    if shutil.which("notify-send"):
        try:
            subprocess.Popen(
                ["notify-send", "-a", "Gemini Bridge", title, body],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            return
        except Exception:
            pass
    print(f"[{title}] {body}", file=sys.stderr, flush=True)


def copy_to_clipboard(text: str, tk_root: Any = None) -> bool:
    if not text:
        return False

    commands = []
    # Prefer wl-copy on Wayland sessions
    if os.environ.get("WAYLAND_DISPLAY") and shutil.which("wl-copy"):
        commands.append(["wl-copy"])
    if shutil.which("xclip"):
        commands.append(["xclip", "-selection", "clipboard"])
    if shutil.which("xsel"):
        commands.append(["xsel", "--clipboard", "--input"])
    if shutil.which("wl-copy") and ["wl-copy"] not in commands:
        commands.append(["wl-copy"])

    for cmd in commands:
        try:
            proc = subprocess.Popen(
                cmd,
                stdin=subprocess.PIPE,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            proc.communicate(input=text.encode("utf-8"), timeout=3)
            if proc.returncode == 0:
                return True
        except Exception:
            continue

    if tk_root is not None:
        try:
            tk_root.clipboard_clear()
            tk_root.clipboard_append(text)
            tk_root.update()
            return True
        except Exception:
            pass

    return False


def open_task_file(path_str: Optional[str]) -> None:
    if not path_str:
        send_notification("Gemini Bridge", "当前任务未配置 task_file。")
        return
    target = Path(path_str).expanduser()
    if not target.exists():
        send_notification("Gemini Bridge", f"任务单文件不存在：{target}")
        return
    opener = shutil.which("xdg-open")
    if not opener:
        send_notification("Gemini Bridge", "未找到 xdg-open，请手动打开任务单文件。")
        return
    try:
        subprocess.Popen(
            [opener, str(target)],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
    except Exception:
        send_notification("Gemini Bridge", f"无法打开文件：{target}")


def action_copy_gemini(state: BridgeState, tk_root: Any = None) -> None:
    handoff = state.load_handoff()
    if not handoff:
        send_notification("Gemini Bridge", "当前暂无待交接任务。")
        return
    prompt = str(handoff.get("gemini_prompt") or "").strip()
    if not prompt:
        send_notification("Gemini Bridge", "handoff.json 中缺少 gemini_prompt 字段。")
        return
    state.has_unread_task = False
    if copy_to_clipboard(prompt, tk_root=tk_root):
        send_notification(
            "已复制任务提示词",
            "请切到 Gemini 窗口手动粘贴并回车发送。",
        )
    else:
        send_notification(
            "复制失败",
            "未检测到可用的剪贴板工具（请安装 wl-clipboard / xclip / xsel）。",
        )


def action_copy_antigravity(state: BridgeState, tk_root: Any = None) -> None:
    handoff = state.load_handoff()
    if not handoff:
        send_notification("Gemini Bridge", "当前暂无待交接任务。")
        return
    prompt = str(handoff.get("verify_prompt") or "").strip()
    if not prompt:
        send_notification("Gemini Bridge", "handoff.json 中缺少 verify_prompt 字段。")
        return
    if copy_to_clipboard(prompt, tk_root=tk_root):
        send_notification(
            "已复制验收提示词",
            "请切到 Antigravity 窗口手动粘贴并回车发送。",
        )
    else:
        send_notification(
            "复制失败",
            "未检测到可用的剪贴板工具（请安装 wl-clipboard / xclip / xsel）。",
        )


def action_toggle_mode(state: BridgeState) -> None:
    next_mode = "approval" if state.load_mode() == "auto" else "auto"
    state.set_mode(next_mode)


# ---------------------------------------------------------------------------
# Backend 1 & 2: AyatanaAppIndicator3 / AppIndicator3 (GTK 3)
# ---------------------------------------------------------------------------
def try_run_appindicator(state: BridgeState) -> bool:
    try:
        import gi  # type: ignore

        gi.require_version("Gtk", "3.0")
        from gi.repository import GLib, Gtk  # type: ignore
    except Exception:
        return False

    indicator_mod = None
    for namespace in ("AyatanaAppIndicator3", "AppIndicator3"):
        try:
            gi.require_version(namespace, "0.1")
            if namespace == "AyatanaAppIndicator3":
                from gi.repository import AyatanaAppIndicator3 as indicator_mod  # type: ignore
            else:
                from gi.repository import AppIndicator3 as indicator_mod  # type: ignore
            break
        except Exception:
            indicator_mod = None

    if indicator_mod is None:
        return False

    indicator = indicator_mod.Indicator.new(
        APP_ID,
        "network-transmit-receive-symbolic",
        indicator_mod.IndicatorCategory.APPLICATION_STATUS,
    )
    indicator.set_status(indicator_mod.IndicatorStatus.ACTIVE)

    def update_label() -> None:
        label = "GB ●" if state.has_unread_task else "GB"
        indicator.set_label(label, "GB ●")

    def build_menu() -> Any:
        menu = Gtk.Menu()
        handoff = state.load_handoff()
        mode = state.load_mode()

        title = (handoff or {}).get("title") or ""
        project_dir = (handoff or {}).get("project_dir") or ""
        task_file = (handoff or {}).get("task_file") or ""

        header_text = f"当前任务：{title}" if title else "当前暂无待交接任务"
        header_item = Gtk.MenuItem(label=header_text)
        header_item.set_sensitive(False)
        menu.append(header_item)

        if project_dir:
            dir_item = Gtk.MenuItem(label=f"目录：{project_dir}")
            dir_item.set_sensitive(False)
            menu.append(dir_item)

        menu.append(Gtk.SeparatorMenuItem())

        gemini_item = Gtk.MenuItem(label="复制任务提示词给 Gemini（手动粘贴并回车）")
        gemini_item.set_sensitive(handoff is not None)
        gemini_item.connect("activate", lambda _w: (action_copy_gemini(state), refresh_ui()))
        menu.append(gemini_item)

        anti_item = Gtk.MenuItem(label="复制验收提示词给 Antigravity（手动粘贴并回车）")
        anti_item.set_sensitive(handoff is not None)
        anti_item.connect("activate", lambda _w: action_copy_antigravity(state))
        menu.append(anti_item)

        menu.append(Gtk.SeparatorMenuItem())

        if task_file and Path(task_file).expanduser().exists():
            open_item = Gtk.MenuItem(label="打开任务单文件")
            open_item.connect("activate", lambda _w, p=task_file: open_task_file(p))
            menu.append(open_item)

        mode_label = "自动放行模式" if mode == "auto" else "审批模式"
        mode_item = Gtk.MenuItem(label=f"本机策略：{mode_label}")
        mode_item.set_sensitive(False)
        menu.append(mode_item)

        toggle_label = "切换为：审批模式（推荐）" if mode == "auto" else "切换为：自动放行模式"
        toggle_item = Gtk.MenuItem(label=toggle_label)
        toggle_item.connect("activate", lambda _w: (action_toggle_mode(state), refresh_ui()))
        menu.append(toggle_item)

        menu.append(Gtk.SeparatorMenuItem())

        quit_item = Gtk.MenuItem(label="退出 Gemini Bridge 助手")
        quit_item.connect("activate", lambda _w: Gtk.main_quit())
        menu.append(quit_item)

        menu.show_all()
        return menu

    def refresh_ui() -> None:
        update_label()
        indicator.set_menu(build_menu())

    def poll_tick() -> bool:
        if state.check_for_new_handoff():
            refresh_ui()
        else:
            # Keep menu fresh in case config.json changed externally
            refresh_ui()
        return True

    state.check_for_new_handoff()
    refresh_ui()
    GLib.timeout_add(int(POLL_INTERVAL_SECONDS * 1000), poll_tick)
    Gtk.main()
    return True


# ---------------------------------------------------------------------------
# Backend 3: pystray (+ Pillow)
# ---------------------------------------------------------------------------
def try_run_pystray(state: BridgeState) -> bool:
    try:
        import pystray  # type: ignore
        from PIL import Image, ImageDraw  # type: ignore
    except Exception:
        return False

    def make_icon_image(unread: bool) -> Any:
        img = Image.new("RGBA", (64, 64), (0, 0, 0, 0))
        draw = ImageDraw.Draw(img)
        draw.ellipse((4, 4, 60, 60), fill=(37, 99, 235, 255))
        draw.text((22, 18), "G", fill=(255, 255, 255, 255))
        if unread:
            draw.ellipse((42, 4, 60, 22), fill=(245, 158, 11, 255))
        return img

    stop_event = threading.Event()

    def build_menu() -> Any:
        handoff = state.load_handoff()
        mode = state.load_mode()
        title = (handoff or {}).get("title") or ""
        project_dir = (handoff or {}).get("project_dir") or ""
        task_file = (handoff or {}).get("task_file") or ""

        items = [
            pystray.MenuItem(
                f"当前任务：{title}" if title else "当前暂无待交接任务",
                None,
                enabled=False,
            )
        ]
        if project_dir:
            items.append(pystray.MenuItem(f"目录：{project_dir}", None, enabled=False))

        items.append(pystray.Menu.SEPARATOR)
        items.append(
            pystray.MenuItem(
                "复制任务提示词给 Gemini（手动粘贴并回车）",
                lambda icon, _item: (action_copy_gemini(state), update_icon(icon)),
                enabled=handoff is not None,
            )
        )
        items.append(
            pystray.MenuItem(
                "复制验收提示词给 Antigravity（手动粘贴并回车）",
                lambda _icon, _item: action_copy_antigravity(state),
                enabled=handoff is not None,
            )
        )
        items.append(pystray.Menu.SEPARATOR)

        if task_file and Path(task_file).expanduser().exists():
            items.append(
                pystray.MenuItem(
                    "打开任务单文件",
                    lambda _icon, _item, p=task_file: open_task_file(p),
                )
            )

        mode_label = "自动放行模式" if mode == "auto" else "审批模式"
        toggle_label = "切换为：审批模式（推荐）" if mode == "auto" else "切换为：自动放行模式"
        items.append(pystray.MenuItem(f"本机策略：{mode_label}", None, enabled=False))
        items.append(
            pystray.MenuItem(
                toggle_label,
                lambda icon, _item: (action_toggle_mode(state), update_icon(icon)),
            )
        )
        items.append(pystray.Menu.SEPARATOR)
        items.append(
            pystray.MenuItem(
                "退出 Gemini Bridge 助手",
                lambda icon, _item: (stop_event.set(), icon.stop()),
            )
        )
        return pystray.Menu(*items)

    def update_icon(icon: Any) -> None:
        handoff = state.load_handoff()
        title = (handoff or {}).get("title") or ""
        icon.icon = make_icon_image(state.has_unread_task)
        if state.has_unread_task and title:
            icon.title = f"● 新任务：{title}"
        elif title:
            icon.title = f"Gemini Bridge - {title}"
        else:
            icon.title = "Gemini Bridge 人工交接助手（手动回车）"
        icon.menu = build_menu()
        try:
            icon.update_menu()
        except Exception:
            pass

    state.check_for_new_handoff()
    tray_icon = pystray.Icon(
        APP_ID,
        make_icon_image(state.has_unread_task),
        "Gemini Bridge 人工交接助手（手动回车）",
        menu=build_menu(),
    )

    def poller() -> None:
        while not stop_event.wait(POLL_INTERVAL_SECONDS):
            state.check_for_new_handoff()
            update_icon(tray_icon)

    thread = threading.Thread(target=poller, daemon=True)
    thread.start()
    tray_icon.run()
    return True


# ---------------------------------------------------------------------------
# Backend 4: tkinter Lightweight Floating Window Fallback
# ---------------------------------------------------------------------------
def try_run_tkinter(state: BridgeState) -> bool:
    try:
        import tkinter as tk
        from tkinter import ttk
    except Exception:
        return False

    root = tk.Tk()
    root.title("Gemini Bridge 人工交接助手")
    root.resizable(False, False)
    try:
        root.wm_attributes("-topmost", True)
    except Exception:
        pass

    frame = ttk.Frame(root, padding=12)
    frame.grid(row=0, column=0, sticky="nsew")

    title_var = tk.StringVar(value="当前暂无待交接任务")
    dir_var = tk.StringVar(value="")
    mode_var = tk.StringVar(value="本机策略：审批模式")

    ttk.Label(frame, textvariable=title_var, font=("TkDefaultFont", 10, "bold")).grid(
        row=0, column=0, sticky="w", pady=(0, 2)
    )
    dir_label = ttk.Label(frame, textvariable=dir_var, foreground="#555555")
    dir_label.grid(row=1, column=0, sticky="w", pady=(0, 8))

    btn_gemini = ttk.Button(
        frame,
        text="复制任务提示词给 Gemini（手动粘贴并回车）",
        width=40,
        command=lambda: (action_copy_gemini(state, tk_root=root), refresh_ui()),
    )
    btn_gemini.grid(row=2, column=0, sticky="ew", pady=3)

    btn_anti = ttk.Button(
        frame,
        text="复制验收提示词给 Antigravity（手动粘贴并回车）",
        width=40,
        command=lambda: action_copy_antigravity(state, tk_root=root),
    )
    btn_anti.grid(row=3, column=0, sticky="ew", pady=3)

    btn_open_task = ttk.Button(
        frame,
        text="打开任务单文件",
        width=40,
        command=lambda: open_task_file((state.load_handoff() or {}).get("task_file")),
    )
    btn_open_task.grid(row=4, column=0, sticky="ew", pady=3)

    ttk.Separator(frame, orient="horizontal").grid(row=5, column=0, sticky="ew", pady=8)

    ttk.Label(frame, textvariable=mode_var).grid(row=6, column=0, sticky="w", pady=(0, 4))

    btn_toggle = ttk.Button(
        frame,
        text="切换策略模式",
        width=40,
        command=lambda: (action_toggle_mode(state), refresh_ui()),
    )
    btn_toggle.grid(row=7, column=0, sticky="ew", pady=3)

    ttk.Button(
        frame,
        text="退出 Gemini Bridge 助手",
        width=40,
        command=root.destroy,
    ).grid(row=8, column=0, sticky="ew", pady=(6, 0))

    def refresh_ui() -> None:
        handoff = state.load_handoff()
        mode = state.load_mode()
        title = (handoff or {}).get("title") or ""
        project_dir = (handoff or {}).get("project_dir") or ""
        task_file = (handoff or {}).get("task_file") or ""

        prefix = "● " if state.has_unread_task else ""
        if title:
            title_var.set(f"{prefix}当前任务：{title}")
            root.title(f"{prefix}Gemini Bridge - {title}")
        else:
            title_var.set("当前暂无待交接任务")
            root.title("Gemini Bridge 人工交接助手")

        dir_var.set(f"目录：{project_dir}" if project_dir else "")

        has_handoff = handoff is not None
        btn_gemini.state(["!disabled"] if has_handoff else ["disabled"])
        btn_anti.state(["!disabled"] if has_handoff else ["disabled"])

        has_task_file = bool(task_file) and Path(task_file).expanduser().exists()
        btn_open_task.state(["!disabled"] if has_task_file else ["disabled"])

        if mode == "auto":
            mode_var.set("本机策略：自动放行模式 (auto)")
            btn_toggle.configure(text="切换为：审批模式（推荐）")
        else:
            mode_var.set("本机策略：审批模式 (approval)")
            btn_toggle.configure(text="切换为：自动放行模式")

    def poll_loop() -> None:
        state.check_for_new_handoff()
        refresh_ui()
        root.after(int(POLL_INTERVAL_SECONDS * 1000), poll_loop)

    state.check_for_new_handoff()
    refresh_ui()
    root.after(int(POLL_INTERVAL_SECONDS * 1000), poll_loop)
    root.mainloop()
    return True


def main() -> int:
    state = BridgeState()
    for runner in (try_run_appindicator, try_run_pystray, try_run_tkinter):
        if runner(state):
            return 0
    print(
        "Error: No supported GUI backend available. Install python3-gi + "
        "gir1.2-ayatanaappindicator3-0.1, or pystray + pillow, or python3-tk.",
        file=sys.stderr,
    )
    return 1


if __name__ == "__main__":
    sys.exit(main())
