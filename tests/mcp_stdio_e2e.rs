use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const DEADLINE: Duration = Duration::from_secs(10);

use serde_json::{Value, json};

const EXPECTED_TOOLS: [&str; 10] = [
    "click_ref",
    "focus_app",
    "get_system_info",
    "get_ui_tree",
    "list_windows",
    "mouse_action",
    "press_hotkey",
    "scroll",
    "take_screenshot",
    "type_text",
];

struct McpProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Receiver<std::io::Result<String>>,
    raw_stdout_lines: Vec<String>,
}

impl McpProcess {
    fn spawn(args: &[&str]) -> Self {
        let bin = env!("CARGO_BIN_EXE_desk-pilot-mcp");
        let mut child = Command::new(bin)
            .args(args)
            // Enable verbose logging to verify tracing strictly writes to stderr, never stdout.
            .env("RUST_LOG", "debug")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // A client that leaves the log pipe unread can deadlock on large replies.
            .stderr(Stdio::null())
            .spawn()
            .expect("failed to spawn desk-pilot-mcp binary");

        let stdin = child.stdin.take().expect("child stdin piped");
        let reader = BufReader::new(child.stdout.take().expect("child stdout piped"));
        let (tx, stdout) = mpsc::channel();
        std::thread::spawn(move || {
            for line in reader.lines() {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });

        Self {
            child,
            stdin: Some(stdin),
            stdout,
            raw_stdout_lines: Vec::new(),
        }
    }

    fn send(&mut self, msg: &Value) {
        let stdin = self.stdin.as_mut().expect("stdin still open");
        let line = serde_json::to_string(msg).expect("serialize JSON-RPC message");
        writeln!(stdin, "{line}").expect("write JSON-RPC line");
        stdin.flush().expect("flush stdin");
    }

    fn read_response(&mut self) -> Value {
        let trimmed = self
            .stdout
            .recv_timeout(DEADLINE)
            .expect("MCP response timed out or disconnected")
            .expect("read MCP response");
        self.raw_stdout_lines.push(trimmed.clone());

        let parsed: Value = serde_json::from_str(&trimmed)
            .unwrap_or_else(|err| panic!("non-JSON noise on stdout: {err}; raw line: {trimmed:?}"));
        assert_eq!(
            parsed.get("jsonrpc").and_then(Value::as_str),
            Some("2.0"),
            "stdout line was JSON but not valid JSON-RPC 2.0: {trimmed}"
        );
        parsed
    }

    fn shutdown_and_verify_clean_stdout(mut self) {
        drop(self.stdin.take());

        // Drain any remaining lines until EOF and ensure zero non-JSON-RPC noise exists.
        let deadline = Instant::now() + DEADLINE;
        loop {
            let trailing = match self
                .stdout
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(line) => line.expect("read trailing output"),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    panic!("server stdout remained open after EOF")
                }
            };
            let trimmed = trailing.as_str();
            if !trimmed.is_empty() {
                let parsed: Value = serde_json::from_str(trimmed).unwrap_or_else(|err| {
                    panic!(
                        "trailing non-JSON noise on stdout during shutdown: {err}; raw: {trimmed:?}"
                    )
                });
                assert_eq!(
                    parsed.get("jsonrpc").and_then(Value::as_str),
                    Some("2.0"),
                    "trailing stdout line was not JSON-RPC 2.0: {trimmed}"
                );
            }
        }

        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "server remained alive after EOF");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(
            status.success(),
            "desk-pilot-mcp exited abnormally after stdin EOF: {status}"
        );
        assert!(
            !self.raw_stdout_lines.is_empty(),
            "expected at least one JSON-RPC response on stdout"
        );
    }
}

impl Drop for McpProcess {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[test]
fn stdio_disconnect_in_flight_then_restart() {
    let mut previous = None;
    for round in 0..6 {
        let mut proc = McpProcess::spawn(&["demo"]);
        initialize_handshake(&mut proc);
        proc.call_error_code(2, "click_ref", json!({"ref_id":"@e1"}), "no_snapshot");
        let tree = proc.call_json(3, "get_ui_tree", json!({}));
        if let Some(old) = previous {
            proc.call_error_code(
                4,
                "click_ref",
                json!({"ref_id":tree["elements"][0]["ref_id"],"snapshot_id":old}),
                "snapshot_mismatch",
            );
        }
        previous = Some(tree["snapshot_id"].clone());
        for id in 5..21 {
            proc.send(
                &json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{
                    "name":"type_text","arguments":{"text":"测".repeat(id)}
                }}),
            );
        }
        if round % 2 == 0 {
            let mut pending: BTreeSet<usize> = (5..21).collect();
            while !pending.is_empty() {
                let reply = proc.read_response();
                let id = reply["id"].as_u64().unwrap() as usize;
                assert!(pending.remove(&id));
                let result = &reply["result"]["structuredContent"];
                assert_eq!(result["char_count"], id);
                assert_eq!(result["dry_run"], true);
            }
        }
        proc.shutdown_and_verify_clean_stdout();
    }
}

