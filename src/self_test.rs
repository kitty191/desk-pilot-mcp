//! A local MCP client for checking an installed binary without an agent or host permissions.
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

const TIMEOUT: Duration = Duration::from_secs(20);
const TOOLS: [&str; 10] = [
    "get_system_info",
    "list_windows",
    "get_ui_tree",
    "take_screenshot",
    "click_ref",
    "type_text",
    "mouse_action",
    "scroll",
    "press_hotkey",
    "focus_app",
];

type Check<T> = Result<T, Box<dyn std::error::Error>>;

struct Probe<W, R> {
    input: W,
    output: R,
    id: u32,
}

impl<W: Write, R: BufRead> Probe<W, R> {
    fn request(&mut self, method: &str, params: Value) -> Check<Value> {
        self.id += 1;
        let msg = json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params});
        writeln!(self.input, "{msg}")?;
        self.input.flush()?;
        let mut line = String::new();
        if self.output.read_line(&mut line)? == 0 {
            return Err("server closed stdout early".into());
        }
        let mut reply: Value = serde_json::from_str(&line)?;
        if reply["jsonrpc"] != "2.0"
            || reply["id"] != self.id
            || reply.get("error").is_some()
            || !reply["result"].is_object()
        {
            return Err("unexpected JSON-RPC response".into());
        }
        Ok(reply["result"].take())
    }

    fn tool_result(&mut self, name: &str, args: Value) -> Check<Value> {
        let result = self
            .request("tools/call", json!({"name":name,"arguments":args}))
            .map_err(|e| format!("{name}: {e}"))?;
        let text = result["content"]
            .as_array()
            .and_then(|blocks| blocks.iter().find(|b| b["type"] == "text"))
            .and_then(|block| block["text"].as_str())
            .ok_or_else(|| format!("{name}: missing JSON text"))?;
        let data = &result["structuredContent"];
        if !data.is_object() || serde_json::from_str::<Value>(text)? != *data {
            return Err(format!("{name}: text and structured content differ").into());
        }
        Ok(result)
    }

    fn call(&mut self, name: &str, args: Value) -> Check<Value> {
        let result = self.tool_result(name, args)?;
        if result["isError"] == true {
            let data = &result["structuredContent"];
            return Err(format!("{name}: {} {}", data["code"], data["next_step"]).into());
        }
        Ok(result)
    }

    fn handshake(&mut self) -> Check<String> {
        let init = self
            .request(
                "initialize",
                json!({
                    "protocolVersion":"2025-11-25","capabilities":{},
                    "clientInfo":{"name":"desk-pilot-self-test","version":env!("CARGO_PKG_VERSION")}
                }),
            )
            .map_err(|e| format!("initialize: {e}"))?;
        if init["serverInfo"]["name"] != env!("CARGO_PKG_NAME")
            || !init["capabilities"]["tools"].is_object()
        {
            return Err("initialize: unexpected server or missing tool capability".into());
        }
        let protocol = init["protocolVersion"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("missing protocol version")?;
        writeln!(
            self.input,
            "{}",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )?;
        let list = self.request("tools/list", json!({}))?;
        let tools = list["tools"].as_array().ok_or("missing tool list")?;
        if tools.len() != TOOLS.len()
            || !TOOLS.iter().all(|name| {
                tools
                    .iter()
                    .any(|t| t["name"] == *name && t["inputSchema"]["type"] == "object")
            })
        {
            return Err("tools/list: unexpected tools or schemas".into());
        }
        Ok(protocol.to_owned())
    }

    fn check_actions(&mut self) -> Check<()> {
        let info = self.call("get_system_info", json!({}))?;
        let info = &info["structuredContent"];
        if info["dry_run"] != true
            || info["permissions"]["native_backend_available"] != false
            || info["frontmost_app"]["name"] != "DemoApp"
        {
            return Err("get_system_info: expected the isolated demo desktop".into());
        }
        let err = self.tool_result("click_ref", json!({"ref_id":"@e1"}))?;
        if err["isError"] != true
            || err["structuredContent"]["code"] != "no_snapshot"
            || !err["structuredContent"]["next_step"]
                .as_str()
                .is_some_and(|s| s.contains("get_ui_tree"))
        {
            return Err("click_ref: missing snapshot recovery guidance".into());
        }
        let windows = self.call("list_windows", json!({}))?;
        let tree = self.call("get_ui_tree", json!({"app_name":"DemoApp"}))?;
        let tree = &tree["structuredContent"];
        let button = tree["elements"]
            .as_array()
            .and_then(|els| els.iter().find(|e| e["title"] == "Submit"))
            .ok_or("get_ui_tree: missing Submit button")?;
        if !tree["pid"].is_u64()
            || windows["structuredContent"]["windows"][0]["pid"] != tree["pid"]
            || tree["snapshot_id"].as_str().is_none_or(str::is_empty)
            || button["ref_id"].as_str().is_none_or(str::is_empty)
        {
            return Err("get_ui_tree: inconsistent demo snapshot".into());
        }
        for (name, args) in [
            (
                "click_ref",
                json!({"snapshot_id":tree["snapshot_id"],"ref_id":button["ref_id"]}),
            ),
            ("type_text", json!({"text":"中文🚀"})),
            ("mouse_action", json!({"action":"click","x":250,"y":320})),
            ("scroll", json!({"x":250,"y":320,"delta_x":0,"delta_y":-40})),
            ("press_hotkey", json!({"keys":["command","a"]})),
            ("focus_app", json!({"app_name":"DemoApp"})),
        ] {
            let result = self.call(name, args)?;
            let plan = &result["structuredContent"];
            if plan["dry_run"] != true
                || (name == "click_ref" && plan["clicked_at"] != json!({"x":250.0,"y":320.0}))
                || (name == "type_text" && plan["effective_mode"] != "clipboard")
            {
                return Err(format!("{name}: unexpected demo plan").into());
            }
        }
        Ok(())
    }

    fn check_images(&mut self) -> Check<()> {
        for format in ["png", "jpeg"] {
            let shot = self.call("take_screenshot", json!({"format":format,"max_width":160}))?;
            let image = &shot["content"][0];
            let meta = &shot["structuredContent"];
            let bytes = STANDARD.decode(image["data"].as_str().ok_or("missing screenshot")?)?;
            let decoded = image::load_from_memory_with_format(
                &bytes,
                match format {
                    "png" => image::ImageFormat::Png,
                    _ => image::ImageFormat::Jpeg,
                },
            )?;
            if image["type"] != "image"
                || image["mimeType"] != format!("image/{format}")
                || decoded.width() != 160
                || meta["image_width"] != decoded.width()
                || meta["image_height"] != decoded.height()
            {
                return Err(format!("take_screenshot: inconsistent {format} metadata").into());
            }
        }
        Ok(())
    }

    fn exercise(mut self) -> Check<String> {
        let protocol = self.handshake()?;
        self.check_actions()?;
        self.check_images()?;
        drop(self.input);
        if !self.output.fill_buf()?.is_empty() {
            return Err("unexpected stdout after last response".into());
        }
        Ok(protocol)
    }
}

