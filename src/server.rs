mod error;

use error::ToolError;
use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock};
use rmcp::{ErrorData, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::RwLock;

use crate::config::ServerConfig;
use crate::coords::{
    Point, Rect, ScreenshotMetadata, compute_scaled_dimensions, validate_point_in_displays,
    validate_region_in_displays,
};
use crate::platform::{MouseButton, PlatformBackend, ScreenshotTarget};
use crate::safety::{
    ActionRateLimiter, check_active_app_allowed, check_failsafe, check_target_app_allowed,
    normalize_hotkey,
};
use crate::ui_tree::{DEFAULT_MAX_DEPTH, DEFAULT_MAX_NODES, UiRefCache};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmptyParams {}

/// Parameters for `focus_app`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FocusAppParams {
    /// Name of the application to bring to the foreground (e.g. "Safari", "Visual Studio Code", "Notes").
    #[schemars(extend("pattern" = r"\S"))]
    pub app_name: String,
    /// When true, launches the application if it is not already running. Defaults to false.
    #[serde(default)]
    pub launch_if_closed: bool,
}

/// Parameters for `get_ui_tree`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetUiTreeParams {
    /// Optional target application name. When omitted, inspects the current frontmost application.
    #[serde(default)]
    #[schemars(extend("pattern" = r"\S"))]
    pub app_name: Option<String>,
    /// Maximum accessibility tree recursion depth (default: 8, range: 1..=20).
    #[serde(default)]
    #[schemars(range(min = 1, max = 20))]
    #[schemars(extend("default" = 8))]
    pub max_depth: Option<usize>,
    /// Maximum number of interactive UI elements returned (default: 150, range: 1..=500).
    #[serde(default)]
    #[schemars(range(min = 1, max = 500))]
    #[schemars(extend("default" = 150))]
    pub max_nodes: Option<usize>,
}

/// Mouse button choice for `click_ref`.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ClickButtonParam {
    #[default]
    Left,
    Right,
}

impl From<ClickButtonParam> for MouseButton {
    fn from(value: ClickButtonParam) -> Self {
        match value {
            ClickButtonParam::Left => MouseButton::Left,
            ClickButtonParam::Right => MouseButton::Right,
        }
    }
}

/// Parameters for `click_ref`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClickRefParams {
    /// Short session reference ID returned by `get_ui_tree` (e.g. "@e5").
    #[schemars(extend("pattern" = r"^\s*@e[0-9]+\s*$"))]
    pub ref_id: String,
    /// Mouse button to press: "left" (default) or "right".
    #[serde(default)]
    pub button: ClickButtonParam,
    /// Number of clicks: 1 (single click, default) or 2 (double click).
    #[serde(default)]
    #[schemars(range(min = 1, max = 2))]
    #[schemars(extend("default" = 1))]
    pub clicks: Option<u32>,
}

/// Logical screen rectangle for partial screenshots.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScreenshotRegionParam {
    /// Left X coordinate in logical screen points.
    pub x: f64,
    /// Top Y coordinate in logical screen points.
    pub y: f64,
    /// Region width in logical screen points.
    #[serde(alias = "width")]
    #[schemars(extend("exclusiveMinimum" = 0))]
    pub w: f64,
    /// Region height in logical screen points.
    #[serde(alias = "height")]
    #[schemars(extend("exclusiveMinimum" = 0))]
    pub h: f64,
}

/// Output image encoding format for `take_screenshot`.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ScreenshotFormatParam {
    #[default]
    Jpeg,
    Png,
}

/// Parameters for `take_screenshot`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TakeScreenshotParams {
    /// Optional application name whose main visible window will be captured. Omit for full primary screen.
    #[serde(default)]
    #[schemars(extend("pattern" = r"\S"))]
    pub app_name: Option<String>,
    /// Optional logical-point capture region `{x, y, w, h}`. Cannot be combined with `app_name`.
    #[serde(default)]
    pub region: Option<ScreenshotRegionParam>,
    /// Maximum output image width in pixels (default: server `--max-image-width`, typically 1280; 0 disables resizing).
    #[serde(default)]
    pub max_width: Option<u32>,
    /// Image format: "jpeg" (default, quality 80) or "png".
    #[serde(default)]
    pub format: ScreenshotFormatParam,
}

/// Mouse action kind for `mouse_action`.
#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MouseActionKind {
    Move,
    Click,
    DoubleClick,
    RightClick,
    Drag,
}

/// Parameters for `mouse_action`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MouseActionParams {
    /// Action to perform: "move", "click", "double_click", "right_click", or "drag".
    pub action: MouseActionKind,
    /// Target X coordinate in OS logical screen points (1x points, NOT Retina pixels).
    pub x: f64,
    /// Target Y coordinate in OS logical screen points (1x points, NOT Retina pixels).
    pub y: f64,
    /// Drag destination X coordinate in logical screen points (required when action is "drag").
    #[serde(default)]
    pub end_x: Option<f64>,
    /// Drag destination Y coordinate in logical screen points (required when action is "drag").
    #[serde(default)]
    pub end_y: Option<f64>,
}

/// Parameters for `scroll`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScrollParams {
    /// Cursor X coordinate in OS logical screen points before scrolling.
    pub x: f64,
    /// Cursor Y coordinate in OS logical screen points before scrolling.
    pub y: f64,
    /// Horizontal scroll delta in pixels (e.g. -200 scrolls right, +200 scrolls left). Values are in pixels, not wheel ticks.
    pub delta_x: i32,
    /// Vertical scroll delta in pixels (negative scrolls down, positive scrolls up; e.g. -200 scrolls down ~6 lines, +200 scrolls up). Values are in pixels, not wheel ticks.
    pub delta_y: i32,
}

/// Input mode for `type_text`.
#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TypeTextMode {
    /// Automatically uses direct input for single-line ASCII and clipboard paste for CJK/Unicode/multiline text.
    #[default]
    Auto,
    /// Always uses clipboard paste and reports whether the prior clipboard text was restored.
    Clipboard,
    /// Always types directly via OS Unicode keyboard events.
    #[serde(alias = "unicode")]
    Direct,
}

