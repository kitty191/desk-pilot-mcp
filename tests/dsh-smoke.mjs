// Optional integration test with the MCP client shipped in the DSH npm CLI.
// Load only the in-process registry and bridge. No DSH profile or model turn.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, realpathSync, rmSync } from 'node:fs'
import { createRequire } from 'node:module'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const [, , launcher, binary] = process.argv
assert(launcher && binary, 'Usage: node tests/dsh-smoke.mjs <dsh npm launcher> <desk-pilot-mcp>')
const command = realpathSync(binary)
const requireFromDsh = createRequire(realpathSync(launcher))
const load = name => import(pathToFileURL(requireFromDsh.resolve('@deepseek-ai/' + name)))
const originalDir = process.cwd()
const home = mkdtempSync(join(tmpdir(), 'desk-pilot-dsh-'))
process.chdir(home)
process.env.HOME = home
process.env.DSH_HOME = join(home, '.dsh')

try {
  const { Context } = await load('cordis')
  const { default: Prompt } = await load('dsh-system-prompt')
  const { default: Tools } = await load('dsh-tools')
  const { apply } = await load('dsh-tool-registry-native')
  const { McpClientHost } = await load('dsh-mcp-client')
  const ctx = new Context()
  new Prompt(ctx, {})
  new Tools(ctx)
  apply(ctx)
  const host = new McpClientHost(ctx)
  const snippet = execFileSync(command, ['config', 'dsh'], { encoding: 'utf8', timeout: 5000 })
  const [patch] = requireFromDsh('yaml').parse(snippet)
  const [plugin] = patch.insert
  assert.equal(plugin.name, '@deepseek-ai/dsh-mcp-client')
  assert.deepEqual(plugin.config, {
    serverName: 'desk_pilot_demo', transport: 'stdio', command, args: ['demo'], env: {},
  })
  const config = host.validate({
    ...plugin.config, startupTimeoutMs: 15000, failOnStartupError: true,
  }, [])

  const broken = host.mount(host.validate({
    serverName: 'desk_pilot', transport: 'stdio', command: process.execPath,
    args: [fileURLToPath(new URL('./disconnect-demo.mjs', import.meta.url)), command],
    env: {}, startupTimeoutMs: 15000, failOnStartupError: true,
  }, []))
  try {
    await broken.ready
    const run = name => ctx.tools.get('mcp__desk_pilot__' + name)
      .execute({}, { signal: AbortSignal.timeout(5000) })
    assert.equal((await run('get_system_info')).structuredContent.dry_run, true)
    await assert.rejects(run('list_windows'), /closed|disconnected|EOF|transport/i)
    console.log('DSH reported a mid-call disconnect')
  } finally {
    await broken.dispose()
  }

  let previousRunSnapshotId = null
  for (let run = 1; run <= 2; run++) {
    const instance = host.mount(config)
    try {
      await instance.ready
      assert.equal(ctx.tools.getAll().length, 10)
      const call = async (name, args = {}) => {
        const tool = ctx.tools.get('mcp__desk_pilot_demo__' + name)
        assert(tool, 'Missing tool ' + name)
        const result = await tool.execute(args, { signal: AbortSignal.timeout(5000) })
        const textBlock = [...result.content].reverse().find(block => block.type === 'text')
        assert(textBlock, `${name} must include a JSON text block`)
        assert.deepEqual(result.structuredContent, JSON.parse(textBlock.text),
          `${name} structuredContent must match its JSON text block`)
        return result.content
      }
      const read = async (name, args) => JSON.parse((await call(name, args))[0].text)
      const info = await read('get_system_info')
      assert.equal(info.dry_run, true)
      assert.equal(info.permissions.native_backend_available, false)
      assert.equal(info.frontmost_app.name, 'DemoApp')
      await assert.rejects(call('click_ref', { ref_id: '@e1' }), /get_ui_tree/)
      const { windows } = await read('list_windows')
      const tree1 = await read('get_ui_tree', { app_name: 'DemoApp' })
      assert.equal(tree1.pid, windows[0].pid)
      assert(typeof tree1.snapshot_id === 'string' && tree1.snapshot_id.length > 0)
      const submit1 = tree1.elements.find(el => el.title === 'Submit')
      assert(submit1, 'Submit button missing from snapshot 1')
      if (previousRunSnapshotId) {
        await assert.rejects(
          call('click_ref', { ref_id: submit1.ref_id, snapshot_id: previousRunSnapshotId }),
          /snapshot_mismatch/
        )
      }
      const tree2 = await read('get_ui_tree', { app_name: 'DemoApp' })
      assert.notEqual(tree2.snapshot_id, tree1.snapshot_id)
      const submit2 = tree2.elements.find(el => el.title === 'Submit')
      assert(submit2 && submit2.ref_id !== submit1.ref_id, 'refs must not be reused across snapshots')
      await assert.rejects(call('click_ref', { ref_id: submit1.ref_id }), /ref_not_found/)
      await assert.rejects(
        call('click_ref', { ref_id: submit2.ref_id, snapshot_id: tree1.snapshot_id }),
        /snapshot_mismatch/
      )
      const pairedClick = await read('click_ref', {
        ref_id: submit2.ref_id,
        snapshot_id: tree2.snapshot_id,
      })
      assert.equal(pairedClick.dry_run, true)
      assert.deepEqual(pairedClick.clicked_at, { x: 250, y: 320 })

      const tree3 = await read('get_ui_tree', { app_name: 'DemoApp' })
      const submit3 = tree3.elements.find(el => el.title === 'Submit')
      assert(submit3 && submit3.ref_id !== submit2.ref_id)
      previousRunSnapshotId = tree3.snapshot_id

      for (const [name, args] of [
        ['click_ref', { ref_id: submit3.ref_id }],
        ['type_text', { text: '中文🚀' }],
        ['mouse_action', { action: 'click', x: 250, y: 320 }],
        ['press_hotkey', { keys: ['command', 'a'] }],
        ['scroll', { x: 250, y: 320, delta_x: 0, delta_y: -40 }],
        ['focus_app', { app_name: 'DemoApp' }],
      ]) {
        const plan = await read(name, args)
        assert.equal(plan.dry_run, true)
        if (name === 'type_text') assert.equal(plan.effective_mode, 'clipboard')
      }
      for (const format of ['png', 'jpeg']) {
        const [image, meta] = await call('take_screenshot', { format, max_width: 160 })
        assert.equal(image.mimeType, 'image/' + format)
        assert(Buffer.from(image.data, 'base64').length > 0)
        assert.match(JSON.parse(meta.text).warning, /Demo/)
      }
      console.log('DSH demo run %d passed all 10 tools', run)
    } finally {
      const closed = await instance.dispose()
      assert.equal(closed?.closeConfirmed, true)
    }
  }
} finally {
  process.chdir(originalDir)
  rmSync(home, { recursive: true, force: true })
}
