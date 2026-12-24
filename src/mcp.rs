use crate::bridge::AppState;
use crate::files::{
    apply_file_patch, file_access_scope, list_directory, read_file_content, run_git_read,
    search_files, write_file_content,
};
use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::io::{self, AsyncBufReadExt, AsyncWriteExt, BufReader};
use uuid::Uuid;

/// Start the isolated Streamable HTTP MCP server on 127.0.0.1:<port>.
/// Exposes ONLY `/healthz` and `/mcp/{secret}` — NEVER exposes local control, policy-edit,
/// or approval endpoints. Strictly implements the standard Model Context Protocol (MCP).
pub async fn start_mcp_http_server(state: Arc<AppState>, port: u16) -> Result<u16, String> {
    let app = Router::new()
        .route("/healthz", get(healthz))
        .route(
            "/mcp/{secret}",
            post(mcp_http_post)
                .get(mcp_http_get)
                .delete(mcp_http_delete)
                .options(mcp_http_options),
        )
        .with_state(state);

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(_) => tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .map_err(|e| format!("Failed to bind MCP HTTP server: {}", e))?,
    };
    let actual_port = listener.local_addr().map_err(|e| e.to_string())?.port();

    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    Ok(actual_port)
}

async fn healthz() -> Json<Value> {
    Json(json!({
        "ok": true,
        "service": "gemini-local-bridge",
        "version": env!("CARGO_PKG_VERSION")
    }))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn verify_secret(state: &AppState, provided: &str) -> bool {
    let expected = state.config.read().await.secret_token.clone();
    constant_time_eq(provided.as_bytes(), expected.as_bytes())
}

fn cors_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, DELETE, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Content-Type, Accept, Mcp-Session-Id, Authorization"),
    );
    headers.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static("Mcp-Session-Id"),
    );
    headers
}

async fn mcp_http_options() -> Response {
    (StatusCode::NO_CONTENT, cors_headers()).into_response()
}

async fn mcp_http_get(
    State(state): State<Arc<AppState>>,
    Path(secret): Path<String>,
) -> Response {
    if !verify_secret(&state, &secret).await {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    }
    (StatusCode::METHOD_NOT_ALLOWED, cors_headers()).into_response()
}

async fn mcp_http_delete(
    State(state): State<Arc<AppState>>,
    Path(secret): Path<String>,
) -> Response {
    if !verify_secret(&state, &secret).await {
        return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
    }
    (StatusCode::NO_CONTENT, cors_headers()).into_response()
}

async fn mcp_http_post(
    State(state): State<Arc<AppState>>,
    Path(secret): Path<String>,
    req_headers: HeaderMap,
    Json(payload): Json<Value>,
) -> Response {
    if !verify_secret(&state, &secret).await {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "invalid_secret" })),
        )
            .into_response();
    }

    let mut headers = cors_headers();
    let session_id = req_headers
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(String::from)
        .unwrap_or_else(|| format!("sess_{}", &Uuid::new_v4().simple().to_string()[..16]));
    if let Ok(hv) = HeaderValue::from_str(&session_id) {
        headers.insert("mcp-session-id", hv);
    }

    if let Some(arr) = payload.as_array() {
        let mut responses = Vec::new();
        for item in arr {
            if let Some(resp) = handle_rpc_value(&state, item.clone(), "remote_mcp").await {
                responses.push(resp);
            }
        }
        if responses.is_empty() {
            return (StatusCode::ACCEPTED, headers).into_response();
        }
        return (StatusCode::OK, headers, Json(Value::Array(responses))).into_response();
    }

    match handle_rpc_value(&state, payload, "remote_mcp").await {
        Some(resp) => (StatusCode::OK, headers, Json(resp)).into_response(),
        None => (StatusCode::ACCEPTED, headers).into_response(),
    }
}

/// Pure-Rust local stdio MCP server.
pub async fn run_stdio_mcp(state: Arc<AppState>) -> io::Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {}", err) }
                });
                write_json_line(&mut stdout, &resp).await?;
                continue;
            }
        };

        if let Some(resp) = handle_rpc_value(&state, req, "local_stdio_mcp").await {
            write_json_line(&mut stdout, &resp).await?;
        }
    }

    Ok(())
}

pub async fn handle_rpc_value(
    state: &Arc<AppState>,
    req: Value,
    source: &str,
) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    let id = id?;

    let response = match method {
        "initialize" => {
            let client_ver = params
                .get("protocolVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("2025-03-26");
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": client_ver,
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "gemini-local-bridge",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": "Independent user-operated local MCP server providing guarded access to registered local project files, read-only Git inspection, and user-approved local shell commands. Always inspect scope with file_access_scope first, explain planned changes clearly, and wait for user approval when a mutating tool returns status='pending_approval'."
                }
            })
        }
        "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "tools": tool_definitions() }
        }),
        "tools/call" => {
            let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let result = handle_tool_call(state, source, name, &args).await;
            let text = serde_json::to_string_pretty(&result).unwrap_or_default();
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": [{ "type": "text", "text": text }]
                }
            })
        }
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {}", method) }
        }),
    };

    Some(response)
}

