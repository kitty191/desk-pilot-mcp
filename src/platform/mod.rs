use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use image::{DynamicImage, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::coords::{DisplayInfo, Point, Rect};
use crate::safety::{ModifierKey, NormalizedHotkey};
use crate::ui_tree::{RawUiNode, UiTreeSnapshot, prune_ui_tree};

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(not(target_os = "macos"))]
pub mod fallback;

/// Platform permission status reported by `desk-pilot-mcp doctor`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionStatus {
    pub os: String,
    pub accessibility_granted: bool,
    pub screen_recording_granted: bool,
    pub native_backend_available: bool,
    pub notes: Vec<String>,
}

impl PermissionStatus {
    pub fn all_granted(&self) -> bool {
        self.native_backend_available && self.accessibility_granted && self.screen_recording_granted
    }
}

/// Identifies a running desktop application.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppIdentity {
    pub name: String,
    pub pid: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
}

impl AppIdentity {
    /// Checks whether `query` matches this application's localized name, English `.app` bundle
    /// name (e.g. `"TextEdit"` for `"文本编辑"`), or bundle identifier (`"com.apple.TextEdit"`).
    pub fn matches_query(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return false;
        }
        let name_lower = self.name.to_lowercase();
        if name_lower == q || name_lower.contains(&q) {
            return true;
        }
        if let Some(bname) = &self.bundle_name {
            let bn = bname.to_lowercase();
            if bn == q || bn.contains(&q) {
                return true;
            }
        }
        if let Some(bid) = &self.bundle_id {
            let bi = bid.to_lowercase();
            if bi == q || bi.ends_with(&format!(".{q}")) {
                return true;
            }
        }
        false
    }
}

/// Visible window metadata returned by `list_windows`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub window_id: u32,
    pub app_name: String,
    pub pid: u32,
    pub title: String,
    pub bounds: Rect,
    pub is_minimized: bool,
    pub is_frontmost: bool,
    #[serde(default)]
    pub is_stage_manager_thumbnail: bool,
}

/// Mouse button for click actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseButton {
    Left,
    Right,
}

/// Target area for screenshot capture.
#[derive(Debug, Clone, PartialEq)]
pub enum ScreenshotTarget {
    FullScreen,
    Region(Rect),
    AppWindow {
        app_name: String,
        window_title: Option<String>,
    },
}

/// Physical screenshot pixels together with logical geometry metadata.
#[derive(Debug, Clone)]
pub struct CapturedImage {
    pub image: DynamicImage,
    pub origin: Point,
    pub logical_width: f64,
    pub logical_height: f64,
    pub scale_factor: f64,
    pub warning: Option<String>,
}

/// Raw accessibility tree snapshot returned by a platform backend before session ref allocation.
#[derive(Debug, Clone)]
pub struct RawUiTreeCapture {
    pub app_name: String,
    pub pid: u32,
    pub bundle_id: Option<String>,
    pub window_title: Option<String>,
    pub window_bounds: Option<Rect>,
    pub roots: Vec<RawUiNode>,
    /// True when the backend's raw accessibility visit budget ran out before finishing traversal.
    pub raw_truncated: bool,
}

/// Topmost accessibility element returned by a point hit-test when supported by the OS.
#[derive(Debug, Clone, PartialEq)]
pub struct PointHitInfo {
    pub pid: u32,
    pub role: Option<String>,
    pub subrole: Option<String>,
    pub identifier: Option<String>,
    pub title: Option<String>,
    pub bounds: Option<Rect>,
}

/// Outcome of an optional platform accessibility point hit-test, distinguishing unsupported
/// backends from a verified empty hit (`NoElement`) and an actual element hit (`Hit`).
#[derive(Debug, Clone, PartialEq)]
pub enum PointHitResult {
    Unsupported,
    NoElement,
    Hit(PointHitInfo),
}

#[derive(Debug, Error)]
#[allow(dead_code)]
pub enum PlatformError {
    #[error("Permission denied: {0}")]
    PermissionDenied(String),

    #[error("Not found: {0}")]
    NotFound(String),

    #[error("Could not confirm the requested window title.")]
    WindowNotConfirmed,

    #[error("The clipboard contains items or formats that cannot be restored as plain text.")]
    ClipboardUnsupported,

    #[error("Unsupported on this platform: {0}")]
    Unsupported(String),

    #[error("Could not confirm '{target}' (pid {pid}) in the foreground. Observed: {observed}.")]
    FocusNotConfirmed {
        target: String,
        pid: u32,
        observed: String,
    },

    #[error("OS operation failed: {0}")]
    OsError(String),
}

