use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Command;

pub const DEFAULT_HELPER_PATH: &str = "/usr/local/bin/tether-hosts-helper";
pub const BLOCK_START_MARKER: &str = "# >>> TETHER FOCUS BLOCK >>>";
pub const BLOCK_END_MARKER: &str = "# <<< TETHER FOCUS BLOCK <<<";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BlockedSiteRecord {
    pub domain: String,
    pub enabled: bool,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockerSnapshot {
    pub active: bool,
    pub helper_ready: bool,
    pub last_error: Option<String>,
    pub sites: Vec<BlockedSiteRecord>,
}

/// Normalize and strictly validate a domain name for `/etc/hosts` blocking.
/// Strips optional `http://` / `https://`, path/query/fragment, port, and leading `www.`.
pub fn normalize_domain(raw: &str) -> Result<String, String> {
    let mut s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return Err("domain cannot be empty".to_string());
    }
    if let Some(rest) = s.strip_prefix("https://") {
        s = rest.to_string();
    } else if let Some(rest) = s.strip_prefix("http://") {
        s = rest.to_string();
    }
    // Strip path, query, fragment
    if let Some(idx) = s.find(['/', '?', '#']) {
        s.truncate(idx);
    }
    // Strip userinfo if any
    if let Some(idx) = s.rfind('@') {
        s = s[idx + 1..].to_string();
    }
    // Strip port if any
    if let Some(idx) = s.find(':') {
        s.truncate(idx);
    }
    // Trim trailing dot (FQDN)
    while s.ends_with('.') {
        s.pop();
    }
    // Strip leading www.
    if let Some(rest) = s.strip_prefix("www.") {
        s = rest.to_string();
    }

    if s.is_empty() || s.len() > 253 {
        return Err(format!("invalid domain '{raw}'"));
    }
    if s == "localhost" || s.ends_with(".localhost") || s.ends_with(".local") {
        return Err(format!("refusing to block local hostname '{s}'"));
    }
    if !s.contains('.') {
        return Err(format!(
            "invalid domain '{raw}' — include a TLD like youtube.com"
        ));
    }
    // Reject raw IPv4 addresses
    if s.split('.').all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit())) {
        return Err(format!("refusing to block IP address '{s}'"));
    }

    let labels: Vec<&str> = s.split('.').collect();
    if labels.len() < 2 {
        return Err(format!("invalid domain '{raw}'"));
    }
    for label in &labels {
        if label.is_empty() || label.len() > 63 {
            return Err(format!("invalid domain label in '{raw}'"));
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err(format!("invalid domain label in '{raw}'"));
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(format!("invalid characters in domain '{raw}'"));
        }
    }
    let tld = labels[labels.len() - 1];
    if tld.len() < 2 || !tld.bytes().all(|b| b.is_ascii_lowercase()) {
        return Err(format!("invalid TLD in domain '{raw}'"));
    }

    Ok(s)
}

/// Render an updated `/etc/hosts` contents string with the Tether fenced block
/// replaced or removed cleanly. Pure function for deterministic unit testing.
pub fn render_hosts_with_block(existing: &str, domains: &[String]) -> String {
    let mut out_lines: Vec<&str> = Vec::new();
    let mut in_block = false;

    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed == BLOCK_START_MARKER {
            in_block = true;
            continue;
        }
        if trimmed == BLOCK_END_MARKER {
            in_block = false;
            continue;
        }
        if !in_block {
            out_lines.push(line);
        }
    }

    // Trim trailing blank lines left over from a previous fenced block
    while out_lines.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
        out_lines.pop();
    }

    let mut result = out_lines.join("\n");
    if !result.is_empty() {
        result.push('\n');
    }

    if !domains.is_empty() {
        if !result.is_empty() {
            result.push('\n');
        }
        result.push_str(BLOCK_START_MARKER);
        result.push('\n');
        for d in domains {
            let mut names = vec![d.as_str()];
            let www = format!("www.{d}");
            if !d.starts_with("www.") && d.matches('.').count() == 1 {
                names.push(www.as_str());
            }
            for name in names {
                result.push_str("0.0.0.0 ");
                result.push_str(name);
                result.push('\n');
                result.push_str(":: ");
                result.push_str(name);
                result.push('\n');
            }
        }
        result.push_str(BLOCK_END_MARKER);
        result.push('\n');
    }

    result
}

pub struct HostsBlocker {
    helper_path: PathBuf,
    use_sudo: bool,
    active: bool,
    helper_ready: bool,
    initialized: bool,
    applied_domains: Vec<String>,
    last_error: Option<String>,
}

