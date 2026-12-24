use crate::approval::ApprovalDecision;
use crate::bridge::AppState;
use crate::config::BridgeMode;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::Html,
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;

/// Start the strictly loopback-only (`127.0.0.1`) local Control & Approval UI.
/// Never exposed through any public tunnel.
pub async fn start_control_server(state: Arc<AppState>, port: u16) -> Result<u16, String> {
    let app = Router::new()
        .route("/", get(index_html))
        .route("/api/state", get(api_state))
        .route("/api/mode", post(api_set_mode))
        .route("/api/approvals/{id}/decide", post(api_decide))
        .route("/api/jobs/{id}/stop", post(api_stop_job))
        .route("/api/shell/run", post(api_run_shell))
        .route("/api/tunnel/start", post(api_tunnel_start))
        .route("/api/tunnel/stop", post(api_tunnel_stop))
        .with_state(state);

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(_) => tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
            .await
            .map_err(|e| format!("Failed to bind local control UI: {}", e))?,
    };
    let actual_port = listener.local_addr().map_err(|e| e.to_string())?.port();

    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    Ok(actual_port)
}

async fn api_state(State(state): State<Arc<AppState>>) -> Json<Value> {
    let cfg = state.config.read().await.clone();
    let approvals = state.approvals.list().await;
    let jobs = state.shell.list().await;
    let tunnel = state.tunnel.status().await;
    let mcp_port = *state.active_mcp_port.read().await;
    Json(json!({
        "config": cfg,
        "approvals": approvals,
        "jobs": jobs,
        "tunnel": tunnel,
        "mcp_port": mcp_port,
    }))
}

#[derive(Deserialize)]
struct ModeReq {
    mode: BridgeMode,
}

async fn api_set_mode(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ModeReq>,
) -> Json<Value> {
    let updated = state.set_mode(req.mode).await;
    Json(json!({ "ok": true, "mode": updated.mode }))
}

#[derive(Deserialize)]
struct DecideReq {
    decision: ApprovalDecision,
}

async fn api_decide(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<DecideReq>,
) -> (StatusCode, Json<Value>) {
    match state.decide_approval(&id, req.decision).await {
        Ok(item) => (StatusCode::OK, Json(json!({ "ok": true, "approval": item }))),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        ),
    }
}

async fn api_stop_job(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> (StatusCode, Json<Value>) {
    match state.shell.stop(&id).await {
        Ok(job) => (StatusCode::OK, Json(json!({ "ok": true, "job": job }))),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        ),
    }
}

#[derive(Deserialize)]
struct ShellRunReq {
    command: String,
    cwd: Option<String>,
}

async fn api_run_shell(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ShellRunReq>,
) -> Json<Value> {
    let res = state
        .execute_guarded_shell("local_control_ui", req.command, req.cwd, false, Some(20))
        .await;
    Json(res)
}

async fn api_tunnel_start(State(state): State<Arc<AppState>>) -> (StatusCode, Json<Value>) {
    let mcp_port = *state.active_mcp_port.read().await;
    let secret = state.config.read().await.secret_token.clone();
    match state.tunnel.start_cloudflare_quick(mcp_port, secret).await {
        Ok(status) => (StatusCode::OK, Json(json!({ "ok": true, "tunnel": status }))),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        ),
    }
}

async fn api_tunnel_stop(State(state): State<Arc<AppState>>) -> Json<Value> {
    let status = state.tunnel.stop().await;
    Json(json!({ "ok": true, "tunnel": status }))
}

async fn index_html() -> Html<&'static str> {
    Html(DASHBOARD_HTML)
}

