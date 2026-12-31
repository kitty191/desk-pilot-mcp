# MCP Tool Contract / MCP 工具契约

This document describes the stable behavior shared by all MCP clients. The server uses `stdio`
JSON-RPC, and every successful tool result is returned as both a JSON text block and
`structuredContent`. Screenshot results put the `image` block first and JSON metadata last.

本文定义所有 MCP 客户端共享的稳定行为。服务使用 `stdio` JSON-RPC。成功工具结果同时提供
JSON 文本块和 `structuredContent`。截图结果把 `image` 块放在前面，把 JSON 元数据放在最后。

## Recommended workflow / 推荐工作流

1. Call `get_system_info` when the desktop state or display geometry is unknown.
2. Call `list_windows` to confirm the target. Use `focus_app` only when a focus change is needed.
3. Call `get_ui_tree`, verify the intended control's role and label, record `snapshot_id` and
   `ref_id`, then call `click_ref` (passing `snapshot_id` when supported).
4. Use `take_screenshot` for visual context. Convert image coordinates with `origin_x + image /
   effective_scale_x/y`. If the client cannot render image blocks, use the UI tree or stop.
5. After every mutation, inspect the returned fields or refresh the UI before another action.

1. 当桌面状态或显示器几何信息未知时，先调用 `get_system_info`。
2. 用 `list_windows` 确认目标。只有确实需要切换前台时才调用 `focus_app`。
3. 调用 `get_ui_tree`，核对目标控件的角色和标签，记录 `snapshot_id` 和 `ref_id`，再优先使用
   `click_ref`（建议同时传入 `snapshot_id`）。
4. 用 `take_screenshot` 获取视觉上下文。按 `origin_x + image / effective_scale_x/y` 换算图像坐标。
   如果客户端不能渲染图片，就使用 UI 树或停止操作，不要猜坐标。
5. 每次写操作后检查返回值或刷新 UI，再发起下一步动作。

## Restrict reads to an expected window / 限定读取窗口

- `list_windows` accepts an optional `window_title` and returns only entries whose reported title matches exactly, including case.
- Pass `app_name` and `window_title` together to `get_ui_tree` or `take_screenshot`. On macOS, the app's focused window, or its main window when there is no focused window, must have that exact Accessibility title. A scoped screenshot also requires a unique visible WindowServer match by title, bounds and app process.
- If the server cannot verify the window, `window_not_confirmed` carries no tree or image. Bring the intended window forward and retry with its exact title. Include the title on each read you want to restrict.
- Pass `roles` to `get_ui_tree` to return only the normalized roles you need. In Finder icon view, `roles: ["FileItem"]` returns file and folder icons. Each reference is verified against its file URL and the live pointer hit before a click.
- A title-scoped reference requires a unique visible window with matching bounds when captured. If another app takes focus before `click_ref`, the server restores the captured window by process, window ID and title. If the target app is already active with a different window or tab, explicitly focus the intended target and capture a fresh tree.

- `list_windows` 接受可选的 `window_title`，仅返回系统报告标题完全一致的窗口，区分大小写。
- 调用 `get_ui_tree` 或 `take_screenshot` 时同时传入 `app_name` 和 `window_title`。在 macOS 上，应用的焦点窗口必须具有完全匹配的辅助功能标题。没有焦点窗口时检查主窗口。限定窗口截图还要求 WindowServer 中存在唯一的可见窗口，其标题、边界和进程均匹配。
- 无法确认窗口时，`window_not_confirmed` 仅返回错误。将目标窗口切到前台后，用准确的标题重试。每次要限定范围的读取都需传入标题。
- 给 `get_ui_tree` 传入 `roles` 可限定返回的控件角色。Finder 图标视图下，`roles: ["FileItem"]` 返回文件和文件夹图标。点击前会核对文件 URL 以及鼠标实际命中的控件。
- 限定标题的引用要求在读取时唯一匹配可见窗口及其边界。如果另一个应用在 `click_ref` 前取得焦点，服务会按进程、窗口 ID 和标题恢复目标窗口。如果目标应用已在前台，但焦点落在其他窗口或标签页，请先切回目标，再读取新的界面树。

## Focus and send input to a specific window / 聚焦并操作指定窗口