impl HostsBlocker {
    pub fn new() -> Self {
        let helper_path = std::env::var("TETHER_HOSTS_HELPER")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_HELPER_PATH));
        let use_sudo = std::env::var("TETHER_HOSTS_NO_SUDO")
            .map(|v| v != "1" && !v.eq_ignore_ascii_case("true"))
            .unwrap_or(true);

        let mut blocker = Self {
            helper_path,
            use_sudo,
            active: false,
            helper_ready: false,
            initialized: false,
            applied_domains: Vec::new(),
            last_error: None,
        };
        blocker.refresh_status();
        blocker
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn is_helper_ready(&self) -> bool {
        self.helper_ready
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    fn run_helper(&self, args: &[&str]) -> Result<String, String> {
        if !self.helper_path.exists() {
            return Err(format!(
                "blocker helper not installed ({})",
                self.helper_path.display()
            ));
        }

        let output = if self.use_sudo {
            Command::new("sudo")
                .arg("-n")
                .arg(&self.helper_path)
                .args(args)
                .output()
        } else {
            Command::new(&self.helper_path).args(args).output()
        }
        .map_err(|e| format!("failed to run blocker helper: {e}"))?;

        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            Err(if detail.is_empty() {
                format!("blocker helper exited with {}", output.status)
            } else {
                detail
            })
        }
    }

    pub fn refresh_status(&mut self) -> bool {
        match self.run_helper(&["status"]) {
            Ok(_) => {
                self.helper_ready = true;
                self.last_error = None;
                true
            }
            Err(e) => {
                self.helper_ready = false;
                self.last_error = Some(e);
                false
            }
        }
    }

    /// Idempotently reconcile `/etc/hosts` to either block `enabled_domains` (when `should_block`)
    /// or remove the Tether block section.
    pub fn reconcile(&mut self, should_block: bool, enabled_domains: &[String]) {
        let mut target: Vec<String> = if should_block {
            enabled_domains.to_vec()
        } else {
            Vec::new()
        };
        target.sort();
        target.dedup();

        let want_active = !target.is_empty();

        if self.initialized && self.active == want_active && self.applied_domains == target {
            return;
        }

        if !self.helper_ready && !self.refresh_status() {
            self.active = false;
            self.applied_domains.clear();
            return;
        }

        let res = if want_active {
            let mut args: Vec<&str> = Vec::with_capacity(target.len() + 1);
            args.push("apply");
            for d in &target {
                args.push(d.as_str());
            }
            self.run_helper(&args)
        } else {
            self.run_helper(&["clear"])
        };

        match res {
            Ok(_) => {
                self.initialized = true;
                self.helper_ready = true;
                self.active = want_active;
                self.applied_domains = target;
                self.last_error = None;
            }
            Err(e) => {
                self.active = false;
                self.last_error = Some(e);
                // Re-probe readiness so UI knows if sudoers was removed
                self.helper_ready = self.run_helper(&["status"]).is_ok();
            }
        }
    }

    pub fn clear_on_shutdown(&mut self) {
        if self.helper_ready && (self.active || !self.applied_domains.is_empty()) {
            let _ = self.run_helper(&["clear"]);
            self.active = false;
            self.applied_domains.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_domain_accepts_and_cleans_valid_inputs() {
        assert_eq!(normalize_domain("youtube.com").unwrap(), "youtube.com");
        assert_eq!(
            normalize_domain("https://www.Reddit.com/r/rust?sort=top").unwrap(),
            "reddit.com"
        );
        assert_eq!(
            normalize_domain("http://old.reddit.com:8080/foo").unwrap(),
            "old.reddit.com"
        );
        assert_eq!(normalize_domain("X.COM.").unwrap(), "x.com");
    }

    #[test]
    fn normalize_domain_rejects_invalid_and_dangerous_inputs() {
        assert!(normalize_domain("").is_err());
        assert!(normalize_domain("localhost").is_err());
        assert!(normalize_domain("127.0.0.1").is_err());
        assert!(normalize_domain("notadomain").is_err());
        assert!(normalize_domain("bad domain.com").is_err());
        assert!(normalize_domain("evil.com\n1.2.3.4 bank.com").is_err());
        assert!(normalize_domain("-bad.com").is_err());
    }

    #[test]
    fn render_hosts_is_idempotent_and_preserves_existing_lines() {
        let base = "127.0.0.1 localhost\n::1 localhost\n";
        let domains = vec!["reddit.com".to_string(), "old.reddit.com".to_string()];

        let applied = render_hosts_with_block(base, &domains);
        assert!(applied.contains("127.0.0.1 localhost"));
        assert!(applied.contains("0.0.0.0 reddit.com"));
        assert!(applied.contains("0.0.0.0 www.reddit.com"));
        assert!(applied.contains(":: www.reddit.com"));
        assert!(applied.contains("0.0.0.0 old.reddit.com"));
        assert!(!applied.contains("www.old.reddit.com"));

        // Re-applying produces identical output
        let reapplied = render_hosts_with_block(&applied, &domains);
        assert_eq!(applied, reapplied);

        // Clearing restores original content cleanly
        let cleared = render_hosts_with_block(&applied, &[]);
        assert_eq!(cleared, base);
    }
}
