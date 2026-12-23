use crate::config::{audit_log_path, state_dir};
use crate::policy::RiskLevel;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::Arc;
use tokio::sync::{Mutex, Notify};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    Pending,
    ApprovedOnce,
    ApprovedPrefix,
    Denied,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalItem {
    pub id: String,
    pub source: String,
    pub action: String,
    pub command: String,
    pub cwd: String,
    pub risk: RiskLevel,
    pub allow_prefix: Option<String>,
    pub reason: String,
    pub status: ApprovalStatus,
    pub created_at: DateTime<Utc>,
    pub decided_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    AllowOnce,
    AllowPrefix,
    Deny,
    Cancel,
}

pub struct ApprovalStore {
    items: Mutex<HashMap<String, ApprovalItem>>,
    waiters: Mutex<HashMap<String, Arc<Notify>>>,
}

impl ApprovalStore {
    pub fn new() -> Self {
        Self {
            items: Mutex::new(HashMap::new()),
            waiters: Mutex::new(HashMap::new()),
        }
    }

    pub async fn create(
        &self,
        source: impl Into<String>,
        action: impl Into<String>,
        command: impl Into<String>,
        cwd: impl Into<String>,
        risk: RiskLevel,
        allow_prefix: Option<String>,
        reason: impl Into<String>,
    ) -> ApprovalItem {
        let id = format!("apr_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let item = ApprovalItem {
            id: id.clone(),
            source: source.into(),
            action: action.into(),
            command: command.into(),
            cwd: cwd.into(),
            risk,
            allow_prefix,
            reason: reason.into(),
            status: ApprovalStatus::Pending,
            created_at: Utc::now(),
            decided_at: None,
        };
        self.items.lock().await.insert(id.clone(), item.clone());
        self.waiters
            .lock()
            .await
            .insert(id.clone(), Arc::new(Notify::new()));
        notify_macos(
            "Gemini Local Bridge · 等待审批",
            &format!("[{}] {}", item.source, truncate(&item.command, 80)),
        );
        append_audit("approval_created", &item);
        item
    }

    pub async fn wait_for_decision(&self, id: &str, wait_secs: u64) -> Option<ApprovalItem> {
        let notify = {
            let items = self.items.lock().await;
            if let Some(item) = items.get(id) {
                if item.status != ApprovalStatus::Pending {
                    return Some(item.clone());
                }
            } else {
                return None;
            }
            self.waiters.lock().await.get(id).cloned()
        };

        if let Some(n) = notify {
            if wait_secs > 0 {
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(wait_secs),
                    n.notified(),
                )
                .await;
            }
        }
        self.items.lock().await.get(id).cloned()
    }

    pub async fn decide(
        &self,
        id: &str,
        decision: ApprovalDecision,
    ) -> Result<ApprovalItem, String> {
        let updated = {
            let mut items = self.items.lock().await;
            let item = items
                .get_mut(id)
                .ok_or_else(|| format!("Approval '{}' not found", id))?;
            if item.status != ApprovalStatus::Pending {
                return Err(format!("Approval '{}' is already {:?}", id, item.status));
            }
            item.status = match decision {
                ApprovalDecision::AllowOnce => ApprovalStatus::ApprovedOnce,
                ApprovalDecision::AllowPrefix => {
                    if item.allow_prefix.is_none() {
                        return Err("This approval does not support allow_prefix".into());
                    }
                    ApprovalStatus::ApprovedPrefix
                }
                ApprovalDecision::Deny => ApprovalStatus::Denied,
                ApprovalDecision::Cancel => ApprovalStatus::Cancelled,
            };
            item.decided_at = Some(Utc::now());
            item.clone()
        };

        if let Some(n) = self.waiters.lock().await.get(id) {
            n.notify_waiters();
        }
        append_audit("approval_decided", &updated);
        Ok(updated)
    }

    pub async fn list(&self) -> Vec<ApprovalItem> {
        let mut all: Vec<ApprovalItem> = self.items.lock().await.values().cloned().collect();
        all.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        all
    }
}

pub fn notify_macos(title: &str, message: &str) {
    #[cfg(target_os = "macos")]
    {
        let script = r#"on run argv
            display notification (item 2 of argv) with title (item 1 of argv)
        end run"#;
        let _ = std::process::Command::new("osascript")
            .arg("-e")
            .arg(script)
            .arg(title)
            .arg(message)
            .spawn();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (title, message);
    }
}

pub fn append_audit<T: Serialize>(event: &str, payload: &T) {
    let dir = state_dir();
    let _ = fs::create_dir_all(&dir);
    let entry = serde_json::json!({
        "ts": Utc::now().to_rfc3339(),
        "event": event,
        "payload": payload,
    });
    if let Ok(line) = serde_json::to_string(&entry) {
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(audit_log_path())
        {
            let _ = writeln!(file, "{}", line);
        }
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push_str("...");
        out
    }
}