On macOS, pass `app_name` and the exact, case-sensitive `window_title` to
`focus_app` to select a uniquely titled window in a running application. Then pass
the same pair to `type_text`, `press_hotkey` or `scroll`. These input calls require
that window to be focused. Scrolling also checks that the point is inside the
target window and is unobscured.

To recover from a host taking focus before scrolling, pass `snapshot_id` from the
latest `get_ui_tree` scoped to the target title. The server verifies the captured
window ID and bounds before dispatch and rejects changed geometry or a stale snapshot.

The server checks the window before each direct character, paste, hotkey, optional
Enter and scroll event. `window_not_confirmed` stops further events. Check for
partial input before retrying. A successful hotkey confirms dispatch to the
verified starting window. Read the resulting UI to confirm what the app did.

在 macOS 上，调用 `focus_app` 时传入 `app_name` 和完全匹配的 `window_title`，
可切到已运行应用中标题唯一的窗口。随后把同样的两个参数传给 `type_text`、
`press_hotkey` 或 `scroll`。输入要求该窗口已获得焦点，滚动还要求坐标位于
目标窗口内且无遮挡。

若宿主在滚动前夺取焦点，可传入针对目标标题的最新 `get_ui_tree` 返回的
`snapshot_id`。服务在派发前核对窗口 ID 和边界，窗口几何变化或快照过期时拒绝滚动。

发送每个直接输入字符、粘贴、快捷键、可选回车和滚动事件前，服务都会复核窗口。
收到 `window_not_confirmed` 后会停止后续事件。重试前请检查已经生效的输入。
快捷键成功表示已向核验过的起始窗口派发，应用的实际结果需再次读取界面确认。

## UI reference lifecycle & verification / UI 引用生命周期与派发前复核

- **Session-monotonic refs & opaque `snapshot_id`**: Every `get_ui_tree` call publishes a new
  opaque `snapshot_id` (unique per server session) and allocates monotonically increasing `@eN`
  refs across the session. Do not assume snapshots always start at `@e1`. Only the latest snapshot
  is cached; counters fail explicitly on `u64::MAX` overflow instead of wrapping around.
- **Backward compatibility for legacy clients**: `snapshot_id` is optional in `click_ref`. Legacy
  clients that send only `ref_id` continue to work on the active snapshot, while monotonic
  numbering still rejects stale refs from earlier snapshots in the same session without focusing
  or clicking a different control.
- **Re-anchoring after refresh or restart**: After any stale/changed error, focus switch,
  navigation, layout change, or server restart, call `get_ui_tree` again, re-verify the intended
  control by role and label, and select the new `ref_id` (and `snapshot_id`) rather than reusing
  an old number or index. Across a process restart, no cache is inherited (`no_snapshot` before
  the first read), and an explicit `snapshot_id` from a prior process is rejected with
  `snapshot_mismatch` even after a fresh read; however, a client that omits `snapshot_id` and
  replays an old `@eN` *after* reading a new tree in a restarted process can collide numerically
  with a newly allocated ref, so clients must discard cached refs across restarts and pass
  `snapshot_id` whenever supported.
- **Tree limits.** `truncated: true` means the response omitted controls or the underlying
  scan was incomplete. A deep branch can reach its depth limit while shallower siblings
  remain visible. Display limits alone allow a verified click. An incomplete identity scan
  causes live `click_ref` to return `target_changed`. If the problem persists, narrow the
  visible UI or increase `max_depth` within its supported range before reading again.
- **Record identity.** Verification compares visible static labels on groups and cells,
  including multiple columns in a row. A reused button ID cannot override a changed record
  label. The hit-test checks semantic button subroles and compares supplied row and child
  labels exactly when a target title is available. For example, `Invoice 1` and `Invoice 10`
  are distinct. Changes absent from the accessibility tree may remain undetectable.
