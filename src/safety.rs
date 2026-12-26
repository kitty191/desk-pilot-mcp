use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::config::{DEFAULT_SENSITIVE_APPS, ServerConfig};
use crate::coords::Point;

/// Top-left corner threshold in logical points for the physical failsafe.
pub const FAILSAFE_CORNER_THRESHOLD: f64 = 5.0;

/// Default burst cap for mutating actions inside the sliding window.
pub const DEFAULT_BURST_LIMIT: usize = 60;

/// Default sliding window duration for burst rate limiting.
pub const DEFAULT_BURST_WINDOW: Duration = Duration::from_secs(2);

/// Default sensitive macOS bundle identifiers blocked unless `--allow-sensitive` is passed.
pub const DEFAULT_SENSITIVE_BUNDLE_IDS: &[&str] = &[
    "com.apple.keychainaccess",
    "com.apple.passwords",
    "com.1password",
    "com.agilebits.onepassword",
    "com.bitwarden",
];

#[derive(Debug, Error, PartialEq)]
pub enum SafetyError {
    #[error(
        "Blocked by safety policy: {context} '{app_name}' matches blocked rule '{matched_rule}'. Use --allow-sensitive only if you explicitly want to permit sensitive apps."
    )]
    BlockedApp {
        context: &'static str,
        app_name: String,
        matched_rule: String,
    },

    #[error(
        "Failsafe triggered: cursor in top-left corner ({x:.1}, {y:.1}). Move cursor away from (0..5, 0..5) or start with --disable-failsafe."
    )]
    FailsafeTriggered { x: f64, y: f64 },

    #[error(
        "Rate limit exceeded: more than {max_actions} mutating actions within {window_secs:.1}s. Slow down before retrying."
    )]
    RateLimitExceeded {
        max_actions: usize,
        window_secs: f64,
    },

    #[error("Invalid hotkey: {0}")]
    InvalidHotkey(String),
}

/// Checks whether automated input is permitted for the given frontmost application name.
#[allow(dead_code)]
pub fn check_app_allowed(
    frontmost_app: Option<&str>,
    config: &ServerConfig,
) -> Result<(), SafetyError> {
    check_app_with_context("active application", frontmost_app, None, config)
}

/// Checks whether automated input is permitted for an active application by name and optional bundle ID.
pub fn check_active_app_allowed(
    app_name: Option<&str>,
    bundle_id: Option<&str>,
    config: &ServerConfig,
) -> Result<(), SafetyError> {
    check_app_with_context("active application", app_name, bundle_id, config)
}

/// Checks whether targeting/focusing a given application name or bundle ID is permitted.
pub fn check_target_app_allowed(
    app_name: Option<&str>,
    bundle_id: Option<&str>,
    config: &ServerConfig,
) -> Result<(), SafetyError> {
    check_app_with_context("target application", app_name, bundle_id, config)
}

