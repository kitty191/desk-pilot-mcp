mod config;
mod coords;
mod onboarding;
mod platform;
mod safety;
mod self_test;
mod server;
mod ui_tree;

use std::process::ExitCode;
use std::sync::Arc;

use clap::{Args, Parser, Subcommand};
use rmcp::ServiceExt;
use serde_json::json;
use tracing_subscriber::EnvFilter;

use crate::config::{DEFAULT_MAX_IMAGE_WIDTH, ServerConfig};
use crate::platform::{MockBackend, PlatformBackend, default_backend};
use crate::server::DeskPilotServer;

/// High-performance, zero-external-runtime-dependency Rust Computer Use MCP Server.
#[derive(Debug, Parser)]
#[command(
    name = "desk-pilot-mcp",
    version,
    about = "Native Computer Use MCP Server (macOS Accessibility + Retina screenshots + CJK/Unicode input)"
)]
struct Cli {
    #[command(flatten)]
    serve_args: ServeArgs,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Start the MCP server over stdio (default when no subcommand is given).
    Serve(ServeArgs),
    /// Test MCP clients on an in-memory desktop with synthetic images and dry-run input.
    Demo,
    /// Inspect OS permissions, displays, Retina scaling, and host readiness.
    Doctor(DoctorArgs),
    /// Run a bounded stdio check using this executable in isolated demo mode.
    SelfTest {
        /// Emit one JSON report and exit.
        #[arg(long)]
        json: bool,
    },
    /// Print a client configuration snippet without reading or writing any profile.
    Config(onboarding::ConfigArgs),
    /// Print the binary version and exit.
    Version,
}

#[derive(Debug, Args, Clone)]
struct ServeArgs {
    /// Intercept all mutating mouse/keyboard/focus actions and return planned JSON instead.
    #[arg(long, global = true)]
    dry_run: bool,

    /// Maximum screenshot output width in pixels (default: 1280).
    #[arg(long, value_name = "PX", default_value_t = DEFAULT_MAX_IMAGE_WIDTH)]
    max_image_width: u32,

    /// Additional application name to block from automated input (repeatable).
    #[arg(long = "block-app", value_name = "APP_NAME")]
    block_apps: Vec<String>,

    /// Disable the top-left corner cursor failsafe (enabled by default).
    #[arg(long)]
    disable_failsafe: bool,

    /// Disable the default sensitive application blocklist (Keychain Access, 1Password, Bitwarden, Passwords).
    #[arg(long)]
    allow_sensitive: bool,
}

#[derive(Debug, Args)]
struct DoctorArgs {
    /// Emit diagnostic results as machine-readable JSON.
    #[arg(long)]
    json: bool,
}

impl From<ServeArgs> for ServerConfig {
    fn from(args: ServeArgs) -> Self {
        Self {
            dry_run: args.dry_run,
            max_image_width: args.max_image_width,
            blocked_apps: args.block_apps,
            disable_failsafe: args.disable_failsafe,
            allow_sensitive: args.allow_sensitive,
            ..Self::default()
        }
    }
}

fn init_stderr_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_env_filter(filter)
        .try_init();
}

async fn run_serve(config: ServerConfig, backend: Arc<dyn PlatformBackend>) -> ExitCode {
    init_stderr_tracing();
    let service = DeskPilotServer::new(config, backend);

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        "Starting desk-pilot-mcp stdio server"
    );

    match service.serve(rmcp::transport::io::stdio()).await {
        Ok(running) => match running.waiting().await {
            Ok(reason) => {
                tracing::info!(?reason, "desk-pilot-mcp server shut down cleanly");
                ExitCode::SUCCESS
            }
            Err(err) => {
                tracing::error!(error = %err, "desk-pilot-mcp server task exited with error");
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            tracing::error!(error = %err, "Failed to initialize desk-pilot-mcp stdio transport");
            ExitCode::FAILURE
        }
    }
}

