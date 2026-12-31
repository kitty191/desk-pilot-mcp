use super::*;
use crate::platform::{MockBackend, MockPlatformError, RecordedAction};
use std::sync::mpsc;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_inputs_are_complete_transactions() {
    let (server, mock) = fixture();
    let mut writers = tokio::task::JoinSet::new();
    let mut expected = std::collections::BTreeSet::new();
    for n in 0..24 {
        let server = server.clone();
        let text = if n % 2 == 0 {
            format!("编号{n}")
        } else {
            format!("text-{n}")
        };
        expected.insert(text.clone());
        writers.spawn(async move { input(&server, &text, true).await });
    }
    tokio::time::timeout(Duration::from_secs(15), async {
        while let Some(result) = writers.join_next().await {
            let result = result.unwrap();
            assert_eq!(result.is_error, Some(false), "{result:?}");
        }
    })
    .await
    .unwrap();
    let mut actions = mock.recorded_actions().into_iter();
    while let Some(first) = actions.next() {
        let text = match first {
            RecordedAction::TypeTextDirect(text) => text,
            RecordedAction::ClipboardSet(text) => {
                assert_eq!(
                    actions.next(),
                    Some(RecordedAction::PressHotkey(vec!["cmd".into(), "v".into()]))
                );
                assert_eq!(
                    actions.next(),
                    Some(RecordedAction::ClipboardSet("original-clipboard".into()))
                );
                text
            }
            other => panic!("interleaved action: {other:?}"),
        };
        assert!(expected.remove(&text));
        assert_eq!(
            actions.next(),
            Some(RecordedAction::PressHotkey(vec!["enter".into()]))
        );
    }
    assert!(expected.is_empty());
    assert_eq!(
        mock.clipboard_get_text().unwrap().as_deref(),
        Some("original-clipboard")
    );
}

#[tokio::test]
async fn external_copy_and_restore_error_stop_enter() {
    for external in [true, false] {
        let (server, mock) = fixture();
        let m = mock.clone();
        mock.hooks
            .lock()
            .unwrap()
            .on_clipboard_set
            .push_back(Box::new(move || {
                if external {
                    *m.clipboard.lock().unwrap() = Some("user-copy".into());
                } else {
                    m.hooks.lock().unwrap().clipboard_write_error =
                        Some(MockPlatformError::OsError("restore failed".into()));
                }
            }));
        let result = input(&server, "临时", true).await;
        if external {
            error(&result, "clipboard_changed");
            assert_eq!(
                mock.clipboard_get_text().unwrap().as_deref(),
                Some("user-copy")
            );
            assert_eq!(mock.recorded_actions().len(), 1);
        } else {
            error(&result, "clipboard_restore_failed");
            assert_eq!(mock.recorded_actions().len(), 2);
        }
    }
}

#[tokio::test]
async fn permission_denial_and_paste_failure_leave_no_temporary_text() {
    for preflight in [true, false] {
        let (server, mock) = fixture();
        let denied = Some(MockPlatformError::PermissionDenied("denied".into()));
        if preflight {
            mock.hooks.lock().unwrap().input_error = denied;
        } else {
            mock.hooks.lock().unwrap().hotkey_error = denied;
        }
        error(&input(&server, "临时", true).await, "permission_denied");
        assert_eq!(mock.recorded_actions().len(), if preflight { 0 } else { 2 });
        assert_eq!(
            mock.clipboard_get_text().unwrap().as_deref(),
            Some("original-clipboard")
        );
    }
}

#[tokio::test]
async fn focus_change_during_direct_input_stops_remaining_characters() {
    let (server, mock) = fixture();
    let m = mock.clone();
    mock.hooks
        .lock()
        .unwrap()
        .on_character
        .push_back(Box::new(move || {
            m.frontmost_app.lock().unwrap().as_mut().unwrap().pid += 1;
        }));
    error(&input(&server, "hello", true).await, "target_changed");
    assert_eq!(
        mock.recorded_actions(),
        vec![RecordedAction::TypeTextDirect("h".into())]
    );
}