fn check_app_with_context(
    context: &'static str,
    app_name: Option<&str>,
    bundle_id: Option<&str>,
    config: &ServerConfig,
) -> Result<(), SafetyError> {
    let trimmed_name = app_name.map(str::trim).filter(|s| !s.is_empty());
    let trimmed_bundle = bundle_id.map(str::trim).filter(|s| !s.is_empty());

    if !config.allow_sensitive
        && let Some(bid) = trimmed_bundle
    {
        let bid_lower = bid.to_lowercase();
        for &sensitive_bid in DEFAULT_SENSITIVE_BUNDLE_IDS {
            if bid_lower == sensitive_bid || bid_lower.starts_with(&format!("{sensitive_bid}.")) {
                return Err(SafetyError::BlockedApp {
                    context,
                    app_name: trimmed_name.unwrap_or(bid).to_string(),
                    matched_rule: sensitive_bid.to_string(),
                });
            }
        }
    }

    let Some(name) = trimmed_name else {
        return Ok(());
    };
    let candidate = name.to_lowercase();

    if !config.allow_sensitive {
        for &sensitive in DEFAULT_SENSITIVE_APPS {
            if matches_sensitive_rule(&candidate, sensitive) {
                return Err(SafetyError::BlockedApp {
                    context,
                    app_name: name.to_string(),
                    matched_rule: sensitive.to_string(),
                });
            }
        }
        for &sensitive_bid in DEFAULT_SENSITIVE_BUNDLE_IDS {
            if candidate == sensitive_bid || candidate.starts_with(&format!("{sensitive_bid}.")) {
                return Err(SafetyError::BlockedApp {
                    context,
                    app_name: name.to_string(),
                    matched_rule: sensitive_bid.to_string(),
                });
            }
        }
    }

    for custom in &config.blocked_apps {
        let pattern = custom.trim().to_lowercase();
        if !pattern.is_empty()
            && (candidate == pattern
                || candidate.contains(&pattern)
                || trimmed_bundle.is_some_and(|b| b.to_lowercase().contains(&pattern)))
        {
            return Err(SafetyError::BlockedApp {
                context,
                app_name: name.to_string(),
                matched_rule: custom.clone(),
            });
        }
    }

    Ok(())
}

fn matches_sensitive_rule(candidate_lower: &str, rule: &str) -> bool {
    let rule_lower = rule.trim().to_lowercase();
    if candidate_lower == rule_lower {
        return true;
    }
    match rule_lower.as_str() {
        // Guard generic single-word Apple app names against false positives on unrelated titles,
        // while still catching versioned/suffixed variants and bundle-like names.
        "passwords" => {
            candidate_lower.starts_with("passwords ")
                || candidate_lower == "com.apple.passwords"
                || candidate_lower == "apple passwords"
        }
        "密码" => candidate_lower.starts_with("密码 ") || candidate_lower == "系统密码",
        _ => candidate_lower.contains(&rule_lower),
    }
}

/// Checks the physical top-left corner failsafe.
///
/// Triggers whenever the pointer rests inside `[0..=5, 0..=5]` on the primary display
/// (allowing tiny `-1.0..=5.0` rounding jitter without false-triggering on secondary monitors
/// placed at negative coordinates like `x = -1920`).
pub fn check_failsafe(cursor: Point, config: &ServerConfig) -> Result<(), SafetyError> {
    if config.disable_failsafe {
        return Ok(());
    }
    if cursor.is_finite()
        && (-1.0..=FAILSAFE_CORNER_THRESHOLD).contains(&cursor.x)
        && (-1.0..=FAILSAFE_CORNER_THRESHOLD).contains(&cursor.y)
    {
        return Err(SafetyError::FailsafeTriggered {
            x: cursor.x,
            y: cursor.y,
        });
    }
    Ok(())
}

/// Deterministic action rate limiter enforcing both per-step cooldown and a burst cap.
#[derive(Debug)]
pub struct ActionRateLimiter {
    min_interval: Duration,
    burst_limit: usize,
    burst_window: Duration,
    timestamps: Mutex<VecDeque<Instant>>,
}

impl ActionRateLimiter {
    pub fn new(min_interval: Duration) -> Self {
        Self::with_limits(min_interval, DEFAULT_BURST_LIMIT, DEFAULT_BURST_WINDOW)
    }

    pub fn with_limits(min_interval: Duration, burst_limit: usize, burst_window: Duration) -> Self {
        Self {
            min_interval,
            burst_limit,
            burst_window,
            timestamps: Mutex::new(VecDeque::new()),
        }
    }

