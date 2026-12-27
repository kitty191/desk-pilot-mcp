use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::coords::{Point, Rect};

/// Default maximum recursion depth when walking the Accessibility tree.
pub const DEFAULT_MAX_DEPTH: usize = 8;

/// Default maximum number of interactive nodes returned in a single snapshot.
pub const DEFAULT_MAX_NODES: usize = 150;

/// Maximum length in characters retained for a node's title or value to protect LLM context.
const MAX_TEXT_CHARS: usize = 200;

/// Soft TTL after which cached refs are considered expired (5 minutes).
pub const REF_CACHE_TTL: Duration = Duration::from_secs(300);

/// Raw UI node collected from a platform accessibility backend before pruning.
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub struct RawUiNode {
    pub role: String,
    pub subrole: Option<String>,
    pub title: Option<String>,
    pub value: Option<String>,
    pub description: Option<String>,
    pub bounds: Rect,
    pub enabled: bool,
    pub visible: bool,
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

#[derive(Debug, Error, PartialEq)]
pub enum UiTreeError {
    #[error("No UI tree has been captured yet. Call `get_ui_tree` before using `click_ref`.")]
    NoSnapshot,

    #[error("UI ref '{0}' is invalid. Expected a reference ID like '@e1' from `get_ui_tree`.")]
    InvalidRefFormat(String),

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
}

/// Maps semantic accessibility subroles (such as macOS window control traffic-light buttons)
/// to `(normalized_subrole, fallback_title)` so unlabeled standard buttons remain self-descriptive.
fn semantic_subrole_metadata(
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

/// Detects interactive sidebar/list rows (e.g. macOS System Settings `AXOutline` → `AXRow`
/// with subrole `AXOutlineRow`) that carry a visible text label.
fn classify_interactive_row(node: &RawUiNode) -> Option<(&'static str, String)> {
    let is_outline_row = node.subrole.as_deref() == Some("AXOutlineRow");
    let is_row = matches!(node.role.as_str(), "AXRow" | "Row");
    if !is_outline_row && !is_row {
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

/// Prunes raw UI nodes into a compact list of interactive controls with `@e1..@eN` refs.
#[allow(dead_code)]
pub fn prune_ui_tree(
    roots: &[RawUiNode],
    app_name: impl Into<String>,
    pid: u32,
    window_title: Option<String>,
    max_depth: usize,
    max_nodes: usize,
) -> UiTreeSnapshot {
    let mut elements = Vec::with_capacity(max_nodes.min(128));
    let mut truncated = false;

    for root in roots {
        walk_node(root, 0, max_depth, max_nodes, &mut elements, &mut truncated);
        if truncated {
            break;
        }
    }

    UiTreeSnapshot {
        app_name: app_name.into(),
        pid,
        window_title: sanitize_text(window_title.as_deref()),
        max_depth,
        max_nodes,
        total_elements: elements.len(),
        truncated,
        elements,
    }
}

fn walk_node(
    node: &RawUiNode,
    depth: usize,
    max_depth: usize,
    max_nodes: usize,
    elements: &mut Vec<UiElementRef>,
    truncated: &mut bool,
) {
    if depth > max_depth || !node.visible {
        return;
    }

    if let Some(role) = normalize_interactive_role(&node.role, node.subrole.as_deref())
        && !node.bounds.is_empty()
    {
        if elements.len() >= max_nodes {
            *truncated = true;
            return;
        }
        let (norm_subrole, fallback_title) = semantic_subrole_metadata(node.subrole.as_deref());
        let title = sanitize_text(node.title.as_deref())
            .or_else(|| sanitize_text(node.description.as_deref()))
            .or_else(|| fallback_title.map(str::to_string));
        let value = sanitize_text(node.value.as_deref());
        let ref_id = format!("@e{}", elements.len() + 1);
        elements.push(UiElementRef {
            ref_id,
            role: role.to_string(),
            subrole: norm_subrole.map(str::to_string),
            title,
            value,
            center: node.bounds.center(),
            bounds: node.bounds,
            enabled: node.enabled,
        });
    } else if !node.bounds.is_empty()
        && let Some((row_role, row_label)) = classify_interactive_row(node)
    {
        if elements.len() >= max_nodes {
            *truncated = true;
            return;
        }
        let ref_id = format!("@e{}", elements.len() + 1);
        elements.push(UiElementRef {
            ref_id,
            role: row_role.to_string(),
            subrole: None,
            title: Some(row_label),
            value: None,
            center: node.bounds.center(),
            bounds: node.bounds,
            enabled: node.enabled,
        });
    }

    if depth < max_depth {
        for child in &node.children {
            walk_node(child, depth + 1, max_depth, max_nodes, elements, truncated);
            if *truncated {
                return;
            }
        }
    }
}

/// Short-lived in-memory cache of the most recent `get_ui_tree` snapshot for `click_ref`.
#[derive(Debug, Default)]
pub struct UiRefCache {
    snapshot: Option<CachedSnapshot>,
}

/// Resolved UI element together with the owning application snapshot metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedUiRef {
    pub element: UiElementRef,
    pub app_name: String,
    pub pid: u32,
}

#[derive(Debug)]
struct CachedSnapshot {
    app_name: String,
    pid: u32,
    captured_at: Instant,
    refs: HashMap<String, UiElementRef>,
    count: usize,
}

impl UiRefCache {
    pub fn new() -> Self {
        Self { snapshot: None }
    }

    /// Replaces the cached snapshot with the latest `get_ui_tree` result.
    pub fn store(&mut self, snapshot: &UiTreeSnapshot) {
        self.store_at(snapshot, Instant::now());
    }

    pub fn store_at(&mut self, snapshot: &UiTreeSnapshot, now: Instant) {
        let mut refs = HashMap::with_capacity(snapshot.elements.len());
        for el in &snapshot.elements {
            refs.insert(el.ref_id.clone(), el.clone());
        }
        self.snapshot = Some(CachedSnapshot {
            app_name: snapshot.app_name.clone(),
            pid: snapshot.pid,
            captured_at: now,
            count: snapshot.elements.len(),
            refs,
        });
    }

    /// Resolves a reference ID (e.g. `"@e5"`) into its cached `UiElementRef`.
    #[allow(dead_code)]
    pub fn resolve(&self, raw_ref_id: &str) -> Result<UiElementRef, UiTreeError> {
        self.resolve_with_owner(raw_ref_id).map(|r| r.element)
    }

    /// Resolves a reference ID together with its owning application name and PID.
    pub fn resolve_with_owner(&self, raw_ref_id: &str) -> Result<ResolvedUiRef, UiTreeError> {
        self.resolve_with_owner_at(raw_ref_id, Instant::now(), REF_CACHE_TTL)
    }

    #[allow(dead_code)]
    pub fn resolve_at(
        &self,
        raw_ref_id: &str,
        now: Instant,
        ttl: Duration,
    ) -> Result<UiElementRef, UiTreeError> {
        self.resolve_with_owner_at(raw_ref_id, now, ttl)
            .map(|r| r.element)
    }

    pub fn resolve_with_owner_at(
        &self,
        raw_ref_id: &str,
        now: Instant,
        ttl: Duration,
    ) -> Result<ResolvedUiRef, UiTreeError> {
        let trimmed = raw_ref_id.trim();
        let normalized = if trimmed.starts_with("@e")
            && trimmed[2..].chars().all(|c| c.is_ascii_digit())
            && trimmed.len() > 2
        {
            trimmed.to_string()
        } else {
            return Err(UiTreeError::InvalidRefFormat(raw_ref_id.to_string()));
        };

        let Some(cached) = &self.snapshot else {
            return Err(UiTreeError::NoSnapshot);
        };

        let age = now.saturating_duration_since(cached.captured_at);
        if age > ttl {
            return Err(UiTreeError::SnapshotExpired {
                app_name: cached.app_name.clone(),
                age_secs: age.as_secs(),
            });
        }

        let element = cached.refs.get(&normalized).cloned().ok_or_else(|| {
            let valid_range = if cached.count == 0 {
                "none".to_string()
            } else {
                format!("@e1..@e{}", cached.count)
            };
            UiTreeError::RefNotFound {
                ref_id: normalized,
                app_name: cached.app_name.clone(),
                valid_range,
            }
        })?;

        Ok(ResolvedUiRef {
            element,
            app_name: cached.app_name.clone(),
            pid: cached.pid,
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
            title: title.map(str::to_string),
            value: None,
            description: None,
            bounds,
            enabled: true,
            visible: true,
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
        // Build depth-4 nested chain: depth 0 -> 1 -> 2 -> 3 (Button).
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

        // With max_depth = 2, depth-3 button is pruned out.
        let depth_limited = prune_ui_tree(&tree, "App", 1, None, 2, 150);
        assert_eq!(depth_limited.total_elements, 1);
        assert_eq!(
            depth_limited.elements[0].title.as_deref(),
            Some("Reachable")
        );

        // Build 5 buttons and limit to max_nodes = 3.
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
        cache.store_at(&snapshot, t0);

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
