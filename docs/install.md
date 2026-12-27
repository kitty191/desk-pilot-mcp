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
VERSION=v0.1.0
TARGET=aarch64-apple-darwin
ASSET="desk-pilot-mcp-${VERSION}-${TARGET}.tar.gz"
BASE="https://github.com/kitty191/desk-pilot-mcp/releases/download/${VERSION}"
curl -fL -o "${ASSET}" "${BASE}/${ASSET}"
curl -fL -o SHA256SUMS "${BASE}/SHA256SUMS"
grep -F "  ${ASSET}" SHA256SUMS | shasum -a 256 -c -
mkdir -p "$HOME/.local/bin"
tar -xzf "${ASSET}" -C "$HOME/.local/bin"
"$HOME/.local/bin/desk-pilot-mcp" version
"$HOME/.local/bin/desk-pilot-mcp" doctor --json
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
& "$Install\desk-pilot-mcp.exe" doctor --json
```

Windows packages are not Authenticode-signed. SmartScreen or organizational policy can warn or
block them. Verify the checksum and follow local software policy.

Windows 包没有 Authenticode 签名。SmartScreen 或组织策略可能发出警告或阻止运行。请校验摘要并遵守本机软件策略。

## First connection / 首次连接

Before registering the server in an agent, run the isolated desktop:

在 agent 中注册前，先运行隔离模拟桌面：

```sh
/absolute/path/to/desk-pilot-mcp demo
```

Use the agent's MCP server settings with the absolute executable path and arguments `["demo"]`.
Call `get_system_info`, `get_ui_tree` and `take_screenshot`. The demo is synthetic and never
reads or controls the real desktop. Then change the arguments to `["serve", "--dry-run"]` to
check permissions and inspect the real screen without sending mutating input. This mode still
reads live windows, accessibility content and screenshots.

在 agent 的 MCP 设置中填写程序绝对路径，参数使用 `["demo"]`。调用 `get_system_info`、`get_ui_tree`
和 `take_screenshot`。演示数据是合成的，不读取或控制真实桌面。随后可将参数改为
`["serve", "--dry-run"]`，检查权限并观察真实屏幕，但不发送写操作。该模式仍会读取真实窗口、无障碍内容和截图。

For macOS live use, grant Accessibility and Screen Recording to the host application that starts
the server, restart that host, and rerun `doctor --json`. Keep the default sensitive-app block
and corner failsafe enabled. Remove `--dry-run` only after a harmless target has been checked.
See the client-specific examples in [README.md](../README.md) and [README_zh.md](../README_zh.md).

macOS 实际操作前，将辅助功能与录屏权限授予启动服务的宿主应用，重启宿主后再次运行
`doctor --json`。保持默认敏感应用拦截和角落急停开启。确认无害目标后再移除 `--dry-run`。
客户端配置示例见[英文 README](../README.md)和[中文 README](../README_zh.md)。

## Build from source / 从源码编译

When a release does not provide your architecture, install Rust stable and build on the target OS.
macOS release packages are tested for Intel and Apple Silicon. Non-macOS source builds still use
the fallback backend.

若 Release 没有提供你的架构，请安装 Rust stable 并在目标系统编译。macOS 发布包分别适用于 Intel
和 Apple Silicon。非 macOS 源码构建仍使用 fallback 后端。

```sh
git clone https://github.com/kitty191/desk-pilot-mcp.git
cd desk-pilot-mcp
cargo build --release --locked
./target/release/desk-pilot-mcp doctor --json
```

## Versioned release contents / 版本化发布内容

A tag matching the Cargo package version, such as `v0.1.0`, starts native CI builds for every
listed target. Each packaged binary is smoke-tested with MCP initialization, 10-tool discovery
and a synthetic `get_system_info` call. GitHub publishes all five archives with generated release
notes and SHA-256 checksums only after every build succeeds. No release is produced from an
untagged push. Publishing a version tag is a separate release action and is not performed by a
normal branch push.

tag 必须与 Cargo 包版本一致，例如 `v0.1.0`。推送 tag 后，CI 会在各目标 runner 上构建五种平台包，
并对每个二进制执行 MCP 握手、10 个工具发现与合成 `get_system_info` 调用。只有全部构建通过后，
GitHub 才会发布带自动说明和 SHA-256 摘要的 Release。创建版本 tag 是单独的发布动作，普通分支推送
不会发布版本。
