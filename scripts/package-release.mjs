import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { spawnSync } from 'node:child_process'
import { execFileSync } from 'node:child_process'

const [version, target, binaryPath] = process.argv.slice(2)
if (!version?.match(/^v[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?$/) || !target || !binaryPath) {
  throw new Error('Usage: node scripts/package-release.mjs <version-tag> <rust-target> <binary-path>')
}
const metadata = JSON.parse(execFileSync('cargo', ['metadata', '--no-deps', '--format-version', '1'], { encoding: 'utf8' }))
const packageVersion = metadata.packages.find(pkg => pkg.name === 'desk-pilot-mcp')?.version
if (version !== `v${packageVersion}`) {
  throw new Error(`Release tag ${version} does not match Cargo version v${packageVersion}`)
}
if (!/^(aarch64|x86_64)-(apple-darwin|unknown-linux-gnu|pc-windows-msvc)$/.test(target)) {
  throw new Error(`Unsupported release target: ${target}`)
}
if (target.includes('windows') !== process.platform.startsWith('win')) {
  throw new Error(`Build target ${target} must be packaged on its native runner`)
}

const binary = resolve(binaryPath)
const archive = `desk-pilot-mcp-${version}-${target}.${target.includes('windows') ? 'zip' : 'tar.gz'}`
const stage = mkdtempSync(join(tmpdir(), 'desk-pilot-release-'))
const dist = resolve('dist')
mkdirSync(dist, { recursive: true })
try {
  const exe = target.includes('windows') ? 'desk-pilot-mcp.exe' : 'desk-pilot-mcp'
  mkdirSync(join(stage, 'docs'))
  for (const [source, name] of [
    [binary, exe],
    ['README.md', 'README.md'],
    ['README_zh.md', 'README_zh.md'],
    ['LICENSE', 'LICENSE'],
    ['docs/install.md', join('docs', 'install.md')],
    ['docs/client-compatibility.md', join('docs', 'client-compatibility.md')],
    ['docs/tool-contract.md', join('docs', 'tool-contract.md')],
  ]) {
    copyFileSync(source, join(stage, name))
  }
  if (!target.includes('windows')) chmodSync(join(stage, exe), 0o755)

  const result = target.includes('windows')
    ? spawnSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command',
      `Compress-Archive -Path '${join(stage, '*').replaceAll("'", "''")}' -DestinationPath '${join(dist, archive).replaceAll("'", "''")}' -Force`],
    { stdio: 'inherit' })
    : spawnSync('tar', ['-czf', join(dist, archive), '-C', stage, '.'], { stdio: 'inherit' })
  if (result.error) throw result.error
  if (result.status !== 0) throw new Error(`Archive creation failed with exit code ${result.status}`)
  console.log(resolve(dist, archive))
} finally {
  rmSync(stage, { recursive: true, force: true })
}
