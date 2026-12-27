// Test-only stdio proxy. Drop the first list_windows request after discovery.
import { spawn } from 'node:child_process'
import { createInterface } from 'node:readline'

const demo = spawn(process.argv[2], ['demo'], { stdio: ['pipe', 'pipe', 'inherit'] })
demo.stdout.pipe(process.stdout)
demo.on('exit', code => {
  process.stdin.destroy()
  process.exitCode = code ?? 1
})
const requests = createInterface({ input: process.stdin })
for await (const line of requests) {
  const req = JSON.parse(line)
  if (req.method === 'tools/call' && req.params?.name === 'list_windows') break
  demo.stdin.write(line + '\n')
}
demo.stdin.end()
