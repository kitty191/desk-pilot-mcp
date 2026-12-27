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

## Compatibility matrix / 兼容性矩阵

| Client / 客户端 | Setup example / 配置示例 | Protocol smoke test / 协议冒烟 | Screenshot image / 截图图像 | macOS live actions / macOS 实际操作 |
|---|---:|---:|---:|---:|
| DeepSeek Harness (DSH) | Documented / 已提供 | Not verified / 未验证 | Not verified / 未验证 | Not verified / 未验证 |
| Antigravity | Documented / 已提供 | Not verified / 未验证 | Not verified / 未验证 | Not verified / 未验证 |
| OpenAI Codex | Documented / 已提供 | Partial / 部分验证 | Not verified / 未验证 | Not verified / 未验证 |
| Claude Code | Documented / 已提供 | Not verified / 未验证 | Not verified / 未验证 | Not verified / 未验证 |
| Generic MCP stdio client | N/A | Verified by repository E2E tests / 仓库端到端测试已验证 | Covered by server unit test, client rendering not verified / 服务端单测覆盖，客户端显示未验证 | Not verified by client / 未做客户端实测 |

“Verified / 已验证” requires a recorded client version, OS version, server revision, test result, and any observed limitations. Do not promote a client row based only on a successful handshake or a configuration snippet.

某项标记为“已验证”时，必须记录客户端版本、操作系统版本、服务端 revision、测试结果和限制。仅握手成功或存在配置片段不足以将客户端标记为已验证。

The DSH patch is valid YAML and was accepted by the DSH 0.3.0-rc.5 profile composition command. This validates patch parsing only. The MCP child startup, tool registration, screenshot delivery, and live actions remain unverified.

DSH patch 已通过 DSH 0.3.0-rc.5 profile composition 命令解析。这只验证了 patch 格式。MCP 子进程启动、工具注册、截图传递和实际桌面操作仍未验证。

In the connected Codex session, the server's tools were discoverable, `get_system_info` returned structured JSON, and `get_ui_tree` surfaced the expected Accessibility-permission error. That session used a separately installed v0.1.0 binary rather than this checkout's revision. It does not verify screenshot rendering or live actions, so Codex remains partial.

当前连接的 Codex 会话能够发现服务工具，`get_system_info` 返回了结构化 JSON，`get_ui_tree` 也清楚报告了预期的辅助功能权限错误。但该会话运行的是单独安装的 v0.1.0 二进制，并非本工作区 revision，因此不能视为本次源码的完整验证。截图显示和实际操作仍未验证，所以 Codex 当前标记为部分验证。

## Manual acceptance checklist / 手动验收清单

Run each step for every target client and record pass, fail, or not applicable.

每个目标客户端都应逐项测试，并记录通过、失败或不适用。

1. Configure the server using an absolute executable path and start the client from a clean session.
2. Confirm the server connects and lists all 10 tools with usable argument schemas.
3. Call `get_system_info` and confirm the response is readable and does not contain protocol noise.
4. In `--dry-run`, call `mouse_action`, `type_text`, and `press_hotkey`. Confirm planned arguments are returned and no live input is sent.
5. On macOS with required permissions, call `take_screenshot` and confirm the image is actually visible to the agent, with metadata retained.
6. Call `get_ui_tree`, then `click_ref` for a harmless target in a disposable app. Confirm the target and result.
7. Trigger a known invalid request and confirm the client surfaces a useful tool error while the MCP session remains usable.
8. Restart the server and client, then repeat discovery and one tool call.

1. 使用绝对可执行文件路径配置服务，并从干净会话启动客户端。
2. 确认连接成功，且 10 个工具和参数 schema 均可用。
3. 调用 `get_system_info`，确认返回内容可读且 stdout 没有协议外噪声。
4. 使用 `--dry-run` 调用 `mouse_action`、`type_text` 和 `press_hotkey`。确认返回拟执行参数且没有真实输入。
5. 在 macOS 并授予所需权限后调用 `take_screenshot`，确认 agent 实际能看到图像并保留元数据。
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