- **Pre-dispatch live verification**: On live clicks (`dry_run: false`), after permitted focus
  recovery and rate-limit waits, `click_ref` performs a bounded internal check without mutating
  the client-visible ref cache. It confirms the frontmost application/PID, active window
  (`window_id`, title, containment of the click point, consistency between window-list and AX
  window bounds within tolerance, and Z-order occlusion), unique target identity across the
  bounded raw tree (separating display `max_depth` and `max_nodes` from bounded uniqueness
  scanning, retaining both container identifiers and distinguishing titles/row labels in ancestor
  context, and rejecting incomplete depth/node traversals), enabled state, visibility, logical
  bounds (moved controls require refreshing `get_ui_tree` rather than auto-tracking), and macOS
  accessibility point hit-test where available (rejecting conflicting interactive controls,
  overlay/window roles such as `AXSheet`/`AXPopover`, unknown roles, missing role/bounds
  attributes, explicit empty hits, and hit-test API/PID query errors while allowing strictly
  contained same-PID decorative children such as `AXStaticText`). After the AX walk and hit-test,
  within the same blocking execution unit, it re-queries the window list to re-verify window ID,
  Z-order, and geometry, then performs the final failsafe, frontmost application/policy, and
  snapshot currency checks immediately before the first pointer side effect.
- **Concurrency ordering**: Mutating tools are serialized, late-returning `get_ui_tree` reads
  cannot roll back a newer snapshot, and an in-flight `click_ref` re-checks snapshot currency
  right before `focus_pid` and right before `mouse_click`, aborting with `snapshot_mismatch` if
  a newer snapshot was published. Because the OS itself can still alter the UI between the final
  check and HID delivery, verification narrows—rather than eliminates—the OS race window.
- `app_name` is a focus attempt for that action and does not promise permanent focus.

- **会话单调编号与不透明 `snapshot_id`**：每次 `get_ui_tree` 都会发布新的不透明 `snapshot_id`
  （不同会话互不相同），并在当前会话内单调递增分配 `@eN` 引用，不再假设每份快照都从 `@e1`
  开始。缓存仅保留最新一份快照；计数器到达 `u64::MAX` 时显式报错，绝不回绕。
- **旧客户端兼容**：`click_ref` 的 `snapshot_id` 参数可选。旧客户端只传 `ref_id` 仍可在当前
  快照上正常点击；同时由于会话内单调递增编号，来自前一份快照的旧 `ref_id` 仍会被直接拒绝，
  不会聚焦或误点重排后的新控件。
- **重读与重启后的重新定位**：遇到过期/变化错误、焦点切换、页面跳转、布局变化或服务重启后，
  必须重新调用 `get_ui_tree`，按控件角色和标签重新确认目标并取新的 `ref_id`（与
  `snapshot_id`），不要复用旧编号或列表序号。进程重启不会继承缓存（首次读树前返回
  `no_snapshot`），即使新进程重新读树后，旧进程产生的显式 `snapshot_id` 也会因会话标识不同
  而被 `snapshot_mismatch` 拒绝；但若客户端省略 `snapshot_id` 并在重启读树后重放旧数字编号，
  仍可能与新进程新分配的 `@eN` 数值重合，因此客户端应在重启后清空本地引用并尽量传递
  `snapshot_id`。
- **树的截断**　`truncated: true` 表示返回内容省略了控件，或底层扫描未完成。某个分支达到
  深度上限后，仍会列出其他浅层控件。仅展示结果被裁剪时，复核通过的控件仍可点击。若身份
  扫描不完整，真实 `click_ref` 会返回 `target_changed`。若持续出现该问题，可缩小界面展示范围，
  或在允许范围内调高 `max_depth` 后重新读树。
- **记录身份**　复核会比较分组、单元格中的可见静态标签及行内多列信息。即使按钮 ID 不变，
  记录标签变化也会使旧引用失效。点命中会核对按钮语义子角色。目标有标题且命中返回行或
  子节点标签时，标签须完整匹配。例如 `Invoice 1` 和 `Invoice 10` 会被区分。无障碍树未暴露的
  记录变化仍可能无法识别。
