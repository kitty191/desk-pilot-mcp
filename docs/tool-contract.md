# MCP Tool Contract / MCP 工具契约

This document describes the stable behavior shared by all MCP clients. The server uses `stdio`
JSON-RPC, and every successful tool result is returned as both a JSON text block and
`structuredContent`. Screenshot results put the `image` block first and JSON metadata last.

本文定义所有 MCP 客户端共享的稳定行为。服务使用 `stdio` JSON-RPC。成功工具结果同时提供
JSON 文本块和 `structuredContent`。截图结果把 `image` 块放在前面，把 JSON 元数据放在最后。

## Recommended workflow / 推荐工作流

1. Call `get_system_info` when the desktop state or display geometry is unknown.
2. Call `list_windows` to confirm the target. Use `focus_app` only when a focus change is needed.
3. Call `get_ui_tree`, verify the intended title and role, then use `click_ref` for supported controls.
4. Use `take_screenshot` for visual context. Convert image coordinates with `origin_x + image /
   effective_scale_x/y`. If the client cannot render image blocks, use the UI tree or stop.
5. After every mutation, inspect the returned fields or refresh the UI before another action.

1. 当桌面状态或显示器几何信息未知时，先调用 `get_system_info`。
2. 用 `list_windows` 确认目标。只有确实需要切换前台时才调用 `focus_app`。
3. 调用 `get_ui_tree`，核对目标的标题和角色，再优先使用 `click_ref` 操作支持的控件。
4. 用 `take_screenshot` 获取视觉上下文。按 `origin_x + image / effective_scale_x/y` 换算图像坐标。
   如果客户端不能渲染图片，就使用 UI 树或停止操作，不要猜坐标。
5. 每次写操作后检查返回值或刷新 UI，再发起下一步动作。

`@eN` refs belong to the most recent UI snapshot. Refresh `get_ui_tree` after focus, navigation,
layout changes, or a stale reference error. `app_name` is a focus attempt for that action and does
not promise permanent focus.

`@eN` 引用只属于最近一次 UI 快照。切换前台、导航、布局变化或引用失效后，必须重新调用
`get_ui_tree`。`app_name` 只保证尝试为当前动作切换前台，不保证之后一直保持前台。

## Result and error shape / 返回值与错误结构

Mutation successes include `dry_run` and `action`. Live mutations additionally report the action
result such as `ok`, `clicked`, or `focused`. `type_text` reports whether the clipboard was restored
with `clipboard_restored`. Restoration is best effort.

写操作成功结果包含 `dry_run` 和 `action`。真实写操作还会报告 `ok`、`clicked` 或 `focused` 等
动作结果。`type_text` 用 `clipboard_restored` 报告剪贴板是否已恢复，该恢复是尽力而为。

Tool-level failures keep the MCP session alive and return an error object with three stable fields.

工具级失败不会关闭 MCP 会话，并返回三个稳定字段。

```json
{
  "code": "snapshot_expired",
  "message": "...",
  "next_step": "Refresh get_ui_tree and select the intended control again."
}
```

Common codes include `invalid_arguments`, `permission_denied`, `blocked_app`, `failsafe_triggered`,
`rate_limited`, `out_of_bounds`, `no_snapshot`, `snapshot_expired`, `ref_not_found`,
`target_not_found`, `unsupported_platform`, and `safety_state_unknown`. Follow `next_step` and do
not disable policy or retry a mutation blindly.

常见错误码包括 `invalid_arguments`、`permission_denied`、`blocked_app`、`failsafe_triggered`、
`rate_limited`、`out_of_bounds`、`no_snapshot`、`snapshot_expired`、`ref_not_found`、
`target_not_found`、`unsupported_platform` 和 `safety_state_unknown`。应遵循 `next_step`，不要关闭
安全策略，也不要盲目重试写操作。

## Compatibility and migration / 兼容性与迁移

- Unknown object fields are rejected. This catches client-side typos such as `appname`.
- `max_depth` is `1..=20`, `max_nodes` is `1..=500`, and `clicks` is `1` or `2`.
- A screenshot request cannot specify both `app_name` and `region`.
- A drag requires both `end_x` and `end_y`. Other actions reject `end_x` or `end_y` instead of
  silently ignoring coordinates.
- `demo` is a synthetic, isolated desktop and never sends real input. `serve --dry-run` blocks
  mutations but may still read the real desktop.

- 所有对象中的未知字段都会被拒绝，可以发现 `appname` 这类客户端拼写错误。
- `max_depth` 范围是 `1..=20`，`max_nodes` 范围是 `1..=500`，`clicks` 只能是 `1` 或 `2`。
- 截图请求不能同时指定 `app_name` 和 `region`。
- 拖拽必须同时提供 `end_x` 和 `end_y`。其他动作不会静默接受错误的拖拽参数形状。
- `demo` 使用隔离的模拟桌面，永远不会发送真实输入。`serve --dry-run` 会拦截写操作，但仍可能
  读取真实桌面。
