import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'

const serverName = 'desk_pilot_live'

function checkedResult(result, ToolError) {
  const data = result.structuredContent
  const text = result.content?.findLast(block => block.type === 'text')?.text
  assert.deepEqual(JSON.parse(text), data, 'MCP text and structured result differ')
  if (result.isError) throw new ToolError(data)
  return { data, content: result.content }
}

export async function startCodex({ binary, temp, processLines, ToolError }) {
  const profile = join(temp, 'codex-profile')
  mkdirSync(profile, { mode: 0o700 })
  const snippet = execFileSync(binary, ['config', 'codex', '--mode', 'live'], {
    encoding: 'utf8', timeout: 5000,
  })
  writeFileSync(join(profile, 'config.toml'), snippet, { mode: 0o600 })
  const pipe = processLines('codex', ['app-server'], {
    cwd: temp,
    env: { ...process.env, CODEX_HOME: profile },
  })
  let id = 0
  async function rpc(method, params) {
    const requestId = ++id
    pipe.send(JSON.stringify({ id: requestId, method, params }))
    const deadline = Date.now() + 15000
    while (true) {
      const response = await pipe.next(Math.max(1, deadline - Date.now()))
      if (response.id === requestId && !response.method) {
        if (response.error) throw new Error(`Codex ${method}: ${response.error.message}`)
        return response.result
      }
      if (response.id !== undefined && response.method) {
        throw new Error(`Unexpected Codex request: ${response.method}`)
      }
      assert.ok(Date.now() < deadline, `Codex timed out on ${method}`)
    }
  }
  try {
    await rpc('initialize', {
      clientInfo: { name: 'desk_pilot_test', version: '1' },
      capabilities: { experimentalApi: true },
    })
    pipe.send(JSON.stringify({ method: 'initialized' }))
    const thread = await rpc('thread/start', {
      ephemeral: true, cwd: temp, sandbox: 'read-only', approvalPolicy: 'never',
    })
    const threadId = thread.thread.id
    const { data } = await rpc('mcpServerStatus/list', { threadId, serverName, detail: 'toolsAndAuthOnly' })
    const tools = Object.keys(data.find(server => server.name === serverName)?.tools ?? {})
    return {
      tools,
      async call(name, args = {}) {
        const result = await rpc('mcpServer/tool/call', {
          threadId, server: serverName, tool: name, arguments: args,
        })
        return checkedResult(result, ToolError)
      },
      stop: pipe.stop,
    }
  } catch (error) {
    await pipe.stop()
    throw error
  }
}

export async function startDsh({ binary, temp, processLines, ToolError }) {
  const profile = join(temp, 'dsh-profile')
  mkdirSync(profile, { mode: 0o700 })
  const bridge = fileURLToPath(new URL('./dsh-native-bridge.mjs', import.meta.url))
  const launcher = execFileSync('which', ['dsh'], { encoding: 'utf8', timeout: 2000 }).trim()
  const pipe = processLines(process.execPath, [bridge, binary, launcher], {
    cwd: profile,
    env: { ...process.env, DSH_HOME: profile },
  })
  try {
    const { tools } = await pipe.next(18000)
    assert.ok(Array.isArray(tools), 'DSH did not report its MCP tools')
    return {
      tools,
      async call(name, args = {}) {
        pipe.send(JSON.stringify({ name, args }))
        const { result, error } = await pipe.next()
        if (error) {
          if (error.code === 'MCP_TOOL_ERROR') {
            // The native DSH registry turns isError into an exception carrying the text block.
            let data
            try { data = JSON.parse(error.message) } catch {}
            if (data?.code && data?.message) throw new ToolError(data)
          }
          throw new Error(`DSH ${name}: ${error.message}`)
        }
        return checkedResult(result, ToolError)
      },
      stop: pipe.stop,
    }
  } catch (error) {
    await pipe.stop()
    throw error
  }
}
