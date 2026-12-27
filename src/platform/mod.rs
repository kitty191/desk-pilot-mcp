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
    pub bundle_id: Option<String>,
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
    AppWindow { app_name: String },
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

#[derive(Debug, Error)]
#[allow(dead_code)]
pub enum PlatformError {
    #[error("Permission denied: {0}")]
    PermissionDenied(String),

    #[error("Not found: {0}")]
    NotFound(String),

    #[error("Unsupported on this platform: {0}")]
    Unsupported(String),

    #[error("OS operation failed: {0}")]
    OsError(String),
}

/// Unified cross-platform desktop automation backend trait.
pub trait PlatformBackend: Send + Sync + 'static {
    fn os_name(&self) -> &'static str;

    fn check_permissions(&self) -> PermissionStatus;

    fn get_displays(&self) -> Result<Vec<DisplayInfo>, PlatformError>;

    fn get_cursor_position(&self) -> Result<Point, PlatformError>;

    fn get_frontmost_app(&self) -> Result<Option<AppIdentity>, PlatformError>;

    fn list_windows(&self) -> Result<Vec<WindowInfo>, PlatformError>;

    fn focus_app(
        &self,
        app_name: &str,
        launch_if_closed: bool,
    ) -> Result<AppIdentity, PlatformError>;

    /// Activates an already-running application by its OS process ID.
    fn focus_pid(&self, pid: u32) -> Result<AppIdentity, PlatformError>;

    fn read_ui_tree(
        &self,
        app_name: Option<&str>,
        max_depth: usize,
        max_nodes: usize,
    ) -> Result<UiTreeSnapshot, PlatformError>;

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

    fn scroll(&self, x: f64, y: f64, delta_x: i32, delta_y: i32) -> Result<(), PlatformError>;

    fn type_text_direct(&self, text: &str) -> Result<(), PlatformError>;

    fn press_hotkey(&self, hotkey: &NormalizedHotkey) -> Result<(), PlatformError>;

    fn clipboard_get_text(&self) -> Result<Option<String>, PlatformError>;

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

