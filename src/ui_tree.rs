use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::coords::{Point, Rect};

/// Default maximum recursion depth when walking the Accessibility tree.
pub const DEFAULT_MAX_DEPTH: usize = 8;

/// Default maximum number of interactive nodes returned in a single snapshot.
pub const DEFAULT_MAX_NODES: usize = 150;

/// Bounded maximum number of interactive nodes scanned for identity uniqueness and occlusion
/// even when the public snapshot is truncated at a smaller `max_nodes`.
pub const IDENTITY_SCAN_NODE_LIMIT: usize = 2000;

/// Minimum bounded depth scanned for identity uniqueness and overlay detection even when
/// the client requests a shallower display `max_depth` (e.g. `max_depth = 1`).
pub const IDENTITY_SCAN_MIN_DEPTH: usize = 12;

/// Computes the bounded traversal depth used for identity uniqueness & overlay scanning.
pub fn identity_scan_depth(display_max_depth: usize) -> usize {
    display_max_depth.max(IDENTITY_SCAN_MIN_DEPTH)
}

/// Maximum length in characters retained for a node's title or value to protect LLM context.
const MAX_TEXT_CHARS: usize = 200;

/// Soft TTL after which cached refs are considered expired (5 minutes).
pub const REF_CACHE_TTL: Duration = Duration::from_secs(300);

/// Maximum allowed logical-point drift on bounds/center before treating a control as moved/resized.
pub const TARGET_BOUNDS_TOLERANCE: f64 = 2.0;

/// Maximum allowed logical-point drift when matching a snapshot window to `list_windows()`.
pub const WINDOW_BOUNDS_TOLERANCE: f64 = 4.0;

/// Maximum byte length accepted for an explicit `snapshot_id` argument.
const MAX_SNAPSHOT_ID_LEN: usize = 128;

static SESSION_INSTANCE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Raw UI node collected from a platform accessibility backend before pruning.
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub struct RawUiNode {
    pub role: String,
    pub subrole: Option<String>,
    pub identifier: Option<String>,
    pub title: Option<String>,
    pub value: Option<String>,
    pub description: Option<String>,
    pub bounds: Rect,
    pub enabled: bool,
    pub visible: bool,
    pub modal: bool,
    pub children: Vec<RawUiNode>,
}

/// Pruned, interactive UI element with a short session-scoped `@eN` reference ID.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiElementRef {
    pub ref_id: String,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subrole: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub center: Point,
    pub bounds: Rect,
    pub enabled: bool,
}

/// Serialized result returned by `get_ui_tree`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UiTreeSnapshot {
    #[serde(default)]
    pub snapshot_id: String,
    pub app_name: String,
    pub pid: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_title: Option<String>,
    pub max_depth: usize,
    pub max_nodes: usize,
    pub total_elements: usize,
    pub truncated: bool,
    pub elements: Vec<UiElementRef>,
}

/// Internal identity & geometry fingerprint used to verify a target before live dispatch.
#[derive(Debug, Clone, PartialEq)]
pub struct ElementFingerprint {
    pub role: String,
    pub subrole: Option<String>,
    pub identifier: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    /// Shared record context, including a row's own columns when the row is the target.
    ancestor_context: Vec<Arc<ContainerIdentity>>,
    pub bounds: Rect,
    pub center: Point,
    pub enabled: bool,
    /// Structural child-index path from the root node list (used for ancestor/descendant checks
    /// during same-window occlusion detection; never used as sole identity).
    pub tree_path: Vec<usize>,
}

/// Visible modal sheet, dialog, or popover encountered during accessibility traversal.
#[derive(Debug, Clone, PartialEq)]
pub struct ModalOverlay {
    pub role: String,
    pub bounds: Rect,
    pub modal: bool,
    pub tree_path: Vec<usize>,
}

/// Strength of identity evidence available for a cached interactive element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityStatus {
    /// Uniquely identified by an explicit accessibility identifier (`AXIdentifier`) across a complete scan.
    UniqueByIdentifier,
    /// Uniquely identified by `(role, subrole, title, description, ancestor_context)` across a complete scan.
    UniqueBySemanticContext,
    /// Multiple interactive controls share the same identity signals inside the window.
    Ambiguous { count: usize },
    /// Traversal hit its scan/visit budget before finishing the bounded tree, so uniqueness is unproven.
    IncompleteTraversal,
    /// Control lacks any identifier, title, description, or semantic subrole.
    InsufficientEvidence,
}

/// Pruned snapshot paired with internal verification fingerprints and overlay regions.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedUiTree {
    pub snapshot: UiTreeSnapshot,
    /// Fingerprints aligned 1:1 with `snapshot.elements`.
    pub element_fingerprints: Vec<ElementFingerprint>,
    /// All scanned interactive fingerprints across the bounded identity scan depth/node budget
    /// (may contain controls excluded from `snapshot.elements` by `max_depth` or `max_nodes`).
    pub all_fingerprints: Vec<ElementFingerprint>,
    pub overlays: Vec<ModalOverlay>,
    pub window_bounds: Option<Rect>,
    /// True when raw AX collection or identity scanning hit its depth/node budget before finishing.
    pub identity_scan_incomplete: bool,
}

/// Window-level identity metadata recorded alongside a cached snapshot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WindowSnapshotContext {
    pub bundle_id: Option<String>,
    pub window_id: Option<u32>,
    pub window_title: Option<String>,
    pub scoped_title: Option<String>,
    pub window_bounds: Option<Rect>,
    pub window_ambiguous: bool,
}

#[derive(Debug, Error, PartialEq)]
pub enum UiTreeError {
    #[error("No UI tree has been captured yet. Call `get_ui_tree` before using `click_ref`.")]
    NoSnapshot,

    #[error("UI ref '{0}' is invalid. Expected a reference ID like '@e1' from `get_ui_tree`.")]
    InvalidRefFormat(String),

    #[error(
        "Invalid snapshot_id '{0}'. Expected a non-empty opaque snapshot_id copied verbatim from `get_ui_tree` (ASCII letters, digits, '-' or '_'; do not pass a ref_id)."
    )]
    InvalidSnapshotId(String),

    #[error(
        "Snapshot mismatch for '{app_name}': requested snapshot_id '{provided_snapshot_id}', but the active snapshot is '{current_snapshot_id}'. Call `get_ui_tree` again to refresh."
    )]
    SnapshotMismatch {
        provided_snapshot_id: String,
        current_snapshot_id: String,
        app_name: String,
    },

    #[error(
        "UI ref '{ref_id}' was not found in the latest snapshot for '{app_name}' (valid refs: {valid_range}). Call `get_ui_tree` again to refresh."
    )]
    RefNotFound {
        ref_id: String,
        app_name: String,
        valid_range: String,
    },

    #[error(
        "Cached UI tree snapshot for '{app_name}' expired ({age_secs}s old). Call `get_ui_tree` again to refresh."
    )]
    SnapshotExpired { app_name: String, age_secs: u64 },

    #[error("Target element '{ref_id}' ({target_label}) is disabled and cannot be clicked.")]
    ElementDisabled {
        ref_id: String,
        target_label: String,
    },

    #[error("Target changed or could not be uniquely verified: {0}")]
    TargetChanged(String),

    #[error(
        "This `get_ui_tree` read was superseded by a newer UI snapshot or desktop mutation while in progress. Call `get_ui_tree` again for the latest state."
    )]
    SnapshotSuperseded,

    #[error(
        "Session {kind} counter reached u64::MAX and cannot allocate more unique IDs without wrap-around. Restart the server session."
    )]
    CounterOverflow { kind: &'static str },
}

