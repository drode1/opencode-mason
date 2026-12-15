import { spawn } from "node:child_process"
import { realpath, stat } from "node:fs/promises"
import { homedir } from "node:os"
import { extname, isAbsolute, join, relative, resolve } from "node:path"
import { createInterface } from "node:readline"
import { fileURLToPath } from "node:url"

const bridge = fileURLToPath(new URL("./debug.lua", import.meta.url))
const adapters = { ".py": "python", ".go": "go", ".sh": "bash", ".bash": "bash" }
const actions = ["launch", "status", "stack", "variables", "next", "stepIn", "stepOut", "continue", "stop"]
const idleMs = 10 * 60_000

// One headless Neovim per debugging session. Its stdin is private to this plugin.
function open(root, forget) {
  const { HOME = homedir(), XDG_DATA_HOME = join(HOME, ".local/share"), TMPDIR, PATH } = process.env
  const bin = join(XDG_DATA_HOME, "nvim/mason/bin")
  const child = spawn("nvim", ["--headless", "-u", "NONE", "-i", "NONE", "-n", "-c", "lua dofile(vim.env.MASON_DAP_BRIDGE)"], {
    cwd: root, detached: true,
    env: {
      HOME, XDG_DATA_HOME, TMPDIR, LANG: "en_US.UTF-8", MASON_DAP_BRIDGE: bridge,
      PATH: [bin, "/opt/homebrew/bin", "/usr/local/bin", PATH].join(":"),
      GOPROXY: "off", GOTOOLCHAIN: "local", PYTHONDONTWRITEBYTECODE: "1",
    },
  })
  let pending, idle, closing = false, errors = ""
  function close() {
    if (closing) return
    closing = true
    clearTimeout(idle)
    forget()
    child.stdin.end()
    if (child.exitCode !== null || child.signalCode || !child.pid) return
    const kill = setTimeout(() => {
      if (child.pid && child.exitCode === null && !child.signalCode) {
        try { process.kill(-child.pid, "SIGKILL") } catch { /* exited */ }
      }
    }, 4500)
    child.once("exit", () => clearTimeout(kill))
  }
  function fail(err) {
    pending?.reject(err)
    close()
  }
  child.on("error", fail)
  child.stdin.on("error", fail)
  child.stderr.setEncoding("utf8").on("data", text => { errors = (errors + text).slice(-1024) })
  child.on("exit", () => fail(new Error(errors || "Debug host exited")))
  createInterface({ input: child.stdout }).on("line", line => {
    try {
      const result = JSON.parse(line)
      if (result.error) fail(new Error(result.error))
      else pending?.resolve(result)
    } catch (err) { fail(err) }
  })
  return {
    root, close,
    async request(command, signal) {
      if (pending || closing) throw new Error("Debugger busy or closed")
      clearTimeout(idle)
      const abort = () => fail(new Error("Debug request interrupted"))
      const timeout = setTimeout(() => fail(new Error(errors || "Debug host timeout")), 35_000)
      try {
        const result = await new Promise((resolve, reject) => {
          pending = { resolve, reject }
          if (signal.aborted) return abort()
          signal.addEventListener("abort", abort, { once: true })
          child.stdin.write(JSON.stringify(command) + "\n")
        })
        if (result.state === "ended") close()
        return result
      } finally {
        signal.removeEventListener("abort", abort)
        clearTimeout(timeout)
        pending = undefined
        if (!closing) idle = setTimeout(close, idleMs)
      }
    },
  }
}

export default {
  id: "mason-dap",
  async setup(ctx) {
    const sessions = new Map()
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
        const authorize = (action, resources) => ctx.permission.assert({
          sessionID, agent, source: { type: "tool", messageID, id },
          action, resources, save: [resources[0]],
        })
        let host = sessions.get(sessionID)
        if (host && host.root !== root) { host.close(); host = undefined }
        let command = { action: input.action, names: input.names }
        if (input.action === "launch") {
          if (host) throw new Error("Stop the current debugger first")
          if (!input.path) throw new Error("launch requires path")
          const file = await realpath(resolve(root, input.path))
          const path = relative(root, file)
          if (isAbsolute(path) || path.startsWith("../") || !(await stat(file)).isFile()) {
            throw new Error("Expected a regular file inside the session directory")
          }
          const adapter = adapters[extname(file)]
          if (!adapter) throw new Error("Expected .py, .go, .sh or .bash")
          if (adapter === "bash" && !/^[\w./+-]+$/.test(file)) {
            throw new Error("bash-debug-adapter requires a simple path without shell metacharacters")
          }
          const args = input.args ?? []
          if (args.some(arg => /[\0\r\n]/.test(arg))) throw new Error("Expected single-line arguments")
          if (adapter === "bash" && args.some(arg => !/^[\w./:=+@ -]*$/.test(arg))) {
            throw new Error("Unsupported metacharacter in Bash arguments")
          }
          const launch = JSON.stringify([adapter, path, ...args])
          await authorize("read", [path, file])
          await authorize("shell", [launch])
          await authorize("dap", [launch])
          if (sessions.has(sessionID) || signal.aborted || controller.signal.aborted) throw new Error("Launch superseded")
          command = { action: "launch", adapter, file, args, breakpoints: input.breakpoints ?? [] }
          host = open(root, () => sessions.delete(sessionID))
          sessions.set(sessionID, host)
        }
        if (!host) return { content: JSON.stringify({ state: "idle" }) }
        const result = await host.request(command, signal)
        return { content: JSON.stringify(result) }
      },
    }))
    void (async () => {
      for await (const event of ctx.event.subscribe({ types: ["session.deleted", "session.moved"], signal: controller.signal })) {
        sessions.get(event.data.sessionID)?.close()
      }
    })().catch(() => { /* reload also disposes all hosts */ })
    return async () => {
      controller.abort()
      for (const host of sessions.values()) host.close()
      await registration.dispose()
    }
  },
}
