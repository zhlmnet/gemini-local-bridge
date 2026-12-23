use crate::approval::{
    append_audit, notify_macos, ApprovalDecision, ApprovalItem, ApprovalStatus, ApprovalStore,
};
use crate::config::{dirs_home, BridgeConfig, BridgeMode};
use crate::policy::{evaluate_shell_command, PolicyDecision, RiskLevel};
use crate::shell::ShellManager;
use crate::tasks::{complete_task, TaskStatus};
use crate::tunnel::TunnelManager;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::sync::RwLock;

/// Shared state across the local Web Control UI, stdio MCP server, and macOS Clipboard Watcher.
pub struct AppState {
    pub config: RwLock<BridgeConfig>,
    pub approvals: ApprovalStore,
    pub shell: ShellManager,
    pub tunnel: TunnelManager,
    pub active_mcp_port: RwLock<u16>,
    pub last_result_block: RwLock<Option<String>>,
}

impl AppState {
    pub fn new(config: BridgeConfig) -> Arc<Self> {
        let mcp_port = config.mcp_port;
        Arc::new(Self {
            config: RwLock::new(config),
            approvals: ApprovalStore::new(),
            shell: ShellManager::new(),
            tunnel: TunnelManager::new(),
            active_mcp_port: RwLock::new(mcp_port),
            last_result_block: RwLock::new(None),
        })
    }

    pub async fn set_mode(&self, mode: BridgeMode) -> BridgeConfig {
        let mut cfg = self.config.write().await;
        cfg.mode = mode;
        let _ = cfg.save();
        append_audit("mode_changed", &mode);
        cfg.clone()
    }