fn initialize_handshake(proc: &mut McpProcess) {
    proc.send(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": {
                "name": "desk-pilot-e2e",
                "version": "0.1.0"
            }
        }
    }));

    let init_resp = proc.read_response();
    assert_eq!(init_resp["id"], json!(1));
    assert!(
        init_resp.get("error").is_none(),
        "initialize returned error: {init_resp}"
    );
    let result = &init_resp["result"];
    assert_eq!(result["serverInfo"]["name"], json!("desk-pilot-mcp"));
    assert!(
        result["serverInfo"]["version"]
            .as_str()
            .is_some_and(|v| !v.is_empty()),
        "serverInfo.version missing: {init_resp}"
    );
    assert!(
        result["capabilities"]["tools"].is_object(),
        "capabilities.tools missing: {init_resp}"
    );

    // Send notifications/initialized (no response expected).
    proc.send(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    }));
}

fn verify_tools(proc: &mut McpProcess) {
    // 4. tools/list -> all 10 tools with valid JSON Schema inputSchema
    proc.send(&json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/list"
    }));
    let list_resp = proc.read_response();
    assert_eq!(list_resp["id"], json!(3));
    assert!(
        list_resp.get("error").is_none(),
        "tools/list returned error: {list_resp}"
    );
    let tools = list_resp["result"]["tools"]
        .as_array()
        .expect("result.tools must be an array");
    assert_eq!(tools.len(), 10, "expected exactly 10 tools, got: {tools:?}");

    let mut actual_names = BTreeSet::new();
    for tool in tools {
        let name = tool["name"].as_str().expect("tool name must be string");
        actual_names.insert(name);
        let schema = tool["inputSchema"]
            .as_object()
            .unwrap_or_else(|| panic!("tool '{name}' missing inputSchema object: {tool}"));
        assert_eq!(
            schema.get("type").and_then(Value::as_str),
            Some("object"),
            "tool '{name}' inputSchema.type must be 'object': {schema:?}"
        );
        assert!(
            tool["annotations"]["readOnlyHint"].is_boolean(),
            "tool '{name}' must expose readOnlyHint"
        );
        assert!(
            tool["description"].as_str().is_some_and(|d| d.len() > 20),
            "tool '{name}' needs an actionable description"
        );
        assert_eq!(
            schema.get("additionalProperties").and_then(Value::as_bool),
            Some(false),
            "tool '{name}' must reject unknown object fields"
        );
    }
    let expected_names: BTreeSet<&str> = EXPECTED_TOOLS.into_iter().collect();
    assert_eq!(actual_names, expected_names);
}

