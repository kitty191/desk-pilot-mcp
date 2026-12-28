//! Print standalone snippets only. No client discovery or profile access.
use std::process::ExitCode;

use clap::{Args, ValueEnum};
use serde_json::json;

#[derive(Debug, Args)]
pub struct ConfigArgs {
    #[arg(value_enum)]
    client: Client,
    /// Demo uses synthetic data. Dry-run can read the desktop. Live enables input.
    #[arg(long, value_enum, default_value_t = Mode::Demo)]
    mode: Mode,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Client {
    Dsh,
    Antigravity,
    Codex,
    ClaudeCode,
    CcSwitch,
    Json,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Mode {
    Demo,
    DryRun,
    Live,
}

fn snippet(client: Client, mode: Mode, command: &str) -> String {
    let (suffix, args): (_, &[&str]) = match mode {
        Mode::Demo => ("demo", &["demo"]),
        Mode::DryRun => ("dry_run", &["serve", "--dry-run"]),
        Mode::Live => ("live", &["serve"]),
    };
    let name = format!("desk_pilot_{suffix}");
    // JSON double-quoted strings also work in TOML basic strings and YAML flow
    // scalars. Escape DEL and YAML line separators explicitly for path fidelity.
    let quoted = json!(command)
        .to_string()
        .replace('\u{7f}', "\\u007f")
        .replace('\u{85}', "\\u0085")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    match client {
        Client::Dsh => format!(
            "- insert:\n    - id: mcp-{}\n      name: '@deepseek-ai/dsh-mcp-client'\n      config:\n        serverName: {name}\n        transport: stdio\n        command: {quoted}\n        args: {}\n        env: {{}}",
            name.replace('_', "-"),
            json!(args)
        ),
        Client::Codex => format!(
            "[mcp_servers.{name}]\ncommand = {quoted}\nargs = {}",
            json!(args)
        ),
        Client::Antigravity | Client::ClaudeCode | Client::CcSwitch | Client::Json => {
            format!(
                "{:#}",
                json!({"mcpServers": {(name): {"command": command, "args": args}}})
            )
        }
    }
}

pub fn print_config(args: ConfigArgs) -> ExitCode {
    let path = match std::env::current_exe() {
        Ok(path) => path,
        Err(err) => {
            eprintln!("Cannot locate the executable: {err}");
            return ExitCode::FAILURE;
        }
    };
    let Some(command) = path.to_str() else {
        eprintln!("Move the executable to a UTF-8 path before generating a snippet.");
        return ExitCode::FAILURE;
    };
    if matches!(args.mode, Mode::Live) && !cfg!(target_os = "macos") {
        eprintln!("Live desktop input requires macOS. Use --mode demo on this platform.");
        return ExitCode::FAILURE;
    }
    println!("{}", snippet(args.client, args.mode, command));
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_paths_and_mode_boundaries() {
        let path = "C:\\用户\\pilot \"beta\"\\a\nb#1.exe";
        for (mode, suffix, args) in [
            (Mode::Demo, "demo", json!(["demo"])),
            (Mode::DryRun, "dry_run", json!(["serve", "--dry-run"])),
            (Mode::Live, "live", json!(["serve"])),
        ] {
            let name = format!("desk_pilot_{suffix}");
            let json_config: serde_json::Value =
                serde_json::from_str(&snippet(Client::Json, mode, path)).unwrap();
            assert_eq!(
                json_config["mcpServers"][&name],
                json!({"command":path,"args":args})
            );
            let toml = snippet(Client::Codex, mode, path);
            assert_eq!(
                toml,
                format!(
                    "[mcp_servers.{name}]\ncommand = {}\nargs = {args}",
                    json!(path)
                )
            );
            let patch = snippet(Client::Dsh, mode, path);
            assert!(patch.contains(&format!("serverName: {name}\n")));
            assert!(patch.contains(&format!("command: {}\n        args: {args}\n", json!(path))));
        }
    }
}
