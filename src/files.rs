use crate::config::{dirs_home, state_dir, BridgeConfig};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use tokio::process::Command;

const MAX_READ_BYTES: usize = 512 * 1024;

/// Sensitive directories and credential files always blocked from file tool access,
/// even when the user's home directory is registered as a workspace.
const PROTECTED_HOME_SUBPATHS: &[&str] = &[
    ".gemini-local-bridge",
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".config/gh",
    ".config/gcloud",
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".git-credentials",
];

pub fn is_protected_path(path: &Path) -> bool {
    let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let sd = fs::canonicalize(state_dir()).unwrap_or_else(|_| state_dir());
    if canon.starts_with(&sd) {
        return true;
    }
    let home = fs::canonicalize(dirs_home()).unwrap_or_else(|_| dirs_home());
    for rel in PROTECTED_HOME_SUBPATHS {
        let protected = home.join(rel);
        let p_canon = fs::canonicalize(&protected).unwrap_or(protected);
        if canon.starts_with(&p_canon) {
            return true;
        }
    }
    false
}

pub fn resolve_workspace_path(cfg: &BridgeConfig, raw: Option<&str>) -> Result<PathBuf, String> {
    let base = cfg
        .workspaces
        .first()
        .cloned()
        .unwrap_or_else(dirs_home);

    let candidate = match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None | Some(".") => base,
        Some(p) if p == "~" => dirs_home(),
        Some(p) if p.starts_with("~/") => dirs_home().join(&p[2..]),
        Some(p) => {
            let pb = PathBuf::from(p);
            if pb.is_absolute() {
                pb
            } else {
                base.join(pb)
            }
        }
    };

    // For existing paths canonicalize directly; for new files canonicalize parent dir.
    let check_path = if candidate.exists() {
        fs::canonicalize(&candidate).map_err(|e| format!("Invalid path: {}", e))?
    } else if let Some(parent) = candidate.parent() {
        if parent.exists() {
            let canon_parent =
                fs::canonicalize(parent).map_err(|e| format!("Invalid parent path: {}", e))?;
            if let Some(name) = candidate.file_name() {
                canon_parent.join(name)
            } else {
                canon_parent
            }
        } else {
            candidate.clone()
        }
    } else {
        candidate.clone()
    };

    if !cfg.is_cwd_allowed(&check_path) {
        return Err(format!(
            "Path '{}' is outside registered workspaces",
            check_path.display()
        ));
    }
    if is_protected_path(&check_path) {
        return Err(format!(
            "Path '{}' is inside a protected credential/state directory and cannot be accessed",
            check_path.display()
        ));
    }
    Ok(check_path)
}

pub fn file_access_scope(cfg: &BridgeConfig) -> Value {
    let workspaces: Vec<String> = cfg
        .workspaces
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    json!({
        "mode": cfg.mode,
        "default_workspace": workspaces.first().cloned(),
        "registered_workspaces": workspaces,
        "allowed_command_prefixes": cfg.allowed_prefixes,
    })
}

pub fn list_directory(
    cfg: &BridgeConfig,
    path: Option<&str>,
    include_hidden: bool,
    max_entries: usize,
) -> Result<Value, String> {
    let dir = resolve_workspace_path(cfg, path)?;
    if !dir.is_dir() {
        return Err(format!("'{}' is not a directory", dir.display()));
    }
    let mut entries = Vec::new();
    let rd = fs::read_dir(&dir).map_err(|e| format!("Failed to read dir: {}", e))?;
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !include_hidden && name.starts_with('.') {
            continue;
        }
        let meta = entry.metadata().ok();
        let kind = match meta.as_ref() {
            Some(m) if m.is_dir() => "directory",
            Some(m) if m.is_symlink() => "symlink",
            Some(_) => "file",
            None => "unknown",
        };
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        entries.push(json!({
            "name": name,
            "kind": kind,
            "size": size,
        }));
    }
    entries.sort_by(|a, b| {
        let ka = a["kind"].as_str().unwrap_or("");
        let kb = b["kind"].as_str().unwrap_or("");
        let na = a["name"].as_str().unwrap_or("");
        let nb = b["name"].as_str().unwrap_or("");
        (ka != "directory", na.to_lowercase()).cmp(&(kb != "directory", nb.to_lowercase()))
    });
    let total = entries.len();
    entries.truncate(max_entries.min(500));
    Ok(json!({
        "path": dir.display().to_string(),
        "total": total,
        "truncated": total > entries.len(),
        "entries": entries,
    }))
}