fn run_doctor(args: DoctorArgs) -> ExitCode {
    let backend = default_backend();
    let perms = backend.check_permissions();
    let displays = backend.get_displays().unwrap_or_default();
    let cursor = backend.get_cursor_position().ok();
    let frontmost = backend.get_frontmost_app().ok().flatten();
    let ok = perms.all_granted();

    if args.json {
        let payload = json!({
            "name": env!("CARGO_PKG_NAME"),
            "version": env!("CARGO_PKG_VERSION"),
            "ready": ok,
            "os": perms.os,
            "native_backend_available": perms.native_backend_available,
            "permissions": {
                "accessibility": perms.accessibility_granted,
                "screen_recording": perms.screen_recording_granted,
            },
            "displays": displays,
            "cursor": cursor,
            "frontmost_app": frontmost,
            "notes": perms.notes,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string())
        );
    } else {
        println!(
            "desk-pilot-mcp v{} — Environment Doctor",
            env!("CARGO_PKG_VERSION")
        );
        println!("====================================================");
        println!("OS:               {}", perms.os);
        println!(
            "Native backend:   {}",
            if perms.native_backend_available {
                "AVAILABLE"
            } else {
                "FALLBACK ONLY (macOS native backend not active on this OS)"
            }
        );
        println!(
            "Accessibility:    {}",
            if perms.accessibility_granted {
                "OK (AXIsProcessTrusted = true)"
            } else {
                "MISSING (AXIsProcessTrusted = false)"
            }
        );
        println!(
            "Screen Recording: {}",
            if perms.screen_recording_granted {
                "OK (CGPreflightScreenCaptureAccess = true)"
            } else {
                "MISSING (CGPreflightScreenCaptureAccess = false)"
            }
        );
        println!();
        println!("Displays ({} active):", displays.len());
        if displays.is_empty() {
            println!("  (none detected)");
        } else {
            for d in &displays {
                let primary_tag = if d.is_primary { " [primary]" } else { "" };
                let phys_w = (d.logical_width * d.scale_factor).round() as i64;
                let phys_h = (d.logical_height * d.scale_factor).round() as i64;
                println!(
                    "  - Display #{}: logical {:.0}x{:.0} @ ({:.0}, {:.0}) | scale {:.2}x (physical {}x{}){}",
                    d.id,
                    d.logical_width,
                    d.logical_height,
                    d.x,
                    d.y,
                    d.scale_factor,
                    phys_w,
                    phys_h,
                    primary_tag
                );
            }
        }
        if let Some(pt) = cursor {
            println!(
                "Cursor position:  ({:.1}, {:.1}) [logical points]",
                pt.x, pt.y
            );
        }
        if let Some(app) = frontmost {
            println!("Frontmost app:    {} (pid {})", app.name, app.pid);
        }

        if !ok {
            println!();
            println!("Action Required / 权限配置指引:");
            if perms.os == "macos" {
                if !perms.accessibility_granted {
                    println!(
                        "  1. Accessibility (辅助功能): System Settings -> Privacy & Security -> Accessibility"
                    );
                    println!("     系统设置 -> 隐私与安全性 -> 辅助功能");
                }
                if !perms.screen_recording_granted {
                    println!(
                        "  2. Screen Recording (录屏与系统录音): System Settings -> Privacy & Security -> Screen & System Audio Recording"
                    );
                    println!("     系统设置 -> 隐私与安全性 -> 录屏与系统录音");
                }
                println!();
                println!(
                    "  IMPORTANT / 重要提示: Grant permission to the HOST app that launches desk-pilot-mcp"
                );
                println!(
                    "  (e.g. Terminal, iTerm2, CC Switch, Antigravity, Claude Code, Codex), then restart that host app."
                );
                println!(
                    "  请务必将权限授予启动本 MCP 的宿主程序（如 Terminal / CC Switch / Antigravity / Codex），授权后重启宿主程序即可生效。"
                );
            } else {
                for note in &perms.notes {
                    println!("  - {note}");
                }
            }
        } else {
            println!();
            println!("Status: READY — all required permissions are granted.");
        }
    }

    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Some(Commands::Serve(args)) => run_serve(args.into(), default_backend()).await,
        None => run_serve(cli.serve_args.into(), default_backend()).await,
        Some(Commands::Demo) => {
            let config = ServerConfig {
                dry_run: true,
                ..cli.serve_args.into()
            };
            run_serve(config, Arc::new(MockBackend::new())).await
        }
        Some(Commands::Doctor(args)) => run_doctor(args),
        Some(Commands::SelfTest { json }) => self_test::run(json),
        Some(Commands::Config(args)) => {
            if cli.serve_args.dry_run
                || !cli.serve_args.block_apps.is_empty()
                || cli.serve_args.disable_failsafe
                || cli.serve_args.allow_sensitive
                || cli.serve_args.max_image_width != DEFAULT_MAX_IMAGE_WIDTH
            {
                eprintln!("Use config <client> --mode demo|dry-run|live without serve options.");
                return ExitCode::from(2);
            }
            onboarding::print_config(args)
        }
        Some(Commands::Version) => {
            println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clients_can_place_dry_run_on_either_side_of_serve() {
        for args in [["--dry-run", "serve"], ["serve", "--dry-run"]] {
            let cli = Cli::parse_from(std::iter::once("desk-pilot-mcp").chain(args));
            assert!(matches!(cli.command, Some(Commands::Serve(args)) if args.dry_run));
        }
    }
}