/// Heuristic for detecting a macOS Stage Manager left-edge thumbnail strip window
/// (tiny shrunk window pinned near x <= 24 with small dimensions).
#[allow(dead_code)]
pub fn looks_like_stage_manager_thumbnail(bounds: Rect) -> bool {
    bounds.x <= 24.0 && bounds.width <= 165.0 && bounds.height <= 185.0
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
                !looks_like_stage_manager_thumbnail(w.bounds),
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

/// Deterministic in-memory mock backend for unit and integration testing across all OSes.
#[derive(Debug)]
#[allow(dead_code)]
pub struct MockBackend {
    pub displays: Mutex<Vec<DisplayInfo>>,
    pub cursor: Mutex<Point>,
    pub frontmost_app: Mutex<Option<AppIdentity>>,
    pub windows: Mutex<Vec<WindowInfo>>,
    pub raw_ui_nodes: Mutex<Vec<RawUiNode>>,
    pub clipboard: Mutex<Option<String>>,
    pub actions: Mutex<Vec<RecordedAction>>,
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
        }];
        let raw_ui_nodes = vec![RawUiNode {
            role: "AXWindow".to_string(),
            subrole: None,
            title: Some("Main Window".to_string()),
            value: None,
            description: None,
            bounds: Rect::new(100.0, 100.0, 800.0, 600.0),
            enabled: true,
            visible: true,
            children: vec![
                RawUiNode {
                    role: "AXButton".to_string(),
                    subrole: None,
                    title: Some("Submit".to_string()),
                    value: None,
                    description: None,
                    bounds: Rect::new(200.0, 300.0, 100.0, 40.0),
                    enabled: true,
                    visible: true,
                    children: vec![],
                },
                RawUiNode {
                    role: "AXTextField".to_string(),
                    subrole: None,
                    title: Some("Search".to_string()),
                    value: Some("hello".to_string()),
                    description: None,
                    bounds: Rect::new(200.0, 220.0, 300.0, 32.0),
                    enabled: true,
                    visible: true,
                    children: vec![],
                },
            ],
        }];

        Self {
            displays: Mutex::new(displays),
            cursor: Mutex::new(Point::new(500.0, 500.0)),
            frontmost_app: Mutex::new(Some(AppIdentity {
                name: "DemoApp".to_string(),
                pid: 4242,
                bundle_id: Some("com.example.demo".to_string()),
            })),
            windows: Mutex::new(windows),
            raw_ui_nodes: Mutex::new(raw_ui_nodes),
            clipboard: Mutex::new(Some("original-clipboard".to_string())),
            actions: Mutex::new(Vec::new()),
        }
    }

    pub fn recorded_actions(&self) -> Vec<RecordedAction> {
        self.actions.lock().unwrap().clone()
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
            accessibility_granted: true,
            screen_recording_granted: true,
            native_backend_available: true,
            notes: vec!["Mock backend active".to_string()],
        }
    }

    fn get_displays(&self) -> Result<Vec<DisplayInfo>, PlatformError> {
        Ok(self.displays.lock().unwrap().clone())
    }

    fn get_cursor_position(&self) -> Result<Point, PlatformError> {
        Ok(*self.cursor.lock().unwrap())
    }

    fn get_frontmost_app(&self) -> Result<Option<AppIdentity>, PlatformError> {
        Ok(self.frontmost_app.lock().unwrap().clone())
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>, PlatformError> {
        Ok(self.windows.lock().unwrap().clone())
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
        let identity = AppIdentity {
            name: app_name.to_string(),
            pid: 4242,
            bundle_id: None,
        };
        *self.frontmost_app.lock().unwrap() = Some(identity.clone());
        Ok(identity)
    }

    fn focus_pid(&self, pid: u32) -> Result<AppIdentity, PlatformError> {
        self.actions
            .lock()
            .unwrap()
            .push(RecordedAction::FocusPid(pid));
        let name = self
            .windows
            .lock()
            .unwrap()
            .iter()
            .find(|w| w.pid == pid)
            .map(|w| w.app_name.clone())
            .unwrap_or_else(|| format!("App#{pid}"));
        let identity = AppIdentity {
            name,
            pid,
            bundle_id: None,
        };
        *self.frontmost_app.lock().unwrap() = Some(identity.clone());
        Ok(identity)
    }

    fn read_ui_tree(
        &self,
        app_name: Option<&str>,
        max_depth: usize,
        max_nodes: usize,
    ) -> Result<UiTreeSnapshot, PlatformError> {
        let active = self.frontmost_app.lock().unwrap().clone();
        let resolved_name = app_name
            .map(str::to_string)
            .or_else(|| active.as_ref().map(|a| a.name.clone()))
            .unwrap_or_else(|| "DemoApp".to_string());
        let pid = active.map(|a| a.pid).unwrap_or(4242);
        let nodes = self.raw_ui_nodes.lock().unwrap().clone();
        Ok(prune_ui_tree(
            &nodes,
            resolved_name,
            pid,
            Some("Main Window".to_string()),
            max_depth,
            max_nodes,
        ))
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
            ScreenshotTarget::AppWindow { app_name } => {
                let windows = self.list_windows()?;
                let win = windows
                    .into_iter()
                    .find(|w| w.app_name.eq_ignore_ascii_case(&app_name))
                    .ok_or_else(|| {
                        PlatformError::NotFound(format!("No visible window for app '{app_name}'"))
                    })?;
                (
                    Point::new(win.bounds.x, win.bounds.y),
                    win.bounds.width,
                    win.bounds.height,
                    primary.scale_factor,
                )
            }
        };
        let phys_w = ((lw * scale).round() as u32).clamp(1, 320);
        let phys_h = ((lh * scale).round() as u32).clamp(1, 240);
        let img = RgbaImage::from_pixel(phys_w, phys_h, Rgba([32, 64, 128, 255]));
        Ok(CapturedImage {
            image: DynamicImage::ImageRgba8(img),
            origin,
            logical_width: lw,
            logical_height: lh,
            scale_factor: scale,
            warning: None,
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

    fn scroll(&self, x: f64, y: f64, delta_x: i32, delta_y: i32) -> Result<(), PlatformError> {
        *self.cursor.lock().unwrap() = Point::new(x, y);
        self.actions.lock().unwrap().push(RecordedAction::Scroll {
            x,
            y,
            delta_x,
            delta_y,
        });
        Ok(())
    }

    fn type_text_direct(&self, text: &str) -> Result<(), PlatformError> {
        self.actions
            .lock()
            .unwrap()
            .push(RecordedAction::TypeTextDirect(text.to_string()));
        Ok(())
    }

    fn press_hotkey(&self, hotkey: &NormalizedHotkey) -> Result<(), PlatformError> {
        self.actions
            .lock()
            .unwrap()
            .push(RecordedAction::PressHotkey(hotkey.canonical.clone()));
        Ok(())
    }

    fn clipboard_get_text(&self) -> Result<Option<String>, PlatformError> {
        Ok(self.clipboard.lock().unwrap().clone())
    }

    fn clipboard_set_text(&self, text: &str) -> Result<(), PlatformError> {
        *self.clipboard.lock().unwrap() = Some(text.to_string());
        self.actions
            .lock()
            .unwrap()
            .push(RecordedAction::ClipboardSet(text.to_string()));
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
        };
        let rear_doc = WindowInfo {
            window_id: 201,
            app_name: "文本编辑".to_string(),
            pid: 7769,
            title: "未命名".to_string(),
            bounds: Rect::new(221.0, 71.0, 586.0, 488.0),
            is_minimized: false,
            is_frontmost: false,
        };
        let stage_thumb = WindowInfo {
            window_id: 200,
            app_name: "文本编辑".to_string(),
            pid: 7769,
            title: "Thumb".to_string(),
            bounds: Rect::new(16.0, 228.0, 78.0, 108.0),
            is_minimized: false,
            is_frontmost: false,
        };

        // Same-size tiebreaker must choose earliest Z-order (index 0: 未命名2).
        let same_size = [&front_doc, &rear_doc];
        assert_eq!(select_best_window_index(&same_size), Some(0));

        // Even if a Stage Manager thumbnail appeared first, full-size window wins.
        let with_thumb = [&stage_thumb, &front_doc, &rear_doc];
        assert_eq!(select_best_window_index(&with_thumb), Some(1));
    }
}
