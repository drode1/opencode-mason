import assert from "node:assert/strict"
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { test } from "node:test"

// A stand-in that answers `lsp` after a delay and exits on the operation "crash".
const standin = `#!/usr/bin/env node
const { appendFileSync } = require("node:fs")
appendFileSync(process.env.MASON_TEST_LOG, "start\\n")
const queue = []
let busy = false
async function next() {
  if (busy || !queue.length) return
  busy = true
  const parts = queue.shift().split("\\t")
  if (parts[4] === "crash") process.exit(3)
  if (parts[4] === "slow") await new Promise((resolve) => setTimeout(resolve, 300))
  process.stdout.write(["v1", "ok", parts[1], Buffer.from(parts[4] ?? "").toString("base64")].join("\\t") + "\\n")
  busy = false
  next()
}
require("node:readline").createInterface({ input: process.stdin }).on("line", (line) => { queue.push(line); next() })
`

test("a cancel keeps the sidecar and a crash starts it again", async (t) => {
  const root = await mkdtemp(join(tmpdir(), "opencode-mason-recovery-"))
  const executable = join(root, "sidecar.cjs")
  const log = join(root, "starts")
  await writeFile(executable, standin)
  await chmod(executable, 0o755)
  process.env.OPENCODE_MASON_SIDECAR = executable
  process.env.MASON_TEST_LOG = log
  const mason = await import("../src/sidecar.mjs")
  t.after(async () => {
    await mason.shutdownMasonSidecar()
    delete process.env.OPENCODE_MASON_SIDECAR
    await rm(root, { recursive: true, force: true })
  })
  const starts = async () => (await readFile(log, "utf8")).trim().split("\n").length
  const lsp = (operation, signal) => mason.masonLsp({ root, file: root, operation }, signal)

  await mason.ensureMasonSidecar({ requestLua: "a", debugLua: "b" })
  const cancel = new AbortController()
  const slow = lsp("slow", cancel.signal)
  setTimeout(() => cancel.abort(), 50)
  await assert.rejects(slow, /interrupted/)
  assert.deepEqual(await lsp("after"), ["after"])
  assert.equal(await starts(), 1)

  await assert.rejects(lsp("crash"), /exited/)
  assert.deepEqual(await lsp("again"), ["again"])
  assert.equal(await starts(), 2)
})
