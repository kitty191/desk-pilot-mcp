use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::Value;
use tokio::sync::oneshot;

use super::{
    ClickButtonParam, ClickRefParams, DeskPilotServer, FocusAppParams, GetUiTreeParams,
    MouseActionKind, MouseActionParams,
};
use crate::config::ServerConfig;
use crate::coords::{DisplayInfo, Point, Rect};
use crate::platform::{
    AppIdentity, MockBackend, MockFocusPidBehavior, MockPlatformError, MouseButton,
    PlatformBackend, PointHitInfo, RecordedAction, WindowInfo,
};
use crate::ui_tree::{RawUiNode, UiRefCache};

impl DeskPilotServer {
    fn new_with_clock(
        config: ServerConfig,
        backend: Arc<dyn PlatformBackend>,
        clock: Arc<dyn Fn() -> Instant + Send + Sync>,
    ) -> Self {
        Self::with_parts(config, backend, UiRefCache::new(), clock)
    }

    fn new_with_cache(
        config: ServerConfig,
        backend: Arc<dyn PlatformBackend>,
        cache: UiRefCache,
    ) -> Self {
        Self::with_parts(config, backend, cache, Arc::new(Instant::now))
    }
}

fn raw_node(role: &str, title: Option<&str>, bounds: Rect, children: Vec<RawUiNode>) -> RawUiNode {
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

fn button(title: &str, bounds: Rect) -> RawUiNode {
    raw_node("AXButton", Some(title), bounds, vec![])
}

fn identified_button(title: &str, id: &str, bounds: Rect) -> RawUiNode {
    let mut b = button(title, bounds);
    b.identifier = Some(id.to_string());
    b
}

fn window_node(title: &str, bounds: Rect, children: Vec<RawUiNode>) -> RawUiNode {
    raw_node("AXWindow", Some(title), bounds, children)
}

fn parse_result_json(res: &CallToolResult) -> Value {
    let text = res
        .content
        .iter()
        .rev()
        .find_map(|b| match b {
            ContentBlock::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .expect("tool result must include JSON text block");
    let parsed: Value = serde_json::from_str(text).expect("valid JSON text block");
    assert_eq!(
        res.structured_content.as_ref(),
        Some(&parsed),
        "structuredContent must equal the last JSON text block"
    );
    parsed
}

fn assert_error_code(res: &CallToolResult, expected_code: &str) -> Value {
    assert_eq!(
        res.is_error,
        Some(true),
        "expected tool error '{expected_code}', got: {res:?}"
    );
    let payload = parse_result_json(res);
    assert_eq!(
        payload["code"].as_str(),
        Some(expected_code),
        "unexpected error payload: {payload}"
    );
    assert!(
        payload["message"].as_str().is_some_and(|s| !s.is_empty()),
        "error message must be non-empty: {payload}"
    );
    assert!(
        payload["next_step"].as_str().is_some_and(|s| !s.is_empty()),
        "error next_step must be non-empty: {payload}"
    );
    payload
}

async fn read_tree(
    server: &DeskPilotServer,
    app_name: Option<&str>,
    max_depth: Option<usize>,
    max_nodes: Option<usize>,
) -> Value {
    let res = server
        .get_ui_tree(Parameters(GetUiTreeParams {
            roles: Vec::new(),
            window_title: None,
            app_name: app_name.map(str::to_string),
            max_depth,
            max_nodes,
        }))
        .await
        .unwrap();
    assert_eq!(res.is_error, Some(false), "get_ui_tree failed: {res:?}");
    parse_result_json(&res)
}

async fn click(
    server: &DeskPilotServer,
    ref_id: &str,
    snapshot_id: Option<&str>,
    button: ClickButtonParam,
    clicks: Option<u32>,
) -> CallToolResult {
    server
        .click_ref(Parameters(ClickRefParams {
            ref_id: ref_id.to_string(),
            snapshot_id: snapshot_id.map(str::to_string),
            button,
            clicks,
        }))
        .await
        .unwrap()
}

fn fast_live_config() -> ServerConfig {
    ServerConfig {
        action_cooldown: Duration::ZERO,
        ..ServerConfig::default()
    }
}

// ---------------------------------------------------------------------------
// T01: Missing snapshot, invalid format, unknown ref, simulated clock > TTL
// ---------------------------------------------------------------------------
#[tokio::test]
async fn t01_missing_invalid_unknown_and_expired_refs_keep_p1_codes_with_zero_clicks() {
    let mock = Arc::new(MockBackend::new());
    let now = Arc::new(Mutex::new(Instant::now()));
    let clock_now = Arc::clone(&now);
    let server = DeskPilotServer::new_with_clock(
        fast_live_config(),
        mock.clone(),
        Arc::new(move || *clock_now.lock().unwrap()),
    );

    // 1. Click before any get_ui_tree -> no_snapshot
    let no_snap = click(&server, "@e1", None, ClickButtonParam::Left, Some(1)).await;
    assert_error_code(&no_snap, "no_snapshot");

    // 2. Invalid ref format -> invalid_ref
    for bad in ["e1", "@x1", "@e", "@e-1", ""] {
        let res = click(&server, bad, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&res, "invalid_ref");
    }

    // Read tree so a valid snapshot exists.
    let tree = read_tree(&server, None, None, None).await;
    let valid_ref = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

    // 3. Nonexistent ref in current tree -> ref_not_found
    let missing = click(&server, "@e999", None, ClickButtonParam::Left, Some(1)).await;
    let missing_json = assert_error_code(&missing, "ref_not_found");
    assert!(
        missing_json["message"]
            .as_str()
            .unwrap()
            .contains("@e1..@e2")
    );

    // 4. Advance simulated clock beyond 300s TTL -> snapshot_expired
    *now.lock().unwrap() += Duration::from_secs(301);
    let expired = click(&server, &valid_ref, None, ClickButtonParam::Left, Some(1)).await;
    assert_error_code(&expired, "snapshot_expired");

    assert!(
        mock.recorded_actions().is_empty(),
        "no clicks or focus actions may occur on T01 error paths"
    );
}

// ---------------------------------------------------------------------------
// T02: Two consecutive reads (reordered controls OR switched app), old ref only
// ---------------------------------------------------------------------------
#[tokio::test]
async fn t02_two_snapshots_reordered_or_switched_app_reject_old_ref_without_snapshot_id() {
    let mock = Arc::new(MockBackend::new());
    let win_bounds = Rect::new(100.0, 100.0, 800.0, 600.0);
    *mock.raw_ui_nodes.lock().unwrap() = vec![window_node(
        "Main Window",
        win_bounds,
        vec![
            button("Save", Rect::new(200.0, 300.0, 100.0, 40.0)),
            button("Delete", Rect::new(340.0, 300.0, 100.0, 40.0)),
        ],
    )];

    let server = DeskPilotServer::new(fast_live_config(), mock.clone());

    // Snapshot 1: Save is first (@e1), Delete is second (@e2).
    let tree1 = read_tree(&server, None, None, None).await;
    let old_save_ref = tree1["elements"][0]["ref_id"].as_str().unwrap().to_string();
    assert_eq!(tree1["elements"][0]["title"], "Save");

    // Reorder: Delete moves to first slot, Save moves to second.
    *mock.raw_ui_nodes.lock().unwrap() = vec![window_node(
        "Main Window",
        win_bounds,
        vec![
            button("Delete", Rect::new(200.0, 300.0, 100.0, 40.0)),
            button("Save", Rect::new(340.0, 300.0, 100.0, 40.0)),
        ],
    )];
    let tree2 = read_tree(&server, None, None, None).await;
    let new_delete_ref = tree2["elements"][0]["ref_id"].as_str().unwrap().to_string();
    let new_save_ref = tree2["elements"][1]["ref_id"].as_str().unwrap().to_string();
    assert_ne!(old_save_ref, new_delete_ref);

    // Old request carrying ONLY ref_id must fail and must NOT focus or click Delete.
    let stale_res = click(
        &server,
        &old_save_ref,
        None,
        ClickButtonParam::Left,
        Some(1),
    )
    .await;
    let stale_err = assert_error_code(&stale_res, "ref_not_found");
    assert!(
        stale_err["message"]
            .as_str()
            .unwrap()
            .contains(&format!("{new_delete_ref}..{new_save_ref}"))
    );
    assert!(mock.recorded_actions().is_empty());

    // Clicking with the latest Save ref succeeds at Save's updated center (390, 320).
    let ok_save = click(
        &server,
        &new_save_ref,
        None,
        ClickButtonParam::Left,
        Some(1),
    )
    .await;
    assert_eq!(ok_save.is_error, Some(false));
    assert_eq!(
        mock.recorded_actions(),
        vec![RecordedAction::MouseClick {
            x: 390.0,
            y: 320.0,
            button: MouseButton::Left,
            clicks: 1,
        }]
    );

    // Part B: Switch to a second application and read a third tree; old ref from App 1 must fail.
    mock.actions.lock().unwrap().clear();
    let other_app = AppIdentity {
        name: "OtherApp".to_string(),
        pid: 5353,
        bundle_name: Some("OtherApp".to_string()),
        bundle_id: Some("com.example.other".to_string()),
    };
    mock.known_apps.lock().unwrap().push(other_app.clone());
    *mock.frontmost_app.lock().unwrap() = Some(other_app);
    *mock.windows.lock().unwrap() = vec![WindowInfo {
        window_id: 202,
        app_name: "OtherApp".to_string(),
        pid: 5353,
        title: "Other Window".to_string(),
        bounds: Rect::new(120.0, 120.0, 700.0, 500.0),
        is_minimized: false,
        is_frontmost: true,
        is_stage_manager_thumbnail: false,
    }];
    *mock.raw_ui_nodes.lock().unwrap() = vec![window_node(
        "Other Window",
        Rect::new(120.0, 120.0, 700.0, 500.0),
        vec![button("Confirm", Rect::new(260.0, 260.0, 120.0, 40.0))],
    )];

    let tree3 = read_tree(&server, None, None, None).await;
    let confirm_ref = tree3["elements"][0]["ref_id"].as_str().unwrap().to_string();

    let old_app_ref_res = click(
        &server,
        &new_save_ref,
        None,
        ClickButtonParam::Left,
        Some(1),
    )
    .await;
    assert_error_code(&old_app_ref_res, "ref_not_found");
    assert!(
        mock.recorded_actions().is_empty(),
        "stale ref from previous app must not focus or click"
    );

    let confirm_res = click(&server, &confirm_ref, None, ClickButtonParam::Left, Some(1)).await;
    assert_eq!(confirm_res.is_error, Some(false));
    assert_eq!(
        mock.recorded_actions(),
        vec![RecordedAction::MouseClick {
            x: 320.0,
            y: 280.0,
            button: MouseButton::Left,
            clicks: 1,
        }]
    );
}

// ---------------------------------------------------------------------------
// T03: New ref + old snapshot_id, matching pair, omitted snapshot_id, bad format
// ---------------------------------------------------------------------------
#[tokio::test]
async fn t03_snapshot_id_mismatch_match_omission_and_invalid_format() {
    let mock = Arc::new(MockBackend::new());
    let server = DeskPilotServer::new(fast_live_config(), mock.clone());

    let tree1 = read_tree(&server, None, None, None).await;
    let s1 = tree1["snapshot_id"].as_str().unwrap().to_string();

    let tree2 = read_tree(&server, None, None, None).await;
    let s2 = tree2["snapshot_id"].as_str().unwrap().to_string();
    let r2 = tree2["elements"][0]["ref_id"].as_str().unwrap().to_string();
    assert_ne!(s1, s2);

    // 1. New ref + old snapshot_id -> snapshot_mismatch, zero clicks.
    let mismatch = click(&server, &r2, Some(&s1), ClickButtonParam::Left, Some(1)).await;
    assert_error_code(&mismatch, "snapshot_mismatch");
    assert!(mock.recorded_actions().is_empty());

    // 2. Malformed snapshot_id formats -> invalid_arguments with clear hint, zero clicks.
    let overlong = "a".repeat(200);
    for bad_sid in ["", "   ", "snap 1", "@e1", "snap/bad", overlong.as_str()] {
        let bad_res = click(&server, &r2, Some(bad_sid), ClickButtonParam::Left, Some(1)).await;
        let payload = assert_error_code(&bad_res, "invalid_arguments");
        assert!(payload["message"].as_str().unwrap().contains("snapshot_id"));
    }
    assert!(mock.recorded_actions().is_empty());

    // 3. Matching (r2, s2) -> clicks once.
    let paired = click(&server, &r2, Some(&s2), ClickButtonParam::Left, Some(1)).await;
    assert_eq!(paired.is_error, Some(false));
    let paired_json = parse_result_json(&paired);
    assert_eq!(paired_json["snapshot_id"], s2);
    assert_eq!(mock.recorded_actions().len(), 1);

    // 4. Omitting optional snapshot_id -> still works cleanly for legacy clients.
    let omitted = click(&server, &r2, None, ClickButtonParam::Left, Some(1)).await;
    assert_eq!(omitted.is_error, Some(false));
    assert_eq!(mock.recorded_actions().len(), 2);
}

// ---------------------------------------------------------------------------
// T04: Same PID window switch, same-title window, duplicate controls, reordering,
//      and adjacent same-name positive cases with explicit identity
// ---------------------------------------------------------------------------
#[tokio::test]
async fn t04_same_pid_window_switch_same_title_window_duplicate_controls_and_positive_cases() {
    // --- Subcase 4.1: Same PID switches to another window (different title) ---
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

        *mock.windows.lock().unwrap() = vec![
            WindowInfo {
                window_id: 102,
                app_name: "DemoApp".to_string(),
                pid: 4242,
                title: "Settings".to_string(),
                bounds: Rect::new(100.0, 100.0, 800.0, 600.0),
                is_minimized: false,
                is_frontmost: true,
                is_stage_manager_thumbnail: false,
            },
            WindowInfo {
                window_id: 101,
                app_name: "DemoApp".to_string(),
                pid: 4242,
                title: "Main Window".to_string(),
                bounds: Rect::new(100.0, 100.0, 800.0, 600.0),
                is_minimized: false,
                is_frontmost: false,
                is_stage_manager_thumbnail: false,
            },
        ];
        let res = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&res, "target_changed");
        assert!(mock.recorded_actions().is_empty());
    }

    // --- Subcase 4.2: Same PID switches to SAME-TITLE, SAME-BOUNDS window ---
    {
        let mock = Arc::new(MockBackend::new());
        *mock.windows.lock().unwrap() = vec![
            WindowInfo {
                window_id: 101,
                app_name: "DemoApp".to_string(),
                pid: 4242,
                title: "Main Window".to_string(),
                bounds: Rect::new(100.0, 100.0, 800.0, 600.0),
                is_minimized: false,
                is_frontmost: true,
                is_stage_manager_thumbnail: false,
            },
            WindowInfo {
                window_id: 102,
                app_name: "DemoApp".to_string(),
                pid: 4242,
                title: "Main Window".to_string(),
                bounds: Rect::new(100.0, 100.0, 800.0, 600.0),
                is_minimized: false,
                is_frontmost: false,
                is_stage_manager_thumbnail: false,
            },
        ];
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

        // Switch frontmost window from 101 to 102 (identical title, bounds, and buttons!).
        *mock.windows.lock().unwrap() = vec![
            WindowInfo {
                window_id: 102,
                app_name: "DemoApp".to_string(),
                pid: 4242,
                title: "Main Window".to_string(),
                bounds: Rect::new(100.0, 100.0, 800.0, 600.0),
                is_minimized: false,
                is_frontmost: true,
                is_stage_manager_thumbnail: false,
            },
            WindowInfo {
                window_id: 101,
                app_name: "DemoApp".to_string(),
                pid: 4242,
                title: "Main Window".to_string(),
                bounds: Rect::new(100.0, 100.0, 800.0, 600.0),
                is_minimized: false,
                is_frontmost: false,
                is_stage_manager_thumbnail: false,
            },
        ];

        let res = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&res, "target_changed");
        assert!(mock.recorded_actions().is_empty());
    }

    // --- Subcase 4.3: Indistinguishable duplicate same-name controls -> zero click ---
    {
        let mock = Arc::new(MockBackend::new());
        *mock.raw_ui_nodes.lock().unwrap() = vec![window_node(
            "Main Window",
            Rect::new(100.0, 100.0, 800.0, 600.0),
            vec![
                button("Delete", Rect::new(200.0, 200.0, 80.0, 30.0)),
                button("Delete", Rect::new(200.0, 236.0, 80.0, 30.0)),
            ],
        )];
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let first_del = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

        let res = click(&server, &first_del, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&res, "target_changed");
        assert!(mock.recorded_actions().is_empty());
    }

    // --- Subcase 4.4: List reordering without re-reading tree -> zero click ---
    {
        let mock = Arc::new(MockBackend::new());
        let win_bounds = Rect::new(100.0, 100.0, 800.0, 600.0);
        *mock.raw_ui_nodes.lock().unwrap() = vec![window_node(
            "Main Window",
            win_bounds,
            vec![
                identified_button("Delete", "del-row-1", Rect::new(200.0, 200.0, 80.0, 30.0)),
                identified_button("Delete", "del-row-2", Rect::new(200.0, 236.0, 80.0, 30.0)),
            ],
        )];
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let row1_ref = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

        // Reorder rows in place without refreshing snapshot.
        *mock.raw_ui_nodes.lock().unwrap() = vec![window_node(
            "Main Window",
            win_bounds,
            vec![
                identified_button("Delete", "del-row-2", Rect::new(200.0, 200.0, 80.0, 30.0)),
                identified_button("Delete", "del-row-1", Rect::new(200.0, 236.0, 80.0, 30.0)),
            ],
        )];

        let res = click(&server, &row1_ref, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&res, "target_changed");
        assert!(mock.recorded_actions().is_empty());
    }

    // --- Subcase 4.5 (Positive): Adjacent same-name buttons with distinct AXIdentifier ---
    {
        let mock = Arc::new(MockBackend::new());
        *mock.raw_ui_nodes.lock().unwrap() = vec![window_node(
            "Main Window",
            Rect::new(100.0, 100.0, 800.0, 600.0),
            vec![
                identified_button("Delete", "del-row-1", Rect::new(200.0, 200.0, 80.0, 30.0)),
                identified_button("Delete", "del-row-2", Rect::new(200.0, 234.0, 80.0, 30.0)),
            ],
        )];
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let second_del = tree["elements"][1]["ref_id"].as_str().unwrap().to_string();

        let res = click(&server, &second_del, None, ClickButtonParam::Left, Some(1)).await;
        assert_eq!(res.is_error, Some(false));
        assert_eq!(
            mock.recorded_actions(),
            vec![RecordedAction::MouseClick {
                x: 240.0,
                y: 249.0,
                button: MouseButton::Left,
                clicks: 1,
            }]
        );
    }

    // --- Subcase 4.6 (Positive): Adjacent same-name buttons inside distinct labeled AXRows ---
    {
        let mock = Arc::new(MockBackend::new());
        let mut label_a = raw_node(
            "AXStaticText",
            None,
            Rect::new(120.0, 205.0, 70.0, 20.0),
            vec![],
        );
        label_a.value = Some("Draft.txt".to_string());
        let mut label_b = raw_node(
            "AXStaticText",
            None,
            Rect::new(120.0, 240.0, 70.0, 20.0),
            vec![],
        );
        label_b.value = Some("Invoice.pdf".to_string());

        let row_a = raw_node(
            "AXRow",
            None,
            Rect::new(110.0, 198.0, 200.0, 34.0),
            vec![
                label_a,
                button("Delete", Rect::new(210.0, 200.0, 80.0, 30.0)),
            ],
        );
        let row_b = raw_node(
            "AXRow",
            None,
            Rect::new(110.0, 234.0, 200.0, 34.0),
            vec![
                label_b,
                button("Delete", Rect::new(210.0, 236.0, 80.0, 30.0)),
            ],
        );
        *mock.raw_ui_nodes.lock().unwrap() = vec![window_node(
            "Main Window",
            Rect::new(100.0, 100.0, 800.0, 600.0),
            vec![row_a, row_b],
        )];

        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        // Find the second Button("Delete") (inside Invoice.pdf row, center (250, 251)).
        let delete_btns: Vec<&Value> = tree["elements"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["role"] == "Button" && e["title"] == "Delete")
            .collect();
        assert_eq!(delete_btns.len(), 2);
        let invoice_delete_ref = delete_btns[1]["ref_id"].as_str().unwrap().to_string();

        let res = click(
            &server,
            &invoice_delete_ref,
            None,
            ClickButtonParam::Left,
            Some(1),
        )
        .await;
        assert_eq!(res.is_error, Some(false));
        assert_eq!(
            mock.recorded_actions(),
            vec![RecordedAction::MouseClick {
                x: 250.0,
                y: 251.0,
                button: MouseButton::Left,
                clicks: 1,
            }]
        );
    }
}

