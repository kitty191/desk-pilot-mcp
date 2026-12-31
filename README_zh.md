[English](./README.md) | **简体中文**

# desk-pilot-mcp

[![CI](https://github.com/kitty191/desk-pilot-mcp/actions/workflows/ci.yml/badge.svg)](https://github.com/kitty191/desk-pilot-mcp/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)
[![Rust](https://img.shields.io/badge/Rust-2024%20Edition-orange.svg)](https://www.rust-lang.org/)
[![MCP](https://img.shields.io/badge/MCP-rmcp%203.x-green.svg)](https://modelcontextprotocol.io/)

高性能、零外部运行依赖的 **Rust Computer Use MCP Server**，原生支持 macOS 无障碍 UI 树、Retina 逻辑坐标对齐、可靠的中文/Unicode 输入以及确定性安全护栏。

提供面向 **CC Switch**、**Antigravity**、**Claude Code**、**Codex** 和 **DeepSeek Harness** 的 `stdio` MCP 配置示例。各客户端的端到端验证状态见[兼容性矩阵](./docs/client-compatibility.md)，跨客户端返回值和错误恢复契约见[工具契约](./docs/tool-contract.md)。

版本发布后，可从 [GitHub Releases](https://github.com/kitty191/desk-pilot-mcp/releases) 下载带版本号和 SHA-256 校验值的预编译程序。架构选择、安装步骤和平台支持边界见[安装指南](./docs/install.md)。

---

## 为什么选择 `desk-pilot-mcp`？

| 市面工具常见痛点 | `desk-pilot-mcp` 的工程解法 |
| :--- | :--- |
| **Retina 2x 屏幕点偏** | 所有对外坐标统一采用操作系统 **1x 逻辑点（Logical Points）**。`take_screenshot` 按 `--max-image-width`（默认 `1280px`）等比缩放并压缩为 JPEG/PNG，同时附带精确逻辑分辨率与缩放比元数据，严禁模型盲猜 2x 倍率。 |
| **纯看图猜像素慢且误差大** | **双引擎驱动**：`get_ui_tree` 原生遍历 macOS `AXUIElement` 控件树，自动过滤纯布局容器与不可见/零尺寸元素，返回不透明 `snapshot_id` 与会话单调递增引用（`@e1`、`@e2`…）；`click_ref` 支持 `ref_id` 与可选 `snapshot_id`，真实点击前实时复核应用、窗口、目标唯一身份、启用状态、可见性与坐标边界，拒绝过期或已移动目标而非盲点旧位置。 |
| **中文 / 表情 / 多行输入乱码** | `type_text`（默认 `mode: "auto"`）对纯单行 ASCII 直接键入；一旦检测到中文/CJK/Emoji/多行文本，自动走剪贴板流：**备份原剪贴板 → 写入文本 → 等待 30ms → `Cmd+V` → 等待 80ms → 尽力还原原剪贴板**。 |
| **自动化失控与隐私泄露风险** | **确定性安全护栏**：默认禁止在 `Keychain Access`（钥匙串访问）、`1Password`、`Bitwarden`、`Passwords`（密码）处于前台时执行键鼠写操作；内置**左上角 `(0..5, 0..5)` 物理急停**、屏幕边界拦截、动作冷却限流与 `--dry-run` 演练模式。 |
| **客户端测连通性一直红灯** | **Stdio 零污染铁律**：运行期间 `stdout` 严禁输出任何非 JSON-RPC 字节，全部日志强制写入 `stderr`（支持 `RUST_LOG`，默认 `warn`），完整支持 `initialize` → `notifications/initialized` → `ping` → `tools/list` → `tools/call`。 |
| **Python / Node 运行环境繁琐** | 编译为单一原生 Rust 二进制文件，毫秒级启动，无需安装 Python、Node.js、uv 或 Electron 依赖。 |

---

## 系统架构

```text
+-------------------------------------------------------------------------+
|   MCP 客户端：CC Switch / Antigravity / Claude Code / Codex / Harness   |
+------------------------------------+------------------------------------+
                                     |
                    stdio JSON-RPC 2.0（stdout 仅输出协议报文）
                    诊断日志 -> stderr（RUST_LOG=warn|info|debug）
                                     v
+-------------------------------------------------------------------------+
|                     desk-pilot-mcp（单文件 Rust 二进制）                 |
|                                                                         |
|  +-------------------------------------------------------------------+  |
|  |     rmcp 3.x ServerHandler 与工具路由（10 个强类型 Schema 工具）   |  |
|  +---------------------------------+---------------------------------+  |
|                                    v                                    |
|  +-------------------------------------------------------------------+  |
|  |                         确定性安全护栏                             |  |
|  |   [敏感应用黑名单]   [左上角物理急停]   [屏幕越界校验]   [限流冷却]  |  |
|  +-----------------+-------------------------------+-----------------+  |
|                    |                               |                    |
|        +-----------v-----------+       +-----------v-----------+        |
|        |    无障碍 UI 树引擎    |       |    视觉与键鼠输入引擎  |        |
|        |  - AXUIElement 遍历   |       |  - Retina 1x 逻辑坐标 |        |
|        |  - 深度/节点数裁剪    |       |  - 自适应 JPEG/PNG    |        |
|        |  - @eN/snapshot_id   |       |  - 中文无损剪贴板粘贴 |        |
|        +-----------+-----------+       +-----------+-----------+        |
|                    +---------------+---------------+                    |
|                                    v                                    |
|  +-------------------------------------------------------------------+  |
|  |                     PlatformBackend 跨平台抽象                     |  |
|  |  macOS：CoreGraphics + ApplicationServices + arboard + screencap  |  |
|  |  Linux / Windows：优雅降级实现（支持三平台 CI 编译与 --dry-run）    |  |
|  +-------------------------------------------------------------------+  |
+-------------------------------------------------------------------------+
```

---

## 快速开始

### 1. 下载或编译发布版单文件二进制

版本发布后，也可以从 [GitHub Releases](https://github.com/kitty191/desk-pilot-mcp/releases) 下载预编译包。请按[安装指南](./docs/install.md)选择平台并校验 SHA-256。

```bash
git clone https://github.com/kitty191/desk-pilot-mcp.git
cd desk-pilot-mcp
cargo build --release --locked
```

编译完成后的单文件二进制路径为：

```bash
./target/release/desk-pilot-mcp
```

### 2. 验证安装并预览客户端配置

```sh
./target/release/desk-pilot-mcp self-test --json
./target/release/desk-pilot-mcp config dsh
./target/release/desk-pilot-mcp config antigravity
```

请在程序的最终安装位置运行。自检仅使用模拟桌面，`config` 默认输出演示配置，不会改动客户端文件。
还可选择 `codex`、`claude-code`、`cc-switch` 或 `json`。三种模式的区别和接入步骤见[首次连接](./docs/install.md#first-connection--首次连接)。

### 3. 运行环境与权限自检（`doctor`）

```bash
./target/release/desk-pilot-mcp doctor
# 输出结构化 JSON 体检报告：
./target/release/desk-pilot-mcp doctor --json
```

`doctor` 会在 macOS 上精准调用 `AXIsProcessTrusted()` 与 `CGPreflightScreenCaptureAccess()` 检测两项系统权限，打印所有显示器的逻辑分辨率与 Retina 缩放比；权限齐全时退出码为 `0`，缺失时退出码为 `1`（绝不阻塞挂起）。

#### macOS 权限配置指引

如 `doctor` 提示权限缺失，请打开 **系统设置 → 隐私与安全性**：

1. **辅助功能**（`系统设置 → 隐私与安全性 → 辅助功能`）
2. **录屏与系统录音**（`系统设置 → 隐私与安全性 → 录屏与系统录音`）

> **重要提示：** 请务必将上述权限授予**启动 `desk-pilot-mcp` 的宿主程序**（例如 `Terminal`、`iTerm2`、`CC Switch`、`Antigravity`、`Claude Code` 或 `Codex`），勾选授权后重启该宿主程序即可生效。

---

## CLI 子命令与参数说明

直接运行 `desk-pilot-mcp`（省略子命令）即默认进入 `stdio` MCP 服务模式，方便在客户端里直接填写二进制绝对路径。

```text
desk-pilot-mcp [OPTIONS] [COMMAND]

子命令：
  serve     启动 stdio MCP 服务（省略子命令时的默认行为）
  demo      使用内存模拟桌面验证 MCP 工具和图片传输，不读取或控制真实桌面
  self-test 通过 stdio 自动验证模拟桌面并退出，可选 --json
  config    输出客户端配置片段，默认使用 --mode demo
  doctor    检测系统权限、显示器分辨率、Retina 缩放比例与就绪状态
  version   打印版本号并退出

serve 选项：
  --dry-run                演练模式：拦截一切真实键鼠输入，返回拟执行动作 JSON
  --max-image-width <PX>   截图最大输出宽度（像素，默认 1280）
  --block-app <APP_NAME>   追加禁止自动操作的应用名（可重复传参）
  --disable-failsafe       关闭左上角 (0..5, 0..5) 物理急停（默认开启）
  --allow-sensitive        关闭默认敏感应用黑名单（默认开启拦截）
```

---

## 10 个核心 MCP 工具一览

| 工具名 | 类型 | 核心参数 | 功能说明 |
| :--- | :--- | :--- | :--- |
| `get_system_info` | 只读 | *(无)* | 返回操作系统、所有显示器列表（ID、逻辑宽高、Retina 缩放比、是否主屏）、当前鼠标坐标、前台应用及权限状态。 |
| `list_windows` | 只读 | `window_title?` | 列出当前可见窗口（`window_id`、`app_name`、`pid`、`title`、`bounds`、`is_minimized`、`is_frontmost`）。 |
| `focus_app` | 操作 | `app_name`、`launch_if_closed?`、`window_title?` | 切换前台焦点到指定应用，可指定已运行应用的唯一窗口标题，也可仅按应用名启动。 |
| `get_ui_tree` | 只读 | `app_name?`、`window_title?`、`max_depth?`(8)、`max_nodes?`(150) | 通过无障碍接口遍历当前/指定应用可交互控件，过滤纯容器与不可见元素，返回不透明 `snapshot_id` 与会话单调递增的 `@eN` 引用（不再固定从 `@e1` 开始）。 |
| `click_ref` | 操作 | `ref_id`、`snapshot_id?`、`button?`(`left`/`right`)、`clicks?`(`1`/`2`) | 按最新 `get_ui_tree` 快照的 `@eN`（及可选 `snapshot_id`）点击目标；真实点击前实时复核应用、窗口、身份、启用状态、可见性与边界，兼容省略 `snapshot_id` 的旧客户端。引用生命周期与错误码（`snapshot_mismatch`、`target_changed`、`element_disabled`）详见[工具契约](./docs/tool-contract.md)。 |
| `take_screenshot` | 只读 | `app_name?`、`window_title?`、`region?`(`{x,y,w,h}`)、`max_width?`、`format?`(`jpeg`/`png`) | 截取主屏、指定区域或应用主窗口，返回 MCP 原生图片块 + 逻辑坐标元数据。 |
| `mouse_action` | 操作 | `action`(`move`/`click`/`double_click`/`right_click`/`drag`)、`x`、`y`、`end_x?`、`end_y?` | 使用 1x 逻辑屏幕坐标执行移动、单击、双击、右键、拖拽，执行前自动做越界与安全检查。 |
| `scroll` | 操作 | `x`、`y`、`delta_x`、`delta_y`、`app_name?`、`window_title?`、`snapshot_id?` | 按逻辑坐标滚动。传入限定标题的快照后，服务可先恢复快照绑定的目标窗口。 |
| `type_text` | 操作 | `text`、`mode?`(`auto`/`clipboard`/`direct`)、`press_enter?`、`app_name?`、`window_title?` | 支持中英文/Emoji/多行文本输入（可选先尝试将目标应用置于前台）；`auto` 模式下中文与多行自动走剪贴板粘贴，并返回剪贴板是否恢复。 |
| `press_hotkey` | 操作 | `keys: string[]`、`app_name?`、`window_title?` | 触发组合键（如 `["cmd", "shift", "4"]`），可选先尝试将目标应用置于前台；自动规范化修饰键别名（`command`/`meta`/`super` → `cmd`、`option` → `alt`、`control` → `ctrl`）并拦截非法按键。 |

---

## 各大客户端接入配置指南

请将下方配置中的 `/ABSOLUTE/PATH/TO/desk-pilot-mcp/target/release/desk-pilot-mcp` 替换为你本机编译后的真实绝对路径。

**首次测试** 建议用独立服务名和 `["demo"]` 替换以下示例的 `["serve"]`。演示模式使用静态模拟桌面，所有输入只返回计划。普通 `serve --dry-run` 仍可读取真实窗口、UI 树与截图。详见[隔离测试](./docs/client-compatibility.md)。

### CC Switch

在 CC Switch 中新增一个 `stdio` 类型的 MCP 服务：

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

在 Antigravity 的 MCP 配置文件（`mcp_config.json`）中加入：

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

方式一：命令行一键添加：

```bash
claude mcp add desk-pilot -- /ABSOLUTE/PATH/TO/desk-pilot-mcp/target/release/desk-pilot-mcp serve
```

方式二：在 `.mcp.json` 或 `~/.claude.json` 中配置：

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

在 `~/.codex/config.toml` 中添加：

```toml
[mcp_servers.desk-pilot]
command = "/ABSOLUTE/PATH/TO/desk-pilot-mcp/target/release/desk-pilot-mcp"
args = ["serve"]
```

### DeepSeek Harness

若已通过 npm 安装 DSH，可直接运行[隔离测试](./docs/client-compatibility.md)，复用已有的 MCP 客户端包，无需修改 profile。

如需在 DSH 中试用，请复制 [Cordis patch](./examples/dsh.cordis.patch.yml) 到临时目录，将 `command` 换成本项目新编译的可执行文件绝对路径。确认所选 profile 提供 [DSH MCP 客户端](https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/mcp/mcp-client/README.md)，并确保示例中的服务名与已有配置不冲突。

```sh
dsh web --patch /absolute/path/to/copied.cordis.patch.yml
```

该命令会启动 web profile，可能刷新 DSH 生成的配置。下次启动省略 `--patch` 即可。示例的 `mcp__desk_pilot_demo__` 工具只访问模拟桌面。

---

## 本地开发与自动化测试

```bash
# 代码格式检查、Clippy 零警告检查、全量单元测试与 Stdio JSON-RPC 端到端测试
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

---

## 开源协议

本项目基于 [MIT License](./LICENSE) 开源。