const DASHBOARD_HTML: &str = r##"<!doctype html>
<html lang="zh-CN">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width,initial-scale=1" />
  <title>Gemini Local Bridge · 本地审批控制面</title>
  <style>
    :root { color-scheme: dark; --bg:#0d1117; --card:#161b22; --border:#30363d; --fg:#e6edf3; --muted:#8b949e; --accent:#58a6ff; --ok:#3fb950; --warn:#d29922; --danger:#f85149; }
    * { box-sizing: border-box; }
    body { margin: 0; font-family: -apple-system, BlinkMacSystemFont, "SF Pro Text", sans-serif; background: var(--bg); color: var(--fg); padding: 20px; max-width: 980px; margin-inline: auto; }
    header { display: flex; justify-content: space-between; align-items: center; gap: 12px; flex-wrap: wrap; border-bottom: 1px solid var(--border); padding-bottom: 14px; margin-bottom: 20px; }
    h1 { font-size: 18px; margin: 0; }
    .sub { font-size: 12px; color: var(--muted); }
    .pill-group { display: inline-flex; background: var(--card); border: 1px solid var(--border); border-radius: 999px; padding: 3px; gap: 4px; }
    button { cursor: pointer; border: 1px solid var(--border); background: var(--card); color: var(--fg); border-radius: 8px; padding: 6px 12px; font-size: 13px; }
    button:hover { border-color: var(--accent); }
    .pill-group button { border: none; border-radius: 999px; background: transparent; padding: 6px 14px; }
    .pill-group button.active-approval { background: var(--warn); color: #000; font-weight: 600; }
    .pill-group button.active-auto { background: var(--ok); color: #000; font-weight: 600; }
    .card { background: var(--card); border: 1px solid var(--border); border-radius: 12px; padding: 14px; margin-bottom: 16px; }
    .card h2 { font-size: 14px; margin: 0 0 10px 0; display: flex; justify-content: space-between; align-items: center; }
    pre { background: #090c10; border: 1px solid var(--border); border-radius: 8px; padding: 10px; overflow-x: auto; font-size: 12px; margin: 8px 0; white-space: pre-wrap; word-break: break-all; }
    .item { border: 1px solid var(--border); border-radius: 10px; padding: 10px; margin-bottom: 10px; }
    .item.high { border-color: var(--danger); box-shadow: 0 0 0 1px rgba(248,81,73,.35); }
    .row { display: flex; gap: 8px; flex-wrap: wrap; align-items: center; }
    .badge { font-size: 11px; padding: 2px 7px; border-radius: 999px; background: #21262d; color: var(--muted); }
    .badge.high { background: rgba(248,81,73,.2); color: var(--danger); }
    .badge.ok { background: rgba(63,185,80,.2); color: var(--ok); }
    .btn-ok { background: var(--ok); color: #000; border-color: var(--ok); font-weight: 600; }
    .btn-danger { background: var(--danger); color: #fff; border-color: var(--danger); }
    input { width: 100%; background: #090c10; color: var(--fg); border: 1px solid var(--border); border-radius: 8px; padding: 8px 10px; font-size: 13px; margin-bottom: 8px; font-family: inherit; }
  </style>
</head>
<body>
  <header>
    <div>
      <h1>Gemini Local Bridge (Pure Rust · 标准 MCP + 本地审批控制面)</h1>
      <div class="sub">控制面仅监听 127.0.0.1 · 独立端口暴露标准远程 MCP · 人工审阅与高危命令拦截</div>
    </div>
    <div class="row">
      <div class="pill-group">
        <button id="btn-approval" onclick="setMode('approval')">审批模式（推荐）</button>
        <button id="btn-auto" onclick="setMode('auto')">自动放行模式</button>
      </div>
    </div>
  </header>

  <div class="card">
    <h2>
      <span>HTTPS MCP 隧道（用于 Gemini Connected Apps 自定义 MCP）</span>
      <span id="tunnel-badge" class="badge">stopped</span>
    </h2>
    <div class="row" style="margin-bottom:8px">
      <button class="btn-ok" onclick="startTunnel()">启动 Cloudflare Quick Tunnel</button>
      <button class="btn-danger" onclick="stopTunnel()">停止隧道</button>
      <button id="btn-copy-mcp" onclick="copyMcpUrl()" style="display:none">复制 /mcp 地址</button>
      <a href="https://gemini.google.com/apps" target="_blank" style="color:var(--accent);font-size:13px;margin-left:auto">打开 Gemini Connected Apps ↗</a>
    </div>
    <pre id="tunnel-url">尚未启动隧道。点击上方按钮或在终端运行 `gemini-local-bridge tunnel` 获取 HTTPS MCP 地址。</pre>
  </div>

  <div class="card">
    <h2>待审批队列 <span id="pending-count" class="badge">0</span></h2>
    <div id="approvals">暂无待审批请求</div>
  </div>

  <div class="card">
    <h2>已登记工作区与本地 Shell 测试</h2>
    <div id="workspaces" class="sub" style="margin-bottom:8px"></div>
    <input id="shell-cmd" placeholder="本地测试策略引擎，例如: git status --short 或 uname -a" />
    <button class="btn-ok" onclick="runShell()">执行测试</button>
    <pre id="shell-out" style="display:none"></pre>
  </div>

  <div class="card">
    <h2>最近 Shell 作业</h2>
    <div id="jobs">暂无执行记录</div>
  </div>

  <script>
    let currentMcpUrl = '';
    async function refresh() {
      const res = await fetch('/api/state');
      const data = await res.json();
      const mode = data.config.mode;
      document.getElementById('btn-approval').className = mode === 'approval' ? 'active-approval' : '';
      document.getElementById('btn-auto').className = mode === 'auto' ? 'active-auto' : '';
      document.getElementById('workspaces').textContent = '已登记工作区: ' + (data.config.workspaces || []).join(' , ');

      const t = data.tunnel || {};
      const tBadge = document.getElementById('tunnel-badge');
      tBadge.textContent = t.state || 'stopped';
      tBadge.className = 'badge ' + (t.state === 'running' ? 'ok' : (t.state === 'error' ? 'high' : ''));
      const tUrlEl = document.getElementById('tunnel-url');
      const copyBtn = document.getElementById('btn-copy-mcp');
      if (t.mcp_url) {
        currentMcpUrl = t.mcp_url;
        tUrlEl.textContent = t.mcp_url;
        copyBtn.style.display = 'inline-block';
      } else if (t.state === 'starting') {
        tUrlEl.textContent = '正在启动 Cloudflare Quick Tunnel，请稍候...';
        copyBtn.style.display = 'none';
      } else if (t.last_error) {
        tUrlEl.textContent = '隧道错误: ' + t.last_error;
        copyBtn.style.display = 'none';
      } else {
        currentMcpUrl = '';
        tUrlEl.textContent = '尚未启动隧道（本地 MCP 端口: 127.0.0.1:' + (data.mcp_port || '-') + '）。';
        copyBtn.style.display = 'none';
      }

      const pending = (data.approvals || []).filter(a => a.status === 'pending');
      document.getElementById('pending-count').textContent = pending.length;
      const aprEl = document.getElementById('approvals');
      if (!pending.length) {
        aprEl.innerHTML = '<div class="sub">当前没有待审批请求。</div>';
      } else {
        aprEl.innerHTML = pending.map(a => `
          <div class="item ${a.risk === 'high' ? 'high' : ''}">
            <div class="row" style="justify-content:space-between">
              <div class="row">
                <span class="badge">${esc(a.source)}</span>
                <span class="badge ${a.risk === 'high' ? 'high' : ''}">${a.risk === 'high' ? '高危命令' : '普通操作'}</span>
                <span class="sub">${esc(a.cwd)}</span>
              </div>
              <span class="sub">${esc(a.id)}</span>
            </div>
            <pre>${esc(a.command)}</pre>
            <div class="row">
              <button class="btn-ok" onclick="decide('${a.id}','allow_once')">允许一次</button>
              ${a.allow_prefix ? `<button onclick="decide('${a.id}','allow_prefix')">允许同类 (${esc(a.allow_prefix)})</button>` : ''}
              <button class="btn-danger" onclick="decide('${a.id}','deny')">拒绝</button>
            </div>
          </div>
        `).join('');
      }

      const jobsEl = document.getElementById('jobs');
      const jobs = (data.jobs || []).slice(0, 12);
      if (!jobs.length) {
        jobsEl.innerHTML = '<div class="sub">暂无 Shell 执行记录。</div>';
      } else {
        jobsEl.innerHTML = jobs.map(j => `
          <div class="item">
            <div class="row" style="justify-content:space-between">
              <div class="row">
                <span class="badge ${j.status === 'completed' ? 'ok' : ''}">${esc(j.status)}</span>
                <span class="badge">${esc(j.source)}</span>
                <span class="sub">${j.elapsed_ms}ms · exit=${j.exit_code ?? '-'}</span>
              </div>
              ${j.status === 'running' ? `<button class="btn-danger" onclick="stopJob('${j.job_id}')">停止进程树</button>` : `<span class="sub">${esc(j.job_id)}</span>`}
            </div>
            <pre>$ ${esc(j.command)}\n${esc(j.stdout_tail || j.stderr_tail || '(无输出)')}</pre>
          </div>
        `).join('');
      }
    }
    function esc(s) { return String(s ?? '').replace(/[&<>]/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;'}[c])); }
    async function setMode(mode) { await fetch('/api/mode', { method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({mode}) }); refresh(); }
    async function startTunnel() {
      document.getElementById('tunnel-url').textContent = '正在启动 Cloudflare Quick Tunnel，请稍候...';
      const r = await fetch('/api/tunnel/start', { method:'POST' });
      const d = await r.json();
      if (!d.ok) document.getElementById('tunnel-url').textContent = '启动失败: ' + (d.error || 'unknown');
      refresh();
    }
    async function stopTunnel() { await fetch('/api/tunnel/stop', { method:'POST' }); refresh(); }
    async function copyMcpUrl() {
      if (!currentMcpUrl) return;
      await navigator.clipboard.writeText(currentMcpUrl);
      const b = document.getElementById('btn-copy-mcp');
      b.textContent = '已复制 ✓';
      setTimeout(() => { b.textContent = '复制 /mcp 地址'; }, 1500);
    }
    async function decide(id, decision) { await fetch(`/api/approvals/${id}/decide`, { method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({decision}) }); refresh(); }
    async function stopJob(id) { await fetch(`/api/jobs/${id}/stop`, { method:'POST' }); refresh(); }
    async function runShell() {
      const cmd = document.getElementById('shell-cmd').value.trim();
      if (!cmd) return;
      const out = document.getElementById('shell-out');
      out.style.display = 'block';
      out.textContent = '执行中（审批模式下请在上方点击允许）...';
      const r = await fetch('/api/shell/run', { method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({command: cmd}) });
      out.textContent = JSON.stringify(await r.json(), null, 2);
      refresh();
    }
    refresh();
    setInterval(refresh, 1500);
  </script>
</body>
</html>
"##;
