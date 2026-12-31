import { accessSync, constants } from "node:fs"
import { spawn } from "node:child_process"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { createInterface } from "node:readline"

const PROTOCOL = "v2"
// Longer than every limit inside the sidecar and its Neovim scripts, so only a stuck one reaches it.
const REQUEST_LIMIT_MS = 45_000
const requestLua = fileURLToPath(new URL("../request.lua", import.meta.url))
const debugLua = fileURLToPath(new URL("../debug.lua", import.meta.url))
let selectedSidecar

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

/**
 * One sidecar process with one Neovim: a single LSP request, or the debugger of one chat.
 * Requests run in order. An abort, a timeout or `close` ends the process.
 */
export class MasonSidecar {
  #child
  #queue = Promise.resolve()
  #pending
  #closed
  // Longer than the sidecar waits for Neovim to end the debugged program.
  #closeLimit = 5_500

  constructor() {
    this.#child = spawn(resolveMasonSidecarPath(), [], {
      stdio: ["pipe", "pipe", "ignore"],
      windowsHide: true,
      // Its own process group, so that a stuck Neovim can be stopped together with its children.
      detached: process.platform !== "win32",
    })
    createInterface({ input: this.#child.stdout }).on("line", (line) => this.#answer(line))
    this.#child.stdin.on("error", () => {
      // The exit handler reports why the sidecar stopped reading.
    })
    this.#child.on("error", (error) => this.close(error))
    this.#child.on("exit", (code, signal) => this.close(new Error(`Mason sidecar exited (${code ?? signal ?? "unknown"})`)))
  }

  prepareLaunch({ root, file, args, breakpoints }, signal) {
    return this.#call(signal, "prepare_launch", encode(root), encode(file), breakpoints.join(), ...args.map(encode))
  }

  launch(signal) {
    return this.#call(signal, "launch", encode(debugLua))
  }

  action(action, names, signal) {
    return this.#call(signal, "action", action, ...names.map(encode))
  }

  lsp({ root, file, operation, line, column }, signal) {
    // Nothing of the user's runs behind an LSP request.
    this.#closeLimit = 0
    return this.#call(signal, "lsp", encode(requestLua), encode(root), encode(file), operation, line ?? "", column ?? "")
  }

  close(reason = new Error("Mason request interrupted")) {
    if (this.#closed) return
    this.#closed = reason
    this.#pending?.reject(reason)
    if (this.#child.exitCode !== null || this.#child.signalCode || !this.#child.pid) return
    // The end of input lets Neovim end the debugged program. What is still there later is killed.
    this.#child.stdin.end()
    const kill = setTimeout(() => {
      try {
        if (process.platform !== "win32") process.kill(-this.#child.pid, "SIGKILL")
        else this.#child.kill("SIGKILL")
      } catch {
        // The process group is already gone.
      }
    }, this.#closeLimit)
    this.#child.once("exit", () => clearTimeout(kill))
  }

  #call(signal, ...fields) {
    const answer = this.#queue.then(() => this.#perform(signal, fields))
    this.#queue = answer.catch(() => {})
    return answer
  }

  async #perform(signal, fields) {
    if (this.#closed) throw this.#closed
    const interrupted = () => this.close()
    if (signal.aborted) {
      interrupted()
      throw this.#closed
    }
    const timer = setTimeout(() => this.close(new Error("Mason did not answer in time")), REQUEST_LIMIT_MS)
    signal.addEventListener("abort", interrupted, { once: true })
    try {
      return await new Promise((resolve, reject) => {
        this.#pending = { resolve, reject }
        this.#child.stdin.write([PROTOCOL, ...fields].join("\t") + "\n")
      })
    } finally {
      this.#pending = undefined
      clearTimeout(timer)
      signal.removeEventListener("abort", interrupted)
    }
  }

  #answer(line) {
    const [protocol, status, ...fields] = line.split("\t")
    const texts = fields.map(decode)
    if (protocol === PROTOCOL && status === "ok") this.#pending?.resolve(texts)
    else this.#pending?.reject(new Error(texts[0] || "OpenCode Mason Rust sidecar returned an invalid response"))
  }
}
