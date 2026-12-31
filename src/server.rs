mod error;
mod keyboard;

use error::ToolError;
use std::io::Cursor;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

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

use crate::config::ServerConfig;
use crate::coords::{
    Point, Rect, ScreenshotMetadata, compute_scaled_dimensions, validate_point_in_displays,
    validate_region_in_displays,
};
use crate::platform::{
    AppIdentity, MouseButton, PlatformBackend, PointHitResult, ScreenshotTarget, WindowInfo,
};
use crate::safety::{
    ActionRateLimiter, check_active_app_allowed, check_failsafe, check_target_app_allowed,
    normalize_hotkey,
};
use crate::ui_tree::{
    DEFAULT_MAX_DEPTH, DEFAULT_MAX_NODES, ExtractedUiTree, IdentityStatus, REF_CACHE_TTL,
    ResolvedUiRef, TARGET_BOUNDS_TOLERANCE, UiRefCache, UiTreeError, WINDOW_BOUNDS_TOLERANCE,
    WindowSnapshotContext, describe_element, extract_ui_tree, normalize_interactive_role,
    rects_within_tolerance, semantic_subrole_metadata, verify_target_in_live_tree,
};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EmptyParams {}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListWindowsParams {
    /// Return only windows whose OS-reported title matches this exact, case-sensitive string.
    #[serde(default)]
    #[schemars(extend("pattern" = r"\S"))]
    pub window_title: Option<String>,
}

/// Parameters for `focus_app`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FocusAppParams {
    /// Name of the application to bring to the foreground (e.g. "Safari", "Visual Studio Code", "Notes").
    #[schemars(extend("pattern" = r"\S"))]
    pub app_name: String,
    /// Bring the uniquely titled window of an already-running application to the foreground.
    #[serde(default)]
    #[schemars(extend("pattern" = r"\S"))]
    pub window_title: Option<String>,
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
    /// Require the preferred window of app_name to have this exact, case-sensitive title.
    /// If the title cannot be verified, return an error without window contents.
    #[serde(default)]
    #[schemars(extend("pattern" = r"\S"))]
    pub window_title: Option<String>,
    /// Maximum depth returned to the client (default: 8, range: 1..=20). Verification can scan deeper.
    #[serde(default)]
    #[schemars(range(min = 1, max = 20))]
    #[schemars(extend("default" = 8))]
    pub max_depth: Option<usize>,
    /// Maximum number of interactive UI elements returned (default: 150, range: 1..=500).
    #[serde(default)]
    #[schemars(range(min = 1, max = 500))]
    #[schemars(extend("default" = 150))]
    pub max_nodes: Option<usize>,
    /// Return only these case-sensitive normalized roles, such as ["FileItem"] or ["Button"].
    /// Omit or pass [] for every role.
    #[serde(default)]
    #[schemars(length(max = 32))]
    pub roles: Vec<String>,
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
    /// Session-unique reference ID returned by the latest `get_ui_tree` (e.g. "@e5").
    #[schemars(extend("pattern" = r"^\s*@e[0-9]+\s*$"))]
    pub ref_id: String,
    /// Optional opaque `snapshot_id` returned by `get_ui_tree`. When provided, it must match the current active snapshot.
    #[serde(default)]
    #[schemars(extend("pattern" = r"^[A-Za-z0-9_-]+$"))]
    pub snapshot_id: Option<String>,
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
    /// Require the preferred window of app_name to have this exact, case-sensitive title.
    /// If the title or window identity cannot be verified, return an error without an image.
    #[serde(default)]
    #[schemars(extend("pattern" = r"\S"))]
    pub window_title: Option<String>,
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
    /// Target application. Requires window_title. Without snapshot_id it must already be in the foreground.
    #[serde(default)]
    #[schemars(extend("pattern" = r"\S"))]
    pub app_name: Option<String>,
    /// Require this exact focused window and a point inside its unobscured area.
    #[serde(default)]
    #[schemars(extend("pattern" = r"\S"))]
    pub window_title: Option<String>,
    /// Latest title-scoped get_ui_tree snapshot. Allows restoring the captured window if another app took focus.
    #[serde(default)]
    #[schemars(extend("pattern" = r"^[A-Za-z0-9_-]+$"))]
    pub snapshot_id: Option<String>,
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
    /// Require this exact window to be focused before and throughout input. Requires app_name.
    #[serde(default)]
    #[schemars(extend("pattern" = r"\S"))]
    pub window_title: Option<String>,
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
    /// Require this exact window to be focused before sending the key. Requires app_name.
    #[serde(default)]
    #[schemars(extend("pattern" = r"\S"))]
    pub window_title: Option<String>,
}

/// Core `desk-pilot-mcp` server implementing `rmcp::ServerHandler`.
#[derive(Clone)]
pub struct DeskPilotServer {
    config: Arc<ServerConfig>,
    backend: Arc<dyn PlatformBackend>,
    ui_cache: Arc<std::sync::Mutex<UiRefCache>>,
    mutation_lock: Arc<tokio::sync::Mutex<()>>,
    timeline_seq: Arc<AtomicU64>,
    clock: Arc<dyn Fn() -> Instant + Send + Sync>,
    rate_limiter: Arc<ActionRateLimiter>,
    tool_router: ToolRouter<Self>,
}

impl DeskPilotServer {
    pub fn new(config: ServerConfig, backend: Arc<dyn PlatformBackend>) -> Self {
        Self::with_parts(config, backend, UiRefCache::new(), Arc::new(Instant::now))
    }

    fn with_parts(
        config: ServerConfig,
        backend: Arc<dyn PlatformBackend>,
        cache: UiRefCache,
        clock: Arc<dyn Fn() -> Instant + Send + Sync>,
    ) -> Self {
        let cooldown = if config.dry_run {
            Duration::ZERO
        } else {
            config.action_cooldown
        };
        Self {
            config: Arc::new(config),
            backend,
            ui_cache: Arc::new(std::sync::Mutex::new(cache)),
            mutation_lock: Arc::new(tokio::sync::Mutex::new(())),
            timeline_seq: Arc::new(AtomicU64::new(0)),
            clock,
            rate_limiter: Arc::new(ActionRateLimiter::new(cooldown)),
            tool_router: Self::tool_router(),
        }
    }

