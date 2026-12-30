import { accessSync, constants } from "node:fs"
import { spawn } from "node:child_process"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { createInterface } from "node:readline"

const PROTOCOL = "v1"
// Longer than every limit inside the sidecar and its Neovim scripts, so only a stuck one reaches it.
const REQUEST_LIMIT_MS = 45_000
let selectedSidecar
let client
let scripts

function executableName() {
  return process.platform === "win32" ? "opencode-mason-sidecar.exe" : "opencode-mason-sidecar"
}

function packageRoot() {
  return dirname(dirname(fileURLToPath(import.meta.url)))
}

function localSidecarPath() {
  const root = packageRoot()
  const executable = executableName()
  const packaged = join(root, "dist", "sidecar", `${process.platform}-${process.arch}`, executable)
  try {
    accessSync(packaged, constants.X_OK)
    return packaged
  } catch {
    // Continue with a source-checkout build.
  }
  for (const profile of ["release", "debug"]) {
    const local = join(root, "rust", "mason-core", "target", profile, executable)
    try {
      accessSync(local, constants.X_OK)
      return local
    } catch {
      // Try the next local profile.
    }
  }
}

export function resolveMasonSidecarPath() {
  if (selectedSidecar) return selectedSidecar
  const configured = process.env.OPENCODE_MASON_SIDECAR?.trim()
  if (configured) {
    selectedSidecar = configured
    return selectedSidecar
  }
  selectedSidecar = localSidecarPath()
  if (selectedSidecar) return selectedSidecar
  throw new Error("OpenCode Mason Rust sidecar is unavailable; build or install a package containing the platform binary")
}

function encode(value) {
  return Buffer.from(value, "utf8").toString("base64")
}

function decode(value) {
  return Buffer.from(value, "base64").toString("utf8")
}

class SidecarClient {
  constructor(executable) {
    this.child = spawn(executable, [], {
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
      // Its own process group, so stopping a stuck sidecar also stops its Neovim processes.
      detached: process.platform !== "win32",
    })
    this.lines = createInterface({ input: this.child.stdout })
    this.pending = undefined
    this.queue = Promise.resolve()
    this.errorText = ""
    this.dead = false
    this.lines.on("line", line => this.onLine(line))
    this.child.stderr.setEncoding("utf8").on("data", text => {
      this.errorText = (this.errorText + text).slice(-2048)
    })
    this.child.stdin.on("error", () => {
      // The exit handler reports why the sidecar stopped reading.
    })
    this.child.on("error", error => {
      this.dead = true
      this.fail(error)
    })
    this.child.on("exit", (code, signal) => {
      this.dead = true
      this.fail(new Error(this.errorText || `Mason sidecar exited (${code ?? signal ?? "unknown"})`))
    })
  }

  onLine(line) {
    const pending = this.pending
    if (!pending) return
    this.pending = undefined
    pending.release()
    try {
      const parts = line.split("\t")
      if (parts[0] !== PROTOCOL) throw new Error("OpenCode Mason Rust sidecar returned an unsupported protocol")
      if (parts[1] === "error") throw new Error(decode(parts[2] ?? "") || "OpenCode Mason Rust sidecar rejected the request")
      if (parts[1] === "none") {
        if (parts[2] !== pending.command || parts.length !== 3) throw new Error("OpenCode Mason Rust sidecar returned an invalid empty response")
        pending.resolve([])
        return
      }
      if (parts[1] !== "ok" || parts[2] !== pending.command) {
        throw new Error("OpenCode Mason Rust sidecar returned an invalid response status")
      }
      pending.resolve(parts.slice(3).map(decode))
    } catch (error) {
      pending.reject(error)
    }
  }

  fail(error) {
    const pending = this.pending
    this.pending = undefined
    if (pending) {
      pending.release()
      pending.reject(error)
    }
  }

  call(command, fields, signal) {
    const answer = this.queue.then(() => this.perform(command, fields, signal))
    this.queue = answer.catch(() => {})
    if (!signal) return answer
    // A cancel frees only its caller. The sidecar finishes the step and drops the answer: killing it
    // would end the debuggers of every other session.
    return new Promise((resolve, reject) => {
      const interrupted = () => reject(new Error("Mason sidecar request interrupted"))
      if (signal.aborted) interrupted()
      signal.addEventListener("abort", interrupted, { once: true })
      answer.then(resolve, reject).finally(() => signal.removeEventListener("abort", interrupted))
    })
  }

  perform(command, fields, signal) {
    if (this.dead) throw new Error("OpenCode Mason Rust sidecar is closed")
    if (signal?.aborted) throw new Error("Mason sidecar request interrupted")
    const request = [PROTOCOL, command, ...fields].join("\t") + "\n"
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => this.close(new Error(`Mason sidecar did not answer ${command} in time`)), REQUEST_LIMIT_MS)
      this.pending = { command, resolve, reject, release: () => clearTimeout(timer) }
      this.child.stdin.write(request)
    })
  }

  close(reason = new Error("OpenCode Mason Rust sidecar closed")) {
    if (this.dead) return
    this.dead = true
    this.fail(reason)
    this.lines.close()
    try {
      if (process.platform !== "win32" && this.child.pid) process.kill(-this.child.pid, "SIGTERM")
      else this.child.kill()
    } catch {
      // The process group is already gone.
    }
  }
}

async function start() {
  const next = new SidecarClient(resolveMasonSidecarPath())
  client = next
  try {
    await next.call("init", [encode(scripts.requestLua), encode(scripts.debugLua)])
  } catch (error) {
    next.close()
    if (client === next) client = undefined
    throw error
  }
}

async function call(command, fields, signal) {
  if (!scripts) throw new Error("OpenCode Mason Rust sidecar is not initialized")
  // A sidecar that stopped is started again, so one failure does not disable Mason until a reload.
  if (!client || client.dead) await start()
  return client.call(command, fields, signal)
}

export async function ensureMasonSidecar({ requestLua, debugLua }) {
  scripts = { requestLua, debugLua }
  if (!client || client.dead) await start()
}

export async function shutdownMasonSidecar() {
  const current = client
  client = undefined
  scripts = undefined
  if (!current) return
  try {
    if (!current.dead) await current.call("shutdown", [])
  } finally {
    current.close()
  }
}

function launchFields({ root, file, args = [], breakpoints = [] }) {
  return [
    encode(root),
    encode(file),
    String(args.length),
    ...args.map(encode),
    String(breakpoints.length),
    ...breakpoints.map(String),
  ]
}

export function masonLsp({ root, file, operation, line, column }, signal) {
  return call("lsp", [
    encode(root),
    encode(file),
    operation,
    line == null ? "" : String(line),
    column == null ? "" : String(column),
  ], signal)
}

export function masonPrepareLaunch(sessionID, input, signal) {
  return call("prepare_launch", [encode(sessionID), ...launchFields(input)], signal)
}

export function masonDapLaunch(sessionID, input, signal) {
  return call("dap_launch", [encode(sessionID), ...launchFields(input)], signal)
}

export function masonDapAction(sessionID, root, action, names = [], signal) {
  return call("dap_action", [
    encode(sessionID),
    encode(root),
    action,
    String(names.length),
    ...names.map(encode),
  ], signal)
}

export function masonDapClose(sessionID, signal) {
  return call("dap_close", [encode(sessionID)], signal)
}