- **派发前实时复核**：真实点击（`dry_run: false`）在许可的自动聚焦与限流等待完成后，会执行
  有界内部复核（不修改客户端可见快照缓存），核验前台应用/PID、活动窗口（`window_id`、标题、
  窗口范围是否包含点击点、窗口列表与 AX 窗口边界的一致性及 Z 序遮挡）、有界原始树内的控件唯一
  身份（展示上限 `max_depth`/`max_nodes` 与有界唯一性扫描解耦，祖先上下文同时保留容器 ID 与
  标题/行标签，遍历因深度或节点预算未完成时保守拒绝）、启用状态、可见性、逻辑边界（位置移动后
  拒绝而不自动追踪）以及可用的 macOS 无障碍点命中测试（拒绝冲突交互控件、`AXSheet`/`AXPopover`
  等遮挡角色、未知容器角色、缺失角色/边界属性的命中、明确空命中及命中 API/PID 查询失败，仅在
  角色与边界包含证据充分时放行同 PID 装饰子节点如 `AXStaticText`）。在 AX 遍历与点命中之后、
  同一次阻塞执行单元内，会先重读窗口列表复查窗口 ID/Z 序/几何，再紧贴首次鼠标派发之前执行最终
  急停、前台应用策略与快照版本终检。
- **并发顺序**：写操作之间串行执行；慢返回的历史 `get_ui_tree` 不会覆盖较新快照；在途
  `click_ref` 会在 `focus_pid` 前与 `mouse_click` 前复核快照版本，若已有新快照发布则以
  `snapshot_mismatch` 中止。操作系统本身仍可能在最后复核完成至 HID 事件送达的极短窗口内改变
  界面。
- `app_name` 只保证尝试为当前动作切换前台，不保证之后一直保持前台。

## Result and error shape / 返回值与错误结构

Mutation successes include `dry_run` and `action`. Live mutations additionally report the action
result such as `ok`, `clicked`, or `focused`. `click_ref` also reports `snapshot_id`. `type_text`
reports whether the clipboard was restored with `clipboard_restored`. Restoration is best effort.

写操作成功结果包含 `dry_run` 和 `action`。真实写操作还会报告 `ok`、`clicked` 或 `focused` 等
动作结果；`click_ref` 同时返回 `snapshot_id`。`type_text` 用 `clipboard_restored` 报告剪贴板
是否已恢复，该恢复是尽力而为。

On macOS with Stage Manager, `take_screenshot` can return an app's collapsed thumbnail with
a `warning`. If the task permits bringing the app to the foreground, call `focus_app` with
the same `app_name` and capture again. Confirm the expanded image before using its coordinates.

macOS 启用台前调度时，`take_screenshot` 可能返回应用缩略图，并在 `warning` 中提示。
如果任务允许切换前台，用相同的 `app_name` 调用 `focus_app` 后重新截图。确认图像中是
展开后的窗口，再使用图中的坐标。

Keyboard requests share the server's writer lock through cleanup. The server checks the active
application before each direct character, paste, hotkey and optional Enter. When a title is
provided, the server also checks the focused window. Check the intended field before input
and inspect for partial input after focus loss. Cancellation cannot retract an event already
sent. Separate server processes do not share this lock.

Editors can transform direct keystrokes through capitalization, substitution or other automatic
text features. To insert an exact literal in such an editor, request `mode: "clipboard"` and
verify the resulting text. For example, TextEdit can capitalize the first word when typing directly.

On macOS, clipboard mode backs up an empty clipboard or one item containing only UTF-8 plain
text. Multiple items and additional formats return `clipboard_unsupported` before paste.
`clipboard_changed` stops input when a conflicting copy is detected. `clipboard_restore_failed`
means temporary text might remain. Inspect both the clipboard and the target before further action.
External clipboard writes and forced process termination can still race cleanup.

键盘请求在清理完成前持有当前服务进程的写锁。直接输入每个字符、粘贴、快捷键和可选回车之前，
都会复核前台应用。传入标题时还会复核焦点窗口。输入前请确认输入框，焦点变化时请检查
已经生效的输入。不同服务进程各自持有写锁，已发出的事件无法撤回。

编辑器可能对直接输入应用自动大写、替换或其他文本处理。需要原样写入时，在这类编辑器中显式使用
`mode: "clipboard"` 并核对输入结果。例如 TextEdit 可能在直接输入时自动大写首词。

macOS 剪贴板模式可备份空状态或仅含 UTF-8 纯文本的单条目。检测到多个条目或附加格式时，
会在粘贴前返回 `clipboard_unsupported`。检测到其他复制操作会以 `clipboard_changed` 停止。收到
`clipboard_restore_failed` 时临时文本可能残留，请检查剪贴板和目标内容，避免重复输入。
外部写入和进程强制终止仍可能打断恢复。

