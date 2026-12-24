use crate::approval::{
    append_audit, ApprovalDecision, ApprovalItem, ApprovalStatus, ApprovalStore,
};
use crate::config::{dirs_home, BridgeConfig, BridgeMode};
use crate::policy::{evaluate_shell_command, PolicyDecision, RiskLevel};
use crate::shell::ShellManager;
use crate::tunnel::TunnelManager;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Shared local-only state across the MCP server and the loopback Control UI.
/// Strictly enforces local human-in-the-loop permissions; contains no UI automation or agent-to-agent dispatch.
pub struct AppState {
    pub config: RwLock<BridgeConfig>,
    pub approvals: ApprovalStore,
    pub shell: ShellManager,
    pub tunnel: TunnelManager,
    pub active_mcp_port: RwLock<u16>,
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
                        "message": "Waiting for explicit local user approval in the local Control UI."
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
                "Approval mode requires explicit local user confirmation for file modifications",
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
                "message": "Waiting for explicit local user approval in the local Control UI."
            })),
            ApprovalStatus::Denied | ApprovalStatus::Cancelled => Err(json!({
                "status": "denied",
                "approval_id": decided.id,
            })),
        }
    }
}
