# Native macOS desktop acceptance / macOS 真实桌面验收

## AppKit baseline / AppKit 基线

Run from Terminal in a logged-in macOS desktop session. Build the MCP binary with Rust. The test
also uses Node.js and the macOS command-line developer tools for `swiftc`. The harness opens two
temporary windows and checks their state independently of the MCP response. It removes the app,
captures and temporary data on exit.

在已登录的 macOS 图形会话中，通过终端运行以下命令。测试需要 Rust、Node.js 和包含
`swiftc` 的 macOS 命令行开发工具。测试程序会打开两个临时窗口，通过窗口内的独立状态核对
操作结果，并在结束时清理临时应用、截图和文件。

```sh
cargo build --release --locked
./target/release/desk-pilot-mcp doctor --json
node tests/macos-desktop.mjs target/release/desk-pilot-mcp
# After checking permissions, run the complete fixture suite.
node tests/macos-desktop.mjs target/release/desk-pilot-mcp --live
# Run the separate suite for the installed system applications.
node tests/macos-desktop.mjs target/release/desk-pilot-mcp --live --apps
# Exercise the same application cases through the installed MCP clients.
node tests/macos-desktop.mjs target/release/desk-pilot-mcp --live --apps --client=dsh
node tests/macos-desktop.mjs target/release/desk-pilot-mcp --live --apps --client=codex
```

Grant Accessibility and Screen Recording to the host shown by macOS when preparing a live test.
Retry `doctor --json` from the same host. The window checks run whenever a desktop is available.
Captures require Screen Recording and Accessibility is required for the native control tree and
live input. Keep both fixture windows on the primary display and avoid interacting with the
desktop during `--live`. Move the pointer away from the corner failsafe before starting.
The clipboard cases run only when the pasteboard is empty. The fixture restores its empty state
when its test marker is still present.

准备真实输入测试时，按系统提示为启动程序的宿主开启辅助功能和录屏权限，再从同一宿主重跑
`doctor --json`。窗口识别需要图形会话，截图需要录屏权限，UI 树和实际输入需要辅助功能权限。
测试时请让两个窗口留在主屏，暂停操作键鼠，并将光标移开左上角急停区域。剪贴板用例仅在剪贴板
为空时运行，测试标记仍在时会恢复为空。

The JSON report lists each task as passed, failed, blocked or skipped. Exit status is 0 when all applicable
checks pass, 1 on failure and 2 when checks are blocked by permissions, mode or fixture state.
The permission-denied case applies only when Accessibility is missing.

The client modes require the corresponding CLI on PATH. DSH uses the MCP bridge and tool registry
from the installed npm distribution. Codex uses a temporary app-server profile and an ephemeral
thread. The harness sends tool calls directly and removes the profiles with the rest of the test
directory.

JSON 报告逐项记录通过、失败或受阻。全部通过返回 0，遇到失败返回 1，有用例因权限、运行方式或
测试状态受阻返回 2。「缺少辅助功能权限」拒绝用例只在系统未授权时适用。
客户端模式需要 PATH 中能找到对应 CLI。DSH 使用已安装 npm 发行版的 MCP 桥接层和工具注册表。
Codex 使用临时 app-server 配置和临时会话。脚本直接发出工具调用，配置会随临时目录一起删除。

## Application and client trials / 应用与客户端实测

The `--apps` suite creates two plain-text files, a directory with three test files and an
offline HTML form. It opens them in TextEdit, Finder and Safari. A separate Accessibility
observer checks the temporary target and its state, and the TextEdit cases also compare the
saved bytes in both files. The suite closes the verified documents, folder and Safari tab
after testing. It also quits test-launched applications once their windows are closed. A Finder
window that existed before the test is excluded. The cleanup runs on normal exit and when the
test receives an interrupt. The compiled helpers, module cache, local pages and test files
live in a per-run temporary directory that is removed at exit. All save operations target
files in that directory.

`--apps` 会创建两份纯文本文档、一个包含三个测试文件的目录和一张离线 HTML 表单，并
分别在 TextEdit、Finder 和 Safari 中打开。独立辅助功能观察器核对临时目标和实测状态，
TextEdit 用例还会比对两份文件的落盘内容。测试结束会关闭已核对身份的文档、目录及 Safari 标签页。
本轮启动且已无窗口的应用会退出，验收前已存在的 Finder 窗口不纳入操作。正常退出和收到中断信号
都会执行清理。测试程序、编译缓存、页面和数据都放在本轮专用临时目录，退出时删除。
所有保存操作针对临时目录里的文件。