/// Unified cross-platform desktop automation backend trait.
pub trait PlatformBackend: Send + Sync + 'static {
    fn os_name(&self) -> &'static str;

    fn check_permissions(&self) -> PermissionStatus;

    fn check_keyboard_access(&self) -> Result<(), PlatformError> {
        Ok(())
    }

    fn get_displays(&self) -> Result<Vec<DisplayInfo>, PlatformError>;

    fn get_cursor_position(&self) -> Result<Point, PlatformError>;

    fn get_frontmost_app(&self) -> Result<Option<AppIdentity>, PlatformError>;

    /// Checks whether the application matching `target_app` (localized name, English `.app` name,
    /// or bundle identifier) is already the active frontmost application.
    fn is_target_frontmost(&self, target_app: &str) -> Result<bool, PlatformError> {
        Ok(self
            .get_frontmost_app()?
            .is_some_and(|front| front.matches_query(target_app)))
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>, PlatformError>;

    fn focus_app(
        &self,
        app_name: &str,
        launch_if_closed: bool,
    ) -> Result<AppIdentity, PlatformError>;

    fn focus_window(&self, _app_name: &str, _title: &str) -> Result<AppIdentity, PlatformError> {
        Err(PlatformError::Unsupported("focus an exact window".into()))
    }

    fn restore_window(
        &self,
        _pid: u32,
        _bundle_id: Option<&str>,
        _window_id: u32,
        _title: &str,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("restore an exact window".into()))
    }

    fn focused_window(&self, _pid: u32, _title: &str) -> Result<WindowInfo, PlatformError> {
        Err(PlatformError::Unsupported(
            "confirm a focused window".into(),
        ))
    }

    /// Activates an already-running application by its OS process ID.
    fn focus_pid(&self, pid: u32) -> Result<AppIdentity, PlatformError>;

    /// Reads the raw accessibility tree for the frontmost (or specified) application.
    fn read_raw_ui_tree(
        &self,
        app_name: Option<&str>,
        window_title: Option<&str>,
        max_depth: usize,
        max_nodes: usize,
    ) -> Result<RawUiTreeCapture, PlatformError>;

    /// Reads the raw accessibility tree of a specific process ID for live pre-dispatch verification.
    fn read_raw_ui_tree_for_pid(
        &self,
        pid: u32,
        max_depth: usize,
        max_nodes: usize,
    ) -> Result<RawUiTreeCapture, PlatformError>;

    /// Performs an optional accessibility point hit-test at global logical screen coordinates.
    fn hit_test_point(&self, _point: Point) -> Result<PointHitResult, PlatformError> {
        Ok(PointHitResult::Unsupported)
    }

    #[allow(dead_code)]
    fn read_ui_tree(
        &self,
        app_name: Option<&str>,
        max_depth: usize,
        max_nodes: usize,
    ) -> Result<UiTreeSnapshot, PlatformError> {
        let capture = self.read_raw_ui_tree(app_name, None, max_depth, max_nodes)?;
        Ok(prune_ui_tree(
            &capture.roots,
            capture.app_name,
            capture.pid,
            capture.window_title,
            max_depth,
            max_nodes,
        ))
    }

    fn capture_screenshot(&self, target: ScreenshotTarget) -> Result<CapturedImage, PlatformError>;

    fn mouse_move(&self, x: f64, y: f64) -> Result<(), PlatformError>;

    fn mouse_click(
        &self,
        x: f64,
        y: f64,
        button: MouseButton,
        clicks: u32,
    ) -> Result<(), PlatformError>;

    fn mouse_drag(&self, start: Point, end: Point) -> Result<(), PlatformError>;

    fn scroll(
        &self,
        point: Point,
        delta_x: i32,
        delta_y: i32,
        before_event: Option<&mut dyn FnMut() -> bool>,
    ) -> Result<(), PlatformError>;

    /// Consume one character immediately before emitting its event. Never prefetch.
    fn type_text_direct(&self, chars: &mut dyn Iterator<Item = char>) -> Result<(), PlatformError>;

    fn press_hotkey(&self, hotkey: &NormalizedHotkey) -> Result<(), PlatformError>;

    /// None means an empty clipboard. Return an error for unrepresentable contents.
    fn clipboard_get_text(&self) -> Result<Option<String>, PlatformError>;

    fn clipboard_clear(&self) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("clipboard clear".into()))
    }

    fn clipboard_set_text(&self, text: &str) -> Result<(), PlatformError>;

    /// Returns the OS paste shortcut (`cmd+v` on macOS, `ctrl+v` elsewhere).
    fn paste_shortcut(&self) -> NormalizedHotkey {
        let modifier = if self.os_name() == "macos" {
            ModifierKey::Cmd
        } else {
            ModifierKey::Ctrl
        };
        NormalizedHotkey {
            modifiers: vec![modifier],
            key: "v".to_string(),
            canonical: vec![modifier.as_str().to_string(), "v".to_string()],
        }
    }
}

