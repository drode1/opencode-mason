local servers = {
  python = { { "basedpyright-langserver", "--stdio" }, { "pyrightconfig.json", "pyproject.toml" } },
  go = { { "gopls" }, { "go.work", "go.mod" } },
  lua = { { "lua-language-server" }, { ".luarc.json", ".luarc.jsonc" } },
  sh = { { "bash-language-server", "start" }, {}, "shellscript" },
  yaml = { { "yaml-language-server", "--stdio" }, {} },
  json = { { "vscode-json-language-server", "--stdio" }, {} },
  jsonc = { { "vscode-json-language-server", "--stdio" }, {} },
  toml = { { "taplo", "lsp", "stdio" }, { ".taplo.toml", "taplo.toml" } },
  markdown = { { "marksman", "server" }, { ".marksman.toml" } },
  dockerfile = { { "docker-language-server", "start", "--stdio" }, {} },
  terraform = { { "tofu-ls", "serve" }, { ".terraform", ".terraform.lock.hcl" } },
}

local file, root, operation = arg[1], arg[2], arg[3]
local timeout = 5500

local function run()
  local filetype = vim.filetype.match({ filename = file })
  local config = servers[filetype]
  if not config then
    return { error = "No Mason server configured for this file type." }
  end
  local cmd, markers, language = unpack(config)
  if vim.fn.executable(cmd[1]) ~= 1 then
    return { error = cmd[1] .. " is not installed." }
  end
  local directory = vim.fs.dirname(file)
  local marker = vim.fs.find(markers, { path = directory, upward = true, stop = vim.fs.dirname(root) })[1]
  local buffer = vim.fn.bufadd(file)
  vim.fn.bufload(buffer)
  local document = { uri = vim.uri_from_bufnr(buffer) }
  vim.bo[buffer].filetype = filetype
  local pushed
  local id = vim.lsp.start({
    name = cmd[1],
    cmd = cmd,
    root_dir = marker and vim.fs.dirname(marker) or root,
    before_init = function(params)
      -- A short-lived client needs the completed analysis, not a preliminary empty pull.
      params.capabilities.textDocument.diagnostic = nil
      params.capabilities.workspace.diagnostics = nil
    end,
    get_language_id = function(_, filetype)
      return language or filetype
    end,
    handlers = {
      ["textDocument/publishDiagnostics"] = function(_, result)
        if result and result.uri == document.uri then
          pushed = result.diagnostics
        end
      end,
    },
  }, { bufnr = buffer })
  local client = id and vim.lsp.get_client_by_id(id)
  if
    not client
    or not vim.wait(timeout, function()
      return client.initialized or client:is_stopped()
    end)
    or not client.initialized
  then
    return { error = cmd[1] .. " did not initialize." }
  end

  local function request(method, params)
    local response, err = client:request_sync(method, params, timeout, buffer)
    if not response then
      return { error = err or "LSP request timed out." }
    end
    if response.err then
      return { error = response.err.message }
    end
    return { server = cmd[1], result = response.result or vim.NIL }
  end

  if operation == "diagnostics" then
    local method = "textDocument/diagnostic"
    if
      not vim.wait(timeout, function()
        return pushed ~= nil or client:supports_method(method, buffer)
      end)
    then
      return { server = cmd[1], status = "No diagnostics published before timeout." }
    end
    if pushed ~= nil then
      return { server = cmd[1], result = pushed }
    end
    local response = request(method, { textDocument = document })
    if response.error then
      return response
    end
    return { server = cmd[1], result = response.result.items }
  end

  local params = { textDocument = document }
  if operation ~= "documentSymbol" then
    local line, column = tonumber(arg[4]), tonumber(arg[5])
    local text = line and vim.api.nvim_buf_get_lines(buffer, line - 1, line, false)[1]
    if not text or not column or column - 1 > vim.str_utfindex(text, "utf-32") then
      return { error = "Specify a valid one-based line and character column." }
    end
    local byte = vim.str_byteindex(text, "utf-32", column - 1)
    params.position = { line = line - 1, character = vim.str_utfindex(text, client.offset_encoding, byte) }
    if operation == "references" then
      params.context = { includeDeclaration = true }
    end
  end
  local method = "textDocument/" .. operation
  if not client:supports_method(method, buffer) then
    return { error = cmd[1] .. " does not support " .. operation .. "." }
  end
  return request(method, params)
end

local ok, result = pcall(run)
io.write(vim.json.encode(ok and result or { error = tostring(result) }), "\n")
