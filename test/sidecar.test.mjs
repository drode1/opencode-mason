import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { test } from "node:test"
import { resolveMasonSidecarPath } from "../src/sidecar.mjs"

test("Rust sidecar accepts v1 RPC and rejects an invalid command", () => {
  const executable = resolveMasonSidecarPath()
  const result = spawnSync(executable, {
    input: ["v1\tping", "v1\tunknown"].join("\n") + "\n",
    encoding: "utf8",
  })
  assert.equal(result.status, 0)
  assert.match(result.stdout, /^v1\tok\tping$/m)
  assert.match(result.stdout, /^v1\terror\t/m)
})