/// Heuristic for detecting a macOS Stage Manager left-edge thumbnail strip window.
///
/// Handles both single-window thumbnails (`x ≈ 16`) and multi-window stacked thumbnails
/// (where Stage Manager fans stacked windows out to `x ≈ 32..68` with small thumbnail bounds).
#[allow(dead_code)]
pub fn looks_like_stage_manager_thumbnail(bounds: Rect) -> bool {
    bounds.x >= -20.0 && bounds.x <= 72.0 && bounds.width <= 200.0 && bounds.height <= 220.0
}

/// Selects the best onscreen window from front-to-back Z-ordered candidates:
/// prioritizes frontmost flag, non-Stage-Manager-thumbnail geometry, largest area,
/// and earliest Z-order (`Reverse(z_idx)`) to break ties cleanly.
#[allow(dead_code)]
pub fn select_best_window_index(candidates: &[&WindowInfo]) -> Option<usize> {
    candidates
        .iter()
        .enumerate()
        .max_by_key(|(z_idx, w)| {
            (
                w.is_frontmost,
                !w.is_stage_manager_thumbnail && !looks_like_stage_manager_thumbnail(w.bounds),
                (w.bounds.width * w.bounds.height) as i64,
                std::cmp::Reverse(*z_idx),
            )
        })
        .map(|(z_idx, _)| z_idx)
}

/// Instantiates the default native platform backend for the current OS.
pub fn default_backend() -> Arc<dyn PlatformBackend> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacOsBackend::new())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Arc::new(fallback::FallbackBackend::new())
    }
}

/// Recorded side-effect operations captured by [`MockBackend`] in tests.
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub enum RecordedAction {
    FocusApp {
        app_name: String,
        launch_if_closed: bool,
    },
    FocusPid(u32),
    MouseMove {
        x: f64,
        y: f64,
    },
    MouseClick {
        x: f64,
        y: f64,
        button: MouseButton,
        clicks: u32,
    },
    MouseDrag {
        start: Point,
        end: Point,
    },
    Scroll {
        x: f64,
        y: f64,
        delta_x: i32,
        delta_y: i32,
    },
    TypeTextDirect(String),
    PressHotkey(Vec<String>),
    ClipboardSet(String),
}

/// Configurable behavior for [`MockBackend::focus_pid`] in unit tests.
#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub enum MockFocusPidBehavior {
    #[default]
    Normal,
    FailPermissionDenied(String),
    FailNotFound(String),
    FailOsError(String),
    /// Returns `Ok` from `focus_pid` while leaving the frontmost app set to the wrong identity.
    LeaveFrontmost(AppIdentity),
}

/// Configurable platform error injected into [`MockBackend`] calls during tests.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub enum MockPlatformError {
    PermissionDenied(String),
    NotFound(String),
    Unsupported(String),
    OsError(String),
}

impl MockPlatformError {
    fn into_platform_error(self) -> PlatformError {
        match self {
            Self::PermissionDenied(msg) => PlatformError::PermissionDenied(msg),
            Self::NotFound(msg) => PlatformError::NotFound(msg),
            Self::Unsupported(msg) => PlatformError::Unsupported(msg),
            Self::OsError(msg) => PlatformError::OsError(msg),
        }
    }
}

/// Optional one-shot synchronization hooks for deterministic concurrency testing on [`MockBackend`].
#[derive(Default)]
#[allow(dead_code)]
pub struct MockHooks {
    pub on_clipboard_set: VecDeque<Box<dyn FnOnce() + Send>>,
    pub on_direct_input: VecDeque<Box<dyn FnOnce() + Send>>,
    pub on_character: VecDeque<Box<dyn FnOnce() + Send>>,
    pub clipboard_read_error: Option<MockPlatformError>,
    pub clipboard_write_error: Option<MockPlatformError>,
    pub hotkey_error: Option<MockPlatformError>,
    pub input_error: Option<MockPlatformError>,
    pub on_read_ui_tree: VecDeque<Box<dyn FnOnce() + Send>>,
    pub on_verify_ui_tree: VecDeque<Box<dyn FnOnce() + Send>>,
    pub on_mouse_click: VecDeque<Box<dyn FnOnce() + Send>>,
    pub on_focus_pid: VecDeque<Box<dyn FnOnce() + Send>>,
    pub on_frontmost_check: VecDeque<Box<dyn FnOnce() + Send>>,
}

impl std::fmt::Debug for MockHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockHooks")
            .field("on_read_ui_tree", &self.on_read_ui_tree.len())
            .field("on_verify_ui_tree", &self.on_verify_ui_tree.len())
            .field("on_mouse_click", &self.on_mouse_click.len())
            .field("on_focus_pid", &self.on_focus_pid.len())
            .field("on_frontmost_check", &self.on_frontmost_check.len())
            .finish()
    }
}