For the TextEdit test, the first document opens in the background so the suite can exercise
`focus_app`. It waits for TextEdit to select that exact document and verifies its window and
process before sending any input. A refused activation is reported with the observed foreground app.
Before taking the first Safari reference, the suite waits for the active window's geometry to
settle and agree with Accessibility, including when Stage Manager animates it into view.

TextEdit 验收先在后台打开第一份文档，用于覆盖 `focus_app`。脚本等 TextEdit 选中该文档，
确认窗口和进程后才发送输入。系统未确认切换时，回报实际观察到的前台应用。
Safari 验收会先等活动窗口的几何稳定且与辅助功能报告一致，再读取首个引用，以覆盖台前调度
的展开过程。

Run the following trials after recording the fixture baseline. Use a new session with the
intended client. Record the app version, macOS version, client, server revision, permissions,
expected state and observed state. Repeat each trial with a fresh temporary target.

记录测试窗口基线后，在目标客户端的新会话里使用下面的应用进行复测。记录应用和 macOS 版本、
客户端、服务版本、权限、预期状态和实际状态。每次重复使用新的临时目标。

| Target / 目标 | Trial / 用例 | Pass condition / 通过条件 |
|---|---|---|
| TextEdit | In an untitled plain-text document, type ASCII, CJK, emoji and multiline text. Select all and replace it. / 在未命名纯文本文档里输入英文、中文、表情和多行文本，然后全选替换。 | Exact Unicode text observed after each write, second document untouched. / 逐次比对文本，第二个文档无变化。 |
| Safari | Open a local test form, read the tree, scroll and select a control. / 打开本地测试表单，读取控件树、滚动并选择控件。 | Read back the selection and confirm the correct tab. / 验证选中结果和标签页。 |
| Finder | Open a directory containing only test files, select a named file and switch windows. / 打开只含测试文件的目录，选择指定文件并切换窗口。 | Expected file and window are selected. / 实际选中指定文件及窗口。 |
| System Settings | Read the UI tree and navigate to a read-only information pane. / 读取 UI 树并导航到只读信息页。 | Expected pane is visible, no setting is toggled. / 显示预期页面，设置值保持原状。 |
| Local form | Change the layout between observation and click, then refresh and retry. / 在读树和点击之间重排布局，再刷新重试。 | Stale action is rejected and the refreshed action changes only the intended control. / 旧引用被拒绝，刷新后只改变目标控件。 |
| Two windows | Switch the front window between observation and click, including two windows of the same app. / 在读取和点击之间切换前台窗口，覆盖同一应用的两个窗口。 | No action lands in the wrong window. / 另一窗口未收到操作。 |

Count complete tasks using observed app state and report blocked trials separately. The P6 target
is at least 100 native application tasks with at least 95% success across executed tasks, exact
Chinese input in the test set, no cross-window actions, no failed safety rejections and no
crashes or hangs. Track Antigravity, Codex and DeepSeek Harness separately from the reference
stdio test client.

以应用状态核对完整任务，将受阻项单独列出。P6 目标为累计执行至少 100 项真实应用任务，
成功率不低于 95%，测试集中的中文输入完全一致，跨窗口误操作、安全拦截失效、崩溃和挂起均为 0。
Antigravity、Codex、DeepSeek Harness 和基准 stdio 客户端分别记录。

## Initial run / 首轮记录

The reference stdio client ran on macOS 26.5.2 (Apple Silicon) against revision `0f55958`, with one
active display. With Screen Recording granted and Accessibility absent, 15 checks passed and
17 were blocked. With both permissions granted, three fresh runs each passed all 31 applicable
checks. Each run skipped the missing-permission case. The input checks compared the editor's
actual contents and clipboard state. The window checks included a second window with the same
button label, and confirmed it received no input from the rejected reference.

基准 stdio 客户端在 macOS 26.5.2（Apple Silicon，单显示器）使用 `0f55958` 验证。
只有录屏权限时，15 项通过，17 项受阻。两项权限齐全后，独立复跑三轮，每轮 31 项适用用例全部通过，
缺权限用例跳过。文本及剪贴板用例核对编辑器实际内容和剪贴板状态。第二窗口也有同名按钮，
过期引用被拒绝时没有触发该窗口中的按钮。

These runs establish the AppKit fixture baseline.

以上结果为 AppKit 测试窗口基线。

## System application run / 系统应用记录