    pub async fn decide_approval(
        &self,
        id: &str,
        decision: ApprovalDecision,
    ) -> Result<ApprovalItem, String> {
        let item = self.approvals.decide(id, decision).await?;
        if decision == ApprovalDecision::AllowPrefix {
            if let Some(ref prefix) = item.allow_prefix {
                let mut cfg = self.config.write().await;
                if !cfg
                    .allowed_prefixes
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(prefix))
                {
                    cfg.allowed_prefixes.push(prefix.clone());
                    let _ = cfg.save();
                }
            }
        }
        Ok(item)
    }

    /// Execute a shell command with full policy evaluation and optional synchronous approval wait.
    pub async fn execute_guarded_shell(
        &self,
        source: &str,
        command: String,
        cwd: Option<String>,
        background: bool,
        timeout_override: Option<u64>,
    ) -> Value {
        let cfg = self.config.read().await.clone();
        let target_cwd = cwd
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| cfg.workspaces.first().cloned().unwrap_or_else(dirs_home));

        let fg_timeout = timeout_override
            .unwrap_or(cfg.foreground_timeout_secs)
            .min(60);

        match evaluate_shell_command(&cfg, &command, &target_cwd) {
            PolicyDecision::Deny { reason } => json!({
                "status": "denied",
                "reason": reason,
                "command": command,
                "cwd": target_cwd.display().to_string(),
            }),
            PolicyDecision::Allow { reason } => {
                match self
                    .shell
                    .run(source, command, target_cwd, fg_timeout, background)
                    .await
                {
                    Ok(snap) => json!({
                        "status": "executed",
                        "policy_reason": reason,
                        "job": snap,
                    }),
                    Err(err) => json!({
                        "status": "error",
                        "error": err,
                    }),
                }
            }
            PolicyDecision::Ask {
                reason,
                risk,
                allow_prefix,
            } => {
                let item = self
                    .approvals
                    .create(
                        source,
                        "run_command",
                        command.clone(),
                        target_cwd.display().to_string(),
                        risk,
                        allow_prefix,
                        reason,
                    )
                    .await;

                // Wait synchronously up to approval_wait_secs for fast local approval
                let decided = self
                    .approvals
                    .wait_for_decision(&item.id, cfg.approval_wait_secs)
                    .await
                    .unwrap_or(item);

                match decided.status {
                    ApprovalStatus::ApprovedOnce | ApprovalStatus::ApprovedPrefix => {
                        match self
                            .shell
                            .run(source, command, target_cwd, fg_timeout, background)
                            .await
                        {
                            Ok(snap) => json!({
                                "status": "executed",
                                "approval_id": decided.id,
                                "approval_status": decided.status,
                                "job": snap,
                            }),
                            Err(err) => json!({
                                "status": "error",
                                "approval_id": decided.id,
                                "error": err,
                            }),
                        }
                    }
                    ApprovalStatus::Pending => json!({
                        "status": "pending_approval",
                        "approval_id": decided.id,
                        "risk": decided.risk,
                        "allow_prefix": decided.allow_prefix,
                        "control_ui": format!("http://127.0.0.1:{}", cfg.control_port),
                        "message": "Waiting for local approval in Control UI or CLI (`gemini-local-bridge approve <id>`)."
                    }),
                    ApprovalStatus::Denied | ApprovalStatus::Cancelled => json!({
                        "status": "denied",
                        "approval_id": decided.id,
                        "approval_status": decided.status,
                    }),
                }
            }
        }
    }

    /// Gate mutating file operations (write_file / apply_patch) behind Approval / Auto mode.
    pub async fn authorize_mutation(
        &self,
        source: &str,
        action: &str,
        summary: String,
        cwd: String,
    ) -> Result<(), Value> {
        let cfg = self.config.read().await.clone();
        if cfg.mode == BridgeMode::Auto {
            return Ok(());
        }
        let item = self
            .approvals
            .create(
                source,
                action,
                summary,
                cwd,
                RiskLevel::Normal,
                None,
                "Approval mode requires confirmation for file modifications",
            )
            .await;
        let decided = self
            .approvals
            .wait_for_decision(&item.id, cfg.approval_wait_secs)
            .await
            .unwrap_or(item);
        match decided.status {
            ApprovalStatus::ApprovedOnce | ApprovalStatus::ApprovedPrefix => Ok(()),
            ApprovalStatus::Pending => Err(json!({
                "status": "pending_approval",
                "approval_id": decided.id,
                "control_ui": format!("http://127.0.0.1:{}", cfg.control_port),
                "message": "Waiting for local approval in Control UI."
            })),
            ApprovalStatus::Denied | ApprovalStatus::Cancelled => Err(json!({
                "status": "denied",
                "approval_id": decided.id,
            })),
        }
    }
}

