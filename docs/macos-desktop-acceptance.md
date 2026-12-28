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

JSON 报告逐项记录通过、失败或受阻。全部通过返回 0，遇到失败返回 1，有用例因权限、运行方式或
测试状态受阻返回 2。「缺少辅助功能权限」拒绝用例只在系统未授权时适用。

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

The P6 application target remains 100 executed tasks. This run uses the reference client.
Capture and input trials through the named agent clients and the System Settings trial are still open.

P6 的 100 项应用任务目标仍待完成。本轮使用基准客户端，各目标 agent 的真实截图和输入以及
系统设置用例仍待验收。