// ---------------------------------------------------------------------------
// T05: Without re-reading: disappeared, disabled, off-display, occluded, moved
// ---------------------------------------------------------------------------
#[tokio::test]
async fn t05_unobserved_ui_changes_disappeared_disabled_off_display_occluded_and_moved() {
    // 5.1 Disappeared / hidden
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

        mock.raw_ui_nodes.lock().unwrap()[0].children[0].visible = false;
        let res = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&res, "target_changed");
        assert!(mock.recorded_actions().is_empty());
    }

    // 5.2a Disabled already at snapshot time -> rejected BEFORE any focus or click
    {
        let mock = Arc::new(MockBackend::new());
        mock.raw_ui_nodes.lock().unwrap()[0].children[0].enabled = false;
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

        // Even if host stole focus, disabled snapshot control must reject before focusing.
        *mock.frontmost_app.lock().unwrap() = Some(AppIdentity {
            name: "Antigravity".to_string(),
            pid: 9999,
            bundle_name: Some("Antigravity".to_string()),
            bundle_id: None,
        });
        let res = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&res, "element_disabled");
        assert!(mock.recorded_actions().is_empty());
    }

    // 5.2b Becomes disabled live after snapshot -> element_disabled, zero clicks
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

        mock.raw_ui_nodes.lock().unwrap()[0].children[0].enabled = false;
        let res = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&res, "element_disabled");
        assert!(mock.recorded_actions().is_empty());
    }

    // 5.3 Off-display (display geometry shrinks / target moved off-display)
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

        // Display shrinks so cached center (250, 320) is outside display bounds.
        *mock.displays.lock().unwrap() = vec![DisplayInfo {
            id: 1,
            x: 0.0,
            y: 0.0,
            logical_width: 200.0,
            logical_height: 200.0,
            scale_factor: 2.0,
            is_primary: true,
        }];
        let res = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&res, "out_of_bounds");
        assert!(mock.recorded_actions().is_empty());
    }

    // 5.4a Occluded by higher-Z window
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

        {
            let mut wins = mock.windows.lock().unwrap();
            wins.insert(
                0,
                WindowInfo {
                    window_id: 999,
                    app_name: "FloatingAlert".to_string(),
                    pid: 8888,
                    title: "Confirm?".to_string(),
                    bounds: Rect::new(180.0, 260.0, 240.0, 140.0),
                    is_minimized: false,
                    is_frontmost: false,
                    is_stage_manager_thumbnail: false,
                },
            );
        }

        let res = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&res, "target_changed");
        assert!(mock.recorded_actions().is_empty());
    }

    // 5.4b Occluded by in-window modal sheet (AXSheet)
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

        let mut sheet = raw_node(
            "AXSheet",
            Some("Unsaved Changes"),
            Rect::new(150.0, 150.0, 400.0, 260.0),
            vec![button("Don't Save", Rect::new(200.0, 300.0, 100.0, 40.0))],
        );
        sheet.modal = true;
        mock.raw_ui_nodes.lock().unwrap()[0].children.push(sheet);

        let res = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&res, "target_changed");
        assert!(mock.recorded_actions().is_empty());
    }

    // 5.4c Occluded according to accessibility point hit-test (different PID & different control)
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

        *mock.point_hit.lock().unwrap() = Some(PointHitInfo {
            pid: 7777,
            role: Some("AXWindow".to_string()),
            subrole: None,
            identifier: None,
            title: Some("Notification".to_string()),
            bounds: Some(Rect::new(180.0, 260.0, 240.0, 120.0)),
        });
        let res_pid = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&res_pid, "target_changed");
        assert!(mock.recorded_actions().is_empty());

        *mock.point_hit.lock().unwrap() = Some(PointHitInfo {
            pid: 4242,
            role: Some("AXButton".to_string()),
            subrole: None,
            identifier: None,
            title: Some("Cancel".to_string()),
            bounds: Some(Rect::new(200.0, 300.0, 100.0, 40.0)),
        });
        let res_btn = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&res_btn, "target_changed");
        assert!(mock.recorded_actions().is_empty());
    }

    // 5.5 Moved target -> rejected without auto-tracking; refreshes cleanly on re-read
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

        // Move Submit from (200,300) to (420,360).
        mock.raw_ui_nodes.lock().unwrap()[0].children[0].bounds =
            Rect::new(420.0, 360.0, 100.0, 40.0);
        let moved_res = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&moved_res, "target_changed");
        assert!(mock.recorded_actions().is_empty());

        // Refresh UI tree and click new ref -> succeeds at new center (470, 380).
        let tree2 = read_tree(&server, None, None, None).await;
        let r2 = tree2["elements"][0]["ref_id"].as_str().unwrap().to_string();
        let s2 = tree2["snapshot_id"].as_str().unwrap().to_string();
        let ok = click(&server, &r2, Some(&s2), ClickButtonParam::Left, Some(1)).await;
        assert_eq!(ok.is_error, Some(false));
        assert_eq!(
            mock.recorded_actions(),
            vec![RecordedAction::MouseClick {
                x: 470.0,
                y: 380.0,
                button: MouseButton::Left,
                clicks: 1,
            }]
        );
    }
}

