use crate::config::{BridgeConfig, BridgeMode};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    Normal,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum PolicyDecision {
    Allow {
        reason: String,
    },
    Ask {
        reason: String,
        risk: RiskLevel,
        /// Non-empty only when the command is a simple (non-compound) non-high-risk command.
        allow_prefix: Option<String>,
    },
    Deny {
        reason: String,
    },
}

/// Shell metacharacters that indicate compound commands, pipelines, subshells, or redirections.
const COMPOUND_TOKENS: &[&str] = &["|", "&&", "||", ";", "`", "$(", ">", "<", "\n"];

/// Patterns that always escalate to High risk and cannot be auto-approved via prefix or Auto mode.
const HIGH_RISK_SUBSTRINGS: &[&str] = &[
    "rm -rf",
    "rm -fr",
    "rm -r /",
    "sudo ",
    "su ",
    "mkfs",
    "dd if=",
    "shutdown",
    "reboot",
    "halt",
    "diskutil erase",
    "chmod -r 777",
    "chown -r",
    ":(){",
    "git push --force",
    "git push -f",
    "git reset --hard",
    "launchctl unload",
    "kill -9 1",
];

pub fn is_compound_command(cmd: &str) -> bool {
    COMPOUND_TOKENS.iter().any(|tok| cmd.contains(tok))
}

pub fn detect_risk(cmd: &str) -> RiskLevel {
    let lower = cmd.to_lowercase();
    if HIGH_RISK_SUBSTRINGS.iter().any(|pat| lower.contains(pat)) {
        return RiskLevel::High;
    }
    // Detect `curl ... | sh` or `wget ... | bash`
    if (lower.contains("curl ") || lower.contains("wget "))
        && lower.contains('|')
        && (lower.contains("sh") || lower.contains("zsh") || lower.contains("python"))
    {
        return RiskLevel::High;
    }
    RiskLevel::Normal
}

/// Extract normalized primary executable name for simple (non-compound) commands.
pub fn extract_simple_prefix(cmd: &str) -> Option<String> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() || is_compound_command(trimmed) {
        return None;
    }
    let words = shlex::split(trimmed)?;
    let mut idx = 0;
    // Skip leading KEY=VALUE env assignments
    while idx < words.len() {
        let w = &words[idx];
        if w.contains('=') && !w.starts_with('=') && !w.starts_with('-') {
            idx += 1;
        } else {
            break;
        }
    }
    let first = words.get(idx)?;
    let base = Path::new(first)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(first.as_str())
        .to_lowercase();
    if base.is_empty() {
        None
    } else {
        Some(base)
    }
}

pub fn evaluate_shell_command(cfg: &BridgeConfig, cmd: &str, cwd: &Path) -> PolicyDecision {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return PolicyDecision::Deny {
            reason: "Command is empty".into(),
        };
    }

    if !cfg.is_cwd_allowed(cwd) {
        return PolicyDecision::Deny {
            reason: format!(
                "Working directory '{}' is outside registered workspaces",
                cwd.display()
            ),
        };
    }

    let risk = detect_risk(trimmed);
    let prefix = if risk == RiskLevel::Normal {
        extract_simple_prefix(trimmed)
    } else {
        None
    };

    // High-risk commands ALWAYS require explicit approval even in Auto mode.
    if risk == RiskLevel::High {
        return PolicyDecision::Ask {
            reason: "High-risk command detected; explicit approval required".into(),
            risk: RiskLevel::High,
            allow_prefix: None,
        };
    }

    match cfg.mode {
        BridgeMode::Auto => PolicyDecision::Allow {
            reason: "Full-auto mode enabled (normal risk)".into(),
        },
        BridgeMode::Approval => {
            if let Some(ref p) = prefix {
                if cfg
                    .allowed_prefixes
                    .iter()
                    .any(|allowed| allowed.eq_ignore_ascii_case(p))
                {
                    return PolicyDecision::Allow {
                        reason: format!("Command prefix '{}' is allowlisted", p),
                    };
                }
            }
            PolicyDecision::Ask {
                reason: "Approval mode requires confirmation for this command".into(),
                risk,
                allow_prefix: prefix,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn test_cfg(mode: BridgeMode) -> BridgeConfig {
        BridgeConfig {
            mode,
            workspaces: vec![PathBuf::from("/tmp")],
            allowed_prefixes: vec!["ls".into(), "cargo".into()],
            ..BridgeConfig::default()
        }
    }

    #[test]
    fn high_risk_requires_approval_even_in_auto_mode() {
        let cfg = test_cfg(BridgeMode::Auto);
        let decision = evaluate_shell_command(&cfg, "rm -rf /tmp/foo", Path::new("/tmp"));
        match decision {
            PolicyDecision::Ask {
                risk, allow_prefix, ..
            } => {
                assert_eq!(risk, RiskLevel::High);
                assert!(allow_prefix.is_none());
            }
            other => panic!("expected Ask(High), got {:?}", other),
        }
    }

    #[test]
    fn allowlisted_prefix_passes_in_approval_mode() {
        let cfg = test_cfg(BridgeMode::Approval);
        let decision = evaluate_shell_command(&cfg, "cargo test --quiet", Path::new("/tmp"));
        assert!(matches!(decision, PolicyDecision::Allow { .. }));
    }

    #[test]
    fn compound_command_has_no_allow_prefix() {
        let cfg = test_cfg(BridgeMode::Approval);
        let decision = evaluate_shell_command(&cfg, "cargo test && echo done", Path::new("/tmp"));
        match decision {
            PolicyDecision::Ask {
                risk, allow_prefix, ..
            } => {
                assert_eq!(risk, RiskLevel::Normal);
                assert!(allow_prefix.is_none());
            }
            other => panic!("expected Ask without prefix, got {:?}", other),
        }
    }

    #[test]
    fn normal_command_runs_freely_in_auto_mode() {
        let cfg = test_cfg(BridgeMode::Auto);
        let decision = evaluate_shell_command(&cfg, "python3 -c 'print(1)'", Path::new("/tmp"));
        assert!(matches!(decision, PolicyDecision::Allow { .. }));
    }
}
