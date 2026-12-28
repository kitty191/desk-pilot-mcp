import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, rmSync, statSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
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
const dist = resolve('dist')
mkdirSync(dist, { recursive: true })
const temp = mkdtempSync(join(tmpdir(), 'desk-pilot-release-'))
const stage = join(temp, 'stage')
const extracted = join(temp, 'extracted')
const output = join(dist, archive)
try {
  const exe = target.includes('windows') ? 'desk-pilot-mcp.exe' : 'desk-pilot-mcp'
  mkdirSync(stage)
  mkdirSync(join(stage, 'docs'))
  mkdirSync(join(stage, 'examples'))
  const files = [
    [binary, exe],
    ['README.md', 'README.md'],
    ['README_zh.md', 'README_zh.md'],
    ['LICENSE', 'LICENSE'],
    ['docs/install.md', join('docs', 'install.md')],
    ['docs/client-compatibility.md', join('docs', 'client-compatibility.md')],
    ['docs/tool-contract.md', join('docs', 'tool-contract.md')],
    ['examples/dsh.cordis.patch.yml', join('examples', 'dsh.cordis.patch.yml')],
  ]
  for (const [source, name] of files) {
    copyFileSync(source, join(stage, name))
  }
  if (!target.includes('windows')) chmodSync(join(stage, exe), 0o755)

  mkdirSync(extracted)
  if (target.includes('windows')) {
    execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', `
      $ErrorActionPreference = 'Stop'
      Compress-Archive -Path * -DestinationPath $env:ARCHIVE_PATH -Force
      Expand-Archive -LiteralPath $env:ARCHIVE_PATH -DestinationPath $env:EXTRACT_PATH
    `], { cwd: stage, stdio: 'inherit', env: { ...process.env, ARCHIVE_PATH: output, EXTRACT_PATH: extracted } })
  } else {
    execFileSync('tar', ['-czf', output, '-C', stage, '.'])
    execFileSync('tar', ['-xzf', output, '-C', extracted])
  }
  for (const [, name] of files) {
    const entry = statSync(join(extracted, name))
    if (!entry.isFile() || !entry.size) throw new Error(`Invalid archive entry: ${name}`)
  }
  const installed = join(extracted, exe)
  execFileSync(installed, ['self-test', '--json'], { cwd: extracted, stdio: 'inherit', timeout: 30000 })
  execFileSync(process.execPath, ['tests/release-smoke.mjs', installed], { stdio: 'inherit', timeout: 30000 })
  console.log(output)
} finally {
  rmSync(temp, { recursive: true, force: true })
}
