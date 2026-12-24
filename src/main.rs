mod approval;
mod bridge;
mod config;
mod files;
mod mcp;
mod policy;
mod shell;
mod tunnel;
mod web_ui;

use crate::bridge::AppState;
use crate::config::{config_path, write_runtime_ports, BridgeConfig, BridgeMode};
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(
    name = "gemini-local-bridge",
    version,
    about = "Pure-Rust standard MCP server & local approval control plane for local project files, Git, and guarded Shell execution"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Clone, Copy, ValueEnum)]
enum ModeArg {
    Approval,
    Auto,
}

impl From<ModeArg> for BridgeMode {
    fn from(value: ModeArg) -> Self {
        match value {
            ModeArg::Approval => BridgeMode::Approval,
            ModeArg::Auto => BridgeMode::Auto,
        }
    }
}

#[derive(Subcommand)]
enum Commands {
    /// Start isolated Streamable HTTP MCP server + local Control UI + Cloudflare HTTPS Tunnel
    Tunnel {
        #[arg(long)]
        port: Option<u16>,
        #[arg(long)]
        mcp_port: Option<u16>,
        #[arg(long, value_enum)]
        mode: Option<ModeArg>,
        /// Optional Cloudflare Named Tunnel token (omit for free Quick Tunnel)
        #[arg(long)]
        tunnel_token: Option<String>,
        /// Required when --tunnel-token is set (e.g. https://bridge.example.com)
        #[arg(long)]
        origin: Option<String>,
    },
    /// Start local Control UI (127.0.0.1) + isolated MCP HTTP server without starting a tunnel
    Daemon {
        #[arg(long)]
        port: Option<u16>,
        #[arg(long)]
        mcp_port: Option<u16>,
        #[arg(long, value_enum)]
        mode: Option<ModeArg>,
    },
    /// Run as a local stdio MCP server (also hosts local Control UI on 127.0.0.1)
    Mcp {
        #[arg(long)]
        port: Option<u16>,
        #[arg(long, value_enum)]
        mode: Option<ModeArg>,
    },
    /// Switch persisted local execution mode between approval (recommended) and auto
    Mode {
        #[arg(value_enum)]
        mode: ModeArg,
    },
    /// Add a workspace directory to the local allowlist
    AddWorkspace { path: String },
    /// Print current local configuration summary (redacting secret_token)
    Status,
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();

