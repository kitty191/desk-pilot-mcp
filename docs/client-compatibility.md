# MCP Client Compatibility / MCP 客户端兼容性

This page tracks what has been verified for `desk-pilot-mcp` across MCP clients. A configuration example means only that a proposed configuration is documented. It does not mean the client has been tested end to end.

本页记录 `desk-pilot-mcp` 在不同 MCP 客户端中的验证情况。文档中存在配置示例只代表提供了建议配置，不代表已完成该客户端的端到端实测。

## Scope / 范围

- The server currently provides MCP over `stdio`.
- Native desktop automation is implemented for macOS. Other platforms have a fallback backend for protocol and dry-run testing.
- Client compatibility and native operating-system support are tracked separately.
- DSH means DeepSeek Harness.

- 当前服务通过 `stdio` 提供 MCP。
- 原生桌面自动化目前由 macOS 后端实现。其他平台使用 fallback 后端进行协议与 dry-run 测试。
- 客户端兼容性与操作系统原生支持情况分开记录。
- DSH 指 DeepSeek Harness。

## P6 native macOS acceptance / P6 macOS 实机验收

The reference stdio client, DeepSeek Harness and Codex each passed 35 native app cases.
Antigravity Desktop 2.43.1 with Gemini Neon passed three AppKit cases through a restricted
test adapter. These covered a PNG screenshot read from Antigravity's cached image, recovery
from a moved button's stale reference, and exact multiline Unicode input. See the
[native acceptance results](./macos-desktop-acceptance.md#client-matrix--客户端实测矩阵)
for test scope and pending coverage.

基准 stdio 客户端、DeepSeek Harness 和 Codex 各通过 35 项原生应用用例。
Antigravity Desktop 2.43.1 与 Gemini Neon 通过受限测试适配器完成了 3 项 AppKit 用例，
包括读取 Antigravity 转存的 PNG 截图、按钮移动后的旧引用恢复及多行 Unicode 精确输入。
测试范围和待验项见[实机验收记录](./macos-desktop-acceptance.md#client-matrix--客户端实测矩阵)。

## P5 first connection / P5 首次接入

Run `desk-pilot-mcp self-test --json` before connecting a client. The acceptance check starts
a fresh `demo` process, negotiates MCP, discovers and calls all 10 tools, recovers from
`no_snapshot` on the same connection, decodes PNG and JPEG, then checks clean shutdown.
Generate snippets with [config](./install.md#first-connection--首次连接) from the installed binary.

接入前运行 `desk-pilot-mcp self-test --json`。验收项包括启动新的 `demo` 子进程、MCP 握手、
发现和调用全部 10 个工具、同一连接内从 `no_snapshot` 恢复、解码 PNG 和 JPEG、正常退出。
使用最终安装位置的程序[生成配置](./install.md#first-connection--首次连接)。

| Local macOS check / 本机验证 | Observed with generated snippets / 生成配置实测结果 |
|---|---|
| DeepSeek Harness npm bridge | Parsed Cordis YAML and mounted the plugin config in memory. After an interrupted call, two runs passed all 10 tools, including images. / 解析 YAML 并在内存中挂载，断线后两轮各通过 10 个工具，含图片。 |
| Codex CLI 0.180.0 | Temporary TOML, app-server discovery and 10 demo calls passed, including recovery and PNG/JPEG transport. / 临时 TOML 配置，发现及调用 10 个工具，验证错误恢复与图片传输。 |
| Antigravity CLI 1.6.3 | Temporary JSON listed as enabled, ACP cached 10 schemas. Authentication required before calls. / 临时配置已启用，缓存 10 个工具定义，调用前要求登录。 |
| Claude Code, CC Switch, generic JSON | JSON shape and executable path tested only. / 本轮只验证 JSON 结构与可执行路径。 |

The local Apple Silicon archive passed extraction and self-test. DSH also passed from a path
containing spaces and Chinese characters. No user profile, model turn, live input or visual
rendering was needed. Other release targets still require native runner checks.

本机 Apple Silicon 包通过解压自检，DSH 也通过了含空格与中文的安装路径测试。
本轮未修改现有用户配置，未调用模型，未验证真实输入或模型识图。其他发布目标仍需对应平台实测。

## P4 install and release status / P4 安装与发布状态

The tag-triggered workflow `.github/workflows/release.yml` builds on native GitHub-hosted
macOS ARM64, macOS Intel, Linux x86-64, Linux ARM64 and Windows x86-64 runners. It tests the
package, smoke-tests the packaged binary in `demo`, then publishes five versioned archives and
`SHA256SUMS` only after all jobs pass. The package tag must match the Cargo version. Releases
are unsigned and are not macOS-notarized. No version tag has been published by P4 yet.

P4 的 tag 发布流程会在原生 GitHub runner 上构建 macOS ARM64、macOS Intel、Linux x86-64、
Linux ARM64 与 Windows x86-64。各平台先运行测试，再对打包后的二进制执行 `demo` MCP 冒烟测试；
只有全部通过才发布五个版本化压缩包和 `SHA256SUMS`。tag 必须匹配 Cargo 版本。发布包没有签名，
也未经过 macOS 公证。P4 尚未创建版本 tag。

| Platform / 平台 | Build artifact / 构建产物 | Desktop support / 桌面支持 |
|---|---|---|
| macOS ARM64 | `aarch64-apple-darwin.tar.gz` | Native backend; permissions and real input still require host testing |
| macOS Intel | `x86_64-apple-darwin.tar.gz` | Native backend; permissions and real input still require host testing |
| Linux x86-64 / ARM64 | GNU tar.gz per architecture | Protocol and synthetic demo only; no live backend |
| Windows x86-64 | MSVC zip | Protocol and synthetic demo only; no live backend |

| 系统 | 构建产物 | 桌面支持 |
|---|---|---|
| macOS Apple Silicon | `aarch64-apple-darwin.tar.gz` | 原生后端；权限和真实输入仍需宿主实测 |
| macOS Intel | `x86_64-apple-darwin.tar.gz` | 原生后端；权限和真实输入仍需宿主实测 |
| Linux x86-64 / ARM64 | 各架构 GNU tar.gz | 仅协议与合成 demo，不支持真实桌面后端 |
| Windows x86-64 | MSVC zip | 仅协议与合成 demo，不支持真实桌面后端 |

Validate release helpers locally with an existing native build:

可用本机原生构建验证发布脚本：

```sh
cargo build --release --locked
node tests/release-smoke.mjs target/release/desk-pilot-mcp
node scripts/package-release.mjs v0.1.0 aarch64-apple-darwin target/release/desk-pilot-mcp
```

Use a tag matching the package version to run the full cross-platform workflow. That publishing
step is intentionally separate from branch pushes. See the [installation guide](./install.md)
for archive verification and first-run steps.

使用与 Cargo 包版本一致的 tag 才会启动完整跨平台发布流程。该发布动作与普通分支推送分离。
归档校验和首次运行步骤见[安装指南](./install.md)。

## Compatibility matrix / 兼容性矩阵

The matrix below records the P0 baseline observed on macOS 26.5.2 via stdio on 2026-12-27. It was run against local debug revision `ce1e065` plus the demo changes, SHA-256 `1d99b4014659a0ff15d95c7a351bf4b517a4de1ba1c6a575abb8e19f92111252`. P1 adds the structured result and recovery contract, and P2 adds opaque `snapshot_id` binding, session-monotonic `@eN` refs, and live pre-dispatch target verification documented in [tool-contract.md](./tool-contract.md). P2 protocol behavior is verified on the isolated `demo` desktop via Rust stdio E2E and `tests/dsh-smoke.mjs` across two restarts, while live-dispatch verification branches are verified only with in-memory `MockBackend` unit tests (`dry_run: false`). The P6 section above records subsequent native macOS and agent verification.

下表记录 2026-12-27 在 macOS 26.5.2 上通过 stdio 观察到的 P0 基线。P1 新增的结构化返回值和错误恢复契约，以及 P2 新增的不透明 `snapshot_id`、会话单调 `@eN` 引用与派发前复核见[工具契约](./tool-contract.md)。其中 P2 的协议流程已在隔离 `demo` 桌面上通过 Rust stdio E2E 与 `tests/dsh-smoke.mjs` 两轮重启验证，真实派发分支的复核逻辑仅在内存 `MockBackend`（`dry_run: false`）单元测试下验证；后续原生 macOS 和 Agent 验收结果见上方 P6 记录。

| Client / 客户端 | Discovery / 工具发现 | Demo calls / 模拟调用 | Images / 图片传输 |
|---|---|---|---|
| DeepSeek Harness 0.3.0-rc.5, MCP bridge | 10/10 | 10/10, restart / 重启通过 | PNG + JPEG |
| Antigravity CLI 1.6.3 | 10/10 | Login required / 临时会话要求登录 | Untested / 未测 |
| Codex CLI 0.180.0, app-server | 10/10 | 10/10, restart / 重启通过 | PNG + JPEG |
| Claude Code 2.1.358 | 10/10 | Connection check only / 仅连接检查 | Untested / 未测 |
| Rust stdio E2E | 10/10 | 10/10, restart / 重启通过 | PNG + JPEG decoded / 已解码 |

- DSH registered the tools in its in-memory native registry. Codex used an ephemeral thread in a temporary home. Both returned a useful error for a missing UI snapshot, recovered on the same connection, and delivered byte-identical synthetic images for identical requests. Neither run involved a model turn.
- Antigravity ACP wrote ten tool schemas to an isolated cache before requesting authentication. Claude Code reported Connected and its stdio tool list contained ten entries. These checks do not establish tool execution.
- DSH 使用内存工具注册表，Codex 使用临时目录和临时线程。两者都能在缺少 UI 快照的错误后继续调用，且同一请求的模拟图像字节一致。测试没有调用大模型。
- Antigravity ACP 在要求登录前已写出 10 个工具定义。Claude Code 的连接检查返回了 10 个工具。

## Isolated checks / 隔离验证

Run from the repository root. The second check is optional and uses the installed npm DSH CLI's packages. It does not boot a DSH profile, install plugins or write user settings. DSH Desktop launchers and other package versions may have a different module layout.

在仓库根目录运行。第二项可选，复用 npm 安装的 DSH CLI 依赖，无需启动 profile、安装插件或写入用户配置。DSH 桌面版启动器或其他版本的依赖布局可能不同。

```sh
cargo test --locked --test mcp_stdio_e2e stdio_demo_client_smoke
cargo build --locked
node tests/dsh-smoke.mjs "$(command -v dsh)" target/debug/desk-pilot-mcp
```

For a client trial use a unique server name, a temporary configuration and `args = ["demo"]`. Check for `dry_run: true`, `DemoApp` and the demo permission note. The synthetic screen has a white field above an orange button. Its center is (250, 320) in logical points. A planned click leaves the image unchanged. Use a separate, explicitly authorized live session for native checks.

客户端试用请用独立名称、临时配置和 `["demo"]` 参数。确认系统信息包含 `dry_run: true`、`DemoApp` 和演示模式说明。模拟画面上方为白色输入框，下方为橙色按钮，按钮中心逻辑坐标为 (250, 320)。模拟点击不会改变画面。原生操作请在单独授权的真实会话验证。

## P3 reliability checks / P3 可靠性验证

The following checks used temporary client homes and the synthetic `demo` server on macOS.
No model turn or real keyboard input was involved. A transport failure can occur after a write.
Reconnect, discard cached refs, observe the current state and check for partial input before acting.

以下检查在 macOS 临时客户端环境中使用 `demo`，未调用模型或向真实桌面发送输入。
连接断开时操作可能已经执行。重连后丢弃旧引用，重新观察界面并核对是否已输入部分内容。

| Client | Failure observed / 故障 | Recovery observed / 恢复结果 |
|---|---|---|
| DSH MCP bridge | `list_windows` transport interrupted / 调用中途断开 | Remounted twice, 10 tools passed each time / 重挂两轮各通过 10 个工具 |
| Codex app-server | `-32603 Transport closed` during `list_windows` | Fresh ephemeral thread after restart, 10 tools found, system info and window list returned / 重启后发现 10 个工具并恢复读取 |
| Claude Code | `mcp get` reported `CONNECTION_CLOSED` on startup | `Connected` after replacing the failed launcher with demo / 仅验证恢复连接 |
| Antigravity CLI | No schemas cached on startup failure / 启动失败时无工具缓存 | 10 fresh schemas after restart. ACP required authentication / 恢复 10 个工具定义，登录前未验证实际调用或断线提示 |

For a mid-call disconnect use Node with `tests/disconnect-demo.mjs` and the absolute server binary
as arguments. Call `get_system_info` then `list_windows`. The proxy exits before forwarding the latter.
For a startup failure use `/usr/bin/false` in a disposable client profile. Restart with the actual
binary and `demo`. Never replace a working profile for these tests.

复现调用中断时，在临时客户端中让 Node 运行 `tests/disconnect-demo.mjs`，传入服务二进制的绝对路径。
先调用 `get_system_info` 再调用 `list_windows`，代理会在转发后者前退出。启动失败可在临时配置中
使用 `/usr/bin/false` 模拟。随后换回真实二进制与 `demo` 参数重启。

```sh
cargo test --locked --all-targets -- reliability_tests stdio_disconnect_in_flight_then_restart
```

Ten repetitions passed. Each checked 24 concurrent mock inputs and six demo processes with
alternating normal completion and stdin closure during a batch. The mock checks action order,
clipboard restoration and focus changes. They cannot prove when a native app consumes a paste.

连续 10 轮通过。每轮核对 24 个模拟并发输入的动作顺序、剪贴板恢复和焦点变化，并启动 6 个
演示进程，交替测试正常完成和批量请求提交后关闭标准输入。真实应用消费粘贴内容的时机仍待实测。

## Manual acceptance checklist / 手动验收清单

For native macOS checks, run the AppKit baseline and record application outcomes separately for
each client. See [native desktop acceptance](./macos-desktop-acceptance.md).

macOS 实机测试请先运行 AppKit 基线，再为各客户端记录应用实际操作结果。见
[真实桌面验收](./macos-desktop-acceptance.md)。

Run each step for every target client and record pass, fail, or not applicable.

每个目标客户端都应逐项测试，并记录通过、失败或不适用。

1. Configure the server using an absolute executable path and start the client from a clean session.
2. Confirm the server connects and lists all 10 tools with usable argument schemas.
3. Call `get_system_info` and confirm the response is readable and does not contain protocol noise.
4. In `demo`, call `mouse_action`, `type_text`, and `press_hotkey`. Confirm planned arguments are returned and no live input is sent.
5. In a separate live macOS session with permission, call `take_screenshot` and confirm the image is actually visible to the agent, with metadata retained.
6. Call `get_ui_tree`, then `click_ref` for a harmless target in a disposable app. Confirm the target and result.
7. Trigger a known invalid request and confirm the client surfaces a useful tool error while the MCP session remains usable.
8. Restart the server and client, then repeat discovery and one tool call.

1. 使用绝对可执行文件路径配置服务，并从干净会话启动客户端。
2. 确认连接成功，且 10 个工具和参数 schema 均可用。
3. 调用 `get_system_info`，确认返回内容可读且 stdout 没有协议外噪声。
4. 使用 `demo` 调用 `mouse_action`、`type_text` 和 `press_hotkey`。确认返回拟执行参数且没有真实输入。
5. 在单独授权的 macOS 真实会话中调用 `take_screenshot`，确认 agent 实际能看到图像并保留元数据。
6. 调用 `get_ui_tree`，再对临时应用中的无害目标调用 `click_ref`，确认目标和结果。
7. 触发已知无效请求，确认客户端展示有用错误且 MCP 会话仍可继续使用。
8. 重启服务和客户端，再次验证工具发现和一次工具调用。

## Result record / 实测记录

Copy this block for each test run.

每次实测复制填写以下记录。

```text
Client and version:
OS and version:
Server revision:
Transport:
Steps passed / failed / N/A:
Screenshot visible to agent:
Observed limitations:
Evidence or log location:
Date:
```

## Milestone P0 exit criteria / P0 完成标准

- All four named clients have a completed compatibility record, including an explicit reason for any unsupported or untested item.
- The checklist is completed at least once per client for protocol discovery and dry-run calls.
- Screenshot rendering and live macOS actions are separately verified where available.
- Documentation distinguishes tested behavior from examples and platform fallback behavior.

- 四个指定客户端都有完整记录，未支持或未测试的项目也注明具体原因。
- 每个客户端至少完成一次协议发现与 dry-run 调用清单。
- 在可用环境中，截图显示与 macOS 实际操作分开验证。
- 文档明确区分已测试行为、配置示例和平台 fallback 行为。
