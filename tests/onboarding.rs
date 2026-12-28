use serde_json::{Value, json};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_desk-pilot-mcp");

fn run(args: &[&str]) -> Output {
    Command::new(BIN).args(args).output().unwrap()
}

fn success(args: &[&str]) -> String {
    let out = run(args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn self_test_exits_with_one_machine_readable_demo_report() {
    let out = success(&["self-test", "--json"]);
    let report: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(report["ok"], true);
    assert_eq!(report["mode"], "demo");
    assert_eq!(report["transport"], "stdio");
    assert_eq!(report["version"], env!("CARGO_PKG_VERSION"));
    assert!(
        report["protocol_version"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert_eq!(report["tools"].as_array().unwrap().len(), 10);
    assert_eq!(report["images"], json!(["png", "jpeg"]));
    assert!(!out.contains("base64"));
}

#[test]
fn client_snippets_default_to_isolated_demo() {
    for client in ["antigravity", "cc-switch", "claude-code", "json"] {
        let snippet: Value = serde_json::from_str(&success(&["config", client])).unwrap();
        let config = &snippet["mcpServers"]["desk_pilot_demo"];
        assert_eq!(config["args"], json!(["demo"]));
        let exe = std::path::Path::new(config["command"].as_str().unwrap());
        assert!(exe.is_absolute());
        assert_eq!(
            exe.canonicalize().unwrap(),
            std::fs::canonicalize(BIN).unwrap()
        );
    }
    let toml = success(&["config", "codex"]);
    assert!(toml.starts_with("[mcp_servers.desk_pilot_demo]\n"));
    assert!(toml.ends_with("args = [\"demo\"]\n"));
    let yaml = success(&["config", "dsh"]);
    assert!(yaml.contains("serverName: desk_pilot_demo\n"));
    assert!(yaml.contains("args: [\"demo\"]\n"));
}

#[test]
fn modes_are_explicit_and_invalid_options_never_emit_live_config() {
    let json: Value =
        serde_json::from_str(&success(&["config", "json", "--mode", "dry-run"])).unwrap();
    assert_eq!(
        json["mcpServers"]["desk_pilot_dry_run"]["args"],
        json!(["serve", "--dry-run"])
    );
    for args in [
        &["config", "json", "--mode", "typo"][..],
        &["config", "unknown"],
        &["config", "json", "--mode", "live", "--dry-run"],
        &["--block-app", "DemoApp", "config", "json", "--mode", "live"],
    ] {
        let out = run(args);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
    }
    let live = run(&["config", "json", "--mode", "live"]);
    assert_eq!(live.status.success(), cfg!(target_os = "macos"));
    if cfg!(target_os = "macos") {
        let config: Value = serde_json::from_slice(&live.stdout).unwrap();
        assert_eq!(
            config["mcpServers"]["desk_pilot_live"]["args"],
            json!(["serve"])
        );
    } else {
        assert!(live.stdout.is_empty());
    }
}