Tool-level failures keep the MCP session alive and return an error object with three stable fields.

工具级失败不会关闭 MCP 会话，并返回三个稳定字段。

```json
{
  "code": "snapshot_mismatch",
  "message": "...",
  "next_step": "Call get_ui_tree again, verify the target's role and label, and use the matching snapshot_id and ref_id."
}
```

Common codes and recovery actions:

- `no_snapshot`, `invalid_ref`, `ref_not_found`, `snapshot_expired`, `snapshot_mismatch`,
  `target_changed`: Call `get_ui_tree` again, verify the target's role, label, and window state,
  and pick a fresh `ref_id` (and `snapshot_id`). Do not blindly fall back to stale coordinates.
- `element_disabled`: Call `get_ui_tree` again to verify whether the control is enabled, or select
  a different enabled control.
- `focus_not_confirmed` (macOS): Ask the user to bring the intended window forward. Read the
  UI tree again and verify the window before clicking or typing.
- `blocked_app`, `failsafe_triggered`, `safety_state_unknown`: Stop immediately. Do not disable
  safety policy or bypass protections.
- `invalid_arguments`, `permission_denied`, `rate_limited`, `out_of_bounds`, `no_displays`,
  `target_not_found`, `unsupported_platform`, `platform_error`, `internal_error`: Follow
  `next_step` and inspect current state before repeating any action.

常见错误码与恢复动作：

- `no_snapshot`、`invalid_ref`、`ref_not_found`、`snapshot_expired`、`snapshot_mismatch`、
  `target_changed`：重新调用 `get_ui_tree`，核对目标角色、标签与窗口状态后选取新 `ref_id`
  （与 `snapshot_id`），不要在验证失败后盲目改点旧坐标。
- `element_disabled`：重新调用 `get_ui_tree` 确认控件是否已启用，或改选其他可用控件。
- `focus_not_confirmed`（macOS）：请用户把目标窗口切到前台。重新读取界面树并核对窗口，
  再执行点击或输入。
- `blocked_app`、`failsafe_triggered`、`safety_state_unknown`：立即停止操作，不要尝试关闭或
  绕过安全护栏。
- `invalid_arguments`、`permission_denied`、`rate_limited`、`out_of_bounds`、`no_displays`、
  `target_not_found`、`unsupported_platform`、`platform_error`、`internal_error`：遵循
  `next_step`，在重复动作前先确认当前状态。

## Compatibility and migration / 兼容性与迁移

- Unknown object fields are rejected. This catches client-side typos such as `appname`.
- `max_depth` is `1..=20`, `max_nodes` is `1..=500`, and `clicks` is `1` or `2`.
- `click_ref.snapshot_id` is optional; when provided, it must be a non-empty opaque ASCII token
  (`[A-Za-z0-9_-]+`, max 128 bytes) copied verbatim from `get_ui_tree`.
- A screenshot request cannot specify both `app_name` and `region`.
- A drag requires both `end_x` and `end_y`. Other actions reject `end_x` or `end_y` instead of
  silently ignoring coordinates.
- `demo` is a synthetic, isolated desktop and never sends real input. `serve --dry-run` blocks
  mutations but may still read the real desktop.

- 所有对象中的未知字段都会被拒绝，可以发现 `appname` 这类客户端拼写错误。
- `max_depth` 范围是 `1..=20`，`max_nodes` 范围是 `1..=500`，`clicks` 只能是 `1` 或 `2`。
- `click_ref.snapshot_id` 为可选字段；若传入，必须是从 `get_ui_tree` 原样复制的非空不透明
  ASCII 标识（`[A-Za-z0-9_-]+`，不超过 128 字节）。
- 截图请求不能同时指定 `app_name` 和 `region`。
- 拖拽必须同时提供 `end_x` 和 `end_y`。其他动作不会静默接受错误的拖拽参数形状。
- `demo` 使用隔离的模拟桌面，永远不会发送真实输入。`serve --dry-run` 会拦截写操作，但仍可能
  读取真实桌面。
