mod approval;
mod bridge;
mod config;
mod files;
mod mcp;
mod policy;
mod shell;
mod tasks;
mod tunnel;
mod web_ui;

use crate::bridge::{
    build_delegated_prompt, build_followup_prompt, dispatch_to_gemini_app,
    spawn_clipboard_watcher, AppState,
};
use crate::config::{config_path, BridgeConfig, BridgeMode};
use crate::tasks::{
    create_task, find_matching_task, list_tasks, reopen_task, wait_for_task_completion,
};
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(
    name = "gemini-local-bridge",
    version,
    about = "Zero-tunnel pure-Rust local bridge between Antigravity, macOS Gemini.app, and local Shell"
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
    /// Start isolated MCP HTTP server + local Control UI + Cloudflare HTTPS Tunnel (recommended for Gemini.app / Gemini Web)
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
    /// Start local Control UI (127.0.0.1) + isolated MCP HTTP server (without auto-starting tunnel)
    Daemon {
        #[arg(long)]
        port: Option<u16>,
        #[arg(long)]
        mcp_port: Option<u16>,
        #[arg(long, value_enum)]
        mode: Option<ModeArg>,
    },
    /// Run as a local stdio MCP server for Antigravity (also launches local Control UI)
    Mcp {
        #[arg(long)]
        port: Option<u16>,
        #[arg(long, value_enum)]
        mode: Option<ModeArg>,
    },
    /// Switch persisted execution mode between approval and auto
    Mode {
        #[arg(value_enum)]
        mode: ModeArg,
    },
    /// Add a workspace directory to the local allowlist
    AddWorkspace { path: String },
    /// Delegate a NEW task to local macOS Gemini.app (opens a new chat via Cmd+N and auto-sends by default)
    Delegate {
        task: String,
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Only paste into Gemini.app without pressing Return
        #[arg(long)]
        no_send: bool,
    },
    /// Continue an EXISTING task in Gemini.app by task_id or keyword (auto-sends by default)
    ContinueTask {
        query: String,
        followup: String,
        #[arg(long)]
        model: Option<String>,
        /// Only paste into Gemini.app without pressing Return
        #[arg(long)]
        no_send: bool,
    },
    /// Wait until Gemini.app reports completion (report_done) for a delegated task_id
    WaitTask {
        task_id: String,
        #[arg(long, default_value_t = 3600)]
        timeout: u64,
    },
    /// List delegated tasks and their completion reports
    Tasks,
    /// Send a raw prompt directly to local macOS Gemini.app
    SendGemini {
        prompt: String,
        #[arg(long)]
        send: bool,
    },
    /// Print the Gem / system prompt template for Gemini.app to emit GB_LOCAL_V1 blocks
    PromptTemplate,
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
            spawn_clipboard_watcher(state.clone());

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
                    eprintln!("Control UI is still running at http://127.0.0.1:{}", actual_ctrl_port);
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
            spawn_clipboard_watcher(state.clone());

            if let Ok(actual_mcp) = mcp::start_mcp_http_server(state.clone(), bind_mcp_port).await {
                *state.active_mcp_port.write().await = actual_mcp;
            }

            match web_ui::start_control_server(state.clone(), bind_port).await {
                Ok(actual_port) => {
                    eprintln!(
                        "Gemini Local Bridge daemon running\n  Control UI : http://127.0.0.1:{}\n  Local MCP  : http://127.0.0.1:{}\n  Mode       : {}\n  Config     : {}",
                        actual_port,
                        *state.active_mcp_port.read().await,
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
            spawn_clipboard_watcher(state.clone());

            if let Ok(actual_port) = web_ui::start_control_server(state.clone(), bind_port).await {
                state.config.write().await.control_port = actual_port;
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
        Commands::Delegate {
            task,
            cwd,
            model,
            no_send,
        } => {
            let cfg = BridgeConfig::load();
            let created = match create_task(task.clone(), cwd.clone()) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("Failed to create task record: {}", e);
                    std::process::exit(1);
                }
            };
            let wrapped = build_delegated_prompt(&cfg, &created.task_id, &task, cwd.as_deref());
            match dispatch_to_gemini_app(&wrapped, true, !no_send, model.as_deref()).await {
                Ok(mut v) => {
                    v["task_id"] = serde_json::Value::String(created.task_id);
                    if let Some(m) = model {
                        v["recommended_model"] = serde_json::Value::String(m);
                    }
                    println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                }
                Err(e) => {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
        }
        Commands::ContinueTask {
            query,
            followup,
            model,
            no_send,
        } => {
            let Some(matched) = find_matching_task(&query) else {
                eprintln!("No previous task matching '{}'", query);
                std::process::exit(1);
            };
            let reopened = match reopen_task(&matched.task_id, followup.clone()) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            };
            let text = build_followup_prompt(&reopened.task_id, &followup);
            match dispatch_to_gemini_app(&text, false, !no_send, model.as_deref()).await {
                Ok(mut v) => {
                    v["task_id"] = serde_json::Value::String(reopened.task_id);
                    v["matched_task"] = serde_json::Value::String(reopened.task);
                    if let Some(m) = model {
                        v["recommended_model"] = serde_json::Value::String(m);
                    }
                    println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                }
                Err(e) => {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
        }
        Commands::WaitTask { task_id, timeout } => {
            match wait_for_task_completion(&task_id, timeout).await {
                Some(t) => println!("{}", serde_json::to_string_pretty(&t).unwrap_or_default()),
                None => {
                    eprintln!("Task '{}' not found", task_id);
                    std::process::exit(1);
                }
            }
        }
        Commands::Tasks => {
            let all = list_tasks();
            println!("{}", serde_json::to_string_pretty(&all).unwrap_or_default());
        }
        Commands::SendGemini { prompt, send } => {
            match dispatch_to_gemini_app(&prompt, false, send, None).await {
                Ok(v) => println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default()),
                Err(e) => {
                    eprintln!("Error: {}", e);
                    std::process::exit(1);
                }
            }
        }
        Commands::PromptTemplate => {
            println!("{}", GEMINI_APP_PROMPT_TEMPLATE);
        }
    }
}

const GEMINI_APP_PROMPT_TEMPLATE: &str = r#"你连接到了本机纯 Rust 桥接器（Gemini Local Bridge，零远程隧道）。
当你需要执行本机 Shell 命令，或将复杂编码任务调度给本地 Antigravity 时，请只输出一个独立的 `GB_LOCAL_V1` 代码块，用户复制后本机 Rust 服务会按「审批模式 / 全自动模式」执行并把 `GB_RESULT_V1` 结果写入剪贴板供你继续：

1. 执行本机 Shell：
```json
GB_LOCAL_V1
{"action": "shell", "command": "git status --short", "cwd": "/Users/yourname/project"}
```

2. 调度本地 Antigravity 创建新任务会话：
```json
GB_LOCAL_V1
{"action": "antigravity", "title": "修复单元测试", "prompt": "检查并修复当前项目的 Rust 单元测试报错"}
```
"#;
