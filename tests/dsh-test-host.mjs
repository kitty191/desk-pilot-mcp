import { realpathSync } from 'node:fs'
import { createRequire } from 'node:module'
import { pathToFileURL } from 'node:url'

export async function createDshHost(launcher) {
  const requireFromDsh = createRequire(realpathSync(launcher))
  const load = name => import(pathToFileURL(requireFromDsh.resolve('@deepseek-ai/' + name)))
  const { Context } = await load('cordis')
  const { default: Prompt } = await load('dsh-system-prompt')
  const { default: Tools } = await load('dsh-tools')
  const { apply } = await load('dsh-tool-registry-native')
  const { McpClientHost } = await load('dsh-mcp-client')
  const context = new Context()
  // DSH 0.4 reads volatile options through getters. Earlier versions accept
  // this options object and ignore the extra fields in this test host.
  const defaults = {
    toolOrder: undefined, includeHarnessIdentity: true, includeRuntimeContext: true,
    personaPrefix: '', personaSuffix: '',
  }
  const promptConfig = Object.fromEntries(Object.entries(defaults).map(([key, value]) => [key, { get: () => value }]))
  new Prompt(context, promptConfig)
  new Tools(context)
  apply(context)
  return { context, host: new McpClientHost(context), parseYaml: requireFromDsh('yaml').parse }
}
