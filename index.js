import { registerLsp } from "./lsp.js"
import { registerDap } from "./dap.js"

export default {
  id: "mason",
  async setup(ctx) {
    const lsp = await registerLsp(ctx)
    try {
      const stopDap = await registerDap(ctx)
      return async () => {
        try { await stopDap() } finally { await lsp.dispose() }
      }
    } catch (error) {
      await lsp.dispose()
      throw error
    }
  },
}
