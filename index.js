import { execFile } from "node:child_process"
import { realpath, stat } from "node:fs/promises"
import { homedir } from "node:os"
import { isAbsolute, relative, resolve, sep } from "node:path"
import { fileURLToPath } from "node:url"
import { promisify } from "node:util"

const exec = promisify(execFile)
const script = fileURLToPath(new URL("./request.lua", import.meta.url))
const hosts = ["/opt/homebrew/bin/nvim", "/usr/local/bin/nvim", "nvim"]
const operations = ["diagnostics", "documentSymbol", "hover", "definition", "references", "implementation", "typeDefinition"]

export default {
  id: "local.mason-lsp",
  async setup(ctx) {
    await ctx.tool.transform((editor) => editor.add({
      name: "lsp",
      description: "Query an installed Mason language server for a project file. Diagnostics and documentSymbol take only a path; other operations require a one-based line and Unicode character column. Use after edits to collect semantic diagnostics. No servers are installed automatically.",
      options: { codemode: false },
      input: {
        type: "object",
        required: ["path", "operation"],
        additionalProperties: false,
        properties: {
          path: { type: "string", minLength: 1 },
          operation: { type: "string", enum: operations },
          line: { type: "integer", minimum: 1 },
          column: { type: "integer", minimum: 1 },
        },
      },
      async execute({ path, operation, line, column }, context) {
        const { location } = await ctx.session.get({ sessionID: context.sessionID })
        const root = await realpath(location.directory)
        const file = await realpath(resolve(root, path))
        const rel = relative(root, file)
        if (rel === ".." || rel.startsWith(`..${sep}`) || isAbsolute(rel) || !(await stat(file)).isFile()) {
          throw new Error("LSP requires a regular file inside the current session directory.")
        }
        await ctx.permission.assert({
          sessionID: context.sessionID,
          agent: context.agent,
          source: { type: "tool", messageID: context.messageID, id: context.id },
          action: "read",
          resources: [rel, file],
          save: [rel],
        })
        const mason = resolve(process.env.XDG_DATA_HOME || resolve(homedir(), ".local/share"), "nvim/mason/bin")
        const pathEnv = [mason, "/opt/homebrew/bin", "/usr/local/bin", process.env.PATH].filter(Boolean).join(":")
        for (const host of hosts) {
          try {
            const { stdout } = await exec(host, ["--headless", "-u", "NONE", "-i", "NONE", "-n", "-l", script,
              file, root, operation, String(line ?? ""), String(column ?? "")], {
              cwd: root, signal: context.signal, timeout: 15_000, maxBuffer: 128 * 1024,
              env: { ...process.env, PATH: pathEnv },
            })
            const result = JSON.parse(stdout)
            if (result.error) throw new Error(result.error)
            return { content: JSON.stringify(result) }
          } catch (error) {
            if (error.code !== "ENOENT") throw error
          }
        }
        throw new Error("Neovim is required as the headless LSP client.")
      },
    }))
  },
}