/// Parameters for `type_text`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TypeTextParams {
    /// UTF-8 text to input (supports English, Chinese/CJK, Emoji, and multiline text).
    pub text: String,
    /// Input strategy: "auto" (default), "clipboard", or "direct".
    #[serde(default)]
    pub mode: TypeTextMode,
    /// Whether to press Enter after typing. Defaults to false.
    #[serde(default)]
    pub press_enter: bool,
    /// Optional target application name to attempt to focus right before typing.
    #[serde(default)]
    #[schemars(extend("pattern" = r"\S"))]
    pub app_name: Option<String>,
}

/// Parameters for `press_hotkey`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PressHotkeyParams {
    /// Key combination such as `["cmd", "c"]`, `["cmd", "shift", "4"]`, `["enter"]`, or `["escape"]`.
    /// Modifier aliases (`command`/`meta`/`super` -> `cmd`, `option` -> `alt`, `control` -> `ctrl`) are normalized automatically.
    #[schemars(length(min = 1))]
    pub keys: Vec<String>,
    /// Optional target application name to attempt to focus right before pressing the hotkey.
    #[serde(default)]
    #[schemars(extend("pattern" = r"\S"))]
    pub app_name: Option<String>,
}

/// Core `desk-pilot-mcp` server implementing `rmcp::ServerHandler`.
#[derive(Clone)]
pub struct DeskPilotServer {
    config: Arc<ServerConfig>,
    backend: Arc<dyn PlatformBackend>,
    ui_cache: Arc<RwLock<UiRefCache>>,
    rate_limiter: Arc<ActionRateLimiter>,
    tool_router: ToolRouter<Self>,
}

impl DeskPilotServer {
    pub fn new(config: ServerConfig, backend: Arc<dyn PlatformBackend>) -> Self {
        let cooldown = if config.dry_run {
            Duration::ZERO
        } else {
            config.action_cooldown
        };
        Self {
            config: Arc::new(config),
            backend,
            ui_cache: Arc::new(RwLock::new(UiRefCache::new())),
            rate_limiter: Arc::new(ActionRateLimiter::new(cooldown)),
            tool_router: Self::tool_router(),
        }
    }

    fn tool_err(error: impl Into<ToolError>) -> CallToolResult {
        error.into().result()
    }

    fn invalid(message: impl Into<String>) -> CallToolResult {
        ToolError::Invalid(message.into()).result()
    }

    /// Runs deterministic safety guardrails before any mutating input action:
    /// 1) Top-left corner physical failsafe check (fail-closed when enabled)
    /// 2) Frontmost application blocklist check (name + bundle_id)
    /// 3) Cooldown and burst rate limiter
    async fn enforce_mutation_guardrails(&self) -> Result<(), ToolError> {
        if !self.config.dry_run {
            let backend = Arc::clone(&self.backend);
            let config = Arc::clone(&self.config);
            tokio::task::spawn_blocking(move || -> Result<(), ToolError> {
                Self::check_cursor(backend.as_ref(), &config)?;
                let app = Self::active_app(backend.as_ref())?;
                check_active_app_allowed(Some(&app.name), app.bundle_id.as_deref(), &config)?;
                Ok(())
            })
            .await??;
        }
        self.rate_limiter.acquire().await?;
        Ok(())
    }

    fn check_cursor(backend: &dyn PlatformBackend, config: &ServerConfig) -> Result<(), ToolError> {
        if !config.disable_failsafe {
            let cursor = backend.get_cursor_position().map_err(|e| {
                ToolError::UnknownState(format!("cursor position could not be read: {e}"))
            })?;
            check_failsafe(cursor, config)?;
        }
        Ok(())
    }

    fn active_app(
        backend: &dyn PlatformBackend,
    ) -> Result<crate::platform::AppIdentity, ToolError> {
        backend
            .get_frontmost_app()
            .map_err(|e| {
                ToolError::UnknownState(format!("the frontmost application could not be read: {e}"))
            })?
            .ok_or_else(|| {
                ToolError::UnknownState("the frontmost application could not be identified".into())
            })
    }

