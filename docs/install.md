# Install desk-pilot-mcp / 安装 desk-pilot-mcp

After a release is published, download its versioned archive from
[GitHub Releases](https://github.com/kitty191/desk-pilot-mcp/releases). Each release provides an
executable, bilingual READMEs, install and contract docs, and the MIT license in one archive,
plus `SHA256SUMS`. Release assets are unsigned and are not macOS-notarized.

版本发布后，可从 [GitHub Releases](https://github.com/kitty191/desk-pilot-mcp/releases) 下载带版本号的
压缩包。每个包包含程序、README 和 MIT 许可证，Release 另提供 `SHA256SUMS`。发布包没有代码签名，
也未经过 macOS 公证。

## Choose a build / 选择版本

| System / 系统 | Archive suffix / 压缩包后缀 | Support / 支持 |
|---|---|---|
| macOS Apple Silicon | `aarch64-apple-darwin.tar.gz` | Native accessibility and input |
| macOS Intel | `x86_64-apple-darwin.tar.gz` | Native accessibility and input |
| Linux x86-64 | `x86_64-unknown-linux-gnu.tar.gz` | Ubuntu 22.04 baseline; MCP protocol and isolated `demo` only |
| Linux ARM64 | `aarch64-unknown-linux-gnu.tar.gz` | Ubuntu 22.04 baseline; MCP protocol and isolated `demo` only |
| Windows x86-64 | `x86_64-pc-windows-msvc.zip` | MCP protocol and isolated `demo`; no native desktop control |

This is not a Windows ARM build. Linux and Windows currently compile a fallback backend.
`serve --dry-run` on those platforms must not be treated as live desktop automation.

Linux GNU 构建的基线为 Ubuntu 22.04。当前没有 Windows ARM 包。Linux 和 Windows 编译的是 fallback 后端。`serve --dry-run` 可用于协议演练，
不代表支持真实桌面自动化。

## macOS and Linux / macOS 与 Linux

Replace the example version and target with the exact asset suffix shown on the release page.
The commands below verify the downloaded archive against the release checksum before extracting it.
This detects corruption but is not a cryptographic publisher signature.

将示例版本号与 target 换成 Release 页面上实际提供的后缀。以下命令会先校验压缩包，再解压。
摘要可以发现文件损坏，但不等同于发布者数字签名。

```sh
(
set -e
VERSION=v0.1.0
TARGET=aarch64-apple-darwin
ASSET="desk-pilot-mcp-${VERSION}-${TARGET}.tar.gz"
BASE="https://github.com/kitty191/desk-pilot-mcp/releases/download/${VERSION}"
curl -fL -o "${ASSET}" "${BASE}/${ASSET}"
curl -fL -o SHA256SUMS "${BASE}/SHA256SUMS"
grep -F "  ${ASSET}" SHA256SUMS | shasum -a 256 -c -
INSTALL="$HOME/.local/desk-pilot-mcp/${VERSION}"
mkdir -p "$INSTALL"
tar -xzf "${ASSET}" -C "$INSTALL"
"$INSTALL/desk-pilot-mcp" version
"$INSTALL/desk-pilot-mcp" self-test --json
)
```

For Linux use `x86_64-unknown-linux-gnu` or `aarch64-unknown-linux-gnu`. macOS may block an
unsigned, quarantined binary. Do not bypass Gatekeeper for an untrusted download. Use a source
build or an organization-approved signing process if macOS refuses to launch it.

Linux 请选 `x86_64-unknown-linux-gnu` 或 `aarch64-unknown-linux-gnu`。macOS 可能阻止运行未签名且带
隔离属性的程序。不要对不可信下载绕过 Gatekeeper。若系统拒绝启动，请从源码编译或使用组织批准的签名流程。

## Windows / Windows 安装

Run PowerShell in a temporary download directory. Replace the version with a published release tag.

在临时下载目录运行 PowerShell，并将版本替换为已发布的 tag。

```powershell
$Version = "v0.1.0"
$Target = "x86_64-pc-windows-msvc"
$Asset = "desk-pilot-mcp-$Version-$Target.zip"
$Base = "https://github.com/kitty191/desk-pilot-mcp/releases/download/$Version"
Invoke-WebRequest "$Base/$Asset" -OutFile $Asset
Invoke-WebRequest "$Base/SHA256SUMS" -OutFile SHA256SUMS
$Expected = (Select-String -Path SHA256SUMS -Pattern ([regex]::Escape($Asset))).Line.Split(" ")[0]
$Actual = (Get-FileHash $Asset -Algorithm SHA256).Hash.ToLowerInvariant()
if ($Actual -ne $Expected) { throw "SHA-256 mismatch for $Asset" }
$Install = "$env:LOCALAPPDATA\Programs\desk-pilot-mcp"
New-Item -ItemType Directory -Force $Install | Out-Null
Expand-Archive -Force $Asset $Install
& "$Install\desk-pilot-mcp.exe" version
& "$Install\desk-pilot-mcp.exe" self-test --json
```

Windows packages are not Authenticode-signed. SmartScreen or organizational policy can warn or
block them. Verify the checksum and follow local software policy.

Windows 包没有 Authenticode 签名。SmartScreen 或组织策略可能发出警告或阻止运行。请校验摘要并遵守本机软件策略。

## First connection / 首次连接

Run the installed binary from its permanent location. A bare `demo` waits for an MCP
client on stdin. Use `self-test` for a standalone check that exits automatically.

请在固定安装位置运行程序。直接运行 `demo` 会等待客户端从标准输入发送请求。独立验证请用
`self-test`，它会自动完成检查并退出。

```sh
BIN=/absolute/path/to/desk-pilot-mcp
"$BIN" self-test --json
"$BIN" config dsh
"$BIN" config antigravity
"$BIN" config codex
"$BIN" config claude-code
"$BIN" config cc-switch
"$BIN" config json
```

In PowerShell use `& "$Install\desk-pilot-mcp.exe" config codex`, substituting the desired client.
`self-test --json` returns one report. Expect `ok: true`, 10 tools, PNG and JPEG, and exit code 0.
On failure inspect `error` (exit 1). The 20-second check launches only a local demo child.
It cannot verify agent rendering or host permissions. Use `doctor --json` separately on macOS.

PowerShell 可运行 `& "$Install\desk-pilot-mcp.exe" config codex`，按需替换客户端。
自检只启动本地模拟子进程，限时 20 秒。成功时 JSON 包含 `ok: true`、10 个工具及 PNG 和 JPEG，
退出码为 0。失败时退出码为 1，请查看 `error`。自检无法验证模型识图或宿主权限，
macOS 原生权限请另用 `doctor --json` 检查。

| Client / 客户端 | How to use the printed snippet / 片段用法 |
|---|---|
| DeepSeek Harness | Save as a separate Cordis YAML patch for a test profile. / 另存为独立的 Cordis YAML 补丁，在测试 profile 中使用。 |
| Codex | Add the printed TOML table once. / 添加输出的 TOML 表，避免重复定义。 |
| Antigravity, Claude Code, CC Switch, JSON | Merge the named entry under `mcpServers`. / 只合并 `mcpServers` 下的服务项，保留已有服务。 |

`config` prints to stdout only. Check for name conflicts before merging. Regenerate the snippet
if you move the binary. Start a fresh client session, select `desk_pilot_demo` and ask it to call
`get_system_info` and `get_ui_tree`. Expect `DemoApp`, `dry_run: true` and a Submit button at
(250, 320). A `click_ref` using its ref and snapshot should return that planned point.
Use `take_screenshot` to check that the client actually shows an orange button.

`config` 仅输出到终端。合并前请检查服务名是否冲突，移动程序后需重新生成配置。新开客户端会话，
选择 `desk_pilot_demo` 并调用 `get_system_info` 和 `get_ui_tree`。应看到 `DemoApp`、
`dry_run: true` 和中心位于 (250, 320) 的 Submit 按钮。携带对应引用和快照调用 `click_ref`
应返回该计划坐标。再用 `take_screenshot` 确认客户端确实显示了橙色按钮。

If a newly configured server is missing in Antigravity Desktop, quit and reopen Antigravity.
On Desktop 2.43.1, reloading the window and starting a new conversation left the previous
server list in use. Check the MCP server list under Plugins → Installed after reopening.

如果 Antigravity 桌面端未显示新增服务，请完全退出并重新打开。2.43.1 的实测中，
刷新窗口和新开对话仍使用旧服务列表。重新打开后，在「插件 → 已安装」中确认 MCP 服务。

If a client still exposes an older tool schema after an upgrade, check the executable path in
that client's configuration. Run `self-test --json` using that exact path, then use the latest
build's absolute path in the entry and restart the client. For example, the current `click_ref`
schema includes the optional `snapshot_id` field.

升级后若客户端仍显示旧工具参数，请检查该客户端配置里的程序路径。用该路径执行
`self-test --json`，将配置指向最新构建的绝对路径后重启客户端。当前 `click_ref`
的参数中包含可选的 `snapshot_id`。

| `config <client> --mode` | Service / 服务 | Effect / 行为 |
|---|---|---|
| `demo` (default / 默认) | `desk_pilot_demo` | Synthetic data only / 只读模拟数据，不接触真实桌面 |
| `dry-run` | `desk_pilot_dry_run` | Can read real macOS windows, UI and screenshots, input is simulated / 可读取 macOS 真实界面和截图，仅模拟输入 |
| `live` | `desk_pilot_live` | Real input enabled, macOS only / 可发送真实输入，仅 macOS 可生成 |

For macOS live use, grant Accessibility and Screen Recording to the host application that starts
the server, restart that host, and rerun `doctor --json`. Keep the default sensitive-app block
and corner failsafe enabled. Remove `--dry-run` only after a harmless target has been checked.
See the client-specific examples in [README.md](../README.md) and [README_zh.md](../README_zh.md).

macOS 实际操作前，将辅助功能与录屏权限授予启动服务的宿主应用，重启宿主后再次运行
`doctor --json`。保持默认敏感应用拦截和角落急停开启。确认无害目标后再移除 `--dry-run`。
客户端配置示例见[英文 README](../README.md)和[中文 README](../README_zh.md)。

## Build from source / 从源码编译

When a release does not provide your architecture, install Rust stable and build on the target OS.
macOS release targets include Intel and Apple Silicon. Non-macOS source builds still use
the fallback backend.

若 Release 没有提供你的架构，请安装 Rust stable 并在目标系统编译。macOS 发布包分别适用于 Intel
和 Apple Silicon。非 macOS 源码构建仍使用 fallback 后端。

```sh
git clone https://github.com/kitty191/desk-pilot-mcp.git
cd desk-pilot-mcp
cargo build --release --locked
./target/release/desk-pilot-mcp self-test --json
```

## Versioned release contents / 版本化发布内容

In GitHub Actions, run the Release workflow manually with the Cargo version tag as its input
to build and smoke-test all five archives. The run provides the archives and `SHA256SUMS` as
actions artifacts. Public releases are created by pushing a version tag.

可在 GitHub Actions 手动运行 Release 工作流，将 Cargo 版本标签填入参数，构建并冒烟测试五种
归档。从该次运行的 artifacts 下载归档及 `SHA256SUMS`。推送版本 tag 后才会公开发布。

A tag matching the Cargo package version, such as `v0.1.0`, starts native CI builds for every
listed target. CI extracts each archive, checks its files, runs the installed self-test and
uses an independent Node client to verify discovery and a demo call. GitHub publishes all five archives with generated release
notes and SHA-256 checksums only after every build succeeds. No release is produced from an
untagged push. Publishing a version tag is a separate release action and is not performed by a
normal branch push.

tag 必须与 Cargo 包版本一致，例如 `v0.1.0`。推送 tag 后，CI 会在各目标 runner 上构建五种平台包，
逐包解压、检查文件、运行内置自检，再用独立 Node 客户端验证工具发现与模拟调用。只有全部构建通过后，
GitHub 才会发布带自动说明和 SHA-256 摘要的 Release。创建版本 tag 是单独的发布动作，普通分支推送
不会发布版本。
