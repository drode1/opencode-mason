import { fileURLToPath } from "node:url"
import { registerLsp } from "./lsp.js"
import { registerDap } from "./dap.js"
import { ensureMasonSidecar, shutdownMasonSidecar } from "./src/sidecar.mjs"

export default {
  id: "mason",
  async setup(ctx) {
    const requestLua = fileURLToPath(new URL("./request.lua", import.meta.url))
    const debugLua = fileURLToPath(new URL("./debug.lua", import.meta.url))
    await ensureMasonSidecar({ requestLua, debugLua })
    let lsp
    let stopDap
    try {
      lsp = await registerLsp(ctx)
      stopDap = await registerDap(ctx)
      return async () => {
        try {
          await stopDap()
        } finally {
          try {
            await lsp.dispose()
          } finally {
            await shutdownMasonSidecar()
          }
        }
      }
    } catch (error) {
      await stopDap?.()
      await lsp?.dispose()
      await shutdownMasonSidecar()
      throw error
    }
  },
}