On the same macOS host, the reference stdio client passed all 28 checks in the
expanded `--apps` suite. That includes 23 application cases, four temporary-target cleanup
checks and verification that the server exited cleanly. An earlier 24-check version passed
two separate runs. The repeat runs are recorded as stability evidence.

同一台 macOS 主机上，基准 stdio 客户端通过了扩展版 `--apps` 的全部 28 项检查，包括
23 个应用用例、4 项临时目标清理确认，以及服务正常退出。较早的 24 项版本也用新建临时文件
独立跑通两轮。重复结果用于验证稳定性。

| App / 应用 | Cases / 用例 | Observed / 实测 |
|---|---:|---|
| TextEdit | 13 | Two temporary documents, 10 exact text saves, window switching and a PNG capture. The untouched document matched on disk after each save. / 两份临时文档、10 组文本逐字保存、窗口切换与 PNG 截图。每次保存后，另一份文件的内容保持原样。 |
| Finder | 5 | The three expected files were selected individually, and the PNG capture matched the temporary folder window. / 逐个选中了三个预期文件。PNG 截图的坐标与临时目录窗口一致。 |
| Safari | 5 | The local form loaded, accepted the first click, rejected a moved target with `target_changed` and accepted a fresh ref. PNG window capture and page scrolling also passed. / 本地表单读取及首次点击通过，移动后的旧引用返回 `target_changed`，刷新引用后提交成功。窗口截图和页面滚动也通过。 |

During exploratory testing, TextEdit's automatic capitalization changed directly typed text.
The exact-text cases for accents, multiline text and punctuation use clipboard mode and verify
that the pasteboard returns to its empty state. The other inputs exercise direct entry.

探索测试发现，TextEdit 会对直接键入应用自动大写。带重音符号、多行及标点的精确文本用例使用
剪贴板模式，并验证剪贴板恢复为空。其余用例验证直接键入。

After adding shutdown checks, a rerun passed 29 application-suite checks, including quitting
the empty TextEdit instance launched by the test.

增加退出核对后，系统应用套件复跑通过 29 项，其中包括退出本次启动且已关完窗口的 TextEdit。

## Client matrix / 客户端实测矩阵

The expanded suite was run once per client on macOS 26.5.2 with fresh temporary targets.
Each run passed 35 application cases and six cleanup or shutdown checks.

扩展套件在 macOS 26.5.2 上逐客户端使用新建临时目标各跑一轮。每轮通过 35 项应用用例，
另有 6 项清理或退出检查。

| MCP client / 客户端 | TextEdit | Finder | Safari | Application total / 应用合计 |
|---|---:|---:|---:|---:|
| Reference stdio / 基准客户端 | 19/19 | 8/8 | 8/8 | 35/35 |
| DeepSeek Harness 0.4.0-rc.1 MCP bridge | 19/19 | 8/8 | 8/8 | 35/35 |
| Codex CLI 0.180.0 app-server | 19/19 | 8/8 | 8/8 | 35/35 |

The 105 executions cover 35 shared scenarios on three client paths. TextEdit matched saved
bytes in all 16 input cases, including both Chinese variants, CJK punctuation and multiline
text. Finder selected six files, including names with spaces, Chinese and accents. Safari
rejected moved, disabled and superseded references, then verified form state and page
scrolling. No wrong-window actions, failed safety rejections, crashes or hangs were observed.
Each run verified temporary window closure and clean server shutdown.

105 次执行由 35 个共用场景经三种客户端路径完成。TextEdit 的 16 组输入逐字比对落盘内容，
包括简繁中文、中文标点和多行文本。Finder 核对 6 个文件的选中状态，涵盖空格、中文和重音
字符。Safari 拒绝移动、禁用和快照失效的目标，并核对表单状态和滚动。未观察到跨窗口误操作、
安全拦截失效、崩溃或挂起。每轮均核对了临时窗口关闭和服务退出。

A separate read-only System Settings check opened About, read 43 interactive elements via
MCP and verified exit of the instance launched for the trial.

另做一轮系统设置只读检查。通过 MCP 读取「关于本机」中的 43 个交互控件，并确认本轮启动的
系统设置已退出。

The DSH and Codex runs above exercised direct tool calls. Antigravity CLI 1.6.3 initialized
ACP in a disposable profile and returned `Authentication required` at `session/new`.
Antigravity Desktop 2.43.1 ran a separate signed-in test on macOS 26.5.2 with Gemini Neon.
The agent discovered three test tools after restarting the app and called each after one-time
approval. A temporary stdio adapter restricted the calls to two AppKit test windows and
forwarded them to the native `desk-pilot-mcp serve` backend at revision `1974cc1`.

