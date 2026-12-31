import { realpath } from "node:fs/promises"
import { resolve } from "node:path"
import { MasonSidecar } from "./src/sidecar.mjs"

const actions = ["launch", "status", "stack", "variables", "next", "stepIn", "stepOut", "continue", "stop"]
const idleMs = 10 * 60_000

/** The debugger of one chat. It closes itself after an error, at the end of the program and when idle. */
class Debugger {
  constructor(root, sidecar, forget) {
    Object.assign(this, { root, sidecar, forget })
  }

  close() {
    clearTimeout(this.idle)
    this.forget()
    this.sidecar.close()
  }

  async run(request) {
    clearTimeout(this.idle)
    try {
      const [content] = await request(this.sidecar)
      const { error, state } = JSON.parse(content)
      if (error) throw new Error(error)
      clearTimeout(this.idle)
      if (state === "ended") this.close()
      else this.idle = setTimeout(() => this.close(), idleMs).unref()
      return { content }
    } catch (error) {
      this.close()
      throw error
    }
  }
}

export async function registerDap(ctx) {
  const debuggers = new Map()
  const controller = new AbortController()
  const registration = await ctx.tool.transform(editor => editor.add({
    name: "dap",
    description: "Debug a local Python, Go or Bash project file through Mason. Launch with path and one-based breakpoint lines. One debugger per chat. At a stop use stack, variables (optional names), next, stepIn, stepOut, continue or stop. Check status if running. Closes after 10 idle minutes.",
    options: { codemode: false },
    input: {
      type: "object", required: ["action"], additionalProperties: false,
      properties: {
        action: { type: "string", enum: actions },
        path: { type: "string", minLength: 1 },
        breakpoints: { type: "array", items: { type: "integer", minimum: 1 }, maxItems: 64 },
        args: { type: "array", items: { type: "string" }, maxItems: 64 },
        names: { type: "array", items: { type: "string" }, maxItems: 32 },
      },
    },
    async execute(input, context) {
      const { sessionID, agent, messageID, id, signal } = context
      const { location } = await ctx.session.get({ sessionID })
      const root = await realpath(location.directory)
      let current = debuggers.get(sessionID)
      if (current && current.root !== root) {
        current.close()
        current = undefined
      }
      if (input.action !== "launch") {
        if (!current) return { content: '{"state":"idle"}' }
        return current.run((sidecar) => sidecar.action(input.action, input.names ?? [], signal))
      }
      if (current) throw new Error("Stop the current debugger first")
      if (!input.path) throw new Error("launch requires path")
      const file = resolve(root, input.path)
      const sidecar = new MasonSidecar()
      try {
        const [path, descriptor] = await sidecar.prepareLaunch({
          root, file, args: input.args ?? [], breakpoints: input.breakpoints ?? [],
        }, signal)
        const authorize = (action, resources) => ctx.permission.assert({
          sessionID, agent, source: { type: "tool", messageID, id },
          action, resources, save: [resources[0]],
        })
        await authorize("read", [path, resolve(root, path)])
        await authorize("shell", [descriptor])
        await authorize("dap", [descriptor])
        if (debuggers.has(sessionID) || signal.aborted || controller.signal.aborted) throw new Error("Launch superseded")
      } catch (error) {
        sidecar.close()
        throw error
      }
      const started = new Debugger(root, sidecar, () => {
        if (debuggers.get(sessionID) === started) debuggers.delete(sessionID)
      })
      debuggers.set(sessionID, started)
      return started.run((sidecar) => sidecar.launch(signal))
    },
  }))
  void (async () => {
    for await (const event of ctx.event.subscribe({ types: ["session.deleted", "session.moved"], signal: controller.signal })) {
      debuggers.get(event.data.sessionID)?.close()
    }
  })().catch(() => {})
  return async () => {
    controller.abort()
    for (const current of debuggers.values()) current.close()
    await registration.dispose()
  }
}