/// Send a prompt or result directly into the local macOS Gemini.app window via pbcopy + AppleScript.
/// When `new_chat` is true, sends Cmd+N first to start a fresh conversation in Gemini.app.
/// When `new_chat` is false, pastes into the currently open/selected conversation in Gemini.app.
pub async fn dispatch_to_gemini_app(
    text: &str,
    new_chat: bool,
    auto_send: bool,
    recommended_model: Option<&str>,
) -> Result<Value, String> {
    copy_to_clipboard(text).await?;
    if let Some(model) = recommended_model.filter(|s| !s.trim().is_empty()) {
        notify_macos(
            "Gemini Local Bridge · 请在 Gemini.app 选择模型",
            &format!("建议模型：{}", model.trim()),
        );
    }

    #[cfg(target_os = "macos")]
    {
        // Always bring Gemini.app to front via `open -a` first (works without Accessibility permission).
        let _ = Command::new("open")
            .arg("-a")
            .arg("/Applications/Gemini.app")
            .status()
            .await;
        tokio::time::sleep(std::time::Duration::from_millis(350)).await;

        let new_chat_step = if new_chat {
            r#"
                    keystroke "n" using command down
                    delay 0.45
            "#
        } else {
            ""
        };
        let send_step = if auto_send {
            r#"
                    delay 0.35
                    key code 36
            "#
        } else {
            ""
        };
        let script = format!(
            r#"
            tell application "Gemini" to activate
            delay 0.35
            tell application "System Events"
                tell process "Gemini"
                    {new_chat_step}
                    keystroke "v" using command down
                    {send_step}
                end tell
            end tell
            "#
        );

        let output = Command::new("osascript")
            .arg("-e")
            .arg(&script)
            .output()
            .await
            .map_err(|e| format!("Failed to run osascript: {}", e))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Ok(json!({
                "ok": false,
                "copied_to_clipboard": true,
                "new_chat": new_chat,
                "auto_send": auto_send,
                "note": "Prompt copied to clipboard. Grant macOS Accessibility permission to paste automatically into Gemini.app.",
                "osascript_error": stderr
            }));
        }

        append_audit(
            "dispatch_gemini_app",
            &json!({ "new_chat": new_chat, "auto_send": auto_send, "chars": text.len() }),
        );
        Ok(json!({
            "ok": true,
            "copied_to_clipboard": true,
            "pasted": true,
            "new_chat": new_chat,
            "auto_send": auto_send,
        }))
    }

    #[cfg(target_os = "windows")]
    {
        let keys = match (new_chat, auto_send) {
            (true, true) => "^n{SLEEP}^v{ENTER}",
            (true, false) => "^n{SLEEP}^v",
            (false, true) => "^v{ENTER}",
            (false, false) => "^v",
        };
        let ps_script = format!(
            "$ws = New-Object -ComObject WScript.Shell; \
             if ($ws.AppActivate('Gemini')) {{ \
               Start-Sleep -Milliseconds 350; \
               if ('{keys}' -like '^n*') {{ $ws.SendKeys('^n'); Start-Sleep -Milliseconds 450 }}; \
               $ws.SendKeys('^v'); \
               if ('{keys}' -like '*{{ENTER}}') {{ Start-Sleep -Milliseconds 350; $ws.SendKeys('{{ENTER}}') }}; \
               Write-Output 'OK' \
             }} else {{ Write-Output 'NOT_FOUND' }}"
        );
        let output = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps_script])
            .output()
            .await
            .map_err(|e| format!("Failed to invoke PowerShell: {}", e))?;
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let pasted = stdout.contains("OK");
        append_audit(
            "dispatch_gemini_app",
            &json!({ "platform": "windows", "new_chat": new_chat, "auto_send": auto_send, "pasted": pasted }),
        );
        Ok(json!({
            "ok": pasted,
            "copied_to_clipboard": true,
            "pasted": pasted,
            "new_chat": new_chat,
            "auto_send": auto_send,
            "note": if pasted { "Dispatched to Gemini window on Windows." } else { "Prompt copied to clipboard. Open Gemini desktop/web window and press Ctrl+V." }
        }))
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let _ = (new_chat, auto_send);
        Ok(json!({
            "ok": false,
            "copied_to_clipboard": true,
            "note": "Prompt copied to clipboard. Switch to Gemini and paste manually on Linux."
        }))
    }
}