async fn write_json_line(stdout: &mut io::Stdout, val: &Value) -> io::Result<()> {
    let mut s = serde_json::to_string(val)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
    s.push('\n');
    stdout.write_all(s.as_bytes()).await?;
    stdout.flush().await
}

fn tool_definitions() -> Value {
    let read_only = json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "openWorldHint": false
    });
    let mutating_local = json!({
        "readOnlyHint": false,
        "destructiveHint": true,
        "openWorldHint": false
    });
    let mutating_shell = json!({
        "readOnlyHint": false,
        "destructiveHint": true,
        "openWorldHint": true
    });

    json!([
        {
            "name": "file_access_scope",
            "description": "Inspect registered local workspaces, default workspace, execution mode (approval/auto), and allowlisted command prefixes.",
            "annotations": read_only,
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "list_directory",
            "description": "List files and directories inside a registered local workspace path (protected credential/state paths are always blocked).",
            "annotations": read_only,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Directory path (defaults to workspace root)" },
                    "include_hidden": { "type": "boolean", "default": true },
                    "max_entries": { "type": "integer", "default": 200 }
                }
            }
        },
        {
            "name": "read_file",
            "description": "Read a UTF-8 text file (optionally by 1-based start_line/end_line) inside registered workspaces.",
            "annotations": read_only,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "start_line": { "type": "integer" },
                    "end_line": { "type": "integer" }
                },
                "required": ["path"]
            }
        },
        {
            "name": "search_files",
            "description": "Search text/regex across files in a registered local workspace using ripgrep/grep.",
            "annotations": read_only,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "path": { "type": "string" },
                    "max_results": { "type": "integer", "default": 50 }
                },
                "required": ["query"]
            }
        },
        {
            "name": "write_file",
            "description": "Create or overwrite a text file inside registered workspaces (requires local user approval in approval mode).",
            "annotations": mutating_local,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["path", "content"]
            }
        },
        {
            "name": "apply_patch",
            "description": "Replace a unique target snippet inside an existing local file (requires local user approval in approval mode).",
            "annotations": mutating_local,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "target": { "type": "string" },
                    "replacement": { "type": "string" }
                },
                "required": ["path", "target", "replacement"]
            }
        },
        {
            "name": "git_read",
            "description": "Run a read-only git command (status, diff, log, branch, show, rev-parse, tag) inside a registered workspace.",
            "annotations": read_only,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "subcommand": { "type": "string", "enum": ["status", "diff", "log", "branch", "show", "rev-parse", "tag"] },
                    "args": { "type": "array", "items": { "type": "string" } },
                    "cwd": { "type": "string" }
                },
                "required": ["subcommand"]
            }
        },
        {
            "name": "run_command",
            "description": "Execute a local shell command through the local policy & approval engine (high-risk commands always require explicit local user approval).",
            "annotations": mutating_shell,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Shell command to run" },
                    "cwd": { "type": "string", "description": "Optional working directory inside registered workspaces" },
                    "background": { "type": "boolean", "description": "Run immediately in background and return job_id" },
                    "timeout_seconds": { "type": "integer", "description": "Foreground wait timeout (default 20, max 60)" }
                },
                "required": ["command"]
            }
        },
        {
            "name": "command_status",
            "description": "Inspect the status, exit code, and stdout/stderr tail of a running or completed shell job.",
            "annotations": read_only,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "job_id": { "type": "string" },
                    "tail_bytes": { "type": "integer", "default": 8000 },
                    "wait_seconds": { "type": "integer", "default": 0 }
                },
                "required": ["job_id"]
            }
        },
        {
            "name": "stop_command",
            "description": "Terminate a running shell job and its entire child process group.",
            "annotations": mutating_local,
            "inputSchema": {
                "type": "object",
                "properties": { "job_id": { "type": "string" } },
                "required": ["job_id"]
            }
        },
        {
            "name": "approval_status",
            "description": "Check or wait for a pending local user approval request.",
            "annotations": read_only,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "approval_id": { "type": "string" },
                    "wait_seconds": { "type": "integer", "default": 0 }
                },
                "required": ["approval_id"]
            }
        },
        {
            "name": "get_bridge_status",
            "description": "Read-only summary of current local bridge mode, registered workspaces, allowed command prefixes, pending approvals, and recent jobs.",
            "annotations": read_only,
            "inputSchema": { "type": "object", "properties": {} }
        }
    ])
}

