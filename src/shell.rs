use crate::approval::append_audit;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{Mutex, Notify};
use uuid::Uuid;

const MAX_LOG_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Running,
    Completed,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobSnapshot {
    pub job_id: String,
    pub source: String,
    pub command: String,
    pub cwd: String,
    pub status: JobStatus,
    pub exit_code: Option<i32>,
    pub stdout_tail: String,
    pub stderr_tail: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub elapsed_ms: i64,
}

struct JobInternal {
    job_id: String,
    source: String,
    command: String,
    cwd: String,
    pid: Option<u32>,
    status: JobStatus,
    exit_code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    done_notify: Arc<Notify>,
}

impl JobInternal {
    fn snapshot(&self, tail_bytes: usize) -> JobSnapshot {
        let now = self.finished_at.unwrap_or_else(Utc::now);
        let elapsed_ms = (now - self.started_at).num_milliseconds().max(0);
        JobSnapshot {
            job_id: self.job_id.clone(),
            source: self.source.clone(),
            command: self.command.clone(),
            cwd: self.cwd.clone(),
            status: self.status,
            exit_code: self.exit_code,
            stdout_tail: tail_utf8(&self.stdout, tail_bytes),
            stderr_tail: tail_utf8(&self.stderr, tail_bytes),
            started_at: self.started_at,
            finished_at: self.finished_at,
            elapsed_ms,
        }
    }
}

pub struct ShellManager {
    jobs: Arc<Mutex<HashMap<String, Arc<Mutex<JobInternal>>>>>,
}