    match cli.command {
        Commands::Tunnel {
            port,
            mcp_port,
            mode,
            tunnel_token,
            origin,
        } => {
            let mut cfg = BridgeConfig::load();
            if let Some(m) = mode {
                cfg.mode = m.into();
                let _ = cfg.save();
            }
            let ctrl_port = port.unwrap_or(cfg.control_port);
            let bind_mcp_port = mcp_port.unwrap_or(cfg.mcp_port);
            let state = AppState::new(cfg.clone());

            let actual_mcp_port = match mcp::start_mcp_http_server(state.clone(), bind_mcp_port).await
            {
                Ok(p) => {
                    *state.active_mcp_port.write().await = p;
                    p
                }
                Err(e) => {
                    eprintln!("Failed to start MCP HTTP server: {}", e);
                    std::process::exit(1);
                }
            };

            let actual_ctrl_port = match web_ui::start_control_server(state.clone(), ctrl_port).await
            {
                Ok(p) => {
                    state.config.write().await.control_port = p;
                    let _ = write_runtime_ports(p, actual_mcp_port);
                    p
                }
                Err(e) => {
                    eprintln!("Failed to start Control UI: {}", e);
                    std::process::exit(1);
                }
            };

            let secret = cfg.secret_token.clone();
            let tunnel_res = match (tunnel_token, origin) {
                (Some(tok), Some(orig)) => {
                    state
                        .tunnel
                        .start_cloudflare_named(tok, orig, secret)
                        .await
                }
                _ => {
                    state
                        .tunnel
                        .start_cloudflare_quick(actual_mcp_port, secret)
                        .await
                }
            };

            match tunnel_res {
                Ok(st) => {
                    eprintln!(
                        "Gemini Local Bridge (Pure Rust) running!\n  MCP HTTPS URL : {}\n  Control UI    : http://127.0.0.1:{}\n  Local MCP     : http://127.0.0.1:{}\n  Mode          : {}\n  Config        : {}",
                        st.mcp_url.as_deref().unwrap_or("(starting...)"),
                        actual_ctrl_port,
                        actual_mcp_port,
                        cfg.mode,
                        config_path().display()
                    );
                }
                Err(e) => {
                    eprintln!("Tunnel error: {}", e);
                    eprintln!(
                        "Control UI is still running at http://127.0.0.1:{}",
                        actual_ctrl_port
                    );
                }
            }

            let _ = tokio::signal::ctrl_c().await;
            let _ = state.tunnel.stop().await;
        }
        Commands::Daemon {
            port,
            mcp_port,
            mode,
        } => {
            let mut cfg = BridgeConfig::load();
            if let Some(m) = mode {
                cfg.mode = m.into();
                let _ = cfg.save();
            }
            let bind_port = port.unwrap_or(cfg.control_port);
            let bind_mcp_port = mcp_port.unwrap_or(cfg.mcp_port);
            let state = AppState::new(cfg.clone());

            if let Ok(actual_mcp) = mcp::start_mcp_http_server(state.clone(), bind_mcp_port).await {
                *state.active_mcp_port.write().await = actual_mcp;
            }

            match web_ui::start_control_server(state.clone(), bind_port).await {
                Ok(actual_port) => {
                    state.config.write().await.control_port = actual_port;
                    let active_mcp = *state.active_mcp_port.read().await;
                    let _ = write_runtime_ports(actual_port, active_mcp);
                    eprintln!(
                        "Gemini Local Bridge daemon running\n  Control UI : http://127.0.0.1:{}\n  Local MCP  : http://127.0.0.1:{}\n  Mode       : {}\n  Config     : {}",
                        actual_port,
                        active_mcp,
                        cfg.mode,
                        config_path().display()
                    );
                }
                Err(e) => {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
            let _ = tokio::signal::ctrl_c().await;
        }
        Commands::Mcp { port, mode } => {
            let mut cfg = BridgeConfig::load();
            if let Some(m) = mode {
                cfg.mode = m.into();
                let _ = cfg.save();
            }
            let bind_port = port.unwrap_or(cfg.control_port);
            let state = AppState::new(cfg);

            if let Ok(actual_port) = web_ui::start_control_server(state.clone(), bind_port).await {
                state.config.write().await.control_port = actual_port;
                let active_mcp = *state.active_mcp_port.read().await;
                let _ = write_runtime_ports(actual_port, active_mcp);
                eprintln!(
                    "[gemini-local-bridge] stdio MCP ready | Control UI: http://127.0.0.1:{}",
                    actual_port
                );
            }

            if let Err(e) = mcp::run_stdio_mcp(state).await {
                eprintln!("[gemini-local-bridge] MCP error: {}", e);
                std::process::exit(1);
            }
        }
        Commands::Mode { mode } => {
            let mut cfg = BridgeConfig::load();
            cfg.mode = mode.into();
            if let Err(e) = cfg.save() {
                eprintln!("Failed to save config: {}", e);
                std::process::exit(1);
            }
            println!("Mode set to: {}", cfg.mode);
        }
        Commands::AddWorkspace { path } => {
            let mut cfg = BridgeConfig::load();
            let pb = std::fs::canonicalize(&path).unwrap_or_else(|_| path.into());
            if !cfg.workspaces.contains(&pb) {
                cfg.workspaces.push(pb.clone());
                let _ = cfg.save();
            }
            println!("Registered workspace: {}", pb.display());
        }
        Commands::Status => {
            let cfg = BridgeConfig::load();
            let redacted = serde_json::json!({
                "mode": cfg.mode,
                "control_port": cfg.control_port,
                "mcp_port": cfg.mcp_port,
                "workspaces": cfg.workspaces,
                "allowed_prefixes": cfg.allowed_prefixes,
                "config_path": config_path(),
            });
            println!("{}", serde_json::to_string_pretty(&redacted).unwrap_or_default());
        }
    }
}
