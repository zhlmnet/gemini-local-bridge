use crate::approval::append_audit;
use serde::{Deserialize, Serialize};
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelProvider {
    CloudflareQuick,
    CloudflareNamed,
    TailscaleFunnel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelState {
    Stopped,
    Starting,
    Running,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TunnelStatus {
    pub state: TunnelState,
    pub provider: Option<TunnelProvider>,
    pub public_origin: Option<String>,
    pub mcp_url: Option<String>,
    pub last_error: Option<String>,
}

impl Default for TunnelStatus {
    fn default() -> Self {
        Self {
            state: TunnelState::Stopped,
            provider: None,
            public_origin: None,
            mcp_url: None,
            last_error: None,
        }
    }
}

struct TunnelInner {
    status: TunnelStatus,
    child: Option<Child>,
}

pub struct TunnelManager {
    inner: Arc<Mutex<TunnelInner>>,
}

impl TunnelManager {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(TunnelInner {
                status: TunnelStatus::default(),
                child: None,
            })),
        }
    }

    pub async fn status(&self) -> TunnelStatus {
        self.inner.lock().await.status.clone()
    }

    pub async fn stop(&self) -> TunnelStatus {
        let mut guard = self.inner.lock().await;
        if let Some(mut child) = guard.child.take() {
            let _ = child.kill().await;
        }
        guard.status = TunnelStatus::default();
        append_audit("tunnel_stopped", &guard.status);
        guard.status.clone()
    }

    pub async fn start_cloudflare_quick(
        &self,
        local_port: u16,
        secret_token: String,
    ) -> Result<TunnelStatus, String> {
        self.stop().await;

        let local_url = format!("http://127.0.0.1:{}", local_port);
        let mut child = Command::new("cloudflared")
            .args(["tunnel", "--no-autoupdate", "--url", &local_url])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| {
                format!(
                    "Failed to launch cloudflared ({}). Install via: brew install cloudflared",
                    e
                )
            })?;

        let stderr = child.stderr.take();
        let stdout = child.stdout.take();

        {
            let mut guard = self.inner.lock().await;
            guard.status = TunnelStatus {
                state: TunnelState::Starting,
                provider: Some(TunnelProvider::CloudflareQuick),
                public_origin: None,
                mcp_url: None,
                last_error: None,
            };
            guard.child = Some(child);
        }

        let inner_ref = self.inner.clone();
        let secret_clone = secret_token.clone();

        // cloudflared prints the trycloudflare.com URL on stderr
        if let Some(err_stream) = stderr {
            let inner_for_err = inner_ref.clone();
            let sec = secret_clone.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(err_stream).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(origin) = extract_trycloudflare_url(&line) {
                        let mcp_url = format!("{}/mcp/{}", origin, sec);
                        let mut guard = inner_for_err.lock().await;
                        guard.status.state = TunnelState::Running;
                        guard.status.public_origin = Some(origin);
                        guard.status.mcp_url = Some(mcp_url);
                        guard.status.last_error = None;
                        append_audit("tunnel_ready", &guard.status);
                    } else if line.contains("429") && line.to_lowercase().contains("too many") {
                        let mut guard = inner_for_err.lock().await;
                        guard.status.last_error = Some(line);
                    }
                }
            });
        }

        if let Some(out_stream) = stdout {
            let inner_for_out = inner_ref.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(out_stream).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(origin) = extract_trycloudflare_url(&line) {
                        let mcp_url = format!("{}/mcp/{}", origin, secret_clone);
                        let mut guard = inner_for_out.lock().await;
                        guard.status.state = TunnelState::Running;
                        guard.status.public_origin = Some(origin);
                        guard.status.mcp_url = Some(mcp_url);
                        guard.status.last_error = None;
                    }
                }
            });
        }

        // Wait up to 15 seconds for the public trycloudflare.com URL to appear
        for _ in 0..60 {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            let st = self.status().await;
            if st.state == TunnelState::Running && st.mcp_url.is_some() {
                return Ok(st);
            }
        }

        Ok(self.status().await)
    }

    pub async fn start_cloudflare_named(
        &self,
        tunnel_token: String,
        origin: String,
        secret_token: String,
    ) -> Result<TunnelStatus, String> {
        self.stop().await;

        let clean_origin = origin.trim_end_matches('/').to_string();
        let child = Command::new("cloudflared")
            .args(["tunnel", "--no-autoupdate", "run", "--token", &tunnel_token])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("Failed to launch cloudflared named tunnel: {}", e))?;

        let mcp_url = format!("{}/mcp/{}", clean_origin, secret_token);
        let mut guard = self.inner.lock().await;
        guard.child = Some(child);
        guard.status = TunnelStatus {
            state: TunnelState::Running,
            provider: Some(TunnelProvider::CloudflareNamed),
            public_origin: Some(clean_origin),
            mcp_url: Some(mcp_url),
            last_error: None,
        };
        append_audit("tunnel_ready", &guard.status);
        Ok(guard.status.clone())
    }
}

pub fn extract_trycloudflare_url(line: &str) -> Option<String> {
    let idx = line.find("https://")?;
    let rest = &line[idx..];
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '|' || c == '"' || c == '\'')
        .unwrap_or(rest.len());
    let candidate = rest[..end].trim_end_matches('/');
    if candidate.contains(".trycloudflare.com") {
        Some(candidate.to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_trycloudflare_origin_from_log_line() {
        let line = "2026-12-23T08:50:00Z INF |  https://bright-fox-1234.trycloudflare.com  |";
        assert_eq!(
            extract_trycloudflare_url(line).as_deref(),
            Some("https://bright-fox-1234.trycloudflare.com")
        );
    }
}