    fn record_mutation_committed(&self, focused_app: Option<(u32, &str)>) {
        let seq = self.timeline_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let mut cache = self.ui_cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.advance_timeline_seq(seq);
        if let Some((pid, name)) = focused_app {
            cache.invalidate_if_different_pid(pid, name);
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

fn validate_window_title(app_name: Option<&str>, title: Option<&str>) -> Result<(), &'static str> {
    if let Some(title) = title {
        if title.trim().is_empty() {
            return Err("window_title must not be blank when specified");
        }
        if app_name.is_none() {
            return Err("window_title requires app_name");
        }
    }
    Ok(())
}

fn resolve_window_snapshot_context(
    pid: u32,
    bundle_id: Option<String>,
    extracted: &ExtractedUiTree,
    windows: Option<&[WindowInfo]>,
    frontmost_pid: Option<u32>,
    scoped_title: Option<String>,
) -> WindowSnapshotContext {
    let window_title = extracted.snapshot.window_title.clone();
    let window_bounds = extracted.window_bounds;
    let mut window_id = None;
    let mut window_ambiguous = false;

    if let Some(title) = scoped_title.as_deref() {
        if let (Some(windows), Some(bounds)) = (windows, window_bounds) {
            let mut candidates = windows.iter().filter(|window| {
                window.pid == pid
                    && window.window_id != 0
                    && !window.is_minimized
                    && !window.is_stage_manager_thumbnail
                    && (window.title.is_empty() || window.title == title)
                    && rects_within_tolerance(window.bounds, bounds, WINDOW_BOUNDS_TOLERANCE)
            });
            let matched = candidates.next();
            if candidates.next().is_none() {
                window_id = matched.map(|window| window.window_id);
            }
        }
    } else if let Some(windows) = windows {
        let mut candidates: Vec<&WindowInfo> = windows
            .iter()
            .filter(|w| w.pid == pid && !w.is_minimized && !w.is_stage_manager_thumbnail)
            .collect();

        if candidates.len() > 1
            && let Some(bounds) = window_bounds
        {
            let by_bounds: Vec<&WindowInfo> = candidates
                .iter()
                .copied()
                .filter(|w| rects_within_tolerance(w.bounds, bounds, WINDOW_BOUNDS_TOLERANCE))
                .collect();
            if !by_bounds.is_empty() {
                candidates = by_bounds;
            }
        }

        if candidates.len() > 1
            && let Some(ref title) = window_title
        {
            let by_title: Vec<&WindowInfo> = candidates
                .iter()
                .copied()
                .filter(|w| !w.title.is_empty() && w.title == *title)
                .collect();
            if !by_title.is_empty() {
                candidates = by_title;
            }
        }

        if candidates.len() == 1 {
            window_id = Some(candidates[0].window_id);
        } else if candidates.len() > 1 {
            let front_matches: Vec<&WindowInfo> = candidates
                .iter()
                .copied()
                .filter(|w| w.is_frontmost)
                .collect();
            if frontmost_pid == Some(pid) && front_matches.len() == 1 {
                window_id = Some(front_matches[0].window_id);
            } else {
                window_ambiguous = true;
            }
        }
    }

    WindowSnapshotContext {
        bundle_id,
        window_id,
        window_title,
        scoped_title,
        window_bounds,
        window_ambiguous,
    }
}

fn verify_frontmost_matches_expected(
    front: &AppIdentity,
    expected: &ResolvedUiRef,
) -> Result<(), ToolError> {
    if expected.pid > 0 && front.pid != expected.pid {
        return Err(UiTreeError::TargetChanged(format!(
            "frontmost application is '{}' (pid {}), expected '{}' (pid {}).",
            front.name, front.pid, expected.app_name, expected.pid
        ))
        .into());
    }
    if let (Some(exp_bid), Some(front_bid)) = (
        expected.window.bundle_id.as_deref(),
        front.bundle_id.as_deref(),
    ) && exp_bid != front_bid
    {
        return Err(UiTreeError::TargetChanged(format!(
            "frontmost application bundle_id is '{front_bid}', expected '{exp_bid}'."
        ))
        .into());
    }
    Ok(())
}

fn verify_live_window_and_occlusion<'a>(
    resolved: &ResolvedUiRef,
    windows: &'a [WindowInfo],
) -> Result<&'a WindowInfo, ToolError> {
    if resolved.window.window_ambiguous {
        return Err(UiTreeError::TargetChanged(
            "multiple indistinguishable windows existed when this snapshot was captured; cannot uniquely verify the active window."
                .into(),
        )
        .into());
    }

    let pid_windows: Vec<(usize, &WindowInfo)> = windows
        .iter()
        .enumerate()
        .filter(|(_, w)| w.pid == resolved.pid && !w.is_minimized)
        .collect();

    if pid_windows.is_empty() {
        return Err(UiTreeError::TargetChanged(format!(
            "no visible onscreen window found for '{}' (pid {}).",
            resolved.app_name, resolved.pid
        ))
        .into());
    }

    let (active_z, active_win) = pid_windows
        .iter()
        .copied()
        .find(|(_, w)| w.is_frontmost)
        .or_else(|| {
            pid_windows
                .iter()
                .copied()
                .find(|(_, w)| !w.is_stage_manager_thumbnail)
        })
        .unwrap_or(pid_windows[0]);

    if active_win.is_stage_manager_thumbnail {
        return Err(UiTreeError::TargetChanged(format!(
            "target window for '{}' is currently collapsed as a Stage Manager thumbnail.",
            resolved.app_name
        ))
        .into());
    }

    if let Some(expected_wid) = resolved.window.window_id {
        if active_win.window_id != expected_wid {
            return Err(UiTreeError::TargetChanged(format!(
                "active window for '{}' changed from window_id {expected_wid} to window_id {}.",
                resolved.app_name, active_win.window_id
            ))
            .into());
        }
    } else if pid_windows
        .iter()
        .filter(|(_, w)| !w.is_stage_manager_thumbnail)
        .count()
        > 1
    {
        return Err(UiTreeError::TargetChanged(format!(
            "multiple visible windows exist for '{}' (pid {}) and the original window was not uniquely bound.",
            resolved.app_name, resolved.pid
        ))
        .into());
    }

    if let Some(exp_title) = resolved
        .window
        .scoped_title
        .as_ref()
        .or(resolved.window.window_title.as_ref())
        && !active_win.title.is_empty()
        && active_win.title != *exp_title
    {
        return Err(UiTreeError::TargetChanged(format!(
            "active window title changed from '{exp_title}' to '{}'.",
            active_win.title
        ))
        .into());
    }

    let target_center = resolved.element.center;
    let target_bounds = resolved.element.bounds;

    if !active_win.bounds.contains(target_center) {
        return Err(UiTreeError::TargetChanged(format!(
            "active window '{}' (window_id {}, bounds {:.0},{:.0} {:.0}x{:.0}) does not contain target click point ({:.1}, {:.1}).",
            active_win.title,
            active_win.window_id,
            active_win.bounds.x,
            active_win.bounds.y,
            active_win.bounds.width,
            active_win.bounds.height,
            target_center.x,
            target_center.y
        ))
        .into());
    }

    if let Some(snap_wb) = resolved.window.window_bounds
        && !rects_within_tolerance(snap_wb, active_win.bounds, WINDOW_BOUNDS_TOLERANCE)
    {
        return Err(UiTreeError::TargetChanged(format!(
            "active window geometry ({:.0},{:.0} {:.0}x{:.0}) differs from snapshot window geometry ({:.0},{:.0} {:.0}x{:.0}).",
            active_win.bounds.x,
            active_win.bounds.y,
            active_win.bounds.width,
            active_win.bounds.height,
            snap_wb.x,
            snap_wb.y,
            snap_wb.width,
            snap_wb.height
        ))
        .into());
    }