/// Dispatch a new conversation/task to local Antigravity via its documented HTTP+JSON ConversationService.
pub async fn dispatch_to_antigravity(
    cfg: &BridgeConfig,
    title: Option<String>,
    prompt: String,
    model: Option<String>,
) -> Result<Value, String> {
    let addr = cfg
        .antigravity_ls_address
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            "ANTIGRAVITY_LS_ADDRESS is not configured. Run inside Antigravity or set antigravity_ls_address in config.json."
                .to_string()
        })?;
    let csrf = cfg
        .antigravity_csrf_token
        .as_deref()
        .unwrap_or_default();

    let mut body = json!({
        "prompt": [{ "text": prompt }],
        "tags": ["gemini-local-bridge"],
    });
    if let Some(t) = title.filter(|s| !s.trim().is_empty()) {
        body["title"] = Value::String(t);
    }
    if let Some(m) = model.filter(|s| !s.trim().is_empty()) {
        body["model"] = Value::String(m);
    }
    if let Ok(proj) = std::env::var("ANTIGRAVITY_PROJECT_ID") {
        if !proj.trim().is_empty() {
            body["projectId"] = Value::String(proj);
        }
    }

    let body_bytes = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
    let path = "/product.v1.ConversationService/CreateConversation";
    let req = format!(
        "POST {path} HTTP/1.1\r\n\
         Host: {addr}\r\n\
         Content-Type: application/json\r\n\
         Connect-Protocol-Version: 1\r\n\
         x-antigravity-csrf-token: {csrf}\r\n\
         Content-Length: {len}\r\n\
         Connection: close\r\n\r\n",
        len = body_bytes.len()
    );

    let mut stream = TcpStream::connect(addr)
        .await
        .map_err(|e| format!("Failed to connect to Antigravity at {}: {}", addr, e))?;
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    stream
        .write_all(&body_bytes)
        .await
        .map_err(|e| e.to_string())?;

    let mut resp = Vec::new();
    stream
        .read_to_end(&mut resp)
        .await
        .map_err(|e| e.to_string())?;
    let resp_str = String::from_utf8_lossy(&resp);
    let (headers, resp_body) = resp_str
        .split_once("\r\n\r\n")
        .unwrap_or(("", resp_str.as_ref()));

    let status_line = headers.lines().next().unwrap_or_default();
    let parsed: Value = serde_json::from_str(resp_body.trim())
        .unwrap_or_else(|_| json!({ "raw_body": resp_body.trim() }));

    append_audit("dispatch_antigravity", &json!({ "status": status_line }));
    Ok(json!({
        "http_status": status_line,
        "response": parsed,
    }))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum LocalDirective {
    Shell {
        command: String,
        cwd: Option<String>,
        #[serde(default)]
        background: bool,
    },
    ShellBatch {
        commands: Vec<String>,
        cwd: Option<String>,
    },
    Antigravity {
        prompt: String,
        title: Option<String>,
        model: Option<String>,
    },
    ReportDone {
        task_id: String,
        #[serde(default = "default_completed")]
        status: TaskStatus,
        summary: String,
        #[serde(default)]
        artifacts: Vec<String>,
        next_step_suggestion: Option<String>,
    },
}

fn default_completed() -> TaskStatus {
    TaskStatus::Completed
}

/// Build a concise follow-up prompt for continuing an existing task in Gemini.app.
pub fn build_followup_prompt(task_id: &str, followup: &str) -> String {
    format!(
        r#"[继续老任务 · task_id={task_id}]
请基于本对话之前的上下文继续推进以下新要求；仍可继续使用 `GB_LOCAL_V1`（`shell` / `shell_batch`）调用本机 Shell，完成后请再次输出 `GB_LOCAL_V1` 的 `report_done`（`task_id: "{task_id}"`）向 Antigravity 回报结果：

{followup}"#,
        task_id = task_id,
        followup = followup.trim()
    )
}
/// Gemini.app can issue local shell commands and report completion back to Antigravity.
pub fn build_delegated_prompt(
    cfg: &BridgeConfig,
    task_id: &str,
    task: &str,
    cwd: Option<&str>,
) -> String {
    let default_cwd = cwd
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
        .or_else(|| cfg.workspaces.first().map(|p| p.display().to_string()))
        .unwrap_or_else(|| dirs_home().display().to_string());

    format!(
        r#"[任务委派 · task_id={task_id} · 来自本地 Antigravity]
请由你主导完成以下任务。你已通过自定义 MCP（Gemini Local Bridge · Pure Rust）连接到本机（当前模式：{mode}，默认工作目录：`{cwd}`，系统：macOS / zsh）。

### 执行规范
1. **直接调用本机 MCP 工具**：优先使用 `list_directory`、`read_file`、`search_files`、`git_read`、`write_file`、`apply_patch` 以及 `run_command` / `command_status` / `stop_command` 完成本机操作。
2. **完成或阻塞时必须调用 `report_done` MCP 工具**：
   直接调用 `report_done(task_id="{task_id}", status="completed", summary="...", artifacts=[...], next_step_suggestion="...")` 把结果回传给正在等待的 Antigravity 进入下一步（无需手动复制粘贴）。

---
### 本次任务目标
{task}"#,
        task_id = task_id,
        mode = cfg.mode,
        cwd = default_cwd,
        task = task.trim()
    )
}