/// Validates the opaque `snapshot_id` parameter format supplied by clients.
pub fn is_valid_snapshot_id_format(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= MAX_SNAPSHOT_ID_LEN
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Formats a concise human-readable label for diagnostics without dumping sensitive data.
pub fn describe_element(role: &str, title: Option<&str>) -> String {
    match title {
        Some(t) if !t.is_empty() => format!("{role} '{t}'"),
        _ => role.to_string(),
    }
}

/// Maps semantic accessibility subroles (such as macOS window control traffic-light buttons)
/// to `(normalized_subrole, fallback_title)` so unlabeled standard buttons remain self-descriptive.
pub fn semantic_subrole_metadata(
    subrole: Option<&str>,
) -> (Option<&'static str>, Option<&'static str>) {
    match subrole {
        Some("AXCloseButton") => (Some("CloseButton"), Some("Close Window")),
        Some("AXMinimizeButton") => (Some("MinimizeButton"), Some("Minimize Window")),
        Some("AXFullScreenButton") => (Some("FullScreenButton"), Some("Full Screen")),
        Some("AXZoomButton") => (Some("ZoomButton"), Some("Zoom Window")),
        Some("AXClearButton") => (Some("ClearButton"), Some("Clear")),
        Some("AXSearchButton") => (Some("SearchButton"), Some("Search")),
        Some("AXIncrementArrow") => (Some("IncrementArrow"), Some("Increment")),
        Some("AXDecrementArrow") => (Some("DecrementArrow"), Some("Decrement")),
        _ => (None, None),
    }
}

/// Maps platform accessibility role names into concise interactive roles,
/// returning `None` for pure layout containers or non-interactive elements.
pub fn normalize_interactive_role(role: &str, subrole: Option<&str>) -> Option<&'static str> {
    if let Some(sub) = subrole {
        match sub {
            "AXFinderItem" if role == "AXImage" => return Some("FileItem"),
            "AXSearchField" => return Some("SearchField"),
            "AXSwitch" => return Some("Switch"),
            "AXTabButton" => return Some("Tab"),
            "AXCloseButton" | "AXMinimizeButton" | "AXFullScreenButton" | "AXZoomButton" => {
                return Some("Button");
            }
            _ => {}
        }
    }

    match role {
        "AXButton" | "Button" => Some("Button"),
        "AXTextField" | "TextField" => Some("TextField"),
        "AXTextArea" | "TextArea" => Some("TextArea"),
        "AXSearchField" | "SearchField" => Some("SearchField"),
        "AXComboBox" | "ComboBox" => Some("ComboBox"),
        "AXCheckBox" | "CheckBox" => Some("CheckBox"),
        "AXRadioButton" | "RadioButton" => Some("RadioButton"),
        "AXPopUpButton" | "PopUpButton" => Some("PopUpButton"),
        "AXMenuButton" | "MenuButton" => Some("MenuButton"),
        "AXMenuItem" | "MenuItem" => Some("MenuItem"),
        "AXMenuBarItem" | "MenuBarItem" => Some("MenuBarItem"),
        "AXLink" | "Link" => Some("Link"),
        "AXTab" | "Tab" => Some("Tab"),
        "AXSlider" | "Slider" => Some("Slider"),
        "AXSwitch" | "Switch" => Some("Switch"),
        "AXIncrementor" | "Stepper" => Some("Stepper"),
        "AXDisclosureTriangle" | "DisclosureTriangle" => Some("DisclosureTriangle"),
        "AXSegmentedControl" | "SegmentedControl" => Some("SegmentedControl"),
        _ => None,
    }
}

/// Extracts the first meaningful text label inside a subtree (used for SwiftUI / AppKit
/// `AXOutlineRow` / `AXRow` sidebar items whose visible label lives in a child `AXStaticText`).
fn find_descendant_label(node: &RawUiNode, max_hops: usize) -> Option<String> {
    if !node.visible {
        return None;
    }
    if let Some(label) = sanitize_text(node.title.as_deref())
        .or_else(|| sanitize_text(node.description.as_deref()))
        .or_else(|| {
            if matches!(node.role.as_str(), "AXStaticText" | "StaticText") {
                sanitize_text(node.value.as_deref())
            } else {
                None
            }
        })
    {
        return Some(label);
    }
    if max_hops == 0 {
        return None;
    }
    for child in &node.children {
        if let Some(found) = find_descendant_label(child, max_hops - 1) {
            return Some(found);
        }
    }
    None
}

/// Keep fields distinct: punctuation in an AX title must not turn into an identifier
/// or another column. This evidence stays internal and is shared by sibling controls.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ContainerIdentity {
    role: String,
    identifier: Option<String>,
    title: Option<String>,
    description: Option<String>,
    labels: Vec<StaticLabel>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StaticLabel {
    title: Option<String>,
    value: Option<String>,
    description: Option<String>,
}

fn is_row(node: &RawUiNode) -> bool {
    matches!(node.role.as_str(), "AXRow" | "Row") || node.subrole.as_deref() == Some("AXOutlineRow")
}

/// Read every visible column, including text inside a row's immediate cell wrappers.
/// Do not borrow text from other records or interactive controls.
fn collect_record_labels(node: &RawUiNode, labels: &mut Vec<StaticLabel>) {
    for child in &node.children {
        if !child.visible
            || is_row(child)
            || normalize_interactive_role(&child.role, child.subrole.as_deref()).is_some()
        {
            continue;
        }
        match child.role.as_str() {
            "AXStaticText" | "StaticText" => {
                // Display truncation must not collapse two record numbers with a common prefix.
                let text = |s: &Option<String>| {
                    s.as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                };
                let label = StaticLabel {
                    title: text(&child.title),
                    value: text(&child.value),
                    description: text(&child.description),
                };
                if label.title.is_some() || label.value.is_some() || label.description.is_some() {
                    labels.push(label);
                }
            }
            "AXCell" | "Cell" | "AXGroup" | "Group" if is_row(node) => {
                collect_record_labels(child, labels);
            }
            _ => {}
        }
    }
}

fn container_identity(node: &RawUiNode) -> Option<Arc<ContainerIdentity>> {
    let identifier = sanitize_text(node.identifier.as_deref());
    let title = sanitize_text(node.title.as_deref());
    let description = sanitize_text(node.description.as_deref());
    let mut labels = Vec::new();
    if is_row(node) || matches!(node.role.as_str(), "AXGroup" | "Group" | "AXCell" | "Cell") {
        collect_record_labels(node, &mut labels);
    }
    if identifier.is_none() && title.is_none() && description.is_none() && labels.is_empty() {
        return None;
    }
    Some(Arc::new(ContainerIdentity {
        role: node.role.clone(),
        identifier,
        title,
        description,
        labels,
    }))
}

