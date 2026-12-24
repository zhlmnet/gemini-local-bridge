#!/usr/bin/env python3
"""
Gemini Local Bridge - Linux System Tray Manual Handoff & Native Approval Helper.

Backend priority:
  1. AyatanaAppIndicator3 (GTK 3)
  2. AppIndicator3 (GTK 3)
  3. pystray (+ Pillow)
  4. tkinter lightweight floating window fallback

Compliance guarantees:
  - Strictly human-triggered via menu/button clicks.
  - Native approvals communicate strictly with loopback control plane.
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
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any, Dict, List, Optional, Set


APP_ID = "gemini-bridge-tray"
LOOPBACK_HOST = "127.0.0.1"
POLL_INTERVAL_SECONDS = 1.0


def control_api_url(port: int, path: str) -> str:
    return f"http://{LOOPBACK_HOST}:{port}{path}"


def get_state_dir() -> Path:
    custom = os.environ.get("GEMINI_LOCAL_BRIDGE_STATE_DIR", "").strip()
    if custom:
        return Path(custom).expanduser()
    return Path.home() / ".gemini-local-bridge"


def truncate_text(text: str, max_len: int = 44) -> str:
    single = " ".join(text.splitlines()).strip()
    if len(single) <= max_len:
        return single
    return single[: max_len - 3] + "..."


def http_get_json(url: str, timeout: float = 1.0) -> Optional[Dict[str, Any]]:
    req = urllib.request.Request(url, method="GET")
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            if resp.status != 200:
                return None
            raw = resp.read().decode("utf-8", errors="replace")
            data = json.loads(raw)
            return data if isinstance(data, dict) else None
    except Exception:
        return None


def http_post_json(
    url: str, payload: Optional[Dict[str, Any]] = None, timeout: float = 1.5
) -> bool:
    data = json.dumps(payload).encode("utf-8") if payload is not None else b""
    headers = {"Content-Type": "application/json"} if payload is not None else {}
    req = urllib.request.Request(url, data=data, headers=headers, method="POST")
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return 200 <= resp.status < 300
    except Exception:
        return False


class BridgeState:
    def __init__(self) -> None:
        self.state_dir = get_state_dir()
        self.handoff_file = self.state_dir / "handoff.json"
        self.config_file = self.state_dir / "config.json"
        self.runtime_file = self.state_dir / "runtime.json"
        self.last_loaded_ts: Optional[str] = None
        self.has_unread_task: bool = False

        self.live_mode: Optional[str] = None
        self.pending_approvals: List[Dict[str, Any]] = []
        self.running_jobs: List[Dict[str, Any]] = []
        self.prompted_approval_ids: Set[str] = set()

    def discover_control_port(self) -> int:
        for path in (self.runtime_file, self.config_file):
            if path.is_file():
                try:
                    data = json.loads(path.read_text(encoding="utf-8"))
                    if isinstance(data, dict):
                        port = int(data.get("control_port") or 0)
                        if port > 0:
                            return port
                except Exception:
                    pass
        return 47650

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
        if self.live_mode in ("approval", "auto"):
            return self.live_mode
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

        # 1. Prefer hot-reloading the running local Rust control plane (loopback).
        port = self.discover_control_port()
        if http_post_json(control_api_url(port, "/api/mode"), {"mode": mode}, timeout=1.0):
            self.live_mode = mode
            label = "自动放行模式 (auto)" if mode == "auto" else "审批模式 (approval)"
            send_notification("策略模式已热切换", f"当前本机策略：{label}")
            return True

        # 2. Fallback to atomic write to config.json when service is stopped.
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
            self.live_mode = mode
            label = "自动放行模式 (auto)" if mode == "auto" else "审批模式 (approval)"
            send_notification("策略模式已切换", f"当前本机策略：{label}")
            return True
        except Exception:
            send_notification("写入失败", "无法更新 config.json，请检查文件权限。")
            return False

    def poll_api_state(self) -> List[Dict[str, Any]]:
        """Poll local loopback /api/state. Returns newly discovered pending approvals."""
        port = self.discover_control_port()
        data = http_get_json(control_api_url(port, "/api/state"), timeout=1.0)
        if not data:
            return []

        cfg = data.get("config")
        if isinstance(cfg, dict) and cfg.get("mode") in ("approval", "auto"):
            self.live_mode = str(cfg["mode"])

        approvals = data.get("approvals")
        if isinstance(approvals, list):
            self.pending_approvals = [
                item
                for item in approvals
                if isinstance(item, dict) and item.get("status") == "pending"
            ]
        else:
            self.pending_approvals = []

        jobs = data.get("jobs")
        if isinstance(jobs, list):
            self.running_jobs = [
                job
                for job in jobs
                if isinstance(job, dict) and job.get("status") == "running"
            ]
        else:
            self.running_jobs = []

        current_ids = {str(item.get("id", "")) for item in self.pending_approvals}
        self.prompted_approval_ids.intersection_update(current_ids)

        new_items: List[Dict[str, Any]] = []
        for item in self.pending_approvals:
            apr_id = str(item.get("id", ""))
            if apr_id and apr_id not in self.prompted_approval_ids:
                self.prompted_approval_ids.add(apr_id)
                new_items.append(item)
        return new_items

    def decide_approval(self, approval_id: str, decision: str) -> bool:
        port = self.discover_control_port()
        ok = http_post_json(
            control_api_url(port, f"/api/approvals/{approval_id}/decide"),
            {"decision": decision},
            timeout=1.5,
        )
        if ok:
            self.pending_approvals = [
                it for it in self.pending_approvals if str(it.get("id")) != approval_id
            ]
            self.prompted_approval_ids.discard(approval_id)
        else:
            send_notification(
                "审批提交失败",
                f"无法连接本机端口 {port}，请确认 gemini-local-bridge 正在运行。",
            )
        return ok

    def stop_job(self, job_id: str) -> bool:
        port = self.discover_control_port()
        ok = http_post_json(
            control_api_url(port, f"/api/jobs/{job_id}/stop"),
            None,
            timeout=1.5,
        )
        if ok:
            send_notification("已停止作业", f"已请求终止进程树 {job_id}。")
        else:
            send_notification("停止作业失败", f"无法连接本机端口 {port}。")
        return ok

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


def spawn_approval_dialog_process(port: int, approval_id: str) -> None:
    """Spawn a standalone tkinter approval dialog process so GTK/pystray never blocks."""
    try:
        subprocess.Popen(
            [sys.executable, str(Path(__file__).resolve()), "--approval-dialog", str(port), approval_id],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
    except Exception:
        pass


def run_standalone_approval_dialog(port: int, approval_id: str) -> int:
    """Render a topmost native tkinter approval card for a single pending approval."""
    data = http_get_json(control_api_url(port, "/api/state"), timeout=1.5)
    if not data:
        return 1
    approvals = data.get("approvals") or []
    target = next(
        (
            it
            for it in approvals
            if isinstance(it, dict)
            and str(it.get("id")) == approval_id
            and it.get("status") == "pending"
        ),
        None,
    )
    if target is None:
        return 0

    try:
        import tkinter as tk
        from tkinter import ttk
    except Exception:
        return 1

    root = tk.Tk()
    is_high = str(target.get("risk", "")).lower() == "high"
    root.title("⚠️ 高危命令 · 本地原生审批" if is_high else "Gemini Bridge · 待审批操作")
    root.resizable(False, False)
    try:
        root.wm_attributes("-topmost", True)
    except Exception:
        pass

    frame = ttk.Frame(root, padding=14)
    frame.grid(row=0, column=0, sticky="nsew")

    risk_color = "#dc2626" if is_high else "#d97706"
    risk_text = "⚠️ 高危命令 · 需人工审批" if is_high else "🛡️ 待审批操作"
    tk.Label(
        frame,
        text=risk_text,
        fg=risk_color,
        font=("TkDefaultFont", 11, "bold"),
        anchor="w",
    ).grid(row=0, column=0, columnspan=3, sticky="w", pady=(0, 6))

    action = str(target.get("action") or "")
    source = str(target.get("source") or "")
    cwd = str(target.get("cwd") or "")
    reason = str(target.get("reason") or "")
    command = str(target.get("command") or "")
    allow_prefix = str(target.get("allow_prefix") or "").strip()

    ttk.Label(frame, text=f"动作：{action}    来源：{source}").grid(
        row=1, column=0, columnspan=3, sticky="w"
    )
    ttk.Label(frame, text=f"目录：{cwd}").grid(
        row=2, column=0, columnspan=3, sticky="w", pady=(2, 0)
    )
    if reason:
        ttk.Label(frame, text=f"原因：{reason}").grid(
            row=3, column=0, columnspan=3, sticky="w", pady=(2, 6)
        )

    cmd_box = tk.Text(frame, width=62, height=6, wrap="word", font=("TkFixedFont", 10))
    cmd_box.insert("1.0", command)
    cmd_box.configure(state="disabled")
    cmd_box.grid(row=4, column=0, columnspan=3, sticky="ew", pady=(4, 10))

    def submit(decision: str) -> None:
        http_post_json(
            control_api_url(port, f"/api/approvals/{approval_id}/decide"),
            {"decision": decision},
            timeout=1.5,
        )
        root.destroy()

    ttk.Button(frame, text="允许一次", command=lambda: submit("allow_once")).grid(
        row=5, column=0, sticky="ew", padx=(0, 6)
    )
    if allow_prefix:
        short_p = truncate_text(allow_prefix, 16)
        ttk.Button(
            frame,
            text=f"允许同类 ({short_p})",
            command=lambda: submit("allow_prefix"),
        ).grid(row=5, column=1, sticky="ew", padx=3)
        ttk.Button(frame, text="拒绝", command=lambda: submit("deny")).grid(
            row=5, column=2, sticky="ew", padx=(6, 0)
        )
    else:
        ttk.Button(frame, text="拒绝", command=lambda: submit("deny")).grid(
            row=5, column=1, columnspan=2, sticky="ew", padx=(6, 0)
        )

    root.mainloop()
    return 0


def copy_to_clipboard(text: str, tk_root: Any = None) -> bool:
    if not text:
        return False

    commands = []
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
        pending_cnt = len(state.pending_approvals)
        if pending_cnt > 0:
            label = f"⚠️ {pending_cnt}待审 GB"
        elif state.has_unread_task:
            label = "GB ●"
        else:
            label = "GB"
        indicator.set_label(label, "⚠️ 99待审 GB")

    def build_menu() -> Any:
        menu = Gtk.Menu()
        handoff = state.load_handoff()
        mode = state.load_mode()
        port = state.discover_control_port()

        # 1. Pending approvals
        if state.pending_approvals:
            apr_hdr = Gtk.MenuItem(label=f"⚠️ 待审批操作（{len(state.pending_approvals)}）")
            apr_hdr.set_sensitive(False)
            menu.append(apr_hdr)

            for item in state.pending_approvals:
                apr_id = str(item.get("id") or "")
                risk = str(item.get("risk") or "")
                action = str(item.get("action") or "")
                cmd = str(item.get("command") or "")
                allow_prefix = str(item.get("allow_prefix") or "").strip()
                prefix_tag = "[高危] " if risk == "high" else ""

                mi = Gtk.MenuItem(label=f"{prefix_tag}{action}: {truncate_text(cmd, 38)}")
                sub = Gtk.Menu()

                mi_once = Gtk.MenuItem(label="允许一次")
                mi_once.connect(
                    "activate",
                    lambda _w, aid=apr_id: (state.decide_approval(aid, "allow_once"), refresh_ui()),
                )
                sub.append(mi_once)

                if allow_prefix:
                    mi_prefix = Gtk.MenuItem(label=f"允许同类 ({allow_prefix})")
                    mi_prefix.connect(
                        "activate",
                        lambda _w, aid=apr_id: (state.decide_approval(aid, "allow_prefix"), refresh_ui()),
                    )
                    sub.append(mi_prefix)

                mi_deny = Gtk.MenuItem(label="拒绝")
                mi_deny.connect(
                    "activate",
                    lambda _w, aid=apr_id: (state.decide_approval(aid, "deny"), refresh_ui()),
                )
                sub.append(mi_deny)

                sub.append(Gtk.SeparatorMenuItem())
                mi_pop = Gtk.MenuItem(label="弹出审批详情窗口")
                mi_pop.connect(
                    "activate",
                    lambda _w, p=port, aid=apr_id: spawn_approval_dialog_process(p, aid),
                )
                sub.append(mi_pop)

                mi.set_submenu(sub)
                menu.append(mi)

            menu.append(Gtk.SeparatorMenuItem())

        # 2. Running Shell jobs
        if state.running_jobs:
            job_hdr = Gtk.MenuItem(label=f"运行中的 Shell 作业（{len(state.running_jobs)}）")
            job_hdr.set_sensitive(False)
            menu.append(job_hdr)
            for job in state.running_jobs:
                jid = str(job.get("job_id") or "")
                jcmd = str(job.get("command") or "")
                j_mi = Gtk.MenuItem(label=f"▶ {truncate_text(jcmd, 38)}")
                j_sub = Gtk.Menu()
                stop_mi = Gtk.MenuItem(label=f"停止进程树 ({jid})")
                stop_mi.connect(
                    "activate",
                    lambda _w, job_id=jid: (state.stop_job(job_id), refresh_ui()),
                )
                j_sub.append(stop_mi)
                j_mi.set_submenu(j_sub)
                menu.append(j_mi)
            menu.append(Gtk.SeparatorMenuItem())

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
        state.check_for_new_handoff()
        new_items = state.poll_api_state()
        if new_items:
            first = new_items[0]
            aid = str(first.get("id") or "")
            port = state.discover_control_port()
            spawn_approval_dialog_process(port, aid)
            send_notification(
                "待审批操作",
                f"{first.get('action', '')}: {truncate_text(str(first.get('command', '')), 60)}",
            )
        refresh_ui()
        return True

    state.check_for_new_handoff()
    state.poll_api_state()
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

    def make_icon_image(unread: bool, pending: bool) -> Any:
        img = Image.new("RGBA", (64, 64), (0, 0, 0, 0))
        draw = ImageDraw.Draw(img)
        bg = (220, 38, 38, 255) if pending else (37, 99, 235, 255)
        draw.ellipse((4, 4, 60, 60), fill=bg)
        draw.text((22, 18), "G", fill=(255, 255, 255, 255))
        if unread or pending:
            draw.ellipse((42, 4, 60, 22), fill=(245, 158, 11, 255))
        return img

    stop_event = threading.Event()

    def build_menu() -> Any:
        handoff = state.load_handoff()
        mode = state.load_mode()
        port = state.discover_control_port()
        title = (handoff or {}).get("title") or ""
        project_dir = (handoff or {}).get("project_dir") or ""
        task_file = (handoff or {}).get("task_file") or ""

        items = []

        if state.pending_approvals:
            items.append(
                pystray.MenuItem(
                    f"⚠️ 待审批操作（{len(state.pending_approvals)}）",
                    None,
                    enabled=False,
                )
            )
            for apr in state.pending_approvals:
                apr_id = str(apr.get("id") or "")
                risk = str(apr.get("risk") or "")
                action = str(apr.get("action") or "")
                cmd = str(apr.get("command") or "")
                allow_prefix = str(apr.get("allow_prefix") or "").strip()
                prefix_tag = "[高危] " if risk == "high" else ""

                sub_items = [
                    pystray.MenuItem(
                        "允许一次",
                        lambda icon, _i, aid=apr_id: (state.decide_approval(aid, "allow_once"), update_icon(icon)),
                    )
                ]
                if allow_prefix:
                    sub_items.append(
                        pystray.MenuItem(
                            f"允许同类 ({allow_prefix})",
                            lambda icon, _i, aid=apr_id: (state.decide_approval(aid, "allow_prefix"), update_icon(icon)),
                        )
                    )
                sub_items.append(
                    pystray.MenuItem(
                        "拒绝",
                        lambda icon, _i, aid=apr_id: (state.decide_approval(aid, "deny"), update_icon(icon)),
                    )
                )
                sub_items.append(pystray.Menu.SEPARATOR)
                sub_items.append(
                    pystray.MenuItem(
                        "弹出审批详情窗口",
                        lambda _icon, _i, p=port, aid=apr_id: spawn_approval_dialog_process(p, aid),
                    )
                )
                items.append(
                    pystray.MenuItem(
                        f"{prefix_tag}{action}: {truncate_text(cmd, 38)}",
                        pystray.Menu(*sub_items),
                    )
                )
            items.append(pystray.Menu.SEPARATOR)

        if state.running_jobs:
            items.append(
                pystray.MenuItem(
                    f"运行中的 Shell 作业（{len(state.running_jobs)}）",
                    None,
                    enabled=False,
                )
            )
            for job in state.running_jobs:
                jid = str(job.get("job_id") or "")
                jcmd = str(job.get("command") or "")
                items.append(
                    pystray.MenuItem(
                        f"▶ {truncate_text(jcmd, 38)}",
                        pystray.Menu(
                            pystray.MenuItem(
                                f"停止进程树 ({jid})",
                                lambda icon, _i, job_id=jid: (state.stop_job(job_id), update_icon(icon)),
                            )
                        ),
                    )
                )
            items.append(pystray.Menu.SEPARATOR)

        items.append(
            pystray.MenuItem(
                f"当前任务：{title}" if title else "当前暂无待交接任务",
                None,
                enabled=False,
            )
        )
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
        pending_cnt = len(state.pending_approvals)
        icon.icon = make_icon_image(state.has_unread_task, pending_cnt > 0)
        if pending_cnt > 0:
            icon.title = f"⚠️ {pending_cnt} 待审 | Gemini Bridge"
        elif state.has_unread_task and title:
            icon.title = f"● 新任务：{title}"
        elif title:
            icon.title = f"Gemini Bridge - {title}"
        else:
            icon.title = "Gemini Bridge 人工交接与原生审批助手（手动回车）"
        icon.menu = build_menu()
        try:
            icon.update_menu()
        except Exception:
            pass

    state.check_for_new_handoff()
    state.poll_api_state()
    tray_icon = pystray.Icon(
        APP_ID,
        make_icon_image(state.has_unread_task, len(state.pending_approvals) > 0),
        "Gemini Bridge 人工交接与原生审批助手（手动回车）",
        menu=build_menu(),
    )

    def poller() -> None:
        while not stop_event.wait(POLL_INTERVAL_SECONDS):
            state.check_for_new_handoff()
            new_items = state.poll_api_state()
            if new_items:
                first = new_items[0]
                aid = str(first.get("id") or "")
                port = state.discover_control_port()
                spawn_approval_dialog_process(port, aid)
                send_notification(
                    "待审批操作",
                    f"{first.get('action', '')}: {truncate_text(str(first.get('command', '')), 60)}",
                )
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
    root.title("Gemini Bridge 人工交接与原生审批助手")
    root.resizable(False, False)
    try:
        root.wm_attributes("-topmost", True)
    except Exception:
        pass

    frame = ttk.Frame(root, padding=12)
    frame.grid(row=0, column=0, sticky="nsew")

    approval_var = tk.StringVar(value="待审批请求：0")
    title_var = tk.StringVar(value="当前暂无待交接任务")
    dir_var = tk.StringVar(value="")
    mode_var = tk.StringVar(value="本机策略：审批模式")

    approval_label = tk.Label(
        frame,
        textvariable=approval_var,
        fg="#d97706",
        font=("TkDefaultFont", 10, "bold"),
        anchor="w",
    )
    approval_label.grid(row=0, column=0, sticky="w", pady=(0, 4))

    btn_open_approval = ttk.Button(
        frame,
        text="打开当前待审批弹窗",
        width=40,
        command=lambda: (
            spawn_approval_dialog_process(
                state.discover_control_port(), str(state.pending_approvals[0].get("id", ""))
            )
            if state.pending_approvals
            else None
        ),
    )
    btn_open_approval.grid(row=1, column=0, sticky="ew", pady=(0, 8))

    ttk.Separator(frame, orient="horizontal").grid(row=2, column=0, sticky="ew", pady=(0, 8))

    ttk.Label(frame, textvariable=title_var, font=("TkDefaultFont", 10, "bold")).grid(
        row=3, column=0, sticky="w", pady=(0, 2)
    )
    dir_label = ttk.Label(frame, textvariable=dir_var, foreground="#555555")
    dir_label.grid(row=4, column=0, sticky="w", pady=(0, 8))

    btn_gemini = ttk.Button(
        frame,
        text="复制任务提示词给 Gemini（手动粘贴并回车）",
        width=40,
        command=lambda: (action_copy_gemini(state, tk_root=root), refresh_ui()),
    )
    btn_gemini.grid(row=5, column=0, sticky="ew", pady=3)

    btn_anti = ttk.Button(
        frame,
        text="复制验收提示词给 Antigravity（手动粘贴并回车）",
        width=40,
        command=lambda: action_copy_antigravity(state, tk_root=root),
    )
    btn_anti.grid(row=6, column=0, sticky="ew", pady=3)

    btn_open_task = ttk.Button(
        frame,
        text="打开任务单文件",
        width=40,
        command=lambda: open_task_file((state.load_handoff() or {}).get("task_file")),
    )
    btn_open_task.grid(row=7, column=0, sticky="ew", pady=3)

    ttk.Separator(frame, orient="horizontal").grid(row=8, column=0, sticky="ew", pady=8)

    ttk.Label(frame, textvariable=mode_var).grid(row=9, column=0, sticky="w", pady=(0, 4))

    btn_toggle = ttk.Button(
        frame,
        text="切换策略模式",
        width=40,
        command=lambda: (action_toggle_mode(state), refresh_ui()),
    )
    btn_toggle.grid(row=10, column=0, sticky="ew", pady=3)

    ttk.Button(
        frame,
        text="退出 Gemini Bridge 助手",
        width=40,
        command=root.destroy,
    ).grid(row=11, column=0, sticky="ew", pady=(6, 0))

    def refresh_ui() -> None:
        handoff = state.load_handoff()
        mode = state.load_mode()
        title = (handoff or {}).get("title") or ""
        project_dir = (handoff or {}).get("project_dir") or ""
        task_file = (handoff or {}).get("task_file") or ""
        pending_cnt = len(state.pending_approvals)

        if pending_cnt > 0:
            approval_var.set(f"⚠️ 待审批请求：{pending_cnt} 条")
            approval_label.configure(fg="#dc2626")
            btn_open_approval.state(["!disabled"])
        else:
            approval_var.set("待审批请求：0（免浏览器原生审批就绪）")
            approval_label.configure(fg="#16a34a")
            btn_open_approval.state(["disabled"])

        prefix = f"⚠️ {pending_cnt}待审 | " if pending_cnt > 0 else ("● " if state.has_unread_task else "")
        if title:
            title_var.set(f"{prefix}当前任务：{title}")
            root.title(f"{prefix}Gemini Bridge - {title}")
        else:
            title_var.set("当前暂无待交接任务")
            root.title(f"{prefix}Gemini Bridge 人工交接与原生审批助手")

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
        new_items = state.poll_api_state()
        if new_items:
            first = new_items[0]
            aid = str(first.get("id") or "")
            spawn_approval_dialog_process(state.discover_control_port(), aid)
        refresh_ui()
        root.after(int(POLL_INTERVAL_SECONDS * 1000), poll_loop)

    state.check_for_new_handoff()
    state.poll_api_state()
    refresh_ui()
    root.after(int(POLL_INTERVAL_SECONDS * 1000), poll_loop)
    root.mainloop()
    return True


def main() -> int:
    if len(sys.argv) == 4 and sys.argv[1] == "--approval-dialog":
        try:
            port = int(sys.argv[2])
        except ValueError:
            return 1
        return run_standalone_approval_dialog(port, sys.argv[3])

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
