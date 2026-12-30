import { realpath, stat } from "node:fs/promises"
import { isAbsolute, relative, resolve } from "node:path"
import { masonDapAction, masonDapClose, masonDapLaunch, masonPrepareLaunch } from "./src/sidecar.mjs"

const actions = ["launch", "status", "stack", "variables", "next", "stepIn", "stepOut", "continue", "stop"]

export async function registerDap(ctx) {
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
      if (input.action !== "launch") {
        const fields = await masonDapAction(sessionID, root, input.action, input.names ?? [], signal)
        const response = JSON.parse(fields[0])
        if (response.error) throw new Error(response.error)
        return { content: JSON.stringify(response) }
      }
      if (!input.path) throw new Error("launch requires path")
      const file = await realpath(resolve(root, input.path))
      const path = relative(root, file)
      if (isAbsolute(path) || path.startsWith("../") || !(await stat(file)).isFile()) {
        throw new Error("Expected a regular file inside the session directory")
      }
      const launch = {
        root,
        file,
        args: input.args ?? [],
        breakpoints: input.breakpoints ?? [],
      }
      const [, relativePath, descriptor] = await masonPrepareLaunch(sessionID, launch, signal)
      const authorize = (action, resources) => ctx.permission.assert({
        sessionID, agent, source: { type: "tool", messageID, id },
        action, resources, save: [resources[0]],
      })
      await authorize("read", [relativePath, file])
      await authorize("shell", [descriptor])
      await authorize("dap", [descriptor])
      if (signal.aborted || controller.signal.aborted) throw new Error("Launch superseded")
      const fields = await masonDapLaunch(sessionID, launch, signal)
      const response = JSON.parse(fields[0])
      if (response.error) throw new Error(response.error)
      return { content: JSON.stringify(response) }
    },
  }))
  void (async () => {
    for await (const event of ctx.event.subscribe({ types: ["session.deleted", "session.moved"], signal: controller.signal })) {
      void masonDapClose(event.data.sessionID, controller.signal).catch(() => {})
    }
  })().catch(() => {})
  return async () => {
    controller.abort()
    await registration.dispose()
  }
}
