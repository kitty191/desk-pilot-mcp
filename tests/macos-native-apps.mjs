import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { existsSync, lstatSync, mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs'
import { basename, join } from 'node:path'
import { fileURLToPath } from 'node:url'

const TEXTEDIT = { name: 'TextEdit', bundle: 'com.apple.TextEdit' }
const FINDER = { name: 'Finder', bundle: 'com.apple.finder' }
const SAFARI = { name: 'Safari', bundle: 'com.apple.Safari' }

export async function runNativeApps({
  temp, processLines, read: readTool, screenshot, task, until, UnsafeState, cleanup, startServer,
}) {
  const observerCommand = join(temp, 'observe-app')
  const observerSource = fileURLToPath(new URL('./macos-app-observer.swift', import.meta.url))
  execFileSync('/usr/bin/swiftc', ['-module-cache-path', join(temp, 'modules'), observerSource, '-o', observerCommand], {
    stdio: ['ignore', 'ignore', 'inherit'], timeout: 30000,
  })
  let observer
  let read = readTool
  const suffix = basename(temp).split('-').at(-1)
  const targets = []
  const preexistingApps = new Map()
  const launchedApps = new Map()

  async function appCommand(command, target, pid) {
    observer.send(JSON.stringify({ command, bundle: target.bundle, pid: pid?.toString() }))
    return observer.next()
  }

  async function observe(target, label) {
    observer.send(JSON.stringify({ bundle: target.bundle, path: target.path, title: target.title, label }))
    const result = await observer.next()
    assert.ok(!result.error, result.error)
    return result
  }

  async function clipboardStatus() {
    observer.send(JSON.stringify({ command: 'clipboard-status' }))
    return observer.next()
  }

  async function clipboardEmpty() {
    return (await clipboardStatus()).empty === true
  }

  async function open(target, { background = false } = {}) {
    if (!preexistingApps.has(target.bundle)) {
      preexistingApps.set(target.bundle, await appCommand('application-state', target))
    }
    const options = background ? ['-g'] : []
    execFileSync('/usr/bin/open', [...options, '-b', target.bundle, target.path], { timeout: 5000 })
    try {
      const window = await until(() => observe(target), state => state.present,
        `Temporary ${target.name} window was not found`, 6000)
      if (target.bundle !== FINDER.bundle && preexistingApps.get(target.bundle).instances.length === 0) {
        launchedApps.set(target.bundle, { target, pid: window.pid })
      }
      // TextEdit can expose the newly opened document before making it the selected window.
      const selected = target.bundle === TEXTEDIT.bundle && !window.focusedWindow
        ? await until(() => observe(target), state => state.present && state.focusedWindow && state.pid === window.pid,
          `Temporary TextEdit document ${target.title} was not selected`, 6000)
        : window
      if (!selected.focused) {
        const activation = await read('focus_app', { app_name: target.bundle })
        assert.equal(activation.app.pid, window.pid)
      }
      await until(() => observe(target), state => state.focused && state.pid === window.pid,
        `Test window ${target.title} did not become active`, 6000)
      if (target.bundle === FINDER.bundle) {
        const active = await activeWindow(target)
        assert.ok(!preexistingApps.get(target.bundle).windowIDs.includes(active.window_id),
          'Finder reused an existing window. Stopped before selecting files or closing it.')
        target.windowID ??= active.window_id
        assert.equal(active.window_id, target.windowID)
      }
    } catch (error) {
      if (error instanceof UnsafeState) throw error
      const state = await observe(target)
      assert.fail(`${error.message}: ${JSON.stringify(state)}`)
    }
  }

  async function guard(target, check = () => true) {
    // The OS witness verifies the exact temporary document or URL, including the active tab.
    const state = await observe(target)
    if (!state.present || !state.focused || !check(state)) {
      throw new Error(`Lost the expected temporary ${target.name} window or focus before input`)
    }
    return state
  }

  function checkTemporaryDocument(target) {
    const actual = realpathSync(target.path)
    assert.equal(actual, join(realpathSync(temp), basename(target.path)))
    assert.ok(lstatSync(target.path).isFile(), 'Expected a regular temporary document')
  }

  async function key(target, keys, check) {
    if (target.bundle === TEXTEDIT.bundle) checkTemporaryDocument(target)
    if (target.bundle === FINDER.bundle) {
      assert.notEqual(target.windowID, undefined, 'Finder test window was not registered')
      assert.equal((await activeWindow(target)).window_id, target.windowID)
    }
    const state = await guard(target, check)
    return read('press_hotkey', { app_name: target.bundle, window_title: state.title, keys })
  }

  async function type(target, text, mode) {
    checkTemporaryDocument(target)
    if (mode === 'clipboard' && !await clipboardEmpty()) {
      throw new UnsafeState('Clipboard changed before the TextEdit test')
    }
    const state = await guard(target, state => state.editorFocused)
    return read('type_text', { app_name: target.bundle, window_title: state.title, text, mode })
  }

  async function tree(target, options = {}) {
    const state = await guard(target)
    const snapshot = await read('get_ui_tree', { app_name: target.bundle, window_title: state.title, ...options })
    assert.equal(snapshot.pid, state.pid)
    assert.equal(snapshot.window_title, state.title)
    return snapshot
  }

  async function focusFromAnotherClient(target) {
    const state = await observe(target)
    assert.ok(state.present, 'Expected the temporary window to exist')
    const peer = await startServer()
    try {
      const { data } = await peer.call('focus_app', { app_name: target.bundle, window_title: state.title })
      assert.equal(data.app.pid, state.pid)
      assert.equal((await guard(target)).value, state.value)
    } finally {
      assert.equal(await peer.stop(), true)
    }
  }

  async function selectFileByPoint(target, name) {
    const active = await guard(target)
    const file = await observe(target, name)
    assert.ok(file.focused && file.points?.length > 0,
      `Finder did not expose bounds for the expected file. Labels: ${JSON.stringify(file.fileLabels)}`)
    const [point] = file.points
    assert.ok(file.points.every(other => Math.abs(other.x - point.x) <= 24 && Math.abs(other.y - point.y) <= 48),
      'Multiple distant Finder controls matched the file')
    const windows = (await read('list_windows')).windows
    const top = windows.find(window => window.bounds.x <= point.x && window.bounds.y <= point.y &&
      point.x < window.bounds.x + window.bounds.width && point.y < window.bounds.y + window.bounds.height)
    assert.ok(top?.is_frontmost && top.window_id === target.windowID && top.pid === active.pid && top.title === active.title,
      'Expected Finder window did not cover the target point')
    await guard(target)
    await read('mouse_action', { action: 'click', ...point })
  }

  async function selectFile(target, name) {
    const snapshot = await tree(target, { roles: ['FileItem'] })
    if (snapshot.elements.length) {
      const items = snapshot.elements.filter(item => item.title === name || item.title === name.slice(0, -4))
      assert.equal(items.length, 1, 'Finder did not expose a unique reference for the test file')
      const result = await read('click_ref', { ref_id: items[0].ref_id, snapshot_id: snapshot.snapshot_id })
      assert.equal(result.clicked, true)
    } else {
      await selectFileByPoint(target, name)
    }
    try {
      await until(() => observe(target), state => state.selected?.some(label =>
        label === name || label === name.split('.')[0] || label.startsWith(name + ',')),
      'Finder selection did not match the expected file')
    } catch (error) {
      if (error instanceof UnsafeState) throw error
      assert.fail(`${error.message}: ${JSON.stringify((await observe(target)).selected)}`)
    }
    return { usedFileReference: snapshot.elements.length > 0 }
  }

  function reference(snapshot, title) {
    const controls = snapshot.elements.filter(node => node.title === title && node.role === 'Button')
    assert.equal(controls.length, 1, `Expected one visible button called ${title}`)
    return { ref_id: controls[0].ref_id, snapshot_id: snapshot.snapshot_id }
  }

  async function activeWindow(target) {
    const state = await guard(target)
    const { windows } = await read('list_windows')
    const active = windows.find(window => window.is_frontmost)
    assert.ok(active?.pid === state.pid && active.title === state.title, 'MCP and the observer disagreed on the active test window')
    return active
  }

  async function waitForStableWindow(target) {
    const dimensions = ['x', 'y', 'width', 'height']
    let previous
    return until(async () => {
      const state = await observe(target)
      if (!state.focused || !state.windowBounds) return null
      const { windows } = await read('list_windows')
      const active = windows.find(window => window.is_frontmost)
      if (active?.pid !== state.pid || active.title !== state.title) return null
      // Match click_ref's AX and WindowServer tolerance while the Stage Manager transition settles.
      if (!dimensions.every(key => Math.abs(active.bounds[key] - state.windowBounds[key]) <= 4)) return null
      return active
    }, current => {
      const stable = current && previous?.window_id === current.window_id &&
        dimensions.every(key => current.bounds[key] === previous.bounds[key])
      previous = current
      return stable
    }, `Temporary ${target.name} window geometry did not settle`, 6000)
  }

  async function capture(target) {
    const active = await activeWindow(target)
    const { content, data } = await screenshot(target, active.title)
    const png = Buffer.from(content[0].data, 'base64')
    assert.equal(content[0].mimeType, 'image/png')
    assert.equal(png.subarray(0, 8).toString('hex'), '89504e470d0a1a0a')
    assert.equal(png.readUInt32BE(16), data.image_width)
    assert.equal(png.readUInt32BE(20), data.image_height)
    assert.ok(Math.abs(data.origin_x - active.bounds.x) <= 1 && Math.abs(data.origin_y - active.bounds.y) <= 1,
      'Capture origin did not match the active test window')
    await guard(target)
    return { imageWidth: data.image_width, imageHeight: data.image_height }
  }

  async function close(target) {
    let state = await observe(target)
    if (!state.present && !state.tabStillPresent) return
    if (target.bundle === FINDER.bundle) {
      assert.notEqual(target.windowID, undefined, 'Finder test target did not get a new window')
    }
    if (!state.present) {
      await open(target)
      state = await observe(target)
    }
    if (!state.focused) {
      const result = await read('focus_app', { app_name: target.bundle, window_title: state.title })
      assert.equal(result.app.pid, state.pid)
      await until(() => observe(target), observed => observed.focused && observed.present,
        'Known temporary window did not regain focus')
    }
    const active = await waitForStableWindow(target)
    if (target.bundle === FINDER.bundle) {
      assert.equal(active.window_id, target.windowID)
    }
    if (target.bundle === TEXTEDIT.bundle) await key(target, ['cmd', 's'])
    await key(target, ['cmd', 'w'])
    await until(() => observe(target), observed => !observed.present && !observed.tabStillPresent,
      `Temporary ${target.name} window or tab did not close`)
  }

  const text = {
    ...TEXTEDIT, title: `P6 Text ${suffix}`,
    path: join(temp, `P6 Text ${suffix}.txt`),
  }
  const spare = {
    ...TEXTEDIT, title: `P6 Untouched ${suffix}`,
    path: join(temp, `P6 Untouched ${suffix}.txt`),
  }
  const original = 'Second document stays intact.'
  writeFileSync(text.path, 'P6 starting text.', { mode: 0o600 })
  writeFileSync(spare.path, original, { mode: 0o600 })
  const samples = [
    ['ASCII', 'Desk Pilot 123'],
    ['Chinese', '桌面操作验收'],
    ['traditional Chinese', '視窗選取與輸入'],
    ['emoji', '🚀🧪'],
    ['accented text', 'café déjà vu', 'clipboard'],
    ['combining marks', 'Cafe\u0301'],
    ['mixed scripts', 'English 中文 日本語 한글'],
    ['multiline', '第一行\nsecond line\n第三行', 'clipboard'],
    ['emoji modifiers', '👩‍💻 👍🏽'],
    ['space and punctuation', '  punctuation: ["ok"]  ', 'clipboard'],
    ['tabs and indentation', '项目\t42\n\t完成', 'clipboard'],
    ['CJK punctuation', '（测试）、「完成」；下一步。', 'clipboard'],
    ['mixed direction text', 'English العربية עברית 42', 'clipboard'],
    ['Cyrillic and Greek', 'Привет κόσμε'],
    // Start with a capital so TextEdit's automatic capitalization preserves the sample.
    ['combining diacritics on Chinese pinyin', 'Lu\u0308\u0300 se\u0300'],
    ['an internal blank line', '开始\n\n完成 🚀', 'clipboard'],
  ]

  const folder = {
    ...FINDER, title: `P6 Finder ${suffix}`,
    path: join(temp, `P6 Finder ${suffix}`),
  }
  mkdirSync(folder.path)
  const fileNames = ['Alpha.txt', 'Bravo.txt', 'Charlie.txt', 'Draft notes.txt', '报告.txt', 'café.txt']
  for (const name of fileNames) {
    writeFileSync(join(folder.path, name), `P6 ${name}\n`, { mode: 0o600 })
  }

  const page = {
    ...SAFARI, title: `P6 Safari ${suffix}`,
    path: join(temp, `P6 Safari ${suffix}.html`),
  }
  const stateLabel = 'P6 observed form status'
  const scrollLabel = 'P6 observed page offset'
  writeFileSync(page.path, `<!doctype html>
<meta charset="utf-8">
<title>${page.title}</title>
<style>
  body { font: 18px system-ui; margin: 40px; }
  button { padding: 12px; margin-right: 12px; }
  #controls { display: flex; position: relative; margin: 20px 0; }
  #controls.moved #submit { order: 2; margin-left: 80px; }
  #state { width: 300px; }
  main { min-height: 180vh; }
</style>
<main>
  <h1>Desktop acceptance form</h1>
  <label for="state">${stateLabel}</label>
  <input id="state" aria-label="${stateLabel}" readonly value="submitted=0, moved=0">
  <label for="offset">${scrollLabel}</label>
  <input id="offset" aria-label="${scrollLabel}" readonly value="0">
  <div id="controls">
    <button id="submit" type="button">P6 Submit form</button>
    <button id="move" type="button">P6 Move submit</button>
    <button id="disabled" type="button" disabled>P6 Disabled action</button>
  </div>
</main>
<script>
  const state = document.getElementById('state');
  const submit = document.getElementById('submit');
  const move = document.getElementById('move');
  const controls = document.getElementById('controls');
  const offset = document.getElementById('offset');
  let submitted = 0;
  let moved = 0;
  const render = () => { state.value = 'submitted=' + submitted + ', moved=' + moved; };
  submit.onclick = () => { submitted++; render(); };
  move.onclick = () => { moved++; controls.classList.toggle('moved'); render(); };
  addEventListener('scroll', () => { offset.value = String(Math.round(scrollY)); });
</script>`, { mode: 0o600 })

  try {
    observer = processLines(observerCommand, [])
    let textReady = false
    await task('TextEdit: open two temporary documents and read the focused tree', null, async () => {
      targets.push(spare, text)
      await open(spare, { background: true })
      await open(text)
      await waitForStableWindow(text)
      const snapshot = await tree(text)
      assert.ok(snapshot.elements.some(node => node.role === 'TextArea'))
      const clipboard = await clipboardStatus()
      if (clipboard.unsupported) {
        const state = await guard(text, current => current.editorFocused)
        const parameters = { app_name: text.bundle, window_title: state.title, text: '验收测试', mode: 'clipboard' }
        await assert.rejects(() => read('type_text', parameters), { code: 'clipboard_unsupported' })
        assert.equal((await clipboardStatus()).changeCount, clipboard.changeCount)
        assert.equal((await guard(text)).value, state.value)
      }
      textReady = true
      return { rejectedUnsupportedClipboard: clipboard.unsupported === true }
    })
    for (const [name, value, mode = 'direct'] of samples) {
      const blocked = !textReady ? 'Temporary editor unavailable' :
        mode === 'clipboard' && !await clipboardEmpty() && 'Pasteboard has existing contents'
      await task(`TextEdit: replace and save ${name}`, blocked, async () => {
        await key(text, ['cmd', 'a'], state => state.editorFocused)
        const result = await type(text, value, mode)
        try {
          await until(() => observe(text), state => state.value === value, 'The editor did not receive the exact text')
        } catch (error) {
          if (error instanceof UnsafeState) throw error
          assert.equal((await observe(text)).value, value)
        }
        if (mode === 'clipboard') {
          assert.equal(result.clipboard_restored, true)
          assert.equal(await clipboardEmpty(), true)
        }
        await key(text, ['cmd', 's'], state => state.editorFocused)
        await until(() => readFileSync(text.path, 'utf8'), saved => saved === value, 'The temporary file did not contain the exact text')
        assert.equal(readFileSync(spare.path, 'utf8'), original)
        return { scalarCount: [...value].length, mode, secondDocumentUnchanged: true }
      })
    }
    await task('TextEdit: switch to the second document and back without edits', !textReady && 'Temporary editor unavailable', async () => {
      const primary = await guard(text)
      const secondary = await observe(spare)
      assert.ok(secondary.present && secondary.pid === primary.pid)
      const focus = target => read('focus_app', { app_name: target.bundle, window_title: target.title })
      await focus({ ...spare, title: secondary.title })
      assert.equal((await guard(spare)).value, original)
      const wrongWindow = { app_name: text.bundle, window_title: primary.title }
      await assert.rejects(() => read('press_hotkey', { ...wrongWindow, keys: ['x'] }), { code: 'window_not_confirmed' })
      await assert.rejects(() => read('type_text', { ...wrongWindow, text: 'wrong window' }), { code: 'window_not_confirmed' })
      assert.equal((await guard(spare)).value, original)
      await focus({ ...text, title: primary.title })
      assert.equal((await guard(text)).value, primary.value)
      assert.equal(readFileSync(spare.path, 'utf8'), original)
    })
    await task('TextEdit: capture the temporary document window', !textReady && 'Temporary editor unavailable', () => capture(text))

    let finderReady = false
    await task('Finder: open and identify the exact temporary folder', null, async () => {
      targets.push(folder)
      await open(folder)
      const state = await guard(folder)
      const { windows } = await read('list_windows', { window_title: state.title })
      assert.ok(windows.some(window => window.pid === state.pid && window.window_id === folder.windowID))
      assert.ok(windows.every(window => window.title === state.title))
      finderReady = true
    })
    for (const name of fileNames) {
      await task(`Finder: select ${name} and verify the selected file`, !finderReady && 'Temporary Finder folder unavailable', async () => {
        const selection = await selectFile(folder, name)
        assert.ok(existsSync(join(folder.path, name)))
        return selection
      })
    }
    await task('Finder: capture the temporary folder window', !finderReady && 'Temporary Finder folder unavailable', () => capture(folder))

    let safariReady = false
    await task('Safari: open local form and verify the control tree', null, async () => {
      targets.push(page)
      await open(page)
      await waitForStableWindow(page)
      const snapshot = await tree(page)
      reference(snapshot, 'P6 Submit form')
      reference(snapshot, 'P6 Move submit')
      await until(() => observe(page, stateLabel), state => state.value === 'submitted=0, moved=0',
        'Local form did not expose its initial state')
      safariReady = true
    })
    await task('Safari: submit the local form through an accessibility reference', !safariReady && 'Local Safari form unavailable', async () => {
      const ref = reference(await tree(page), 'P6 Submit form')
      await guard(page)
      const editor = await observe(text)
      if (editor.present) {
        // Use a separate client so the focus change does not replace this client's snapshot.
        await focusFromAnotherClient(text)
      }
      const result = await read('click_ref', ref)
      assert.equal(result.clicked, true)
      if (editor.present) {
        assert.equal(result.refocused, true)
        assert.equal((await observe(text)).value, editor.value)
      }
      await until(() => observe(page, stateLabel), state => state.value === 'submitted=1, moved=0',
        'Click did not update the form')
      return { recoveredFromOtherApp: editor.present === true }
    })
    await task('Safari: reject a reference after the page moves the button', !safariReady && 'Local Safari form unavailable', async () => {
      const before = await observe(page, stateLabel)
      const snapshot = await tree(page)
      const stale = reference(snapshot, 'P6 Submit form')
      await guard(page)
      await read('click_ref', reference(snapshot, 'P6 Move submit'))
      const moved = await until(() => observe(page, stateLabel), state => state.value.endsWith('moved=1'),
        'Layout change was not observed')
      assert.equal(moved.value, before.value.replace('moved=0', 'moved=1'))
      await guard(page)
      await assert.rejects(() => read('click_ref', stale), { code: 'target_changed' })
      assert.equal((await observe(page, stateLabel)).value, moved.value)
      const updated = reference(await tree(page), 'P6 Submit form')
      await guard(page)
      await read('click_ref', updated)
      const nextCount = Number(moved.value.match(/^submitted=(\d+)/)[1]) + 1
      await until(() => observe(page, stateLabel), state => state.value === `submitted=${nextCount}, moved=1`,
        'Refreshed reference did not submit the form')
    })
    await task('Safari: reject the disabled form control', !safariReady && 'Local Safari form unavailable', async () => {
      const snapshot = await tree(page)
      const disabled = snapshot.elements.find(node => node.title === 'P6 Disabled action')
      assert.equal(disabled?.enabled, false)
      const before = await observe(page, stateLabel)
      await guard(page)
      await assert.rejects(() => read('click_ref', reference(snapshot, 'P6 Disabled action')), { code: 'element_disabled' })
      assert.equal((await observe(page, stateLabel)).value, before.value)
    })
    await task('Safari: reject a reference after the client refreshes the snapshot', !safariReady && 'Local Safari form unavailable', async () => {
      const stale = reference(await tree(page), 'P6 Submit form')
      const newer = reference(await tree(page), 'P6 Submit form')
      assert.notEqual(stale.snapshot_id, newer.snapshot_id)
      const before = await observe(page, stateLabel)
      await guard(page)
      await assert.rejects(() => read('click_ref', stale), { code: 'snapshot_mismatch' })
      assert.equal((await observe(page, stateLabel)).value, before.value)
    })
    await task('Safari: capture the window with the local form', !safariReady && 'Local Safari form unavailable', () => capture(page))
    await task('Safari: scroll the local page and verify its offset', !safariReady && 'Local Safari form unavailable', async () => {
      const { bounds } = await activeWindow(page)
      const before = await observe(page, scrollLabel)
      assert.equal(before.value, '0')
      const snapshot = await tree(page)
      const editor = await observe(text)
      if (editor.present) await focusFromAnotherClient(text)
      const point = { x: bounds.x + bounds.width / 2, y: bounds.y + bounds.height * 0.65 }
      const result = await read('scroll', {
        ...point, delta_x: 0, delta_y: -300, app_name: page.bundle,
        window_title: snapshot.window_title, snapshot_id: snapshot.snapshot_id,
      })
      assert.equal(result.refocused, editor.present === true)
      await until(() => observe(page, scrollLabel), state => Number(state.value) > 32,
        'The local page did not scroll after the MCP call')
      if (editor.present) assert.equal((await observe(text)).value, editor.value)
      return { scrollRecoveredFromOtherApp: editor.present === true }
    })
    await task('Safari: scroll back to the beginning of the local page', !safariReady && 'Local Safari form unavailable', async () => {
      const { bounds } = await activeWindow(page)
      assert.ok(Number((await observe(page, scrollLabel)).value) > 32)
      const state = await guard(page)
      const point = { x: bounds.x + bounds.width / 2, y: bounds.y + bounds.height * 0.65 }
      await read('scroll', { ...point, delta_x: 0, delta_y: 600, app_name: page.bundle, window_title: state.title })
      await until(() => observe(page, scrollLabel), state => state.value === '0', 'The local page did not return to the top')
    })
  } finally {
    await cleanup(async () => {
      await observer?.stop()
      if (!targets.length) return
      // Use fresh IPC pipes because an interrupted run may leave a prior request pending.
      observer = processLines(observerCommand, [])
      let server
      try {
        server = await startServer()
        read = async (name, args) => (await server.call(name, args)).data
        for (const target of targets.reverse()) {
          await task(`${target.name}: close temporary ${target.title}`, null, () => close(target))
        }
        for (const { target, pid } of launchedApps.values()) {
          const { instances } = await appCommand('application-state', target)
          if (instances.some(app => app.pid === pid && app.windows === 0)) {
            await task(`${target.name}: quit the empty application launched for the test`, null, async () => {
              const { requested } = await appCommand('quit-empty-application', target, pid)
              assert.equal(requested, true)
              await until(() => appCommand('application-state', target), state => state.instances.every(app => app.pid !== pid),
                'The test-launched application did not quit')
            })
          }
        }
      } finally {
        await Promise.all([server?.stop(), observer.stop()])
      }
    })
  }
}
