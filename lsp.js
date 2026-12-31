import { realpath, stat } from "node:fs/promises"
import { isAbsolute, relative, resolve, sep } from "node:path"
import { MasonSidecar } from "./src/sidecar.mjs"

const operations = ["diagnostics", "documentSymbol", "hover", "definition", "references", "implementation", "typeDefinition"]

export async function registerLsp(ctx) {
  return ctx.tool.transform((editor) => editor.add({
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
      const sidecar = new MasonSidecar()
      try {
        const [content] = await sidecar.lsp({ root, file, operation, line, column }, context.signal)
        const { error } = JSON.parse(content)
        if (error) throw new Error(error)
        return { content }
      } finally {
        sidecar.close()
      }
    },
  }))
}