// ---------------------------------------------------------------------------
// T06: Host focus theft: recovery ok, recovery failure, wrong frontmost, permission denied
// ---------------------------------------------------------------------------
#[tokio::test]
async fn scoped_click_restores_only_the_window_bound_at_snapshot_time() {
    for same_window in [true, false] {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = server
            .get_ui_tree(Parameters(GetUiTreeParams {
                app_name: Some("DemoApp".into()),
                window_title: Some("Main Window".into()),
                roles: Vec::new(),
                max_depth: None,
                max_nodes: None,
            }))
            .await
            .unwrap();
        assert_eq!(tree.is_error, Some(false));
        let tree = parse_result_json(&tree);
        {
            let mut windows = mock.windows.lock().unwrap();
            windows[0].is_frontmost = false;
            if !same_window {
                windows[0].window_id = 103;
            }
            let mut second = windows[0].clone();
            second.title = "Other Window".into();
            second.window_id = 102;
            windows.insert(0, second);
        }
        *mock.frontmost_app.lock().unwrap() = Some(AppIdentity {
            name: "Host".into(),
            pid: 9999,
            bundle_name: None,
            bundle_id: None,
        });

        let result = click(
            &server,
            tree["elements"][0]["ref_id"].as_str().unwrap(),
            tree["snapshot_id"].as_str(),
            ClickButtonParam::Left,
            None,
        )
        .await;
        if same_window {
            assert_eq!(result.is_error, Some(false), "{result:?}");
            assert_eq!(parse_result_json(&result)["refocused"], true);
            assert_eq!(mock.windows.lock().unwrap()[0].window_id, 101);
            assert!(matches!(
                mock.recorded_actions().as_slice(),
                [RecordedAction::MouseClick { .. }]
            ));
        } else {
            assert_error_code(&result, "window_not_confirmed");
            assert!(mock.recorded_actions().is_empty());
            assert_eq!(
                mock.frontmost_app.lock().unwrap().as_ref().unwrap().pid,
                9999
            );
        }
    }
}

#[tokio::test]
async fn t06_host_focus_theft_recovery_success_failure_wrong_frontmost_and_permission_denied() {
    let steal_focus = |mock: &MockBackend| {
        let host = AppIdentity {
            name: "Antigravity".to_string(),
            pid: 9999,
            bundle_name: Some("Antigravity".to_string()),
            bundle_id: Some("com.google.antigravity".to_string()),
        };
        *mock.frontmost_app.lock().unwrap() = Some(host);
        let mut wins = mock.windows.lock().unwrap();
        for w in wins.iter_mut() {
            w.is_frontmost = false;
        }
        wins.insert(
            0,
            WindowInfo {
                window_id: 900,
                app_name: "Antigravity".to_string(),
                pid: 9999,
                title: "Host".to_string(),
                bounds: Rect::new(50.0, 50.0, 900.0, 700.0),
                is_minimized: false,
                is_frontmost: true,
                is_stage_manager_thumbnail: false,
            },
        );
    };

    // 6.1 Recovery succeeds -> FocusPid(4242) + single MouseClick
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();
        steal_focus(&mock);

        let res = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_eq!(res.is_error, Some(false));
        let json = parse_result_json(&res);
        assert_eq!(json["refocused"], true);
        assert_eq!(
            mock.recorded_actions(),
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

    // 6.2 Recovery fails (OsError / NotFound) -> zero click, preserves platform error category
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();
        steal_focus(&mock);
        *mock.focus_pid_behavior.lock().unwrap() =
            MockFocusPidBehavior::FailNotFound("pid 4242 exited".to_string());

        let res = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&res, "target_not_found");
        assert_eq!(
            mock.recorded_actions(),
            vec![RecordedAction::FocusPid(4242)]
        );
    }

    // 6.3 Focus call returns Ok, but frontmost remains wrong app -> target_changed, zero click
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();
        steal_focus(&mock);
        *mock.focus_pid_behavior.lock().unwrap() =
            MockFocusPidBehavior::LeaveFrontmost(AppIdentity {
                name: "Antigravity".to_string(),
                pid: 9999,
                bundle_name: Some("Antigravity".to_string()),
                bundle_id: Some("com.google.antigravity".to_string()),
            });

        let res = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&res, "target_changed");
        assert_eq!(
            mock.recorded_actions(),
            vec![RecordedAction::FocusPid(4242)]
        );
    }

    // 6.4 Permission denied during focus OR during live verification -> permission_denied, zero click
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();
        steal_focus(&mock);
        *mock.focus_pid_behavior.lock().unwrap() =
            MockFocusPidBehavior::FailPermissionDenied("Accessibility revoked".to_string());

        let res = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&res, "permission_denied");
        assert_eq!(
            mock.recorded_actions(),
            vec![RecordedAction::FocusPid(4242)]
        );
    }

    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();
        *mock.verify_ui_tree_error.lock().unwrap() = Some(MockPlatformError::PermissionDenied(
            "Accessibility permission revoked".to_string(),
        ));

        let res = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&res, "permission_denied");
        assert!(mock.recorded_actions().is_empty());
    }
}

