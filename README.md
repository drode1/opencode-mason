# Mason for OpenCode

<p align="center">
  <a href="README.md">English</a> |
  <a href="README_RU.md">Русский</a>
</p>

> **Disclaimer.** This is an independent plugin. It is not affiliated with, endorsed by or maintained by the OpenCode project, Anomaly, Mason or Neovim.

An OpenCode server plugin with two tools: `lsp` and `dap`. It uses the tools you already installed with Mason.

The OpenCode adapter is intentionally thin. A packaged `opencode-mason-sidecar` Rust executable owns request validation and Neovim process management. The plugin starts one for each LSP request and one for each chat with a debugger, so a slow request or a stuck debugger holds up no other chat. The Lua files remain the Neovim API bridge. The supported package runtime looks for the platform binary in `dist/sidecar/<platform>-<arch>`; a source checkout may use the local Cargo debug or release binary. Build it with `npm run bundle`.

## Install

Install a versioned release over SSH:

```sh
opencode plugin add 'git+ssh://git@github.com/drode1/opencode-mason.git#vX.Y.Z'
```

If you move from the separate plugins, remove `mason-lsp` and `mason-dap` from the config.

## Rollback

To return to an earlier release, install its versioned tag with the same command:

```sh
opencode plugin add 'git+ssh://git@github.com/drode1/opencode-mason.git#vX.Y.Z'
```

Replace `vX.Y.Z` with the tag to restore, for example `v1.0.1`. Keep the ref pinned to a release tag or commit instead of a moving branch. Install and roll back with `opencode plugin add` only, without manual cloning or deleting the plugin directory.

## LSP

`lsp` starts a separate headless Neovim for the request and needs a Mason language server for the file type. Supported: Python, Go, Lua, Bash, YAML, JSON, JSONC, TOML, Markdown, Dockerfile and Terraform. See `request.lua` for the commands.

`diagnostics` and `documentSymbol` need only a path inside the project. `hover`, `definition`, `references`, `implementation` and `typeDefinition` also need a line and a column in Unicode characters, starting at one. Example: "Find the definition of the variable in main.py on line 12, column 7". The request checks read permission on the file.

## DAP

Debugging local Python, Go and Bash files needs Neovim, `nvim-dap` in `stdpath("data")/lazy/nvim-dap` and the matching Mason adapter: `debugpy-adapter`, `dlv` or `bash-debug-adapter`. Bash also needs Bash 5 and Node.

Before launch the plugin checks that the path is inside the chat directory, read access and the `shell` and `dap` permissions. Launching runs project code with your user rights; do not pass secrets in `args`. The program gets a short list of environment variables (`HOME`, `PATH`, `TMPDIR` and the like), not the tokens from OpenCode's environment. Python comes from `.venv` in the chat root or from `PATH`. For Go the package in the module is run, `_test.go` uses `test` mode. For Bash use paths without spaces or special characters.

Ask the agent to call `dap` with `action: launch`, `path: main.py`, `breakpoints: [12, 15]` (numbered from one), optionally with `args`. In the `stopped` state you can use `stack`, `variables` (for Bash pass `names`, for example `["answer"]`), `next`, `stepIn`, `stepOut`, `continue`; `status` shows the state, `stop` ends the session. A running program returns `running`.

Each chat gets its own headless Neovim; state persists between calls. After 10 idle minutes, when you cancel a debugger call, when the chat is moved or deleted, or when the plugin unloads, debugging ends together with the program. Attaching to other processes and arbitrary expressions are not supported.

## Checks

`npm run check` builds the Rust sidecar, checks the JavaScript adapter, Rust tests, formatting, Clippy and package metadata. `npm test` also runs real programs and checks go-to-definition through basedpyright while stopped in the debugger, the stack, stepping and chat isolation. The full test needs the adapters above, Python 3, Go and Bash 5; the tests in `test/` use a stand-in for Neovim.

## License

MIT, see [LICENSE](LICENSE).

## Screenshots

OpenCode Desktop with demo files and a scripted demo model. The tool calls are real; the reply under them repeats selected values from their results.

![lsp diagnostics on diagnostics.py: basedpyright reports reportAssignmentType at line 0, character 13](docs/screenshots/lsp-diagnostics.png)
![Five dap calls on debug.py: answer is 41 at line 2 and 42 at line 3 after next](docs/screenshots/dap-breakpoint.png)