#[test]
fn stdio_mcp_full_lifecycle_dry_run() {
    let mut proc = McpProcess::spawn(&["serve", "--dry-run", "--disable-failsafe"]);

    // 1 & 2. initialize + notifications/initialized
    initialize_handshake(&mut proc);

    // 3. ping heartbeat -> empty object result
    proc.send(&json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "ping"
    }));
    let ping_resp = proc.read_response();
    assert_eq!(ping_resp["id"], json!(2));
    assert!(
        ping_resp.get("error").is_none(),
        "ping returned error: {ping_resp}"
    );
    assert_eq!(ping_resp["result"], json!({}));

    verify_tools(&mut proc);

    // 5a. tools/call -> mouse_action in dry-run mode
    proc.send(&json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {
            "name": "mouse_action",
            "arguments": {
                "action": "click",
                "x": 200.0,
                "y": 150.0
            }
        }
    }));
    let mouse_resp = proc.read_response();
    assert_eq!(mouse_resp["id"], json!(4));
    assert!(
        mouse_resp.get("error").is_none(),
        "protocol error: {mouse_resp}"
    );
    assert_eq!(mouse_resp["result"]["isError"], json!(false));
    let mouse_text = mouse_resp["result"]["content"][0]["text"]
        .as_str()
        .expect("mouse_action text content");
    let mouse_payload: Value = serde_json::from_str(mouse_text).expect("valid JSON payload");
    assert_eq!(mouse_payload["dry_run"], json!(true));
    assert_eq!(mouse_payload["action"], json!("click"));
    assert_eq!(mouse_payload["x"], json!(200.0));
    assert_eq!(mouse_payload["y"], json!(150.0));

    // 5b. tools/call -> type_text with CJK in dry-run mode
    proc.send(&json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": {
            "name": "type_text",
            "arguments": {
                "text": "你好，desk-pilot-mcp！",
                "mode": "auto",
                "press_enter": true
            }
        }
    }));
    let type_resp = proc.read_response();
    assert_eq!(type_resp["id"], json!(5));
    assert!(
        type_resp.get("error").is_none(),
        "protocol error: {type_resp}"
    );
    assert_eq!(type_resp["result"]["isError"], json!(false));
    let type_text = type_resp["result"]["content"][0]["text"]
        .as_str()
        .expect("type_text content");
    let type_payload: Value = serde_json::from_str(type_text).expect("valid JSON payload");
    assert_eq!(type_payload["dry_run"], json!(true));
    assert_eq!(type_payload["effective_mode"], json!("clipboard"));
    assert_eq!(type_payload["press_enter"], json!(true));

    // 5c. tools/call -> press_hotkey normalization in dry-run mode
    proc.send(&json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "tools/call",
        "params": {
            "name": "press_hotkey",
            "arguments": {
                "keys": ["Command", "Option", "4"]
            }
        }
    }));
    let hk_resp = proc.read_response();
    assert_eq!(hk_resp["id"], json!(6));
    assert_eq!(hk_resp["result"]["isError"], json!(false));
    let hk_payload: Value =
        serde_json::from_str(hk_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(hk_payload["dry_run"], json!(true));
    assert_eq!(hk_payload["keys"], json!(["cmd", "alt", "4"]));

    // 6. Verify clean exit and zero non-JSON-RPC noise on stdout
    proc.shutdown_and_verify_clean_stdout();
}

#[test]
fn stdio_default_subcommand_and_tool_level_errors() {
    // Omitting `serve` must enter stdio MCP mode directly.
    let mut proc = McpProcess::spawn(&["--dry-run"]);
    initialize_handshake(&mut proc);

    // Out-of-bounds click must return CallToolResult::error (isError: true), not a JSON-RPC crash.
    proc.send(&json!({
        "jsonrpc": "2.0",
        "id": 10,
        "method": "tools/call",
        "params": {
            "name": "mouse_action",
            "arguments": {
                "action": "click",
                "x": 999999.0,
                "y": 999999.0
            }
        }
    }));
    let oob_resp = proc.read_response();
    assert_eq!(oob_resp["id"], json!(10));
    assert!(oob_resp.get("error").is_none());
    assert_eq!(oob_resp["result"]["isError"], json!(true));

    // Illegal hotkey must return CallToolResult::error.
    proc.send(&json!({
        "jsonrpc": "2.0",
        "id": 11,
        "method": "tools/call",
        "params": {
            "name": "press_hotkey",
            "arguments": {
                "keys": ["cmd", "not_a_real_key"]
            }
        }
    }));
    let bad_hk = proc.read_response();
    assert_eq!(bad_hk["id"], json!(11));
    assert!(bad_hk.get("error").is_none());
    assert_eq!(bad_hk["result"]["isError"], json!(true));

    // click_ref before get_ui_tree must return CallToolResult::error.
    proc.send(&json!({
        "jsonrpc": "2.0",
        "id": 12,
        "method": "tools/call",
        "params": {
            "name": "click_ref",
            "arguments": {
                "ref_id": "@e1"
            }
        }
    }));
    let no_ref = proc.read_response();
    assert_eq!(no_ref["id"], json!(12));
    assert!(no_ref.get("error").is_none());
    assert_eq!(no_ref["result"]["isError"], json!(true));

    proc.shutdown_and_verify_clean_stdout();
}