/// In-memory macOS fixture used by tests and the isolated `demo` command.
#[derive(Debug)]
#[allow(dead_code)]
pub struct MockBackend {
    pub displays: Mutex<Vec<DisplayInfo>>,
    pub cursor: Mutex<Point>,
    pub cursor_error: Mutex<Option<String>>,
    pub frontmost_app: Mutex<Option<AppIdentity>>,
    pub frontmost_error: Mutex<Option<String>>,
    pub known_apps: Mutex<Vec<AppIdentity>>,
    pub focus_pid_behavior: Mutex<MockFocusPidBehavior>,
    pub read_ui_tree_error: Mutex<Option<MockPlatformError>>,
    pub verify_ui_tree_error: Mutex<Option<MockPlatformError>>,
    pub raw_tree_truncated: Mutex<bool>,
    pub point_hit: Mutex<Option<PointHitInfo>>,
    pub point_hit_no_element: Mutex<bool>,
    pub point_hit_error: Mutex<Option<MockPlatformError>>,
    pub windows: Mutex<Vec<WindowInfo>>,
    pub raw_ui_nodes: Mutex<Vec<RawUiNode>>,
    pub clipboard: Mutex<Option<String>>,
    pub actions: Mutex<Vec<RecordedAction>>,
    pub hooks: Mutex<MockHooks>,
}

#[allow(dead_code)]
impl MockBackend {
    pub fn new() -> Self {
        let displays = vec![DisplayInfo {
            id: 1,
            x: 0.0,
            y: 0.0,
            logical_width: 1512.0,
            logical_height: 982.0,
            scale_factor: 2.0,
            is_primary: true,
        }];
        let windows = vec![WindowInfo {
            window_id: 101,
            app_name: "DemoApp".to_string(),
            pid: 4242,
            title: "Main Window".to_string(),
            bounds: Rect::new(100.0, 100.0, 800.0, 600.0),
            is_minimized: false,
            is_frontmost: true,
            is_stage_manager_thumbnail: false,
        }];
        let raw_ui_nodes = vec![RawUiNode {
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
                    title: Some("Submit".to_string()),
                    value: None,
                    description: None,
                    bounds: Rect::new(200.0, 300.0, 100.0, 40.0),
                    enabled: true,
                    visible: true,
                    modal: false,
                    children: vec![],
                },
                RawUiNode {
                    role: "AXTextField".to_string(),
                    subrole: None,
                    identifier: None,
                    title: Some("Search".to_string()),
                    value: Some("hello".to_string()),
                    description: None,
                    bounds: Rect::new(200.0, 220.0, 300.0, 32.0),
                    enabled: true,
                    visible: true,
                    modal: false,
                    children: vec![],
                },
            ],
        }];

        let default_app = AppIdentity {
            name: "DemoApp".to_string(),
            pid: 4242,
            bundle_name: Some("DemoApp".to_string()),
            bundle_id: Some("com.example.demo".to_string()),
        };

        Self {
            displays: Mutex::new(displays),
            cursor: Mutex::new(Point::new(500.0, 500.0)),
            cursor_error: Mutex::new(None),
            frontmost_app: Mutex::new(Some(default_app.clone())),
            frontmost_error: Mutex::new(None),
            known_apps: Mutex::new(vec![default_app]),
            focus_pid_behavior: Mutex::new(MockFocusPidBehavior::Normal),
            read_ui_tree_error: Mutex::new(None),
            verify_ui_tree_error: Mutex::new(None),
            raw_tree_truncated: Mutex::new(false),
            point_hit: Mutex::new(None),
            point_hit_no_element: Mutex::new(false),
            point_hit_error: Mutex::new(None),
            windows: Mutex::new(windows),
            raw_ui_nodes: Mutex::new(raw_ui_nodes),
            clipboard: Mutex::new(Some("original-clipboard".to_string())),
            actions: Mutex::new(Vec::new()),
            hooks: Mutex::new(MockHooks::default()),
        }
    }

    pub fn recorded_actions(&self) -> Vec<RecordedAction> {
        self.actions.lock().unwrap().clone()
    }

    fn select_fixture_window(
        &self,
        app: &AppIdentity,
        title: &str,
        expected_id: Option<u32>,
    ) -> Result<(), PlatformError> {
        let mut windows = self.windows.lock().unwrap();
        let mut matches = windows
            .iter()
            .enumerate()
            .filter(|(_, window)| window.pid == app.pid && window.title == title);
        let (index, selected) = matches.next().ok_or(PlatformError::WindowNotConfirmed)?;
        if expected_id.is_some_and(|id| selected.window_id != id) || matches.next().is_some() {
            return Err(PlatformError::WindowNotConfirmed);
        }
        let mut window = windows.remove(index);
        for other in windows.iter_mut() {
            other.is_frontmost = false;
        }
        window.is_frontmost = true;
        window.is_minimized = false;
        window.is_stage_manager_thumbnail = false;
        windows.insert(0, window);
        drop(windows);
        *self.frontmost_app.lock().unwrap() = Some(app.clone());
        Ok(())
    }

    fn bring_pid_windows_to_front(&self, pid: u32) {
        let mut windows = self.windows.lock().unwrap();
        let mut front_marked = false;
        let mut target_wins = Vec::new();
        let mut other_wins = Vec::new();
        for mut w in windows.drain(..) {
            if w.pid == pid {
                w.is_frontmost = !front_marked && !w.is_minimized && !w.is_stage_manager_thumbnail;
                if w.is_frontmost {
                    front_marked = true;
                }
                target_wins.push(w);
            } else {
                w.is_frontmost = false;
                other_wins.push(w);
            }
        }
        windows.extend(target_wins);
        windows.extend(other_wins);
    }

    fn resolve_identity_for_pid(&self, pid: u32) -> Option<AppIdentity> {
        if let Some(front) = self.frontmost_app.lock().unwrap().clone()
            && front.pid == pid
        {
            return Some(front);
        }
        if let Some(known) = self
            .known_apps
            .lock()
            .unwrap()
            .iter()
            .find(|app| app.pid == pid)
            .cloned()
        {
            return Some(known);
        }
        self.windows
            .lock()
            .unwrap()
            .iter()
            .find(|w| w.pid == pid)
            .map(|w| AppIdentity {
                name: w.app_name.clone(),
                pid: w.pid,
                bundle_name: None,
                bundle_id: None,
            })
    }
}

