use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgeMode {
    /// Approval mode: non-allowlisted commands require explicit local approval.
    Approval,
    /// Full-auto mode: normal commands run automatically; high-risk commands still require approval.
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
    pub clipboard_watch: bool,
    pub auto_paste_result_to_gemini: bool,
    pub workspaces: Vec<PathBuf>,
    pub allowed_prefixes: Vec<String>,
    /// Optional Antigravity ConversationService address (e.g. "127.0.0.1:xxxxx")
    pub antigravity_ls_address: Option<String>,
    /// Optional Antigravity CSRF token
    pub antigravity_csrf_token: Option<String>,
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
            clipboard_watch: true,
            auto_paste_result_to_gemini: false,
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
            antigravity_ls_address: std::env::var("ANTIGRAVITY_LS_ADDRESS").ok(),
            antigravity_csrf_token: std::env::var("ANTIGRAVITY_CSRF_TOKEN").ok(),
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

pub fn audit_log_path() -> PathBuf {
    state_dir().join("audit.jsonl")
}

impl BridgeConfig {
    pub fn load() -> Self {
        let path = config_path();
        let mut cfg = if let Ok(raw) = fs::read_to_string(&path) {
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
        };
        // Always refresh Antigravity env vars if present in current process environment
        if let Ok(addr) = std::env::var("ANTIGRAVITY_LS_ADDRESS") {
            if !addr.trim().is_empty() {
                cfg.antigravity_ls_address = Some(addr);
            }
        }
        if let Ok(tok) = std::env::var("ANTIGRAVITY_CSRF_TOKEN") {
            if !tok.trim().is_empty() {
                cfg.antigravity_csrf_token = Some(tok);
            }
        }
        cfg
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
            return true;
        }
        let canon = fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
        self.workspaces.iter().any(|ws| {
            let ws_canon = fs::canonicalize(ws).unwrap_or_else(|_| ws.clone());
            canon.starts_with(&ws_canon)
        })
    }
}