async fn handle_tool_call(
    state: &Arc<AppState>,
    source: &str,
    name: &str,
    args: &Value,
) -> Value {
    match name {
        "file_access_scope" => {
            let cfg = state.config.read().await.clone();
            file_access_scope(&cfg)
        }
        "list_directory" => {
            let cfg = state.config.read().await.clone();
            let path = args.get("path").and_then(|v| v.as_str());
            let include_hidden = args
                .get("include_hidden")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let max_entries = args
                .get("max_entries")
                .and_then(|v| v.as_u64())
                .unwrap_or(200) as usize;
            match list_directory(&cfg, path, include_hidden, max_entries) {
                Ok(v) => v,
                Err(e) => json!({ "status": "error", "error": e }),
            }
        }
        "read_file" => {
            let cfg = state.config.read().await.clone();
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let start_line = args
                .get("start_line")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize);
            let end_line = args
                .get("end_line")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize);
            match read_file_content(&cfg, path, start_line, end_line) {
                Ok(v) => v,
                Err(e) => json!({ "status": "error", "error": e }),
            }
        }
        "search_files" => {
            let cfg = state.config.read().await.clone();
            let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
            let path = args.get("path").and_then(|v| v.as_str());
            let max_results = args
                .get("max_results")
                .and_then(|v| v.as_u64())
                .unwrap_or(50) as usize;
            match search_files(&cfg, query, path, max_results).await {
                Ok(v) => v,
                Err(e) => json!({ "status": "error", "error": e }),
            }
        }
        "write_file" => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let content = args.get("content").and_then(|v| v.as_str()).unwrap_or("");
            if let Err(blocked) = state
                .authorize_mutation(
                    source,
                    "write_file",
                    format!("write_file {} ({} bytes)", path, content.len()),
                    path.to_string(),
                )
                .await
            {
                return blocked;
            }
            let cfg = state.config.read().await.clone();
            match write_file_content(&cfg, path, content) {
                Ok(v) => v,
                Err(e) => json!({ "status": "error", "error": e }),
            }
        }
        "apply_patch" => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let target = args.get("target").and_then(|v| v.as_str()).unwrap_or("");
            let replacement = args
                .get("replacement")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if let Err(blocked) = state
                .authorize_mutation(
                    source,
                    "apply_patch",
                    format!("apply_patch {}", path),
                    path.to_string(),
                )
                .await
            {
                return blocked;
            }
            let cfg = state.config.read().await.clone();
            match apply_file_patch(&cfg, path, target, replacement) {
                Ok(v) => v,
                Err(e) => json!({ "status": "error", "error": e }),
            }
        }
        "git_read" => {
            let cfg = state.config.read().await.clone();
            let sub = args
                .get("subcommand")
                .and_then(|v| v.as_str())
                .unwrap_or("status");
            let git_args: Vec<String> = args
                .get("args")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let cwd = args.get("cwd").and_then(|v| v.as_str());
            match run_git_read(&cfg, sub, &git_args, cwd).await {
                Ok(v) => v,
                Err(e) => json!({ "status": "error", "error": e }),
            }
        }
        "run_command" => {
            let command = args
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let cwd = args.get("cwd").and_then(|v| v.as_str()).map(String::from);
            let background = args
                .get("background")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let timeout = args.get("timeout_seconds").and_then(|v| v.as_u64());
            state
                .execute_guarded_shell(source, command, cwd, background, timeout)
                .await
        }
        "command_status" => {
            let job_id = args.get("job_id").and_then(|v| v.as_str()).unwrap_or("");
            let tail_bytes = args
                .get("tail_bytes")
                .and_then(|v| v.as_u64())
                .unwrap_or(8000) as usize;
            let wait_secs = args
                .get("wait_seconds")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            match state.shell.status(job_id, tail_bytes, wait_secs).await {
                Some(snap) => json!({ "status": "ok", "job": snap }),
                None => json!({ "status": "not_found", "job_id": job_id }),
            }
        }
        "stop_command" => {
            let job_id = args.get("job_id").and_then(|v| v.as_str()).unwrap_or("");
            match state.shell.stop(job_id).await {
                Ok(snap) => json!({ "status": "stopped", "job": snap }),
                Err(err) => json!({ "status": "error", "error": err }),
            }
        }
        "approval_status" => {
            let id = args
                .get("approval_id")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let wait = args
                .get("wait_seconds")
                .and_then(|v| v.as_u64())
                .unwrap_or(0)
                .min(35);
            match state.approvals.wait_for_decision(id, wait).await {
                Some(item) => json!({ "status": "ok", "approval": item }),
                None => json!({ "status": "not_found", "approval_id": id }),
            }
        }
        "get_bridge_status" => {
            let cfg = state.config.read().await.clone();
            let approvals = state.approvals.list().await;
            let jobs = state.shell.list().await;
            json!({
                "mode": cfg.mode,
                "workspaces": cfg.workspaces,
                "allowed_prefixes": cfg.allowed_prefixes,
                "pending_approvals": approvals
                    .into_iter()
                    .filter(|a| a.status == crate::approval::ApprovalStatus::Pending)
                    .collect::<Vec<_>>(),
                "recent_jobs": jobs.into_iter().take(10).collect::<Vec<_>>(),
            })
        }
        _ => json!({ "status": "error", "error": format!("Unknown tool: {}", name) }),
    }
}