impl McpProcess {
    fn call(&mut self, id: u32, name: &str, arguments: Value, expect_error: bool) -> Value {
        self.send(&json!({
            "jsonrpc":"2.0", "id":id, "method":"tools/call",
            "params":{"name":name, "arguments":arguments}
        }));
        let mut response = self.read_response();
        assert_eq!(response["id"], id);
        assert_eq!(
            response["result"]["isError"], expect_error,
            "{name}: {response}"
        );
        let content = response["result"]["content"].take();
        let text = content
            .as_array()
            .and_then(|blocks| blocks.iter().rev().find(|block| block["type"] == "text"))
            .and_then(|block| block["text"].as_str())
            .expect("every tool result must include a JSON text block");
        let structured = response["result"]["structuredContent"].clone();
        let parsed_text: Value = serde_json::from_str(text).expect("JSON text block payload");
        assert_eq!(
            structured, parsed_text,
            "structuredContent must match the JSON text block for {name}"
        );
        content
    }

    fn call_json(&mut self, id: u32, name: &str, arguments: Value) -> Value {
        let content = self.call(id, name, arguments, false);
        serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap()
    }

    fn call_error_code(&mut self, id: u32, name: &str, arguments: Value, code: &str) {
        let content = self.call(id, name, arguments, true);
        let payload: Value = serde_json::from_str(
            content
                .as_array()
                .and_then(|blocks| blocks.iter().rev().find(|block| block["type"] == "text"))
                .and_then(|block| block["text"].as_str())
                .expect("error must include a JSON text block"),
        )
        .expect("error text must be JSON");
        assert_eq!(
            payload["code"], code,
            "unexpected tool error payload: {payload}"
        );
        assert!(payload["message"].as_str().is_some_and(|s| !s.is_empty()));
        assert!(payload["next_step"].as_str().is_some_and(|s| !s.is_empty()));
    }
}

#[test]
fn stdio_window_title_scopes_read_results() {
    let mut proc = McpProcess::spawn(&["demo"]);
    initialize_handshake(&mut proc);

    let missing = json!({"app_name": "DemoApp", "window_title": "main window"});
    let expected = json!({"app_name": "DemoApp", "window_title": "Main Window"});
    let windows = proc.call_json(2, "list_windows", json!({"window_title": "Main Window"}));
    assert_eq!(windows["count"], 1);
    assert_eq!(windows["windows"][0]["title"], "Main Window");
    let windows = proc.call_json(3, "list_windows", json!({"window_title": "main window"}));
    assert_eq!(windows["windows"], json!([]));

    for (id, tool) in [(4, "get_ui_tree"), (5, "take_screenshot")] {
        let error = proc.call(id, tool, missing.clone(), true);
        let blocks = error.as_array().unwrap();
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0]["type"], "text");
        let text = blocks[0]["text"].as_str().unwrap();
        let payload: Value = serde_json::from_str(text).unwrap();
        assert_eq!(payload["code"], "window_not_confirmed");
        assert!(!text.contains("Main Window"));
    }
    proc.call_error_code(6, "click_ref", json!({"ref_id":"@e1"}), "no_snapshot");
    proc.call_error_code(
        7,
        "take_screenshot",
        json!({"window_title":"Main Window"}),
        "invalid_arguments",
    );
    let tree = proc.call_json(8, "get_ui_tree", expected.clone());
    assert_eq!(tree["window_title"], "Main Window");
    assert_eq!(
        proc.call(9, "take_screenshot", expected, false)[0]["type"],
        "image"
    );
    let filtered = proc.call_json(
        10,
        "get_ui_tree",
        json!({"roles": ["TextField"], "max_nodes": 1}),
    );
    assert_eq!(filtered["total_elements"], 1);
    assert_eq!(filtered["elements"][0]["role"], "TextField");
    assert_eq!(filtered["truncated"], false);

    proc.shutdown_and_verify_clean_stdout();
}