/// Detects interactive sidebar/list rows (e.g. macOS System Settings `AXOutline` → `AXRow`
/// with subrole `AXOutlineRow`) that carry a visible text label.
fn classify_interactive_row(node: &RawUiNode) -> Option<(&'static str, String)> {
    let is_outline_row = node.subrole.as_deref() == Some("AXOutlineRow");
    if !is_row(node) {
        return None;
    }
    let label = find_descendant_label(node, 4)?;
    let role_name = if is_outline_row {
        "SidebarItem"
    } else {
        "ListItem"
    };
    Some((role_name, label))
}

fn is_overlay_container(node: &RawUiNode) -> bool {
    node.modal
        || matches!(
            node.role.as_str(),
            "AXSheet" | "AXDialog" | "AXPopover" | "Sheet" | "Dialog" | "Popover"
        )
        || matches!(
            node.subrole.as_deref(),
            Some("AXDialog" | "AXSystemDialog" | "AXFloatingWindow" | "AXSystemFloatingWindow")
        )
}

fn sanitize_text(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut chars = trimmed.chars();
    let collected: String = chars.by_ref().take(MAX_TEXT_CHARS).collect();
    if chars.next().is_some() {
        Some(format!("{collected}…"))
    } else {
        Some(collected)
    }
}

/// Prunes raw UI nodes into a compact list of interactive controls with local `@e1..@eN` refs.
#[allow(dead_code)]
pub fn prune_ui_tree(
    roots: &[RawUiNode],
    app_name: impl Into<String>,
    pid: u32,
    window_title: Option<String>,
    max_depth: usize,
    max_nodes: usize,
) -> UiTreeSnapshot {
    extract_ui_tree(
        roots,
        app_name,
        pid,
        window_title,
        None,
        max_depth,
        max_nodes,
        &[],
        false,
    )
    .snapshot
}

/// Prunes raw UI nodes and retains internal identity fingerprints and modal/overlay regions.
///
/// Display output is capped at `max_depth` and `max_nodes`, while identity scanning continues
/// across the bounded tree up to `identity_scan_depth(max_depth)` and [`IDENTITY_SCAN_NODE_LIMIT`]
/// so display truncation (by depth or count) cannot hide duplicate controls.
#[allow(clippy::too_many_arguments)]
pub fn extract_ui_tree(
    roots: &[RawUiNode],
    app_name: impl Into<String>,
    pid: u32,
    window_title: Option<String>,
    window_bounds: Option<Rect>,
    max_depth: usize,
    max_nodes: usize,
    roles: &[String],
    raw_truncated: bool,
) -> ExtractedUiTree {
    let scan_depth = identity_scan_depth(max_depth);
    let mut walk = TreeWalk {
        display_max_depth: max_depth,
        scan_max_depth: scan_depth,
        max_nodes,
        roles,
        ..Default::default()
    };
    let mut overlays = Vec::new();
    for (root_idx, root) in roots.iter().enumerate() {
        walk.path.push(root_idx);
        walk.visit(root, 0);
        walk.path.pop();
        if walk.node_limit_exceeded {
            break;
        }
    }
    let identity_scan_incomplete = raw_truncated || walk.depth_exceeded || walk.node_limit_exceeded;

    // Collect visible modal/sheet/dialog/popover overlays across the bounded scan depth even if
    // interactive node collection truncated early at `max_depth` or `max_nodes`.
    let mut overlay_path = Vec::new();
    for (root_idx, root) in roots.iter().enumerate() {
        overlay_path.push(root_idx);
        collect_overlays(root, 0, scan_depth, &mut overlay_path, &mut overlays);
        overlay_path.pop();
    }

    let inferred_window_bounds = window_bounds.or_else(|| {
        roots
            .first()
            .filter(|r| !r.bounds.is_empty())
            .map(|r| r.bounds)
    });

    let snapshot = UiTreeSnapshot {
        snapshot_id: String::new(),
        app_name: app_name.into(),
        pid,
        window_title: sanitize_text(window_title.as_deref()),
        max_depth,
        max_nodes,
        total_elements: walk.elements.len(),
        truncated: walk.display_truncated || identity_scan_incomplete,
        elements: walk.elements,
    };

    ExtractedUiTree {
        snapshot,
        element_fingerprints: walk.element_fingerprints,
        all_fingerprints: walk.all_fingerprints,
        overlays,
        window_bounds: inferred_window_bounds,
        identity_scan_incomplete,
    }
}

#[derive(Default)]
struct TreeWalk<'a> {
    display_max_depth: usize,
    scan_max_depth: usize,
    max_nodes: usize,
    roles: &'a [String],
    path: Vec<usize>,
    context: Vec<Arc<ContainerIdentity>>,
    elements: Vec<UiElementRef>,
    element_fingerprints: Vec<ElementFingerprint>,
    all_fingerprints: Vec<ElementFingerprint>,
    depth_exceeded: bool,
    node_limit_exceeded: bool,
    display_truncated: bool,
}

impl TreeWalk<'_> {
    fn visit(&mut self, node: &RawUiNode, depth: usize) {
        if !node.visible {
            return;
        }

        // The row itself and its buttons must agree on the record being acted on.
        let context = if is_row(node) || (depth > 0 && !node.children.is_empty()) {
            container_identity(node)
        } else {
            None
        };
        if !node.bounds.is_empty() {
            let description = sanitize_text(node.description.as_deref());
            let control = normalize_interactive_role(&node.role, node.subrole.as_deref())
                .map(|role| {
                    let (subrole, fallback) = semantic_subrole_metadata(node.subrole.as_deref());
                    let title = sanitize_text(node.title.as_deref())
                        .or_else(|| description.clone())
                        .or_else(|| fallback.map(str::to_owned));
                    (
                        role,
                        subrole.map(str::to_owned),
                        title,
                        sanitize_text(node.value.as_deref()),
                    )
                })
                .or_else(|| {
                    classify_interactive_row(node)
                        .map(|(role, label)| (role, None, Some(label), None))
                });

            if let Some((role, subrole, title, value)) = control {
                if self.all_fingerprints.len() >= IDENTITY_SCAN_NODE_LIMIT {
                    self.node_limit_exceeded = true;
                    return;
                }
                let mut ancestor_context = self.context.clone();
                if is_row(node) {
                    ancestor_context.extend(context.iter().cloned());
                }
                let center = node.bounds.center();
                let fp = ElementFingerprint {
                    role: role.to_owned(),
                    subrole: subrole.clone(),
                    identifier: if role == "FileItem" {
                        node.identifier.clone()
                    } else {
                        sanitize_text(node.identifier.as_deref())
                    },
                    title: title.clone(),
                    description,
                    ancestor_context,
                    bounds: node.bounds,
                    center,
                    enabled: node.enabled,
                    tree_path: self.path.clone(),
                };
                if self.roles.is_empty() || self.roles.iter().any(|filter| filter == role) {
                    if depth <= self.display_max_depth && self.elements.len() < self.max_nodes {
                        self.elements.push(UiElementRef {
                            ref_id: format!("@e{}", self.elements.len() + 1),
                            role: role.to_owned(),
                            subrole,
                            title,
                            value,
                            center,
                            bounds: node.bounds,
                            enabled: node.enabled,
                        });
                        self.element_fingerprints.push(fp.clone());
                    } else {
                        self.display_truncated = true;
                    }
                }
                self.all_fingerprints.push(fp);
            }
        }

        // Depth is a local cutoff. Only the global node budget can stop sibling visits.
        if depth == self.scan_max_depth {
            self.depth_exceeded |= node.children.iter().any(|c| c.visible);
            return;
        }
        let previous_len = self.context.len();
        self.context.extend(context);
        for (idx, child) in node.children.iter().enumerate() {
            self.path.push(idx);
            self.visit(child, depth + 1);
            self.path.pop();
            if self.node_limit_exceeded {
                break;
            }
        }
        self.context.truncate(previous_len);
    }
}

