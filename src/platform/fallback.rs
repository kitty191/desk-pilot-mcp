#![cfg(not(target_os = "macos"))]

use crate::coords::{DisplayInfo, Point};
use crate::platform::{
    AppIdentity, CapturedImage, MouseButton, PermissionStatus, PlatformBackend, PlatformError,
    RawUiTreeCapture, ScreenshotTarget, WindowInfo,
};
use crate::safety::NormalizedHotkey;

/// Graceful fallback backend for non-macOS platforms (Linux / Windows).
///
/// Allows full protocol compilation, unit testing, and `--dry-run` E2E verification on
/// all three CI platforms while returning clear diagnostics for live desktop mutations.
#[derive(Debug, Default)]
pub struct FallbackBackend;

impl FallbackBackend {
    pub fn new() -> Self {
        Self
    }

    fn unsupported(&self, action: &str) -> PlatformError {
        PlatformError::Unsupported(format!(
            "'{action}' requires a native desktop backend. Full native automation is currently implemented for macOS; on '{}' run with `--dry-run` for protocol testing.",
            std::env::consts::OS
        ))
    }
}

impl PlatformBackend for FallbackBackend {
    fn os_name(&self) -> &'static str {
        std::env::consts::OS
    }

    fn check_permissions(&self) -> PermissionStatus {
        PermissionStatus {
            os: std::env::consts::OS.to_string(),
            accessibility_granted: false,
            screen_recording_granted: false,
            native_backend_available: false,
            notes: vec![format!(
                "Native desktop automation backend is currently macOS-only; running graceful fallback on '{}'.",
                std::env::consts::OS
            )],
        }
    }

    fn get_displays(&self) -> Result<Vec<DisplayInfo>, PlatformError> {
        // Provide a deterministic virtual display geometry so `--dry-run` coordinate validation
        // and `get_system_info` work cleanly in headless Linux/Windows CI environments.
        Ok(vec![DisplayInfo::virtual_display()])
    }

    fn get_cursor_position(&self) -> Result<Point, PlatformError> {
        Ok(Point::new(960.0, 540.0))
    }

    fn get_frontmost_app(&self) -> Result<Option<AppIdentity>, PlatformError> {
        Ok(None)
    }

    fn list_windows(&self) -> Result<Vec<WindowInfo>, PlatformError> {
        Err(self.unsupported("list_windows"))
    }

    fn focus_app(
        &self,
        _app_name: &str,
        _launch_if_closed: bool,
    ) -> Result<AppIdentity, PlatformError> {
        Err(self.unsupported("focus_app"))
    }

    fn focus_pid(&self, _pid: u32) -> Result<AppIdentity, PlatformError> {
        Err(self.unsupported("focus_pid"))
    }

    fn read_raw_ui_tree(
        &self,
        _app_name: Option<&str>,
        _window_title: Option<&str>,
        _max_depth: usize,
        _max_nodes: usize,
    ) -> Result<RawUiTreeCapture, PlatformError> {
        Err(self.unsupported("get_ui_tree"))
    }

    fn read_raw_ui_tree_for_pid(
        &self,
        _pid: u32,
        _max_depth: usize,
        _max_nodes: usize,
    ) -> Result<RawUiTreeCapture, PlatformError> {
        Err(self.unsupported("get_ui_tree"))
    }

    fn capture_screenshot(
        &self,
        _target: ScreenshotTarget,
    ) -> Result<CapturedImage, PlatformError> {
        Err(self.unsupported("take_screenshot"))
    }

    fn mouse_move(&self, _x: f64, _y: f64) -> Result<(), PlatformError> {
        Err(self.unsupported("mouse_action(move)"))
    }

    fn mouse_click(
        &self,
        _x: f64,
        _y: f64,
        _button: MouseButton,
        _clicks: u32,
    ) -> Result<(), PlatformError> {
        Err(self.unsupported("mouse_action(click)"))
    }

    fn mouse_drag(&self, _start: Point, _end: Point) -> Result<(), PlatformError> {
        Err(self.unsupported("mouse_action(drag)"))
    }

    fn scroll(
        &self,
        _point: Point,
        _delta_x: i32,
        _delta_y: i32,
        _before_event: Option<&mut dyn FnMut() -> bool>,
    ) -> Result<(), PlatformError> {
        Err(self.unsupported("scroll"))
    }

    fn type_text_direct(
        &self,
        _chars: &mut dyn Iterator<Item = char>,
    ) -> Result<(), PlatformError> {
        Err(self.unsupported("type_text"))
    }

    fn press_hotkey(&self, _hotkey: &NormalizedHotkey) -> Result<(), PlatformError> {
        Err(self.unsupported("press_hotkey"))
    }

    fn clipboard_get_text(&self) -> Result<Option<String>, PlatformError> {
        Err(self.unsupported("clipboard_get_text"))
    }

    fn clipboard_set_text(&self, _text: &str) -> Result<(), PlatformError> {
        Err(self.unsupported("clipboard_set_text"))
    }
}