#[tokio::test]
async fn scoped_typing_stops_when_the_focused_window_changes_in_the_same_app() {
    let (server, mock) = fixture();
    let m = mock.clone();
    mock.hooks
        .lock()
        .unwrap()
        .on_character
        .push_back(Box::new(move || {
            // Simulate another window with the original title taking focus without a PID change.
            m.windows.lock().unwrap()[0].window_id += 1;
        }));
    let result = server
        .type_text(Parameters(TypeTextParams {
            app_name: Some("DemoApp".into()),
            window_title: Some("Main Window".into()),
            text: "hello".into(),
            mode: TypeTextMode::Direct,
            press_enter: true,
        }))
        .await
        .unwrap();
    error(&result, "window_not_confirmed");
    assert_eq!(
        mock.recorded_actions(),
        vec![RecordedAction::TypeTextDirect("h".into())]
    );
}

#[tokio::test]
async fn scoped_paste_restores_clipboard_when_another_window_takes_focus() {
    let (server, mock) = fixture();
    let m = mock.clone();
    mock.hooks
        .lock()
        .unwrap()
        .on_clipboard_set
        .push_back(Box::new(move || {
            m.windows.lock().unwrap()[0].title = "Second Window".into();
        }));
    let result = server
        .type_text(Parameters(TypeTextParams {
            app_name: Some("DemoApp".into()),
            window_title: Some("Main Window".into()),
            text: "测试".into(),
            mode: TypeTextMode::Clipboard,
            press_enter: true,
        }))
        .await
        .unwrap();
    error(&result, "window_not_confirmed");
    assert_eq!(
        mock.recorded_actions(),
        vec![
            RecordedAction::ClipboardSet("测试".into()),
            RecordedAction::ClipboardSet("original-clipboard".into()),
        ]
    );
}

#[tokio::test]
async fn scoped_scroll_does_not_move_the_pointer_to_an_occluded_target() {
    let (server, mock) = fixture();
    {
        let mut windows = mock.windows.lock().unwrap();
        let mut overlay = windows[0].clone();
        overlay.pid += 1;
        overlay.window_id += 1;
        overlay.is_frontmost = false;
        windows.insert(0, overlay);
    }
    let before = mock.get_cursor_position().unwrap();
    let result = server
        .scroll(Parameters(ScrollParams {
            snapshot_id: None,
            app_name: Some("DemoApp".into()),
            window_title: Some("Main Window".into()),
            x: 250.,
            y: 320.,
            delta_x: 0,
            delta_y: 10,
        }))
        .await
        .unwrap();
    error(&result, "window_not_confirmed");
    assert_eq!(mock.get_cursor_position().unwrap(), before);
    assert!(mock.recorded_actions().is_empty());
}

#[tokio::test]
async fn snapshot_bound_scroll_recovers_focus_but_rejects_changed_geometry() {
    for moved in [false, true] {
        let (server, mock) = fixture();
        let tree = server
            .get_ui_tree(Parameters(GetUiTreeParams {
                app_name: Some("DemoApp".into()),
                window_title: Some("Main Window".into()),
                max_depth: None,
                max_nodes: None,
                roles: Vec::new(),
            }))
            .await
            .unwrap();
        let snapshot_id = tree.structured_content.unwrap()["snapshot_id"]
            .as_str()
            .unwrap()
            .to_owned();
        *mock.frontmost_app.lock().unwrap() = Some(AppIdentity {
            name: "Host".into(),
            pid: 9999,
            bundle_name: None,
            bundle_id: None,
        });
        {
            let mut windows = mock.windows.lock().unwrap();
            windows[0].is_frontmost = false;
            if moved {
                windows[0].bounds.x += 80.;
            }
        }
        let before = mock.get_cursor_position().unwrap();
        let scrolled = server
            .scroll(Parameters(ScrollParams {
                app_name: Some("DemoApp".into()),
                window_title: Some("Main Window".into()),
                snapshot_id: Some(snapshot_id),
                x: 250.,
                y: 320.,
                delta_x: 0,
                delta_y: -100,
            }))
            .await
            .unwrap();
        if moved {
            error(&scrolled, "target_changed");
            assert_eq!(mock.get_cursor_position().unwrap(), before);
            assert!(mock.recorded_actions().is_empty());
        } else {
            assert_eq!(scrolled.is_error, Some(false));
            assert_eq!(scrolled.structured_content.unwrap()["refocused"], true);
            assert!(matches!(
                mock.recorded_actions().as_slice(),
                [RecordedAction::Scroll { .. }]
            ));
        }
    }
}

#[tokio::test]
async fn app_exit_after_text_suppresses_enter() {
    let (server, mock) = fixture();
    let m = mock.clone();
    mock.hooks
        .lock()
        .unwrap()
        .on_direct_input
        .push_back(Box::new(move || {
            *m.frontmost_app.lock().unwrap() = None;
        }));
    error(&input(&server, "hello", true).await, "safety_state_unknown");
    assert_eq!(
        mock.recorded_actions(),
        vec![RecordedAction::TypeTextDirect("hello".into())]
    );
}