fn collect_overlays(
    node: &RawUiNode,
    depth: usize,
    max_depth: usize,
    path: &mut Vec<usize>,
    overlays: &mut Vec<ModalOverlay>,
) {
    if depth > max_depth || !node.visible {
        return;
    }
    if depth > 0 && is_overlay_container(node) {
        overlays.push(ModalOverlay {
            role: node.role.clone(),
            bounds: node.bounds,
            modal: node.modal,
            tree_path: path.clone(),
        });
    }
    if depth < max_depth {
        for (child_idx, child) in node.children.iter().enumerate() {
            path.push(child_idx);
            collect_overlays(child, depth + 1, max_depth, path, overlays);
            path.pop();
        }
    }
}

impl ElementFingerprint {
    /// Classifies whether this element has sufficient, proven-unique identity evidence within `all`,
    /// explicitly distinguishing an incomplete traversal from a proven-unique control.
    pub fn classify_identity(
        &self,
        all: &[ElementFingerprint],
        scan_incomplete: bool,
    ) -> IdentityStatus {
        if let Some(id) = self.identifier.as_deref() {
            let id_count = all
                .iter()
                .filter(|other| other.identifier.as_deref() == Some(id))
                .count();
            if id_count == 1 {
                return if scan_incomplete {
                    IdentityStatus::IncompleteTraversal
                } else {
                    IdentityStatus::UniqueByIdentifier
                };
            }
            let scoped_count = all
                .iter()
                .filter(|other| {
                    other.identifier.as_deref() == Some(id)
                        && other.role == self.role
                        && other.subrole == self.subrole
                        && other.title == self.title
                        && other.description == self.description
                        && other.ancestor_context == self.ancestor_context
                })
                .count();
            if scoped_count == 1 {
                return if scan_incomplete {
                    IdentityStatus::IncompleteTraversal
                } else {
                    IdentityStatus::UniqueBySemanticContext
                };
            }
            return IdentityStatus::Ambiguous {
                count: scoped_count.max(id_count),
            };
        }

        if self.title.is_none() && self.description.is_none() && self.subrole.is_none() {
            return IdentityStatus::InsufficientEvidence;
        }

        let count = all
            .iter()
            .filter(|other| {
                other.identifier.is_none()
                    && other.role == self.role
                    && other.subrole == self.subrole
                    && other.title == self.title
                    && other.description == self.description
                    && other.ancestor_context == self.ancestor_context
            })
            .count();
        if count > 1 {
            IdentityStatus::Ambiguous { count }
        } else if scan_incomplete {
            IdentityStatus::IncompleteTraversal
        } else {
            IdentityStatus::UniqueBySemanticContext
        }
    }
}

pub fn rects_within_tolerance(a: Rect, b: Rect, tolerance: f64) -> bool {
    (a.x - b.x).abs() <= tolerance
        && (a.y - b.y).abs() <= tolerance
        && (a.width - b.width).abs() <= tolerance
        && (a.height - b.height).abs() <= tolerance
}

pub fn points_within_tolerance(a: Point, b: Point, tolerance: f64) -> bool {
    (a.x - b.x).abs() <= tolerance && (a.y - b.y).abs() <= tolerance
}

fn is_path_prefix(prefix: &[usize], path: &[usize]) -> bool {
    prefix.len() <= path.len() && path[..prefix.len()] == *prefix
}

