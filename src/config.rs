use std::time::Duration;

/// Default sensitive applications blocked from automated input unless `--allow-sensitive` is passed.
pub const DEFAULT_SENSITIVE_APPS: &[&str] = &[
    "Keychain Access",
    "钥匙串访问",
    "1Password",
    "Bitwarden",
    "Passwords",
    "密码",
];

/// Default maximum output width in pixels for screenshots.
pub const DEFAULT_MAX_IMAGE_WIDTH: u32 = 1280;

/// Default cooldown between mutating input actions in milliseconds.
pub const DEFAULT_ACTION_COOLDOWN_MS: u64 = 20;

/// Runtime configuration for the `desk-pilot-mcp` server.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Intercepts all real mouse/keyboard/focus side effects and returns planned action JSON.
    pub dry_run: bool,
    /// Maximum output image width in pixels for `take_screenshot`.
    pub max_image_width: u32,
    /// Additional user-configured applications blocked from automated input.
    pub blocked_apps: Vec<String>,
    /// Disables the top-left corner cursor failsafe when true.
    pub disable_failsafe: bool,
    /// Disables the default sensitive-application blocklist when true.
    pub allow_sensitive: bool,
    /// Minimum cooldown between mutating actions.
    pub action_cooldown: Duration,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            dry_run: false,
            max_image_width: DEFAULT_MAX_IMAGE_WIDTH,
            blocked_apps: Vec::new(),
            disable_failsafe: false,
            allow_sensitive: false,
            action_cooldown: Duration::from_millis(DEFAULT_ACTION_COOLDOWN_MS),
        }
    }
}

impl ServerConfig {
    /// Returns the combined list of blocked application patterns (default sensitive apps + custom).
    pub fn effective_blocked_apps(&self) -> Vec<String> {
        let mut apps = Vec::new();
        if !self.allow_sensitive {
            apps.extend(DEFAULT_SENSITIVE_APPS.iter().map(|s| (*s).to_string()));
        }
        apps.extend(self.blocked_apps.iter().cloned());
        apps
    }
}