#[test]
fn stdio_demo_client_smoke() {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    // A fresh process must not inherit the last process's UI refs.
    for _ in 0..2 {
        let mut proc = McpProcess::spawn(&["demo"]);
        initialize_handshake(&mut proc);
        verify_tools(&mut proc);
        let info = proc.call_json(4, "get_system_info", json!({}));
        assert_eq!(info["dry_run"], true);
        assert_eq!(info["permissions"]["native_backend_available"], false);
        assert_eq!(info["frontmost_app"]["name"], "DemoApp");
        let err = proc.call(5, "click_ref", json!({"ref_id":"@e1"}), true);
        assert!(err[0]["text"].as_str().unwrap().contains("get_ui_tree"));

        let windows = proc.call_json(6, "list_windows", json!({}));
        let tree = proc.call_json(7, "get_ui_tree", json!({"app_name":"DemoApp"}));
        assert_eq!(tree["pid"], windows["windows"][0]["pid"]);
        let button = &tree["elements"][0];
        assert_eq!(button["title"], "Submit");
        let click = proc.call_json(8, "click_ref", json!({"ref_id":button["ref_id"]}));
        assert_eq!(click["dry_run"], true);
        assert_eq!(click["clicked_at"], button["center"]);
        assert_eq!(click["clicked_at"], json!({"x":250.0,"y":320.0}));

        let text = proc.call_json(9, "type_text", json!({"text":"中文🚀"}));
        assert_eq!(text["dry_run"], true);
        assert_eq!(text["effective_mode"], "clipboard");
        for (id, name, args) in [
            (
                10,
                "mouse_action",
                json!({"action":"click","x":250,"y":320}),
            ),
            (
                11,
                "scroll",
                json!({"x":250,"y":320,"delta_x":0,"delta_y":-40}),
            ),
            (12, "press_hotkey", json!({"keys":["command","a"]})),
            (13, "focus_app", json!({"app_name":"DemoApp"})),
        ] {
            assert_eq!(proc.call_json(id, name, args)["dry_run"], true);
        }
        for (id, format) in [(14, "png"), (15, "jpeg")] {
            let blocks = proc.call(
                id,
                "take_screenshot",
                json!({
                    "region":{"x":180,"y":200,"w":300,"h":160}, "format":format, "max_width":300
                }),
                false,
            );
            assert_eq!(blocks[0]["type"], "image");
            assert_eq!(blocks[0]["mimeType"], format!("image/{format}"));
            let data = STANDARD
                .decode(blocks[0]["data"].as_str().unwrap())
                .unwrap();
            let img = image::load_from_memory(&data).unwrap().to_rgb8();
            let meta: Value = serde_json::from_str(blocks[1]["text"].as_str().unwrap()).unwrap();
            assert_eq!(img.dimensions(), (300, 160));
            assert_eq!(meta["effective_scale"], 1.0);
            assert!(meta["warning"].as_str().unwrap().contains("Demo"));
            // Button center (250, 320) relative to the requested origin (180, 200).
            assert!(img.get_pixel(70, 120)[0] > 220);
            assert!(img.get_pixel(0, 0)[0] < 60);
        }
        assert_eq!(proc.call_json(16, "get_system_info", json!({})), info);
        proc.shutdown_and_verify_clean_stdout();
    }
}

#[test]
fn stdio_demo_contract_errors_are_actionable_and_recoverable() {
    let mut proc = McpProcess::spawn(&["demo"]);
    initialize_handshake(&mut proc);
    verify_tools(&mut proc);

    proc.call_error_code(4, "click_ref", json!({"ref_id": "@e1"}), "no_snapshot");
    proc.call_json(5, "get_ui_tree", json!({"app_name": "DemoApp"}));
    proc.call_error_code(6, "click_ref", json!({"ref_id": "@e999"}), "ref_not_found");
    proc.call_error_code(7, "click_ref", json!({"ref_id": "e1"}), "invalid_ref");
    proc.call_error_code(
        8,
        "click_ref",
        json!({"ref_id": "@e1", "clicks": 3}),
        "invalid_arguments",
    );
    proc.call_error_code(
        9,
        "get_ui_tree",
        json!({"appname": "DemoApp"}),
        "invalid_arguments",
    );
    proc.call_error_code(
        10,
        "get_ui_tree",
        json!({"app_name": "  "}),
        "invalid_arguments",
    );
    proc.call_error_code(
        11,
        "mouse_action",
        json!({"action": "drag", "x": 250, "y": 320}),
        "invalid_arguments",
    );
    proc.call_error_code(12, "press_hotkey", json!({"keys": []}), "invalid_arguments");
    proc.call_error_code(
        13,
        "take_screenshot",
        json!({"app_name": "DemoApp", "region": {"x": 0, "y": 0, "w": 10, "h": 10}}),
        "invalid_arguments",
    );
    proc.call_error_code(
        14,
        "focus_app",
        json!({"app_name": "1Password"}),
        "blocked_app",
    );
    proc.call_error_code(
        15,
        "mouse_action",
        json!({"action": "click", "x": 999999, "y": 999999}),
        "out_of_bounds",
    );
    proc.call_error_code(17, "focus_app", json!({}), "invalid_arguments");
    proc.call_error_code(18, "type_text", json!({}), "invalid_arguments");
    proc.call_error_code(
        19,
        "mouse_action",
        json!({"action": "click", "x": 250, "y": 320, "end_x": 300, "end_y": 320}),
        "invalid_arguments",
    );

    // The same MCP connection remains usable after all rejected calls.
    let info = proc.call_json(20, "get_system_info", json!({}));
    assert_eq!(info["frontmost_app"]["name"], "DemoApp");
    proc.shutdown_and_verify_clean_stdout();
}