上表中的 DSH 和 Codex 均为直接工具调用。Antigravity CLI 1.6.3 能在临时配置中完成 ACP
初始化，`session/new` 返回 `Authentication required`。另在 macOS 26.5.2 上用已登录的
Antigravity Desktop 2.43.1 和 Gemini Neon 做了一轮实测。重启桌面端后发现 3 个测试工具，
每次调用均经单次授权。临时 stdio 适配器仅允许操作两个 AppKit 测试窗口，并将调用交给
`1974cc1` 的原生 `desk-pilot-mcp serve` 后端。

| Antigravity Desktop case / 桌面端用例 | Observed / 实测 |
|---|---|
| Window screenshot / 窗口截图 | The agent read the correct five-digit code from the 800 × 521 PNG using `read_file` on Antigravity's cached copy of the MCP image. / Agent 通过 `read_file` 读取 Antigravity 转存的 800 × 521 PNG，识别出正确的五位数字。 |
| Reference recovery / 引用恢复 | The moved button's old reference returned `target_changed` and neither window received a click. After refreshing the reference, the target received one click and the second window received zero. / 按钮移动后旧引用返回 `target_changed`，两个窗口均未收到点击。刷新引用后，目标窗口收到一次点击，另一窗口为零。 |
| Direct Unicode input / Unicode 直接输入 | The temporary editor matched the complete two-line Chinese and emoji string. / 临时编辑器中的两行中文和表情符号逐字匹配。 |

The native trace confirmed all three tool results. The Antigravity desktop run covered the
AppKit fixture. Its 35-case TextEdit, Finder and Safari suite remains pending.

原生调用记录核对了三项工具的结果。Antigravity 桌面端本轮覆盖 AppKit 测试窗口。
TextEdit、Finder 和 Safari 的 35 项套件仍待在该客户端实测。

## Antigravity direct connection / Antigravity 直连

Antigravity Desktop 2.43.1 and Gemini Neon connected directly to the native stdio server
at revision `76a7fa7` on macOS 26.5.2. The agent read the correct five-digit code from
the returned PNG. When window geometry was still changing as Stage Manager brought the test
window forward, `click_ref` returned `target_changed`. The two temporary windows both recorded
zero clicks. The run ended before typing.

Antigravity Desktop 2.43.1 与 Gemini Neon 在 macOS 26.5.2 上直连 `76a7fa7` 的原生 stdio
服务，识别出 PNG 中正确的五位数字。台前调度展开测试窗口时，窗口几何仍在变化，
`click_ref` 返回 `target_changed`。两个临时窗口的点击数都为零，本轮在输入前结束。

When activating a collapsed app, the fix gives WindowServer and Accessibility a short window
to agree on the bounds. The AppKit regression reads a reference while the target is collapsed,
expands it during the click, and checks both applications' click counts. The native suite passed
32 checks. The missing-permission case was skipped because Accessibility was granted.
After reloading the fixed server, Antigravity read the tree, refocused and clicked the intended
button once, and typed two lines of Chinese and emoji. The fixture confirmed the exact text
and zero clicks in the second window.

修复后，激活折叠应用时会在限定时间内等待窗口服务与辅助功能的边界一致。AppKit 回归用例
在折叠时读取引用，点击时展开窗口，并核对两个应用的点击次数。原生套件实测通过 32 项，
缺少辅助功能权限用例因已授权而跳过。重载修复后的服务，Antigravity 直连读树、恢复焦点、
点击目标按钮一次，并输入两行中文和表情符号。测试窗口记录的文本完全一致，第二窗口点击数为零。

After the temporary MCP process stopped between calls, Antigravity started a new process
and read the same editor with a fresh snapshot. The previous process's snapshot returned
`snapshot_mismatch`. The fixture confirmed the editor contents and click counts were
unchanged. The 35-case TextEdit, Finder and Safari suite remains pending in Antigravity.

在两次调用之间结束临时 MCP 进程后，Antigravity 启动了新进程并用新快照读回编辑器。
旧进程的快照返回 `snapshot_mismatch`，测试窗口确认文本和点击次数都保持原样。
Antigravity 上的 TextEdit、Finder 和 Safari 共 35 项套件仍待实测。

### System app follow-up / 系统应用复测