// ---------------------------------------------------------------------------
// T07: Failsafe, sensitive app, frontmost error, and target change during rate-limit wait
// ---------------------------------------------------------------------------
#[tokio::test]
async fn t07_guardrails_failsafe_sensitive_app_frontmost_error_and_change_during_rate_limit_wait() {
    // 7.1 Corner failsafe active even when host stole focus -> failsafe_triggered, 0 focus, 0 click
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

        *mock.cursor.lock().unwrap() = Point::new(2.0, 2.0);
        *mock.frontmost_app.lock().unwrap() = Some(AppIdentity {
            name: "Antigravity".to_string(),
            pid: 9999,
            bundle_name: Some("Antigravity".to_string()),
            bundle_id: None,
        });

        let res = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        let payload = assert_error_code(&res, "failsafe_triggered");
        assert!(
            !payload["next_step"]
                .as_str()
                .unwrap()
                .contains("--disable-failsafe"),
            "next_step must not suggest bypassing failsafe: {payload}"
        );
        assert!(
            mock.recorded_actions().is_empty(),
            "must not focus or click when failsafe is active"
        );
    }

    // 7.2 Sensitive app frontmost -> blocked_app, 0 focus, 0 click
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

        *mock.frontmost_app.lock().unwrap() = Some(AppIdentity {
            name: "1Password".to_string(),
            pid: 7777,
            bundle_name: Some("1Password".to_string()),
            bundle_id: Some("com.1password.1password".to_string()),
        });

        let res = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        let payload = assert_error_code(&res, "blocked_app");
        assert!(
            !payload["next_step"]
                .as_str()
                .unwrap()
                .contains("--allow-sensitive"),
            "next_step must not suggest bypassing blocklist: {payload}"
        );
        assert!(
            mock.recorded_actions().is_empty(),
            "must not focus away from or click when sensitive app is frontmost"
        );
    }

    // 7.3 Frontmost app read error -> safety_state_unknown, 0 focus, 0 click
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

        *mock.frontmost_error.lock().unwrap() = Some("AXFocusedApplication failed".to_string());

        let res = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&res, "safety_state_unknown");
        assert!(mock.recorded_actions().is_empty());
    }

    // 7.4 Target changes during rate-limit cooldown wait -> rejected after wait, 0 focus, 0 click
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(
            ServerConfig {
                action_cooldown: Duration::from_millis(80),
                ..ServerConfig::default()
            },
            mock.clone(),
        );
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

        // Prime rate limiter so the immediately following click_ref waits for the 80ms cooldown.
        let prime = server
            .mouse_action(Parameters(MouseActionParams {
                action: MouseActionKind::Move,
                x: 400.0,
                y: 400.0,
                end_x: None,
                end_y: None,
            }))
            .await
            .unwrap();
        assert_eq!(prime.is_error, Some(false));
        mock.actions.lock().unwrap().clear();

        // When click_ref completes its pre-rate-limit frontmost check (right as it enters
        // `rate_limiter.acquire()`), mutate the target UI during the cooldown window.
        let mock_mut = Arc::clone(&mock);
        let (entered_tx, entered_rx) = oneshot::channel();
        mock.hooks
            .lock()
            .unwrap()
            .on_frontmost_check
            .push_back(Box::new(move || {
                let _ = entered_tx.send(());
            }));

        let server_task = server.clone();
        let click_handle = tokio::spawn(async move {
            click(&server_task, &r1, None, ClickButtonParam::Left, Some(1)).await
        });

        // Deterministic sync point: wait asynchronously until pre-rate-limit check has run,
        // then mutate target so post-cooldown verification observes the changed UI.
        tokio::time::timeout(Duration::from_secs(2), entered_rx)
            .await
            .expect("hook timed out")
            .unwrap();
        mock_mut.raw_ui_nodes.lock().unwrap()[0].children[0].bounds =
            Rect::new(600.0, 420.0, 100.0, 40.0);

        let res = click_handle.await.unwrap();
        assert_error_code(&res, "target_changed");
        assert!(
            mock.recorded_actions().is_empty(),
            "no focus or click may occur when target mutates during rate-limit wait"
        );
    }
}

// ---------------------------------------------------------------------------
// T08: Left/right, single/double clicks, custom max_depth / max_nodes
// ---------------------------------------------------------------------------
#[tokio::test]
async fn t08_valid_left_right_single_double_clicks_and_custom_depth_nodes() {
    let mock = Arc::new(MockBackend::new());
    let win_bounds = Rect::new(100.0, 100.0, 800.0, 600.0);
    *mock.raw_ui_nodes.lock().unwrap() = vec![window_node(
        "Main Window",
        win_bounds,
        vec![raw_node(
            "AXGroup",
            None,
            win_bounds,
            vec![
                button("Primary", Rect::new(200.0, 300.0, 100.0, 40.0)),
                button("Secondary", Rect::new(340.0, 300.0, 120.0, 40.0)),
                button("TruncatedThird", Rect::new(500.0, 300.0, 100.0, 40.0)),
            ],
        )],
    )];

    let server = DeskPilotServer::new(fast_live_config(), mock.clone());
    let tree = read_tree(&server, None, Some(4), Some(2)).await;
    assert_eq!(tree["max_depth"], 4);
    assert_eq!(tree["max_nodes"], 2);
    assert_eq!(tree["total_elements"], 2);
    assert_eq!(tree["truncated"], true);

    let s1 = tree["snapshot_id"].as_str().unwrap().to_string();
    let r_primary = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();
    let r_secondary = tree["elements"][1]["ref_id"].as_str().unwrap().to_string();

    let cases = [
        (
            &r_primary,
            ClickButtonParam::Left,
            1u32,
            MouseButton::Left,
            250.0,
            320.0,
        ),
        (
            &r_primary,
            ClickButtonParam::Left,
            2u32,
            MouseButton::Left,
            250.0,
            320.0,
        ),
        (
            &r_secondary,
            ClickButtonParam::Right,
            1u32,
            MouseButton::Right,
            400.0,
            320.0,
        ),
        (
            &r_secondary,
            ClickButtonParam::Right,
            2u32,
            MouseButton::Right,
            400.0,
            320.0,
        ),
    ];

    for (ref_id, btn_param, clicks, expected_btn, ex, ey) in cases {
        mock.actions.lock().unwrap().clear();
        let res = click(&server, ref_id, Some(&s1), btn_param, Some(clicks)).await;
        assert_eq!(res.is_error, Some(false), "click failed: {res:?}");
        assert_eq!(
            mock.recorded_actions(),
            vec![RecordedAction::MouseClick {
                x: ex,
                y: ey,
                button: expected_btn,
                clicks,
            }]
        );
    }
}

// ---------------------------------------------------------------------------
// T09: Concurrency — interleaved reads, read vs click, two writes (deterministic sync points)
// ---------------------------------------------------------------------------
#[tokio::test]
async fn t09_concurrency_interleaved_reads_read_vs_click_and_two_writes() {
    let win_bounds = Rect::new(100.0, 100.0, 800.0, 600.0);

    // --- 9.1 Slow Read A starts first, Fast Read B finishes first -> A must NOT roll back cache ---
    {
        let mock = Arc::new(MockBackend::new());
        *mock.raw_ui_nodes.lock().unwrap() = vec![window_node(
            "Main Window",
            win_bounds,
            vec![button("OldButton", Rect::new(200.0, 300.0, 100.0, 40.0))],
        )];
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());

        let (read_a_entered_tx, read_a_entered_rx) = oneshot::channel();
        let (release_a_tx, release_a_rx) = mpsc::channel();
        mock.hooks
            .lock()
            .unwrap()
            .on_read_ui_tree
            .push_back(Box::new(move || {
                let _ = read_a_entered_tx.send(());
                let _ = release_a_rx.recv_timeout(Duration::from_secs(3));
            }));

        let server_a = server.clone();
        let handle_a = tokio::spawn(async move {
            server_a
                .get_ui_tree(Parameters(GetUiTreeParams {
                    roles: Vec::new(),
                    window_title: None,
                    app_name: None,
                    max_depth: None,
                    max_nodes: None,
                }))
                .await
                .unwrap()
        });

        // Wait deterministically until Read A is inside backend.read_raw_ui_tree.
        tokio::time::timeout(Duration::from_secs(2), read_a_entered_rx)
            .await
            .expect("Read A entry timed out")
            .unwrap();

        // Update UI and run Fast Read B while Read A is still paused.
        *mock.raw_ui_nodes.lock().unwrap() = vec![window_node(
            "Main Window",
            win_bounds,
            vec![button("NewButton", Rect::new(320.0, 300.0, 100.0, 40.0))],
        )];
        let tree_b = read_tree(&server, None, None, None).await;
        let s_b = tree_b["snapshot_id"].as_str().unwrap().to_string();
        let r_b = tree_b["elements"][0]["ref_id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(tree_b["elements"][0]["title"], "NewButton");

        // Now release Slow Read A; it must be rejected as superseded and MUST NOT roll back cache.
        release_a_tx.send(()).unwrap();
        let res_a = handle_a.await.unwrap();
        assert_error_code(&res_a, "target_changed");

        // Cache still holds Read B's snapshot: clicking r_b with s_b succeeds!
        let click_b = click(&server, &r_b, Some(&s_b), ClickButtonParam::Left, Some(1)).await;
        assert_eq!(click_b.is_error, Some(false));
        assert_eq!(
            mock.recorded_actions(),
            vec![RecordedAction::MouseClick {
                x: 370.0,
                y: 320.0,
                button: MouseButton::Left,
                clicks: 1,
            }]
        );
    }

    // --- 9.2a Read vs Click: Click paused during verification while new Read publishes S2 ---
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree1 = read_tree(&server, None, None, None).await;
        let r1 = tree1["elements"][0]["ref_id"].as_str().unwrap().to_string();

        let (verify_entered_tx, verify_entered_rx) = oneshot::channel();
        let (release_verify_tx, release_verify_rx) = mpsc::channel();
        mock.hooks
            .lock()
            .unwrap()
            .on_verify_ui_tree
            .push_back(Box::new(move || {
                let _ = verify_entered_tx.send(());
                let _ = release_verify_rx.recv_timeout(Duration::from_secs(3));
            }));

        let server_click = server.clone();
        let handle_click = tokio::spawn(async move {
            click(&server_click, &r1, None, ClickButtonParam::Left, Some(1)).await
        });

        tokio::time::timeout(Duration::from_secs(2), verify_entered_rx)
            .await
            .expect("verify entry timed out")
            .unwrap();

        // While Click is mid-verification, publish a newer snapshot S2.
        let tree2 = read_tree(&server, None, None, None).await;
        let s2 = tree2["snapshot_id"].as_str().unwrap().to_string();
        let r2 = tree2["elements"][0]["ref_id"].as_str().unwrap().to_string();

        release_verify_tx.send(()).unwrap();
        let click_res = handle_click.await.unwrap();
        assert_error_code(&click_res, "snapshot_mismatch");
        assert!(
            mock.recorded_actions().is_empty(),
            "click from S1 must abort before dispatch once S2 is published"
        );

        // New snapshot S2 remains usable.
        let ok = click(&server, &r2, Some(&s2), ClickButtonParam::Left, Some(1)).await;
        assert_eq!(ok.is_error, Some(false));
        assert_eq!(mock.recorded_actions().len(), 1);
    }

    // --- 9.2b Read vs Click: Slow Read started BEFORE Click commits must not publish stale tree ---
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree1 = read_tree(&server, None, None, None).await;
        let r1 = tree1["elements"][0]["ref_id"].as_str().unwrap().to_string();

        let (slow_read_entered_tx, slow_read_entered_rx) = oneshot::channel();
        let (release_slow_read_tx, release_slow_read_rx) = mpsc::channel();
        mock.hooks
            .lock()
            .unwrap()
            .on_read_ui_tree
            .push_back(Box::new(move || {
                let _ = slow_read_entered_tx.send(());
                let _ = release_slow_read_rx.recv_timeout(Duration::from_secs(3));
            }));

        let server_read = server.clone();
        let handle_read = tokio::spawn(async move {
            server_read
                .get_ui_tree(Parameters(GetUiTreeParams {
                    roles: Vec::new(),
                    window_title: None,
                    app_name: None,
                    max_depth: None,
                    max_nodes: None,
                }))
                .await
                .unwrap()
        });

        tokio::time::timeout(Duration::from_secs(2), slow_read_entered_rx)
            .await
            .expect("slow read entry timed out")
            .unwrap();

        // Click commits while slow read is in flight.
        let click_ok = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_eq!(click_ok.is_error, Some(false));

        release_slow_read_tx.send(()).unwrap();
        let read_res = handle_read.await.unwrap();
        assert_error_code(&read_res, "target_changed");
    }

    // --- 9.3 Two writes interleave: Write 1 mutates UI during click; Write 2 serializes & aborts ---
    {
        let mock = Arc::new(MockBackend::new());
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

        let (click1_entered_tx, click1_entered_rx) = oneshot::channel();
        let mock_in_click = Arc::clone(&mock);
        let (release_click1_tx, release_click1_rx) = mpsc::channel();
        mock.hooks
            .lock()
            .unwrap()
            .on_mouse_click
            .push_back(Box::new(move || {
                // Signal that Write 1 is mid-click (holding mutation_lock).
                let _ = click1_entered_tx.send(());
                let _ = release_click1_rx.recv_timeout(Duration::from_secs(3));
                // Simulate the first click disabling Submit.
                mock_in_click.raw_ui_nodes.lock().unwrap()[0].children[0].enabled = false;
            }));

        let s_w1 = server.clone();
        let r_w1 = r1.clone();
        let w1 = tokio::spawn(async move {
            click(&s_w1, &r_w1, None, ClickButtonParam::Left, Some(1)).await
        });

        // Wait deterministically until Write 1 is inside mouse_click.
        tokio::time::timeout(Duration::from_secs(2), click1_entered_rx)
            .await
            .expect("Write 1 click entry timed out")
            .unwrap();

        // Submit Write 2 concurrently while Write 1 still holds mutation_lock.
        let s_w2 = server.clone();
        let r_w2 = r1.clone();
        let w2 = tokio::spawn(async move {
            click(&s_w2, &r_w2, None, ClickButtonParam::Left, Some(1)).await
        });
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }

        // Release Write 1 so it finishes and disables Submit; Write 2 then verifies & aborts.
        release_click1_tx.send(()).unwrap();
        let res1 = w1.await.unwrap();
        let res2 = w2.await.unwrap();

        assert_eq!(res1.is_error, Some(false));
        assert_error_code(&res2, "element_disabled");
        assert_eq!(
            mock.recorded_actions().len(),
            1,
            "second concurrent click must be rejected after first click disables the target"
        );
    }

    // --- 9.4 Write interleaving: focus_app switches to another app -> stale click_ref rejected ---
    {
        let mock = Arc::new(MockBackend::new());
        let other = AppIdentity {
            name: "OtherApp".to_string(),
            pid: 5353,
            bundle_name: Some("OtherApp".to_string()),
            bundle_id: Some("com.example.other".to_string()),
        };
        mock.known_apps.lock().unwrap().push(other);
        let server = DeskPilotServer::new(fast_live_config(), mock.clone());
        let tree = read_tree(&server, None, None, None).await;
        let r1 = tree["elements"][0]["ref_id"].as_str().unwrap().to_string();

        let focus_res = server
            .focus_app(Parameters(FocusAppParams {
                window_title: None,
                app_name: "OtherApp".to_string(),
                launch_if_closed: false,
            }))
            .await
            .unwrap();
        assert_eq!(focus_res.is_error, Some(false));
        mock.actions.lock().unwrap().clear();

        // Stale click_ref for DemoApp must not yank focus back from OtherApp or click.
        let click_res = click(&server, &r1, None, ClickButtonParam::Left, Some(1)).await;
        assert_error_code(&click_res, "target_changed");
        assert!(mock.recorded_actions().is_empty());
    }
}

