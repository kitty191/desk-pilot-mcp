import { createHash } from 'node:crypto'
import { readdir, readFile, writeFile } from 'node:fs/promises'
import { join } from 'node:path'

const directory = process.argv[2]
if (!directory) throw new Error('Usage: node scripts/release-manifest.mjs <release-directory>')
const allNames = await readdir(directory)
const tag = process.env.GITHUB_REF_NAME
if (!tag?.match(/^v[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z.-]+)?$/)) {
  throw new Error('GITHUB_REF_NAME must be a version tag such as v0.1.0')
}
const targets = [
  'aarch64-apple-darwin.tar.gz',
  'x86_64-apple-darwin.tar.gz',
  'x86_64-unknown-linux-gnu.tar.gz',
  'aarch64-unknown-linux-gnu.tar.gz',
  'x86_64-pc-windows-msvc.zip',
]
const names = targets.map(suffix => `desk-pilot-mcp-${tag}-${suffix}`)
const missing = names.filter(name => !allNames.includes(name))
if (missing.length) throw new Error(`Missing release archives: ${missing.join(', ')}`)
const checksums = []
for (const name of names) {
  const bytes = await readFile(join(directory, name))
  if (bytes.length === 0) throw new Error(`Release archive is empty: ${name}`)
  checksums.push(`${createHash('sha256').update(bytes).digest('hex')}  ${name}`)
}
await writeFile(join(directory, 'SHA256SUMS'), `${checksums.join('\n')}\n`, 'utf8')
