use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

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
    stdout: BufReader<ChildStdout>,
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
            .stderr(Stdio::piped())
            .spawn()
            .expect("failed to spawn desk-pilot-mcp binary");

        let stdin = child.stdin.take().expect("child stdin piped");
        let stdout = BufReader::new(child.stdout.take().expect("child stdout piped"));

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
        let mut line = String::new();
        let bytes = self
            .stdout
            .read_line(&mut line)
            .expect("read JSON-RPC response line from stdout");
        assert!(bytes > 0, "unexpected EOF on server stdout");
        let trimmed = line.trim_end_matches(['\r', '\n']).to_string();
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
        let mut trailing = String::new();
        while self.stdout.read_line(&mut trailing).unwrap_or(0) > 0 {
            let trimmed = trailing.trim_end_matches(['\r', '\n']);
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
            trailing.clear();
        }

        let status = self.child.wait().expect("wait for child exit");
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
    }
    let expected_names: BTreeSet<&str> = EXPECTED_TOOLS.into_iter().collect();
    assert_eq!(actual_names, expected_names);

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