// ---------------------------------------------------------------------------
// T10: Restart isolation, empty tree, truncated tree, and u64::MAX ref boundary
// ---------------------------------------------------------------------------
#[tokio::test]
async fn t10_restart_empty_tree_truncated_tree_and_ref_counter_boundary() {
    // 10.1 Session restart isolation (distinct sessions cannot accept each other's snapshot_id)
    let mock1 = Arc::new(MockBackend::new());
    let server1 = DeskPilotServer::new(fast_live_config(), mock1.clone());
    let tree_s1 = read_tree(&server1, None, None, None).await;
    let sid1 = tree_s1["snapshot_id"].as_str().unwrap().to_string();
    let ref1 = tree_s1["elements"][0]["ref_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Fresh server instance simulates process restart: no inherited cache.
    let mock2 = Arc::new(MockBackend::new());
    let server2 = DeskPilotServer::new(fast_live_config(), mock2.clone());
    let before_read = click(
        &server2,
        &ref1,
        Some(&sid1),
        ClickButtonParam::Left,
        Some(1),
    )
    .await;
    assert_error_code(&before_read, "no_snapshot");

    // After reading in the new session, old explicit snapshot_id still fails with snapshot_mismatch.
    let tree_s2 = read_tree(&server2, None, None, None).await;
    let sid2 = tree_s2["snapshot_id"].as_str().unwrap().to_string();
    let ref2 = tree_s2["elements"][0]["ref_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(sid1, sid2);
    let old_sid_after_read = click(
        &server2,
        &ref2,
        Some(&sid1),
        ClickButtonParam::Left,
        Some(1),
    )
    .await;
    assert_error_code(&old_sid_after_read, "snapshot_mismatch");
    assert!(mock2.recorded_actions().is_empty());

    // 10.2 Empty tree invalidates prior refs and reports valid refs: none
    mock2.raw_ui_nodes.lock().unwrap()[0].children.clear();
    let empty_tree = read_tree(&server2, None, None, None).await;
    assert_eq!(empty_tree["total_elements"], 0);
    assert_eq!(empty_tree["elements"].as_array().unwrap().len(), 0);
    let after_empty = click(&server2, &ref2, None, ClickButtonParam::Left, Some(1)).await;
    let empty_err = assert_error_code(&after_empty, "ref_not_found");
    assert!(empty_err["message"].as_str().unwrap().contains("none"));

    // 10.3 Truncated tree range matches actual returned refs (not starting at @e1!)
    let win_bounds = Rect::new(100.0, 100.0, 800.0, 600.0);
    *mock2.raw_ui_nodes.lock().unwrap() = vec![window_node(
        "Main Window",
        win_bounds,
        vec![
            button("One", Rect::new(200.0, 200.0, 80.0, 30.0)),
            button("Two", Rect::new(300.0, 200.0, 80.0, 30.0)),
            button("Three", Rect::new(400.0, 200.0, 80.0, 30.0)),
        ],
    )];
    let trunc_tree = read_tree(&server2, None, Some(8), Some(2)).await;
    assert_eq!(trunc_tree["truncated"], true);
    let first_r = trunc_tree["elements"][0]["ref_id"].as_str().unwrap();
    let last_r = trunc_tree["elements"][1]["ref_id"].as_str().unwrap();
    assert_eq!(first_r, "@e3");
    assert_eq!(last_r, "@e4");
    let miss_trunc = click(&server2, "@e1", None, ClickButtonParam::Left, Some(1)).await;
    let trunc_err = assert_error_code(&miss_trunc, "ref_not_found");
    assert!(trunc_err["message"].as_str().unwrap().contains("@e3..@e4"));

    // 10.4 Counter overflow fails explicitly with zero wrap-around
    let mock_overflow = Arc::new(MockBackend::new());
    let server_overflow = DeskPilotServer::new_with_cache(
        fast_live_config(),
        mock_overflow,
        UiRefCache::with_starting_counters(0, u64::MAX - 1),
    );
    // Default DemoApp has 2 interactive elements -> u64::MAX - 1 + 2 overflows!
    let overflow_res = server_overflow
        .get_ui_tree(Parameters(GetUiTreeParams {
            roles: Vec::new(),
            window_title: None,
            app_name: None,
            max_depth: None,
            max_nodes: None,
        }))
        .await
        .unwrap();
    let overflow_err = assert_error_code(&overflow_res, "internal_error");
    assert!(
        overflow_err["message"]
            .as_str()
            .unwrap()
            .contains("u64::MAX")
    );
}

// Regression tests from Codex P2 review (preserved permanently with explicit error-code checks).
async fn review_submit(mock: &Arc<MockBackend>, limit: Option<usize>) -> (DeskPilotServer, String) {
    let server = DeskPilotServer::new(fast_live_config(), mock.clone());
    let tree = read_tree(&server, None, None, limit).await;
    let id = tree["elements"][0]["ref_id"].as_str().unwrap().to_owned();
    (server, id)
}

async fn expect_no_dispatch(
    mock: &Arc<MockBackend>,
    server: &DeskPilotServer,
    id: &str,
    expected_code: &str,
) {
    let res = click(server, id, None, ClickButtonParam::Left, None).await;
    assert_error_code(&res, expected_code);
    assert!(
        mock.recorded_actions().is_empty(),
        "actions={:?}, response={:?}",
        mock.recorded_actions(),
        res.structured_content
    );
}

#[tokio::test]
async fn review_failsafe_during_ax_walk() {
    let mock = Arc::new(MockBackend::new());
    let (server, id) = review_submit(&mock, None).await;
    let m = mock.clone();
    mock.hooks
        .lock()
        .unwrap()
        .on_verify_ui_tree
        .push_back(Box::new(move || {
            *m.cursor.lock().unwrap() = Point::new(0., 0.);
        }));
    expect_no_dispatch(&mock, &server, &id, "failsafe_triggered").await;
}

#[tokio::test]
async fn review_frontmost_changed_during_ax_walk() {
    let mock = Arc::new(MockBackend::new());
    let (server, id) = review_submit(&mock, None).await;
    let m = mock.clone();
    mock.hooks
        .lock()
        .unwrap()
        .on_verify_ui_tree
        .push_back(Box::new(move || {
            *m.frontmost_app.lock().unwrap() = Some(AppIdentity {
                name: "1Password".into(),
                pid: 999,
                bundle_name: None,
                bundle_id: None,
            });
        }));
    expect_no_dispatch(&mock, &server, &id, "blocked_app").await;
}

#[tokio::test]
async fn review_frontmost_switched_to_benign_app_during_ax_walk() {
    let mock = Arc::new(MockBackend::new());
    let (server, id) = review_submit(&mock, None).await;
    let m = mock.clone();
    mock.hooks
        .lock()
        .unwrap()
        .on_verify_ui_tree
        .push_back(Box::new(move || {
            *m.frontmost_app.lock().unwrap() = Some(AppIdentity {
                name: "Notes".into(),
                pid: 5555,
                bundle_name: Some("Notes".into()),
                bundle_id: Some("com.apple.Notes".into()),
            });
        }));
    expect_no_dispatch(&mock, &server, &id, "target_changed").await;
}

#[tokio::test]
async fn review_frontmost_unreadable_during_ax_walk() {
    let mock = Arc::new(MockBackend::new());
    let (server, id) = review_submit(&mock, None).await;
    let m = mock.clone();
    mock.hooks
        .lock()
        .unwrap()
        .on_verify_ui_tree
        .push_back(Box::new(move || {
            *m.frontmost_error.lock().unwrap() =
                Some("AXFocusedApplication temporarily unavailable".into());
        }));
    expect_no_dispatch(&mock, &server, &id, "safety_state_unknown").await;
}

#[tokio::test]
async fn review_truncated_siblings_reordered() {
    let mock = Arc::new(MockBackend::new());
    let rect1 = Rect::new(200., 300., 100., 40.);
    let rect2 = Rect::new(200., 360., 100., 40.);
    mock.raw_ui_nodes.lock().unwrap()[0].children =
        vec![button("Delete", rect1), button("Delete", rect2)];
    let (server, id) = review_submit(&mock, Some(1)).await;
    {
        let mut nodes = mock.raw_ui_nodes.lock().unwrap();
        nodes[0].children.remove(0);
        nodes[0].children[0].bounds = rect1;
    }
    expect_no_dispatch(&mock, &server, &id, "target_changed").await;
}

#[tokio::test]
async fn review_incomplete_traversal_rejects_unprovable_uniqueness() {
    // Incomplete traversal during snapshot capture rejects before focusing/clicking.
    let mock = Arc::new(MockBackend::new());
    *mock.raw_tree_truncated.lock().unwrap() = true;
    let (server, id) = review_submit(&mock, None).await;
    expect_no_dispatch(&mock, &server, &id, "target_changed").await;

    // Complete snapshot followed by incomplete live verification also rejects cleanly.
    let mock2 = Arc::new(MockBackend::new());
    let (server2, id2) = review_submit(&mock2, None).await;
    *mock2.raw_tree_truncated.lock().unwrap() = true;
    expect_no_dispatch(&mock2, &server2, &id2, "target_changed").await;
}

#[tokio::test]
async fn review_duplicate_identifier_in_new_context() {
    let mock = Arc::new(MockBackend::new());
    let rect1 = Rect::new(200., 300., 100., 40.);
    let make_group = |label: &str| {
        raw_node(
            "AXGroup",
            Some(label),
            rect1,
            vec![identified_button("Delete", "delete-button", rect1)],
        )
    };
    mock.raw_ui_nodes.lock().unwrap()[0].children = vec![make_group("Invoice A")];
    let (server, id) = review_submit(&mock, None).await;
    mock.raw_ui_nodes.lock().unwrap()[0].children = vec![make_group("Invoice B")];
    expect_no_dispatch(&mock, &server, &id, "target_changed").await;
}

#[tokio::test]
async fn review_unrelated_sibling_reorder_still_clicks_identified_target() {
    let mock = Arc::new(MockBackend::new());
    let rect_info = Rect::new(120., 140., 80., 30.);
    let rect_del = Rect::new(200., 300., 100., 40.);
    let rect_help = Rect::new(500., 500., 80., 30.);
    let make_invoice = || {
        raw_node(
            "AXGroup",
            Some("Invoice A"),
            rect_del,
            vec![identified_button("Delete", "delete-button", rect_del)],
        )
    };
    let make_info = || {
        raw_node(
            "AXGroup",
            Some("Header"),
            rect_info,
            vec![button("Info", rect_info)],
        )
    };
    let make_help = || {
        raw_node(
            "AXGroup",
            Some("Footer"),
            rect_help,
            vec![button("Help", rect_help)],
        )
    };

    mock.raw_ui_nodes.lock().unwrap()[0].children = vec![make_info(), make_invoice(), make_help()];
    let server = DeskPilotServer::new(fast_live_config(), mock.clone());
    let tree = read_tree(&server, None, None, None).await;
    let del_ref = tree["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|el| el["title"] == "Delete")
        .unwrap()["ref_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Reorder unrelated siblings so Delete's tree_path changes from [0, 1, 0] to [0, 2, 0]
    // while its semantic container ("Invoice A") and bounds stay identical.
    mock.raw_ui_nodes.lock().unwrap()[0].children = vec![make_help(), make_info(), make_invoice()];
    let res = click(&server, &del_ref, None, ClickButtonParam::Left, Some(1)).await;
    assert_eq!(res.is_error, Some(false), "expected success: {res:?}");
    assert_eq!(
        mock.recorded_actions(),
        vec![RecordedAction::MouseClick {
            x: 250.0,
            y: 320.0,
            button: MouseButton::Left,
            clicks: 1,
        }]
    );
}

#[tokio::test]
async fn review_conflicting_hit_role() {
    let mock = Arc::new(MockBackend::new());
    let (server, id) = review_submit(&mock, None).await;
    *mock.point_hit.lock().unwrap() = Some(PointHitInfo {
        pid: 4242,
        role: Some("AXCheckBox".into()),
        subrole: None,
        identifier: Some("new-checkbox".into()),
        title: None,
        bounds: Some(Rect::new(240., 310., 20., 20.)),
    });
    expect_no_dispatch(&mock, &server, &id, "target_changed").await;
}

#[tokio::test]
async fn review_static_text_child_hit_inside_button_succeeds() {
    let mock = Arc::new(MockBackend::new());
    let (server, id) = review_submit(&mock, None).await;
    *mock.point_hit.lock().unwrap() = Some(PointHitInfo {
        pid: 4242,
        role: Some("AXStaticText".into()),
        subrole: None,
        identifier: None,
        title: Some("Submit".into()),
        bounds: Some(Rect::new(225., 312., 50., 16.)),
    });
    let res = click(&server, &id, None, ClickButtonParam::Left, Some(1)).await;
    assert_eq!(res.is_error, Some(false), "expected success: {res:?}");
    assert_eq!(
        mock.recorded_actions(),
        vec![RecordedAction::MouseClick {
            x: 250.0,
            y: 320.0,
            button: MouseButton::Left,
            clicks: 1,
        }]
    );
}

#[tokio::test]
async fn review_hit_test_no_element_and_query_errors_rejected() {
    // 1. Hit-test explicitly returns NoElement -> target_changed, zero actions.
    {
        let mock = Arc::new(MockBackend::new());
        let (server, id) = review_submit(&mock, None).await;
        *mock.point_hit_no_element.lock().unwrap() = true;
        expect_no_dispatch(&mock, &server, &id, "target_changed").await;
    }

    // 2. Hit-test returns PermissionDenied -> permission_denied, zero actions.
    {
        let mock = Arc::new(MockBackend::new());
        let (server, id) = review_submit(&mock, None).await;
        *mock.point_hit_error.lock().unwrap() = Some(MockPlatformError::PermissionDenied(
            "Accessibility API disabled".into(),
        ));
        expect_no_dispatch(&mock, &server, &id, "permission_denied").await;
    }

    // 3. Hit-test returns OsError (API failure / PID read failure) -> platform_error, zero actions.
    {
        let mock = Arc::new(MockBackend::new());
        let (server, id) = review_submit(&mock, None).await;
        *mock.point_hit_error.lock().unwrap() = Some(MockPlatformError::OsError(
            "AXUIElementCopyElementAtPosition failed (AXError=-25204)".into(),
        ));
        expect_no_dispatch(&mock, &server, &id, "platform_error").await;
    }
}

#[tokio::test]
async fn review_empty_tree_at_max_ref() {
    let mock = Arc::new(MockBackend::new());
    let server = DeskPilotServer::new_with_cache(
        fast_live_config(),
        mock.clone(),
        UiRefCache::with_starting_counters(0, u64::MAX - 2),
    );
    let full = read_tree(&server, None, None, None).await;
    assert_eq!(full["elements"][1]["ref_id"], format!("@e{}", u64::MAX));

    // Empty tree at u64::MAX must publish cleanly without overflow panic.
    mock.raw_ui_nodes.lock().unwrap().clear();
    let empty = read_tree(&server, None, None, None).await;
    assert_eq!(empty["total_elements"], 0);

    // Next non-empty read must fail with a structured overflow error and never wrap around.
    *mock.raw_ui_nodes.lock().unwrap() = vec![window_node(
        "Main Window",
        Rect::new(100., 100., 800., 600.),
        vec![button("Submit", Rect::new(200., 300., 100., 40.))],
    )];
    let overflow = server
        .get_ui_tree(Parameters(GetUiTreeParams {
            roles: Vec::new(),
            window_title: None,
            app_name: None,
            max_depth: None,
            max_nodes: None,
        }))
        .await
        .unwrap();
    let err = assert_error_code(&overflow, "internal_error");
    assert!(err["message"].as_str().unwrap().contains("u64::MAX"));
}

#[tokio::test]
async fn review_refresh_before_focus() {
    let mock = Arc::new(MockBackend::new());
    let (server, id) = review_submit(&mock, None).await;
    *mock.frontmost_app.lock().unwrap() = Some(AppIdentity {
        name: "OtherApp".into(),
        pid: 8765,
        bundle_name: None,
        bundle_id: None,
    });
    let (entered_tx, entered_rx) = oneshot::channel();
    let (release_tx, release_rx) = mpsc::channel();
    {
        let mut hooks = mock.hooks.lock().unwrap();
        hooks.on_frontmost_check.push_back(Box::new(|| {}));
        hooks.on_frontmost_check.push_back(Box::new(move || {
            entered_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(4)).unwrap();
        }));
    }
    let s = server.clone();
    let pending =
        tokio::spawn(async move { click(&s, &id, None, ClickButtonParam::Left, None).await });
    tokio::time::timeout(Duration::from_secs(2), entered_rx)
        .await
        .unwrap()
        .unwrap();
    let _new_tree = read_tree(&server, Some("DemoApp"), None, None).await;
    release_tx.send(()).unwrap();
    let res = pending.await.unwrap();
    assert_error_code(&res, "snapshot_mismatch");
    assert!(
        mock.recorded_actions().is_empty(),
        "old snapshot still caused {:?}",
        mock.recorded_actions()
    );
}

#[tokio::test]
async fn review_window_geometry_mismatch() {
    let mock = Arc::new(MockBackend::new());
    let (server, id) = review_submit(&mock, None).await;
    // WindowServer now reports a window that does not even contain the cached point.
    mock.windows.lock().unwrap()[0].bounds = Rect::new(650., 100., 800., 600.);
    expect_no_dispatch(&mock, &server, &id, "target_changed").await;
}

#[tokio::test]
async fn review_window_server_contradicts_ax_bounds_even_when_point_still_inside() {
    let mock = Arc::new(MockBackend::new());
    let (server, id) = review_submit(&mock, None).await;
    // Window shifts by 25pt (> WINDOW_BOUNDS_TOLERANCE = 4pt) while still containing (250, 320),
    // and AX still reports the stale x=100 window bounds.
    mock.windows.lock().unwrap()[0].bounds = Rect::new(125., 100., 800., 600.);
    expect_no_dispatch(&mock, &server, &id, "target_changed").await;
}

#[tokio::test]
async fn review_window_bounds_within_tolerance_succeeds() {
    let mock = Arc::new(MockBackend::new());
    let (server, id) = review_submit(&mock, None).await;
    // Small 2pt jitter is within WINDOW_BOUNDS_TOLERANCE (4pt) and still contains (250, 320).
    mock.windows.lock().unwrap()[0].bounds = Rect::new(102., 100., 800., 600.);
    let res = click(&server, &id, None, ClickButtonParam::Left, Some(1)).await;
    assert_eq!(res.is_error, Some(false), "expected success: {res:?}");
    assert_eq!(
        mock.recorded_actions(),
        vec![RecordedAction::MouseClick {
            x: 250.0,
            y: 320.0,
            button: MouseButton::Left,
            clicks: 1,
        }]
    );
}

fn recheck_hit(mock: &MockBackend, role: &str, title: &str, bounds: Rect) {
    *mock.point_hit.lock().unwrap() = Some(PointHitInfo {
        pid: 4242,
        role: Some(role.into()),
        subrole: None,
        identifier: None,
        title: Some(title.into()),
        bounds: Some(bounds),
    });
}

async fn recheck_reject(mock: &MockBackend, server: &DeskPilotServer, id: &str) {
    let res = click(server, id, None, ClickButtonParam::Left, None).await;
    assert!(
        mock.recorded_actions().is_empty(),
        "unexpected actions: {:?}, result: {:?}",
        mock.recorded_actions(),
        res.structured_content
    );
    assert_error_code(&res, "target_changed");
}

#[tokio::test]
async fn recheck_window_replaced_during_walk() {
    let mock = Arc::new(MockBackend::new());
    let (server, id) = review_submit(&mock, None).await;
    recheck_hit(
        &mock,
        "AXButton",
        "Submit",
        Rect::new(200., 300., 100., 40.),
    );
    let m = mock.clone();
    mock.hooks
        .lock()
        .unwrap()
        .on_verify_ui_tree
        .push_back(Box::new(move || {
            // The new window has identical bounds, title, PID and controls, but a new window ID.
            m.windows.lock().unwrap()[0].window_id = 102;
        }));
    recheck_reject(&mock, &server, &id).await;
}

#[tokio::test]
async fn recheck_sheet_hit_same_pid() {
    let mock = Arc::new(MockBackend::new());
    let (server, id) = review_submit(&mock, None).await;
    // A sheet appeared after the tree was captured. The hit test sees the sheet.
    recheck_hit(
        &mock,
        "AXSheet",
        "Confirm",
        Rect::new(150., 190., 400., 260.),
    );
    recheck_reject(&mock, &server, &id).await;
}

#[tokio::test]
async fn recheck_container_keeps_id_changes_title() {
    let mock = Arc::new(MockBackend::new());
    let bounds = Rect::new(200., 300., 100., 40.);
    let invoice = |title: &str| {
        let mut group = raw_node(
            "AXGroup",
            Some(title),
            bounds,
            vec![identified_button("Delete", "delete-button", bounds)],
        );
        group.identifier = Some("invoice-detail".into());
        group
    };
    mock.raw_ui_nodes.lock().unwrap()[0].children = vec![invoice("Invoice A")];
    let (server, id) = review_submit(&mock, None).await;
    mock.raw_ui_nodes.lock().unwrap()[0].children = vec![invoice("Invoice B")];
    recheck_hit(&mock, "AXButton", "Delete", bounds);
    mock.point_hit.lock().unwrap().as_mut().unwrap().identifier = Some("delete-button".into());
    recheck_reject(&mock, &server, &id).await;
}

#[tokio::test]
async fn recheck_ambiguous_depth_cutoff() {
    let mock = Arc::new(MockBackend::new());
    let first = Rect::new(200., 300., 100., 40.);
    let second = Rect::new(200., 360., 100., 40.);
    mock.raw_ui_nodes.lock().unwrap()[0].children = vec![
        button("Delete", first),
        raw_node("AXGroup", None, second, vec![button("Delete", second)]),
    ];
    let server = DeskPilotServer::new(fast_live_config(), mock.clone());
    let tree = read_tree(&server, None, Some(1), None).await;
    let id = tree["elements"][0]["ref_id"].as_str().unwrap();
    // Remove the first button, then unwrap the second from its anonymous group.
    {
        let mut nodes = mock.raw_ui_nodes.lock().unwrap();
        let mut remaining = nodes[0].children[1].children.remove(0);
        remaining.bounds = first;
        nodes[0].children = vec![remaining];
    }
    recheck_hit(&mock, "AXButton", "Delete", first);
    recheck_reject(&mock, &server, id).await;
}

#[tokio::test]
async fn recheck_unmodified_button_hit_succeeds() {
    let mock = Arc::new(MockBackend::new());
    let (server, id) = review_submit(&mock, None).await;
    recheck_hit(
        &mock,
        "AXButton",
        "Submit",
        Rect::new(200., 300., 100., 40.),
    );
    let res = click(&server, &id, None, ClickButtonParam::Left, None).await;
    assert_eq!(res.is_error, Some(false));
    assert_eq!(
        mock.recorded_actions(),
        vec![RecordedAction::MouseClick {
            x: 250.,
            y: 320.,
            button: MouseButton::Left,
            clicks: 1
        }]
    );
}

#[tokio::test]
async fn recheck_occluding_window_appears_during_walk() {
    let mock = Arc::new(MockBackend::new());
    let (server, id) = review_submit(&mock, None).await;
    recheck_hit(
        &mock,
        "AXButton",
        "Submit",
        Rect::new(200., 300., 100., 40.),
    );
    let m = mock.clone();
    mock.hooks
        .lock()
        .unwrap()
        .on_verify_ui_tree
        .push_back(Box::new(move || {
            m.windows.lock().unwrap().insert(
                0,
                WindowInfo {
                    window_id: 901,
                    app_name: "DemoApp".into(),
                    pid: 4242,
                    title: "Alert".into(),
                    bounds: Rect::new(180., 260., 240., 140.),
                    is_minimized: false,
                    is_frontmost: false,
                    is_stage_manager_thumbnail: false,
                },
            );
        }));
    recheck_reject(&mock, &server, &id).await;
}

#[tokio::test]
async fn recheck_same_pid_popover_unknown_role_and_missing_hit_attrs_rejected() {
    // 1. Same-PID AXPopover (even geometrically small / inside button bounds)
    {
        let mock = Arc::new(MockBackend::new());
        let (server, id) = review_submit(&mock, None).await;
        recheck_hit(
            &mock,
            "AXPopover",
            "Quick Actions",
            Rect::new(220., 305., 60., 30.),
        );
        recheck_reject(&mock, &server, &id).await;
    }

    // 2. Same-PID unknown / generic non-target container role
    for role in ["AXUnknown", "AXGroup", "AXDialog"] {
        let mock = Arc::new(MockBackend::new());
        let (server, id) = review_submit(&mock, None).await;
        recheck_hit(&mock, role, "Overlay", Rect::new(210., 305., 80., 30.));
        recheck_reject(&mock, &server, &id).await;
    }

    // 3. Missing role attribute in PointHitInfo
    {
        let mock = Arc::new(MockBackend::new());
        let (server, id) = review_submit(&mock, None).await;
        *mock.point_hit.lock().unwrap() = Some(PointHitInfo {
            pid: 4242,
            role: None,
            subrole: None,
            identifier: None,
            title: Some("Submit".into()),
            bounds: Some(Rect::new(200., 300., 100., 40.)),
        });
        recheck_reject(&mock, &server, &id).await;
    }

    // 4. Missing or empty bounds attribute in PointHitInfo
    for bounds in [None, Some(Rect::new(200., 300., 0., 40.))] {
        let mock = Arc::new(MockBackend::new());
        let (server, id) = review_submit(&mock, None).await;
        *mock.point_hit.lock().unwrap() = Some(PointHitInfo {
            pid: 4242,
            role: Some("AXStaticText".into()),
            subrole: None,
            identifier: None,
            title: Some("Submit".into()),
            bounds,
        });
        recheck_reject(&mock, &server, &id).await;
    }

    // 5. Decorative AXStaticText with conflicting label or bounds extending outside target
    {
        let mock = Arc::new(MockBackend::new());
        let (server, id) = review_submit(&mock, None).await;
        recheck_hit(
            &mock,
            "AXStaticText",
            "Cancel",
            Rect::new(225., 312., 50., 16.),
        );
        recheck_reject(&mock, &server, &id).await;
    }
    {
        let mock = Arc::new(MockBackend::new());
        let (server, id) = review_submit(&mock, None).await;
        recheck_hit(
            &mock,
            "AXStaticText",
            "Submit",
            Rect::new(150., 280., 260., 100.),
        );
        recheck_reject(&mock, &server, &id).await;
    }
}

#[tokio::test]
async fn recheck_row_keeps_id_changes_static_text_label_rejected() {
    let mock = Arc::new(MockBackend::new());
    let btn_bounds = Rect::new(200., 300., 100., 40.);
    let row_bounds = Rect::new(120., 295., 200., 50.);
    let make_row = |invoice_name: &str| {
        let mut label = raw_node(
            "AXStaticText",
            None,
            Rect::new(125., 310., 70., 20.),
            vec![],
        );
        label.value = Some(invoice_name.into());
        let mut row = raw_node(
            "AXRow",
            None,
            row_bounds,
            vec![
                label,
                identified_button("Delete", "delete-button", btn_bounds),
            ],
        );
        row.identifier = Some("invoice-row".into());
        row
    };

    mock.raw_ui_nodes.lock().unwrap()[0].children = vec![make_row("Invoice A")];
    let server = DeskPilotServer::new(fast_live_config(), mock.clone());
    let tree = read_tree(&server, None, None, None).await;
    let del_ref = tree["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|el| el["role"] == "Button" && el["title"] == "Delete")
        .unwrap()["ref_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Row reuses identifier "invoice-row" and button reuses "delete-button",
    // but the business row static text changed from Invoice A to Invoice B.
    mock.raw_ui_nodes.lock().unwrap()[0].children = vec![make_row("Invoice B")];
    recheck_hit(&mock, "AXButton", "Delete", btn_bounds);
    mock.point_hit.lock().unwrap().as_mut().unwrap().identifier = Some("delete-button".into());
    recheck_reject(&mock, &server, &del_ref).await;
}

#[tokio::test]
async fn recheck_custom_max_depth_unique_target_succeeds() {
    let mock = Arc::new(MockBackend::new());
    let first = Rect::new(200., 300., 100., 40.);
    let second = Rect::new(200., 360., 100., 40.);
    mock.raw_ui_nodes.lock().unwrap()[0].children = vec![
        button("Delete", first),
        raw_node("AXGroup", None, second, vec![button("Cancel", second)]),
    ];
    let server = DeskPilotServer::new(fast_live_config(), mock.clone());
    let tree = read_tree(&server, None, Some(1), None).await;
    // Display honors max_depth=1 (only Delete returned), while bounded identity scan proves
    // Delete is unique across the full tree.
    assert_eq!(tree["total_elements"], 1);
    assert_eq!(tree["elements"][0]["title"], "Delete");
    let id = tree["elements"][0]["ref_id"].as_str().unwrap();

    recheck_hit(&mock, "AXButton", "Delete", first);
    let res = click(&server, id, None, ClickButtonParam::Left, Some(1)).await;
    assert_eq!(res.is_error, Some(false), "expected success: {res:?}");
    assert_eq!(
        mock.recorded_actions(),
        vec![RecordedAction::MouseClick {
            x: 250.,
            y: 320.,
            button: MouseButton::Left,
            clicks: 1,
        }]
    );
}

#[tokio::test]
async fn recheck_depth_exceeding_scan_limit_marks_incomplete() {
    let mock = Arc::new(MockBackend::new());
    let first = Rect::new(200., 300., 100., 40.);
    let second = Rect::new(200., 360., 100., 40.);
    // Nest a second "Delete" 13 levels deep (beyond IDENTITY_SCAN_MIN_DEPTH = 12).
    let mut deep = button("Delete", second);
    for _ in 0..12 {
        deep = raw_node("AXGroup", None, second, vec![deep]);
    }
    mock.raw_ui_nodes.lock().unwrap()[0].children = vec![button("Delete", first), deep];

    let server = DeskPilotServer::new(fast_live_config(), mock.clone());
    let tree = read_tree(&server, None, Some(1), None).await;
    let id = tree["elements"][0]["ref_id"].as_str().unwrap();
    recheck_hit(&mock, "AXButton", "Delete", first);
    recheck_reject(&mock, &server, id).await;
}

// Record reuse, hit-test conflicts and branch-local depth limits.
async fn round3_record_context(role: &str, replace: bool) {
    let mock = Arc::new(MockBackend::new());
    let b = Rect::new(200., 300., 100., 40.);
    let make = |record: &str| {
        let mut label = raw_node(
            "AXStaticText",
            None,
            Rect::new(125., 310., 70., 20.),
            vec![],
        );
        label.value = Some(record.into());
        let mut items = vec![label, identified_button("Delete", "delete-button", b)];
        if role == "AXRow" {
            items.insert(
                0,
                raw_node(
                    "AXStaticText",
                    Some("Invoice"),
                    Rect::new(105., 310., 20., 20.),
                    vec![],
                ),
            );
        }
        let mut container = raw_node(
            role,
            (role == "AXGroup").then_some("Invoice details"),
            Rect::new(102., 295., 220., 50.),
            items,
        );
        container.identifier = Some("invoice-container".into());
        container
    };
    mock.raw_ui_nodes.lock().unwrap()[0].children = vec![make("A-101")];
    let server = DeskPilotServer::new(fast_live_config(), mock.clone());
    let tree = read_tree(&server, None, None, None).await;
    let id = tree["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|el| el["title"] == "Delete")
        .unwrap()["ref_id"]
        .as_str()
        .unwrap();
    mock.raw_ui_nodes.lock().unwrap()[0].children =
        vec![make(if replace { "B-102" } else { "A-101" })];
    recheck_hit(&mock, "AXButton", "Delete", b);
    mock.point_hit.lock().unwrap().as_mut().unwrap().identifier = Some("delete-button".into());
    if replace {
        recheck_reject(&mock, &server, id).await;
    } else {
        let res = click(&server, id, None, ClickButtonParam::Left, Some(1)).await;
        assert_eq!(res.is_error, Some(false), "{res:?}");
        assert_eq!(
            mock.recorded_actions(),
            vec![RecordedAction::MouseClick {
                x: 250.,
                y: 320.,
                button: MouseButton::Left,
                clicks: 1
            }]
        );
    }
}

#[tokio::test]
async fn round3_unchanged_records_work() {
    for role in ["AXGroup", "AXRow"] {
        round3_record_context(role, false).await;
    }
}

#[tokio::test]
async fn round3_titled_card_new_record() {
    round3_record_context("AXGroup", true).await;
}

#[tokio::test]
async fn round3_second_column_new_record() {
    round3_record_context("AXRow", true).await;
}

#[tokio::test]
async fn round3_button_now_hits_close() {
    let mock = Arc::new(MockBackend::new());
    let b = Rect::new(200., 300., 16., 16.);
    mock.raw_ui_nodes.lock().unwrap()[0].children = vec![button("Details", b)];
    let (server, id) = review_submit(&mock, None).await;
    recheck_hit(&mock, "AXButton", "", b);
    {
        let mut hit = mock.point_hit.lock().unwrap();
        let hit = hit.as_mut().unwrap();
        hit.title = None;
        hit.subrole = Some("AXCloseButton".into());
    }
    recheck_reject(&mock, &server, &id).await;
}

#[tokio::test]
async fn round3_hit_distinct_numbered_row() {
    let mock = Arc::new(MockBackend::new());
    let b = Rect::new(200., 300., 100., 40.);
    mock.raw_ui_nodes.lock().unwrap()[0].children =
        vec![raw_node("AXRow", Some("Invoice 10"), b, vec![])];
    let (server, id) = review_submit(&mock, None).await;
    recheck_hit(&mock, "AXRow", "Invoice 1", b);
    recheck_reject(&mock, &server, &id).await;
}

#[tokio::test]
async fn round3_depth_limit_before_shallow_button() {
    let mock = Arc::new(MockBackend::new());
    let b = Rect::new(200., 360., 100., 40.);
    let mut deep = button("Deep", b);
    for _ in 0..12 {
        deep = raw_node("AXGroup", None, b, vec![deep]);
    }
    mock.raw_ui_nodes.lock().unwrap()[0].children =
        vec![deep, button("Submit", Rect::new(200., 300., 100., 40.))];
    let server = DeskPilotServer::new(fast_live_config(), mock.clone());
    let tree = read_tree(&server, None, Some(1), None).await;
    assert_eq!(tree["elements"][0]["title"], "Submit", "{tree}");
    assert_eq!(tree["truncated"], true);
    let id = tree["elements"][0]["ref_id"].as_str().unwrap();
    recheck_hit(
        &mock,
        "AXButton",
        "Submit",
        Rect::new(200., 300., 100., 40.),
    );
    recheck_reject(&mock, &server, id).await;
}

#[tokio::test]
async fn round3_exact_row_and_close_hit_succeed() {
    let b = Rect::new(200., 300., 100., 40.);
    for (role, title, subrole) in [
        ("AXRow", Some("Invoice 10"), None),
        ("AXButton", None, Some("AXCloseButton")),
    ] {
        let mock = Arc::new(MockBackend::new());
        let mut node = raw_node(role, title, b, vec![]);
        node.subrole = subrole.map(str::to_owned);
        mock.raw_ui_nodes.lock().unwrap()[0].children = vec![node];
        let (server, id) = review_submit(&mock, None).await;
        recheck_hit(&mock, role, title.unwrap_or_default(), b);
        {
            let mut hit = mock.point_hit.lock().unwrap();
            let hit = hit.as_mut().unwrap();
            hit.title = title.map(str::to_owned);
            hit.subrole = subrole.map(str::to_owned);
        }
        let res = click(&server, &id, None, ClickButtonParam::Left, Some(1)).await;
        assert_eq!(res.is_error, Some(false), "{res:?}");
        assert_eq!(
            mock.recorded_actions(),
            vec![RecordedAction::MouseClick {
                x: 250.,
                y: 320.,
                button: MouseButton::Left,
                clicks: 1
            }]
        );
    }
}

#[tokio::test]
async fn round3_direct_row_ref_checks_wrapped_columns() {
    let mock = Arc::new(MockBackend::new());
    let bounds = Rect::new(200., 300., 160., 40.);
    let make_row = |suffix: &str| {
        let mut label = raw_node("AXStaticText", Some("Reference"), bounds, vec![]);
        label.value = Some(format!("{}-{suffix}", "x".repeat(210)));
        let cell = raw_node("AXCell", None, bounds, vec![label]);
        raw_node("AXRow", Some("Invoice"), bounds, vec![cell])
    };
    mock.raw_ui_nodes.lock().unwrap()[0].children = vec![make_row("A")];
    let (server, id) = review_submit(&mock, None).await;
    mock.raw_ui_nodes.lock().unwrap()[0].children = vec![make_row("B")];
    recheck_hit(&mock, "AXRow", "Invoice", bounds);
    recheck_reject(&mock, &server, &id).await;
}

#[tokio::test]
async fn round3_partial_number_in_child_is_not_a_match() {
    for role in ["AXCell", "AXStaticText", "AXImage"] {
        let mock = Arc::new(MockBackend::new());
        let b = Rect::new(200., 300., 100., 40.);
        mock.raw_ui_nodes.lock().unwrap()[0].children =
            vec![raw_node("AXRow", Some("Invoice 10"), b, vec![])];
        let (server, id) = review_submit(&mock, None).await;
        recheck_hit(&mock, role, "Invoice 1", Rect::new(210., 310., 80., 20.));
        recheck_reject(&mock, &server, &id).await;
    }
}

#[tokio::test]
async fn round3_raw_cutoff_marks_snapshot_and_rejects_click() {
    let mock = Arc::new(MockBackend::new());
    *mock.raw_tree_truncated.lock().unwrap() = true;
    let server = DeskPilotServer::new(fast_live_config(), mock.clone());
    let tree = read_tree(&server, None, None, None).await;
    assert_eq!(tree["truncated"], true);
    let id = tree["elements"][0]["ref_id"].as_str().unwrap();
    recheck_reject(&mock, &server, id).await;
}