    async fn ensure_optional_target_app(&self, app_name: Option<&str>) -> Result<bool, ToolError> {
        let Some(target) = app_name.map(str::trim) else {
            return Ok(false);
        };
        if target.is_empty() {
            return Err(ToolError::Invalid(
                "app_name must not be blank when specified".into(),
            ));
        }
        check_target_app_allowed(Some(target), None, &self.config)?;
        if self.config.dry_run {
            return Ok(false);
        }

        let backend = Arc::clone(&self.backend);
        let config = Arc::clone(&self.config);
        let target = target.to_owned();
        let refocused = tokio::task::spawn_blocking(move || -> Result<bool, ToolError> {
            Self::check_cursor(backend.as_ref(), &config)?;
            if backend.is_target_frontmost(&target)? {
                return Ok(false);
            }
            backend.focus_app(&target, false)?;
            Ok(true)
        })
        .await??;
        if refocused {
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        Ok(refocused)
    }

    async fn validate_logical_point(&self, point: Point) -> Result<(), ToolError> {
        let backend = Arc::clone(&self.backend);
        let displays = tokio::task::spawn_blocking(move || backend.get_displays()).await?;
        let displays = match displays {
            Ok(displays) if !displays.is_empty() => displays,
            _ if self.config.dry_run => vec![crate::coords::DisplayInfo::virtual_display()],
            other => other?,
        };
        validate_point_in_displays(point, &displays)?;
        Ok(())
    }
}

fn should_use_clipboard(text: &str, mode: TypeTextMode) -> bool {
    match mode {
        TypeTextMode::Clipboard => true,
        TypeTextMode::Direct => false,
        TypeTextMode::Auto => !text.chars().all(|c| c.is_ascii() && !c.is_ascii_control()),
    }
}

#[tool_router]
impl DeskPilotServer {
    /// Get OS type, active displays, cursor coordinates, frontmost application, and host permissions.
    /// Call this before coordinate input when the desktop state is unknown.
    #[tool(
        name = "get_system_info",
        annotations(
            title = "Get System Info",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn get_system_info(
        &self,
        _: Parameters<EmptyParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let backend = Arc::clone(&self.backend);
        let config = Arc::clone(&self.config);
        let result = tokio::task::spawn_blocking(move || {
            let permissions = backend.check_permissions();
            let displays = backend.get_displays()?;
            let cursor = backend.get_cursor_position()?;
            let frontmost_app = backend.get_frontmost_app()?;
            Ok::<_, crate::platform::PlatformError>(json!({
                "os": backend.os_name(),
                "version": env!("CARGO_PKG_VERSION"),
                "dry_run": config.dry_run,
                "failsafe_enabled": !config.disable_failsafe,
                "blocked_apps": config.effective_blocked_apps(),
                "displays": displays,
                "cursor": cursor,
                "frontmost_app": frontmost_app,
                "permissions": permissions,
            }))
        })
        .await;

        match result {
            Ok(Ok(val)) => Ok(CallToolResult::structured(val)),
            Ok(Err(err)) => Ok(Self::tool_err(err)),
            Err(join_err) => Ok(Self::tool_err(join_err)),
        }
    }

    /// List visible windows with app identity, logical bounds, minimized state, and frontmost flag.
    /// Use this to confirm a target application and window before focusing or using coordinates.
    #[tool(
        name = "list_windows",
        annotations(
            title = "List Visible Windows",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn list_windows(&self, _: Parameters<EmptyParams>) -> Result<CallToolResult, ErrorData> {
        let backend = Arc::clone(&self.backend);
        let result = tokio::task::spawn_blocking(move || backend.list_windows()).await;

        match result {
            Ok(Ok(windows)) => Ok(CallToolResult::structured(json!({
                "count": windows.len(),
                "windows": windows,
            }))),
            Ok(Err(err)) => Ok(Self::tool_err(err)),
            Err(join_err) => Ok(Self::tool_err(join_err)),
        }
    }

    /// Bring a target application to the foreground, optionally launching it if closed.
    /// Re-read the UI state after focus changes because cached accessibility refs may be stale.
    #[tool(
        name = "focus_app",
        annotations(
            title = "Focus Application",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn focus_app(
        &self,
        Parameters(params): Parameters<FocusAppParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let trimmed = params.app_name.trim();
        if trimmed.is_empty() {
            return Ok(Self::invalid("app_name must not be empty"));
        }
        if let Err(err) = check_target_app_allowed(Some(trimmed), None, &self.config) {
            return Ok(Self::tool_err(err));
        }
        if let Err(err) = self.enforce_mutation_guardrails().await {
            return Ok(Self::tool_err(err));
        }

        if self.config.dry_run {
            return Ok(CallToolResult::structured(json!({
                "dry_run": true,
                "action": "focus_app",
                "app_name": trimmed,
                "launch_if_closed": params.launch_if_closed,
            })));
        }

        let backend = Arc::clone(&self.backend);
        let app_name = trimmed.to_string();
        let launch_if_closed = params.launch_if_closed;
        let result =
            tokio::task::spawn_blocking(move || backend.focus_app(&app_name, launch_if_closed))
                .await;

        match result {
            Ok(Ok(identity)) => Ok(CallToolResult::structured(json!({
                "dry_run": false,
                "action": "focus_app",
                "focused": true,
                "app": identity,
            }))),
            Ok(Err(err)) => Ok(Self::tool_err(err)),
            Err(join_err) => Ok(Self::tool_err(join_err)),
        }
    }

    /// Inspect interactive controls through the Accessibility tree and cache short `@e1..@eN` refs.
    /// Refresh the snapshot after focus, layout, navigation, or timeout changes.
    #[tool(
        name = "get_ui_tree",
        annotations(
            title = "Get Accessibility UI Tree",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn get_ui_tree(
        &self,
        Parameters(params): Parameters<GetUiTreeParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let max_depth = params.max_depth.unwrap_or(DEFAULT_MAX_DEPTH);
        let max_nodes = params.max_nodes.unwrap_or(DEFAULT_MAX_NODES);
        if !(1..=20).contains(&max_depth) || !(1..=500).contains(&max_nodes) {
            return Ok(Self::invalid("Use max_depth 1..=20 and max_nodes 1..=500."));
        }
        if params
            .app_name
            .as_deref()
            .is_some_and(|name| name.trim().is_empty())
        {
            return Ok(Self::invalid("app_name must not be blank when specified"));
        }
        let app_name = params.app_name;

        let backend = Arc::clone(&self.backend);
        let result = tokio::task::spawn_blocking(move || {
            backend.read_ui_tree(app_name.as_deref(), max_depth, max_nodes)
        })
        .await;

        match result {
            Ok(Ok(snapshot)) => {
                {
                    let mut cache = self.ui_cache.write().await;
                    cache.store(&snapshot);
                }
                match serde_json::to_value(&snapshot) {
                    Ok(val) => Ok(CallToolResult::structured(val)),
                    Err(e) => Ok(Self::tool_err(e)),
                }
            }
            Ok(Err(err)) => Ok(Self::tool_err(err)),
            Err(join_err) => Ok(Self::tool_err(join_err)),
        }
    }

    /// Click an enabled interactive element by its cached `@eN` reference from the latest UI tree.
    /// Never invent or reuse a ref after the window state changes.
    #[tool(
        name = "click_ref",
        annotations(
            title = "Click UI Element Reference",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn click_ref(
        &self,
        Parameters(params): Parameters<ClickRefParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let clicks = params.clicks.unwrap_or(1);
        if clicks != 1 && clicks != 2 {
            return Ok(Self::invalid(format!(
                "Invalid clicks value {clicks}: must be 1 (single click) or 2 (double click)."
            )));
        }

        let resolved = {
            let cache = self.ui_cache.read().await;
            match cache.resolve_with_owner(&params.ref_id) {
                Ok(r) => r,
                Err(err) => return Ok(Self::tool_err(err)),
            }
        };
        let element = resolved.element;

        if let Err(err) = check_target_app_allowed(Some(&resolved.app_name), None, &self.config) {
            return Ok(Self::tool_err(err));
        }
        if let Err(err) = self.validate_logical_point(element.center).await {
            return Ok(Self::tool_err(err));
        }
        if let Err(err) = self.enforce_mutation_guardrails().await {
            return Ok(Self::tool_err(err));
        }

        let button: MouseButton = params.button.into();
        if self.config.dry_run {
            return Ok(CallToolResult::structured(json!({
                "dry_run": true,
                "action": "click_ref",
                "ref_id": element.ref_id,
                "app_name": resolved.app_name,
                "pid": resolved.pid,
                "role": element.role,
                "title": element.title,
                "button": params.button,
                "clicks": clicks,
                "clicked_at": element.center,
                "enabled": element.enabled,
            })));
        }

        // Guard against Stage Manager / MCP host focus theft: if the app that owns the
        // cached UI snapshot is no longer frontmost, re-activate it by PID before clicking.
        let mut refocused = false;
        if resolved.pid > 0 {
            let backend_focus = Arc::clone(&self.backend);
            let owner_pid = resolved.pid;
            let focus_check = tokio::task::spawn_blocking(move || -> Result<bool, ToolError> {
                let current = Self::active_app(backend_focus.as_ref())?;
                if current.pid == owner_pid {
                    return Ok(false);
                }
                backend_focus
                    .focus_pid(owner_pid)
                    .map_err(ToolError::Platform)?;
                Ok(true)
            })
            .await;

            match focus_check {
                Ok(Ok(did_refocus)) => {
                    refocused = did_refocus;
                    if refocused {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                        if let Err(err) = self.enforce_mutation_guardrails().await {
                            return Ok(Self::tool_err(err));
                        }
                    }
                }
                Ok(Err(err)) => return Ok(Self::tool_err(err)),
                Err(join_err) => {
                    return Ok(Self::tool_err(join_err));
                }
            }
        }

        let backend = Arc::clone(&self.backend);
        let center = element.center;
        let result = tokio::task::spawn_blocking(move || {
            backend.mouse_click(center.x, center.y, button, clicks)
        })
        .await;

        match result {
            Ok(Ok(())) => Ok(CallToolResult::structured(json!({
                "dry_run": false,
                "action": "click_ref",
                "clicked": true,
                "ref_id": element.ref_id,
                "app_name": resolved.app_name,
                "pid": resolved.pid,
                "refocused": refocused,
                "role": element.role,
                "title": element.title,
                "button": params.button,
                "clicks": clicks,
                "clicked_at": element.center,
                "enabled": element.enabled,
            }))),
            Ok(Err(err)) => Ok(Self::tool_err(err)),
            Err(join_err) => Ok(Self::tool_err(join_err)),
        }
    }

    /// Capture the primary screen, a logical region, or an application's main window.
    /// The response contains an image block followed by metadata with logical coordinate conversion.
    /// If the client cannot render images, use get_ui_tree or stop instead of guessing coordinates.
    #[tool(
        name = "take_screenshot",
        annotations(
            title = "Take Screenshot",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn take_screenshot(
        &self,
        Parameters(params): Parameters<TakeScreenshotParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if params.app_name.is_some() && params.region.is_some() {
            return Ok(Self::invalid(
                "Specify either `app_name` or `region`, not both at the same time.",
            ));
        }

        let target = if let Some(app_name) = params.app_name {
            let trimmed = app_name.trim().to_string();
            if trimmed.is_empty() {
                return Ok(Self::invalid("app_name must not be empty when specified"));
            }
            ScreenshotTarget::AppWindow { app_name: trimmed }
        } else if let Some(r) = params.region {
            let rect = Rect::new(r.x, r.y, r.w, r.h);
            let backend = Arc::clone(&self.backend);
            let displays = match tokio::task::spawn_blocking(move || backend.get_displays()).await {
                Ok(Ok(d)) => d,
                Ok(Err(e)) => return Ok(Self::tool_err(e)),
                Err(e) => return Ok(Self::tool_err(e)),
            };
            if let Err(err) = validate_region_in_displays(rect, &displays) {
                return Ok(Self::tool_err(err));
            }
            ScreenshotTarget::Region(rect)
        } else {
            ScreenshotTarget::FullScreen
        };

        let max_width = params.max_width.unwrap_or(self.config.max_image_width);
        let format = params.format;
        let backend = Arc::clone(&self.backend);

        let result = tokio::task::spawn_blocking(
            move || -> Result<(String, &'static str, ScreenshotMetadata), ToolError> {
                let captured = backend.capture_screenshot(target)?;
                let (target_w, target_h) = compute_scaled_dimensions(
                    captured.image.width(),
                    captured.image.height(),
                    max_width,
                )?;

                let resized =
                    if target_w != captured.image.width() || target_h != captured.image.height() {
                        captured
                            .image
                            .resize_exact(target_w, target_h, FilterType::Triangle)
                    } else {
                        captured.image
                    };

                let mut encoded_bytes = Vec::new();
                let (mime, format_label) = match format {
                    ScreenshotFormatParam::Jpeg => {
                        let rgb = resized.to_rgb8();
                        let mut encoder = JpegEncoder::new_with_quality(&mut encoded_bytes, 80);
                        encoder.encode_image(&rgb)?;
                        ("image/jpeg", "jpeg")
                    }
                    ScreenshotFormatParam::Png => {
                        resized.write_to(
                            &mut Cursor::new(&mut encoded_bytes),
                            image::ImageFormat::Png,
                        )?;
                        ("image/png", "png")
                    }
                };

                let b64 = BASE64_STANDARD.encode(&encoded_bytes);
                let metadata = ScreenshotMetadata::new(
                    captured.origin,
                    captured.logical_width,
                    captured.logical_height,
                    target_w,
                    target_h,
                    captured.scale_factor,
                    format_label,
                    captured.warning,
                );
                Ok((b64, mime, metadata))
            },
        )
        .await;

        match result {
            Ok(Ok((b64, mime, metadata))) => {
                let mut response = CallToolResult::structured(json!(metadata));
                response.content.insert(0, ContentBlock::image(b64, mime));
                Ok(response)
            }
            Ok(Err(err)) => Ok(Self::tool_err(err)),
            Err(join_err) => Ok(Self::tool_err(join_err)),
        }
    }

    /// Perform a mouse action using OS logical screen points (1x points).
    /// A drag requires both end coordinates. Verify the result or UI state before another action.
    #[tool(
        name = "mouse_action",
        annotations(
            title = "Mouse Action",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn mouse_action(
        &self,
        Parameters(params): Parameters<MouseActionParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if !matches!(params.action, MouseActionKind::Drag)
            && (params.end_x.is_some() || params.end_y.is_some())
        {
            return Ok(Self::invalid(
                "`end_x` and `end_y` are only valid when `action` is \"drag\".",
            ));
        }
        let start = Point::new(params.x, params.y);
        if let Err(err) = self.validate_logical_point(start).await {
            return Ok(Self::tool_err(err));
        }

        let drag_end = match params.action {
            MouseActionKind::Drag => {
                let (Some(ex), Some(ey)) = (params.end_x, params.end_y) else {
                    return Ok(Self::invalid(
                        "`end_x` and `end_y` are required when `action` is \"drag\".",
                    ));
                };
                let end = Point::new(ex, ey);
                if let Err(err) = self.validate_logical_point(end).await {
                    return Ok(Self::tool_err(err));
                }
                Some(end)
            }
            _ => None,
        };

        if let Err(err) = self.enforce_mutation_guardrails().await {
            return Ok(Self::tool_err(err));
        }

        if self.config.dry_run {
            return Ok(CallToolResult::structured(json!({
                "dry_run": true,
                "action": params.action,
                "x": start.x,
                "y": start.y,
                "end_x": drag_end.map(|p| p.x),
                "end_y": drag_end.map(|p| p.y),
            })));
        }

        let backend = Arc::clone(&self.backend);
        let action = params.action;
        let result = tokio::task::spawn_blocking(move || match action {
            MouseActionKind::Move => backend.mouse_move(start.x, start.y),
            MouseActionKind::Click => backend.mouse_click(start.x, start.y, MouseButton::Left, 1),
            MouseActionKind::DoubleClick => {
                backend.mouse_click(start.x, start.y, MouseButton::Left, 2)
            }
            MouseActionKind::RightClick => {
                backend.mouse_click(start.x, start.y, MouseButton::Right, 1)
            }
            MouseActionKind::Drag => {
                let end = drag_end.expect("validated above");
                backend.mouse_drag(start, end)
            }
        })
        .await;

        match result {
            Ok(Ok(())) => Ok(CallToolResult::structured(json!({
                "dry_run": false,
                "ok": true,
                "action": params.action,
                "x": start.x,
                "y": start.y,
                "end_x": drag_end.map(|p| p.x),
                "end_y": drag_end.map(|p| p.y),
            }))),
            Ok(Err(err)) => Ok(Self::tool_err(err)),
            Err(join_err) => Ok(Self::tool_err(join_err)),
        }
    }

    /// Move to a logical screen point and scroll by pixel deltas. Verify the resulting UI before retrying.
    #[tool(
        name = "scroll",
        annotations(
            title = "Scroll",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn scroll(
        &self,
        Parameters(params): Parameters<ScrollParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let pt = Point::new(params.x, params.y);
        if let Err(err) = self.validate_logical_point(pt).await {
            return Ok(Self::tool_err(err));
        }
        if let Err(err) = self.enforce_mutation_guardrails().await {
            return Ok(Self::tool_err(err));
        }

        if self.config.dry_run {
            return Ok(CallToolResult::structured(json!({
                "dry_run": true,
                "action": "scroll",
                "x": pt.x,
                "y": pt.y,
                "delta_x": params.delta_x,
                "delta_y": params.delta_y,
            })));
        }

        let backend = Arc::clone(&self.backend);
        let dx = params.delta_x;
        let dy = params.delta_y;
        let result = tokio::task::spawn_blocking(move || backend.scroll(pt.x, pt.y, dx, dy)).await;

        match result {
            Ok(Ok(())) => Ok(CallToolResult::structured(json!({
                "dry_run": false,
                "action": "scroll",
                "ok": true,
                "x": pt.x,
                "y": pt.y,
                "delta_x": dx,
                "delta_y": dy,
            }))),
            Ok(Err(err)) => Ok(Self::tool_err(err)),
            Err(join_err) => Ok(Self::tool_err(join_err)),
        }
    }

    /// Type UTF-8 text into the focused input field, optionally targeting an application first.
    /// Auto mode uses clipboard paste for Unicode or multiline text. Clipboard restoration is best effort.
    #[tool(
        name = "type_text",
        annotations(
            title = "Type Text",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn type_text(
        &self,
        Parameters(params): Parameters<TypeTextParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if params.text.is_empty() && !params.press_enter {
            return Ok(Self::invalid(
                "text must not be empty unless press_enter is true",
            ));
        }
        let refocused = match self
            .ensure_optional_target_app(params.app_name.as_deref())
            .await
        {
            Ok(v) => v,
            Err(err) => return Ok(Self::tool_err(err)),
        };
        if let Err(err) = self.enforce_mutation_guardrails().await {
            return Ok(Self::tool_err(err));
        }

        let use_clipboard = should_use_clipboard(&params.text, params.mode);
        let effective_mode = if use_clipboard { "clipboard" } else { "direct" };

        if self.config.dry_run {
            return Ok(CallToolResult::structured(json!({
                "dry_run": true,
                "action": "type_text",
                "app_name": params.app_name,
                "requested_mode": params.mode,
                "effective_mode": effective_mode,
                "char_count": params.text.chars().count(),
                "press_enter": params.press_enter,
            })));
        }

        let mut clipboard_restored = false;
        if !params.text.is_empty() {
            if use_clipboard {
                let backend_backup = Arc::clone(&self.backend);
                let backup =
                    tokio::task::spawn_blocking(move || backend_backup.clipboard_get_text())
                        .await
                        .ok()
                        .and_then(|r| r.ok())
                        .flatten();

                let backend_set = Arc::clone(&self.backend);
                let text_to_paste = params.text.clone();
                let set_res = tokio::task::spawn_blocking(move || {
                    backend_set.clipboard_set_text(&text_to_paste)
                })
                .await;
                match set_res {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => return Ok(Self::tool_err(err)),
                    Err(e) => return Ok(Self::tool_err(e)),
                }

                tokio::time::sleep(Duration::from_millis(30)).await;

                let backend_paste = Arc::clone(&self.backend);
                let paste_res = tokio::task::spawn_blocking(move || {
                    let shortcut = backend_paste.paste_shortcut();
                    backend_paste.press_hotkey(&shortcut)
                })
                .await;
                match paste_res {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        if let Some(prev) = backup {
                            let backend_restore = Arc::clone(&self.backend);
                            let _ = tokio::task::spawn_blocking(move || {
                                backend_restore.clipboard_set_text(&prev)
                            })
                            .await;
                        }
                        return Ok(Self::tool_err(err));
                    }
                    Err(e) => return Ok(Self::tool_err(e)),
                }

                tokio::time::sleep(Duration::from_millis(80)).await;

                if let Some(prev) = backup {
                    let backend_restore = Arc::clone(&self.backend);
                    if let Ok(Ok(())) = tokio::task::spawn_blocking(move || {
                        backend_restore.clipboard_set_text(&prev)
                    })
                    .await
                    {
                        clipboard_restored = true;
                    }
                }
            } else {
                let backend_type = Arc::clone(&self.backend);
                let text = params.text.clone();
                let type_res =
                    tokio::task::spawn_blocking(move || backend_type.type_text_direct(&text)).await;
                match type_res {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => return Ok(Self::tool_err(err)),
                    Err(e) => return Ok(Self::tool_err(e)),
                }
            }
        }

        if params.press_enter {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let enter = normalize_hotkey(&["enter".to_string()]).expect("enter is valid");
            let backend_enter = Arc::clone(&self.backend);
            let enter_res =
                tokio::task::spawn_blocking(move || backend_enter.press_hotkey(&enter)).await;
            match enter_res {
                Ok(Ok(())) => {}
                Ok(Err(err)) => return Ok(Self::tool_err(err)),
                Err(e) => return Ok(Self::tool_err(e)),
            }
        }

        Ok(CallToolResult::structured(json!({
            "dry_run": false,
            "action": "type_text",
            "ok": true,
            "requested_mode": params.mode,
            "effective_mode": effective_mode,
            "char_count": params.text.chars().count(),
            "press_enter": params.press_enter,
            "clipboard_restored": clipboard_restored,
            "refocused": refocused,
        })))
    }

    /// Press one key or one modifier-plus-key combination. Verify application state after the key event.
    #[tool(
        name = "press_hotkey",
        annotations(
            title = "Press Hotkey",
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = false
        )
    )]
    async fn press_hotkey(
        &self,
        Parameters(params): Parameters<PressHotkeyParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let normalized = match normalize_hotkey(&params.keys) {
            Ok(hk) => hk,
            Err(err) => return Ok(Self::tool_err(err)),
        };

        let refocused = match self
            .ensure_optional_target_app(params.app_name.as_deref())
            .await
        {
            Ok(v) => v,
            Err(err) => return Ok(Self::tool_err(err)),
        };
        if let Err(err) = self.enforce_mutation_guardrails().await {
            return Ok(Self::tool_err(err));
        }

        if self.config.dry_run {
            return Ok(CallToolResult::structured(json!({
                "dry_run": true,
                "action": "press_hotkey",
                "app_name": params.app_name,
                "keys": normalized.canonical,
            })));
        }

        let backend = Arc::clone(&self.backend);
        let canonical = normalized.canonical.clone();
        let result = tokio::task::spawn_blocking(move || backend.press_hotkey(&normalized)).await;

        match result {
            Ok(Ok(())) => Ok(CallToolResult::structured(json!({
                "dry_run": false,
                "action": "press_hotkey",
                "ok": true,
                "keys": canonical,
                "refocused": refocused,
            }))),
            Ok(Err(err)) => Ok(Self::tool_err(err)),
            Err(join_err) => Ok(Self::tool_err(join_err)),
        }
    }
}

#[tool_handler(
    router = self.tool_router,
    name = "desk-pilot-mcp",
    instructions = "Use get_system_info first when desktop state is unknown, then list_windows or focus_app to confirm the target. Prefer get_ui_tree followed by click_ref for supported controls. Refresh the UI tree after focus, navigation, layout, or any snapshot_expired or ref_not_found error. All coordinates are OS logical screen points, never Retina pixels. For screenshots, use origin_x plus image pixels divided by effective_scale_x/y, and if the client cannot render images use get_ui_tree or stop instead of guessing. Treat isError with code, message, and next_step as actionable recovery guidance. Never disable safety policy or retry a mutation blindly. Verify the result or UI state after each mutation."
)]
impl ServerHandler for DeskPilotServer {
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let call = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        let response = self.tool_router.call(call).await?;
        // rmcp converts argument deserialization failures to text before the handler runs.
        // Leave JSON-RPC errors (including unknown tools) and typed tool results unchanged.
        if let CallToolResponse::Complete(result) = &response
            && result.is_error == Some(true)
            && result.structured_content.is_none()
            && let Some(ContentBlock::Text(text)) = result.content.first()
        {
            return Ok(Self::invalid(&text.text).into());
        }
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::{AppIdentity, MockBackend, RecordedAction};

    #[tokio::test]
    async fn click_ref_uses_cached_ui_tree_center_and_enforces_guardrails() {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(ServerConfig::default(), mock.clone());

        // Calling click_ref before get_ui_tree yields a clean tool-level error.
        let res = server
            .click_ref(Parameters(ClickRefParams {
                ref_id: "@e1".to_string(),
                button: ClickButtonParam::Left,
                clicks: Some(1),
            }))
            .await
            .unwrap();
        assert_eq!(res.is_error, Some(true));

        // Capture UI tree, then click @e1 ("Submit" button at bounds 200,300 100x40 => center 250,320).
        let tree_res = server
            .get_ui_tree(Parameters(GetUiTreeParams {
                app_name: None,
                max_depth: None,
                max_nodes: None,
            }))
            .await
            .unwrap();
        assert_eq!(tree_res.is_error, Some(false));

        let click_res = server
            .click_ref(Parameters(ClickRefParams {
                ref_id: "@e1".to_string(),
                button: ClickButtonParam::Left,
                clicks: Some(2),
            }))
            .await
            .unwrap();
        assert_eq!(click_res.is_error, Some(false));

        assert_eq!(
            mock.recorded_actions(),
            vec![RecordedAction::MouseClick {
                x: 250.0,
                y: 320.0,
                button: MouseButton::Left,
                clicks: 2,
            }]
        );
    }

    #[tokio::test]
    async fn type_text_auto_routes_cjk_through_clipboard_and_restores_backup() {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(ServerConfig::default(), mock.clone());

        let res = server
            .type_text(Parameters(TypeTextParams {
                text: "你好，世界🚀".to_string(),
                mode: TypeTextMode::Auto,
                press_enter: true,
                app_name: None,
            }))
            .await
            .unwrap();
        assert_eq!(res.is_error, Some(false));

        // Original clipboard must be restored after pasting.
        assert_eq!(
            mock.clipboard_get_text().unwrap().as_deref(),
            Some("original-clipboard")
        );
        let actions = mock.recorded_actions();
        assert_eq!(
            actions,
            vec![
                RecordedAction::ClipboardSet("你好，世界🚀".to_string()),
                RecordedAction::PressHotkey(vec!["cmd".to_string(), "v".to_string()]),
                RecordedAction::ClipboardSet("original-clipboard".to_string()),
                RecordedAction::PressHotkey(vec!["enter".to_string()]),
            ]
        );
    }

    #[tokio::test]
    async fn blocks_input_when_sensitive_app_or_corner_failsafe_active() {
        let mock = Arc::new(MockBackend::new());
        *mock.frontmost_app.lock().unwrap() = Some(AppIdentity {
            name: "1Password".to_string(),
            pid: 999,
            bundle_name: Some("1Password".to_string()),
            bundle_id: Some("com.1password.1password".to_string()),
        });
        let server = DeskPilotServer::new(ServerConfig::default(), mock.clone());

        let blocked = server
            .mouse_action(Parameters(MouseActionParams {
                action: MouseActionKind::Click,
                x: 300.0,
                y: 300.0,
                end_x: None,
                end_y: None,
            }))
            .await
            .unwrap();
        assert_eq!(blocked.is_error, Some(true));
        assert!(mock.recorded_actions().is_empty());

        // Restore benign app, move pointer to top-left (0, 0) failsafe corner.
        *mock.frontmost_app.lock().unwrap() = Some(AppIdentity {
            name: "Notes".to_string(),
            pid: 100,
            bundle_name: Some("Notes".to_string()),
            bundle_id: Some("com.apple.Notes".to_string()),
        });
        *mock.cursor.lock().unwrap() = Point::new(0.0, 0.0);

        let failsafe = server
            .type_text(Parameters(TypeTextParams {
                text: "hello".to_string(),
                mode: TypeTextMode::Auto,
                press_enter: false,
                app_name: None,
            }))
            .await
            .unwrap();
        assert_eq!(failsafe.is_error, Some(true));
        assert!(mock.recorded_actions().is_empty());
    }

    #[tokio::test]
    async fn blocks_input_when_frontmost_app_cannot_be_read() {
        let mock = Arc::new(MockBackend::new());
        *mock.frontmost_error.lock().unwrap() = Some("simulated query failure".to_string());
        let server = DeskPilotServer::new(ServerConfig::default(), mock.clone());
        let result = server
            .mouse_action(Parameters(MouseActionParams {
                action: MouseActionKind::Click,
                x: 300.0,
                y: 300.0,
                end_x: None,
                end_y: None,
            }))
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(true));
        assert!(mock.recorded_actions().is_empty());
        let ContentBlock::Text(message) = &result.content[0] else {
            panic!("expected text error block");
        };
        assert!(
            message
                .text
                .contains("frontmost application could not be read")
        );
    }

    #[tokio::test]
    async fn targeted_input_checks_failsafe_before_refocusing_app() {
        let mock = Arc::new(MockBackend::new());
        *mock.cursor.lock().unwrap() = Point::new(0.0, 0.0);
        *mock.frontmost_app.lock().unwrap() = Some(AppIdentity {
            name: "Antigravity".to_string(),
            pid: 888,
            bundle_name: None,
            bundle_id: None,
        });
        let server = DeskPilotServer::new(ServerConfig::default(), mock.clone());
        let result = server
            .type_text(Parameters(TypeTextParams {
                text: "hello".to_string(),
                mode: TypeTextMode::Direct,
                press_enter: false,
                app_name: Some("TextEdit".to_string()),
            }))
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(true));
        assert!(mock.recorded_actions().is_empty());
    }

    #[tokio::test]
    async fn dry_run_coordinate_validation_does_not_require_a_display() {
        let mock = Arc::new(MockBackend::new());
        mock.displays.lock().unwrap().clear();
        let server = DeskPilotServer::new(
            ServerConfig {
                dry_run: true,
                disable_failsafe: true,
                ..ServerConfig::default()
            },
            mock.clone(),
        );
        let result = server
            .mouse_action(Parameters(MouseActionParams {
                action: MouseActionKind::Click,
                x: 200.0,
                y: 150.0,
                end_x: None,
                end_y: None,
            }))
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(false));
        assert!(mock.recorded_actions().is_empty());
    }

    #[tokio::test]
    async fn click_ref_auto_refocuses_owner_pid_when_host_steals_focus() {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(ServerConfig::default(), mock.clone());

        let tree_res = server
            .get_ui_tree(Parameters(GetUiTreeParams {
                app_name: None,
                max_depth: None,
                max_nodes: None,
            }))
            .await
            .unwrap();
        assert_eq!(tree_res.is_error, Some(false));

        // Simulate MCP host stealing focus between get_ui_tree and click_ref.
        *mock.frontmost_app.lock().unwrap() = Some(AppIdentity {
            name: "Antigravity".to_string(),
            pid: 9999,
            bundle_name: Some("Antigravity".to_string()),
            bundle_id: None,
        });

        let click_res = server
            .click_ref(Parameters(ClickRefParams {
                ref_id: "@e1".to_string(),
                button: ClickButtonParam::Left,
                clicks: Some(1),
            }))
            .await
            .unwrap();
        assert_eq!(click_res.is_error, Some(false));
        let actions = mock.recorded_actions();
        assert_eq!(
            actions,
            vec![
                RecordedAction::FocusPid(4242),
                RecordedAction::MouseClick {
                    x: 250.0,
                    y: 320.0,
                    button: MouseButton::Left,
                    clicks: 1,
                },
            ]
        );
    }

    #[tokio::test]
    async fn type_text_honors_optional_target_app_name_and_blocks_localized_bundle_id() {
        let mock = Arc::new(MockBackend::new());
        *mock.frontmost_app.lock().unwrap() = Some(AppIdentity {
            name: "Antigravity".to_string(),
            pid: 9999,
            bundle_name: Some("Antigravity".to_string()),
            bundle_id: None,
        });
        let server = DeskPilotServer::new(ServerConfig::default(), mock.clone());

        let res = server
            .type_text(Parameters(TypeTextParams {
                text: "abc".to_string(),
                mode: TypeTextMode::Direct,
                press_enter: false,
                app_name: Some("TextEdit".to_string()),
            }))
            .await
            .unwrap();
        assert_eq!(res.is_error, Some(false));
        assert_eq!(
            mock.recorded_actions(),
            vec![
                RecordedAction::FocusApp {
                    app_name: "TextEdit".to_string(),
                    launch_if_closed: false,
                },
                RecordedAction::TypeTextDirect("abc".to_string()),
            ]
        );

        // When localized "文本编辑" (bundle_name: "TextEdit") is ALREADY frontmost,
        // passing English `app_name: "TextEdit"` must NOT trigger redundant refocus!
        mock.actions.lock().unwrap().clear();
        *mock.frontmost_app.lock().unwrap() = Some(AppIdentity {
            name: "文本编辑".to_string(),
            pid: 7769,
            bundle_name: Some("TextEdit".to_string()),
            bundle_id: Some("com.apple.TextEdit".to_string()),
        });
        let no_refocus = server
            .type_text(Parameters(TypeTextParams {
                text: "xyz".to_string(),
                mode: TypeTextMode::Direct,
                press_enter: false,
                app_name: Some("TextEdit".to_string()),
            }))
            .await
            .unwrap();
        assert_eq!(no_refocus.is_error, Some(false));
        assert_eq!(
            mock.recorded_actions(),
            vec![RecordedAction::TypeTextDirect("xyz".to_string())]
        );
        if let ContentBlock::Text(t) = &no_refocus.content[0] {
            let parsed: serde_json::Value = serde_json::from_str(&t.text).unwrap();
            assert_eq!(parsed["refocused"], serde_json::json!(false));
        }

        // Localized non-English name with sensitive bundle ID must still be blocked.
        *mock.frontmost_app.lock().unwrap() = Some(AppIdentity {
            name: "キーチェーンアクセス".to_string(),
            pid: 7777,
            bundle_name: Some("Keychain Access".to_string()),
            bundle_id: Some("com.apple.keychainaccess".to_string()),
        });
        let blocked = server
            .press_hotkey(Parameters(PressHotkeyParams {
                keys: vec!["cmd".to_string(), "v".to_string()],
                app_name: None,
            }))
            .await
            .unwrap();
        assert_eq!(blocked.is_error, Some(true));

        // focus_app rejection must report 'target application'.
        let focus_blocked = server
            .focus_app(Parameters(FocusAppParams {
                app_name: "Keychain Access".to_string(),
                launch_if_closed: true,
            }))
            .await
            .unwrap();
        assert_eq!(focus_blocked.is_error, Some(true));
        if let ContentBlock::Text(t) = &focus_blocked.content[0] {
            assert!(t.text.contains("target application"));
        } else {
            panic!("expected text error block");
        }
    }

    #[tokio::test]
    async fn take_screenshot_returns_image_block_and_logical_metadata() {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(ServerConfig::default(), mock);

        let res = server
            .take_screenshot(Parameters(TakeScreenshotParams {
                app_name: None,
                region: None,
                max_width: Some(1280),
                format: ScreenshotFormatParam::Jpeg,
            }))
            .await
            .unwrap();
        assert_eq!(res.is_error, Some(false));
        assert_eq!(res.content.len(), 2);
        assert!(matches!(res.content[0], ContentBlock::Image(_)));
        assert!(matches!(res.content[1], ContentBlock::Text(_)));
    }
}