impl ShellManager {
    pub fn new() -> Self {
        Self {
            jobs: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub async fn run(
        &self,
        source: impl Into<String>,
        command: String,
        cwd: PathBuf,
        foreground_timeout_secs: u64,
        background: bool,
    ) -> Result<JobSnapshot, String> {
        let job_id = format!("job_{}", &Uuid::new_v4().simple().to_string()[..12]);
        let source_str = source.into();
        let cwd_str = cwd.display().to_string();

        #[cfg(unix)]
        let mut cmd = {
            let shell = std::env::var("SHELL")
                .ok()
                .filter(|s| !s.trim().is_empty() && std::path::Path::new(s).exists())
                .or_else(|| {
                    ["/bin/zsh", "/bin/bash", "/bin/sh"]
                        .into_iter()
                        .find(|p| std::path::Path::new(p).exists())
                        .map(String::from)
                })
                .unwrap_or_else(|| "/bin/sh".to_string());
            let mut c = Command::new(&shell);
            c.arg("-lc").arg(&command);
            c
        };
        #[cfg(windows)]
        let mut cmd = {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-NonInteractive", "-Command", &command]);
            c
        };
        cmd.current_dir(&cwd)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .stdin(Stdio::null());

        // Put child in its own process group so stop_command kills the entire subtree.
        #[cfg(unix)]
        unsafe {
            cmd.pre_exec(|| {
                libc::setpgid(0, 0);
                Ok(())
            });
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn shell command: {}", e))?;

        let pid = child.id();
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let done_notify = Arc::new(Notify::new());

        let internal = Arc::new(Mutex::new(JobInternal {
            job_id: job_id.clone(),
            source: source_str,
            command,
            cwd: cwd_str,
            pid,
            status: JobStatus::Running,
            exit_code: None,
            stdout: Vec::new(),
            stderr: Vec::new(),
            started_at: Utc::now(),
            finished_at: None,
            done_notify: done_notify.clone(),
        }));

        self.jobs
            .lock()
            .await
            .insert(job_id.clone(), internal.clone());

        // Stream stdout
        if let Some(mut out) = stdout_pipe {
            let job_ref = internal.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = out.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let mut guard = job_ref.lock().await;
                    append_bounded(&mut guard.stdout, &buf[..n], MAX_LOG_BYTES);
                }
            });
        }

        // Stream stderr
        if let Some(mut err) = stderr_pipe {
            let job_ref = internal.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = err.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let mut guard = job_ref.lock().await;
                    append_bounded(&mut guard.stderr, &buf[..n], MAX_LOG_BYTES);
                }
            });
        }

        // Wait for process exit in background task
        let job_ref = internal.clone();
        tokio::spawn(async move {
            let exit = child.wait().await;
            let snap = {
                let mut guard = job_ref.lock().await;
                guard.finished_at = Some(Utc::now());
                if guard.status != JobStatus::Stopped {
                    match exit {
                        Ok(status) => {
                            let code = status.code();
                            guard.exit_code = code;
                            guard.status = if status.success() {
                                JobStatus::Completed
                            } else {
                                JobStatus::Failed
                            };
                        }
                        Err(_) => {
                            guard.status = JobStatus::Failed;
                        }
                    }
                }
                guard.done_notify.notify_waiters();
                guard.snapshot(4000)
            };
            append_audit("shell_finished", &snap);
        });

        if !background && foreground_timeout_secs > 0 {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(foreground_timeout_secs),
                done_notify.notified(),
            )
            .await;
            // Give readers a brief moment to flush final pipe bytes
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        }

        let snap = internal.lock().await.snapshot(8000);
        append_audit("shell_started", &snap);
        Ok(snap)
    }

    pub async fn status(&self, job_id: &str, tail_bytes: usize, wait_secs: u64) -> Option<JobSnapshot> {
        let job_arc = self.jobs.lock().await.get(job_id).cloned()?;
        let notify = {
            let guard = job_arc.lock().await;
            if guard.status != JobStatus::Running {
                return Some(guard.snapshot(tail_bytes));
            }
            guard.done_notify.clone()
        };
        if wait_secs > 0 {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(wait_secs.min(35)),
                notify.notified(),
            )
            .await;
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        Some(job_arc.lock().await.snapshot(tail_bytes))
    }

    pub async fn stop(&self, job_id: &str) -> Result<JobSnapshot, String> {
        let job_arc = self
            .jobs
            .lock()
            .await
            .get(job_id)
            .cloned()
            .ok_or_else(|| format!("Job '{}' not found", job_id))?;

        let pid = {
            let mut guard = job_arc.lock().await;
            if guard.status != JobStatus::Running {
                return Ok(guard.snapshot(8000));
            }
            guard.status = JobStatus::Stopped;
            guard.finished_at = Some(Utc::now());
            guard.pid
        };

        #[cfg(unix)]
        if let Some(p) = pid {
            let pgid = p as libc::pid_t;
            unsafe {
                libc::killpg(pgid, libc::SIGTERM);
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            unsafe {
                libc::killpg(pgid, libc::SIGKILL);
            }
        }
        #[cfg(windows)]
        if let Some(p) = pid {
            let _ = Command::new("taskkill")
                .args(["/F", "/T", "/PID", &p.to_string()])
                .output()
                .await;
        }

        let snap = job_arc.lock().await.snapshot(8000);
        append_audit("shell_stopped", &snap);
        Ok(snap)
    }

    pub async fn list(&self) -> Vec<JobSnapshot> {
        let arcs: Vec<_> = self.jobs.lock().await.values().cloned().collect();
        let mut snaps = Vec::with_capacity(arcs.len());
        for a in arcs {
            snaps.push(a.lock().await.snapshot(4000));
        }
        snaps.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        snaps
    }
}

fn append_bounded(buf: &mut Vec<u8>, chunk: &[u8], limit: usize) {
    buf.extend_from_slice(chunk);
    if buf.len() > limit {
        let excess = buf.len() - limit;
        buf.drain(0..excess);
    }
}

fn tail_utf8(bytes: &[u8], max_bytes: usize) -> String {
    if bytes.len() <= max_bytes {
        String::from_utf8_lossy(bytes).into_owned()
    } else {
        let start = bytes.len() - max_bytes;
        String::from_utf8_lossy(&bytes[start..]).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn runs_simple_command_and_captures_stdout() {
        let mgr = ShellManager::new();
        let snap = mgr
            .run("test", "echo hello_rust_bridge".into(), PathBuf::from("/tmp"), 10, false)
            .await
            .expect("command should run");
        assert_eq!(snap.status, JobStatus::Completed);
        assert_eq!(snap.exit_code, Some(0));
        assert!(snap.stdout_tail.contains("hello_rust_bridge"));
    }

    #[tokio::test]
    async fn stops_long_running_background_job() {
        let mgr = ShellManager::new();
        let snap = mgr
            .run("test", "sleep 30".into(), PathBuf::from("/tmp"), 1, true)
            .await
            .expect("background job should spawn");
        assert_eq!(snap.status, JobStatus::Running);
        let stopped = mgr.stop(&snap.job_id).await.expect("stop should succeed");
        assert_eq!(stopped.status, JobStatus::Stopped);
    }
}