    /// Evaluates rate limits at `now`, returning an optional cooldown wait before execution,
    /// or `SafetyError::RateLimitExceeded` if the sliding burst window is saturated.
    pub fn check_at(&self, now: Instant) -> Result<Duration, SafetyError> {
        let mut guard = self.timestamps.lock().unwrap_or_else(|e| e.into_inner());
        while let Some(&oldest) = guard.front() {
            if now.saturating_duration_since(oldest) >= self.burst_window {
                guard.pop_front();
            } else {
                break;
            }
        }
        if guard.len() >= self.burst_limit {
            return Err(SafetyError::RateLimitExceeded {
                max_actions: self.burst_limit,
                window_secs: self.burst_window.as_secs_f64(),
            });
        }

        let wait = guard
            .back()
            .map(|&last| {
                let elapsed = now.saturating_duration_since(last);
                self.min_interval.saturating_sub(elapsed)
            })
            .unwrap_or(Duration::ZERO);

        guard.push_back(now + wait);
        Ok(wait)
    }

    /// Enforces rate limiting and awaits any short cooldown.
    pub async fn acquire(&self) -> Result<(), SafetyError> {
        let wait = self.check_at(Instant::now())?;
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        Ok(())
    }
}

/// Canonical modifier key enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModifierKey {
    Cmd,
    Ctrl,
    Alt,
    Shift,
}

impl ModifierKey {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cmd => "cmd",
            Self::Ctrl => "ctrl",
            Self::Alt => "alt",
            Self::Shift => "shift",
        }
    }
}

/// Validated and canonicalized hotkey sequence (modifiers + primary key).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct NormalizedHotkey {
    pub modifiers: Vec<ModifierKey>,
    pub key: String,
    pub canonical: Vec<String>,
}

/// Parses, normalizes, and validates a hotkey sequence such as `["command", "shift", "4"]`
/// or `["enter"]`.
pub fn normalize_hotkey(raw_keys: &[String]) -> Result<NormalizedHotkey, SafetyError> {
    if raw_keys.is_empty() {
        return Err(SafetyError::InvalidHotkey(
            "keys array must not be empty".to_string(),
        ));
    }

    let mut modifiers: Vec<ModifierKey> = Vec::new();
    let mut primary_key: Option<String> = None;

    for raw in raw_keys {
        let token = if raw == " " {
            "space".to_string()
        } else {
            raw.trim().to_lowercase()
        };

        if token.is_empty() {
            return Err(SafetyError::InvalidHotkey(
                "hotkey contains an empty key token".to_string(),
            ));
        }

        if let Some(modifier) = parse_modifier(&token) {
            if !modifiers.contains(&modifier) {
                modifiers.push(modifier);
            }
            continue;
        }

        let normalized = parse_primary_key(&token).ok_or_else(|| {
            SafetyError::InvalidHotkey(format!(
                "unsupported key '{raw}'. Supported: modifiers (cmd/ctrl/alt/shift), letters (a-z), digits (0-9), punctuation (-=[]\\;',./`), f1-f12, enter, escape, tab, space, backspace, delete, up, down, left, right, home, end, pageup, pagedown."
            ))
        })?;

        if let Some(existing) = &primary_key {
            return Err(SafetyError::InvalidHotkey(format!(
                "hotkey must contain at most one non-modifier key, found '{existing}' and '{normalized}'"
            )));
        }
        primary_key = Some(normalized);
    }

    let key = primary_key.ok_or_else(|| {
        SafetyError::InvalidHotkey(
            "hotkey must contain a primary non-modifier key (e.g. ['cmd', 'c'] or ['enter'])"
                .to_string(),
        )
    })?;

    modifiers.sort();
    let mut canonical: Vec<String> = modifiers.iter().map(|m| m.as_str().to_string()).collect();
    canonical.push(key.clone());

    Ok(NormalizedHotkey {
        modifiers,
        key,
        canonical,
    })
}

fn parse_modifier(token: &str) -> Option<ModifierKey> {
    match token {
        "cmd" | "command" | "meta" | "super" | "win" | "windows" | "⌘" => Some(ModifierKey::Cmd),
        "ctrl" | "control" | "ctl" | "⌃" => Some(ModifierKey::Ctrl),
        "alt" | "option" | "opt" | "⌥" => Some(ModifierKey::Alt),
        "shift" | "⇧" => Some(ModifierKey::Shift),
        _ => None,
    }
}