/// Extract a `GB_LOCAL_V1` JSON directive from copied Gemini.app output.
pub fn parse_gb_local_directive(text: &str) -> Option<LocalDirective> {
    let marker = "GB_LOCAL_V1";
    let idx = text.find(marker)?;
    let rest = text[idx + marker.len()..].trim();
    let start = rest.find('{')?;
    let end = rest.rfind('}')?;
    if end < start {
        return None;
    }
    serde_json::from_str::<LocalDirective>(&rest[start..=end]).ok()
}

/// Background watcher: when the user copies a `GB_LOCAL_V1` block from `Gemini.app`,
/// executes it through the local Policy/Approval engine and writes `GB_RESULT_V1` back to clipboard.
pub fn spawn_clipboard_watcher(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut last_hash: u64 = 0;
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(450)).await;
            let enabled = state.config.read().await.clipboard_watch;
            if !enabled {
                continue;
            }
            let Ok(clip) = read_clipboard().await else {
                continue;
            };
            if !clip.contains("GB_LOCAL_V1") {
                continue;
            }
            let h = hash_str(&clip);
            if h == last_hash {
                continue;
            }
            last_hash = h;

            let Some(directive) = parse_gb_local_directive(&clip) else {
                continue;
            };

            let state_clone = state.clone();
            tokio::spawn(async move {
                let result = match directive {
                    LocalDirective::Shell {
                        command,
                        cwd,
                        background,
                    } => {
                        state_clone
                            .execute_guarded_shell("gemini_app_clipboard", command, cwd, background, None)
                            .await
                    }
                    LocalDirective::ShellBatch { commands, cwd } => {
                        let mut results = Vec::new();
                        for cmd in commands {
                            let r = state_clone
                                .execute_guarded_shell(
                                    "gemini_app_clipboard",
                                    cmd,
                                    cwd.clone(),
                                    false,
                                    None,
                                )
                                .await;
                            let failed = r.get("status").and_then(|s| s.as_str()) != Some("executed");
                            results.push(r);
                            if failed {
                                break;
                            }
                        }
                        json!({ "status": "batch_completed", "results": results })
                    }
                    LocalDirective::Antigravity {
                        prompt,
                        title,
                        model,
                    } => {
                        let cfg = state_clone.config.read().await.clone();
                        match dispatch_to_antigravity(&cfg, title, prompt, model).await {
                            Ok(v) => json!({ "status": "dispatched_antigravity", "result": v }),
                            Err(e) => json!({ "status": "error", "error": e }),
                        }
                    }
                    LocalDirective::ReportDone {
                        task_id,
                        status,
                        summary,
                        artifacts,
                        next_step_suggestion,
                    } => {
                        match complete_task(
                            &task_id,
                            status,
                            summary,
                            artifacts,
                            next_step_suggestion,
                        ) {
                            Ok(task) => {
                                append_audit("task_reported_done", &task);
                                notify_macos(
                                    "Gemini Local Bridge · 任务已回报 Antigravity",
                                    &format!("[{}] {:?}", task.task_id, task.status),
                                );
                                json!({ "status": "reported_to_antigravity", "task": task })
                            }
                            Err(e) => json!({ "status": "error", "error": e }),
                        }
                    }
                };

                let formatted = format!(
                    "```json\nGB_RESULT_V1\n{}\n```",
                    serde_json::to_string_pretty(&result).unwrap_or_default()
                );
                *state_clone.last_result_block.write().await = Some(formatted.clone());
                let _ = copy_to_clipboard(&formatted).await;
                let auto_paste = state_clone.config.read().await.auto_paste_result_to_gemini;
                if auto_paste {
                    let _ = dispatch_to_gemini_app(&formatted, false, false, None).await;
                } else {
                    notify_macos(
                        "Gemini Local Bridge · 执行完成",
                        "结果已写入剪贴板，可在 Gemini.app 中直接 Cmd+V 粘贴回复。",
                    );
                }
            });
        }
    });
}

