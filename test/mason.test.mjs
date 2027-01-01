import assert from "node:assert/strict"
import { execFileSync } from "node:child_process"
import { chmod, mkdir, mkdtemp, readFile, realpath, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { setTimeout as delay } from "node:timers/promises"
import { test } from "node:test"
import plugin from "../index.js"
import { resolveMasonSidecarPath } from "../src/sidecar.mjs"

/**
 * Stands in for Neovim. With `-l` it answers one LSP request, otherwise it is the debugger bridge.
 * The name of the project file selects what it does; "end" in the log means that the bridge had the
 * time to end the debugged program.
 */
const neovim = `#!${process.execPath}
const { appendFileSync } = require("node:fs")
const log = (event) => appendFileSync(__dirname + "/log", event + "\\n")
const args = process.argv.slice(2)
const lsp = args.indexOf("-l")
if (lsp >= 0) {
  const [, , file, root, operation, line, column] = args.slice(lsp)
  log("lsp")
  if (file.includes("broken")) { console.error("language server failed"); process.exit(1) }
  const answer = file.includes("refused") ? { error: "no server" } : { file, root, operation, line, column, big: "я".repeat(40000) }
  setTimeout(() => process.stdout.write(JSON.stringify(answer)), file.includes("endless") ? 20000 : file.includes("slow") ? 700 : 0)
} else {
  log("start")
  let state = "stopped", stuck = false
  require("node:readline").createInterface({ input: process.stdin }).on("line", (line) => {
    const command = JSON.parse(line)
    if (command.file?.includes("broken")) { console.error("module 'dap' not found"); process.exit(1) }
    if (command.file?.includes("stuck")) {
      const program = require("node:child_process").spawn("sleep", ["60"], { stdio: "ignore" })
      log("program " + program.pid)
      stuck = true
    }
    if (command.action === "continue") return
    if (command.action === "stop") state = "ended"
    const answer = Buffer.from(JSON.stringify({ state, command, environment: Object.keys(process.env), output: "яя" }) + "\\n")
    // The bridge keeps the last 4096 bytes of the output, so it can start in the middle of a character.
    process.stdout.write(Buffer.concat([answer.subarray(0, answer.lastIndexOf("яя")), answer.subarray(answer.lastIndexOf("яя") + 1)]))
  }).on("close", () => { if (!stuck) setTimeout(() => { log("end"); process.exit() }, 100) })
}
`

async function harness(t) {
  const home = await realpath(await mkdtemp(join(tmpdir(), "opencode-mason-")))
  const bin = join(home, "nvim", "mason", "bin")
  await mkdir(bin, { recursive: true })
  await writeFile(join(bin, "nvim"), neovim)
  await chmod(join(bin, "nvim"), 0o755)
  const saved = { ...process.env }
  Object.assign(process.env, { XDG_DATA_HOME: home, FIXTURE_TOKEN: "secret" })
  const stops = []
  t.after(async () => {
    for (const stop of stops) await stop()
    for (const name of ["XDG_DATA_HOME", "FIXTURE_TOKEN"]) {
      if (saved[name] === undefined) delete process.env[name]
      else process.env[name] = saved[name]
    }
    await delay(300)
    await rm(home, { recursive: true, force: true })
  })
  const events = async () => (await readFile(join(bin, "log"), "utf8").catch(() => "")).split("\n").filter(Boolean)
  return {
    events,
    /** Waits until the log holds this many events of a kind. */
    async seen(event, count) {
      const found = async () => (await events()).filter((item) => item === event).length
      for (let attempt = 0; attempt < 60 && await found() < count; attempt += 1) await delay(50)
      assert.equal(await found(), count, event)
    },
    /** One plugin instance, as OpenCode creates for every open folder. */
    async open(name) {
      const root = join(home, name)
      await mkdir(root, { recursive: true })
      const tools = {}
      let send
      const stop = await plugin.setup({
        session: { get: async () => ({ location: { directory: root } }) },
        event: { async *subscribe({ signal }) { while (!signal.aborted) yield await new Promise((resolve) => { send = resolve }) } },
        permission: { assert: async () => {} },
        tool: { transform: async (edit) => { edit({ add: (tool) => { tools[tool.name] = tool.execute } }); return { dispose() {} } } },
      })
      stops.push(stop)
      const run = (tool) => async (input, { sessionID = name, signal = new AbortController().signal } = {}) => {
        if (input.path) await writeFile(join(root, input.path), "")
        return JSON.parse((await tools[tool](input, { sessionID, signal })).content)
      }
      return { root, stop, lsp: run("lsp"), dap: run("dap"), send: (event) => send(event) }
    },
  }
}

test("LSP requests do not wait for each other and pass names and long answers unchanged", async (t) => {
  const { open } = await harness(t)
  const folder = await open("папка с пробелом")
  const finished = []
  const slow = folder.lsp({ path: "slow.py", operation: "diagnostics" }).then(() => finished.push("slow"))
  const answer = await folder.lsp({ path: "мой \"файл\" 🙂.py", operation: "hover", line: 2, column: 7 })
  finished.push("quick")
  await slow
  assert.deepEqual(finished, ["quick", "slow"])
  assert.deepEqual(
    [answer.file, answer.root, answer.operation, answer.line, answer.column, answer.big.length],
    [join(folder.root, "мой \"файл\" 🙂.py"), folder.root, "hover", "2", "7", 40_000],
  )
  await assert.rejects(folder.lsp({ path: "refused.py", operation: "hover" }), /no server/)
  await assert.rejects(folder.lsp({ path: "broken.py", operation: "hover" }), /language server failed/)
})

test("a debugger keeps its state between calls and other chats and folders cannot end it", async (t) => {
  const { open, seen } = await harness(t)
  const [first, second] = [await open("first"), await open("second")]
  const start = await first.dap({ action: "launch", path: "a.py", args: ["x y", "\"я\""], breakpoints: [3, 5] })
  assert.deepEqual(start.command, {
    action: "launch", adapter: "python", file: join(first.root, "a.py"), args: ["x y", "\"я\""], breakpoints: [3, 5],
  })
  assert.equal(start.output.at(-1), "я")
  assert.equal(start.environment.includes("FIXTURE_TOKEN"), false, "the program does not see OpenCode's tokens")
  await assert.rejects(first.dap({ action: "launch", path: "a.py" }), /Stop/)
  assert.equal((await first.dap({ action: "status" }, { sessionID: "other" })).state, "idle")

  await second.dap({ action: "launch", path: "b.py" })
  await assert.rejects(first.dap({ action: "launch", path: "broken.py" }, { sessionID: "other" }), /module 'dap' not found/)
  await second.stop()
  await seen("end", 1)
  assert.equal((await first.dap({ action: "status" })).state, "stopped")

  assert.equal((await first.dap({ action: "stop" })).state, "ended")
  assert.equal((await first.dap({ action: "status" })).state, "idle")
  await seen("start", 3)
})

test("variables without names asks for all of them", async (t) => {
  const { open } = await harness(t)
  const { dap } = await open("folder")
  await dap({ action: "launch", path: "a.py" })
  assert.deepEqual((await dap({ action: "variables" })).command, { action: "variables" })
  assert.deepEqual((await dap({ action: "variables", names: ["a", "б"] })).command, { action: "variables", names: ["a", "б"] })
})

test("a cancel, a deleted chat and idle time let Neovim end the program", async (t) => {
  const { open, seen } = await harness(t)
  const { dap, lsp, send } = await open("folder")
  const launch = { action: "launch", path: "a.py" }

  await dap(launch)
  const cancel = new AbortController()
  const running = dap({ action: "continue" }, { signal: cancel.signal })
  await delay(50)
  cancel.abort()
  await assert.rejects(running, /interrupted/)
  await seen("end", 1)
  assert.equal((await dap({ action: "status" })).state, "idle")

  await dap(launch)
  send({ type: "session.deleted", data: { sessionID: "folder" } })
  await seen("end", 2)

  await dap(launch)
  t.mock.timers.enable({ apis: ["setTimeout"] })
  await dap({ action: "status" })
  t.mock.timers.tick(9 * 60_000)
  assert.equal((await dap({ action: "status" })).state, "stopped", "a call starts the idle time again")
  t.mock.timers.tick(10 * 60_000)
  t.mock.timers.reset()
  await seen("end", 3)
  assert.equal((await dap({ action: "status" })).state, "idle")

  const query = new AbortController()
  const started = Date.now()
  setTimeout(() => query.abort(), 100)
  await assert.rejects(lsp({ path: "endless.py", operation: "hover" }, { signal: query.signal }), /interrupted/)
  assert.ok(Date.now() - started < 10_000, "a cancelled request does not wait for its answer")
})

test("a Neovim that does not end is killed together with the debugged program", async (t) => {
  const { open, events } = await harness(t)
  const { dap, send } = await open("folder")
  await dap({ action: "launch", path: "stuck.py" })
  const program = Number((await events()).find((event) => event.startsWith("program")).split(" ")[1])
  const alive = async () => {
    // In a CI container nothing collects an orphan, so a killed program stays in the process list as a zombie.
    if (/\) Z /.test(await readFile(`/proc/${program}/stat`, "utf8").catch(() => ""))) return false
    try {
      return process.kill(program, 0)
    } catch {
      return false
    }
  }
  assert.equal(await alive(), true)
  send({ type: "session.deleted", data: { sessionID: "folder" } })
  for (let attempt = 0; attempt < 80 && await alive(); attempt += 1) await delay(100)
  assert.equal(await alive(), false)
})

test("the sidecar answers a malformed request and goes on with the next one", () => {
  const field = (text) => Buffer.from(text).toString("base64")
  const input = [
    "v1\tlsp", "v2", "v2\tunknown", "v2\tlaunch\tL2E=", "v2\taction\tstatus", "v2\tlsp\t***",
    `v2\tprepare_launch\t${field("/")}\t${field("/missing.py")}\t`, `v2\tprepare_launch\t${field("/tmp")}\t${field("/etc/passwd")}\t`,
  ].join("\n") + "\n"
  const answers = execFileSync(resolveMasonSidecarPath(), [], { input, encoding: "utf8" }).trim().split("\n")
  assert.deepEqual(answers.map((line) => line.split("\t")[1]), Array(8).fill("error"))
})