    for above in &windows[..active_z] {
        if above.is_minimized || above.is_stage_manager_thumbnail {
            continue;
        }
        if above.bounds.contains(target_center) || above.bounds.intersect(target_bounds).is_some() {
            return Err(UiTreeError::TargetChanged(format!(
                "target control is occluded by higher window '{}' (window_id {}, app '{}').",
                above.title, above.window_id, above.app_name
            ))
            .into());
        }
    }

    Ok(active_win)
}

fn verify_live_window_ax_consistency(
    active_win: &WindowInfo,
    live_extracted: &ExtractedUiTree,
) -> Result<(), ToolError> {
    if let Some(ax_bounds) = live_extracted.window_bounds
        && !rects_within_tolerance(active_win.bounds, ax_bounds, WINDOW_BOUNDS_TOLERANCE)
    {
        return Err(UiTreeError::TargetChanged(format!(
            "window server bounds ({:.0},{:.0} {:.0}x{:.0}) contradict accessibility window bounds ({:.0},{:.0} {:.0}x{:.0}).",
            active_win.bounds.x,
            active_win.bounds.y,
            active_win.bounds.width,
            active_win.bounds.height,
            ax_bounds.x,
            ax_bounds.y,
            ax_bounds.width,
            ax_bounds.height
        ))
        .into());
    }
    Ok(())
}

fn is_explicit_overlay_hit_role(role: &str, subrole: Option<&str>) -> bool {
    matches!(
        role,
        "AXSheet"
            | "AXDialog"
            | "AXPopover"
            | "AXMenu"
            | "AXWindow"
            | "AXDrawer"
            | "AXHelpTag"
            | "AXApplication"
            | "AXSystemWide"
            | "Sheet"
            | "Dialog"
            | "Popover"
            | "Menu"
            | "Window"
    ) || matches!(
        subrole,
        Some("AXDialog" | "AXSystemDialog" | "AXFloatingWindow" | "AXSystemFloatingWindow")
    )
}

fn is_rect_contained_within(inner: Rect, outer: Rect, tolerance: f64) -> bool {
    !inner.is_empty()
        && !outer.is_empty()
        && inner.x >= outer.x - tolerance
        && inner.y >= outer.y - tolerance
        && inner.x + inner.width <= outer.x + outer.width + tolerance
        && inner.y + inner.height <= outer.y + outer.height + tolerance
}

