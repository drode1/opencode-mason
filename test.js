import test from "node:test"
import assert from "node:assert/strict"
import { mkdtemp, realpath, rm, symlink, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import plugin from "./index.js"

async function fixture(t, permission = () => {}) {
  const root = await realpath(await mkdtemp(join(tmpdir(), "mason-dap-")))
  t.after(() => rm(root, { recursive: true, force: true }))
  let tool
  const dispose = await plugin.setup({
    session: { get: async () => ({ location: { directory: root } }) },
    event: { async *subscribe() {} },
    permission: { assert: permission },
    tool: { transform(fn) { fn({ add(value) { tool = value } }); return { dispose() {} } } },
  })
  t.after(dispose)
  const call = async (action, opts = {}, sessionID = "first") => {
    const result = await tool.execute({ action, ...opts }, { sessionID, signal: new AbortController().signal })
    return JSON.parse(result.content)
  }
  return { root, call }
}

test("require project file and launch permission before starting a debugger", async t => {
  const actions = []
  const { root, call } = await fixture(t, ({action}) => {
    actions.push(action)
    if (action === "dap") throw new Error("denied")
  })
  await symlink(new URL("./test.js", import.meta.url), join(root, "outside.py"))
  await assert.rejects(call("launch", { path: "outside.py" }), /inside/)
  assert.deepEqual(actions, [])
  await writeFile(join(root, "test.py"), "print('not run')\n")
  await assert.rejects(call("launch", { path: "test.py" }), /denied/)
  assert.deepEqual(actions, ["read", "shell", "dap"])
  assert.equal((await call("status")).state, "idle")
})

const demos = [
  ["py", 2, "answer = 41\nanswer += 1\nprint(answer)\n"],
  ["go", 5, 'package main\nimport "fmt"\nfunc main() {\n answer := 41\n answer++\n fmt.Println(answer)\n}\n'],
  ["sh", 3, "#!/usr/bin/env bash\nanswer=41\nanswer=$((answer + 1))\necho \"$answer\"\n"],
]
for (const [ext, line, demo] of demos) {
  test(`Mason .${ext}: stop, inspect, step and finish in the same session`, async t => {
    const { root, call } = await fixture(t)
    const path = "demo." + ext
    await writeFile(join(root, path), demo)
    const args = { path, breakpoints: [line] }
    const start = await call("launch", args)
    assert.equal(start.frame?.line, line, JSON.stringify(start))
    assert.equal((await call("status", {}, "other")).state, "idle")
    await assert.rejects(call("launch", args), /Stop/)
    assert.equal((await call("stack")).stack[0].line, line)
    const value = async () => (await call("variables", {names: ["answer"]})).variables.find(v => v.name === "answer").value
    assert.match(await value(), /^'?41'?$/)
    assert.equal((await call("next")).frame.line, line + 1)
    assert.match(await value(), /^'?42'?$/)
    assert.equal((await call("continue")).state, "ended")
    assert.equal((await call("status")).state, "idle")
  })
}

test("stop releases the session without continuing the program", async t => {
  const { root, call } = await fixture(t)
  await writeFile(join(root, "stop.py"), "print('not yet')\n")
  assert.equal((await call("launch", {path: "stop.py", breakpoints: [1]})).state, "stopped")
  assert.equal((await call("stop")).state, "ended")
  assert.equal((await call("status")).state, "idle")
})
