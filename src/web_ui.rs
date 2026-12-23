use crate::approval::ApprovalDecision;
use crate::bridge::{build_delegated_prompt, dispatch_to_gemini_app, AppState};
use crate::config::BridgeMode;
use crate::tasks::{complete_task, create_task, list_tasks, TaskStatus};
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

pub async fn start_control_server(state: Arc<AppState>, port: u16) -> Result<u16, String> {
    let app = Router::new()
        .route("/", get(index_html))
        .route("/api/state", get(api_state))
        .route("/api/mode", post(api_set_mode))
        .route("/api/clipboard-watch", post(api_clipboard_watch))
        .route("/api/auto-paste", post(api_auto_paste))
        .route("/api/approvals/{id}/decide", post(api_decide))
        .route("/api/jobs/{id}/stop", post(api_stop_job))
        .route("/api/shell/run", post(api_run_shell))
        .route("/api/gemini/send", post(api_send_gemini))
        .route("/api/tasks/{id}/complete", post(api_complete_task))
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
    let last_result = state.last_result_block.read().await.clone();
    let tasks = list_tasks();
    let tunnel = state.tunnel.status().await;
    let mcp_port = *state.active_mcp_port.read().await;
    Json(json!({
        "config": cfg,
        "approvals": approvals,
        "jobs": jobs,
        "last_result": last_result,
        "tasks": tasks,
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
struct ToggleReq {
    enabled: bool,
}

async fn api_clipboard_watch(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ToggleReq>,
) -> Json<Value> {
    let mut cfg = state.config.write().await;
    cfg.clipboard_watch = req.enabled;
    let _ = cfg.save();
    Json(json!({ "ok": true, "clipboard_watch": cfg.clipboard_watch }))
}

async fn api_auto_paste(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ToggleReq>,
) -> Json<Value> {
    let mut cfg = state.config.write().await;
    cfg.auto_paste_result_to_gemini = req.enabled;
    let _ = cfg.save();
    Json(json!({ "ok": true, "auto_paste_result_to_gemini": cfg.auto_paste_result_to_gemini }))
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
        .execute_guarded_shell("control_ui", req.command, req.cwd, false, Some(20))
        .await;
    Json(res)
}

#[derive(Deserialize)]
struct GeminiSendReq {
    prompt: String,
    #[serde(default)]
    auto_send: bool,
    #[serde(default = "default_true")]
    with_shell_protocol: bool,
}

fn default_true() -> bool {
    true
}

async fn api_send_gemini(
    State(state): State<Arc<AppState>>,
    Json(req): Json<GeminiSendReq>,
) -> Json<Value> {
    let mut task_id = None;
    let text = if req.with_shell_protocol {
        let cfg = state.config.read().await.clone();
        match create_task(req.prompt.clone(), None) {
            Ok(t) => {
                task_id = Some(t.task_id.clone());
                build_delegated_prompt(&cfg, &t.task_id, &req.prompt, None)
            }
            Err(e) => return Json(json!({ "ok": false, "error": e.to_string() })),
        }
    } else {
        req.prompt
    };
    match dispatch_to_gemini_app(&text, req.with_shell_protocol, req.auto_send, None).await {
        Ok(mut v) => {
            if let Some(tid) = task_id {
                v["task_id"] = Value::String(tid);
            }
            Json(v)
        }
        Err(e) => Json(json!({ "ok": false, "error": e })),
    }
}

#[derive(Deserialize)]
struct CompleteTaskReq {
    status: TaskStatus,
    summary: String,
}

async fn api_complete_task(
    Path(id): Path<String>,
    Json(req): Json<CompleteTaskReq>,
) -> (StatusCode, Json<Value>) {
    match complete_task(&id, req.status, req.summary, Vec::new(), None) {
        Ok(task) => (StatusCode::OK, Json(json!({ "ok": true, "task": task }))),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e })),
        ),
    }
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
  <title>Gemini Local Bridge · Rust 控制面</title>
  <style>
    :root { color-scheme: dark; --bg:#0d1117; --card:#161b22; --border:#30363d; --fg:#e6edf3; --muted:#8b949e; --accent:#58a6ff; --ok:#3fb950; --warn:#d29922; --danger:#f85149; }
    * { box-sizing: border-box; }
    body { margin: 0; font-family: -apple-system, BlinkMacSystemFont, "SF Pro Text", sans-serif; background: var(--bg); color: var(--fg); padding: 20px; max-width: 1020px; margin-inline: auto; }
    header { display: flex; justify-content: space-between; align-items: center; gap: 12px; flex-wrap: wrap; border-bottom: 1px solid var(--border); padding-bottom: 14px; margin-bottom: 20px; }
    h1 { font-size: 18px; margin: 0; }
    .sub { font-size: 12px; color: var(--muted); }
    .pill-group { display: inline-flex; background: var(--card); border: 1px solid var(--border); border-radius: 999px; padding: 3px; gap: 4px; }
    button { cursor: pointer; border: 1px solid var(--border); background: var(--card); color: var(--fg); border-radius: 8px; padding: 6px 12px; font-size: 13px; }
    button:hover { border-color: var(--accent); }
    .pill-group button { border: none; border-radius: 999px; background: transparent; padding: 6px 14px; }
    .pill-group button.active-approval { background: var(--warn); color: #000; font-weight: 600; }
    .pill-group button.active-auto { background: var(--ok); color: #000; font-weight: 600; }
    .grid { display: grid; grid-template-columns: 1fr 1fr; gap: 16px; }
    @media (max-width: 780px) { .grid { grid-template-columns: 1fr; } }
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
    input, textarea { width: 100%; background: #090c10; color: var(--fg); border: 1px solid var(--border); border-radius: 8px; padding: 8px 10px; font-size: 13px; margin-bottom: 8px; font-family: inherit; }
  </style>
</head>
<body>
  <header>
    <div>
      <h1>Gemini Local Bridge (Pure Rust · 远程 MCP + 本地控制面)</h1>
      <div class="sub">控制面仅限 127.0.0.1 · 隔离端口暴露 256-bit Secret-URL MCP 隧道给 Gemini.app / Gemini Web</div>
    </div>
    <div class="row">
      <div class="pill-group">
        <button id="btn-approval" onclick="setMode('approval')">审批模式</button>
        <button id="btn-auto" onclick="setMode('auto')">全自动模式</button>
      </div>
      <button id="btn-clip" onclick="toggleClip()">剪贴板监听: ...</button>
      <button id="btn-autopaste" onclick="toggleAutoPaste()">自动回填 Gemini: ...</button>
    </div>
  </header>

  <div class="card">
    <h2>
      <span>HTTPS MCP 隧道（直连 Gemini.app / Gemini Web，免手动复制）</span>
      <span id="tunnel-badge" class="badge">stopped</span>
    </h2>
    <div class="row" style="margin-bottom:8px">
      <button class="btn-ok" onclick="startTunnel()">启动 Cloudflare 隧道</button>
      <button class="btn-danger" onclick="stopTunnel()">停止隧道</button>
      <button id="btn-copy-mcp" onclick="copyMcpUrl()" style="display:none">复制 /mcp 地址</button>
      <a href="https://gemini.google.com/apps" target="_blank" style="color:var(--accent);font-size:13px;margin-left:auto">打开 Gemini Connected Apps ↗</a>
    </div>
    <pre id="tunnel-url">尚未启动隧道。点击「启动 Cloudflare 隧道」获取永久/临时 256-bit Secret-URL MCP 地址，粘贴到 Gemini → 设置 → 已关联的应用 → 自定义 MCP 即可自动调用本机工具。</pre>
  </div>

  <div class="card">
    <h2>待审批队列 <span id="pending-count" class="badge">0</span></h2>
    <div id="approvals">暂无待审批请求</div>
  </div>

  <div class="grid">
    <div class="card">
      <h2>委派任务给本地 Gemini.app（附带本机 Shell 桥接协议）</h2>
      <textarea id="gemini-prompt" rows="3" placeholder="输入要交给 macOS Gemini.app 主导执行的任务..."></textarea>
      <div class="row">
        <button class="btn-ok" onclick="sendGemini(false, true)">委派并粘贴到 Gemini.app</button>
        <button onclick="sendGemini(true, true)">委派并自动发送</button>
        <button onclick="sendGemini(false, false)">仅粘贴纯文本</button>
      </div>
    </div>
    <div class="card">
      <h2>本地 Shell 快速测试（走策略引擎）</h2>
      <input id="shell-cmd" placeholder="例如: git status --short 或 uname -a" />
      <button class="btn-ok" onclick="runShell()">执行测试</button>
      <pre id="shell-out" style="display:none"></pre>
    </div>
  </div>

  <div class="card">
    <h2>委派任务追踪（Antigravity ↔ Gemini.app）</h2>
    <div id="tasks">暂无委派任务</div>
  </div>

  <div class="card" id="last-result-card" style="display:none">
    <h2>最新 GB_RESULT_V1 回传结果 <button onclick="pasteLastResult()">粘贴回 Gemini.app</button></h2>
    <pre id="last-result-pre"></pre>
  </div>

  <div class="card">
    <h2>最近 Shell 作业</h2>
    <div id="jobs">暂无执行记录</div>
  </div>

  <script>
    let clipWatch = true;
    let autoPaste = false;
    let lastResultText = '';
    let currentMcpUrl = '';
    async function refresh() {
      const res = await fetch('/api/state');
      const data = await res.json();
      const mode = data.config.mode;
      document.getElementById('btn-approval').className = mode === 'approval' ? 'active-approval' : '';
      document.getElementById('btn-auto').className = mode === 'auto' ? 'active-auto' : '';
      clipWatch = !!data.config.clipboard_watch;
      document.getElementById('btn-clip').textContent = '剪贴板监听: ' + (clipWatch ? '开' : '关');
      autoPaste = !!data.config.auto_paste_result_to_gemini;
      document.getElementById('btn-autopaste').textContent = '自动回填 Gemini: ' + (autoPaste ? '开' : '关');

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
        tUrlEl.textContent = '尚未启动隧道。点击「启动 Cloudflare 隧道」获取 /mcp 地址（本地 MCP 端口: 127.0.0.1:' + (data.mcp_port || '-') + '）。';
        copyBtn.style.display = 'none';
      }
      if (data.last_result) {
        lastResultText = data.last_result;
        document.getElementById('last-result-card').style.display = 'block';
        document.getElementById('last-result-pre').textContent = data.last_result;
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
                <span class="badge">${a.source}</span>
                <span class="badge ${a.risk === 'high' ? 'high' : ''}">${a.risk === 'high' ? '高危命令' : '普通命令'}</span>
                <span class="sub">${a.cwd}</span>
              </div>
              <span class="sub">${a.id}</span>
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

      const tasksEl = document.getElementById('tasks');
      const tasks = (data.tasks || []).slice(0, 10);
      if (!tasks.length) {
        tasksEl.innerHTML = '<div class="sub">暂无委派给 Gemini.app 的任务。</div>';
      } else {
        tasksEl.innerHTML = tasks.map(t => `
          <div class="item">
            <div class="row" style="justify-content:space-between">
              <div class="row">
                <span class="badge ${t.status === 'completed' ? 'ok' : (t.status === 'failed' || t.status === 'blocked' ? 'high' : '')}">${t.status}</span>
                <span class="sub">${t.task_id}</span>
                ${t.token_usage && (t.token_usage.antigravity_est_tokens + t.token_usage.gemini_app_est_tokens > 0) ? (() => {
                  const ag = t.token_usage.antigravity_est_tokens;
                  const gm = t.token_usage.gemini_app_est_tokens;
                  const tot = ag + gm;
                  return `<span class="badge">Token 估算: Antigravity ${ag} (${(ag*100/tot).toFixed(1)}%) / Gemini.app ${gm} (${(gm*100/tot).toFixed(1)}%) · MCP ${t.token_usage.gemini_mcp_calls}次</span>`;
                })() : ''}
              </div>
              ${t.status === 'dispatched' ? `<button onclick="markDone('${t.task_id}')">手动回报完成</button>` : ''}
            </div>
            <pre>任务: ${esc(t.task)}${t.summary ? '\n回报: ' + esc(t.summary) : ''}${t.next_step_suggestion ? '\n下一步建议: ' + esc(t.next_step_suggestion) : ''}</pre>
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
                <span class="badge ${j.status === 'completed' ? 'ok' : ''}">${j.status}</span>
                <span class="badge">${j.source}</span>
                <span class="sub">${j.elapsed_ms}ms · exit=${j.exit_code ?? '-'}</span>
              </div>
              ${j.status === 'running' ? `<button class="btn-danger" onclick="stopJob('${j.job_id}')">停止进程树</button>` : `<span class="sub">${j.job_id}</span>`}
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
    async function toggleClip() { await fetch('/api/clipboard-watch', { method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({enabled: !clipWatch}) }); refresh(); }
    async function toggleAutoPaste() { await fetch('/api/auto-paste', { method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({enabled: !autoPaste}) }); refresh(); }
    async function pasteLastResult() {
      if (!lastResultText) return;
      await fetch('/api/gemini/send', { method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({prompt: lastResultText, auto_send: false, with_shell_protocol: false}) });
    }
    async function decide(id, decision) { await fetch(`/api/approvals/${id}/decide`, { method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({decision}) }); refresh(); }
    async function stopJob(id) { await fetch(`/api/jobs/${id}/stop`, { method:'POST' }); refresh(); }
    async function runShell() {
      const cmd = document.getElementById('shell-cmd').value.trim();
      if (!cmd) return;
      const out = document.getElementById('shell-out');
      out.style.display = 'block';
      out.textContent = '执行中（若在审批模式请先在上方点击允许）...';
      const r = await fetch('/api/shell/run', { method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({command: cmd}) });
      out.textContent = JSON.stringify(await r.json(), null, 2);
      refresh();
    }
    async function markDone(id) {
      const summary = prompt('输入回报给 Antigravity 的任务结果摘要：', '已完成');
      if (!summary) return;
      await fetch(`/api/tasks/${id}/complete`, { method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({status:'completed', summary}) });
      refresh();
    }
    async function sendGemini(autoSend, withProto = true) {
      const prompt = document.getElementById('gemini-prompt').value.trim();
      if (!prompt) return;
      await fetch('/api/gemini/send', { method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({prompt, auto_send: autoSend, with_shell_protocol: withProto}) });
    }
    refresh();
    setInterval(refresh, 1500);
  </script>
</body>
</html>
"##;
