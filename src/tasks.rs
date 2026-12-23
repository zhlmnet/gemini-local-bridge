use crate::config::state_dir;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Dispatched,
    Completed,
    Failed,
    Blocked,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    pub antigravity_est_tokens: u64,
    pub gemini_app_est_tokens: u64,
    pub gemini_mcp_calls: u64,
}

impl TokenUsage {
    #[allow(dead_code)]
    pub fn total(&self) -> u64 {
        self.antigravity_est_tokens + self.gemini_app_est_tokens
    }

    #[allow(dead_code)]
    pub fn antigravity_pct(&self) -> f64 {
        let t = self.total();
        if t == 0 {
            0.0
        } else {
            (self.antigravity_est_tokens as f64 / t as f64) * 100.0
        }
    }

    #[allow(dead_code)]
    pub fn gemini_app_pct(&self) -> f64 {
        let t = self.total();
        if t == 0 {
            0.0
        } else {
            (self.gemini_app_est_tokens as f64 / t as f64) * 100.0
        }
    }
}

/// Bilingual token estimator (~1.5 CJK chars/token, ~4 ASCII chars/token).
pub fn estimate_tokens(text: &str) -> u64 {
    let mut cjk = 0u64;
    let mut ascii = 0u64;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            cjk += 1;
        }
    }
    ((ascii + 3) / 4) + ((cjk * 2 + 2) / 3)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DelegatedTask {
    pub task_id: String,
    pub task: String,
    #[serde(default)]
    pub followups: Vec<String>,
    pub cwd: Option<String>,
    pub status: TaskStatus,
    pub summary: Option<String>,
    #[serde(default)]
    pub artifacts: Vec<String>,
    pub next_step_suggestion: Option<String>,
    #[serde(default)]
    pub token_usage: TokenUsage,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub fn tasks_dir() -> PathBuf {
    state_dir().join("tasks")
}

fn task_file(task_id: &str) -> PathBuf {
    let safe: String = task_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .collect();
    tasks_dir().join(format!("{}.json", safe))
}

pub fn create_task(task: String, cwd: Option<String>) -> std::io::Result<DelegatedTask> {
    let now = Utc::now();
    let init_tokens = estimate_tokens(&task) + 120;
    let item = DelegatedTask {
        task_id: format!("task_{}", &Uuid::new_v4().simple().to_string()[..12]),
        task,
        followups: Vec::new(),
        cwd,
        status: TaskStatus::Dispatched,
        summary: None,
        artifacts: Vec::new(),
        next_step_suggestion: None,
        token_usage: TokenUsage {
            antigravity_est_tokens: init_tokens,
            gemini_app_est_tokens: init_tokens + 180,
            gemini_mcp_calls: 0,
        },
        created_at: now,
        updated_at: now,
    };
    save_task(&item)?;
    Ok(item)
}

pub fn save_task(item: &DelegatedTask) -> std::io::Result<()> {
    let dir = tasks_dir();
    fs::create_dir_all(&dir)?;
    let target = task_file(&item.task_id);
    let tmp = dir.join(format!("{}.json.tmp", item.task_id));
    let data = serde_json::to_string_pretty(item)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    fs::write(&tmp, data)?;
    fs::rename(&tmp, &target)?;
    Ok(())
}

pub fn load_task(task_id: &str) -> Option<DelegatedTask> {
    let raw = fs::read_to_string(task_file(task_id)).ok()?;
    serde_json::from_str::<DelegatedTask>(&raw).ok()
}

pub fn complete_task(
    task_id: &str,
    status: TaskStatus,
    summary: String,
    artifacts: Vec<String>,
    next_step_suggestion: Option<String>,
) -> Result<DelegatedTask, String> {
    let mut item = load_task(task_id).unwrap_or_else(|| {
        let now = Utc::now();
        DelegatedTask {
            task_id: task_id.to_string(),
            task: "(external/unregistered task)".to_string(),
            followups: Vec::new(),
            cwd: None,
            status: TaskStatus::Dispatched,
            summary: None,
            artifacts: Vec::new(),
            next_step_suggestion: None,
            token_usage: TokenUsage::default(),
            created_at: now,
            updated_at: now,
        }
    });
    let summary_tokens = estimate_tokens(&summary);
    item.token_usage.antigravity_est_tokens += summary_tokens + 150;
    item.token_usage.gemini_app_est_tokens += summary_tokens + 100;
    item.status = status;
    item.summary = Some(summary);
    item.artifacts = artifacts;
    item.next_step_suggestion = next_step_suggestion;
    item.updated_at = Utc::now();
    save_task(&item).map_err(|e| e.to_string())?;
    Ok(item)
}

pub fn list_tasks() -> Vec<DelegatedTask> {
    let dir = tasks_dir();
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) == Some("json") {
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(item) = serde_json::from_str::<DelegatedTask>(&raw) {
                    items.push(item);
                }
            }
        }
    }
    items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    items
}

pub fn record_gemini_mcp_tokens(req_text: &str, resp_text: &str) {
    // Attribute to the most recent active (Dispatched) task, if any.
    if let Some(mut task) = list_tasks()
        .into_iter()
        .find(|t| t.status == TaskStatus::Dispatched)
    {
        let added = estimate_tokens(req_text) + estimate_tokens(resp_text);
        task.token_usage.gemini_app_est_tokens += added;
        task.token_usage.gemini_mcp_calls += 1;
        task.updated_at = Utc::now();
        let _ = save_task(&task);
    }
}

pub fn find_matching_task(query: &str) -> Option<DelegatedTask> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    if let Some(exact) = load_task(query.trim()) {
        return Some(exact);
    }
    list_tasks().into_iter().find(|t| {
        t.task_id.to_lowercase().contains(&q)
            || t.task.to_lowercase().contains(&q)
            || t.summary
                .as_deref()
                .map(|s| s.to_lowercase().contains(&q))
                .unwrap_or(false)
    })
}

pub fn reopen_task(task_id: &str, followup: String) -> Result<DelegatedTask, String> {
    let mut item = load_task(task_id)
        .ok_or_else(|| format!("Previous task '{}' not found", task_id))?;
    let extra = estimate_tokens(&followup) + 80;
    item.token_usage.antigravity_est_tokens += extra;
    item.token_usage.gemini_app_est_tokens += extra;
    item.followups.push(followup);
    item.status = TaskStatus::Dispatched;
    item.updated_at = Utc::now();
    save_task(&item).map_err(|e| e.to_string())?;
    Ok(item)
}

pub async fn wait_for_task_completion(task_id: &str, timeout_secs: u64) -> Option<DelegatedTask> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        if let Some(item) = load_task(task_id) {
            if item.status != TaskStatus::Dispatched {
                return Some(item);
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return load_task(task_id);
        }
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_tokens_and_ratios() {
        let u = TokenUsage {
            antigravity_est_tokens: 200,
            gemini_app_est_tokens: 800,
            gemini_mcp_calls: 3,
        };
        assert_eq!(u.total(), 1000);
        assert!((u.antigravity_pct() - 20.0).abs() < 0.01);
        assert!((u.gemini_app_pct() - 80.0).abs() < 0.01);
        assert!(estimate_tokens("hello world 测试") >= 4);
    }
}