#[tokio::test]
async fn missing_display_blocks_live_scroll() {
    let (server, mock) = fixture();
    mock.displays.lock().unwrap().clear();
    let result = server
        .scroll(Parameters(ScrollParams {
            snapshot_id: None,
            app_name: None,
            window_title: None,
            x: 250.,
            y: 320.,
            delta_x: 0,
            delta_y: 10,
        }))
        .await
        .unwrap();
    error(&result, "no_displays");
    assert!(mock.recorded_actions().is_empty());
}

fn fixture() -> (DeskPilotServer, Arc<MockBackend>) {
    let mock = Arc::new(MockBackend::new());
    let server = DeskPilotServer::new(
        ServerConfig {
            action_cooldown: Duration::ZERO,
            ..Default::default()
        },
        mock.clone(),
    );
    (server, mock)
}

async fn input(server: &DeskPilotServer, text: &str, press_enter: bool) -> CallToolResult {
    server
        .type_text(Parameters(TypeTextParams {
            window_title: None,
            text: text.to_owned(),
            mode: TypeTextMode::Auto,
            press_enter,
            app_name: None,
        }))
        .await
        .unwrap()
}

fn error(result: &CallToolResult, code: &str) {
    assert_eq!(result.is_error, Some(true), "{result:?}");
    let body = result.structured_content.as_ref().unwrap();
    assert_eq!(body["code"], code, "{body}");
    assert!(!body["next_step"].as_str().unwrap().is_empty());
}

#[tokio::test]
async fn backup_failure_leaves_clipboard_untouched() {
    let (server, mock) = fixture();
    mock.hooks.lock().unwrap().clipboard_read_error =
        Some(MockPlatformError::PermissionDenied("denied".into()));
    error(&input(&server, "测试", true).await, "permission_denied");
    assert!(mock.recorded_actions().is_empty());
    assert_eq!(
        mock.clipboard_get_text().unwrap().as_deref(),
        Some("original-clipboard")
    );
}

#[tokio::test]
async fn empty_clipboard_is_restored() {
    let (server, mock) = fixture();
    *mock.clipboard.lock().unwrap() = None;
    let result = input(&server, "测试", false).await;
    assert_eq!(result.is_error, Some(false));
    assert_eq!(mock.clipboard_get_text().unwrap(), None);
    assert_eq!(
        result.structured_content.unwrap()["clipboard_restored"],
        true
    );
}

#[tokio::test]
async fn focus_loss_before_paste_stops_both_keys() {
    let (server, mock) = fixture();
    let m = mock.clone();
    mock.hooks
        .lock()
        .unwrap()
        .on_clipboard_set
        .push_back(Box::new(move || {
            m.frontmost_app.lock().unwrap().as_mut().unwrap().pid += 1;
        }));
    error(&input(&server, "测试", true).await, "target_changed");
    assert_eq!(
        mock.recorded_actions(),
        vec![
            RecordedAction::ClipboardSet("测试".into()),
            RecordedAction::ClipboardSet("original-clipboard".into())
        ]
    );
}

#[tokio::test]
async fn cancellation_finishes_cleanup_before_next_writer() {
    let (server, mock) = fixture();
    let (ready, started) = tokio::sync::oneshot::channel();
    let (release, wait) = mpsc::channel();
    mock.hooks
        .lock()
        .unwrap()
        .on_clipboard_set
        .push_back(Box::new(move || {
            ready.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
        }));
    let worker = server.clone();
    let task = tokio::spawn(async move { input(&worker, "临时", true).await });
    tokio::time::timeout(Duration::from_secs(5), started)
        .await
        .unwrap()
        .unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let held = server.mutation_lock.try_lock().is_err();
    release.send(()).unwrap();
    let next = tokio::time::timeout(Duration::from_secs(5), input(&server, "next", false))
        .await
        .unwrap();
    assert!(held);
    assert_eq!(next.is_error, Some(false));
    assert_eq!(
        mock.recorded_actions(),
        vec![
            RecordedAction::ClipboardSet("临时".into()),
            RecordedAction::ClipboardSet("original-clipboard".into()),
            RecordedAction::TypeTextDirect("next".into())
        ]
    );
}