pub fn read_file_content(
    cfg: &BridgeConfig,
    path: &str,
    start_line: Option<usize>,
    end_line: Option<usize>,
) -> Result<Value, String> {
    let target = resolve_workspace_path(cfg, Some(path))?;
    let meta = fs::metadata(&target).map_err(|e| format!("Cannot read '{}': {}", path, e))?;
    if !meta.is_file() {
        return Err(format!("'{}' is not a regular file", target.display()));
    }
    if meta.len() as usize > MAX_READ_BYTES && start_line.is_none() && end_line.is_none() {
        return Err(format!(
            "File exceeds {} bytes; specify start_line/end_line",
            MAX_READ_BYTES
        ));
    }
    let raw = fs::read_to_string(&target).map_err(|e| format!("Failed to read UTF-8 file: {}", e))?;
    let lines: Vec<&str> = raw.lines().collect();
    let total_lines = lines.len();
    let s = start_line.unwrap_or(1).max(1);
    let e = end_line.unwrap_or(total_lines.max(1)).min(total_lines.max(1));
    let slice = if total_lines == 0 || s > total_lines {
        String::new()
    } else {
        lines[s - 1..e].join("\n")
    };
    Ok(json!({
        "path": target.display().to_string(),
        "total_lines": total_lines,
        "start_line": s,
        "end_line": e,
        "content": slice,
    }))
}

pub fn write_file_content(
    cfg: &BridgeConfig,
    path: &str,
    content: &str,
) -> Result<Value, String> {
    let target = resolve_workspace_path(cfg, Some(path))?;
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed to create parent dirs: {}", e))?;
    }
    fs::write(&target, content).map_err(|e| format!("Failed to write file: {}", e))?;
    Ok(json!({
        "status": "written",
        "path": target.display().to_string(),
        "bytes": content.len(),
    }))
}

pub fn apply_file_patch(
    cfg: &BridgeConfig,
    path: &str,
    target_text: &str,
    replacement: &str,
) -> Result<Value, String> {
    let target = resolve_workspace_path(cfg, Some(path))?;
    let raw = fs::read_to_string(&target).map_err(|e| format!("Failed to read file: {}", e))?;
    let count = raw.matches(target_text).count();
    if count == 0 {
        return Err("Target text not found in file".into());
    }
    if count > 1 {
        return Err(format!(
            "Target text matched {} times; provide more surrounding context",
            count
        ));
    }
    let updated = raw.replacen(target_text, replacement, 1);
    fs::write(&target, &updated).map_err(|e| format!("Failed to write patched file: {}", e))?;
    Ok(json!({
        "status": "patched",
        "path": target.display().to_string(),
        "bytes": updated.len(),
    }))
}

pub async fn search_files(
    cfg: &BridgeConfig,
    query: &str,
    path: Option<&str>,
    max_results: usize,
) -> Result<Value, String> {
    let root = resolve_workspace_path(cfg, path)?;
    let limit = max_results.clamp(1, 200);
    // Use ripgrep if available, otherwise grep -rn
    let output = match Command::new("rg")
        .arg("--line-number")
        .arg("--no-heading")
        .arg("--max-count")
        .arg("5")
        .arg("--")
        .arg(query)
        .arg(&root)
        .output()
        .await
    {
        Ok(out) => out,
        Err(_) => Command::new("grep")
            .arg("-rn")
            .arg("--")
            .arg(query)
            .arg(&root)
            .output()
            .await
            .map_err(|e| format!("Search failed: {}", e))?,
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let matches: Vec<&str> = text.lines().take(limit).collect();
    Ok(json!({
        "root": root.display().to_string(),
        "query": query,
        "count": matches.len(),
        "matches": matches,
    }))
}

pub async fn run_git_read(
    cfg: &BridgeConfig,
    subcommand: &str,
    args: &[String],
    cwd: Option<&str>,
) -> Result<Value, String> {
    const ALLOWED: &[&str] = &["status", "diff", "log", "branch", "show", "rev-parse", "tag"];
    if !ALLOWED.contains(&subcommand) {
        return Err(format!(
            "git_read only permits {:?}; got '{}'",
            ALLOWED, subcommand
        ));
    }
    let dir = resolve_workspace_path(cfg, cwd)?;
    run_git(&dir, subcommand, args).await
}

pub async fn run_git(dir: &Path, subcommand: &str, args: &[String]) -> Result<Value, String> {
    let output = Command::new("git")
        .arg(subcommand)
        .args(args)
        .current_dir(dir)
        .output()
        .await
        .map_err(|e| format!("Failed to invoke git: {}", e))?;
    Ok(json!({
        "cwd": dir.display().to_string(),
        "exit_code": output.status.code(),
        "stdout": String::from_utf8_lossy(&output.stdout),
        "stderr": String::from_utf8_lossy(&output.stderr),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_protected_credential_paths() {
        let home = dirs_home();
        assert!(is_protected_path(&home.join(".ssh").join("id_rsa")));
        assert!(is_protected_path(&state_dir().join("config.json")));
        assert!(is_protected_path(&home.join(".aws").join("credentials")));
    }
}