#[test]
fn stdio_demo_stale_ref_and_snapshot_mismatch_recover_on_same_connection() {
    let mut proc = McpProcess::spawn(&["demo"]);
    initialize_handshake(&mut proc);
    verify_tools(&mut proc);

    // Minimal protocol flow (T11): extract S1/R1 and S2/R2 dynamically from JSON text blocks.
    let tree1 = proc.call_json(4, "get_ui_tree", json!({"app_name": "DemoApp"}));
    let s1 = tree1["snapshot_id"]
        .as_str()
        .expect("snapshot_id must be present")
        .to_string();
    let r1 = tree1["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["title"] == "Submit")
        .expect("Submit button in snapshot 1")["ref_id"]
        .as_str()
        .unwrap()
        .to_string();

    let tree2 = proc.call_json(5, "get_ui_tree", json!({"app_name": "DemoApp"}));
    let s2 = tree2["snapshot_id"].as_str().unwrap().to_string();
    let r2 = tree2["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["title"] == "Submit")
        .expect("Submit button in snapshot 2")["ref_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(s1, s2);
    assert_ne!(r1, r2);

    // 1. Stale R1 without snapshot_id -> ref_not_found (reports updated non-@e1 range)
    proc.call_error_code(6, "click_ref", json!({"ref_id": r1}), "ref_not_found");

    // 2. New R2 paired with old S1 -> snapshot_mismatch
    proc.call_error_code(
        7,
        "click_ref",
        json!({"ref_id": r2, "snapshot_id": s1}),
        "snapshot_mismatch",
    );

    // 3. Malformed snapshot_id -> invalid_arguments
    proc.call_error_code(
        8,
        "click_ref",
        json!({"ref_id": r2, "snapshot_id": "@e1"}),
        "invalid_arguments",
    );

    // 4. Matching R2 + S2 -> succeeds on the same connection
    let click2 = proc.call_json(9, "click_ref", json!({"ref_id": r2, "snapshot_id": s2}));
    assert_eq!(click2["dry_run"], true);
    assert_eq!(click2["snapshot_id"], s2);
    assert_eq!(click2["ref_id"], r2);
    assert_eq!(click2["clicked_at"], json!({"x": 250.0, "y": 320.0}));

    // 5. Re-read tree and click R3 omitting optional snapshot_id (legacy / text-only recovery)
    let tree3 = proc.call_json(10, "get_ui_tree", json!({"app_name": "DemoApp"}));
    let r3 = tree3["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["title"] == "Submit")
        .expect("Submit button in snapshot 3")["ref_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(r2, r3);
    let click3 = proc.call_json(11, "click_ref", json!({"ref_id": r3}));
    assert_eq!(click3["dry_run"], true);
    assert_eq!(click3["ref_id"], r3);
    assert_eq!(click3["clicked_at"], json!({"x": 250.0, "y": 320.0}));

    proc.shutdown_and_verify_clean_stdout();

    // 6. Restarted process must not inherit cache and must reject old explicit snapshot_id S2.
    let mut restarted = McpProcess::spawn(&["demo"]);
    initialize_handshake(&mut restarted);
    restarted.call_error_code(
        4,
        "click_ref",
        json!({"ref_id": r2, "snapshot_id": s2}),
        "no_snapshot",
    );
    let fresh_tree = restarted.call_json(5, "get_ui_tree", json!({"app_name": "DemoApp"}));
    let fresh_ref = fresh_tree["elements"][0]["ref_id"].as_str().unwrap();
    restarted.call_error_code(
        6,
        "click_ref",
        json!({"ref_id": fresh_ref, "snapshot_id": s2}),
        "snapshot_mismatch",
    );
    restarted.shutdown_and_verify_clean_stdout();
}