fn check() -> Check<String> {
    let mut child = Command::new(std::env::current_exe()?)
        .arg("demo")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let probe = Probe {
        input: child.stdin.take().expect("piped stdin"),
        output: BufReader::new(child.stdout.take().expect("piped stdout")),
        id: 0,
    };
    // Keep ownership of the process on the supervising thread so a stalled
    // read, write or shutdown can always be interrupted.
    let (tx, rx) = mpsc::channel();
    let deadline = Instant::now() + TIMEOUT;
    let result = (|| -> Check<String> {
        std::thread::Builder::new().spawn(move || {
            let _ = tx.send(probe.exercise().map_err(|e| e.to_string()));
        })?;
        let protocol = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|err| format!("demo stdio: {err}"))??;
        loop {
            if let Some(status) = child.try_wait()? {
                return if status.success() {
                    Ok(protocol)
                } else {
                    Err(format!("demo exited with {status}").into())
                };
            }
            if Instant::now() >= deadline {
                return Err("demo shutdown timed out".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

pub fn run(as_json: bool) -> ExitCode {
    let result = check();
    if as_json {
        let mut report = json!({"ok":result.is_ok(),"mode":"demo","transport":"stdio",
            "version":env!("CARGO_PKG_VERSION")});
        match &result {
            Ok(protocol) => {
                report["protocol_version"] = json!(protocol);
                report["tools"] = json!(TOOLS);
                report["images"] = json!(["png", "jpeg"]);
            }
            Err(error) => report["error"] = json!(error.to_string()),
        }
        println!("{report}");
    } else {
        match &result {
            Ok(protocol) => println!(
                "PASS — isolated demo over stdio ({protocol}), {} tools, error recovery, PNG/JPEG and clean exit. Host permissions and agent rendering were not tested.",
                TOOLS.len()
            ),
            Err(err) => eprintln!("FAIL — demo stdio check: {err}"),
        }
    }
    if result.is_ok() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_noise_eof_and_mismatched_ids() {
        for line in ["", "debug log\n", r#"{"jsonrpc":"2.0","id":2,"result":{}}"#] {
            let mut probe = Probe {
                input: Vec::new(),
                output: line.as_bytes(),
                id: 0,
            };
            assert!(probe.request("initialize", json!({})).is_err());
        }
    }

    #[test]
    fn rejects_conflicting_text_and_structured_results() {
        let reply = json!({"jsonrpc":"2.0","id":1,"result":{
            "content":[{"type":"text","text":"{}"}],
            "structuredContent":{"dry_run":true}
        }})
        .to_string();
        let mut probe = Probe {
            input: Vec::new(),
            output: reply.as_bytes(),
            id: 0,
        };
        let err = probe.call("get_system_info", json!({})).unwrap_err();
        assert!(
            err.to_string()
                .contains("text and structured content differ")
        );
    }
}