fn parse_primary_key(token: &str) -> Option<String> {
    let named = match token {
        "enter" | "return" | "ret" | "⏎" => Some("enter"),
        "escape" | "esc" | "⎋" => Some("escape"),
        "tab" | "⇥" => Some("tab"),
        "space" | "spacebar" => Some("space"),
        "backspace" | "bksp" | "⌫" => Some("backspace"),
        "delete" | "del" | "forwarddelete" | "forward_delete" | "⌦" => Some("delete"),
        "up" | "arrowup" | "arrow_up" | "uparrow" => Some("up"),
        "down" | "arrowdown" | "arrow_down" | "downarrow" => Some("down"),
        "left" | "arrowleft" | "arrow_left" | "leftarrow" => Some("left"),
        "right" | "arrowright" | "arrow_right" | "rightarrow" => Some("right"),
        "home" => Some("home"),
        "end" => Some("end"),
        "pageup" | "page_up" | "pgup" => Some("pageup"),
        "pagedown" | "page_down" | "pgdn" => Some("pagedown"),
        "f1" => Some("f1"),
        "f2" => Some("f2"),
        "f3" => Some("f3"),
        "f4" => Some("f4"),
        "f5" => Some("f5"),
        "f6" => Some("f6"),
        "f7" => Some("f7"),
        "f8" => Some("f8"),
        "f9" => Some("f9"),
        "f10" => Some("f10"),
        "f11" => Some("f11"),
        "f12" => Some("f12"),
        "plus" => Some("="),
        "minus" => Some("-"),
        "slash" => Some("/"),
        "backslash" => Some("\\"),
        "comma" => Some(","),
        "period" | "dot" => Some("."),
        "semicolon" => Some(";"),
        "quote" => Some("'"),
        "grave" | "backtick" => Some("`"),
        _ => None,
    };

    if let Some(key) = named {
        return Some(key.to_string());
    }

    let mut chars = token.chars();
    if let (Some(ch), None) = (chars.next(), chars.next())
        && (ch.is_ascii_lowercase()
            || ch.is_ascii_digit()
            || matches!(
                ch,
                '-' | '=' | '[' | ']' | '\\' | ';' | '\'' | ',' | '.' | '/' | '`'
            ))
    {
        return Some(ch.to_string());
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_default_sensitive_apps_case_insensitively_and_bilingually() {
        let cfg = ServerConfig::default();

        for app in [
            "Keychain Access",
            "keychain access",
            "钥匙串访问",
            "1Password",
            "1Password 8",
            "1password",
            "Bitwarden",
            "BITWARDEN",
            "Passwords",
            "passwords",
            "密码",
        ] {
            assert!(
                matches!(
                    check_app_allowed(Some(app), &cfg),
                    Err(SafetyError::BlockedApp { .. })
                ),
                "expected '{app}' to be blocked"
            );
        }

        // Benign apps must remain allowed.
        for allowed in [
            "Safari",
            "Visual Studio Code",
            "Terminal",
            "Finder",
            "Notes",
        ] {
            assert!(
                check_app_allowed(Some(allowed), &cfg).is_ok(),
                "expected '{allowed}' to be allowed"
            );
        }

        // Bundle ID matching blocks sensitive apps regardless of localized display name.
        let bid_err = check_active_app_allowed(
            Some("キーチェーンアクセス"),
            Some("com.apple.keychainaccess"),
            &cfg,
        )
        .unwrap_err();
        assert!(bid_err.to_string().contains("active application"));

        let target_err = check_target_app_allowed(Some("Keychain Access"), None, &cfg).unwrap_err();
        assert!(target_err.to_string().contains("target application"));
    }

    #[test]
    fn allows_sensitive_apps_when_opted_in_but_still_enforces_custom_blocklist() {
        let cfg = ServerConfig {
            allow_sensitive: true,
            blocked_apps: vec!["BankingApp".to_string()],
            ..ServerConfig::default()
        };

        assert!(check_app_allowed(Some("1Password"), &cfg).is_ok());
        assert!(matches!(
            check_app_allowed(Some("My BankingApp Pro"), &cfg),
            Err(SafetyError::BlockedApp { .. })
        ));
    }

    #[test]
    fn triggers_corner_failsafe_at_top_left_and_respects_disable_flag() {
        let cfg = ServerConfig::default();

        let err = check_failsafe(Point::new(0.0, 0.0), &cfg).unwrap_err();
        assert!(
            err.to_string()
                .contains("Failsafe triggered: cursor in top-left corner")
        );
        assert!(check_failsafe(Point::new(5.0, 5.0), &cfg).is_err());
        assert!(check_failsafe(Point::new(3.2, 4.9), &cfg).is_err());

        // Outside the 5x5 top-left corner is safe.
        assert!(check_failsafe(Point::new(6.0, 0.0), &cfg).is_ok());
        assert!(check_failsafe(Point::new(0.0, 6.0), &cfg).is_ok());
        assert!(check_failsafe(Point::new(500.0, 400.0), &cfg).is_ok());

        // Secondary display to the left of primary does not false-trigger.
        assert!(check_failsafe(Point::new(-500.0, 2.0), &cfg).is_ok());

        let disabled = ServerConfig {
            disable_failsafe: true,
            ..ServerConfig::default()
        };
        assert!(check_failsafe(Point::new(0.0, 0.0), &disabled).is_ok());
    }

    #[test]
    fn enforces_cooldown_and_burst_rate_limit() {
        let limiter =
            ActionRateLimiter::with_limits(Duration::from_millis(25), 3, Duration::from_secs(1));
        let t0 = Instant::now();

        assert_eq!(limiter.check_at(t0).unwrap(), Duration::ZERO);
        assert_eq!(
            limiter.check_at(t0 + Duration::from_millis(10)).unwrap(),
            Duration::from_millis(15)
        );
        assert!(limiter.check_at(t0 + Duration::from_millis(40)).is_ok());

        // Fourth action within the 1s window hits burst limit.
        assert!(matches!(
            limiter.check_at(t0 + Duration::from_millis(80)),
            Err(SafetyError::RateLimitExceeded { .. })
        ));

        // After the window expires, actions are permitted again.
        assert!(limiter.check_at(t0 + Duration::from_millis(1200)).is_ok());
    }

    #[test]
    fn normalizes_hotkey_aliases_and_rejects_invalid_keys() {
        let hk = normalize_hotkey(&[
            "Command".to_string(),
            "Option".to_string(),
            "Shift".to_string(),
            "4".to_string(),
        ])
        .unwrap();
        assert_eq!(
            hk.modifiers,
            vec![ModifierKey::Cmd, ModifierKey::Alt, ModifierKey::Shift]
        );
        assert_eq!(hk.key, "4");
        assert_eq!(hk.canonical, vec!["cmd", "alt", "shift", "4"]);

        let hk2 = normalize_hotkey(&[
            "super".to_string(),
            "control".to_string(),
            "Return".to_string(),
        ])
        .unwrap();
        assert_eq!(hk2.canonical, vec!["cmd", "ctrl", "enter"]);

        let single = normalize_hotkey(&["ESC".to_string()]).unwrap();
        assert!(single.modifiers.is_empty());
        assert_eq!(single.key, "escape");

        // Reject invalid cases.
        assert!(normalize_hotkey(&[]).is_err());
        assert!(normalize_hotkey(&["cmd".to_string()]).is_err());
        assert!(normalize_hotkey(&["a".to_string(), "b".to_string()]).is_err());
        assert!(normalize_hotkey(&["cmd".to_string(), "nonexistent_key".to_string()]).is_err());
        assert!(normalize_hotkey(&["🚀".to_string()]).is_err());
        assert!(normalize_hotkey(&["".to_string()]).is_err());
    }
}