/// Re-verifies a cached target against a freshly read live accessibility tree without publishing
/// or mutating client-visible refs.
pub fn verify_target_in_live_tree<'a>(
    ref_id: &str,
    expected: &ElementFingerprint,
    expected_identity: IdentityStatus,
    expected_window: &WindowSnapshotContext,
    live: &'a ExtractedUiTree,
) -> Result<&'a ElementFingerprint, UiTreeError> {
    match expected_identity {
        IdentityStatus::UniqueByIdentifier | IdentityStatus::UniqueBySemanticContext => {}
        IdentityStatus::Ambiguous { count } => {
            return Err(UiTreeError::TargetChanged(format!(
                "{} matches {count} indistinguishable controls in the snapshot and cannot be uniquely verified.",
                describe_element(&expected.role, expected.title.as_deref())
            )));
        }
        IdentityStatus::IncompleteTraversal => {
            return Err(UiTreeError::TargetChanged(format!(
                "accessibility tree traversal was incomplete when {} was snapshotted, so uniqueness could not be proven.",
                describe_element(&expected.role, expected.title.as_deref())
            )));
        }
        IdentityStatus::InsufficientEvidence => {
            return Err(UiTreeError::TargetChanged(format!(
                "{} has no identifier, title, description, or semantic subrole for safe verification.",
                expected.role
            )));
        }
    }

    if live.identity_scan_incomplete {
        return Err(UiTreeError::TargetChanged(format!(
            "live accessibility tree traversal was incomplete while verifying {}; cannot prove target uniqueness.",
            describe_element(&expected.role, expected.title.as_deref())
        )));
    }

    if let Some(exp_title) = expected_window.window_title.as_deref()
        && live.snapshot.window_title.as_deref() != Some(exp_title)
    {
        return Err(UiTreeError::TargetChanged(format!(
            "active window title changed from '{exp_title}' to '{}'.",
            live.snapshot.window_title.as_deref().unwrap_or("<none>")
        )));
    }

    if let (Some(exp_bounds), Some(live_bounds)) =
        (expected_window.window_bounds, live.window_bounds)
        && !rects_within_tolerance(exp_bounds, live_bounds, WINDOW_BOUNDS_TOLERANCE)
    {
        return Err(UiTreeError::TargetChanged(format!(
            "active window geometry changed from ({:.0},{:.0} {:.0}x{:.0}) to ({:.0},{:.0} {:.0}x{:.0}).",
            exp_bounds.x,
            exp_bounds.y,
            exp_bounds.width,
            exp_bounds.height,
            live_bounds.x,
            live_bounds.y,
            live_bounds.width,
            live_bounds.height
        )));
    }

    let matches: Vec<&ElementFingerprint> = match expected_identity {
        IdentityStatus::UniqueByIdentifier => {
            let id = expected.identifier.as_deref();
            let id_total = live
                .all_fingerprints
                .iter()
                .filter(|cand| cand.identifier.as_deref() == id)
                .count();
            if id_total > 1 {
                return Err(UiTreeError::TargetChanged(format!(
                    "multiple controls ({id_total}) now share the expected identifier in the live UI."
                )));
            }
            live.all_fingerprints
                .iter()
                .filter(|cand| {
                    cand.identifier.as_deref() == id
                        && cand.role == expected.role
                        && cand.subrole == expected.subrole
                        && cand.title == expected.title
                        && cand.description == expected.description
                        && cand.ancestor_context == expected.ancestor_context
                })
                .collect()
        }
        IdentityStatus::UniqueBySemanticContext => live
            .all_fingerprints
            .iter()
            .filter(|cand| {
                cand.identifier == expected.identifier
                    && cand.role == expected.role
                    && cand.subrole == expected.subrole
                    && cand.title == expected.title
                    && cand.description == expected.description
                    && cand.ancestor_context == expected.ancestor_context
            })
            .collect(),
        IdentityStatus::Ambiguous { .. }
        | IdentityStatus::IncompleteTraversal
        | IdentityStatus::InsufficientEvidence => unreachable!(),
    };

    if matches.is_empty() {
        return Err(UiTreeError::TargetChanged(format!(
            "{} is no longer present with matching identity/context in the live UI.",
            describe_element(&expected.role, expected.title.as_deref())
        )));
    }
    if matches.len() > 1 {
        return Err(UiTreeError::TargetChanged(format!(
            "{} now matches {} controls in the live UI and cannot be uniquely disambiguated.",
            describe_element(&expected.role, expected.title.as_deref()),
            matches.len()
        )));
    }

    let live_el = matches[0];

    if !live_el.enabled {
        return Err(UiTreeError::ElementDisabled {
            ref_id: ref_id.to_string(),
            target_label: describe_element(&live_el.role, live_el.title.as_deref()),
        });
    }

    if !rects_within_tolerance(expected.bounds, live_el.bounds, TARGET_BOUNDS_TOLERANCE)
        || !points_within_tolerance(expected.center, live_el.center, TARGET_BOUNDS_TOLERANCE)
        || !live_el.bounds.contains(expected.center)
    {
        return Err(UiTreeError::TargetChanged(format!(
            "{} moved or resized from ({:.1},{:.1} {:.1}x{:.1}) to ({:.1},{:.1} {:.1}x{:.1}).",
            describe_element(&expected.role, expected.title.as_deref()),
            expected.bounds.x,
            expected.bounds.y,
            expected.bounds.width,
            expected.bounds.height,
            live_el.bounds.x,
            live_el.bounds.y,
            live_el.bounds.width,
            live_el.bounds.height
        )));
    }

    // Check for same-window modal sheets/dialogs/popovers blocking or covering the target.
    for overlay in &live.overlays {
        if is_path_prefix(&overlay.tree_path, &live_el.tree_path)
            || is_path_prefix(&live_el.tree_path, &overlay.tree_path)
        {
            continue;
        }
        let blocks_window = overlay.modal
            || matches!(
                overlay.role.as_str(),
                "AXSheet" | "AXDialog" | "Sheet" | "Dialog"
            );
        if blocks_window {
            return Err(UiTreeError::TargetChanged(format!(
                "a modal/sheet overlay ({}) is blocking the target window.",
                overlay.role
            )));
        }
        if !overlay.bounds.is_empty() && overlay.bounds.contains(expected.center) {
            return Err(UiTreeError::TargetChanged(format!(
                "an overlay ({}) covers the target click point ({:.1}, {:.1}).",
                overlay.role, expected.center.x, expected.center.y
            )));
        }
    }

    // Check whether a later non-ancestor/non-descendant interactive control overlaps the click point.
    for other in &live.all_fingerprints {
        if other.tree_path == live_el.tree_path
            || is_path_prefix(&other.tree_path, &live_el.tree_path)
            || is_path_prefix(&live_el.tree_path, &other.tree_path)
        {
            continue;
        }
        if other.tree_path > live_el.tree_path && other.bounds.contains(expected.center) {
            return Err(UiTreeError::TargetChanged(format!(
                "another control ({}) overlaps the target click point ({:.1}, {:.1}).",
                describe_element(&other.role, other.title.as_deref()),
                expected.center.x,
                expected.center.y
            )));
        }
    }

    Ok(live_el)
}

fn new_session_token() -> String {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let instance = SESSION_INSTANCE_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{pid:x}_{nanos:x}_{instance:x}")
}

/// Short-lived in-memory cache of the most recent `get_ui_tree` snapshot for `click_ref`.
///
/// Allocates session-unique monotonically increasing `@e<u64>` public ref IDs and opaque
/// `snapshot_id` tokens while storing only the latest snapshot and O(1) counters.
#[derive(Debug)]
pub struct UiRefCache {
    session_token: String,
    last_snapshot_seq: u64,
    last_ref_num: u64,
    latest_timeline_seq: u64,
    snapshot: Option<CachedSnapshot>,
}

impl Default for UiRefCache {
    fn default() -> Self {
        Self::new()
    }
}

/// Resolved UI element together with snapshot ownership and verification fingerprints.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedUiRef {
    pub snapshot_id: String,
    pub element: UiElementRef,
    pub fingerprint: ElementFingerprint,
    pub identity_status: IdentityStatus,
    pub app_name: String,
    pub pid: u32,
    pub window: WindowSnapshotContext,
    pub max_depth: usize,
    pub max_nodes: usize,
}

#[derive(Debug, Clone)]
struct CachedElementEntry {
    element: UiElementRef,
    fingerprint: ElementFingerprint,
    identity_status: IdentityStatus,
}

#[derive(Debug)]
struct CachedSnapshot {
    snapshot_id: String,
    app_name: String,
    pid: u32,
    window: WindowSnapshotContext,
    max_depth: usize,
    max_nodes: usize,
    captured_at: Instant,
    refs: HashMap<String, CachedElementEntry>,
    valid_range: String,
    invalidated_reason: Option<String>,
}

impl UiRefCache {
    pub fn new() -> Self {
        Self {
            session_token: new_session_token(),
            last_snapshot_seq: 0,
            last_ref_num: 0,
            latest_timeline_seq: 0,
            snapshot: None,
        }
    }

    #[cfg(test)]
    pub fn with_starting_counters(last_snapshot_seq: u64, last_ref_num: u64) -> Self {
        Self {
            session_token: new_session_token(),
            last_snapshot_seq,
            last_ref_num,
            latest_timeline_seq: 0,
            snapshot: None,
        }
    }

    /// Publishes an extracted UI tree if `timeline_seq` is not older than the latest published
    /// snapshot or committed mutation, reassigning session-unique monotonic `@eN` refs and
    /// an opaque `snapshot_id`.
    pub fn publish_extracted_at(
        &mut self,
        timeline_seq: u64,
        extracted: ExtractedUiTree,
        window: WindowSnapshotContext,
        now: Instant,
    ) -> Result<UiTreeSnapshot, UiTreeError> {
        if timeline_seq < self.latest_timeline_seq {
            return Err(UiTreeError::SnapshotSuperseded);
        }

        let next_snap_seq = self
            .last_snapshot_seq
            .checked_add(1)
            .ok_or(UiTreeError::CounterOverflow { kind: "snapshot" })?;
        let elem_count = extracted.snapshot.elements.len() as u64;
        let new_last_ref = self
            .last_ref_num
            .checked_add(elem_count)
            .ok_or(UiTreeError::CounterOverflow { kind: "ref" })?;

        let snapshot_id = format!("snap-{}-{next_snap_seq}", self.session_token);
        let valid_range = if elem_count == 0 {
            "none".to_string()
        } else {
            let first_ref = self.last_ref_num + 1;
            if elem_count == 1 {
                format!("@e{first_ref}")
            } else {
                format!("@e{first_ref}..@e{new_last_ref}")
            }
        };

        let mut published = extracted.snapshot;
        published.snapshot_id = snapshot_id.clone();

        let mut refs = HashMap::with_capacity(published.elements.len());
        if elem_count > 0 {
            let first_ref = self.last_ref_num + 1;
            for (idx, (el, fp)) in published
                .elements
                .iter_mut()
                .zip(extracted.element_fingerprints.iter())
                .enumerate()
            {
                let assigned = first_ref + idx as u64;
                let public_ref = format!("@e{assigned}");
                el.ref_id = public_ref.clone();
                let identity_status = fp.classify_identity(
                    &extracted.all_fingerprints,
                    extracted.identity_scan_incomplete,
                );
                refs.insert(
                    public_ref,
                    CachedElementEntry {
                        element: el.clone(),
                        fingerprint: fp.clone(),
                        identity_status,
                    },
                );
            }
        }

        self.last_snapshot_seq = next_snap_seq;
        self.last_ref_num = new_last_ref;
        self.latest_timeline_seq = timeline_seq;
        self.snapshot = Some(CachedSnapshot {
            snapshot_id,
            app_name: published.app_name.clone(),
            pid: published.pid,
            window,
            max_depth: published.max_depth,
            max_nodes: published.max_nodes,
            captured_at: now,
            refs,
            valid_range,
            invalidated_reason: None,
        });

        Ok(published)
    }

