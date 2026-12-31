**English** | [简体中文](./README_zh.md)

# desk-pilot-mcp

[![CI](https://github.com/kitty191/desk-pilot-mcp/actions/workflows/ci.yml/badge.svg)](https://github.com/kitty191/desk-pilot-mcp/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)
[![Rust](https://img.shields.io/badge/Rust-2024%20Edition-orange.svg)](https://www.rust-lang.org/)
[![MCP](https://img.shields.io/badge/MCP-rmcp%203.x-green.svg)](https://modelcontextprotocol.io/)

A fast, single-binary, zero-external-runtime-dependency **Rust Computer Use MCP Server** with native macOS Accessibility UI tree inspection, Retina-aligned logical coordinates, reliable CJK/Unicode input, and deterministic safety guardrails.

Provides documented `stdio` MCP setup examples for **CC Switch**, **Antigravity**, **Claude Code**, **Codex**, and **DeepSeek Harness**. Client-specific end-to-end verification is tracked in the [compatibility matrix](./docs/client-compatibility.md). The cross-client response and recovery contract is documented in [tool-contract.md](./docs/tool-contract.md).

Once a version is published, its SHA-256-checksummed binaries will be available from [GitHub Releases](https://github.com/kitty191/desk-pilot-mcp/releases). See the [installation guide](./docs/install.md) for architecture selection, setup, and platform support boundaries.

---

## Why `desk-pilot-mcp`?

| Pain Point in Existing Tools | How `desk-pilot-mcp` Solves It |
| :--- | :--- |
| **Retina 2x Click Drift** | Every coordinate accepted or returned is strictly **OS 1x Logical Points**. `take_screenshot` downscales physical captures to `--max-image-width` (default `1280px`) JPEG/PNG and attaches exact logical screen bounds so models never guess Retina scaling. |
| **Slow, Fragile Pixel Guessing** | **Dual-Engine Design**: `get_ui_tree` traverses native macOS `AXUIElement` controls, strips layout containers and hidden elements, and publishes an opaque `snapshot_id` with session-unique monotonic refs (`@e1`, `@e2`, …). `click_ref` accepts `ref_id` (and optional `snapshot_id`), re-verifies live app/window/target identity, enabled state, visibility, and bounds before live dispatch, and rejects stale or moved targets instead of blindly clicking old pixels. |
| **Garbled Chinese / IME / Emoji Input** | `type_text` (`mode: "auto"`) detects CJK, Emoji, or multiline text and uses a **backup clipboard → write → wait 30ms → `Cmd+V` → wait 80ms → best-effort restore** pipeline. |
| **Runaway Automation Risks** | **Deterministic Safety Guardrails**: blocks input whenever sensitive apps (`Keychain Access` / `钥匙串访问`, `1Password`, `Bitwarden`, `Passwords` / `密码`) are frontmost, enforces a **top-left corner `(0..5, 0..5)` physical failsafe**, validates display bounds, applies cooldown/burst rate limiting, and supports `--dry-run`. |
| **CC Switch / Client Healthcheck Failures** | Strict **stdout zero-pollution**: all tracing logs go exclusively to `stderr` (`RUST_LOG`, default `warn`). Supports full `initialize` → `notifications/initialized` → `ping` → `tools/list` → `tools/call` lifecycle out of the box. |
| **Heavy Runtime Setup** | Compiles to a single self-contained native Rust binary — no Python, Node.js, Playwright, or Electron runtime required. |

---

## Architecture

```text
+-------------------------------------------------------------------------+
|   MCP Clients: CC Switch / Antigravity / Claude Code / Codex / Harness  |
+------------------------------------+------------------------------------+
                                     |
                    stdio JSON-RPC 2.0 (stdout = protocol ONLY)
                    tracing logs -> stderr (RUST_LOG=warn|info|debug)
                                     v
+-------------------------------------------------------------------------+
|                    desk-pilot-mcp (Single Rust Binary)                  |
|                                                                         |
|  +-------------------------------------------------------------------+  |
|  |  rmcp 3.x ServerHandler & Tool Router (10 Typed JSON-Schema Tools)|  |
|  +---------------------------------+---------------------------------+  |
|                                    v                                    |
|  +-------------------------------------------------------------------+  |
|  |                 Deterministic Safety Guardrails                   |  |
|  |  [Sensitive App Blocklist] [Corner Failsafe] [Bounds] [Cooldown]  |  |
|  +-----------------+-------------------------------+-----------------+  |
|                    |                               |                    |
|        +-----------v-----------+       +-----------v-----------+        |
|        |  Accessibility Engine |       |  Vision & Input Engine|        |
|        |  - AXUIElement walker |       |  - Retina 1x coords   |        |
|        |  - Depth/node pruning |       |  - Scaled JPEG/PNG    |        |
|        |  - @eN + snapshot_id |       |  - CJK clipboard flow |        |
|        +-----------+-----------+       +-----------+-----------+        |
|                    +---------------+---------------+                    |
|                                    v                                    |
|  +-------------------------------------------------------------------+  |
|  |                    PlatformBackend Trait                          |  |
|  |  macOS: CoreGraphics + ApplicationServices + arboard + screencap  |  |
|  |  Linux / Windows: Graceful fallback backend (CI & --dry-run)      |  |
|  +-------------------------------------------------------------------+  |
+-------------------------------------------------------------------------+
```

---

## Quick Start

### 1. Download or Build the Release Binary

When available, prebuilt, versioned archives can be downloaded from [GitHub Releases](https://github.com/kitty191/desk-pilot-mcp/releases). Follow the [installation guide](./docs/install.md) to select your platform and verify its SHA-256 checksum.

```bash
git clone https://github.com/kitty191/desk-pilot-mcp.git
cd desk-pilot-mcp
cargo build --release --locked
```

The standalone binary is produced at:

```bash
./target/release/desk-pilot-mcp
```

### 2. Check the installation and preview a client configuration

```sh
./target/release/desk-pilot-mcp self-test --json
./target/release/desk-pilot-mcp config dsh
./target/release/desk-pilot-mcp config antigravity
```

Run these from the final installation location. The self-test uses a synthetic desktop.
`config` prints a demo snippet to stdout and leaves client profiles untouched. Other targets
include `codex`, `claude-code`, `cc-switch` and `json`. See [first connection](./docs/install.md#first-connection--首次连接)
for the difference between demo, dry-run and live input.

### 3. Run Environment & Permission Diagnostics (`doctor`)

```bash
./target/release/desk-pilot-mcp doctor
# Machine-readable JSON output:
./target/release/desk-pilot-mcp doctor --json
```

`doctor` checks macOS **Accessibility** (`AXIsProcessTrusted()`) and **Screen Recording** (`CGPreflightScreenCaptureAccess()`), prints active displays with logical resolution & Retina scale factor, and exits with code `0` when ready or `1` if permissions are missing.

#### Granting macOS Permissions

If `doctor` reports missing permissions, open **System Settings → Privacy & Security**:

1. **Accessibility** (`系统设置 → 隐私与安全性 → 辅助功能`)
2. **Screen & System Audio Recording** (`系统设置 → 隐私与安全性 → 录屏与系统录音`)

> **Important:** Grant permissions to the **host application that launches `desk-pilot-mcp`** (e.g. `Terminal`, `iTerm2`, `CC Switch`, `Antigravity`, `Claude Code`, or `Codex`), then restart that host app for macOS TCC changes to take effect.

---

## CLI Reference

Running `desk-pilot-mcp` with no subcommand starts the `stdio` MCP server directly (equivalent to `desk-pilot-mcp serve`), so you can paste the binary path directly into any MCP client.

```text
desk-pilot-mcp [OPTIONS] [COMMAND]

Commands:
  serve     Start the MCP server over stdio (default when omitted)
  demo      Test MCP calls and images with an isolated, synthetic desktop
  self-test Run the demo through stdio and exit (--json for automation)
  config    Print a client snippet (default --mode demo)
  doctor    Check OS permissions, displays, Retina scaling, and host readiness
  version   Print version and exit

Serve Options:
  --dry-run                Intercept all mutating actions and return planned JSON
  --max-image-width <PX>   Max screenshot width in pixels [default: 1280]
  --block-app <APP_NAME>   Additional app name to block from input (repeatable)
  --disable-failsafe       Disable the top-left corner (0..5, 0..5) cursor failsafe
  --allow-sensitive        Disable the default sensitive app blocklist
```

---

## MCP Tools (10 Core Tools)

| Tool | Kind | Key Parameters | Description |
| :--- | :--- | :--- | :--- |
| `get_system_info` | Read-only | *(none)* | Returns OS, active displays (logical bounds & Retina scale factor), cursor position, frontmost app, and permission state. |
| `list_windows` | Read-only | `window_title?` | Lists visible onscreen windows with `window_id`, `app_name`, `pid`, `title`, logical `bounds`, `is_minimized`, and `is_frontmost`. |
| `focus_app` | Action | `app_name`, `launch_if_closed?`, `window_title?` | Brings an app or its uniquely titled window to the foreground. App-only calls can optionally launch it. |
| `get_ui_tree` | Read-only | `app_name?`, `window_title?`, `max_depth?` (8), `max_nodes?` (150) | Walks the native Accessibility tree, filters out pure containers/hidden/zero-size elements, and publishes an opaque `snapshot_id` with session-unique monotonic `@eN` refs (not always starting at `@e1`). |
| `click_ref` | Action | `ref_id`, `snapshot_id?`, `button?` (`left`/`right`), `clicks?` (`1`/`2`) | Clicks a verified `@eN` element from the latest `get_ui_tree` snapshot (optional `snapshot_id` for strict snapshot binding). Live clicks re-verify app, window, target identity, enabled state, visibility, and bounds before dispatch. See [tool-contract.md](./docs/tool-contract.md) for lifecycle and recovery codes (`snapshot_mismatch`, `target_changed`, `element_disabled`). |
| `take_screenshot` | Read-only | `app_name?`, `window_title?`, `region?` (`{x,y,w,h}`), `max_width?`, `format?` (`jpeg`/`png`) | Captures primary screen, region, or app window; returns MCP `image` block + logical coordinate metadata. |
| `mouse_action` | Action | `action` (`move`/`click`/`double_click`/`right_click`/`drag`), `x`, `y`, `end_x?`, `end_y?` | Executes mouse operations in OS 1x logical screen points with display bounds checking. |
| `scroll` | Action | `x`, `y`, `delta_x`, `delta_y`, `app_name?`, `window_title?`, `snapshot_id?` | Scrolls at a logical point. A title-scoped snapshot allows the server to restore the captured window before scrolling. |
| `type_text` | Action | `text`, `mode?` (`auto`/`clipboard`/`direct`), `press_enter?`, `app_name?`, `window_title?` | Inputs UTF-8 text (optionally attempting to focus `app_name` first); `auto` uses clipboard paste for CJK, Emoji, and multiline strings and reports restoration status. |
| `press_hotkey` | Action | `keys: string[]`, `app_name?`, `window_title?` | Presses normalized hotkeys (`command`/`meta`/`super` → `cmd`, `option` → `alt`, `control` → `ctrl`), optionally attempting to focus `app_name` first. Rejects invalid keys. |

---

## Client Setup Guides

Replace `/ABSOLUTE/PATH/TO/desk-pilot-mcp/target/release/desk-pilot-mcp` with the actual absolute path on your machine.

**First run** — use a separate server name and replace `["serve"]` with `["demo"]` in the examples. Demo uses a static synthetic desktop and only plans input. Normal `serve --dry-run` can still read real windows, UI trees and screenshots. See [isolated checks](./docs/client-compatibility.md).

### CC Switch

Add a new **stdio** MCP server in CC Switch:

```json
{
  "mcpServers": {
    "desk-pilot": {
      "command": "/ABSOLUTE/PATH/TO/desk-pilot-mcp/target/release/desk-pilot-mcp",
      "args": ["serve"]
    }
  }
}
```

### Antigravity

Add to your Antigravity MCP configuration (`mcp_config.json`):

```json
{
  "mcpServers": {
    "desk-pilot": {
      "command": "/ABSOLUTE/PATH/TO/desk-pilot-mcp/target/release/desk-pilot-mcp",
      "args": ["serve"]
    }
  }
}
```

### Claude Code

Using the CLI:

```bash
claude mcp add desk-pilot -- /ABSOLUTE/PATH/TO/desk-pilot-mcp/target/release/desk-pilot-mcp serve
```

Or in `.mcp.json` / `~/.claude.json`:

```json
{
  "mcpServers": {
    "desk-pilot": {
      "command": "/ABSOLUTE/PATH/TO/desk-pilot-mcp/target/release/desk-pilot-mcp",
      "args": ["serve"]
    }
  }
}
```

### OpenAI Codex

Add to `~/.codex/config.toml`:

```toml
[mcp_servers.desk-pilot]
command = "/ABSOLUTE/PATH/TO/desk-pilot-mcp/target/release/desk-pilot-mcp"
args = ["serve"]
```

### DeepSeek Harness

With the npm DSH CLI installed, run the [isolated check](./docs/client-compatibility.md) to exercise the bundled MCP client without changing any profile.

To try the integration inside DSH, copy the [Cordis patch](./examples/dsh.cordis.patch.yml) to a temporary directory and set `command` to the absolute path of the newly built binary. Check that your profile provides the [DSH MCP client](https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/mcp/mcp-client/README.md) and that the example server name is unused.

```sh
dsh web --patch /absolute/path/to/copied.cordis.patch.yml
```

This launches the web profile and may refresh generated DSH files. Omit `--patch` on the next launch to drop the overlay. The example's `mcp__desk_pilot_demo__` tools use only the synthetic desktop.

---

## Development & Testing

```bash
# Format, lint with zero warnings, and run all unit + stdio JSON-RPC E2E tests
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

---

## License

MIT — see [LICENSE](./LICENSE).
