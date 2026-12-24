use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgeMode {
    /// Approval mode (default): non-allowlisted commands and file writes require explicit local approval.
    Approval,
    /// Auto mode: normal commands/writes inside registered workspaces run automatically; high-risk commands still require approval.
    Auto,
}

impl Default for BridgeMode {
    fn default() -> Self {
        BridgeMode::Approval
    }
}

impl std::fmt::Display for BridgeMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BridgeMode::Approval => write!(f, "approval"),
            BridgeMode::Auto => write!(f, "auto"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeConfig {
    pub mode: BridgeMode,
    pub control_port: u16,
    #[serde(default = "default_mcp_port")]
    pub mcp_port: u16,
    #[serde(default = "generate_secret_token")]
    pub secret_token: String,
    pub approval_wait_secs: u64,
    pub foreground_timeout_secs: u64,
    pub workspaces: Vec<PathBuf>,
    pub allowed_prefixes: Vec<String>,
}

fn default_mcp_port() -> u16 {
    47645
}

pub fn generate_secret_token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

impl Default for BridgeConfig {
    fn default() -> Self {
        let home = dirs_home();
        Self {
            mode: BridgeMode::Approval,
            control_port: 47650,
            mcp_port: default_mcp_port(),
            secret_token: generate_secret_token(),
            approval_wait_secs: 30,
            foreground_timeout_secs: 20,
            workspaces: vec![home],
            allowed_prefixes: vec![
                "ls".into(),
                "pwd".into(),
                "cat".into(),
                "head".into(),
                "tail".into(),
                "wc".into(),
                "which".into(),
                "echo".into(),
            ],
        }
    }
}

pub fn dirs_home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn state_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("GEMINI_LOCAL_BRIDGE_STATE_DIR") {
        if !custom.trim().is_empty() {
            return PathBuf::from(custom);
        }
    }
    dirs_home().join(".gemini-local-bridge")
}

pub fn config_path() -> PathBuf {
    state_dir().join("config.json")
}

pub fn runtime_path() -> PathBuf {
    state_dir().join("runtime.json")
}

pub fn audit_log_path() -> PathBuf {
    state_dir().join("audit.jsonl")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RuntimePorts {
    control_port: u16,
    mcp_port: u16,
    pid: u32,
    updated_at: String,
}

/// Atomically write active local listener ports to `~/.gemini-local-bridge/runtime.json`
/// so native tray helpers can auto-discover the running loopback control plane.
/// Intentionally omits `secret_token`.
pub fn write_runtime_ports(control_port: u16, mcp_port: u16) -> std::io::Result<()> {
    let dir = state_dir();
    fs::create_dir_all(&dir)?;
    let path = runtime_path();
    let tmp = dir.join("runtime.json.tmp");
    let payload = RuntimePorts {
        control_port,
        mcp_port,
        pid: std::process::id(),
        updated_at: chrono::Utc::now().to_rfc3339(),
    };
    let data = serde_json::to_string_pretty(&payload)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    fs::write(&tmp, data)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

impl BridgeConfig {
    pub fn load() -> Self {
        let path = config_path();
        if let Ok(raw) = fs::read_to_string(&path) {
            let mut parsed = serde_json::from_str::<BridgeConfig>(&raw).unwrap_or_default();
            if !raw.contains("\"secret_token\"") || parsed.secret_token.trim().len() < 32 {
                parsed.secret_token = generate_secret_token();
                let _ = parsed.save();
            }
            parsed
        } else {
            let default_cfg = Self::default();
            let _ = default_cfg.save();
            default_cfg
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let dir = state_dir();
        fs::create_dir_all(&dir)?;
        let path = config_path();
        let tmp = dir.join("config.json.tmp");
        let data = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        fs::write(&tmp, data)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn is_cwd_allowed(&self, cwd: &Path) -> bool {
        if self.workspaces.is_empty() {
            return false;
        }
        let canon = fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
        self.workspaces.iter().any(|ws| {
            let ws_canon = fs::canonicalize(ws).unwrap_or_else(|_| ws.clone());
            canon.starts_with(&ws_canon)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_runtime_ports_omits_secret_and_writes_ports() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "gemini_local_bridge_runtime_test_{}",
            Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&tmp_dir).unwrap();
        let prev = std::env::var_os("GEMINI_LOCAL_BRIDGE_STATE_DIR");
        unsafe {
            std::env::set_var("GEMINI_LOCAL_BRIDGE_STATE_DIR", &tmp_dir);
        }

        let res = write_runtime_ports(47651, 47646);
        let rt_path = runtime_path();
        let raw = fs::read_to_string(&rt_path).unwrap_or_default();

        // Restore env var immediately
        unsafe {
            if let Some(v) = prev {
                std::env::set_var("GEMINI_LOCAL_BRIDGE_STATE_DIR", v);
            } else {
                std::env::remove_var("GEMINI_LOCAL_BRIDGE_STATE_DIR");
            }
        }
        let _ = fs::remove_dir_all(&tmp_dir);

        assert!(res.is_ok());
        let val: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(val["control_port"], 47651);
        assert_eq!(val["mcp_port"], 47646);
        assert!(val.get("secret_token").is_none());
    }
}