    /// Advances the internal timeline watermark after a mutation so earlier in-flight reads
    /// cannot roll back the cache with pre-mutation UI state.
    pub fn advance_timeline_seq(&mut self, seq: u64) {
        if seq > self.latest_timeline_seq {
            self.latest_timeline_seq = seq;
        }
    }

    /// Marks the active snapshot invalid when `focus_app` explicitly switches foreground focus
    /// to a different application PID.
    pub fn invalidate_if_different_pid(&mut self, new_pid: u32, new_app_name: &str) {
        if let Some(cached) = &mut self.snapshot
            && cached.pid != new_pid
        {
            cached.invalidated_reason = Some(format!(
                "focus changed to '{}' (pid {new_pid}) via focus_app after this snapshot was captured for '{}' (pid {}).",
                new_app_name, cached.app_name, cached.pid
            ));
        }
    }

    /// Verifies that `expected_snapshot_id` is still the active, non-expired, non-invalidated snapshot.
    pub fn ensure_snapshot_current_at(
        &self,
        expected_snapshot_id: &str,
        now: Instant,
        ttl: Duration,
    ) -> Result<(), UiTreeError> {
        let Some(cached) = &self.snapshot else {
            return Err(UiTreeError::NoSnapshot);
        };
        if cached.snapshot_id != expected_snapshot_id {
            return Err(UiTreeError::SnapshotMismatch {
                provided_snapshot_id: expected_snapshot_id.to_string(),
                current_snapshot_id: cached.snapshot_id.clone(),
                app_name: cached.app_name.clone(),
            });
        }
        if let Some(reason) = &cached.invalidated_reason {
            return Err(UiTreeError::TargetChanged(reason.clone()));
        }
        let age = now.saturating_duration_since(cached.captured_at);
        if age > ttl {
            return Err(UiTreeError::SnapshotExpired {
                app_name: cached.app_name.clone(),
                age_secs: age.as_secs(),
            });
        }
        Ok(())
    }

    pub fn scoped_window_at(
        &self,
        snapshot_id: &str,
        title: &str,
        now: Instant,
    ) -> Result<(&str, u32, &WindowSnapshotContext), UiTreeError> {
        self.ensure_snapshot_current_at(snapshot_id, now, REF_CACHE_TTL)?;
        let cached = self.snapshot.as_ref().ok_or(UiTreeError::NoSnapshot)?;
        if cached.window.scoped_title.as_deref() != Some(title)
            || cached.window.window_id.is_none()
            || cached.window.window_bounds.is_none()
        {
            return Err(UiTreeError::TargetChanged(
                "Capture a fresh tree scoped to the exact window before using this snapshot for scroll.".into(),
            ));
        }
        Ok((&cached.app_name, cached.pid, &cached.window))
    }

    /// Replaces the cached snapshot (convenience wrapper used by unit tests).
    #[allow(dead_code)]
    pub fn store(&mut self, snapshot: &UiTreeSnapshot) -> Result<UiTreeSnapshot, UiTreeError> {
        self.store_at(snapshot, Instant::now())
    }

    #[allow(dead_code)]
    pub fn store_at(
        &mut self,
        snapshot: &UiTreeSnapshot,
        now: Instant,
    ) -> Result<UiTreeSnapshot, UiTreeError> {
        let fingerprints: Vec<ElementFingerprint> = snapshot
            .elements
            .iter()
            .enumerate()
            .map(|(idx, el)| ElementFingerprint {
                role: el.role.clone(),
                subrole: el.subrole.clone(),
                identifier: None,
                title: el.title.clone(),
                description: None,
                ancestor_context: Vec::new(),
                bounds: el.bounds,
                center: el.center,
                enabled: el.enabled,
                tree_path: vec![0, idx],
            })
            .collect();
        let extracted = ExtractedUiTree {
            snapshot: snapshot.clone(),
            element_fingerprints: fingerprints.clone(),
            all_fingerprints: fingerprints,
            overlays: Vec::new(),
            window_bounds: None,
            identity_scan_incomplete: false,
        };
        let window = WindowSnapshotContext {
            window_title: snapshot.window_title.clone(),
            ..WindowSnapshotContext::default()
        };
        let next_seq = self.latest_timeline_seq.saturating_add(1);
        self.publish_extracted_at(next_seq, extracted, window, now)
    }

    /// Resolves a reference ID (e.g. `"@e5"`) into its cached `UiElementRef`.
    #[allow(dead_code)]
    pub fn resolve(&self, raw_ref_id: &str) -> Result<UiElementRef, UiTreeError> {
        self.resolve_with_owner(raw_ref_id, None).map(|r| r.element)
    }

    /// Resolves a reference ID together with optional `snapshot_id` and owning metadata.
    #[allow(dead_code)]
    pub fn resolve_with_owner(
        &self,
        raw_ref_id: &str,
        snapshot_id: Option<&str>,
    ) -> Result<ResolvedUiRef, UiTreeError> {
        self.resolve_with_owner_at(raw_ref_id, snapshot_id, Instant::now(), REF_CACHE_TTL)
    }

    #[allow(dead_code)]
    pub fn resolve_at(
        &self,
        raw_ref_id: &str,
        now: Instant,
        ttl: Duration,
    ) -> Result<UiElementRef, UiTreeError> {
        self.resolve_with_owner_at(raw_ref_id, None, now, ttl)
            .map(|r| r.element)
    }

