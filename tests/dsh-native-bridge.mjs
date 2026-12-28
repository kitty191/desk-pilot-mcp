// Run DSH's own stdio client and tool registry in the harness's temporary profile.
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { realpathSync } from 'node:fs'
import { createInterface } from 'node:readline'
import { createDshHost } from './dsh-test-host.mjs'

const [binary, launcher] = process.argv.slice(2)
assert(binary && launcher && realpathSync(process.env.DSH_HOME ?? '.') === process.cwd(),
  'Use the native acceptance harness with a disposable DSH profile')
const { context, host, parseYaml } = await createDshHost(launcher)
const snippet = execFileSync(binary, ['config', 'dsh', '--mode', 'live'], {
  encoding: 'utf8', timeout: 5000,
})
const [patch] = parseYaml(snippet)
const [plugin] = patch.insert
assert.equal(plugin.config.serverName, 'desk_pilot_live')
assert.deepEqual(plugin.config.args, ['serve'])
const instance = host.mount(host.validate({
  ...plugin.config, startupTimeoutMs: 15000, failOnStartupError: true,
}, []))

const send = message => process.stdout.write(JSON.stringify(message) + '\n')
try {
  await instance.ready
  send({ tools: context.tools.getAll().map(tool => tool.name) })
  for await (const line of createInterface({ input: process.stdin })) {
    const { name, args } = JSON.parse(line)
    try {
      const tool = context.tools.get('mcp__desk_pilot_live__' + name)
      assert(tool, `Missing tool ${name}`)
      const result = await tool.execute(args, { signal: AbortSignal.timeout(6500) })
      send({ result })
    } catch (error) {
      send({ error: { code: error.code, message: error.message } })
    }
  }
} finally {
  const closed = await instance.dispose()
  assert.equal(closed?.closeConfirmed, true)
}