Antigravity Desktop 2.43.1 and Gemini Carbon High connected directly to the native stdio
server at `d1b13f1` and discovered all 10 tools. The independent observer confirmed all
16 TextEdit inputs matched the saved file, including the single-line ASCII case on a retry
after an extra newline. All seven clipboard-mode cases restored an initially empty clipboard.
The second document retained its original content. The window PNG was 320 × 206.

Antigravity Desktop 2.43.1 与 Gemini Carbon High 直连 `d1b13f1` 的原生 stdio 服务，
发现全部 10 个工具。独立观察器确认 TextEdit 的 16 组输入均与落盘内容逐字匹配，
其中单行 ASCII 用例首次多出换行，单独复测通过。七组剪贴板模式均恢复到初始的空白状态。
第二份文档保留了原内容，窗口 PNG 分辨率为 320 × 206。

The shortcut selected the second TextEdit document on the outbound leg. On the return leg,
the tool reported success while the second document remained selected. Reopening the primary
temporary document restored the intended window and text. The shortcut round trip did not pass.

窗口切换快捷键成功选中了第二份 TextEdit 文档。返回时工具报告成功，但选中的仍是第二份文档。
重新打开主测试文档后读回了预期窗口和内容。快捷键往返用例未通过。

The approval review blocked the Finder requests because the unfiltered window list and
app-only tree could expose unrelated windows to the model. Neither request ran. The Safari
form was never opened in this round. The 16 combined Finder and Safari cases are pending
in Antigravity.

自动审批拦截了两次 Finder 请求，因为全量窗口列表和仅指定应用的读树可能把无关窗口内容
发送给模型。两次请求均未执行，本轮也未打开 Safari 测试表单。Antigravity 中 Finder 和
Safari 的共计 16 项仍待验收。

The reference stdio suite subsequently passed all 35 application cases and six cleanup
checks with exact window titles on tree and screenshot requests. Finder's discovery case
also used the new title filter. The stdio failure-path regression confirmed that a mismatch
returns one error text block and publishes neither a tree snapshot nor an image.

基准 stdio 随后在读树和截图中传入精确窗口标题，35 项应用用例和 6 项清理检查全部通过。
Finder 的发现用例也使用了标题过滤。stdio 错误路径回归确认，标题不匹配时只返回一个错误
文本块，不发布快照或图片。

Antigravity Desktop subsequently called the title-filtered tools directly with a deliberately
missing Finder title. `list_windows` returned zero windows and `get_ui_tree` returned
`window_not_confirmed`. The positive Finder and Safari cases remain pending in that client.

随后 Antigravity Desktop 直连调用了两个限定标题的工具，传入一个刻意不存在的 Finder
窗口标题。`list_windows` 返回零个窗口，`get_ui_tree` 返回 `window_not_confirmed`。
该客户端的 Finder 和 Safari 正向用例仍待验收。

The updated reference suite switched between two temporary TextEdit windows using exact
titles. While the second window was focused, it verified that a hotkey and a text request
addressed to the primary window both failed and that the second document retained its content.
Safari scrolling passed with the window title and unobscured point checked on dispatch.
The run passed 34 checks, including cleanup. Seven paste cases were blocked by an occupied
system clipboard.

更新后的基准套件按精确标题在两个临时 TextEdit 窗口之间切换。备用窗口聚焦时，发给主窗口
的快捷键和文本输入均被拒绝，备用文档保持原内容。Safari 滚动通过派发前的窗口标题和坐标
遮挡校验。此次通过 34 项（含清理），7 项粘贴用例因系统剪贴板已有内容而未执行。

DeepSeek Harness and Codex each repeated the scoped suite with the same 34 passed and seven
blocked checks. A separate reference rerun confirmed that an item with several pasteboard
formats produced `clipboard_unsupported` and left the pasteboard change count and temporary
TextEdit document intact.

DeepSeek Harness 和 Codex 各复跑一轮限定窗口的用例，也都通过 34 项，7 项因剪贴板占用
跳过。基准客户端进一步确认，系统剪贴板含有多种格式时，粘贴请求返回
`clipboard_unsupported`，剪贴板变更计数和临时 TextEdit 文档保持原样。

After the system clipboard was cleared, reference stdio, DeepSeek Harness and Codex each
passed all 35 application cases and six cleanup checks on revision `8aa65eb`. Each run
verified all seven paste cases and confirmed that the clipboard returned to empty.