fn verify_point_hit_result(
    resolved: &ResolvedUiRef,
    result: PointHitResult,
) -> Result<(), ToolError> {
    let hit = match result {
        PointHitResult::Unsupported if resolved.fingerprint.role != "FileItem" => return Ok(()),
        PointHitResult::Unsupported => {
            return Err(UiTreeError::TargetChanged(
                "Accessibility hit-testing could not verify the Finder item.".into(),
            )
            .into());
        }
        PointHitResult::NoElement => {
            return Err(UiTreeError::TargetChanged(format!(
                "accessibility hit-test reported no element at target click point ({:.1}, {:.1}).",
                resolved.element.center.x, resolved.element.center.y
            ))
            .into());
        }
        PointHitResult::Hit(hit) => hit,
    };

    if hit.pid != resolved.pid {
        return Err(UiTreeError::TargetChanged(format!(
            "point ({:.1}, {:.1}) is currently covered by another process (pid {}, expected pid {}).",
            resolved.element.center.x, resolved.element.center.y, hit.pid, resolved.pid
        ))
        .into());
    }

    let raw_role = hit
        .role
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ToolError::from(UiTreeError::TargetChanged(format!(
                "accessibility hit-test at ({:.1}, {:.1}) returned no role attribute; cannot confirm target.",
                resolved.element.center.x, resolved.element.center.y
            )))
        })?;

    let hit_bounds = hit.bounds.filter(|b| !b.is_empty()).ok_or_else(|| {
        ToolError::from(UiTreeError::TargetChanged(format!(
            "accessibility hit-test at ({:.1}, {:.1}) returned no valid bounds for '{raw_role}'; cannot confirm target.",
            resolved.element.center.x, resolved.element.center.y
        )))
    })?;

    if is_explicit_overlay_hit_role(raw_role, hit.subrole.as_deref()) {
        return Err(UiTreeError::TargetChanged(format!(
            "accessibility hit-test at ({:.1}, {:.1}) landed on overlay/window role '{raw_role}' covering target.",
            resolved.element.center.x, resolved.element.center.y
        ))
        .into());
    }

    let hit_id = hit
        .identifier
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let hit_title = hit
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if resolved.fingerprint.role == "FileItem" {
        if raw_role == "AXImage"
            && hit.subrole.as_deref() == Some("AXFinderItem")
            && hit_id.is_some()
            && hit_id == resolved.fingerprint.identifier.as_deref()
            && rects_within_tolerance(hit_bounds, resolved.element.bounds, TARGET_BOUNDS_TOLERANCE)
        {
            return Ok(());
        }
        return Err(UiTreeError::TargetChanged(
            "Accessibility hit-testing did not identify the expected Finder item.".into(),
        )
        .into());
    }

    // 1. Independent interactive control: must match role, subrole, identifier, title, and bounds.
    if let Some(hit_role) = normalize_interactive_role(raw_role, hit.subrole.as_deref()) {
        if hit_role != resolved.fingerprint.role {
            return Err(UiTreeError::TargetChanged(format!(
                "accessibility hit-test at ({:.1}, {:.1}) resolved to a conflicting interactive control ({}, expected {}).",
                resolved.element.center.x,
                resolved.element.center.y,
                describe_element(hit_role, hit_title),
                describe_element(
                    &resolved.fingerprint.role,
                    resolved.fingerprint.title.as_deref()
                )
            ))
            .into());
        }

        let (norm_hit_subrole, _) = semantic_subrole_metadata(hit.subrole.as_deref());
        let expected_subrole = resolved.fingerprint.subrole.as_deref();
        if norm_hit_subrole != expected_subrole {
            return Err(UiTreeError::TargetChanged(format!(
                "accessibility hit-test at ({:.1}, {:.1}) returned conflicting subrole '{}' (expected '{}').",
                resolved.element.center.x, resolved.element.center.y,
                norm_hit_subrole.unwrap_or("<none>"), expected_subrole.unwrap_or("<none>")
            ))
            .into());
        }

        if let Some(hid) = hit_id
            && resolved.fingerprint.identifier.as_deref() != Some(hid)
        {
            return Err(UiTreeError::TargetChanged(format!(
                "accessibility hit-test at ({:.1}, {:.1}) returned a different identifier ('{hid}', expected '{}').",
                resolved.element.center.x,
                resolved.element.center.y,
                resolved.fingerprint.identifier.as_deref().unwrap_or("<none>")
            ))
            .into());
        }

        if let (Some(ht), Some(et)) = (hit_title, resolved.fingerprint.title.as_deref())
            && ht != et
        {
            return Err(UiTreeError::TargetChanged(format!(
                "accessibility hit-test at ({:.1}, {:.1}) resolved to a different control ({}).",
                resolved.element.center.x,
                resolved.element.center.y,
                describe_element(hit_role, Some(ht))
            ))
            .into());
        }

        if !rects_within_tolerance(hit_bounds, resolved.element.bounds, TARGET_BOUNDS_TOLERANCE) {
            return Err(UiTreeError::TargetChanged(format!(
                "accessibility hit-test at ({:.1}, {:.1}) returned a control with conflicting bounds ({:.1},{:.1} {:.1}x{:.1}).",
                resolved.element.center.x,
                resolved.element.center.y,
                hit_bounds.x,
                hit_bounds.y,
                hit_bounds.width,
                hit_bounds.height
            ))
            .into());
        }

        return Ok(());
    }

    // 2. Interactive row targets (`SidebarItem` / `ListItem`) hitting their own `AXRow`/`AXCell`.
    if matches!(
        resolved.fingerprint.role.as_str(),
        "SidebarItem" | "ListItem"
    ) && matches!(raw_role, "AXRow" | "Row" | "AXCell" | "Cell")
    {
        if !is_rect_contained_within(hit_bounds, resolved.element.bounds, TARGET_BOUNDS_TOLERANCE) {
            return Err(UiTreeError::TargetChanged(format!(
                "accessibility hit-test row/cell bounds ({:.1},{:.1} {:.1}x{:.1}) extend outside target row.",
                hit_bounds.x, hit_bounds.y, hit_bounds.width, hit_bounds.height
            ))
            .into());
        }
        if let Some(hid) = hit_id
            && resolved.fingerprint.identifier.as_deref() != Some(hid)
        {
            return Err(UiTreeError::TargetChanged(format!(
                "accessibility hit-test row/cell returned conflicting identifier '{hid}'."
            ))
            .into());
        }
        if let (Some(ht), Some(et)) = (hit_title, resolved.fingerprint.title.as_deref())
            && ht != et
        {
            return Err(UiTreeError::TargetChanged(format!(
                "accessibility hit-test row/cell returned conflicting title '{ht}' (expected '{et}')."
            ))
            .into());
        }
        return Ok(());
    }

    // 3. Proven decorative non-interactive child (`AXStaticText` / `AXImage`) strictly contained
    // inside the target's bounds with consistent attribution.
    if matches!(
        raw_role,
        "AXStaticText" | "StaticText" | "AXImage" | "Image"
    ) {
        let contains_point = hit_bounds.contains(resolved.element.center)
            || is_rect_contained_within(
                Rect::new(
                    resolved.element.center.x,
                    resolved.element.center.y,
                    0.5,
                    0.5,
                ),
                hit_bounds,
                TARGET_BOUNDS_TOLERANCE,
            );
        if !is_rect_contained_within(hit_bounds, resolved.element.bounds, TARGET_BOUNDS_TOLERANCE)
            || !contains_point
        {
            return Err(UiTreeError::TargetChanged(format!(
                "decorative hit '{raw_role}' ({:.1},{:.1} {:.1}x{:.1}) is not strictly contained within target bounds.",
                hit_bounds.x, hit_bounds.y, hit_bounds.width, hit_bounds.height
            ))
            .into());
        }
        if let (Some(hid), Some(exp_id)) = (hit_id, resolved.fingerprint.identifier.as_deref())
            && hid != exp_id
        {
            return Err(UiTreeError::TargetChanged(format!(
                "decorative hit '{raw_role}' returned conflicting identifier '{hid}' (expected '{exp_id}')."
            ))
            .into());
        }
        if let (Some(ht), Some(et)) = (hit_title, resolved.fingerprint.title.as_deref())
            && ht != et
        {
            return Err(UiTreeError::TargetChanged(format!(
                "decorative hit '{raw_role}' returned conflicting label '{ht}' (expected '{et}')."
            ))
            .into());
        }
        return Ok(());
    }

    // 4. Reject unknown or non-target container roles conservatively rather than assuming they
    // are decorative children.
    Err(UiTreeError::TargetChanged(format!(
        "accessibility hit-test at ({:.1}, {:.1}) returned unexpected non-target role '{raw_role}'.",
        resolved.element.center.x, resolved.element.center.y
    ))
    .into())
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
    async fn list_windows(
        &self,
        Parameters(params): Parameters<ListWindowsParams>,
    ) -> Result<CallToolResult, ErrorData> {
        if params
            .window_title
            .as_deref()
            .is_some_and(|title| title.trim().is_empty())
        {
            return Ok(Self::invalid(
                "window_title must not be blank when specified",
            ));
        }
        let backend = Arc::clone(&self.backend);
        let result = tokio::task::spawn_blocking(move || backend.list_windows()).await;

        match result {
            Ok(Ok(mut windows)) => {
                if let Some(title) = params.window_title {
                    windows.retain(|window| window.title == title);
                }
                Ok(CallToolResult::structured(json!({
                    "count": windows.len(),
                    "windows": windows,
                })))
            }
            Ok(Err(err)) => Ok(Self::tool_err(err)),
            Err(join_err) => Ok(Self::tool_err(join_err)),
        }
    }

    /// Bring a target application to the foreground, optionally launching it if closed.
    /// If macOS does not confirm activation, ask the user to bring the intended window forward.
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
        if let Err(message) = validate_window_title(Some(trimmed), params.window_title.as_deref()) {
            return Ok(Self::invalid(message));
        }
        if params.window_title.is_some() && params.launch_if_closed {
            return Ok(Self::invalid(
                "window_title requires an already-running application",
            ));
        }
        if let Err(err) = check_target_app_allowed(Some(trimmed), None, &self.config) {
            return Ok(Self::tool_err(err));
        }
        let _mutation_guard = self.mutation_lock.lock().await;
        if let Err(err) = self.enforce_mutation_guardrails().await {
            return Ok(Self::tool_err(err));
        }

        if self.config.dry_run {
            return Ok(CallToolResult::structured(json!({
                "dry_run": true,
                "action": "focus_app",
                "app_name": trimmed,
                "window_title": params.window_title,
                "launch_if_closed": params.launch_if_closed,
            })));
        }

        let backend = Arc::clone(&self.backend);
        let app_name = trimmed.to_string();
        let launch_if_closed = params.launch_if_closed;
        let window_title = params.window_title;
        let expected_title = window_title.clone();
        let result = tokio::task::spawn_blocking(move || {
            if let Some(title) = expected_title {
                backend.focus_window(&app_name, &title)
            } else {
                backend.focus_app(&app_name, launch_if_closed)
            }
        })
        .await;

        match result {
            Ok(Ok(identity)) => {
                self.record_mutation_committed(Some((identity.pid, identity.name.as_str())));
                Ok(CallToolResult::structured(json!({
                    "dry_run": false,
                    "action": "focus_app",
                    "focused": true,
                    "app": identity,
                    "window_title": window_title,
                })))
            }
            Ok(Err(err)) => Ok(Self::tool_err(err)),
            Err(join_err) => Ok(Self::tool_err(join_err)),
        }
    }

    /// Inspect interactive controls through the Accessibility tree and publish a snapshot with an
    /// opaque `snapshot_id` and session-unique monotonic `@eN` refs (not always starting at `@e1`).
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
        if params.roles.len() > 32
            || params
                .roles
                .iter()
                .any(|role| role.is_empty() || role.trim() != role)
        {
            return Ok(Self::invalid("Use up to 32 nonblank exact role names"));
        }
        if params
            .app_name
            .as_deref()
            .is_some_and(|name| name.trim().is_empty())
        {
            return Ok(Self::invalid("app_name must not be blank when specified"));
        }
        if let Err(message) =
            validate_window_title(params.app_name.as_deref(), params.window_title.as_deref())
        {
            return Ok(Self::invalid(message));
        }
        let app_name = params.app_name;
        let window_title = params.window_title;
        let read_seq = self.timeline_seq.fetch_add(1, Ordering::AcqRel) + 1;

        let backend = Arc::clone(&self.backend);
        let result = tokio::task::spawn_blocking(move || {
            let capture = backend.read_raw_ui_tree(
                app_name.as_deref(),
                window_title.as_deref(),
                max_depth,
                max_nodes,
            )?;
            let windows = backend.list_windows().ok();
            let frontmost_pid = backend.get_frontmost_app().ok().flatten().map(|a| a.pid);
            let extracted = extract_ui_tree(
                &capture.roots,
                capture.app_name,
                capture.pid,
                capture.window_title,
                capture.window_bounds,
                max_depth,
                max_nodes,
                &params.roles,
                capture.raw_truncated,
            );
            let window_ctx = resolve_window_snapshot_context(
                capture.pid,
                capture.bundle_id,
                &extracted,
                windows.as_deref(),
                frontmost_pid,
                window_title,
            );
            Ok::<_, crate::platform::PlatformError>((extracted, window_ctx))
        })
        .await;

        match result {
            Ok(Ok((extracted, window_ctx))) => {
                let published = {
                    let mut cache = self.ui_cache.lock().unwrap_or_else(|e| e.into_inner());
                    match cache.publish_extracted_at(
                        read_seq,
                        extracted,
                        window_ctx,
                        (self.clock)(),
                    ) {
                        Ok(snap) => snap,
                        Err(err) => return Ok(Self::tool_err(err)),
                    }
                };
                match serde_json::to_value(&published) {
                    Ok(val) => Ok(CallToolResult::structured(val)),
                    Err(e) => Ok(Self::tool_err(e)),
                }
            }
            Ok(Err(err)) => Ok(Self::tool_err(err)),
            Err(join_err) => Ok(Self::tool_err(join_err)),
        }
    }

    /// Click an enabled interactive element using its session-unique `@eN` ref (and optional
    /// `snapshot_id`) from the latest `get_ui_tree`. Live clicks re-verify app, window, identity,
    /// enabled state, visibility, and bounds before dispatch. Refresh `get_ui_tree` on stale errors.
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
            let cache = self.ui_cache.lock().unwrap_or_else(|e| e.into_inner());
            match cache.resolve_with_owner_at(
                &params.ref_id,
                params.snapshot_id.as_deref(),
                (self.clock)(),
                REF_CACHE_TTL,
            ) {
                Ok(r) => r,
                Err(err) => return Ok(Self::tool_err(err)),
            }
        };

        // Reject disabled controls, policy-blocked apps, and unidentifiable targets before any
        // focus, rate-limit, or pointer side effects.
        if !resolved.element.enabled {
            return Ok(Self::tool_err(UiTreeError::ElementDisabled {
                ref_id: resolved.element.ref_id.clone(),
                target_label: describe_element(
                    &resolved.element.role,
                    resolved.element.title.as_deref(),
                ),
            }));
        }
        if let Err(err) = check_target_app_allowed(
            Some(&resolved.app_name),
            resolved.window.bundle_id.as_deref(),
            &self.config,
        ) {
            return Ok(Self::tool_err(err));
        }
        if let Err(err) = self.validate_logical_point(resolved.element.center).await {
            return Ok(Self::tool_err(err));
        }

        let button: MouseButton = params.button.into();
        if self.config.dry_run {
            if let Err(err) = self.enforce_mutation_guardrails().await {
                return Ok(Self::tool_err(err));
            }
            return Ok(CallToolResult::structured(json!({
                "dry_run": true,
                "action": "click_ref",
                "snapshot_id": resolved.snapshot_id,
                "ref_id": resolved.element.ref_id,
                "app_name": resolved.app_name,
                "pid": resolved.pid,
                "role": resolved.element.role,
                "title": resolved.element.title,
                "button": params.button,
                "clicks": clicks,
                "clicked_at": resolved.element.center,
                "enabled": resolved.element.enabled,
            })));
        }

        // Reject targets whose snapshot identity is already ambiguous, unproven due to incomplete
        // traversal, or lacks evidence before attempting any window focus change.
        match resolved.identity_status {
            IdentityStatus::UniqueByIdentifier | IdentityStatus::UniqueBySemanticContext => {}
            IdentityStatus::Ambiguous { count } => {
                return Ok(Self::tool_err(UiTreeError::TargetChanged(format!(
                    "{} matches {count} indistinguishable controls in the snapshot and cannot be uniquely verified.",
                    describe_element(&resolved.element.role, resolved.element.title.as_deref())
                ))));
            }
            IdentityStatus::IncompleteTraversal => {
                return Ok(Self::tool_err(UiTreeError::TargetChanged(format!(
                    "accessibility tree traversal was incomplete when {} was snapshotted, so uniqueness could not be proven.",
                    describe_element(&resolved.element.role, resolved.element.title.as_deref())
                ))));
            }
            IdentityStatus::InsufficientEvidence => {
                return Ok(Self::tool_err(UiTreeError::TargetChanged(format!(
                    "{} lacks an identifier, title, description, or semantic subrole for safe verification.",
                    resolved.element.role
                ))));
            }
        }
        if resolved.window.window_ambiguous {
            return Ok(Self::tool_err(UiTreeError::TargetChanged(
                "multiple indistinguishable windows existed when this snapshot was captured; cannot uniquely verify the active window."
                    .into(),
            )));
        }
        if resolved.window.scoped_title.is_some() && resolved.window.window_id.is_none() {
            return Ok(Self::tool_err(UiTreeError::TargetChanged(
                "The scoped snapshot could not be matched to a unique visible window. Focus the requested window and capture a fresh snapshot.".into(),
            )));
        }

        let _mutation_guard = self.mutation_lock.lock().await;

        // Re-check snapshot currency once mutation_lock is acquired.
        {
            let cache = self.ui_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(err) = cache.ensure_snapshot_current_at(
                &resolved.snapshot_id,
                (self.clock)(),
                REF_CACHE_TTL,
            ) {
                return Ok(Self::tool_err(err));
            }
        }

        // Pre-rate-limit safety check (failsafe + active app blocklist + frontmost readability)
        // so blocked/failsafe states never consume a rate-limit slot or trigger focus side effects.
        {
            let backend_pre = Arc::clone(&self.backend);
            let config = Arc::clone(&self.config);
            let pre_safety = tokio::task::spawn_blocking(move || -> Result<(), ToolError> {
                Self::check_cursor(backend_pre.as_ref(), &config)?;
                let current = Self::active_app(backend_pre.as_ref())?;
                check_active_app_allowed(
                    Some(&current.name),
                    current.bundle_id.as_deref(),
                    &config,
                )?;
                Ok(())
            })
            .await;

            match pre_safety {
                Ok(Ok(())) => {}
                Ok(Err(err)) => return Ok(Self::tool_err(err)),
                Err(join_err) => return Ok(Self::tool_err(join_err)),
            }
        }

        // Apply cooldown/burst rate limit before any focus side effect and before final live
        // verification so rate-limited calls never refocus and changes during cooldown are caught.
        if let Err(err) = self.rate_limiter.acquire().await {
            return Ok(Self::tool_err(err));
        }

        // Ensure no newer snapshot was published during rate-limit wait.
        {
            let cache = self.ui_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(err) = cache.ensure_snapshot_current_at(
                &resolved.snapshot_id,
                (self.clock)(),
                REF_CACHE_TTL,
            ) {
                return Ok(Self::tool_err(err));
            }
        }

        // Re-check failsafe & active app after rate-limit wait, then re-verify snapshot currency
        // right before calling `focus_pid` so a newly published snapshot never triggers stale refocus.
        let refocused = {
            let backend_focus = Arc::clone(&self.backend);
            let config = Arc::clone(&self.config);
            let ui_cache = Arc::clone(&self.ui_cache);
            let timeline_seq = Arc::clone(&self.timeline_seq);
            let clock = Arc::clone(&self.clock);
            let expected_snapshot_id = resolved.snapshot_id.clone();
            let owner_pid = resolved.pid;
            let scoped_title = resolved.window.scoped_title.clone();
            let window_id = resolved.window.window_id;
            let bundle_id = resolved.window.bundle_id.clone();
            let focus_check = tokio::task::spawn_blocking(move || -> Result<bool, ToolError> {
                Self::check_cursor(backend_focus.as_ref(), &config)?;
                let current = Self::active_app(backend_focus.as_ref())?;
                check_active_app_allowed(
                    Some(&current.name),
                    current.bundle_id.as_deref(),
                    &config,
                )?;
                if owner_pid == 0 || current.pid == owner_pid {
                    return Ok(false);
                }
                {
                    let cache = ui_cache.lock().unwrap_or_else(|e| e.into_inner());
                    cache.ensure_snapshot_current_at(
                        &expected_snapshot_id,
                        (clock)(),
                        REF_CACHE_TTL,
                    )?;
                }
                if let Some(title) = scoped_title.as_deref() {
                    let id = window_id.ok_or(crate::platform::PlatformError::WindowNotConfirmed)?;
                    backend_focus.restore_window(owner_pid, bundle_id.as_deref(), id, title)?;
                } else {
                    backend_focus.focus_pid(owner_pid)?;
                }
                {
                    let seq = timeline_seq.fetch_add(1, Ordering::AcqRel) + 1;
                    let mut cache = ui_cache.lock().unwrap_or_else(|e| e.into_inner());
                    cache.advance_timeline_seq(seq);
                }
                Ok(true)
            })
            .await;

            match focus_check {
                Ok(Ok(did_refocus)) => {
                    if did_refocus {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                        let cache = self.ui_cache.lock().unwrap_or_else(|e| e.into_inner());
                        if let Err(err) = cache.ensure_snapshot_current_at(
                            &resolved.snapshot_id,
                            (self.clock)(),
                            REF_CACHE_TTL,
                        ) {
                            return Ok(Self::tool_err(err));
                        }
                    }
                    did_refocus
                }
                Ok(Err(err)) => return Ok(Self::tool_err(err)),
                Err(join_err) => return Ok(Self::tool_err(join_err)),
            }
        };

        // Live pre-dispatch verification + final post-AX safety/frontmost/snapshot re-check +
        // single HID mouse click in one blocking execution unit (no extra thread-pool re-queue
        // between final check and dispatch; `ui_cache` lock is never held across OS calls).
        let dispatch_result = {
            let backend = Arc::clone(&self.backend);
            let config = Arc::clone(&self.config);
            let ui_cache = Arc::clone(&self.ui_cache);
            let timeline_seq = Arc::clone(&self.timeline_seq);
            let clock = Arc::clone(&self.clock);
            let expected = resolved.clone();
            tokio::task::spawn_blocking(move || -> Result<(), ToolError> {
                Self::check_cursor(backend.as_ref(), &config)?;
                let front = Self::active_app(backend.as_ref())?;
                check_active_app_allowed(Some(&front.name), front.bundle_id.as_deref(), &config)?;
                verify_frontmost_matches_expected(&front, &expected)?;

                let displays = backend.get_displays()?;
                validate_point_in_displays(expected.element.center, &displays)?;

                let windows = backend.list_windows()?;
                let active_win = verify_live_window_and_occlusion(&expected, &windows)?;

                let live_capture = backend.read_raw_ui_tree_for_pid(
                    expected.pid,
                    expected.max_depth,
                    expected.max_nodes,
                )?;
                let live_extracted = extract_ui_tree(
                    &live_capture.roots,
                    live_capture.app_name,
                    live_capture.pid,
                    live_capture.window_title,
                    live_capture.window_bounds,
                    expected.max_depth,
                    expected.max_nodes,
                    &[],
                    live_capture.raw_truncated,
                );
                verify_live_window_ax_consistency(active_win, &live_extracted)?;
                let live_el = verify_target_in_live_tree(
                    &expected.element.ref_id,
                    &expected.fingerprint,
                    expected.identity_status,
                    &expected.window,
                    &live_extracted,
                )?;
                validate_point_in_displays(live_el.center, &displays)?;

                let hit_result = backend.hit_test_point(expected.element.center)?;
                verify_point_hit_result(&expected, hit_result)?;

                // Re-query WindowServer after slow AX walk and hit-test to catch same-PID window
                // replacement, geometry drift, or new Z-order occlusion that occurred mid-walk.
                let post_windows = backend.list_windows()?;
                let post_active_win = verify_live_window_and_occlusion(&expected, &post_windows)?;
                verify_live_window_ax_consistency(post_active_win, &live_extracted)?;
                if let Some(title) = expected.window.scoped_title.as_deref() {
                    let focused = backend.focused_window(expected.pid, title)?;
                    if Some(focused.window_id) != expected.window.window_id
                        || !rects_within_tolerance(
                            focused.bounds,
                            post_active_win.bounds,
                            WINDOW_BOUNDS_TOLERANCE,
                        )
                    {
                        return Err(crate::platform::PlatformError::WindowNotConfirmed.into());
                    }
                }

                // Final safety, frontmost, and snapshot currency check immediately before the
                // first pointer side effect, catching any change that occurred during AX walk
                // or post-walk window re-verification.
                Self::check_cursor(backend.as_ref(), &config)?;
                let final_front = Self::active_app(backend.as_ref())?;
                check_active_app_allowed(
                    Some(&final_front.name),
                    final_front.bundle_id.as_deref(),
                    &config,
                )?;
                verify_frontmost_matches_expected(&final_front, &expected)?;

                {
                    let mut cache = ui_cache.lock().unwrap_or_else(|e| e.into_inner());
                    cache.ensure_snapshot_current_at(
                        &expected.snapshot_id,
                        (clock)(),
                        REF_CACHE_TTL,
                    )?;
                    let pre_seq = timeline_seq.fetch_add(1, Ordering::AcqRel) + 1;
                    cache.advance_timeline_seq(pre_seq);
                }

                let center = expected.element.center;
                backend.mouse_click(center.x, center.y, button, clicks)?;

                {
                    let post_seq = timeline_seq.fetch_add(1, Ordering::AcqRel) + 1;
                    let mut cache = ui_cache.lock().unwrap_or_else(|e| e.into_inner());
                    cache.advance_timeline_seq(post_seq);
                }

                Ok(())
            })
            .await
        };

        match dispatch_result {
            Ok(Ok(())) => Ok(CallToolResult::structured(json!({
                "dry_run": false,
                "action": "click_ref",
                "clicked": true,
                "snapshot_id": resolved.snapshot_id,
                "ref_id": resolved.element.ref_id,
                "app_name": resolved.app_name,
                "pid": resolved.pid,
                "refocused": refocused,
                "role": resolved.element.role,
                "title": resolved.element.title,
                "button": params.button,
                "clicks": clicks,
                "clicked_at": resolved.element.center,
                "enabled": resolved.element.enabled,
            }))),
            Ok(Err(err)) => Ok(Self::tool_err(err)),
            Err(join_err) => Ok(Self::tool_err(join_err)),
        }
    }

    /// Capture the primary screen, a logical region, or an application's main window.
    /// The response contains an image block followed by metadata with logical coordinate conversion.
    /// If the metadata warns about a Stage Manager thumbnail, focus the target app and capture again
    /// when authorized. Check that the new image contains the expanded window before using its coordinates.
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
        if let Err(message) =
            validate_window_title(params.app_name.as_deref(), params.window_title.as_deref())
        {
            return Ok(Self::invalid(message));
        }

        let target = if let Some(app_name) = params.app_name {
            let trimmed = app_name.trim().to_string();
            if trimmed.is_empty() {
                return Ok(Self::invalid("app_name must not be empty when specified"));
            }
            ScreenshotTarget::AppWindow {
                app_name: trimmed,
                window_title: params.window_title,
            }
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

        let _mutation_guard = self.mutation_lock.lock().await;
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

        self.record_mutation_committed(None);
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
        self.record_mutation_committed(None);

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
        if params.app_name.is_some() != params.window_title.is_some()
            || (params.snapshot_id.is_some() && params.window_title.is_none())
        {
            return Ok(Self::invalid(
                "Provide app_name and window_title together for scoped scroll",
            ));
        }
        if let Err(err) = self.validate_logical_point(pt).await {
            return Ok(Self::tool_err(err));
        }
        let dx = params.delta_x;
        let dy = params.delta_y;
        if let Some(title) = params.window_title.as_deref() {
            let mut prepared = match self
                .prepare_keyboard(params.app_name.as_deref(), Some(title))
                .await
            {
                Ok(prepared) => prepared,
                Err(err) => return Ok(Self::tool_err(err)),
            };
            if let Some(snapshot_id) = params.snapshot_id {
                let cache = self.ui_cache.lock().unwrap_or_else(|err| err.into_inner());
                let (app_name, pid, window) =
                    match cache.scoped_window_at(&snapshot_id, title, (self.clock)()) {
                        Ok(window) => window,
                        Err(err) => return Ok(Self::tool_err(err)),
                    };
                if let Err(err) = prepared.bind_scroll(snapshot_id, app_name, pid, window, pt) {
                    return Ok(Self::tool_err(err));
                }
            }
            let refocused = if self.config.dry_run {
                false
            } else {
                match self
                    .dispatch_keyboard(prepared, move |input| input.scroll(pt, dx, dy))
                    .await
                {
                    Ok((refocused, ())) => refocused,
                    Err(err) => return Ok(Self::tool_err(err)),
                }
            };
            return Ok(CallToolResult::structured(json!({
                "dry_run": self.config.dry_run,
                "action": "scroll",
                "ok": true,
                "refocused": refocused,
                "x": pt.x,
                "y": pt.y,
                "delta_x": dx,
                "delta_y": dy,
            })));
        }
        let _mutation_guard = self.mutation_lock.lock().await;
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

        self.record_mutation_committed(None);
        let backend = Arc::clone(&self.backend);
        let result = tokio::task::spawn_blocking(move || backend.scroll(pt, dx, dy, None)).await;
        self.record_mutation_committed(None);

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
        let prepared = match self
            .prepare_keyboard(params.app_name.as_deref(), params.window_title.as_deref())
            .await
        {
            Ok(v) => v,
            Err(err) => return Ok(Self::tool_err(err)),
        };
        let use_clipboard = should_use_clipboard(&params.text, params.mode);
        let effective_mode = if use_clipboard { "clipboard" } else { "direct" };

        if self.config.dry_run {
            return Ok(CallToolResult::structured(json!({
                "dry_run": true,
                "action": "type_text",
                "app_name": params.app_name,
                "window_title": params.window_title,
                "requested_mode": params.mode,
                "effective_mode": effective_mode,
                "char_count": params.text.chars().count(),
                "press_enter": params.press_enter,
            })));
        }

        let char_count = params.text.chars().count();
        let text = params.text;
        let (refocused, clipboard_restored) = match self
            .dispatch_keyboard(prepared, move |input| {
                input.type_text(&text, use_clipboard, params.press_enter)
            })
            .await
        {
            Ok(v) => v,
            Err(err) => return Ok(Self::tool_err(err)),
        };
        Ok(CallToolResult::structured(json!({
            "dry_run": false,
            "action": "type_text",
            "ok": true,
            "requested_mode": params.mode,
            "effective_mode": effective_mode,
            "char_count": char_count,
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

        let prepared = match self
            .prepare_keyboard(params.app_name.as_deref(), params.window_title.as_deref())
            .await
        {
            Ok(v) => v,
            Err(err) => return Ok(Self::tool_err(err)),
        };
        if self.config.dry_run {
            return Ok(CallToolResult::structured(json!({
                "dry_run": true,
                "action": "press_hotkey",
                "app_name": params.app_name,
                "window_title": params.window_title,
                "keys": normalized.canonical,
            })));
        }

        let canonical = normalized.canonical.clone();
        match self
            .dispatch_keyboard(prepared, move |input| {
                input.check()?;
                input.backend.press_hotkey(&normalized)?;
                Ok(())
            })
            .await
        {
            Ok((refocused, ())) => Ok(CallToolResult::structured(json!({
                "dry_run": false,
                "action": "press_hotkey",
                "ok": true,
                "keys": canonical,
                "refocused": refocused,
            }))),
            Err(err) => Ok(Self::tool_err(err)),
        }
    }
}

#[tool_handler(
    router = self.tool_router,
    name = "desk-pilot-mcp",
    instructions = "Use get_system_info first when desktop state is unknown, then list_windows or focus_app to confirm the target. Prefer get_ui_tree followed by click_ref for supported controls, passing snapshot_id alongside ref_id when supported; refs are monotonic per session and do not restart at @e1. Refresh get_ui_tree and re-check roles and labels after focus, navigation, layout changes, or any snapshot_expired, snapshot_mismatch, ref_not_found, target_changed, or element_disabled error. All coordinates are OS logical screen points, never Retina pixels. For screenshots, use origin_x plus image pixels divided by effective_scale_x/y, and if the client cannot render images use get_ui_tree or stop instead of guessing. Treat isError with code, message, and next_step as actionable recovery guidance. Never disable safety policy or retry a mutation blindly. Verify the result or UI state after each mutation."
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
mod p2_tests;

#[cfg(test)]
mod reliability_tests;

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
                snapshot_id: None,
                button: ClickButtonParam::Left,
                clicks: Some(1),
            }))
            .await
            .unwrap();
        assert_eq!(res.is_error, Some(true));

        // Capture UI tree, then click @e1 ("Submit" button at bounds 200,300 100x40 => center 250,320).
        let tree_res = server
            .get_ui_tree(Parameters(GetUiTreeParams {
                roles: Vec::new(),
                window_title: None,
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
                snapshot_id: None,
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
                window_title: None,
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
                window_title: None,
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
                window_title: None,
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
                roles: Vec::new(),
                window_title: None,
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
                snapshot_id: None,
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
                window_title: None,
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
                window_title: None,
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
                window_title: None,
                keys: vec!["cmd".to_string(), "v".to_string()],
                app_name: None,
            }))
            .await
            .unwrap();
        assert_eq!(blocked.is_error, Some(true));

        // focus_app rejection must report 'target application'.
        let focus_blocked = server
            .focus_app(Parameters(FocusAppParams {
                window_title: None,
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
                window_title: None,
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

    #[tokio::test]
    async fn regression_a_stale_ref_after_second_snapshot_must_not_click_reordered_control() {
        use crate::ui_tree::RawUiNode;

        let mock = Arc::new(MockBackend::new());
        *mock.raw_ui_nodes.lock().unwrap() = vec![RawUiNode {
            role: "AXWindow".to_string(),
            subrole: None,
            identifier: None,
            title: Some("Main Window".to_string()),
            value: None,
            description: None,
            bounds: Rect::new(100.0, 100.0, 800.0, 600.0),
            enabled: true,
            visible: true,
            modal: false,
            children: vec![
                RawUiNode {
                    role: "AXButton".to_string(),
                    subrole: None,
                    identifier: None,
                    title: Some("Save".to_string()),
                    value: None,
                    description: None,
                    bounds: Rect::new(200.0, 300.0, 100.0, 40.0),
                    enabled: true,
                    visible: true,
                    modal: false,
                    children: vec![],
                },
                RawUiNode {
                    role: "AXButton".to_string(),
                    subrole: None,
                    identifier: None,
                    title: Some("Delete".to_string()),
                    value: None,
                    description: None,
                    bounds: Rect::new(340.0, 300.0, 100.0, 40.0),
                    enabled: true,
                    visible: true,
                    modal: false,
                    children: vec![],
                },
            ],
        }];
        let server = DeskPilotServer::new(ServerConfig::default(), mock.clone());

        let tree1 = server
            .get_ui_tree(Parameters(GetUiTreeParams {
                roles: Vec::new(),
                window_title: None,
                app_name: None,
                max_depth: None,
                max_nodes: None,
            }))
            .await
            .unwrap();
        let tree1_json = tree1.structured_content.unwrap();
        let old_save_ref = tree1_json["elements"][0]["ref_id"]
            .as_str()
            .unwrap()
            .to_string();

        // Reorder so "Delete" moves to index 0, then capture a second snapshot.
        *mock.raw_ui_nodes.lock().unwrap() = vec![RawUiNode {
            role: "AXWindow".to_string(),
            subrole: None,
            identifier: None,
            title: Some("Main Window".to_string()),
            value: None,
            description: None,
            bounds: Rect::new(100.0, 100.0, 800.0, 600.0),
            enabled: true,
            visible: true,
            modal: false,
            children: vec![
                RawUiNode {
                    role: "AXButton".to_string(),
                    subrole: None,
                    identifier: None,
                    title: Some("Delete".to_string()),
                    value: None,
                    description: None,
                    bounds: Rect::new(200.0, 300.0, 100.0, 40.0),
                    enabled: true,
                    visible: true,
                    modal: false,
                    children: vec![],
                },
                RawUiNode {
                    role: "AXButton".to_string(),
                    subrole: None,
                    identifier: None,
                    title: Some("Save".to_string()),
                    value: None,
                    description: None,
                    bounds: Rect::new(340.0, 300.0, 100.0, 40.0),
                    enabled: true,
                    visible: true,
                    modal: false,
                    children: vec![],
                },
            ],
        }];
        let _tree2 = server
            .get_ui_tree(Parameters(GetUiTreeParams {
                roles: Vec::new(),
                window_title: None,
                app_name: None,
                max_depth: None,
                max_nodes: None,
            }))
            .await
            .unwrap();

        // Stale ref from tree1 (without snapshot_id) MUST be rejected and click nothing.
        let stale_click = server
            .click_ref(Parameters(ClickRefParams {
                ref_id: old_save_ref,
                snapshot_id: None,
                button: ClickButtonParam::Left,
                clicks: Some(1),
            }))
            .await
            .unwrap();
        assert_eq!(stale_click.is_error, Some(true));
        assert!(mock.recorded_actions().is_empty());
    }

    #[tokio::test]
    async fn regression_b_live_ui_mutation_after_single_read_must_block_stale_click() {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(ServerConfig::default(), mock.clone());

        let tree = server
            .get_ui_tree(Parameters(GetUiTreeParams {
                roles: Vec::new(),
                window_title: None,
                app_name: None,
                max_depth: None,
                max_nodes: None,
            }))
            .await
            .unwrap();
        let ref_id = tree.structured_content.unwrap()["elements"][0]["ref_id"]
            .as_str()
            .unwrap()
            .to_string();

        // Mutate live UI without re-reading: disable and move the Submit button.
        {
            let mut nodes = mock.raw_ui_nodes.lock().unwrap();
            nodes[0].children[0].enabled = false;
            nodes[0].children[0].bounds = Rect::new(500.0, 400.0, 100.0, 40.0);
        }

        let res = server
            .click_ref(Parameters(ClickRefParams {
                ref_id,
                snapshot_id: None,
                button: ClickButtonParam::Left,
                clicks: Some(1),
            }))
            .await
            .unwrap();
        assert_eq!(res.is_error, Some(true));
        assert!(mock.recorded_actions().is_empty());
    }
}
