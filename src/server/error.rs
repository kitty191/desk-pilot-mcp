//! Stable recovery instructions shared by structured and text-only MCP clients.
use rmcp::model::CallToolResult;
use serde_json::json;
use thiserror::Error;

use crate::coords::CoordError;
use crate::platform::PlatformError;
use crate::safety::SafetyError;
use crate::ui_tree::UiTreeError;

#[derive(Debug, Error)]
pub(super) enum ToolError {
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Platform(#[from] PlatformError),
    #[error(transparent)]
    Safety(#[from] SafetyError),
    #[error(transparent)]
    Coordinates(#[from] CoordError),
    #[error(transparent)]
    Reference(#[from] UiTreeError),
    #[error("Safety check failed because {0}")]
    UnknownState(String),
    #[error("The clipboard changed during input. Any new contents were left alone.")]
    ClipboardChanged,
    #[error("Could not verify or restore the original clipboard. Input may have been sent.")]
    ClipboardRestore,
    #[error("Task execution failed: {0}")]
    Task(#[from] tokio::task::JoinError),
    #[error("Image encoding failed: {0}")]
    Image(#[from] image::ImageError),
    #[error("Serialization failed: {0}")]
    Serialization(#[from] serde_json::Error),
}

impl ToolError {
    pub(super) fn result(self) -> CallToolResult {
        // Never infer recovery from localized backend messages or retry a write automatically.
        let (code, next_step) = match &self {
            Self::Invalid(_)
            | Self::Reference(UiTreeError::InvalidSnapshotId(_))
            | Self::Safety(SafetyError::InvalidHotkey(_))
            | Self::Coordinates(
                CoordError::InvalidDimensions { .. } | CoordError::NonFinite { .. },
            ) => (
                "invalid_arguments",
                "Check the tool schema and correct the arguments.",
            ),
            Self::Coordinates(CoordError::NoDisplays) => (
                "no_displays",
                "Check for an active display with get_system_info.",
            ),
            Self::Coordinates(
                CoordError::OutOfBounds { .. } | CoordError::RegionOutOfBounds { .. },
            ) => (
                "out_of_bounds",
                "Check get_system_info and use global logical points within a display.",
            ),
            Self::Reference(UiTreeError::InvalidRefFormat(_)) => {
                ("invalid_ref", "Copy an exact ref_id from get_ui_tree.")
            }
            Self::Reference(UiTreeError::NoSnapshot) => (
                "no_snapshot",
                "Call get_ui_tree for the intended app before click_ref.",
            ),
            Self::Reference(UiTreeError::SnapshotMismatch { .. }) => (
                "snapshot_mismatch",
                "Call get_ui_tree again, verify the target's role and label, and use the matching snapshot_id and ref_id.",
            ),
            Self::Reference(UiTreeError::RefNotFound { .. }) => (
                "ref_not_found",
                "Call get_ui_tree again, verify the target's role and label, and select a fresh ref_id.",
            ),
            Self::Reference(UiTreeError::SnapshotExpired { .. }) => (
                "snapshot_expired",
                "Call get_ui_tree again, verify the target's role and label, and select a fresh ref_id.",
            ),
            Self::Reference(UiTreeError::ElementDisabled { .. }) => (
                "element_disabled",
                "Call get_ui_tree again, check whether the control is enabled, and choose an enabled control.",
            ),
            Self::Reference(UiTreeError::TargetChanged(_) | UiTreeError::SnapshotSuperseded) => (
                "target_changed",
                "Call get_ui_tree again, verify the target's role, label, and window state, and select a fresh ref_id.",
            ),
            Self::Reference(UiTreeError::CounterOverflow { .. }) => (
                "internal_error",
                "Restart the MCP server session and call get_ui_tree again.",
            ),
            Self::Safety(SafetyError::BlockedApp { .. }) => {
                ("blocked_app", "Stop. The application is blocked by policy.")
            }
            Self::Safety(SafetyError::FailsafeTriggered { .. }) => (
                "failsafe_triggered",
                "Stop and wait for the user to resume control.",
            ),
            Self::Safety(SafetyError::RateLimitExceeded { .. }) => (
                "rate_limited",
                "Wait for the rate limit window to pass and check the target again.",
            ),
            Self::UnknownState(_) => (
                "safety_state_unknown",
                "Stop input. Check the cursor and active app with get_system_info.",
            ),
            Self::ClipboardChanged => (
                "clipboard_changed",
                "Stop. Inspect the target and clipboard before any further input.",
            ),
            Self::ClipboardRestore => (
                "clipboard_restore_failed",
                "Stop. Check the clipboard for temporary text and verify the target. Do not repeat input automatically.",
            ),
            Self::Platform(PlatformError::PermissionDenied(_)) => (
                "permission_denied",
                "Check get_system_info and ask the user to review host permissions.",
            ),
            Self::Platform(PlatformError::NotFound(_)) => (
                "target_not_found",
                "Use list_windows to check the app name and window visibility.",
            ),
            Self::Platform(PlatformError::WindowNotConfirmed) => (
                "window_not_confirmed",
                "Bring the intended window forward, verify its exact title, and check for partial input before retrying.",
            ),
            Self::Platform(PlatformError::ClipboardUnsupported) => (
                "clipboard_unsupported",
                "Use direct input if the target accepts it, or ask the user to prepare a plain-text clipboard.",
            ),
            Self::Platform(PlatformError::Unsupported(_)) => (
                "unsupported_platform",
                "Check get_system_info for native backend availability. Use demo for testing.",
            ),
            Self::Platform(PlatformError::FocusNotConfirmed { .. }) => (
                "focus_not_confirmed",
                "Ask the user to bring the intended window to the foreground. Re-read get_ui_tree and verify the window before sending input.",
            ),
            Self::Platform(PlatformError::OsError(_)) => (
                "platform_error",
                "Inspect the current UI and permissions before any further input.",
            ),
            Self::Image(_) => (
                "image_encoding_failed",
                "Try a smaller region or another image format.",
            ),
            Self::Task(_) | Self::Serialization(_) => (
                "internal_error",
                "Inspect the current state before repeating any action.",
            ),
        };
        CallToolResult::structured_error(json!({
            "code": code, "message": self.to_string(), "next_step": next_step
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unconfirmed_focus_reports_the_observed_app_and_recovery() {
        let result = ToolError::from(PlatformError::FocusNotConfirmed {
            target: "TextEdit".into(),
            pid: 42,
            observed: "'Other App' (pid 71)".into(),
        })
        .result();

        assert_eq!(result.is_error, Some(true));
        let details = result.structured_content.unwrap();
        assert_eq!(details["code"], "focus_not_confirmed");
        let message = details["message"].as_str().unwrap();
        assert!(message.contains("'TextEdit' (pid 42)"));
        assert!(message.contains("'Other App' (pid 71)"));
        assert!(
            details["next_step"]
                .as_str()
                .unwrap()
                .contains("get_ui_tree")
        );
    }
}