impl Default for MockBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl PlatformBackend for MockBackend {
    fn os_name(&self) -> &'static str {
        "macos"
    }

    fn check_permissions(&self) -> PermissionStatus {
        PermissionStatus {
            os: "macos".to_string(),
            accessibility_granted: false,
            screen_recording_granted: false,
            native_backend_available: false,
            notes: vec![
                "Demo mode. All desktop data is synthetic. Host permissions were not queried."
                    .to_string(),
            ],
        }
    }

    fn get_displays(&self) -> Result<Vec<DisplayInfo>, PlatformError> {
        Ok(self.displays.lock().unwrap().clone())
    }

    fn get_cursor_position(&self) -> Result<Point, PlatformError> {
        if let Some(message) = self.cursor_error.lock().unwrap().clone() {
            return Err(PlatformError::OsError(message));
        }
        Ok(*self.cursor.lock().unwrap())
    }

    fn get_frontmost_app(&self) -> Result<Option<AppIdentity>, PlatformError> {
        let hook = self.hooks.lock().unwrap().on_frontmost_check.pop_front();
        if let Some(cb) = hook {
            cb();
        }
        if let Some(message) = self.frontmost_error.lock().unwrap().clone() {
            return Err(PlatformError::OsError(message));
        }
        Ok(self.frontmost_app.lock().unwrap().clone())
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>, PlatformError> {
        Ok(self.windows.lock().unwrap().clone())
    }

    fn focused_window(&self, pid: u32, title: &str) -> Result<WindowInfo, PlatformError> {
        self.windows
            .lock()
            .unwrap()
            .iter()
            .find(|window| {
                window.pid == pid
                    && window.is_frontmost
                    && !window.is_minimized
                    && !window.is_stage_manager_thumbnail
                    && window.window_id != 0
                    && window.title == title
            })
            .cloned()
            .ok_or(PlatformError::WindowNotConfirmed)
    }

    fn focus_window(&self, app_name: &str, title: &str) -> Result<AppIdentity, PlatformError> {
        let app = self
            .known_apps
            .lock()
            .unwrap()
            .iter()
            .find(|app| app.matches_query(app_name))
            .cloned()
            .ok_or(PlatformError::WindowNotConfirmed)?;
        self.select_fixture_window(&app, title, None)?;
        Ok(app)
    }

    fn restore_window(
        &self,
        pid: u32,
        bundle_id: Option<&str>,
        window_id: u32,
        title: &str,
    ) -> Result<(), PlatformError> {
        let app = self
            .resolve_identity_for_pid(pid)
            .filter(|app| bundle_id.is_none_or(|id| app.bundle_id.as_deref() == Some(id)))
            .ok_or(PlatformError::WindowNotConfirmed)?;
        self.select_fixture_window(&app, title, Some(window_id))
    }

    fn focus_app(
        &self,
        app_name: &str,
        launch_if_closed: bool,
    ) -> Result<AppIdentity, PlatformError> {
        self.actions.lock().unwrap().push(RecordedAction::FocusApp {
            app_name: app_name.to_string(),
            launch_if_closed,
        });
        let matched = self
            .known_apps
            .lock()
            .unwrap()
            .iter()
            .find(|app| app.matches_query(app_name))
            .cloned();
        let identity = matched.unwrap_or_else(|| AppIdentity {
            name: app_name.to_string(),
            pid: 4242,
            bundle_name: Some(app_name.to_string()),
            bundle_id: None,
        });
        *self.frontmost_app.lock().unwrap() = Some(identity.clone());
        self.bring_pid_windows_to_front(identity.pid);
        Ok(identity)
    }
    fn focus_pid(&self, pid: u32) -> Result<AppIdentity, PlatformError> {
        let hook = self.hooks.lock().unwrap().on_focus_pid.pop_front();
        if let Some(cb) = hook {
            cb();
        }
        self.actions
            .lock()
            .unwrap()
            .push(RecordedAction::FocusPid(pid));
        let behavior = self.focus_pid_behavior.lock().unwrap().clone();
        match behavior {
            MockFocusPidBehavior::Normal => {
                let identity = self.resolve_identity_for_pid(pid).unwrap_or(AppIdentity {
                    name: format!("App#{pid}"),
                    pid,
                    bundle_name: None,
                    bundle_id: None,
                });
                *self.frontmost_app.lock().unwrap() = Some(identity.clone());
                self.bring_pid_windows_to_front(pid);
                Ok(identity)
            }
            MockFocusPidBehavior::FailPermissionDenied(msg) => {
                Err(PlatformError::PermissionDenied(msg))
            }
            MockFocusPidBehavior::FailNotFound(msg) => Err(PlatformError::NotFound(msg)),
            MockFocusPidBehavior::FailOsError(msg) => Err(PlatformError::OsError(msg)),
            MockFocusPidBehavior::LeaveFrontmost(wrong) => {
                *self.frontmost_app.lock().unwrap() = Some(wrong);
                Ok(self.resolve_identity_for_pid(pid).unwrap_or(AppIdentity {
                    name: format!("App#{pid}"),
                    pid,
                    bundle_name: None,
                    bundle_id: None,
                }))
            }
        }
    }

    fn read_raw_ui_tree(
        &self,
        app_name: Option<&str>,
        expected_title: Option<&str>,
        _max_depth: usize,
        _max_nodes: usize,
    ) -> Result<RawUiTreeCapture, PlatformError> {
        let hook = self.hooks.lock().unwrap().on_read_ui_tree.pop_front();
        if let Some(cb) = hook {
            cb();
        }
        if let Some(err) = self.read_ui_tree_error.lock().unwrap().clone() {
            return Err(err.into_platform_error());
        }
        let active = self.frontmost_app.lock().unwrap().clone();
        let target = if let Some(name) = app_name {
            if let Some(front) = active.as_ref().filter(|app| app.matches_query(name)) {
                front.clone()
            } else if let Some(known) = self
                .known_apps
                .lock()
                .unwrap()
                .iter()
                .find(|app| app.matches_query(name))
                .cloned()
            {
                known
            } else {
                return Err(PlatformError::NotFound(format!(
                    "No demo application matched '{name}'"
                )));
            }
        } else {
            active.unwrap_or_else(|| AppIdentity {
                name: "DemoApp".to_string(),
                pid: 4242,
                bundle_name: Some("DemoApp".to_string()),
                bundle_id: Some("com.example.demo".to_string()),
            })
        };
        let nodes = self.raw_ui_nodes.lock().unwrap().clone();
        let window_title = nodes
            .first()
            .and_then(|r| r.title.clone())
            .or_else(|| Some("Main Window".to_string()));
        if expected_title.is_some() && window_title.as_deref() != expected_title {
            return Err(PlatformError::WindowNotConfirmed);
        }
        let window_bounds = nodes
            .first()
            .filter(|r| !r.bounds.is_empty())
            .map(|r| r.bounds);
        Ok(RawUiTreeCapture {
            app_name: app_name.map(str::to_string).unwrap_or(target.name),
            pid: target.pid,
            bundle_id: target.bundle_id,
            window_title,
            window_bounds,
            roots: nodes,
            raw_truncated: *self.raw_tree_truncated.lock().unwrap(),
        })
    }

    fn read_raw_ui_tree_for_pid(
        &self,
        pid: u32,
        _max_depth: usize,
        _max_nodes: usize,
    ) -> Result<RawUiTreeCapture, PlatformError> {
        let hook = self.hooks.lock().unwrap().on_verify_ui_tree.pop_front();
        if let Some(cb) = hook {
            cb();
        }
        if let Some(err) = self
            .verify_ui_tree_error
            .lock()
            .unwrap()
            .clone()
            .or_else(|| self.read_ui_tree_error.lock().unwrap().clone())
        {
            return Err(err.into_platform_error());
        }
        let target = self.resolve_identity_for_pid(pid).ok_or_else(|| {
            PlatformError::NotFound(format!("No running demo application with pid {pid}"))
        })?;
        let nodes = self.raw_ui_nodes.lock().unwrap().clone();
        let window_title = nodes
            .first()
            .and_then(|r| r.title.clone())
            .or_else(|| Some("Main Window".to_string()));
        let window_bounds = nodes
            .first()
            .filter(|r| !r.bounds.is_empty())
            .map(|r| r.bounds);
        Ok(RawUiTreeCapture {
            app_name: target.name,
            pid: target.pid,
            bundle_id: target.bundle_id,
            window_title,
            window_bounds,
            roots: nodes,
            raw_truncated: *self.raw_tree_truncated.lock().unwrap(),
        })
    }

    fn hit_test_point(&self, _point: Point) -> Result<PointHitResult, PlatformError> {
        if let Some(err) = self.point_hit_error.lock().unwrap().clone() {
            return Err(err.into_platform_error());
        }
        if *self.point_hit_no_element.lock().unwrap() {
            return Ok(PointHitResult::NoElement);
        }
        match self.point_hit.lock().unwrap().clone() {
            Some(info) => Ok(PointHitResult::Hit(info)),
            None => Ok(PointHitResult::Unsupported),
        }
    }

    fn capture_screenshot(&self, target: ScreenshotTarget) -> Result<CapturedImage, PlatformError> {
        let displays = self.get_displays()?;
        let primary = displays
            .first()
            .ok_or_else(|| PlatformError::OsError("No displays".to_string()))?;
        let (origin, lw, lh, scale) = match target {
            ScreenshotTarget::FullScreen => (
                Point::new(primary.x, primary.y),
                primary.logical_width,
                primary.logical_height,
                primary.scale_factor,
            ),
            ScreenshotTarget::Region(r) => (
                Point::new(r.x, r.y),
                r.width,
                r.height,
                primary.scale_factor,
            ),
            ScreenshotTarget::AppWindow {
                app_name,
                window_title,
            } => {
                let windows = self.list_windows()?;
                let mut matches = windows
                    .into_iter()
                    .filter(|w| w.app_name.eq_ignore_ascii_case(&app_name))
                    .filter(|w| window_title.as_ref().is_none_or(|title| w.title == *title));
                let win = matches.next().ok_or_else(|| {
                    if window_title.is_some() {
                        PlatformError::WindowNotConfirmed
                    } else {
                        PlatformError::NotFound(format!("No visible window for app '{app_name}'"))
                    }
                })?;
                if window_title.is_some() && matches.next().is_some() {
                    return Err(PlatformError::WindowNotConfirmed);
                }
                (
                    Point::new(win.bounds.x, win.bounds.y),
                    win.bounds.width,
                    win.bounds.height,
                    primary.scale_factor,
                )
            }
        };
        // Bound the fixture even for oversized region requests. Draw the controls
        // at their AX coordinates so clients can compare image and tree results.
        let density = scale.min(756.0 / lw).min(491.0 / lh);
        let phys_w = ((lw * density).round() as u32).max(1);
        let phys_h = ((lh * density).round() as u32).max(1);
        let mut img = RgbaImage::from_pixel(phys_w, phys_h, Rgba([32, 64, 128, 255]));
        for root in self.raw_ui_nodes.lock().unwrap().iter() {
            for node in &root.children {
                let color = if node.role == "AXButton" {
                    Rgba([255, 176, 32, 255])
                } else {
                    Rgba([255, 255, 255, 255])
                };
                let x =
                    |v: f64| (((v - origin.x) / lw * f64::from(phys_w)).round() as u32).min(phys_w);
                let y =
                    |v: f64| (((v - origin.y) / lh * f64::from(phys_h)).round() as u32).min(phys_h);
                let b = node.bounds;
                for row in y(b.y)..y(b.y + b.height) {
                    for col in x(b.x)..x(b.x + b.width) {
                        img.put_pixel(col, row, color);
                    }
                }
            }
        }
        Ok(CapturedImage {
            image: DynamicImage::ImageRgba8(img),
            origin,
            logical_width: lw,
            logical_height: lh,
            scale_factor: scale,
            warning: Some("Demo mode. Synthetic image of DemoApp.".to_string()),
        })
    }

    fn mouse_move(&self, x: f64, y: f64) -> Result<(), PlatformError> {
        *self.cursor.lock().unwrap() = Point::new(x, y);
        self.actions
            .lock()
            .unwrap()
            .push(RecordedAction::MouseMove { x, y });
        Ok(())
    }

    fn mouse_click(
        &self,
        x: f64,
        y: f64,
        button: MouseButton,
        clicks: u32,
    ) -> Result<(), PlatformError> {
        let hook = self.hooks.lock().unwrap().on_mouse_click.pop_front();
        if let Some(cb) = hook {
            cb();
        }
        *self.cursor.lock().unwrap() = Point::new(x, y);
        self.actions
            .lock()
            .unwrap()
            .push(RecordedAction::MouseClick {
                x,
                y,
                button,
                clicks,
            });
        Ok(())
    }

    fn mouse_drag(&self, start: Point, end: Point) -> Result<(), PlatformError> {
        *self.cursor.lock().unwrap() = end;
        self.actions
            .lock()
            .unwrap()
            .push(RecordedAction::MouseDrag { start, end });
        Ok(())
    }

    fn scroll(
        &self,
        point: Point,
        delta_x: i32,
        delta_y: i32,
        mut before_event: Option<&mut dyn FnMut() -> bool>,
    ) -> Result<(), PlatformError> {
        *self.cursor.lock().unwrap() = point;
        if before_event.as_mut().is_some_and(|check| !check()) {
            return Ok(());
        }
        self.actions.lock().unwrap().push(RecordedAction::Scroll {
            x: point.x,
            y: point.y,
            delta_x,
            delta_y,
        });
        Ok(())
    }

    fn type_text_direct(&self, chars: &mut dyn Iterator<Item = char>) -> Result<(), PlatformError> {
        let mut text = String::new();
        for ch in chars {
            text.push(ch);
            let hook = self.hooks.lock().unwrap().on_character.pop_front();
            if let Some(cb) = hook {
                cb();
            }
        }
        if text.is_empty() {
            return Ok(());
        }
        let hook = self.hooks.lock().unwrap().on_direct_input.pop_front();
        if let Some(cb) = hook {
            cb();
        }
        self.actions
            .lock()
            .unwrap()
            .push(RecordedAction::TypeTextDirect(text));
        Ok(())
    }

    fn check_keyboard_access(&self) -> Result<(), PlatformError> {
        if let Some(err) = self.hooks.lock().unwrap().input_error.take() {
            return Err(err.into_platform_error());
        }
        Ok(())
    }

    fn clipboard_clear(&self) -> Result<(), PlatformError> {
        *self.clipboard.lock().unwrap() = None;
        Ok(())
    }

    fn press_hotkey(&self, hotkey: &NormalizedHotkey) -> Result<(), PlatformError> {
        if let Some(err) = self.hooks.lock().unwrap().hotkey_error.take() {
            return Err(err.into_platform_error());
        }
        self.actions
            .lock()
            .unwrap()
            .push(RecordedAction::PressHotkey(hotkey.canonical.clone()));
        Ok(())
    }

    fn clipboard_get_text(&self) -> Result<Option<String>, PlatformError> {
        if let Some(err) = self.hooks.lock().unwrap().clipboard_read_error.take() {
            return Err(err.into_platform_error());
        }
        Ok(self.clipboard.lock().unwrap().clone())
    }

    fn clipboard_set_text(&self, text: &str) -> Result<(), PlatformError> {
        if let Some(err) = self.hooks.lock().unwrap().clipboard_write_error.take() {
            return Err(err.into_platform_error());
        }
        *self.clipboard.lock().unwrap() = Some(text.to_string());
        self.actions
            .lock()
            .unwrap()
            .push(RecordedAction::ClipboardSet(text.to_string()));
        let hook = self.hooks.lock().unwrap().on_clipboard_set.pop_front();
        if let Some(cb) = hook {
            cb();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_front_z_order_window_on_same_size_ties_and_avoids_stage_manager_thumbnails() {
        let front_doc = WindowInfo {
            window_id: 202,
            app_name: "文本编辑".to_string(),
            pid: 7769,
            title: "未命名2".to_string(),
            bounds: Rect::new(250.0, 100.0, 586.0, 488.0),
            is_minimized: false,
            is_frontmost: false,
            is_stage_manager_thumbnail: false,
        };
        let rear_doc = WindowInfo {
            window_id: 201,
            app_name: "文本编辑".to_string(),
            pid: 7769,
            title: "未命名".to_string(),
            bounds: Rect::new(221.0, 71.0, 586.0, 488.0),
            is_minimized: false,
            is_frontmost: false,
            is_stage_manager_thumbnail: false,
        };
        let stage_thumb = WindowInfo {
            window_id: 200,
            app_name: "文本编辑".to_string(),
            pid: 7769,
            title: "Thumb".to_string(),
            bounds: Rect::new(32.0, 666.0, 77.0, 110.0),
            is_minimized: false,
            is_frontmost: false,
            is_stage_manager_thumbnail: true,
        };

        // Stacked Stage Manager thumbnail (77x110 at x=32, y=666) must be detected.
        assert!(looks_like_stage_manager_thumbnail(stage_thumb.bounds));

        // Same-size tiebreaker must choose earliest Z-order (index 0: 未命名2).
        let same_size = [&front_doc, &rear_doc];
        assert_eq!(select_best_window_index(&same_size), Some(0));

        // Even if a Stage Manager thumbnail appeared first, full-size window wins.
        let with_thumb = [&stage_thumb, &front_doc, &rear_doc];
        assert_eq!(select_best_window_index(&with_thumb), Some(1));

        // AppIdentity query matching must recognize English bundle_name and bundle_id on localized OS.
        let localized = AppIdentity {
            name: "文本编辑".to_string(),
            pid: 7769,
            bundle_name: Some("TextEdit".to_string()),
            bundle_id: Some("com.apple.TextEdit".to_string()),
        };
        assert!(localized.matches_query("文本编辑"));
        assert!(localized.matches_query("TextEdit"));
        assert!(localized.matches_query("textedit"));
        assert!(localized.matches_query("com.apple.TextEdit"));
        assert!(!localized.matches_query("Calculator"));
    }
}
