import { accessSync, constants } from "node:fs"
import { spawn } from "node:child_process"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { createInterface } from "node:readline"

const PROTOCOL = "v1"
let selectedSidecar
let client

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
    this.child.on("error", error => this.fail(error))
    this.child.on("exit", (code, signal) => {
      this.dead = true
      this.fail(new Error(this.errorText || `Mason sidecar exited (${code ?? signal ?? "unknown"})`))
    })
  }

  onLine(line) {
    const pending = this.pending
    if (!pending) return
    this.pending = undefined
    if (pending.abort) pending.signal?.removeEventListener("abort", pending.abort)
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
      if (pending.abort) pending.signal?.removeEventListener("abort", pending.abort)
      pending.reject(error)
    }
  }

  call(command, fields, signal) {
    const run = () => this.perform(command, fields, signal)
    const result = this.queue.then(run, run)
    this.queue = result.catch(() => {})
    return result
  }

  perform(command, fields, signal) {
    if (this.dead) throw new Error("OpenCode Mason Rust sidecar is closed")
    if (signal?.aborted) throw new Error("Mason sidecar request interrupted")
    const request = [PROTOCOL, command, ...fields].join("\t") + "\n"
    return new Promise((resolve, reject) => {
      const abort = () => {
        this.close()
        reject(new Error("Mason sidecar request interrupted"))
      }
      this.pending = { command, resolve, reject, signal, abort }
      signal?.addEventListener("abort", abort, { once: true })
      try {
        this.child.stdin.write(request)
      } catch (error) {
        this.pending = undefined
        signal?.removeEventListener("abort", abort)
        reject(error)
      }
    })
  }

  close() {
    if (this.dead) return
    this.dead = true
    this.fail(new Error("OpenCode Mason Rust sidecar closed"))
    this.lines.close()
    this.child.kill()
  }
}

async function call(command, fields, signal) {
  if (!client) throw new Error("OpenCode Mason Rust sidecar is not initialized")
  return client.call(command, fields, signal)
}

export async function ensureMasonSidecar({ requestLua, debugLua }) {
  if (client) return
  const next = new SidecarClient(resolveMasonSidecarPath())
  client = next
  try {
    await next.call("init", [encode(requestLua), encode(debugLua)])
  } catch (error) {
    next.close()
    client = undefined
    throw error
  }
}

export async function shutdownMasonSidecar() {
  const current = client
  client = undefined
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
