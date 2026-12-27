import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { createInterface } from 'node:readline'

const binary = process.argv[2]
assert(binary, 'Usage: node tests/release-smoke.mjs <binary-path>')
const child = spawn(binary, ['demo'], { stdio: ['pipe', 'pipe', 'ignore'] })
const exited = new Promise(resolve => child.once('exit', resolve))
const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]()
let requestId = 0

async function rpc(method, params, notification = false) {
  const id = ++requestId
  child.stdin.write(`${JSON.stringify({
    jsonrpc: '2.0', ...(notification ? {} : { id }), method, params,
  })}\n`)
  if (notification) return
  for (;;) {
    const line = await lines.next()
    assert(!line.done, `Unexpected EOF while waiting for ${method}`)
    const response = JSON.parse(line.value)
    if (response.id === id) return response
  }
}

const timer = setTimeout(() => child.kill('SIGKILL'), 20000)
try {
  const initialized = await rpc('initialize', {
    protocolVersion: '2025-11-25',
    capabilities: {},
    clientInfo: { name: 'desk-pilot-release-smoke', version: '1' },
  })
  assert.equal(initialized.result?.serverInfo?.name, 'desk-pilot-mcp')
  await rpc('notifications/initialized', {}, true)
  assert.equal((await rpc('tools/list', {})).result?.tools?.length, 10)
  const info = await rpc('tools/call', { name: 'get_system_info', arguments: {} })
  assert.equal(info.result?.structuredContent?.dry_run, true)
  assert.equal(info.result?.structuredContent?.frontmost_app?.name, 'DemoApp')
  console.log(`${binary} passed initialize, tools/list and demo tools/call`)
} finally {
  child.stdin.end()
}
assert.equal(await exited, 0, 'Binary did not exit cleanly after stdio EOF')
clearTimeout(timer)