    pub fn resolve_with_owner_at(
        &self,
        raw_ref_id: &str,
        snapshot_id: Option<&str>,
        now: Instant,
        ttl: Duration,
    ) -> Result<ResolvedUiRef, UiTreeError> {
        if let Some(raw_sid) = snapshot_id
            && !is_valid_snapshot_id_format(raw_sid)
        {
            return Err(UiTreeError::InvalidSnapshotId(raw_sid.to_string()));
        }

        let trimmed = raw_ref_id.trim();
        let normalized = if trimmed.starts_with("@e")
            && trimmed[2..].bytes().all(|b| b.is_ascii_digit())
            && trimmed.len() > 2
        {
            trimmed.to_string()
        } else {
            return Err(UiTreeError::InvalidRefFormat(raw_ref_id.to_string()));
        };

        let Some(cached) = &self.snapshot else {
            return Err(UiTreeError::NoSnapshot);
        };

        if let Some(provided) = snapshot_id
            && provided != cached.snapshot_id
        {
            return Err(UiTreeError::SnapshotMismatch {
                provided_snapshot_id: provided.to_string(),
                current_snapshot_id: cached.snapshot_id.clone(),
                app_name: cached.app_name.clone(),
            });
        }

        if let Some(reason) = &cached.invalidated_reason {
            return Err(UiTreeError::TargetChanged(reason.clone()));
        }

        let age = now.saturating_duration_since(cached.captured_at);
        if age > ttl {
            return Err(UiTreeError::SnapshotExpired {
                app_name: cached.app_name.clone(),
                age_secs: age.as_secs(),
            });
        }

        let entry =
            cached
                .refs
                .get(&normalized)
                .cloned()
                .ok_or_else(|| UiTreeError::RefNotFound {
                    ref_id: normalized,
                    app_name: cached.app_name.clone(),
                    valid_range: cached.valid_range.clone(),
                })?;

        Ok(ResolvedUiRef {
            snapshot_id: cached.snapshot_id.clone(),
            element: entry.element,
            fingerprint: entry.fingerprint,
            identity_status: entry.identity_status,
            app_name: cached.app_name.clone(),
            pid: cached.pid,
            window: cached.window.clone(),
            max_depth: cached.max_depth,
            max_nodes: cached.max_nodes,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(role: &str, title: Option<&str>, bounds: Rect, children: Vec<RawUiNode>) -> RawUiNode {
        RawUiNode {
            role: role.to_string(),
            subrole: None,
            identifier: None,
            title: title.map(str::to_string),
            value: None,
            description: None,
            bounds,
            enabled: true,
            visible: true,
            modal: false,
            children,
        }
    }

    #[test]
    fn filters_layout_containers_invisible_and_zero_sized_nodes() {
        let mut hidden_btn = node(
            "AXButton",
            Some("Hidden"),
            Rect::new(10.0, 10.0, 50.0, 20.0),
            vec![],
        );
        hidden_btn.visible = false;

        let zero_btn = node(
            "AXButton",
            Some("Zero"),
            Rect::new(10.0, 10.0, 0.0, 20.0),
            vec![],
        );
        let real_btn = node(
            "AXButton",
            Some("Submit"),
            Rect::new(100.0, 200.0, 80.0, 30.0),
            vec![],
        );
        let field = node(
            "AXTextField",
            Some("Email"),
            Rect::new(100.0, 140.0, 200.0, 28.0),
            vec![],
        );

        let tree = vec![node(
            "AXWindow",
            Some("Login"),
            Rect::new(0.0, 0.0, 800.0, 600.0),
            vec![node(
                "AXGroup",
                None,
                Rect::new(0.0, 0.0, 800.0, 600.0),
                vec![hidden_btn, zero_btn, field, real_btn],
            )],
        )];

        let snapshot = prune_ui_tree(&tree, "DemoApp", 42, Some("Login".to_string()), 8, 150);
        assert_eq!(snapshot.total_elements, 2);
        assert!(!snapshot.truncated);
        assert_eq!(snapshot.elements[0].ref_id, "@e1");
        assert_eq!(snapshot.elements[0].role, "TextField");
        assert_eq!(snapshot.elements[0].center, Point::new(200.0, 154.0));
        assert_eq!(snapshot.elements[1].ref_id, "@e2");
        assert_eq!(snapshot.elements[1].role, "Button");
        assert_eq!(snapshot.elements[1].title.as_deref(), Some("Submit"));
        assert_eq!(snapshot.elements[1].center, Point::new(140.0, 215.0));
    }

    #[test]
    fn enforces_max_depth_and_max_nodes_truncation() {
        let deep_button = node(
            "AXButton",
            Some("TooDeep"),
            Rect::new(10.0, 10.0, 40.0, 20.0),
            vec![],
        );
        let shallow_button = node(
            "AXButton",
            Some("Reachable"),
            Rect::new(20.0, 20.0, 40.0, 20.0),
            vec![],
        );
        let tree = vec![node(
            "AXWindow",
            None,
            Rect::new(0.0, 0.0, 500.0, 500.0),
            vec![
                shallow_button,
                node(
                    "AXGroup",
                    None,
                    Rect::new(0.0, 0.0, 500.0, 500.0),
                    vec![node(
                        "AXGroup",
                        None,
                        Rect::new(0.0, 0.0, 500.0, 500.0),
                        vec![deep_button],
                    )],
                ),
            ],
        )];

        let depth_limited = prune_ui_tree(&tree, "App", 1, None, 2, 150);
        assert_eq!(depth_limited.total_elements, 1);
        assert!(depth_limited.truncated);
        assert_eq!(
            depth_limited.elements[0].title.as_deref(),
            Some("Reachable")
        );

        let many_buttons: Vec<RawUiNode> = (0..5)
            .map(|i| {
                node(
                    "AXButton",
                    Some(&format!("Btn {i}")),
                    Rect::new(f64::from(i) * 50.0, 10.0, 40.0, 20.0),
                    vec![],
                )
            })
            .collect();
        let node_limited = prune_ui_tree(&many_buttons, "App", 1, None, 8, 3);
        assert_eq!(node_limited.total_elements, 3);
        assert!(node_limited.truncated);
        assert_eq!(node_limited.elements[2].ref_id, "@e3");
    }

    #[test]
    fn resolves_refs_and_handles_missing_invalid_and_expired_cache() {
        let mut cache = UiRefCache::new();
        assert_eq!(cache.resolve("@e1"), Err(UiTreeError::NoSnapshot));

        let buttons = vec![
            node(
                "AXButton",
                Some("OK"),
                Rect::new(10.0, 10.0, 60.0, 30.0),
                vec![],
            ),
            node(
                "AXLink",
                Some("Help"),
                Rect::new(100.0, 10.0, 60.0, 30.0),
                vec![],
            ),
        ];
        let snapshot = prune_ui_tree(&buttons, "Finder", 100, None, 8, 150);
        let t0 = Instant::now();
        let published = cache.store_at(&snapshot, t0).unwrap();
        assert!(!published.snapshot_id.is_empty());

        let found = cache
            .resolve_at("@e2", t0 + Duration::from_secs(5), REF_CACHE_TTL)
            .unwrap();
        assert_eq!(found.role, "Link");
        assert_eq!(found.center, Point::new(130.0, 25.0));

        assert!(matches!(
            cache.resolve_at("@e9", t0 + Duration::from_secs(5), REF_CACHE_TTL),
            Err(UiTreeError::RefNotFound { .. })
        ));
        assert!(matches!(
            cache.resolve_at("e1", t0 + Duration::from_secs(5), REF_CACHE_TTL),
            Err(UiTreeError::InvalidRefFormat(_))
        ));
        assert!(matches!(
            cache.resolve_at("@e1", t0 + Duration::from_secs(400), REF_CACHE_TTL),
            Err(UiTreeError::SnapshotExpired { .. })
        ));
    }

    #[test]
    fn monotonic_refs_accurate_valid_range_and_counter_overflow() {
        let mut cache = UiRefCache::new();
        let t0 = Instant::now();
        let snap1 = prune_ui_tree(
            &[
                node(
                    "AXButton",
                    Some("Save"),
                    Rect::new(10.0, 10.0, 60.0, 30.0),
                    vec![],
                ),
                node(
                    "AXButton",
                    Some("Cancel"),
                    Rect::new(80.0, 10.0, 60.0, 30.0),
                    vec![],
                ),
            ],
            "Editor",
            10,
            None,
            8,
            150,
        );
        let pub1 = cache.store_at(&snap1, t0).unwrap();
        assert_eq!(pub1.elements[0].ref_id, "@e1");
        assert_eq!(pub1.elements[1].ref_id, "@e2");

        let snap2 = prune_ui_tree(
            &[
                node(
                    "AXButton",
                    Some("Delete"),
                    Rect::new(10.0, 10.0, 60.0, 30.0),
                    vec![],
                ),
                node(
                    "AXButton",
                    Some("Save"),
                    Rect::new(80.0, 10.0, 60.0, 30.0),
                    vec![],
                ),
            ],
            "Editor",
            10,
            None,
            8,
            150,
        );
        let pub2 = cache.store_at(&snap2, t0 + Duration::from_secs(1)).unwrap();
        assert_ne!(pub1.snapshot_id, pub2.snapshot_id);
        assert_eq!(pub2.elements[0].ref_id, "@e3");
        assert_eq!(pub2.elements[1].ref_id, "@e4");

        // Old ref from snapshot 1 must fail and report the actual @e3..@e4 range.
        let err = cache
            .resolve_with_owner_at("@e1", None, t0 + Duration::from_secs(2), REF_CACHE_TTL)
            .unwrap_err();
        assert_eq!(
            err,
            UiTreeError::RefNotFound {
                ref_id: "@e1".to_string(),
                app_name: "Editor".to_string(),
                valid_range: "@e3..@e4".to_string(),
            }
        );

        // Empty tree invalidates previous refs and reports valid_range "none".
        let empty = prune_ui_tree(&[], "Editor", 10, None, 8, 150);
        let pub3 = cache.store_at(&empty, t0 + Duration::from_secs(3)).unwrap();
        assert_eq!(pub3.total_elements, 0);
        let err_empty = cache
            .resolve_with_owner_at("@e3", None, t0 + Duration::from_secs(4), REF_CACHE_TTL)
            .unwrap_err();
        assert_eq!(
            err_empty,
            UiTreeError::RefNotFound {
                ref_id: "@e3".to_string(),
                app_name: "Editor".to_string(),
                valid_range: "none".to_string(),
            }
        );

        // Counter overflow must fail explicitly without wrapping around.
        let mut near_max_refs = UiRefCache::with_starting_counters(0, u64::MAX - 1);
        let two_btn_snap = prune_ui_tree(
            &[
                node(
                    "AXButton",
                    Some("A"),
                    Rect::new(10.0, 10.0, 40.0, 20.0),
                    vec![],
                ),
                node(
                    "AXButton",
                    Some("B"),
                    Rect::new(60.0, 10.0, 40.0, 20.0),
                    vec![],
                ),
            ],
            "App",
            1,
            None,
            8,
            150,
        );
        assert_eq!(
            near_max_refs.store_at(&two_btn_snap, t0),
            Err(UiTreeError::CounterOverflow { kind: "ref" })
        );

        // Single element fits at u64::MAX, next element overflows without wrap-around.
        let one_btn_snap = prune_ui_tree(
            &[node(
                "AXButton",
                Some("A"),
                Rect::new(10.0, 10.0, 40.0, 20.0),
                vec![],
            )],
            "App",
            1,
            None,
            8,
            150,
        );
        let last_ok = near_max_refs.store_at(&one_btn_snap, t0).unwrap();
        assert_eq!(last_ok.elements[0].ref_id, format!("@e{}", u64::MAX));
        assert_eq!(
            near_max_refs.store_at(&one_btn_snap, t0),
            Err(UiTreeError::CounterOverflow { kind: "ref" })
        );

        let mut max_snap_seq = UiRefCache::with_starting_counters(u64::MAX, 0);
        assert_eq!(
            max_snap_seq.store_at(&one_btn_snap, t0),
            Err(UiTreeError::CounterOverflow { kind: "snapshot" })
        );
    }

    #[test]
    fn extracts_swiftui_outline_sidebar_rows_with_descendant_static_text() {
        let mut static_label = node(
            "AXStaticText",
            None,
            Rect::new(30.0, 120.0, 140.0, 20.0),
            vec![],
        );
        static_label.value = Some("隐私与安全性".to_string());

        let cell = node(
            "AXCell",
            None,
            Rect::new(20.0, 115.0, 180.0, 30.0),
            vec![static_label],
        );
        let mut outline_row = node(
            "AXRow",
            None,
            Rect::new(20.0, 115.0, 180.0, 30.0),
            vec![cell],
        );
        outline_row.subrole = Some("AXOutlineRow".to_string());

        let tree = vec![node(
            "AXOutline",
            None,
            Rect::new(10.0, 50.0, 200.0, 500.0),
            vec![outline_row],
        )];

        let snapshot = prune_ui_tree(&tree, "系统设置", 10, Some("通用".to_string()), 8, 150);
        assert_eq!(snapshot.total_elements, 1);
        assert_eq!(snapshot.elements[0].ref_id, "@e1");
        assert_eq!(snapshot.elements[0].role, "SidebarItem");
        assert_eq!(snapshot.elements[0].title.as_deref(), Some("隐私与安全性"));
        assert_eq!(snapshot.elements[0].center, Point::new(110.0, 130.0));
    }

    #[test]
    fn populates_semantic_titles_and_subroles_for_window_control_buttons() {
        let mut close_btn = node("AXButton", None, Rect::new(12.0, 12.0, 14.0, 14.0), vec![]);
        close_btn.subrole = Some("AXCloseButton".to_string());

        let mut min_btn = node("AXButton", None, Rect::new(32.0, 12.0, 14.0, 14.0), vec![]);
        min_btn.subrole = Some("AXMinimizeButton".to_string());

        let mut full_btn = node("AXButton", None, Rect::new(52.0, 12.0, 14.0, 14.0), vec![]);
        full_btn.subrole = Some("AXFullScreenButton".to_string());

        let snapshot = prune_ui_tree(&[close_btn, min_btn, full_btn], "计算器", 1, None, 4, 50);
        assert_eq!(snapshot.total_elements, 3);
        assert_eq!(snapshot.elements[0].subrole.as_deref(), Some("CloseButton"));
        assert_eq!(snapshot.elements[0].title.as_deref(), Some("Close Window"));
        assert_eq!(
            snapshot.elements[1].subrole.as_deref(),
            Some("MinimizeButton")
        );
        assert_eq!(
            snapshot.elements[1].title.as_deref(),
            Some("Minimize Window")
        );
        assert_eq!(
            snapshot.elements[2].subrole.as_deref(),
            Some("FullScreenButton")
        );
        assert_eq!(snapshot.elements[2].title.as_deref(), Some("Full Screen"));
    }
}