pub async fn copy_to_clipboard(text: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut child = Command::new("pbcopy")
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn pbcopy: {}", e))?;
    #[cfg(target_os = "windows")]
    let mut child = Command::new("cmd")
        .args(["/C", "clip"])
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn clip: {}", e))?;
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let mut child = Command::new("sh")
        .args(["-c", "if command -v wl-copy >/dev/null 2>&1; then wl-copy; else xclip -selection clipboard; fi"])
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn clipboard helper: {}", e))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .await
            .map_err(|e| format!("Failed to write clipboard: {}", e))?;
    }
    let _ = child.wait().await;
    Ok(())
}

pub async fn read_clipboard() -> Result<String, String> {
    #[cfg(target_os = "macos")]
    let out = Command::new("pbpaste")
        .output()
        .await
        .map_err(|e| format!("Failed to run pbpaste: {}", e))?;
    #[cfg(target_os = "windows")]
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", "Get-Clipboard -Raw"])
        .output()
        .await
        .map_err(|e| format!("Failed to run Get-Clipboard: {}", e))?;
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let out = Command::new("sh")
        .args(["-c", "if command -v wl-paste >/dev/null 2>&1; then wl-paste; else xclip -o -selection clipboard; fi"])
        .output()
        .await
        .map_err(|e| format!("Failed to read clipboard: {}", e))?;

    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn hash_str(s: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    s.hash(&mut hasher);
    hasher.finish()
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_shell_directive_from_markdown_fence() {
        let sample = r#"
Here is the command to run:
```json
GB_LOCAL_V1
{"action": "shell", "command": "git status --short", "cwd": "/tmp"}
```
"#;
        let parsed = parse_gb_local_directive(sample).expect("should parse GB_LOCAL_V1");
        match parsed {
            LocalDirective::Shell {
                command,
                cwd,
                background,
            } => {
                assert_eq!(command, "git status --short");
                assert_eq!(cwd.as_deref(), Some("/tmp"));
                assert!(!background);
            }
            _ => panic!("expected Shell directive"),
        }
    }

    #[test]
    fn parses_antigravity_dispatch_directive() {
        let sample = r#"GB_LOCAL_V1 {"action":"antigravity","title":"Fix tests","prompt":"Run cargo test and fix errors"}"#;
        let parsed = parse_gb_local_directive(sample).expect("should parse antigravity directive");
        assert!(matches!(parsed, LocalDirective::Antigravity { .. }));
    }

    #[test]
    fn parses_report_done_directive() {
        let sample = r#"```json
GB_LOCAL_V1
{"action":"report_done","task_id":"task_1234567890ab","status":"completed","summary":"All checks passed","artifacts":["/tmp/a.txt"]}
```"#;
        let parsed = parse_gb_local_directive(sample).expect("should parse report_done");
        match parsed {
            LocalDirective::ReportDone {
                task_id,
                status,
                summary,
                artifacts,
                ..
            } => {
                assert_eq!(task_id, "task_1234567890ab");
                assert_eq!(status, TaskStatus::Completed);
                assert_eq!(summary, "All checks passed");
                assert_eq!(artifacts, vec!["/tmp/a.txt"]);
            }
            _ => panic!("expected ReportDone"),
        }
    }
}
