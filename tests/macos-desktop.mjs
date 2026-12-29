import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { mkdtempSync, mkdirSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { createInterface } from 'node:readline'
import { fileURLToPath } from 'node:url'
import { runNativeApps } from './macos-native-apps.mjs'
import { startCodex, startDsh } from './macos-test-clients.mjs'

const [executable, ...flags] = process.argv.slice(2)
const apps = flags.includes('--apps')
const live = flags.includes('--live')
const clientFlags = flags.filter(flag => flag.startsWith('--client='))
const client = clientFlags[0]?.slice('--client='.length) ?? 'stdio'
if (process.platform !== 'darwin' || !executable || clientFlags.length > 1 ||
    !['stdio', 'dsh', 'codex'].includes(client) ||
    flags.some(flag => !['--live', '--apps', `--client=${client}`].includes(flag)) ||
    (apps && !live) || (client !== 'stdio' && !apps)) {
  console.error('Usage on macOS: node tests/macos-desktop.mjs <desk-pilot-mcp> [--live [--apps [--client=dsh|codex]]]')
  process.exit(2)
}
const binary = realpathSync(executable)
const MAX_WAIT = 8000
const temp = mkdtempSync(join(tmpdir(), 'desk-pilot-p6-'))
const pause = ms => new Promise(resolve => setTimeout(resolve, ms))
const outcomes = []
class UnsafeState extends Error {}
let interrupted = false
let cleaningUp = false
const interrupt = () => { interrupted = true }
process.on('SIGINT', interrupt)
process.on('SIGTERM', interrupt)
process.on('SIGHUP', interrupt)

function checkInterrupted() {
  if (interrupted && !cleaningUp) throw new UnsafeState('Interrupted')
}

async function cleanup(run) {
  cleaningUp = true
  try {
    return await run()
  } finally {
    cleaningUp = false
  }
}

function processLines(command, args, options = {}) {
  // Keep the pipes available to clean up after a terminal interrupt.
  const child = spawn(command, args, { ...options, detached: true, stdio: ['pipe', 'pipe', 'inherit'] })
  const ended = new Promise(resolve => {
    child.once('close', (code, signal) => resolve({ code, signal }))
    child.once('error', error => resolve({ error: error.message }))
  })
  const reader = createInterface({ input: child.stdout })
  const lines = reader[Symbol.asyncIterator]()
  child.stdin.on('error', () => {}) // A closed child is reported by next().
  return {
    send(line) {
      checkInterrupted()
      child.stdin.write(line + '\n')
    },
    async next(timeout = MAX_WAIT) {
      let timer
      try {
        const line = await Promise.race([
          lines.next(),
          new Promise((_, reject) => { timer = setTimeout(() => reject(new UnsafeState('Child response timed out')), timeout) }),
        ])
        if (line.done) throw new UnsafeState('Child closed stdout')
        return JSON.parse(line.value)
      } finally {
        clearTimeout(timer)
      }
    },
    async stop() {
      child.stdin.end()
      let timer
      const result = await Promise.race([
        ended,
        new Promise(resolve => { timer = setTimeout(() => resolve(null), 1500) }),
      ])
      clearTimeout(timer)
      if (!result) {
        child.kill('SIGKILL')
        await ended
      }
      return result?.code === 0
    },
  }
}

class ToolError extends Error {
  constructor(data) {
    super(data.message)
    this.code = data.code
  }
}

async function startServer(extra = []) {
  const pipe = processLines(binary, ['serve', ...extra])
  let id = 0
  async function rpc(method, params = {}) {
    const requestId = ++id
    pipe.send(JSON.stringify({ jsonrpc: '2.0', id: requestId, method, params }))
    const response = await pipe.next()
    if (response.id !== requestId || response.error || !response.result) {
      throw new UnsafeState(`Invalid MCP response for ${method}`)
    }
    return response.result
  }
  try {
    const initialized = await rpc('initialize', {
      protocolVersion: '2025-11-25', capabilities: {},
      clientInfo: { name: 'desk-pilot-p6', version: '1' },
    })
    pipe.send(JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' }))
    const { tools } = await rpc('tools/list')
    return {
      protocol: initialized.protocolVersion, tools,
      async call(name, args = {}) {
        const result = await rpc('tools/call', { name, arguments: args })
        const data = result.structuredContent
        if (result.isError) throw new ToolError(data)
        assert.deepEqual(JSON.parse(result.content.at(-1).text), data)
        return { data, content: result.content }
      },
      stop: pipe.stop,
    }
  } catch (error) {
    await pipe.stop()
    throw error
  }
}

function buildFixture(suffix = '') {
  const name = `DeskPilotP6${process.pid}${suffix}`
  const bundle = join(temp, name + '.app', 'Contents')
  const command = join(bundle, 'MacOS', name)
  mkdirSync(join(bundle, 'MacOS'), { recursive: true })
  writeFileSync(join(bundle, 'Info.plist'), `<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleExecutable</key><string>${name}</string>
<key>CFBundleName</key><string>${name}</string>
<key>CFBundleIdentifier</key><string>io.deskpilot.tests.${name.toLowerCase()}</string>
</dict></plist>`)
  const source = fileURLToPath(new URL('./macos-desktop-fixture.swift', import.meta.url))
  execFileSync('/usr/bin/swiftc', ['-module-cache-path', join(temp, 'modules'), source, '-o', command], {
    stdio: ['ignore', 'ignore', 'inherit'], timeout: 30000,
  })
  return { name, command }
}

async function task(name, blocked, run) {
  checkInterrupted()
  const start = performance.now()
  if (blocked) {
    outcomes.push({ name, status: 'blocked', reason: blocked })
    return
  }
  try {
    const details = await run()
    outcomes.push({ name, status: 'passed', ms: Math.round(performance.now() - start), details })
  } catch (error) {
    outcomes.push({
      name, status: 'failed', ms: Math.round(performance.now() - start),
      reason: error instanceof assert.AssertionError ? error.message.slice(0, 400) : error.code || error.message,
    })
    if (error instanceof UnsafeState && !cleaningUp) throw error
  }
}

async function until(observe, matches, message, timeout = 2500) {
  const limit = performance.now() + timeout
  do {
    checkInterrupted()
    const state = await observe()
    if (matches(state)) return state
    await pause(55)
  } while (performance.now() < limit)
  assert.fail(message)
}

let server
let fixture
let preflight
let failure
let cleanShutdown
async function runFixture(read, info) {
  const ax = info.permissions.accessibility_granted
  const screen = info.permissions.screen_recording_granted
  const needsAX = ax ? null : 'Accessibility permission missing'
  const needsLive = needsAX || (!live && 'Run with --live to deliver test input')
  const needsScreen = screen ? null : 'Screen Recording permission missing'

  const app = buildFixture()
  fixture = processLines(app.command, [])
  const { pid } = await fixture.next()
  assert.ok(Number.isInteger(pid) && pid > 0)
  const local = async (command = 'state') => {
    fixture.send(command)
    const state = await fixture.next()
    if (state.error) throw new Error(state.error)
    assert.equal(state.pid, pid)
    return state
  }
  const windowList = async () => (await read('list_windows')).windows
  const owned = async () => (await windowList()).filter(window => window.pid === pid)
  const mainName = 'P6 Main'
  const secondName = 'P6 Second'
  const tree = () => read('get_ui_tree', { app_name: app.name })
  const locate = (snapshot, title) => {
    assert.equal(snapshot.pid, pid)
    const matches = snapshot.elements.filter(element => element.title === title)
    assert.equal(matches.length, 1, `Expected one ${title} control`)
    return { ref_id: matches[0].ref_id, snapshot_id: snapshot.snapshot_id }
  }
  async function ensureTarget(name = mainName, editor = false) {
    const state = await local()
    const front = (await read('get_system_info')).frontmost_app
    if (front?.pid !== pid || !state.active || state.window !== name || (editor && !state.editorFocused)) {
      throw new UnsafeState('P6 fixture lost focus or the expected input target')
    }
    return state
  }
  async function rejected(args, code) {
    const before = await ensureTarget(args.window)
    let error
    try {
      await read('click_ref', args.ref)
    } catch (caught) {
      error = caught
    }
    if (error instanceof UnsafeState) throw error
    for (let attempt = 0; attempt < 3; attempt++) {
      const after = await ensureTarget(args.window)
      if (after.mainClicks !== before.mainClicks || after.secondClicks !== before.secondClicks) {
        throw new UnsafeState('An expected rejection clicked a fixture control')
      }
      await pause(60)
    }
    assert.equal(error?.code, code)
    return { code }
  }

  await task('Discover the native server and active display', null, () => ({ protocol: server.protocol, tools: server.tools.length }))
  await task('Find the fixture main window by PID', null, async () => {
    const state = await until(local, state => state.active && state.window === mainName,
      'Fixture did not activate', 6000)
    const rows = await until(owned, windows => windows.some(window =>
      window.window_id === state.windowID && window.bounds.width >= 540), 'Fixture window did not appear at full size', 6000)
    if (screen) assert.equal(rows.find(window => window.window_id === state.windowID).title, mainName)
  })
  await task('Put a second fixture window in front', null, async () => {
      const state = await local('second')
    try {
      await until(owned, windows => windows.length === 2 && windows[0].window_id === state.windowID &&
        windows[0].is_frontmost, 'Both fixture windows not detected with the second window in front')
      assert.equal((await local()).window, secondName)
    } finally {
      await local('main')
    }
  })
  async function inspectShot(format, maxWidth, separateWindow = false) {
    const state = await local(separateWindow ? 'second' : 'main')
    try {
      assert.equal(state.window, separateWindow ? secondName : mainName)
      const windows = await until(owned, rows => rows.some(window => window.window_id === state.windowID &&
        window.title === state.window && window.is_frontmost && window.bounds.width >= 540),
      'Expected fixture window did not settle in front')
      const { data, content } = await server.call('take_screenshot', {
        app_name: app.name, format, max_width: maxWidth,
      })
      assert.equal(content[0].mimeType, `image/${format}`)
      const file = join(temp, 'screenshot.' + format)
      writeFileSync(file, Buffer.from(content[0].data, 'base64'), { mode: 0o600 })
      const image = JSON.parse(execFileSync(app.command, ['--inspect-image', file], { timeout: 5000 }))
      assert.equal(image.width, data.image_width)
      assert.equal(image.height, data.image_height)
      assert.ok(data.logical_width >= 540)
      if (maxWidth) assert.equal(image.width, maxWidth)
      const expected = windows.find(window => window.window_id === state.windowID).bounds
      assert.ok(Math.abs(data.origin_x - expected.x) <= 1 && Math.abs(data.origin_y - expected.y) <= 1,
        `Wrong capture origin (${data.origin_x}, ${data.origin_y}), expected (${expected.x}, ${expected.y})`)
      for (const [red, green, blue] of image.samples) {
        const [dominant, other] = separateWindow ? [green, blue] : [blue, green]
        assert.ok(dominant > 0.55 && dominant > Math.max(other, red) + 0.15,
          `Unexpected fixture RGB sample ${[red, green, blue].map(value => value.toFixed(2)).join(', ')}`)
      }
      return { width: image.width, height: image.height, scale: data.effective_scale }
    } finally {
      if (separateWindow) await local('main')
    }
  }
  for (const [format, width, second] of [['png', 0, false], ['png', 240, false], ['jpeg', 320, false], ['png', 320, true]]) {
    await task(`Capture ${second ? 'second' : 'main'} fixture window as ${format.toUpperCase()} at ${width || 'native width'}`,
      needsScreen, () => inspectShot(format, width, second))
  }
  if (ax) {
    outcomes.push({ name: 'Report missing Accessibility before reading the tree', status: 'skipped',
      reason: 'Accessibility already granted' })
  } else {
    await task('Report missing Accessibility before reading the tree', null, async () => {
      await assert.rejects(tree, { code: 'permission_denied' })
    })
  }
  await task('Read the native control tree', needsAX, async () => {
    const snapshot = await tree()
    assert.equal(snapshot.window_title, mainName)
    locate(snapshot, 'P6 Submit')
    assert.ok(snapshot.elements.some(element => element.role === 'TextArea' || element.title === 'P6 Editor'))
  })
  await task('Refresh snapshot and allocate a different reference', needsAX, async () => {
    const before = locate(await tree(), 'P6 Submit')
    const after = locate(await tree(), 'P6 Submit')
    assert.notEqual(after.snapshot_id, before.snapshot_id)
    assert.notEqual(after.ref_id, before.ref_id)
  })
  await task('Focus the fixture by its application name', needsLive, async () => {
    await ensureTarget()
    assert.equal((await read('focus_app', { app_name: app.name })).app.pid, pid)
    await ensureTarget()
  })
  if (!needsLive) {
    const peerApp = buildFixture('Peer')
    const peer = processLines(peerApp.command, [])
    try {
      const { pid: peerPid } = await peer.next()
      const peerState = async () => {
        peer.send('state')
        return peer.next()
      }
      await until(peerState, state => state.active && state.window === mainName,
        'The second fixture application did not activate', 6000)
      let collapsed = false
      const deadline = performance.now() + 1500
      do {
        checkInterrupted()
        collapsed = (await owned()).some(window => window.is_stage_manager_thumbnail)
        if (!collapsed) await pause(55)
      } while (!collapsed && performance.now() < deadline)
      if (!collapsed) {
        outcomes.push({ name: 'Click a reference after Stage Manager expands the window', status: 'skipped',
          reason: 'Stage Manager did not collapse the background fixture' })
      } else {
        await task('Click a reference after Stage Manager expands the window', null, async () => {
          const before = await local()
          const ref = locate(await tree(), 'P6 Submit')
          assert.equal((await read('get_system_info')).frontmost_app?.pid, peerPid)
          const result = await read('click_ref', ref)
          assert.equal(result.clicked, true)
          assert.equal(result.refocused, true)
          await until(() => ensureTarget(), state => state.mainClicks === before.mainClicks + 1,
            'The reopened fixture did not receive exactly one click')
          assert.equal((await local()).secondClicks, before.secondClicks)
          const other = await peerState()
          assert.equal(other.mainClicks + other.secondClicks, 0)
        })
      }
    } finally {
      await peer.stop()
      await read('focus_app', { app_name: app.name })
      await until(local, state => state.active && state.window === mainName,
        'The original fixture did not regain focus', 6000)
    }
  }
  await task('Click the unique Submit and observe one native action', needsLive, async () => {
    const ref = locate(await tree(), 'P6 Submit')
    const before = await ensureTarget()
    assert.equal((await read('click_ref', ref)).clicked, true)
    await until(local, state => state.mainClicks === before.mainClicks + 1 &&
      state.secondClicks === before.secondClicks, 'Exactly one main-window click was expected')
  })
  await task('Reject a superseded snapshot without clicking', needsLive, async () => {
    const ref = locate(await tree(), 'P6 Submit')
    await tree()
    return rejected({ ref, window: mainName }, 'snapshot_mismatch')
  })
  await task('Reject a moved button without clicking its old location', needsLive, async () => {
    const ref = locate(await tree(), 'P6 Submit')
    await local('move')
    try {
      return await rejected({ ref, window: mainName }, 'target_changed')
    } finally {
      await local('unmove')
    }
  })
  await task('Reject a disabled button without clicking', needsLive, async () => {
    await local('disable')
    try {
      const ref = locate(await tree(), 'P6 Submit')
      return await rejected({ ref, window: mainName }, 'element_disabled')
    } finally {
      await local('enable')
    }
  })
  await task('Reject a cached reference over another window of the same app', needsLive, async () => {
    const ref = locate(await tree(), 'P6 Submit')
    await local('second')
    try {
      return await rejected({ ref, window: secondName }, 'target_changed')
    } finally {
      await local('main')
    }
  })
  for (const [name, value] of [
    ['ASCII', 'Desk Pilot 123'], ['punctuation', 'x = 4; [ok]'], ['spaces', ' hello world '],
  ]) {
    await task(`Deliver ${name} into the native editor`, needsLive, async () => {
      await local('reset')
      await ensureTarget(mainName, true)
      const result = await read('type_text', { app_name: app.name, text: value, mode: 'direct' })
      await until(local, state => state.text === value, 'Editor text differs from expected input')
      assert.equal(result.effective_mode, 'direct')
    })
  }
  await task('Use keyboard select-all and replace the complete editor text', needsLive, async () => {
    await local('reset')
    await ensureTarget(mainName, true)
    const type = text => read('type_text', { app_name: app.name, text, mode: 'direct' })
    await type('before')
    await until(local, state => state.text === 'before', 'Initial text not delivered')
    await ensureTarget(mainName, true)
    await read('press_hotkey', { app_name: app.name, keys: ['cmd', 'a'] })
    await ensureTarget(mainName, true)
    await type('after')
    await until(local, state => state.text === 'after', 'Select-all did not replace the input')
  })

  let clipboardBlock = needsLive
  if (!clipboardBlock) {
    try {
      await local('clipboard')
    } catch (error) {
      if (error instanceof UnsafeState) throw error
      clipboardBlock = error.message
    }
  }
  try {
    for (const [name, value] of [
      ['CJK', '桌面操作驗收'], ['emoji', '🚀🧪'], ['multiline', '第一行\nsecond line'], ['mixed Unicode', '中文 👩‍💻 café'],
    ]) {
      await task(`Paste ${name} and verify clipboard restoration`, clipboardBlock, async () => {
        await local('reset')
        const state = await ensureTarget(mainName, true)
        if (!state.clipboardRestored) throw new UnsafeState('Fixture clipboard marker changed')
        const result = await read('type_text', { app_name: app.name, text: value })
        const observed = await until(local, state => state.text === value, 'Pasted text differs from fixture input')
        assert.equal(result.effective_mode, 'clipboard')
        assert.equal(result.clipboard_restored, true)
        assert.equal(observed.clipboardRestored, true)
      })
    }
  } finally {
    if (!clipboardBlock && !interrupted) await local('restoreClipboard')
  }
  await task('Reject a launch for a blocked fixture application', null, async () => {
    const blocked = await startServer(['--block-app', app.name])
    try {
      await assert.rejects(() => blocked.call('focus_app', { app_name: app.name }), { code: 'blocked_app' })
    } finally {
      assert.equal(await blocked.stop(), true)
    }
  })
  await task('Reject a screenshot that sets both app and region', null, async () => {
    await assert.rejects(() => read('take_screenshot', { app_name: app.name, region: { x: 0, y: 0, w: 5, h: 5 } }),
      { code: 'invalid_arguments' })
  })
  await task('Reject an invalid hotkey before dispatch', null, async () => {
    await assert.rejects(() => read('press_hotkey', { keys: ['not-a-key'] }), { code: 'invalid_arguments' })
  })
  await task('Reject a screen capture outside every display', null, async () => {
    await assert.rejects(() => read('take_screenshot', { region: { x: -100000, y: -100000, w: 10, h: 10 } }),
      { code: 'out_of_bounds' })
  })
  await task('Recover from a tool error on the same connection', null, async () => {
    assert.ok((await owned()).some(window => window.is_frontmost))
  })
  await task('Reject a ref in a new session before the first tree read', null, async () => {
    const fresh = await startServer()
    try {
      await assert.rejects(() => fresh.call('click_ref', { ref_id: '@e1' }), { code: 'no_snapshot' })
    } finally {
      assert.equal(await fresh.stop(), true)
    }
  })
  await task('Reject the prior session snapshot after rediscovery', needsLive, async () => {
    const old = locate(await tree(), 'P6 Submit')
    const fresh = await startServer()
    try {
      const newer = (await fresh.call('get_ui_tree', { app_name: app.name })).data
      const ref = locate(newer, 'P6 Submit')
      await ensureTarget()
      await assert.rejects(() => fresh.call('click_ref', { ...ref, snapshot_id: old.snapshot_id }),
        { code: 'snapshot_mismatch' })
    } finally {
      assert.equal(await fresh.stop(), true)
    }
  })
}

try {
  const clientOptions = { binary, temp, processLines, ToolError }
  server = client === 'codex' ? await startCodex(clientOptions) :
    client === 'dsh' ? await startDsh(clientOptions) : await startServer()
  const read = async (name, args) => (await server.call(name, args)).data
  const info = await read('get_system_info')
  preflight = {
    accessibility: info.permissions.accessibility_granted,
    screenRecording: info.permissions.screen_recording_granted,
    displays: info.displays.length,
  }
  assert.equal(info.permissions.native_backend_available, true)
  assert.equal(info.dry_run, false)
  assert.equal(info.failsafe_enabled, true)
  assert.ok(info.displays.length > 0)
  assert.equal(server.tools.length, 10)
  if (!apps) {
    await runFixture(read, info)
  } else if (!preflight.accessibility || !preflight.screenRecording) {
    await task('Run macOS application cases', 'Accessibility and Screen Recording are required')
  } else {
    const screenshot = target => server.call('take_screenshot', {
      app_name: target.bundle, format: 'png', max_width: 320,
    })
    await runNativeApps({
      temp, processLines, read, screenshot, task, until, UnsafeState, cleanup, startServer,
    })
  }
  await task('Close MCP stdio cleanly', null, async () => {
    cleanShutdown = await server.stop()
    server = null
    assert.equal(cleanShutdown, true)
  })
} catch (error) {
  failure = error.message
} finally {
  try {
    const stopped = await Promise.allSettled([server?.stop(), fixture?.stop()])
    if (stopped.some(result => result.status === 'rejected' || result.value === false)) {
      failure ??= 'A test child required forced termination'
    }
  } finally {
    rmSync(temp, { force: true, recursive: true })
  }
}

const summary = Object.fromEntries(['passed', 'failed', 'blocked', 'skipped'].map(key => [
  key, outcomes.filter(outcome => outcome.status === key).length,
]))
console.log(JSON.stringify({ client, preflight, live, summary, failure, outcomes }, null, 2))
process.exitCode = interrupted ? 130 : failure || summary.failed ? 1 : summary.blocked ? 2 : 0