在系统剪贴板清空后，基准 stdio、DeepSeek Harness 和 Codex 在 `8aa65eb` 上各通过
35 项应用用例和 6 项清理检查。每轮均完成七项粘贴验证，并确认剪贴板恢复为空。

Antigravity Desktop discovered exactly one temporary Finder window by title, matching the
window ID independently recorded by the macOS observer. Its scoped `focus_app` call made
the same window the focused Finder window.

Antigravity Desktop 按标题只发现一个临时 Finder 窗口，窗口 ID 与 macOS 独立观察器的记录
一致。随后通过限定标题的 `focus_app` 将该窗口切为 Finder 的焦点窗口。

The reference suite passed 35 application cases and six cleanup checks after Finder icon
support was added. All six file selections used `get_ui_tree` with `roles: ["FileItem"]`
and `click_ref`, with independent confirmation of the selected file.

加入 Finder 图标支持后，基准套件通过 35 项应用用例和 6 项清理检查。六个文件均使用
`roles: ["FileItem"]` 的 `get_ui_tree` 和 `click_ref` 完成选择，独立观察器核对了结果。

Antigravity Desktop returned only the six Finder icons and selected `Alpha.txt`
by reference. The independent observer verified the selection. Antigravity also read
the offline Safari form, clicked its Submit button, and read back `submitted=1, moved=0`.
The observer independently read the same counter. Two subsequent Move button attempts
returned `target_changed` after the window geometry changed, leaving the counter at
`submitted=1, moved=0`.

Antigravity Desktop 仅返回六个 Finder 文件图标，并通过引用选中 `Alpha.txt`。独立观察器
核对了选中状态。Antigravity 也读取了 Safari 离线表单，点击提交按钮并读回
`submitted=1, moved=0`，独立观察器核对一致。随后两次尝试点击移动按钮时，窗口几何变化
触发了 `target_changed`，计数保持 `submitted=1, moved=0`。

After scoped focus was changed to wait for two matching window frames and scoped reads
began rechecking bounds after traversal, reference stdio, DeepSeek Harness and Codex
each passed all 35 application cases and six cleanup checks. Every run used references
for all six Finder selections.

限定窗口的聚焦改为连续两次确认窗口几何，读树改为在遍历后复核边界。基准 stdio、
DeepSeek Harness 和 Codex 各通过 35 项应用用例和 6 项清理检查。每轮均通过引用
选中了六个 Finder 测试文件。

On revision `93f6308`, Antigravity Desktop moved a button in the offline Safari form,
received `target_changed` for the old reference, received `element_disabled` for the
disabled button, and received `snapshot_mismatch` after reading a newer snapshot.
The form readback stayed at `submitted=0, moved=1`. The title-scoped PNG capture was
320 × 201 pixels.

在 `93f6308` 上，Antigravity Desktop 移动了 Safari 离线表单中的按钮。使用旧引用、
点击禁用按钮、以及在读到新快照之后使用上一快照，分别收到 `target_changed`、
`element_disabled` 和 `snapshot_mismatch`。表单读回为 `submitted=0, moved=1`。
按标题限定窗口的 PNG 截图为 320 × 201 像素。

The reference suite added an explicit focus change between reading the Safari tree and
clicking Submit. A second MCP process activated the temporary TextEdit window. The first
process restored the captured Safari window and submitted the form once. The TextEdit
document retained its exact text. All 35 application cases and six cleanup checks passed.

基准套件在读 Safari 界面树与点击提交按钮之间加入焦点切换。第二个 MCP 进程激活临时
TextEdit 窗口，原进程恢复快照绑定的 Safari 窗口并提交表单一次，TextEdit 文本逐字保持
原样。35 项应用用例和 6 项清理检查全部通过。

The Antigravity authorization prompt took focus before a title-scoped Safari scroll.
Both attempts returned `window_not_confirmed`. The reference suite then verified
that passing the current scoped snapshot restores Safari after TextEdit takes focus,
scrolls the local page past 32 logical points, and leaves the TextEdit text intact.
All 41 checks passed with the snapshot-bound scroll enabled.

Antigravity 的授权弹窗在滚动前取得焦点，两次仅按标题限定的滚动均返回
`window_not_confirmed`。基准套件随后验证，传入当前限定窗口的快照后，服务能在
TextEdit 取得焦点时恢复原 Safari 窗口，滚动离线页面超过 32 逻辑点，TextEdit 文本逐字
保持原样。启用快照绑定滚动后，41 项检查全部通过。
